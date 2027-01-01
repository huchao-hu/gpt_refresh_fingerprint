//! 订阅是 GPT 账号库的可选附属数据。分页只读当前页，定时刷新只查已指定的行。
use super::{
    commit_local, open, sql_error, Connection, OpenMode, Row, Summary, NOT_FOUND, R, WRITE,
};
use crate::gpt::{
    metrics::{start as measure, Stage},
    model, now,
};
use rusqlite::{params, OptionalExtension, TransactionBehavior};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{collections::BTreeMap, path::Path};

#[path = "subscriptions/backoff.rs"]
mod backoff;
#[path = "subscriptions/counts.rs"]
mod counts;
pub(in crate::gpt) use super::DATABASE_BUSY;
pub(in crate::gpt) use counts::CountsCache;
#[path = "subscriptions/entry.rs"]
mod entry;
use entry::Stored;
#[path = "subscriptions/progress.rs"]
mod progress;
pub(in crate::gpt) use progress::read_progress;
#[path = "subscriptions/refresh.rs"]
mod refresh;
#[path = "subscriptions/schedule.rs"]
mod schedule;
#[path = "subscriptions/settings.rs"]
mod settings;
#[cfg(test)]
pub(in crate::gpt) use refresh::finish_batch;
#[cfg(test)]
use refresh::{finish, prepare, read_job};
pub(in crate::gpt) use refresh::{with_writer, Change, Job, JobReader};
pub(in crate::gpt) use schedule::scan;
#[cfg(test)]
use schedule::{due, select};
use settings::Config;
pub(in crate::gpt) use settings::{check_concurrency, limits, save_settings, Limits, Settings};

const ACCOUNT_TRIGGER: &str = include_str!("subscriptions/account_changed.sql");
const SCHEMA: &str = concat!(
    include_str!("subscriptions.sql"),
    "\n",
    include_str!("subscriptions/account_changed.sql")
);
const PLANS: [&str; 9] = [
    "FREE",
    "GO",
    "PLUS",
    "PRO",
    "TEAM",
    "BUSINESS",
    "ENTERPRISE",
    "EDU",
    "UNKNOWN",
];

// 与 subscription_source 的分组保持一致，PRO 的不同档位共用一个筛选项。
fn plan_tier(plan: &str) -> u16 {
    let group = match plan {
        "PRO 100" | "PRO 200" | "PRO 500" => "PRO",
        other => other,
    };
    1 << PLANS
        .iter()
        .position(|&name| name == group)
        .unwrap_or(PLANS.len() - 1)
}

// 前端使用 Number。只接受能精确往返的正整数，分钟乘 60 后仍可由 SQLite INTEGER 存储。
const MAX_SAFE_INTEGER: u64 = (1 << 53) - 1;
const BAD_INTERVAL: &str = "请输入有效的正整数分钟数";
const STALE: &str = "订阅设置或账号授权已变化，请刷新后重试";
pub(in crate::gpt) const BLOCKED: &str = "无法读取订阅代理，请在 GPT 账号设置中重新设置或清除";
pub(in crate::gpt) const MISSING: &str = NOT_FOUND;
pub(in crate::gpt) const NO_AUTH: &str = "当前授权不可用，请先登录 GPT 或检查 Token";
pub(in crate::gpt) const ROW_LIMIT: usize = super::page::PAGE_SIZE;
// 一组仅暂存少量加密资料，调度器据此分配读连接。
pub(in crate::gpt) const READ_GROUP: usize = 8;
// 只取已经就绪的结果，单条批量 SQL 最多绑定 64 × 15 个参数。
pub(in crate::gpt) const WRITE_GROUP: usize = 64;
const DAMAGED: &str = "此账号订阅记录异常，订阅刷新已暂停";
const INCOMPLETE: &str = "订阅数据结构不完整，请备份当前账号库后从完整备份恢复";

pub(in crate::gpt) fn storage_error(error: &str) -> bool {
    matches!(error, WRITE | super::INVALID | INCOMPLETE)
}

// 仅在上次提交失败后执行。一次极小的实际提交可检查磁盘是否恢复，成功后重新查询到期项。
pub(in crate::gpt) fn verify_write(path: &Path) -> R<()> {
    let mut db = open(path, OpenMode::UpdateExisting)?.ok_or(WRITE)?;
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(sql_error)?;
    if !installed(&tx)? {
        return Err(INCOMPLETE.into());
    }
    Config::load(&tx)?;
    tx.execute(
        "UPDATE subscription_settings SET membership_key=randomblob(16) WHERE singleton=1",
        [],
    )
    .map_err(sql_error)?;
    commit_local(tx)
}
// 即使外部工具跳过了表约束，异常行也不能影响其它账号或反复占用任务队列。
const READABLE: &str = "readable=1";

