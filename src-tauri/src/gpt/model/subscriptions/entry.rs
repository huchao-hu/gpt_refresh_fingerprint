//! 分页、修改间隔和任务准备共用一条主键查询，异常行不冒充“未设置”。
use super::*;

// 分页和任务准备共用同一列顺序。LEFT JOIN 未匹配到的记录没有 readable。
pub(super) const COLUMNS: &str = "s.period,s.tier,s.revision,s.authorized_until,s.attempted_at,
    s.confirmed_at,s.valid_until,s.failure,s.readable=1,s.automatic_at,s.plan_at,s.retry_from";

pub(super) struct Entry {
    pub period: i64,
    pub tier: u16,
    pub revision: u64,
    pub authorized_until: u64,
    attempted_at: u64,
    confirmed_at: u64,
    automatic_at: u64,
    pub plan_at: u64,
    retry_from: u64,
    until: Option<u64>,
    pub failure: String,
}

pub(super) enum Stored {
    Missing,
    Damaged,
    Valid(Entry),
}

impl Stored {
    pub fn statement(db: &Connection) -> R<rusqlite::CachedStatement<'_>> {
        Self::page_statement(db, false)
    }

    // 完整列表本来就有套餐。只有局部补读才按同一编号关联账号，调度路径不做关联。
    pub fn page_statement(db: &Connection, with_plan: bool) -> R<rusqlite::CachedStatement<'_>> {
        let (columns, join) = if with_plan {
            (
                ",a.plan,a.plan_at AS account_plan_at,a.plan_source,a.plan_error",
                "LEFT JOIN accounts a ON a.id=s.account_id AND a.state<>'damaged'",
            )
        } else {
            ("", "")
        };
        let sql =
            format!("SELECT {COLUMNS}{columns} FROM subscriptions s {join} WHERE s.account_id=?1");
        db.prepare_cached(&sql).map_err(sql_error)
    }

    pub fn read(stmt: &mut rusqlite::Statement<'_>, id: &str) -> R<Self> {
        Self::read_with(stmt, id, |_| Ok(()))
    }

    pub fn from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<Self> {
        match row.get::<_, Option<bool>>(8)? {
            None => return Ok(Self::Missing),
            Some(false) => return Ok(Self::Damaged),
            Some(true) => {}
        }
        Ok(Self::Valid(Entry {
            period: row.get(0)?,
            tier: row.get(1)?,
            revision: row.get(2)?,
            authorized_until: row.get(3)?,
            attempted_at: row.get(4)?,
            confirmed_at: row.get(5)?,
            until: row.get(6)?,
            failure: row.get(7)?,
            automatic_at: row.get(9)?,
            plan_at: row.get(10)?,
            retry_from: row.get(11)?,
        }))
    }

    pub fn read_with(
        stmt: &mut rusqlite::Statement<'_>,
        id: &str,
        extra: impl FnOnce(&rusqlite::Row<'_>) -> rusqlite::Result<()>,
    ) -> R<Self> {
        use rusqlite::Error;
        match stmt.query_row([id], |row| {
            let entry = Self::from_row(row)?;
            if matches!(entry, Self::Valid(_)) {
                extra(row)?;
            }
            Ok(entry)
        }) {
            Ok(entry) => Ok(entry),
            Err(Error::QueryReturnedNoRows) => Ok(Self::Missing),
            Err(
                Error::FromSqlConversionFailure(..)
                | Error::InvalidColumnType(..)
                | Error::IntegralValueOutOfRange(..),
            ) => Ok(Self::Damaged),
            Err(err) => Err(sql_error(err)),
        }
    }

    pub fn get(db: &Connection, id: &str) -> R<Option<Entry>> {
        let mut statement = Self::statement(db)?;
        match Self::read(&mut statement, id)? {
            Self::Damaged => Err(DAMAGED.into()),
            Self::Missing => Ok(None),
            Self::Valid(entry) => Ok(Some(entry)),
        }
    }
}

impl Entry {
    // 页面展示的下次执行时间也用于请求发出前的二次核对。
    pub fn item(self, config: &Config, id: &str, at: u64) -> Item {
        let Self {
            period,
            tier,
            authorized_until,
            attempted_at,
            confirmed_at,
            automatic_at,
            plan_at,
            retry_from,
            until,
            failure,
            ..
        } = self;
        let mut pause = if authorized_until <= at || failure == "authorization" {
            Some("authorization")
        } else if config.blocked {
            Some("proxy")
        } else if period == -1 && !config.enabled {
            Some("global")
        } else if period == -1 && config.plans & tier == 0 {
            Some("plan")
        } else {
            None
        };
        let seconds = config
            .interval(period, tier)
            .filter(|_| pause.is_none())
            .map(|m| m * 60);
        let base = plan_at.max(retry_from);
        let retry = seconds.and_then(|s| config.backoff.retry(id, period, tier, base, s));
        // 手动确认不推进自动计划。代理故障后已经单独查过的账号优先展示自己的最新结果。
        let deferred = retry
            .zip(seconds)
            .is_some_and(|(next, interval)| attempted_at < next.saturating_sub(interval));
        let next_at = retry
            .or_else(|| seconds.map(|s| base.saturating_add(s)))
            .filter(|&next| next < authorized_until);
        if seconds.is_some() && next_at.is_none() {
            pause = Some("expiry");
        }
        Item {
            schedule: Schedule::from_period(period),
            until,
            confirmed_at,
            automatic_at,
            retrying: retry_from > 0 || retry.is_some(),
            attempted_at,
            failure,
            deferred,
            pause,
            next_at,
        }
    }
}
