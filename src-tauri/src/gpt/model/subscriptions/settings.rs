//! 全局策略与独立代理。前端只能得到是否已配置、是否需要重设，不能取回原地址。
use super::*;
use crate::gpt::valid_proxy;
use serde_json::json;
use zeroize::Zeroizing;

const VAULT_ID: &str = "subscriptions";
const VAULT_FIELD: &str = "proxy";
const BAD_PROXY: &str = "请输入有效的 HTTP 或 HTTPS 代理地址";
const DEFAULT_CHECK_CONCURRENCY: usize = 3;
fn valid_limit(n: usize) -> bool {
    n > 0 && n as u64 <= MAX_SAFE_INTEGER
}

fn valid_address(address: &str) -> bool {
    address.len() <= 2048
        && !address.chars().any(char::is_whitespace)
        && address.contains("://")
        && valid_proxy(address)
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(in crate::gpt) struct Settings {
    enabled: bool,
    minutes: u64,
    concurrency: usize,
    manual_concurrency: usize,
    batch_check_concurrency: Option<usize>,
    plans: Vec<String>,
    proxy: ProxyInput,
    version: u64,
}

#[derive(Deserialize)]
#[serde(tag = "mode", rename_all = "camelCase", deny_unknown_fields)]
enum ProxyInput {
    Default,
    Keep,
    Independent { url: String },
}

pub(super) struct Config {
    pub backoff: backoff::Backoff,
    pub enabled: bool,
    pub minutes: u64,
    pub concurrency: usize,
    pub manual_concurrency: usize,
    pub plans: u16,
    pub proxy: String,
    pub blocked: bool,
    pub proxy_revision: u64,
    pub revision: u64,
    pub membership_key: Option<[u8; 16]>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            backoff: Default::default(),
            enabled: true,
            minutes: 60,
            concurrency: 1,
            manual_concurrency: 3,
            plans: (1 << PLANS.len()) - 1,
            proxy: String::new(),
            blocked: false,
            proxy_revision: 0,
            revision: 0,
            membership_key: None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::gpt) struct Limits {
    pub automatic: usize,
    pub manual: usize,
}

// 调度器只在启动或设置改变后读取一次并发配置，避免每次手动排队时统计名单。
pub(in crate::gpt) fn limits(path: &Path) -> R<Limits> {
    let config = match open(path, OpenMode::ReadOnly)? {
        Some(db) if installed(&db)? => Config::base(&db)?,
        _ => Config::default(),
    };
    Ok(Limits {
        automatic: config.concurrency,
        manual: config.manual_concurrency,
    })
}

fn has_check_concurrency(db: &Connection) -> R<bool> {
    db.query_row(
        "SELECT EXISTS(SELECT 1 FROM pragma_table_info('subscription_settings')
         WHERE name='batch_check_concurrency')",
        [],
        |row| row.get(0),
    )
    .map_err(sql_error)
}

fn read_check_concurrency(db: &Connection) -> R<usize> {
    if !has_check_concurrency(db)? {
        return Ok(DEFAULT_CHECK_CONCURRENCY);
    }
    let limit = db
        .query_row(
            "SELECT batch_check_concurrency FROM subscription_settings WHERE singleton=1",
            [],
            |row| row.get(0),
        )
        .map_err(sql_error)?;
    valid_limit(limit)
        .then_some(limit)
        .ok_or_else(|| "批量检查并发设置无效".into())
}

pub(in crate::gpt) fn check_concurrency(path: &Path) -> R<usize> {
    match open(path, OpenMode::ReadOnly)? {
        Some(db) => read_check_concurrency(&db),
        None => Ok(DEFAULT_CHECK_CONCURRENCY),
    }
}

