//! 请求前只解密所选账号的一份会话。请求期间不持有数据库连接、目录锁或写事务。
use super::*;
use crate::gpt::{
    model::Session,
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

    pub fn due_at(&self) -> Option<u64> {
        self.due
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

    // 与提交使用同一秒和计划格。这里只提供唤醒时间，到点仍由调度查询核对资格。
    pub fn wake_after_commit(&self, result: Lookup, at: u64) -> Option<u64> {
        if result.expiry == Err(Failure::Authorization) {
            return None;
        }
        if !self.automatic {
            return self.due;
        }
        let seconds = self.interval? * 60;
        let base = if result.expiry.is_ok() {
            completed_slot(self.planned, at, seconds)
        } else {
            at
        };
        let next = base.saturating_add(seconds);
        (self.account.expires == 0 || next < self.account.expires).then_some(next)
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

#[path = "batch.rs"]
mod batch;
#[path = "reader.rs"]
mod reader;
pub(in crate::gpt) use reader::JobReader;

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

#[cfg(test)]
pub(in crate::gpt) fn finish_batch(
    path: &Path,
    rows: &[(&Job, Lookup)],
    at: u64,
    excluded: &[String],
    cache: &CountsCache,
    check: impl Fn(&str) -> R<()>,
) -> R<Vec<R<Change>>> {
    with_writer(path, rows.len(), |writer| {
        writer.finish(rows, at, excluded, cache, check)
    })
}

pub(in crate::gpt) struct SubscriptionWriter<'db> {
    txn: rusqlite::Transaction<'db>,
    config: Config,
    meter: Option<crate::gpt::metrics::BatchMeter>,
}

// 只在数据库和本轮配置都就绪后确定最终写入集合。事务内不等待网络或新任务。
pub(in crate::gpt) fn with_writer<T>(
    path: &Path,
    initial_rows: usize,
    write: impl FnOnce(SubscriptionWriter<'_>) -> R<T>,
) -> R<T> {
    let meter = crate::gpt::metrics::subscription_batch(Stage::SubscriptionCommit, initial_rows);
    let mut db = open(path, OpenMode::UpdateExisting)?.ok_or(NOT_FOUND)?;
    let txn = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(sql_error)?;
    init(&txn)?;
    let config = Config::load(&txn)?;
    write(SubscriptionWriter { txn, config, meter })
}

impl SubscriptionWriter<'_> {
    // 所有结果共用同一份配置和提交时间。提交成功后才发布套餐统计和完成事件。
    pub fn finish(
        self,
        rows: &[(&Job, Lookup)],
        at: u64,
        excluded: &[String],
        cache: &CountsCache,
        check: impl Fn(&str) -> R<()>,
    ) -> R<Vec<R<Change>>> {
        let Self {
            mut txn,
            config,
            mut meter,
        } = self;
        if let Some(meter) = meter.as_mut() {
            meter.set_rows(rows.len());
        }
        let results = batch::save(&mut txn, &config, rows, at, check)?;
        let outage = results.contains(&Ok(Change::Page));
        // 明细请求的代理故障也可能带有已确认的新套餐。只对确实提交的账号计算分组变化。
        let counts = if outage || results.contains(&Ok(Change::Plan)) {
            let saved = rows
                .iter()
                .zip(&results)
                .filter(|((job, _), status)| status.is_ok() && job.period != 0)
                .map(|(row, _)| row);
            if saved.clone().any(|(job, result)| {
                job.was_invalid || result.expiry == Err(Failure::Authorization)
            }) {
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
        crate::gpt::metrics::batch_committed();
        if let Some(counts) = counts {
            counts.publish();
        }
        Ok(results)
    }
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

// 单条和批量路径共用同一组计划、会话与套餐校验参数，不复制加密会话。
struct Write<'a> {
    job: &'a Job,
    at: u64,
    tier: u16,
    failure: &'static str,
    until: Option<u64>,
    slot: Option<u64>,
    version: u64,
    confirmed: u64,
    has_plan: bool,
    write_plan: Option<&'static str>,
    change: Change,
}

impl<'a> Write<'a> {
    fn new(config: &Config, job: &'a Job, result: Lookup, at: u64) -> R<Self> {
        let before = &job.account;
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
        let failure = result.expiry.err().map_or("", Failure::code);
        let until = result.expiry.ok().flatten();
        // 与 subscriptions.readable 的时间范围保持一致。单行超界不能使整组绑定失败。
        const LAST_SECOND: u64 = 253_402_300_799;
        if until.is_some_and(|value| value > LAST_SECOND) {
            return Err(super::super::INVALID.into());
        }
        let authorized_until = if before.expires == 0 {
            LAST_SECOND
        } else {
            before.expires
        };
        let update = job.revision.is_some();
        let new_tier = if !update && result.plan.is_none() {
            plan_tier(&before.plan)
        } else {
            tier
        };

        let change = if result.expiry == Err(Failure::Proxy) && !config.proxy.is_empty() {
            Change::Page
        } else if plan_changed {
            Change::Plan
        } else {
            Change::Account
        };
        Ok(Self {
            job,
            at,
            tier: new_tier,
            failure,
            until,
            slot,
            version: job.revision.unwrap_or(authorized_until),
            confirmed,
            has_plan: result.plan.is_some(),
            write_plan,
            change,
        })
    }

    // 顺序与单行 SQL 的 ?1..14 和批量 SQL 的 input 列一致。
    fn values(&self) -> [&dyn rusqlite::ToSql; 14] {
        let b = &self.job.account;
        [
            &b.id,
            &self.at,
            &self.tier,
            &self.failure,
            &self.until,
            &self.slot,
            &self.version,
            &b.revision,
            &b.session,
            &b.email,
            &b.expires,
            &b.plan,
            &b.plan_at,
            &b.plan_source,
        ]
    }

    fn one(&self, db: &Connection) -> R<Change> {
        let before = &self.job.account;
        let id = &before.id;
        let update = self.job.revision.is_some();
        let values = self.values();
        let sql = match (self.write_plan, self.has_plan) {
            (Some(_), _) => &*WITH_PLAN,
            (None, false) => &*DATE_ONLY,
            (None, true) => &*SAME_CONFIRMATION,
        };
        let statement = match (update, self.slot) {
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
                || self.slot.is_some()
                || !db
                    .prepare_cached(&sql.unchanged)
                    .map_err(sql_error)?
                    .query_row(args, |row| row.get::<_, bool>(0))
                    .map_err(sql_error)?
            {
                return Err(STALE.into());
            }
        }
        if let Some(plan) = self.write_plan {
            let saved = db
            .prepare_cached(
                "UPDATE accounts SET plan=?1,plan_at=?2,plan_source='subscription',plan_error=''
             WHERE id=?3 AND revision=?4 AND session=?5 AND email=?6 AND state='available'
             AND expires_at=?7 AND (plan,plan_at,plan_source)=(?8,?9,?10)",
            )
            .map_err(sql_error)?
            .execute(params![
                plan,
                self.confirmed,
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

        Ok(self.change)
    }
}

pub(super) fn apply(
    db: &Connection,
    config: &Config,
    job: &Job,
    result: Lookup,
    at: u64,
) -> R<Change> {
    Write::new(config, job, result, at)?.one(db)
}
