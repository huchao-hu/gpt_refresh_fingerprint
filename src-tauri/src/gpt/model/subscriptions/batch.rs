//! 只合并已经到达写队列的结果。一个立即事务内先核对授权并写订阅，再同步已确认的套餐。
use super::*;
use rusqlite::{params_from_iter, ToSql, Transaction};
use std::collections::HashMap;

const MIN_BATCH: usize = 8;
const INPUT: &str = "WITH input(id,at,tier,failure,until,slot,version,account_rev,
    session,email,expires,old_plan,old_at,old_source,has_plan) AS (VALUES ";
const PARAMS: &str = "(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)";
const AUTHORIZED: &str = "a.state='available' AND a.revision=p.account_rev AND a.session=p.session
    AND a.email=p.email AND a.expires_at=p.expires";
const SAME_PLAN: &str = "(a.plan,a.plan_at,a.plan_source)=(p.old_plan,p.old_at,p.old_source)";
const UPDATE_DATES: &str = "attempted_at=p.at,failure=p.failure,revision=s.revision+1,
    confirmed_at=CASE WHEN p.failure='' THEN p.at ELSE s.confirmed_at END,
    valid_until=CASE WHEN p.failure='' THEN p.until ELSE s.valid_until END,
    automatic_at=CASE WHEN p.slot IS NOT NULL AND p.failure='' THEN p.at ELSE s.automatic_at END,
    plan_at=CASE WHEN p.slot IS NOT NULL AND p.failure='' THEN p.slot ELSE s.plan_at END,
    retry_from=CASE WHEN p.slot IS NULL THEN s.retry_from WHEN p.failure='' THEN 0 ELSE p.at END";
const UPDATE_PLAN: &str = "UPDATE accounts AS a SET
    plan=p.name,plan_at=p.observed,plan_source='subscription',plan_error=''
    FROM plans p WHERE a.id=p.id";

const SAME_RESULT: &str = "s.attempted_at=p.at AND s.tier=p.tier AND s.failure=p.failure
          AND (p.failure<>'' OR (s.confirmed_at=p.at AND s.valid_until IS p.until))";

#[derive(Clone, Copy)]
enum Operation {
    Insert,
    Update,
    VerifyUnchanged,
}

impl Operation {
    fn accepts(self, item: &Item<'_>) -> bool {
        let existing = item.write.job.revision.is_some();
        match self {
            Self::Insert => !existing,
            Self::Update => existing,
            Self::VerifyUnchanged => existing && !item.saved && item.write.slot.is_none(),
        }
    }

    fn sql(self, n: usize) -> String {
        let values = vec![PARAMS; n].join(",");
        let source = format!(
            "FROM input p JOIN accounts a ON a.id=p.id AND {AUTHORIZED}
            AND (NOT p.has_plan OR {SAME_PLAN})"
        );
        let input = format!("{INPUT}{values})");
        match self {
            // 手动同秒同值的结果不会被 UPDATE 返回。只批量复核未匹配的行，不重复写入。
            Self::VerifyUnchanged => format!(
                "{input} SELECT p.id {source} JOIN subscriptions s ON s.account_id=p.id
                AND s.revision=p.version WHERE {SAME_RESULT}"
            ),
            // 手动首次记录不能覆盖请求期间新建的计划。仅查到日期时沿用当前套餐。
            Self::Insert => format!(
                "{input} {INSERT}
                SELECT p.id,p.at,CASE WHEN p.has_plan OR a.plan=p.old_plan THEN p.tier
                    ELSE (SELECT tier FROM subscription_source WHERE account_id=p.id) END,
                    p.failure,p.until,p.version,CASE WHEN p.failure='' THEN p.at ELSE 0 END,1
                {source} WHERE true ON CONFLICT(account_id) DO NOTHING RETURNING account_id"
            ),
            Self::Update => format!(
                "{input} UPDATE subscriptions AS s SET {UPDATE_DATES},
                tier=CASE WHEN p.has_plan THEN p.tier ELSE s.tier END
                {source} WHERE s.account_id=p.id AND s.revision=p.version
                AND (p.slot IS NOT NULL OR NOT ({SAME_RESULT}))
                RETURNING account_id"
            ),
        }
    }
}

struct Item<'a> {
    index: usize,
    write: Write<'a>,
    saved: bool,
}