impl Config {
    fn base(db: &Connection) -> R<Self> {
        db.query_row(
            "SELECT enabled,minutes,plans,proxy,proxy_blocked,revision,proxy_revision,concurrency,manual_concurrency,membership_key
             FROM subscription_settings WHERE singleton=1",
            [],
            |row| {
                Ok(Self {
                    backoff: Default::default(),
                    enabled: row.get(0)?,
                    minutes: row.get(1)?,
                    plans: row.get(2)?,
                    proxy: row.get(3)?,
                    blocked: row.get(4)?,
                    revision: row.get(5)?,
                    proxy_revision: row.get(6)?,
                    concurrency: row.get(7)?,
                    manual_concurrency: row.get(8)?,
                    membership_key: row.get(9).ok(),
                })
            },
        )
        .map_err(sql_error)
        .and_then(|config| {
            if valid_limit(config.concurrency) && valid_limit(config.manual_concurrency)
                && (1..=MAX_SAFE_INTEGER).contains(&config.minutes)
            {
                Ok(config)
            } else {
                Err(INCOMPLETE.into())
            }
        })
    }

    pub fn load(db: &Connection) -> R<Self> {
        let mut config = Self::base(db)?;
        if !config.blocked && !config.proxy.is_empty() {
            config.backoff = backoff::Backoff::load(db, config.proxy_revision)?;
        }
        Ok(config)
    }

    pub fn interval(&self, period: i64, tier: u16) -> Option<u64> {
        match period {
            -1 if self.enabled && self.plans & tier != 0 => Some(self.minutes),
            1.. => Some(period as u64),
            _ => None,
        }
    }

    pub fn open_proxy(&self) -> R<Option<Zeroizing<String>>> {
        if self.blocked {
            return Err(BLOCKED.into());
        }
        if self.proxy.is_empty() {
            return Ok(None);
        }
        let mut bytes = model::decrypt(VAULT_ID, VAULT_FIELD, &self.proxy).map_err(|_| BLOCKED)?;
        let url =
            Zeroizing::new(String::from_utf8(std::mem::take(&mut *bytes)).map_err(|_| BLOCKED)?);
        if !valid_address(&url) {
            return Err(BLOCKED.into());
        }
        Ok(Some(url))
    }

    pub fn block_proxy(&self, db: &Connection) -> R<()> {
        db.execute(
            "UPDATE subscription_settings SET proxy_blocked=1,revision=revision+1,proxy_revision=proxy_revision+1
                    WHERE singleton=1 AND revision=?1 AND proxy_blocked=0",
            [self.revision],
        )
        .map_err(sql_error)?;
        Ok(())
    }

    fn view(&self, counts: Option<Vec<counts::Bucket>>, check_concurrency: usize) -> Value {
        let plans: Vec<_> = PLANS
            .iter()
            .enumerate()
            .filter_map(|(i, name)| (self.plans & (1 << i) != 0).then_some(name))
            .collect();
        json!({"enabled":self.enabled,"minutes":self.minutes,"plans":plans,"planOptions":PLANS,"version":self.revision,
               "concurrency":self.concurrency, "manualConcurrency":self.manual_concurrency,
               "batchCheckConcurrency":check_concurrency,
               "proxySet":!self.proxy.is_empty(),"proxyBlocked":self.blocked,"counts":counts})
    }
}

impl CountsCache {
    /// 普通设置读取和正在执行的统计可并行。只有原代理损坏时才需在独占锁内重新核实。
    pub(in crate::gpt) fn read_settings(
        &self,
        path: &Path,
        excluded: &[String],
    ) -> R<Option<Value>> {
        self.load_settings(path, excluded, OpenMode::ReadOnly)
    }

    pub(in crate::gpt) fn settings(&self, path: &Path, excluded: &[String]) -> R<Value> {
        self.load_settings(path, excluded, OpenMode::UpdateExisting)?
            .ok_or_else(|| BLOCKED.into())
    }

