//! 请求前只解密所选账号的一份会话。请求期间不持有数据库连接、目录锁或写事务。
use super::super::record;
use super::*;
use crate::gpt::{
    model::{Account, Session, Status},
    subscription::{Failure, Lookup},
};
use std::sync::LazyLock;
use zeroize::Zeroizing;

// 队列只需要核对这几个原值。账号的登录、试用历史和解密后的会话不进入写队列。
struct AccountSnapshot {
    id: String,
    email: String,
    revision: u64,
    session: String,
    expires: u64,
    plan: String,
    plan_at: u64,
    plan_source: String,
    had_plan_error: bool,
}

pub(in crate::gpt) struct Job {
    account: AccountSnapshot,
    pub session: Option<Box<Session>>,
    pub proxy: Option<Zeroizing<String>>,
    proxy_revision: u64,
    period: i64,
    tier: u16,
    planned: u64,
    interval: Option<u64>,
    due: Option<u64>,
    automatic: bool,
    revision: Option<u64>,
    was_invalid: bool,
    observed_at: Option<u64>,
}

impl Job {
    fn result_tier(&self, result: Lookup) -> u16 {
        result.plan.map_or(self.tier, plan_tier)
    }

    pub fn automatic(&self) -> bool {
        self.automatic
    }

    pub fn filtered_follower(&self) -> bool {
        self.period == -1 && self.interval.is_none()
    }

    // 离开网络阶段后只保留提交校验所需的数据，按实际持有的字符串容量估算积压内存。
    pub fn ready_to_save(&mut self) -> usize {
        self.observed_at = Some(now());
        self.session = None;
        self.proxy = None;
        std::mem::size_of::<Self>()
            + std::mem::size_of::<Lookup>()
            + self.account.id.capacity()
            + self.account.email.capacity()
            + self.account.plan.capacity()
            + self.account.plan_source.capacity()
            + self.account.session.capacity()
    }

    pub fn email(&self) -> &str {
        &self.account.email
    }

    // 手动查询进行中，调度器确实认领了这个到期项，才允许同一次提交推进自动计划。
    pub fn join_automatic(&mut self, joined_at: u64) {
        self.automatic |= self.due.is_some_and(|due| due <= joined_at);
    }
}

fn completed_slot(planned: u64, at: u64, seconds: u64) -> u64 {
    // 保存最后一个已过的计划点。即使跨过多个周期也只提交这一次。
    at - at.saturating_sub(planned) % seconds
}

#[cfg(test)]
pub(super) fn prepare(path: &Path, id: &str, automatic: bool, at: u64) -> R<Option<Job>> {
    JobReader::confirm_proxy(path)?.read(id, automatic, at)
}

#[cfg(test)]
pub(in crate::gpt) fn read_job(path: &Path, id: &str, automatic: bool, at: u64) -> R<Option<Job>> {
    JobReader::snapshot(path)?.read(id, automatic, at)
}

// 仅在本批次的阻塞读任务中使用。共用配置和 SQL 语句，各账号仍单独核对状态和会话。
pub(in crate::gpt) struct JobReader {
    db: Connection,
    config: Config,
    installed: bool,
    writable: bool,
    proxy: std::cell::OnceCell<R<Option<Zeroizing<String>>>>,
}

impl JobReader {
    pub fn snapshot(path: &Path) -> R<Self> {
        Self::open(path, OpenMode::ReadOnly)
    }

    pub fn confirm_proxy(path: &Path) -> R<Self> {
        Self::open(path, OpenMode::UpdateExisting)
    }

    pub fn needs_confirmation(&self) -> bool {
        !self.writable && !self.config.blocked && self.proxy.get().is_some_and(Result::is_err)
    }

    fn open(path: &Path, mode: OpenMode) -> R<Self> {
        let db = open(path, mode)?.ok_or(NOT_FOUND)?;
        let installed = installed(&db)?;
        let config = if installed {
            Config::load(&db)?
        } else {
            Config::default()
        };
        Ok(Self {
            db,
            config,
            installed,
            writable: matches!(mode, OpenMode::UpdateExisting),
            proxy: Default::default(),
        })
    }

