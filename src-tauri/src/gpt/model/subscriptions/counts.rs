//! 只保留一份已核对的套餐汇总。小名单随设置返回，大名单首次打开先返回可编辑配置。
use super::super::{version_key, CountScope};
use super::*;
use std::sync::{Mutex, TryLockError};

#[derive(Clone, Serialize)]
pub(super) struct Bucket {
    custom: bool,
    plan: &'static str,
    total: u64,
    invalid: u64,
}

struct Snapshot {
    key: [u8; 32],
    at: u64,
    expires: u64,
    counts: Vec<Bucket>,
}

impl Snapshot {
    fn current(&self, key: Option<[u8; 32]>, at: u64) -> bool {
        key == Some(self.key) && (self.at..self.expires).contains(&at)
    }

    fn move_valid(&mut self, custom: bool, from: u16, to: u16) -> Option<()> {
        let old = *PLANS.get(from.trailing_zeros() as usize)?;
        let new = *PLANS.get(to.trailing_zeros() as usize)?;
        let groups = &mut self.counts;
        let index = groups
            .iter()
            .position(|b| b.custom == custom && b.plan == old)?;
        if groups[index].total <= groups[index].invalid {
            return None;
        }
        groups[index].total -= 1;
        if groups[index].total == 0 {
            groups.remove(index);
        }
        if let Some(bucket) = groups
            .iter_mut()
            .find(|b| b.custom == custom && b.plan == new)
        {
            bucket.total += 1;
        } else {
            groups.push(Bucket {
                custom,
                plan: new,
                total: 1,
                invalid: 0,
            });
        }
        Some(())
    }
}

pub(super) struct PendingCounts<'a> {
    cache: &'a CountsCache,
    old: [u8; 32],
    next: Snapshot,
}

impl PendingCounts<'_> {
    pub fn publish(self) {
        // 不持有锁等待 SQLite 提交，也不覆盖刚由其它读写任务核对过的统计。
        if let Ok(mut slot) = self.cache.0.try_lock() {
            if slot
                .as_ref()
                .is_some_and(|snapshot| snapshot.key == self.old)
            {
                *slot = Some(self.next);
            }
        }
    }
}

#[derive(Default)]
pub(in crate::gpt) struct CountsCache(Mutex<Option<Snapshot>>);

impl CountsCache {
    // 仅修正同库、同版本、无排除项的热缓存。授权变化、统计忙或版本不确定时仍由原查询核算。
    pub(super) fn adjust(
        &self,
        db: &Connection,
        config: &Config,
        at: u64,
        moves: impl Iterator<Item = (bool, u16, u16)>,
    ) -> Option<PendingCounts<'_>> {
        let mut moves = moves.peekable();
        moves.peek()?;
        let old = version_key(db, config.membership_key?, &["[]"])?;
        let mut next = {
            let guard = self.0.try_lock().ok()?;
            let current = guard.as_ref().filter(|s| s.current(Some(old), at))?;
            Snapshot {
                key: old,
                at,
                expires: current.expires,
                counts: current.counts.clone(),
            }
        };
        for (custom, from, to) in moves {
            next.move_valid(custom, from, to)?;
        }
        next.counts
            .sort_unstable_by_key(|b| (plan_tier(b.plan), b.custom));
        let version = CountScope::Members.version(db)?;
        next.key = version_key(db, version, &["[]"])?;
        (next.key != old).then_some(PendingCounts {
            cache: self,
            old,
            next,
        })
    }

    pub(in crate::gpt) fn complete(
        &self,
        path: &Path,
        excluded: &[String],
        version: u64,
    ) -> R<Value> {
        let db = open(path, OpenMode::ReadOnly)?.ok_or(STALE)?;
        let counts = self.read(&db, excluded, version, false)?.ok_or(STALE)?;
        serde_json::to_value(counts).map_err(|_| STALE.into())
    }

    pub(super) fn read(
        &self,
        db: &Connection,
        excluded: &[String],
        version: u64,
        defer: bool,
    ) -> R<Option<Vec<Bucket>>> {
        // 旧弹窗的统计不阻塞新弹窗显示。后台请求串行核对，同一份快照只扫描一次。
        let mut slot = match self.0.try_lock() {
            Ok(guard) => guard,
            Err(TryLockError::WouldBlock) if defer => return Ok(None),
            Err(TryLockError::WouldBlock) => self.0.lock().unwrap_or_else(|e| e.into_inner()),
            Err(TryLockError::Poisoned(e)) => e.into_inner(),
        };
        db.pragma_update(None, "cache_size", -256)
            .map_err(sql_error)?;
        let tx = db.unchecked_transaction().map_err(sql_error)?;
        // 弹窗已在读取配置时核对结构，单独获取数字时仍需独立检查。
        if !defer && !installed(&tx)? {
            return Err(STALE.into());
        }
        let (current, membership_key): (u64, Option<[u8; 16]>) = tx
            .query_row(
                "SELECT revision,membership_key FROM subscription_settings WHERE singleton=1",
                [],
                |r| Ok((r.get(0)?, r.get(1).ok())),
            )
            .map_err(sql_error)?;
        if current != version {
            return Err(STALE.into());
        }
        let excluded = serde_json::to_string(excluded).map_err(|_| STALE)?;
        let key = membership_key.and_then(|v| version_key(&tx, v, &[&excluded]));
        let at = now();
        if let Some(cached) = slot.as_ref().filter(|entry| entry.current(key, at)) {
            return Ok(Some(cached.counts.clone()));
        }
        // 命中第 129 条就停止，不能先数全表再决定是否延后。
        if defer
            && tx
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM subscriptions INDEXED BY subscription_members
                WHERE period<>0 AND readable=1 LIMIT 1 OFFSET 128)",
                    [],
                    |r| r.get::<_, bool>(0),
                )
                .map_err(sql_error)?
        {
            return Ok(None);
        }
        let (counts, expires) = aggregate(&tx, at, &excluded)?;
        *slot = key.map(|key| Snapshot {
            key,
            at,
            expires,
            counts: counts.clone(),
        });
        Ok(Some(counts))
    }
}