pub(super) fn installed(db: &Connection) -> R<bool> {
    schema_status(db, None).map(|(installed, _)| installed)
}

// 写入时顺带核对本模块管理的触发器。复用原有结构检查，不再单独查询 sqlite_schema。
fn schema_status(db: &Connection, expected: Option<&str>) -> R<(bool, bool)> {
    let (objects, changed) = db
        .query_row(
            "SELECT count(*),coalesce(max(CASE WHEN name='subscriptions_changed' THEN sql<>?1 END),0)
           FROM sqlite_schema WHERE
           (type='table' AND name IN ('subscription_settings','subscriptions')) OR
           (type='view' AND name='subscription_source') OR
           (type='trigger' AND name='subscriptions_changed' AND tbl_name='accounts') OR
           (type='trigger' AND name IN ('subscriptions_deleted',
             'subscription_search_added','subscription_search_changed',
             'subscription_member_added','subscription_member_removed','subscription_member_changed')) OR
           (type='index' AND name IN ('subscription_members','subscription_follow','subscription_custom'))",
            [expected],
            |row| Ok((row.get::<_, u8>(0)?, row.get::<_, bool>(1)?)),
        )
        .map_err(sql_error)?;
    match objects {
        0 => Ok((false, false)),
        13 => {
            db.prepare_cached("SELECT s.automatic_at,s.plan_at,s.retry_from,s.base_at,s.readable,c.concurrency,c.manual_concurrency,c.search_key,c.membership_key
                               FROM subscriptions s,subscription_settings c LIMIT 0")
                .map_err(|_| INCOMPLETE)?;
            Ok((true, changed))
        }
        _ => Err(INCOMPLETE.into()),
    }
}

fn init(db: &Connection) -> R<()> {
    // sqlite_schema 保存的建表语句不包含末尾分号。只在写事务中更新定义，不改动存量记录。
    let expected = ACCOUNT_TRIGGER.trim().trim_end_matches(';');
    match schema_status(db, Some(expected))? {
        (false, _) => db.execute_batch(SCHEMA).map_err(sql_error)?,
        (true, true) => {
            db.execute_batch("DROP TRIGGER main.subscriptions_changed;")
                .map_err(sql_error)?;
            db.execute_batch(ACCOUNT_TRIGGER).map_err(sql_error)?;
        }
        (true, false) => {}
    }
    Ok(())
}

fn ensure_row(db: &Connection, id: &str) -> R<()> {
    db.execute(
        "INSERT OR IGNORE INTO subscriptions(account_id,tier,authorized_until)
         SELECT account_id,tier,authorized_until FROM subscription_source WHERE account_id=?1",
        [id],
    )
    .map_err(sql_error)?;
    Ok(())
}

#[derive(Serialize, Deserialize, PartialEq, Debug, Default)]
#[serde(tag = "mode", rename_all = "camelCase", deny_unknown_fields)]
pub(in crate::gpt) enum Schedule {
    #[default]
    Off,
    Follow,
    Custom {
        minutes: u64,
    },
}

impl Schedule {
    fn period(&self) -> R<i64> {
        match self {
            Self::Off => Ok(0),
            Self::Follow => Ok(-1),
            Self::Custom { minutes } if (1..=MAX_SAFE_INTEGER).contains(minutes) => {
                Ok(*minutes as i64)
            }
            _ => Err(BAD_INTERVAL.into()),
        }
    }
    fn from_period(period: i64) -> Self {
        match period {
            -1 => Self::Follow,
            0 => Self::Off,
            _ => Self::Custom {
                minutes: period as u64,
            },
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(in crate::gpt) struct Page {
    minutes: u64,
    proxy_blocked: bool,
    proxy_set: bool,
    unavailable: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    issue: Option<&'static str>,
    items: BTreeMap<String, Item>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    plans: BTreeMap<String, PlanFields>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PlanFields {
    plan: String,
    plan_at: u64,
    plan_source: String,
    plan_error: String,
}

#[derive(Serialize, Default)]
#[serde(rename_all = "camelCase")]
struct Item {
    schedule: Schedule,
    until: Option<u64>,
    confirmed_at: u64,
    automatic_at: u64,
    retrying: bool,
    attempted_at: u64,
    failure: String,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    deferred: bool,
    pause: Option<&'static str>,
    next_at: Option<u64>,
}

impl Default for Page {
    fn default() -> Self {
        Self::new(&Config::default())
    }
}

impl Page {
    fn new(config: &Config) -> Self {
        Self {
            minutes: config.minutes,
            proxy_blocked: config.blocked,
            proxy_set: !config.proxy.is_empty(),
            unavailable: false,
            issue: None,
            items: BTreeMap::new(),
            plans: BTreeMap::new(),
        }
    }

    // 退出待核对时，持久化的 Token 可能仍有效。与调度器同步暂停，保留原订阅日期。
    pub(in crate::gpt::model) fn suspend(&mut self, id: &str) {
        let item = self.items.entry(id.to_owned()).or_default();
        item.pause = Some("authorization");
        item.deferred = false;
        item.next_at = None;
    }

    pub(super) fn unavailable(error: &str) -> Self {
        Self {
            unavailable: true,
            issue: (error == INCOMPLETE).then_some(INCOMPLETE),
            ..Self::default()
        }
    }

    fn load<'a>(
        db: &Connection,
        config: &Config,
        ids: impl Iterator<Item = &'a str>,
        at: u64,
        with_plan: bool,
    ) -> R<Self> {
        let mut page = Self::new(config);
        let mut stmt = Stored::page_statement(db, with_plan)?;
        for id in ids {
            let stored = Stored::read_with(&mut stmt, id, |row| {
                if !with_plan {
                    return Ok(());
                }
                if let Some(plan) = row.get::<_, Option<String>>("plan")? {
                    page.plans.insert(
                        id.to_owned(),
                        PlanFields {
                            plan,
                            plan_at: row.get("account_plan_at")?,
                            plan_source: row.get("plan_source")?,
                            plan_error: row.get("plan_error")?,
                        },
                    );
                }
                Ok(())
            })?;
            let item = match stored {
                Stored::Missing => continue,
                Stored::Damaged => Item {
                    pause: Some("damaged"),
                    ..Default::default()
                },
                Stored::Valid(entry) => entry.item(config, id, at),
            };
            page.items.insert(id.to_owned(), item);
        }
        Ok(page)
    }
}

pub(super) fn page(db: &Connection, accounts: &[Row<Summary>]) -> R<Option<Page>> {
    if !installed(db)? {
        return Ok(None);
    }
    let ids = accounts.iter().filter_map(|row| match row {
        Row::Normal { info, .. } => Some(info.id.as_str()),
        Row::Isolated(_) => None,
    });
    Page::load(db, &Config::load(db)?, ids, now(), false).map(Some)
}

pub(in crate::gpt) fn visible(path: &Path, ids: &[String], excluded: &[String]) -> R<Value> {
    let _rows = measure(Stage::SubscriptionRows);
    if ids.len() > ROW_LIMIT {
        return Err("仅可读取当前页的订阅信息".into());
    }
    let mut page = Page::default();
    if let Some(mut db) = open(path, OpenMode::Page { read_only: true })? {
        // 整次补读共用快照，设置、暂停原因与各账号结果保持一致。
        let txn = db.transaction().map_err(sql_error)?;
        if installed(&txn)? {
            page = Page::load(
                &txn,
                &Config::load(&txn)?,
                ids.iter().map(String::as_str),
                now(),
                true,
            )?;
        }
    }
    for id in ids.iter().filter(|id| excluded.contains(id)) {
        page.suspend(id);
    }
    serde_json::to_value(page).map_err(|_| "无法读取订阅信息".into())
}

pub(in crate::gpt) fn set_schedule(path: &Path, id: &str, schedule: Schedule) -> R<Value> {
    set_schedule_at(path, id, schedule, now())
}

fn set_schedule_at(path: &Path, id: &str, schedule: Schedule, at: u64) -> R<Value> {
    let period = schedule.period()?;
    let mut db = open(path, OpenMode::UpdateExisting)?.ok_or(NOT_FOUND)?;
    let txn = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(sql_error)?;
    init(&txn)?;
    ensure_row(&txn, id)?;
    let entry = Stored::get(&txn, id)?.ok_or(NOT_FOUND)?;
    if period != 0 && entry.authorized_until <= at {
        return Err(NO_AUTH.into());
    }
    if entry.period != period {
        // 首次指定可立即执行，之后以此刻为准。改变间隔只重新安排这一个账号。
        let seconds = if period == -1 {
            Config::load(&txn)?.minutes * 60
        } else {
            period as u64 * 60
        };
        let base = if period == 0 {
            0
        } else {
            // 极长间隔无法回溯到 Unix 纪元之前，从设置时刻开始，不能提前到期。
            at.checked_sub(seconds).unwrap_or(at)
        };
        txn.execute(
            "UPDATE subscriptions SET period=?1,plan_at=?3,retry_from=0,revision=revision+1 WHERE account_id=?2",
            params![period, id, base],
        )
        .map_err(sql_error)?;
    }
    commit_local(txn)?;
    Ok(Value::Null)
}

#[cfg(test)]
#[path = "subscriptions/tests.rs"]
mod tests;

#[cfg(test)]
#[path = "subscriptions/incremental.rs"]
mod incremental;

#[cfg(test)]
#[path = "subscriptions/plan_tests.rs"]
mod plan_tests;

#[cfg(test)]
#[path = "subscriptions/batch_tests.rs"]
mod batch_tests;