    fn load_settings(&self, path: &Path, excluded: &[String], mode: OpenMode) -> R<Option<Value>> {
        let _settings = measure(Stage::SubscriptionSettings);
        let defaults = || Some(Config::default().view(Some(Vec::new()), DEFAULT_CHECK_CONCURRENCY));
        let Some(db) = open(path, mode)? else {
            return Ok(defaults());
        };
        if !installed(&db)? {
            return Ok(defaults());
        }
        let mut config = Config::base(&db)?;
        if !config.blocked && config.open_proxy().is_err() {
            if matches!(mode, OpenMode::ReadOnly) {
                return Ok(None);
            }
            config.block_proxy(&db)?;
            config = Config::base(&db)?;
        }
        let counts = self.read(&db, excluded, config.revision, true)?;
        Ok(Some(config.view(counts, read_check_concurrency(&db)?)))
    }
}

pub(in crate::gpt) fn save_settings(path: &Path, settings: Settings) -> R<Value> {
    if !(1..=MAX_SAFE_INTEGER).contains(&settings.minutes) {
        return Err(BAD_INTERVAL.into());
    }
    if !valid_limit(settings.concurrency)
        || !valid_limit(settings.manual_concurrency)
        || settings
            .batch_check_concurrency
            .is_some_and(|limit| !valid_limit(limit))
    {
        return Err("请输入有效的正整数并发数".into());
    }
    let mut mask = 0u16;
    for name in &settings.plans {
        let index = PLANS
            .iter()
            .position(|v| v == name)
            .ok_or("请选择有效套餐")?;
        mask |= 1 << index;
    }
    let proxy = match settings.proxy {
        ProxyInput::Default => Some(String::new()),
        ProxyInput::Keep => None,
        ProxyInput::Independent { url } => {
            let url = Zeroizing::new(url);
            let address = url.trim();
            if !valid_address(address) {
                return Err(BAD_PROXY.into());
            }
            Some(model::protect(VAULT_ID, VAULT_FIELD, address.as_bytes())?)
        }
    };
    let mut db = open(path, OpenMode::CreateIfMissing)?.ok_or(WRITE)?;
    let txn = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(sql_error)?;
    init(&txn)?;
    let current = Config::base(&txn)?;
    if current.revision != settings.version {
        return Err(STALE.into());
    }
    if proxy.is_none() && (current.blocked || current.proxy.is_empty()) {
        return Err(BLOCKED.into());
    }
    let proxy = proxy.as_ref().unwrap_or(&current.proxy);
    let mut check_changed = false;
    if let Some(limit) = settings.batch_check_concurrency {
        if read_check_concurrency(&txn)? != limit {
            if !has_check_concurrency(&txn)? {
                txn.execute_batch(
                    "ALTER TABLE subscription_settings ADD COLUMN batch_check_concurrency
                     INTEGER NOT NULL DEFAULT 3 CHECK(batch_check_concurrency BETWEEN 1 AND 9007199254740991)",
                )
                .map_err(sql_error)?;
            }
            txn.execute(
                "UPDATE subscription_settings SET batch_check_concurrency=?1 WHERE singleton=1",
                [limit],
            )
            .map_err(sql_error)?;
            check_changed = true;
        }
    }
    if current.enabled != settings.enabled
        || current.minutes != settings.minutes
        || current.concurrency != settings.concurrency
        || current.manual_concurrency != settings.manual_concurrency
        || current.plans != mask
        || proxy != &current.proxy
        || current.blocked
        || check_changed
    {
        txn.execute(
            "UPDATE subscription_settings SET enabled=?1,minutes=?2,plans=?3,proxy=?4,concurrency=?5,manual_concurrency=?6,
             proxy_revision=proxy_revision+(proxy<>?4 OR proxy_blocked),
             proxy_blocked=0,revision=revision+1 WHERE singleton=1",
            params![settings.enabled, settings.minutes, mask, proxy, settings.concurrency, settings.manual_concurrency],
        )
        .map_err(sql_error)?;
    }
    commit_local(txn)?;
    Ok(Value::Null)
}