fn write_exact(
    db: &Connection,
    sql: &str,
    args: impl rusqlite::Params,
    n: usize,
) -> rusqlite::Result<()> {
    let changed = db.execute(sql, args)?;
    if changed != n {
        return Err(rusqlite::Error::StatementChangedRows(changed));
    }
    Ok(())
}

// 全是需同步套餐的自动结果时，两张表都必须各更新 n 行。分开绑定两组参数，
// 省去再关联账号表和返回所有编号。任一版本不符，先撤回整个保存点，再逐行隔离。
fn automatic_plans(db: &Connection, items: &[Item<'_>]) -> rusqlite::Result<()> {
    let n = items.len();
    let values = vec!["(?,?,?,?,?,?,?)"; n].join(",");
    let sql = format!(
        "WITH input(id,at,tier,failure,until,slot,version) AS (VALUES {values})
        UPDATE subscriptions AS s SET {UPDATE_DATES},tier=p.tier FROM input p
        WHERE s.account_id=p.id AND s.revision=p.version"
    );
    let args = items
        .iter()
        .flat_map(|r| r.write.values().into_iter().take(7));
    write_exact(db, &sql, params_from_iter(args), n)?;

    let values = vec!["(?,?,?,?,?,?,?,?,?,?)"; n].join(",");
    let sql = format!(
        "WITH plans(id,name,observed,account_rev,session,email,expires,old_plan,old_at,old_source)
        AS (VALUES {values}) {UPDATE_PLAN} AND {AUTHORIZED} AND {SAME_PLAN}"
    );
    let args = items.iter().flat_map(|r| {
        let w = &r.write;
        w.plan_values()
            .into_iter()
            .chain(w.values().into_iter().skip(7))
    });
    write_exact(db, &sql, params_from_iter(args), n)
}

impl Write<'_> {
    fn plan_values(&self) -> [&dyn ToSql; 3] {
        [&self.job.account.id, &self.write_plan, &self.confirmed]
    }
}