    pub fn read(&self, id: &str, automatic: bool, at: u64) -> R<Option<Job>> {
        let Self { db, config, .. } = self;
        if automatic && !self.installed {
            return Ok(None);
        }
        // 一个主键查询取得同一快照中的计划和账号。首次手动查询时订阅表可能还没创建。
        const ACCOUNT: &str = "a.state,a.expires_at,a.email,a.note,a.method,a.sms,a.payment,
            a.login_error,a.token_error,a.trial_error,a.plan,a.plan_at AS account_plan_at,
            a.plan_source,a.plan_error,a.official_reason,a.revision AS account_revision,a.session";
        static SQL: LazyLock<[String; 2]> = LazyLock::new(|| {
            [
                format!("SELECT {ACCOUNT} FROM accounts a WHERE a.id=?1"),
                format!(
                    "SELECT {},{ACCOUNT} FROM accounts a
                LEFT JOIN subscriptions s ON s.account_id=a.id WHERE a.id=?1",
                    entry::COLUMNS
                ),
            ]
        });
        let mut stmt = db
            .prepare_cached(&SQL[usize::from(self.installed)])
            .map_err(sql_error)?;
        let mut rows = stmt.query([id]).map_err(sql_error)?;
        let Some(row) = rows.next().map_err(sql_error)? else {
            return if automatic {
                Ok(None)
            } else {
                Err(NOT_FOUND.into())
            };
        };
        let stored = if self.installed {
            Stored::from_row(row).map_err(|_| DAMAGED)?
        } else {
            Stored::Missing
        };
        let (revision, period, tier, planned, due, was_invalid) = match stored {
            Stored::Damaged => return Err(DAMAGED.into()),
            Stored::Missing => (None, 0, 0, 0, None, false),
            Stored::Valid(entry) => {
                let failed = entry.failure == "authorization" || entry.authorized_until <= at;
                (
                    Some(entry.revision),
                    entry.period,
                    entry.tier,
                    entry.plan_at,
                    entry.item(config, id, at).next_at,
                    failed,
                )
            }
        };
        if automatic && due.is_none_or(|next| next > at) {
            return Ok(None);
        }
        let expires = row.get::<_, u64>("expires_at").map_err(sql_error)?;
        if record::status(row).map_err(sql_error)? != Some(Status::Available)
            || (expires != 0 && expires <= at)
        {
            return Err(NO_AUTH.into());
        }
        let readable = record::readable_details(row).map_err(sql_error)?;
        let mut info = Summary {
            id: id.to_owned(),
            email: row.get("email").map_err(sql_error)?,
            ..Default::default()
        };
        if readable {
            info.plan = row.get("plan").map_err(sql_error)?;
            info.plan_at = row.get("account_plan_at").map_err(sql_error)?;
            info.plan_source = row.get("plan_source").map_err(sql_error)?;
        }
        let had_plan_error = row
            .get_ref("plan_error")
            .map_err(sql_error)?
            .as_str()
            .is_ok_and(|error| !error.is_empty());
        let account = Account {
            info,
            revision: row.get("account_revision").map_err(sql_error)?,
            session: row.get("session").map_err(sql_error)?,
            ..Default::default()
        };
        drop(rows);
        drop(stmt);
        let proxy = self
            .proxy
            .get_or_init(|| {
                config.open_proxy().inspect_err(|_| {
                    if self.writable && !config.blocked {
                        let _ = config.block_proxy(db);
                    }
                })
            })
            .clone()?;
        let session = if readable {
            account
                .session()
                .ok()
                .flatten()
                .filter(|session| {
                    !session.workspace.is_empty()
                        && !session.access.is_empty()
                        && (session.expires == 0 || session.expires > at)
                })
                .map(Box::new)
        } else {
            None
        };
        let before = AccountSnapshot {
            id: account.info.id,
            email: account.info.email,
            revision: account.revision,
            session: account.session,
            expires,
            plan: account.info.plan,
            plan_at: account.info.plan_at,
            plan_source: account.info.plan_source,
            had_plan_error,
        };
        Ok(Some(Job {
            account: before,
            session,
            proxy,
            proxy_revision: config.proxy_revision,
            period,
            tier,
            planned,
            interval: config.interval(period, tier),
            due,
            automatic,
            revision,
            was_invalid,
            observed_at: None,
        }))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(in crate::gpt) enum Change {
    Skipped,
    Account,
    Plan,
    Page,
}

// 测试同样经过批量提交，模拟结果也必须通过正式的版本校验。
#[cfg(test)]
pub(super) fn finish(
    path: &Path,
    job: &Job,
    result: impl Into<Lookup>,
    at: u64,
    excluded: &[String],
) -> R<Change> {
    finish_batch(
        path,
        &[(job, result.into())],
        at,
        excluded,
        &CountsCache::default(),
        |_| Ok(()),
    )?
    .pop()
    .unwrap()
}

// 同时就绪的结果共用连接、配置和事务。每行独立核对，事务提交前不向调度器报告成功。
pub(in crate::gpt) fn finish_batch(
    path: &Path,
    rows: &[(&Job, Lookup)],
    at: u64,
    excluded: &[String],
    cache: &CountsCache,
    check: impl Fn(&str) -> R<()>,
) -> R<Vec<R<Change>>> {
    let mut db = open(path, OpenMode::UpdateExisting)?.ok_or(NOT_FOUND)?;
    let mut txn = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(sql_error)?;
    init(&txn)?;
    let config = Config::load(&txn)?;
    let mut results = Vec::with_capacity(rows.len());
    for &(job, result) in rows {
        if let Err(error) = check(&job.account.id) {
            results.push(Err(error));
            continue;
        }
        if rows.len() == 1 {
            results.push(Ok(apply(&txn, &config, job, result, at)?));
            continue;
        }
        // 若单行触发约束错误，撤销该行的初始化和修改，其他有效结果仍可提交。
        let item = txn.savepoint().map_err(sql_error)?;
        let saved = apply(&item, &config, job, result, at);
        if saved.is_ok() {
            item.commit().map_err(sql_error)?;
        } else {
            item.finish().map_err(sql_error)?;
        }
        results.push(saved);
    }
    let outage = results.contains(&Ok(Change::Page));
    // 明细请求的代理故障也可能带有已确认的新套餐。只对确实提交的账号计算分组变化。
    let counts = if outage || results.contains(&Ok(Change::Plan)) {
        let saved = rows
            .iter()
            .zip(&results)
            .filter(|((job, _), status)| status.is_ok() && job.period != 0)
            .map(|(row, _)| row);
        if saved
            .clone()
            .any(|(job, result)| job.was_invalid || result.expiry == Err(Failure::Authorization))
        {
            None
        } else {
            cache.adjust(
                &txn,
                &config,
                at,
                saved.filter_map(|(job, result)| {
                    let tier = job.result_tier(*result);
                    (job.tier != tier).then_some((job.period > 0, job.tier, tier))
                }),
            )
        }
    } else {
        None
    };
    if outage {
        backoff::Backoff::record(&txn, config, at, excluded)?;
    }
    commit_local(txn)?;
    if let Some(counts) = counts {
        counts.publish();
    }
    Ok(results)
}

// 首次手动查询直接插入完整记录，不能覆盖请求发出期间新建的自动计划。
// ?1..7 为订阅字段，?8..11 核对账号授权，?12..14 核对原套餐。
const INSERT: &str = "INSERT INTO subscriptions(account_id,attempted_at,tier,failure,valid_until,
       authorized_until,confirmed_at,revision)";
const UPDATE: &str = "UPDATE subscriptions SET attempted_at=?2,failure=?4,revision=revision+1,
    confirmed_at=CASE WHEN ?4='' THEN ?2 ELSE confirmed_at END,
    valid_until=CASE WHEN ?4='' THEN ?5 ELSE valid_until END";
const MATCH: &str = " WHERE account_id=?1 AND revision=?7";
const SAME: &str = "attempted_at=?2 AND tier=?3 AND failure=?4
          AND (?4<>'' OR (confirmed_at=?2 AND valid_until IS ?5))";
const AUTHORIZED: &str = "FROM accounts WHERE id=?1
    AND revision=?8 AND session=?9 AND email=?10 AND state='available'
    AND expires_at=?11";
const SAME_PLAN: &str = " AND (plan,plan_at,plan_source)=(?12,?13,?14)";

// 手动刷新不碰自动调度字段。SQL 只组装一次，每批连接内复用预编译语句。
struct SaveSql {
    insert: String,
    manual: String,
    automatic: String,
    unchanged: String,
}
enum PlanWrite {
    Update,
    Unchanged,
    Unconfirmed,
}

impl SaveSql {
    fn new(mode: PlanWrite) -> Self {
        let (update, guard, source) = match mode {
            PlanWrite::Update => (
                format!("{UPDATE},tier=?3"),
                String::new(),
                "WHERE ?6 IS NULL".to_owned(),
            ),
            PlanWrite::Unchanged | PlanWrite::Unconfirmed => {
                let extra = if matches!(mode, PlanWrite::Unchanged) {
                    SAME_PLAN
                } else {
                    ""
                };
                let source = format!("{AUTHORIZED}{extra}");
                (
                    UPDATE.to_owned(),
                    format!(" AND EXISTS (SELECT 1 {source})"),
                    source,
                )
            }
        };
        // 首次仅返回日期时复用授权核对读到的套餐。只有在途套餐被修改才重取当前分组。
        let tier = if matches!(mode, PlanWrite::Unconfirmed) {
            "CASE WHEN plan=?12 THEN ?3 ELSE (SELECT tier FROM subscription_source WHERE account_id=?1) END"
        } else {
            "?3"
        };
        Self {
            insert: format!(
                "{INSERT} SELECT ?1,?2,{tier},?4,?5,?7,CASE WHEN ?4='' THEN ?2 ELSE 0 END,1
                {source} ON CONFLICT(account_id) DO NOTHING"
            ),
            manual: format!("{update}{MATCH} AND NOT ({SAME}){guard}"),
            unchanged: format!(
                "SELECT EXISTS(SELECT 1 FROM subscriptions{MATCH} AND {SAME}{guard})"
            ),
            automatic: format!(
                "{update},
                automatic_at=CASE WHEN ?4='' THEN ?2 ELSE automatic_at END,
                plan_at=CASE WHEN ?4='' THEN ?6 ELSE plan_at END,
                retry_from=CASE WHEN ?4='' THEN 0 ELSE ?2 END{MATCH}{guard}"
            ),
        }
    }
}
static WITH_PLAN: LazyLock<SaveSql> = LazyLock::new(|| SaveSql::new(PlanWrite::Update));
static DATE_ONLY: LazyLock<SaveSql> = LazyLock::new(|| SaveSql::new(PlanWrite::Unconfirmed));
static SAME_CONFIRMATION: LazyLock<SaveSql> = LazyLock::new(|| SaveSql::new(PlanWrite::Unchanged));

// 只有事务提交成功后才对外发布结果。同一事务可复用已准备的语句。
pub(super) fn apply(
    db: &Connection,
    config: &Config,
    job: &Job,
    result: Lookup,
    at: u64,
) -> R<Change> {
    let before = &job.account;
    let id = &before.id;
    let confirmed = job.observed_at.unwrap_or(at);
    if (before.expires != 0 && before.expires <= at)
        || (result.plan.is_some() && before.plan_at > confirmed)
    {
        return Err(STALE.into());
    }
    // 开关及套餐筛选只影响跟随全局的自动任务。更换代理才会作废所有在途请求。
    if config.blocked || config.proxy_revision != job.proxy_revision {
        return Err(STALE.into());
    }
    let slot = if job.automatic {
        if config.interval(job.period, job.tier) != job.interval {
            return Err(STALE.into());
        }
        let seconds = job.interval.ok_or(STALE)? * 60;
        if job.due.is_none_or(|due| at < due) {
            return Err(STALE.into());
        }
        Some(completed_slot(job.planned, at, seconds))
    } else {
        None
    };
    let tier = job.result_tier(result);
    let plan_changed = job.period != 0 && tier != job.tier;
    let write_plan = result.plan.filter(|&plan| {
        plan != before.plan
            || confirmed != before.plan_at
            || (job.revision.is_some() && tier != job.tier)
            || before.plan_source != "subscription"
            || before.had_plan_error
    });
    // 需要更新套餐时，由下方账号 UPDATE 直接核对会话与套餐快照。
    // 仅更新日期时，把账号校验并入订阅语句，不单独读取账号。
    let failure = result.expiry.err().map_or("", Failure::code);
    let until = result.expiry.ok().flatten();
    let authorized_until = if before.expires == 0 {
        253_402_300_799
    } else {
        before.expires
    };
    let update = job.revision.is_some();
    let new_tier = if !update && result.plan.is_none() {
        plan_tier(&before.plan)
    } else {
        tier
    };
    let values = params![
        id,
        at,
        new_tier,
        failure,
        until,
        slot,
        job.revision.unwrap_or(authorized_until),
        before.revision,
        before.session,
        before.email,
        before.expires,
        before.plan,
        before.plan_at,
        before.plan_source
    ];
    let sql = match (write_plan, result.plan) {
        (Some(_), _) => &*WITH_PLAN,
        (None, None) => &*DATE_ONLY,
        (None, Some(_)) => &*SAME_CONFIRMATION,
    };
    let statement = match (update, slot) {
        (false, _) => &sql.insert,
        (true, None) => &sql.manual,
        (true, Some(_)) => &sql.automatic,
    };
    let mut stmt = db.prepare_cached(statement).map_err(sql_error)?;
    let args = &values[..stmt.parameter_count()];
    let changed = stmt.execute(args).map_err(sql_error)?;
    drop(stmt);
    if changed == 0 {
        // 同秒、同结果的手动刷新没有任何字段需要改动。仍须区分版本冲突与真正的重复结果。
        if !update
            || slot.is_some()
            || !db
                .prepare_cached(&sql.unchanged)
                .map_err(sql_error)?
                .query_row(args, |row| row.get::<_, bool>(0))
                .map_err(sql_error)?
        {
            return Err(STALE.into());
        }
    }
    if let Some(plan) = write_plan {
        let saved = db
            .prepare_cached(
                "UPDATE accounts SET plan=?1,plan_at=?2,plan_source='subscription',plan_error=''
             WHERE id=?3 AND revision=?4 AND session=?5 AND email=?6 AND state='available'
             AND expires_at=?7 AND (plan,plan_at,plan_source)=(?8,?9,?10)",
            )
            .map_err(sql_error)?
            .execute(params![
                plan,
                confirmed,
                id,
                before.revision,
                before.session,
                before.email,
                before.expires,
                before.plan,
                before.plan_at,
                before.plan_source
            ])
            .map_err(sql_error)?;
        if saved != 1 {
            return Err(STALE.into());
        }
    }
    // 已在事务开头校验代理版本，无需让等待写入的任务保留解密后的代理地址。
    let outage = result.expiry == Err(Failure::Proxy) && !config.proxy.is_empty();
    Ok(if outage {
        Change::Page
    } else if plan_changed {
        Change::Plan
    } else {
        Change::Account
    })
}
