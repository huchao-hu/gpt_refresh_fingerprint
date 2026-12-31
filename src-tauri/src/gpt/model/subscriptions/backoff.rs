//! 代理故障按刷新周期记录。跟随全局按套餐分组，自定义按分钟分组。
//! 只推迟当时已经到期的任务。未请求的账号保留真实的尝试时间、结果和版本。
use super::*;

#[derive(Default, Serialize, Deserialize)]
pub(super) struct Backoff(BTreeMap<i64, Window>);

#[derive(Serialize, Deserialize)]
struct Window {
    failed_at: u64,
    cutoff: u64,
    #[serde(default, skip_serializing_if = "std::collections::BTreeSet::is_empty")]
    excluded: std::collections::BTreeSet<String>,
}

fn scope(period: i64, tier: u16) -> i64 {
    if period == -1 {
        -i64::from(tier)
    } else {
        period
    }
}

impl Backoff {
    pub fn window(&self, key: i64) -> Option<(u64, u64, &std::collections::BTreeSet<String>)> {
        self.0
            .get(&key)
            .map(|w| (w.cutoff, w.failed_at, &w.excluded))
    }

    pub fn load(db: &Connection, revision: u64) -> R<Self> {
        // 故障记录按需创建。正常使用默认网络时不需要访问此表。
        let exists: bool = db
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_schema
                               WHERE name='subscription_backoff' AND type='table')",
                [],
                |r| r.get(0),
            )
            .map_err(sql_error)?;
        if !exists {
            return Ok(Self::default());
        }
        let raw: Option<String> = db
            .query_row(
                "SELECT windows FROM subscription_backoff WHERE singleton=1 AND proxy_revision=?1",
                [revision],
                |r| r.get(0),
            )
            .optional()
            .map_err(sql_error)?;
        raw.map_or_else(
            || Ok(Self::default()),
            |s| serde_json::from_str(&s).map_err(|_| "订阅代理暂停记录无法读取".into()),
        )
    }

    // 调度、准备请求和界面用相同的时间边界。已在途的成功写入会自然越过 cutoff。
    pub fn retry(&self, id: &str, period: i64, tier: u16, last: u64, seconds: u64) -> Option<u64> {
        let window = self.0.get(&scope(period, tier))?;
        (last <= window.cutoff && !window.excluded.contains(id))
            .then(|| window.failed_at.saturating_add(seconds))
    }

    pub fn lower_bound(&self, key: i64, at: u64, seconds: u64) -> u64 {
        self.0
            .get(&key)
            .filter(|w| w.failed_at.saturating_add(seconds) > at)
            .map_or(0, |w| w.cutoff.saturating_add(1))
    }

    pub fn has_custom(&self, at: u64) -> bool {
        self.0
            .keys()
            .any(|&key| key > 0 && self.lower_bound(key, at, (key as u64).saturating_mul(60)) > 0)
    }

    // 窗口内已到期的记录无法从未来队首看到，窗口结束时必须重新核对。
    pub fn next_retry(&self, at: u64, config: &Config) -> Option<u64> {
        self.0
            .iter()
            .filter_map(|(&key, window)| {
                let minutes = if key < 0 {
                    config.interval(-1, key.unsigned_abs() as u16)?
                } else {
                    key as u64
                };
                window
                    .failed_at
                    .checked_add(minutes.checked_mul(60)?)
                    .filter(|&t| t > at)
            })
            .min()
    }

    pub fn exceptions(&self, at: u64, minutes: u64) -> impl Iterator<Item = &str> {
        self.0
            .iter()
            .filter(move |&(&key, w)| {
                let seconds = if key < 0 {
                    minutes * 60
                } else {
                    (key as u64).saturating_mul(60)
                };
                w.failed_at.saturating_add(seconds) > at
            })
            .flat_map(|(_, w)| w.excluded.iter().map(String::as_str))
    }

    pub fn record(db: &Connection, config: Config, at: u64, excluded: &[String]) -> R<()> {
        let groups = schedule::groups(db, &config)?;
        if groups.is_empty() {
            return Ok(());
        }
        let mut windows = config.backoff.0;
        // 保留各组自己的重试窗口，不能用固定一天清掉多日间隔的故障记录。
        windows.retain(|&key, w| {
            let minutes = if key < 0 { config.minutes } else { key as u64 };
            w.failed_at.saturating_add(minutes.saturating_mul(60)) > at
        });
        for (key, seconds) in groups {
            let Some(cutoff) = at.checked_sub(seconds) else {
                continue;
            };
            // 连续失败时将新到期的账号一并暂停，但不把原定重试点反复往后推。
            let failed_at = windows
                .get(&key)
                .filter(|w| w.failed_at.saturating_add(seconds) > at)
                .map_or(at, |w| w.failed_at);
            windows.insert(
                key,
                Window {
                    failed_at,
                    cutoff,
                    excluded: Default::default(),
                },
            );
        }
        // 待核对退出等排除项只记录在所属分组中，不复制整份名单。
        if !excluded.is_empty() {
            let mut statement = db
                .prepare(&format!(
                    "SELECT period,tier FROM subscriptions WHERE account_id=?1 AND {READABLE}"
                ))
                .map_err(sql_error)?;
            for id in excluded {
                let key = statement
                    .query_row([id], |r| Ok(scope(r.get(0)?, r.get(1)?)))
                    .optional()
                    .map_err(sql_error)?;
                if let Some(w) = key.and_then(|key| windows.get_mut(&key)) {
                    w.excluded.insert(id.clone());
                }
            }
        }
        let raw = serde_json::to_string(&windows).map_err(|_| WRITE)?;
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS subscription_backoff (
            singleton INTEGER PRIMARY KEY CHECK(singleton=1),
            proxy_revision INTEGER NOT NULL, windows TEXT NOT NULL
        ) STRICT",
        )
        .map_err(sql_error)?;
        db.execute(
            "INSERT INTO subscription_backoff(singleton,proxy_revision,windows)
                    VALUES (1,?1,?2) ON CONFLICT(singleton) DO UPDATE SET
                      proxy_revision=excluded.proxy_revision,windows=excluded.windows",
            params![config.proxy_revision, raw],
        )
        .map_err(sql_error)?;
        Ok(())
    }
}