fn many(db: &Connection, items: &mut [Item<'_>]) -> rusqlite::Result<()> {
    if items
        .iter()
        .all(|r| r.write.slot.is_some() && r.write.write_plan.is_some())
    {
        automatic_plans(db, items)?;
        for item in items {
            item.saved = true;
        }
        return Ok(());
    }
    // SQLite 不保证 RETURNING 的行顺序。用编号回填，不能靠位置决定哪个账号可以更新套餐。
    let positions: HashMap<_, _> = items
        .iter()
        .enumerate()
        .map(|(i, r)| (r.write.job.account.id.as_str(), i))
        .collect();
    if positions.len() != items.len() {
        return Err(rusqlite::Error::StatementChangedRows(positions.len()));
    }
    for op in [
        Operation::Update,
        Operation::Insert,
        Operation::VerifyUnchanged,
    ] {
        let group = items.iter().filter(|item| op.accepts(item));
        let n = group.clone().count();
        if n == 0 {
            continue;
        }
        let mut stmt = db.prepare(&op.sql(n))?;
        let args = group.flat_map(|item| {
            let w = &item.write;
            w.values()
                .into_iter()
                .chain(std::iter::once(&w.has_plan as &dyn ToSql))
        });
        let mut returned = stmt.query(params_from_iter(args))?;
        while let Some(row) = returned.next()? {
            let id = row.get_ref(0)?.as_str()?;
            let pos = positions.get(id).ok_or(rusqlite::Error::InvalidQuery)?;
            items[*pos].saved = true;
        }
    }
    let plans = items
        .iter()
        .filter(|r| r.saved && r.write.write_plan.is_some());
    let n = plans.clone().count();
    if n != 0 {
        // 上面的授权及旧套餐已在同一个 IMMEDIATE 事务中核对，外部写入不能穿插。
        let values = vec!["(?,?,?)"; n].join(",");
        let sql = format!("WITH plans(id,name,observed) AS (VALUES {values}) {UPDATE_PLAN}");
        let args = plans.flat_map(|r| r.write.plan_values());
        write_exact(db, &sql, params_from_iter(args), n)?;
    }
    Ok(())
}

fn isolated(txn: &mut Transaction<'_>, w: &Write<'_>) -> R<R<Change>> {
    let item = txn.savepoint().map_err(sql_error)?;
    let saved = w.one(&item);
    if saved.is_ok() {
        item.commit().map_err(sql_error)?;
    } else {
        item.finish().map_err(sql_error)?;
    }
    Ok(saved)
}

pub(super) fn save(
    txn: &mut Transaction<'_>,
    config: &Config,
    rows: &[(&Job, Lookup)],
    at: u64,
    check: impl Fn(&str) -> R<()>,
) -> R<Vec<R<Change>>> {
    if let [(job, result)] = rows {
        if let Err(error) = check(&job.account.id) {
            return Ok(vec![Err(error)]);
        }
        return Ok(vec![Ok(apply(txn, config, job, *result, at)?)]);
    }
    let mut items = Vec::with_capacity(rows.len());
    let mut results = Vec::with_capacity(rows.len());
    for (index, &(job, result)) in rows.iter().enumerate() {
        let pending = check(&job.account.id).and_then(|_| Write::new(config, job, result, at));
        results.push(pending.map(|write| {
            let change = write.change;
            items.push(Item {
                index,
                write,
                saved: false,
            });
            change
        }));
    }
    let mut pending = items.as_mut_slice();
    while !pending.is_empty() {
        let n = group_size(pending);
        let (group, rest) = pending.split_at_mut(n);
        save_group(txn, group, &mut results)?;
        pending = rest;
    }
    Ok(results)
}

// 队列 8 MiB 水位不变。这里单独约束 SQLite 绑定时可能复制的变长参数；
// 大记录独立使用单条 SQL，不拆事务，也不影响下一批请求的调度。
const MAX_BIND_BYTES: usize = 256 * 1024;
fn group_size(items: &[Item<'_>]) -> usize {
    let mut bytes = 0;
    for (i, item) in items.iter().take(WRITE_GROUP).enumerate() {
        let a = &item.write.job.account;
        bytes += a.id.len() + a.email.len() + a.session.len() + a.plan.len() + a.plan_source.len();
        if bytes > MAX_BIND_BYTES {
            return i.max(1);
        }
    }
    items.len().min(WRITE_GROUP)
}

fn save_group(
    txn: &mut Transaction<'_>,
    items: &mut [Item<'_>],
    results: &mut [R<Change>],
) -> R<()> {
    if items.len() >= MIN_BATCH && try_batch(txn, items)? {
        for item in items.iter().filter(|r| !r.saved) {
            results[item.index] = Err(STALE.into());
        }
    } else {
        for item in items {
            results[item.index] = isolated(txn, &item.write)?;
        }
    }
    Ok(())
}

// false 表示退回原逐行保存点路径。只重做本组的本地写入，不再查询订阅。
fn try_batch(txn: &mut Transaction<'_>, items: &mut [Item<'_>]) -> R<bool> {
    let sp = txn.savepoint().map_err(sql_error)?;
    match many(&sp, items) {
        Ok(()) => {
            sp.commit().map_err(sql_error)?;
            Ok(true)
        }
        Err(err) => {
            // 只对行约束、参数异常或版本冲突逐条降级。整笔回滚、忙锁和磁盘故障交给上层处理。
            sp.finish().map_err(sql_error)?;
            if err.sqlite_error_code() == Some(rusqlite::ErrorCode::ConstraintViolation)
                || matches!(
                    err,
                    rusqlite::Error::StatementChangedRows(_)
                        | rusqlite::Error::ToSqlConversionFailure(_)
                )
            {
                Ok(false)
            } else {
                Err(sql_error(err))
            }
        }
    }
}
