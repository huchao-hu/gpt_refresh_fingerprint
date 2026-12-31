//! 通常只读取到期队首。在同一时刻直接按授权时间定位，失效记录分散时再切到授权索引。
use super::*;

// 负数是跟随全局的套餐位，正数是自定义分钟数。0 在查询时代表全部自定义周期。
const ACTIVE: &str = "authorized_until>0 AND failure<>'authorization' AND readable=1";
const CUSTOM: &str = "base_at + period * 60";
// 同时到期时授权先失效的优先，再按账号编号稳定排序。
type Candidate = (u64, u64, String);

fn followers(config: &Config) -> impl Iterator<Item = (i64, u64)> + '_ {
    (0..PLANS.len())
        .map(|i| 1u16 << i)
        .filter(|tier| config.enabled && config.plans & tier != 0)
        .map(|tier| (-i64::from(tier), config.minutes * 60))
}

// 仅在代理故障或队首大量失效时需要枚举周期。每次跳过同一周期的全部记录。
fn periods(db: &Connection) -> R<Vec<i64>> {
    let mut stmt = db
        .prepare(
            "SELECT period FROM subscriptions INDEXED BY subscription_members
         WHERE period>?1 AND period<>0 AND readable=1 ORDER BY period LIMIT 1",
        )
        .map_err(sql_error)?;
    let mut result = Vec::new();
    let mut previous = 0;
    while let Some(period) = stmt
        .query_row([previous], |r| r.get::<_, i64>(0))
        .optional()
        .map_err(sql_error)?
    {
        result.push(period);
        previous = period;
    }
    Ok(result)
}

pub(super) fn groups(db: &Connection, config: &Config) -> R<Vec<(i64, u64)>> {
    Ok(followers(config)
        .chain(periods(db)?.into_iter().map(|p| (p, p as u64 * 60)))
        .collect())
}

// 每个索引按自身顺序给出至多一批；全局只保留最早的 slots 项。排除名单只编码一次。
struct Candidates {
    at: u64,
    slots: usize,
    skip: String,
    first: std::collections::BTreeSet<Candidate>,
}

impl Candidates {
    fn upper(&self) -> u64 {
        if self.first.len() == self.slots {
            self.first.last().unwrap().0
        } else {
            self.at
        }
    }

    fn push(&mut self, candidate: Candidate) {
        if self.first.len() == self.slots
            && self.first.last().is_some_and(|tail| &candidate >= tail)
        {
            return;
        }
        self.first.insert(candidate);
        if self.first.len() > self.slots {
            self.first.pop_last();
        }
    }

    fn collect(&mut self, mut rows: rusqlite::Rows<'_>, seconds: u64) -> R<usize> {
        let mut count = 0;
        while let Some(row) = rows.next().map_err(sql_error)? {
            let base: u64 = row.get(0).map_err(sql_error)?;
            self.push((
                base + seconds,
                row.get(1).map_err(sql_error)?,
                row.get(2).map_err(sql_error)?,
            ));
            count += 1;
        }
        Ok(count)
    }
}

struct Queue<'db> {
    db: &'db Connection,
    head: rusqlite::Statement<'db>,
    bucket: rusqlite::Statement<'db>,
    clock: &'static str,
    filter: &'static str,
}

impl<'db> Queue<'db> {
    fn new(db: &'db Connection, custom: bool) -> R<Self> {
        let (clock, filter) = if custom {
            (CUSTOM, "period>0")
        } else {
            ("base_at", "period=-1 AND tier=?1")
        };
        let head = db
            .prepare(&format!(
                "SELECT {clock} FROM subscriptions WHERE {filter} AND {ACTIVE}
             AND {clock} BETWEEN ?2 AND ?3 ORDER BY {clock} LIMIT 1"
            ))
            .map_err(sql_error)?;
        // 动态下限写在 >0 之前，SQLite 的 SeekGT 才会从有效授权的起点开始。
        let bucket = db
            .prepare(&format!(
                "SELECT {clock},authorized_until,account_id FROM subscriptions WHERE {filter}
             AND {clock}=?2 AND authorized_until>?3 AND {ACTIVE}
             AND (?4='[]' OR account_id NOT IN (SELECT value FROM json_each(?4)))
             ORDER BY authorized_until,account_id LIMIT ?5"
            ))
            .map_err(sql_error)?;
        Ok(Self {
            db,
            head,
            bucket,
            clock,
            filter,
        })
    }