fn aggregate(db: &Connection, at: u64, excluded: &str) -> R<(Vec<Bucket>, u64)> {
    let _stage = measure(Stage::SubscriptionCounts);
    // 沿覆盖索引按周期和套餐分组，每组仅查下一次授权过期的时间。
    // 待核对账号按主键修正，重复编号、已失效或未指定的行不重复计数。
    let mut stmt = db.prepare(
        "WITH buckets AS MATERIALIZED (
            SELECT tier,period,count(*) AS total,
                   count(*) FILTER (WHERE authorized_until<=?1 OR failure='authorization') AS invalid
            FROM subscriptions WHERE period<>0 AND readable=1 GROUP BY period,tier
            UNION ALL
            SELECT tier,period,0,count(*) FROM subscriptions
            WHERE account_id IN (SELECT value FROM json_each(?2))
              AND period<>0 AND readable=1 AND authorized_until>?1 AND failure<>'authorization'
            GROUP BY period,tier
         )
         SELECT period>0 AS custom,tier,sum(total),sum(invalid),
            min((SELECT s.authorized_until FROM subscriptions s
                 WHERE s.period<>0 AND s.period=b.period AND s.tier=b.tier
                   AND s.authorized_until>?1 AND s.failure<>'authorization' AND s.readable=1
                 ORDER BY s.authorized_until LIMIT 1))
         FROM buckets b
         WHERE tier BETWEEN 1 AND 256 AND (tier & (tier-1))=0
         GROUP BY tier,custom",
    ).map_err(sql_error)?;
    let mut expires = u64::MAX;
    let counts = stmt
        .query_map(params![at, excluded], |row| {
            let tier: u16 = row.get(1)?;
            if let Some(next) = row.get::<_, Option<u64>>(4)? {
                expires = expires.min(next);
            }
            Ok(Bucket {
                custom: row.get(0)?,
                plan: PLANS
                    .get(tier.trailing_zeros() as usize)
                    .copied()
                    .unwrap_or("UNKNOWN"),
                total: row.get(2)?,
                invalid: row.get(3)?,
            })
        })
        .map_err(sql_error)?
        .collect::<rusqlite::Result<_>>()
        .map_err(sql_error)?;
    Ok((counts, expires))
}

#[test]
fn statistics_expire_on_the_next_valid_authorization_or_clock_rollback() {
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch("CREATE TABLE accounts(id,plan,state,session,expires_at)")
        .unwrap();
    db.execute_batch(SCHEMA).unwrap();
    db.execute_batch(
        "INSERT INTO subscriptions(account_id,period,tier,authorized_until,failure) VALUES
         ('invalid',60,4,101,'authorization'),('disabled',0,4,102,''),
         ('first',-1,4,107,''),('other',30,8,130,''),('expired',60,4,99,'')",
    )
    .unwrap();
    let (counts, expires) = aggregate(&db, 100, "[]").unwrap();
    assert_eq!(expires, 107);
    let snapshot = Snapshot {
        key: [1; 32],
        at: 100,
        expires,
        counts,
    };
    assert!(snapshot.current(Some([1; 32]), 106));
    assert!(!snapshot.current(Some([1; 32]), 107));
    assert!(!snapshot.current(Some([1; 32]), 99));
    assert!(!snapshot.current(Some([2; 32]), 100));
    assert!(!snapshot.current(None, 100));
    let (counts, next) = aggregate(&db, 107, "[]").unwrap();
    assert_eq!(next, 130);
    assert_eq!(counts.iter().map(|v| v.invalid).sum::<u64>(), 3);
}