    // 用授权索引上的小样本决定向前看多远。样本只决定成本，不用于判断资格。
    // 空队列或有效项很少时尽早转到授权索引，避免每次轮询都扫过长串失效日期。
    fn lookahead(&self, key: i64, at: u64) -> R<usize> {
        let scope = if key == 0 {
            "period=(SELECT period FROM subscriptions INDEXED BY subscription_members
                 WHERE period<>0 AND period>0 ORDER BY period LIMIT 1)
             AND tier IN (1,2,4,8,16,32,64,128,256)"
        } else {
            "period=-1 AND tier=?1"
        };
        let sql = format!(
            "SELECT EXISTS(
            SELECT 1 FROM subscriptions INDEXED BY subscription_members
            WHERE period<>0 AND {scope} AND authorized_until>?2 AND failure<>'authorization'
            LIMIT 1 OFFSET 127)"
        );
        let dense: bool = self
            .db
            .prepare_cached(&sql)
            .map_err(sql_error)?
            .query_row(params![key, at], |r| r.get(0))
            .map_err(sql_error)?;
        Ok(if dense { 65_536 } else { 256 })
    }

    // 跳过整个已失效时间点后，少量分散失效先在到期索引就近查找。
    fn nearby(&self, key: i64, lower: u64, upper: u64, at: u64, skip: &str) -> R<Option<u64>> {
        let (clock, filter) = (self.clock, self.filter);
        let limit = self.lookahead(key, at)?;
        let sql = format!(
            "SELECT moment FROM (
            SELECT {clock} AS moment,authorized_until,account_id FROM subscriptions
            WHERE {filter} AND {ACTIVE} AND {clock} BETWEEN ?2 AND ?3
            ORDER BY {clock} LIMIT ?6
        ) WHERE authorized_until>?4 AND (?5='[]' OR account_id NOT IN (SELECT value FROM json_each(?5)))
        LIMIT 1"
        );
        self.db
            .prepare_cached(&sql)
            .map_err(sql_error)?
            .query_row(params![key, lower, upper, at, skip, limit], |r| r.get(0))
            .optional()
            .map_err(sql_error)
    }

    fn collect(&mut self, key: i64, lower: u64, seconds: u64, batch: &mut Candidates) -> R<()> {
        let Some(upper) = batch.upper().checked_sub(seconds) else {
            return Ok(());
        };
        if lower > upper {
            return Ok(());
        }
        let mut time = self
            .head
            .query_row(params![key, lower, upper], |r| r.get::<_, u64>(0))
            .optional()
            .map_err(sql_error)?;
        while let Some(t) = time {
            // 同一时间点用授权日期直接跳过已失效的前缀，常见的整批到期只需一次范围读取。
            let rows = self
                .bucket
                .query(params![key, t, batch.at, &batch.skip, batch.slots])
                .map_err(sql_error)?;
            let taken = batch.collect(rows, seconds)?;
            if taken == batch.slots || t >= upper {
                return Ok(());
            }
            let start = t + 1;
            if taken > 0 {
                // 到期时间分散时，从下一个时间点按覆盖索引顺序补齐，避免为每个编号重新查找队首。
                let (clock, filter) = (self.clock, self.filter);
                let end = upper.min(batch.upper().saturating_sub(seconds));
                if start > end {
                    return Ok(());
                }
                let mut statement=self.db.prepare_cached(&format!(
                    "SELECT {clock},authorized_until,account_id FROM subscriptions
                     WHERE {filter} AND {ACTIVE} AND {clock} BETWEEN ?2 AND ?3
                     AND authorized_until>?4 AND (?5='[]' OR account_id NOT IN (SELECT value FROM json_each(?5)))
                     ORDER BY {clock},authorized_until,account_id LIMIT ?6"
                )).map_err(sql_error)?;
                let rows = statement
                    .query(params![
                        key,
                        start,
                        end,
                        batch.at,
                        &batch.skip,
                        batch.slots - taken
                    ])
                    .map_err(sql_error)?;
                batch.collect(rows, seconds)?;
                return Ok(());
            }
            time = self.nearby(key, start, upper, batch.at, &batch.skip)?;
            if time.is_none() {
                time = valid_time(self.db, key, start, upper, batch.at, &batch.skip)?;
            }
        }
        Ok(())
    }
}

// 只走名单覆盖索引，无需读取所有订阅行或对账号排序。范围条件先定位授权仍有效的部分。
fn valid_time(
    db: &Connection,
    tier: i64,
    lower: u64,
    upper: u64,
    at: u64,
    skip: &str,
) -> R<Option<u64>> {
    let condition = "authorized_until>?4 AND failure<>'authorization' AND readable=1
        AND (?5='[]' OR account_id NOT IN (SELECT value FROM json_each(?5)))";
    if tier != 0 {
        let sql = format!(
            "SELECT min(base_at) FROM subscriptions INDEXED BY subscription_members
             WHERE period<>0 AND period=-1 AND tier=?1 AND {condition} AND base_at BETWEEN ?2 AND ?3"
        );
        return db
            .prepare_cached(&sql)
            .map_err(sql_error)?
            .query_row(params![tier, lower, upper, at, skip], |r| r.get(0))
            .map_err(sql_error);
    }
    let sql = format!(
        "SELECT min({CUSTOM}) FROM subscriptions INDEXED BY subscription_members
        WHERE period<>0 AND period=?1 AND tier IN (1,2,4,8,16,32,64,128,256)
          AND {condition} AND {CUSTOM} BETWEEN ?2 AND ?3"
    );
    let mut stmt = db.prepare_cached(&sql).map_err(sql_error)?;
    let mut best = None;
    for period in periods(db)? {
        let t = stmt
            .query_row(params![period, lower, upper, at, skip], |r| {
                r.get::<_, Option<u64>>(0)
            })
            .map_err(sql_error)?;
        if let Some(t) = t {
            best = Some(best.map_or(t, |old: u64| old.min(t)));
        }
    }
    Ok(best)
}

// 仅当代理故障使不同周期的重试时间分开时逐周期核对，避免一次故障阻断较短周期。
fn custom(db: &Connection, config: &Config, batch: &mut Candidates) -> R<()> {
    let at = batch.at;
    let mut lower = 0;
    if config.backoff.has_custom(at) {
        let groups = periods(db)?;
        let cutoff = |p: i64| {
            let seconds = p as u64 * 60;
            let start = config.backoff.lower_bound(p, at, seconds);
            if start == 0 {
                0
            } else {
                start + seconds
            }
        };
        let Some(&first) = groups.first() else {
            return Ok(());
        };
        lower = cutoff(first);
        if groups.iter().any(|&p| cutoff(p) != lower) {
            let mut stmt = db.prepare(&format!(
                "SELECT {CUSTOM},authorized_until,account_id FROM subscriptions INDEXED BY subscription_members
                 WHERE period<>0 AND period=?1 AND {CUSTOM} BETWEEN ?2 AND ?3
                 AND authorized_until>?3 AND failure<>'authorization' AND {READABLE}
                 AND (?4='[]' OR account_id NOT IN (SELECT value FROM json_each(?4)))
                 ORDER BY 1,2,3 LIMIT ?5"
            )).map_err(sql_error)?;
            for period in groups {
                let rows = stmt
                    .query(params![
                        period,
                        cutoff(period),
                        at,
                        &batch.skip,
                        batch.slots
                    ])
                    .map_err(sql_error)?;
                batch.collect(rows, 0)?;
            }
            return Ok(());
        }
    }
    Queue::new(db, true)?.collect(0, lower, 0, batch)
}

fn candidates(
    db: &Connection,
    config: &Config,
    at: u64,
    excluded: &[String],
    slots: usize,
) -> R<Vec<String>> {
    let mut batch = Candidates {
        at,
        slots,
        skip: serde_json::to_string(excluded).map_err(|_| STALE)?,
        first: Default::default(),
    };
    custom(db, config, &mut batch)?;
    if config.enabled && config.plans != 0 {
        let mut queue = Queue::new(db, false)?;
        for (key, seconds) in followers(config) {
            let lower = config.backoff.lower_bound(key, at, seconds);
            queue.collect(-key, lower, seconds, &mut batch)?;
        }
    }
    // 退出待核对等账号在故障时未参与，解除限制后仍按原时间运行。
    let mut exceptions = config
        .backoff
        .exceptions(at, config.minutes)
        .filter(|id| !excluded.iter().any(|s| s == id))
        .peekable();
    if exceptions.peek().is_some() {
        let mut stmt = Stored::statement(db)?;
        for id in exceptions {
            if let Stored::Valid(entry) = Stored::read(&mut stmt, id)? {
                let authorized = entry.authorized_until;
                if let Some(next) = entry.item(config, id, at).next_at.filter(|&t| t <= at) {
                    batch.push((next, authorized, id.to_owned()));
                }
            }
        }
    }
    Ok(batch.first.into_iter().map(|(_, _, id)| id).collect())
}

// 按队列实际需求领取编号。当前窗口之外的到期账号仍保留在索引中。
pub(in crate::gpt) fn select(
    path: &Path,
    at: u64,
    excluded: Vec<String>,
    slots: usize,
) -> R<Vec<String>> {
    if slots == 0 {
        return Ok(Vec::new());
    }
    let Some(mut db) = open(path, OpenMode::Page { read_only: true })? else {
        return Ok(Vec::new());
    };
    let txn = db.transaction().map_err(sql_error)?;
    if !installed(&txn)? {
        return Ok(Vec::new());
    }
    let config = Config::load(&txn)?;
    if config.blocked {
        return Ok(Vec::new());
    }
    candidates(&txn, &config, at, &excluded, slots)
}

#[cfg(test)]
pub(in crate::gpt) fn due(path: &Path, at: u64, excluded: &[String]) -> R<Option<String>> {
    Ok(select(path, at, excluded.to_vec(), 1)?.pop())
}
