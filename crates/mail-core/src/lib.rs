//! 独立邮箱：地址、消息、任务与导入。
mod api;
mod dashboard;
mod icloud;
mod imap;
mod import;
mod jobs;
pub mod migration;
#[cfg(test)]
mod perf_tests;
mod provider;
mod receive;
mod routing;
mod schedule;
mod storage;
#[cfg(test)]
mod tests;
pub mod vault;
mod wait;

pub use api::Files;
use fs2::FileExt;
use rusqlite::{Connection, OpenFlags};
use serde_json::Value;
use std::{
    collections::HashMap,
    fs::{File, OpenOptions},
    path::Path,
    sync::{
        atomic::{AtomicBool, AtomicI64, Ordering},
        Arc, Mutex, MutexGuard,
    },
    time::{Duration, Instant},
};

pub const MAX_PACKAGE: u64 = 32 * 1024 * 1024;
pub fn now() -> i64 {
    chrono::Utc::now().timestamp_millis()
}
pub fn id() -> String {
    uuid::Uuid::new_v4().to_string()
}
fn email_key(email: &str) -> std::result::Result<String, String> {
    let key = email.trim().to_lowercase();
    let (local, domain) = key.split_once('@').ok_or("邮箱地址格式不正确")?;
    if key.len() > 320
        || local.is_empty()
        || local.len() > 64
        || !domain.contains('.')
        || domain.split('.').any(|s| {
            s.is_empty()
                || s.starts_with('-')
                || s.ends_with('-')
                || !s.chars().all(|c| c.is_alphanumeric() || c == '-')
        })
        || local.starts_with('.')
        || local.ends_with('.')
        || local.contains("..")
        || local
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || "<>(),;:*".contains(c))
    {
        return Err("邮箱地址格式不正确".into());
    }
    Ok(key)
}

#[derive(Debug)]
pub struct Error(String);
pub fn db_error(e: rusqlite::Error) -> String {
    use rusqlite::ErrorCode;
    match e.sqlite_error_code() {
        Some(ErrorCode::ConstraintViolation) => "地址或记录重复、已移除或归属不一致，请核对",
        Some(ErrorCode::DiskFull) => "磁盘空间不足，未完成写入",
        Some(ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked) => "邮箱库正在使用，请稍后重试",
        _ if matches!(e, rusqlite::Error::QueryReturnedNoRows) => "没有找到对应的邮箱记录",
        _ => "无法读取或写入本机邮箱库，请检查文件和权限",
    }
    .into()
}
impl From<rusqlite::Error> for Error {
    fn from(e: rusqlite::Error) -> Self {
        Self(db_error(e))
    }
}
impl From<String> for Error {
    fn from(e: String) -> Self {
        Self(e)
    }
}
impl From<&str> for Error {
    fn from(e: &str) -> Self {
        Self(e.to_owned())
    }
}
impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}
impl std::error::Error for Error {}
type Result<T> = std::result::Result<T, Error>;

/// 单写连接。大批量导入提交期间临时提供只读连接，其他写入仍排队。
pub struct Mailbox {
    db: Mutex<Connection>,
    import_reads: Mutex<Option<Connection>>,
    receipt_pages: receive::ReceiptPages,
    _writer: Option<File>,
    read_only: bool,
    active: Mutex<usize>,
    paused: AtomicBool,
    draining: AtomicBool,
    jobs: Mutex<HashMap<String, Arc<jobs::Control>>>,
    notify: Box<dyn Fn(Value) + Send + Sync>,
    preview: Mutex<api::PreviewSlot>,
    clock: Mutex<schedule::Clock>,
    cloud_scan_at: AtomicI64,
    cloud_worker: AtomicBool,
    cloud_renewed: std::sync::Condvar,
    rearchiving: AtomicBool,
    scheduler_wake: std::sync::Condvar,
}
struct Permit(Arc<Mailbox>);
impl Drop for Permit {
    fn drop(&mut self) {
        *self.0.active.lock().unwrap_or_else(|e| e.into_inner()) -= 1
    }
}

impl Mailbox {
    fn writer_lock(dir: &Path) -> Result<Option<File>> {
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .read(true)
            .write(true)
            .open(dir.join("writer.lock"))
            .map_err(|_| "无法打开邮箱写入锁")?;
        Ok(FileExt::try_lock_exclusive(&lock).is_ok().then_some(lock))
    }

    pub fn open(
        dir: &Path,
        primary: bool,
        notify: impl Fn(Value) + Send + Sync + 'static,
    ) -> Result<Arc<Self>> {
        let writer = if primary {
            std::fs::create_dir_all(dir).map_err(|_| "无法创建邮箱数据目录")?;
            Self::writer_lock(dir)?
        } else {
            None
        };
        let read_only = writer.is_none();
        let path = dir.join("mail.sqlite3");
        let mut db = if read_only {
            Connection::open_with_flags(path, OpenFlags::SQLITE_OPEN_READ_ONLY)
                .map_err(|_| "只读实例未发现可用邮箱库，请在主窗口使用邮箱")?
        } else {
            Connection::open(path)?
        };
        storage::init(&mut db, read_only)?;
        if !read_only {
            jobs::recover(&mut db)?;
        }
        let mailbox = Arc::new(Self {
            db: Mutex::new(db),
            import_reads: Mutex::default(),
            receipt_pages: receive::ReceiptPages::default(),
            _writer: writer,
            read_only,
            active: Mutex::new(0),
            paused: AtomicBool::new(false),
            draining: AtomicBool::new(false),
            jobs: Mutex::default(),
            preview: Mutex::default(),
            notify: Box::new(notify),
            clock: Mutex::default(),
            cloud_scan_at: AtomicI64::new(now() + 5_000),
            cloud_worker: AtomicBool::new(false),
            cloud_renewed: std::sync::Condvar::new(),
            rearchiving: AtomicBool::new(false),
            scheduler_wake: std::sync::Condvar::new(),
        });
        if !read_only {
            mailbox.recover_rearchive()?;
        }
        Ok(mailbox)
    }
    pub fn read_only(&self) -> bool {
        self.read_only
    }
    fn db(&self) -> Result<MutexGuard<'_, Connection>> {
        self.db
            .lock()
            .map_err(|_| "邮箱库暂不可用，请重新打开程序".into())
    }
    fn read<T>(&self, query: impl FnOnce(&Connection) -> Result<T>) -> Result<T> {
        if let Ok(db) = self.db.try_lock() {
            return query(&db);
        }
        if let Some(reader) = self
            .import_reads
            .lock()
            .map_err(|_| "邮箱库暂不可用")?
            .as_ref()
        {
            return query(reader);
        }
        query(&*self.db()?)
    }
    fn enter(self: &Arc<Self>) -> Result<Permit> {
        self.acquire(false)
    }
    fn enter_request(self: &Arc<Self>) -> Result<Permit> {
        self.acquire(true)
    }
    fn acquire(self: &Arc<Self>, request: bool) -> Result<Permit> {
        let mut n = self.active.lock().map_err(|_| "邮箱正在退出")?;
        if self.paused.load(Ordering::SeqCst) {
            return Err("邮箱正在退出或更新".into());
        }
        // 迁移只拦截新命令和定时调度。已登记任务仍可交给子线程并正常写回结果。
        if (request || *n == 0) && self.draining.load(Ordering::SeqCst) {
            return Err("正在迁移应用数据，请稍后再试".into());
        }
        *n += 1;
        Ok(Permit(Arc::clone(self)))
    }
    pub fn pause(&self, timeout: Duration) -> bool {
        self.paused.store(true, Ordering::SeqCst);
        if let Ok(jobs) = self.jobs.lock() {
            for stop in jobs.values() {
                stop.cancel()
            }
        }
        let start = Instant::now();
        loop {
            if self.active.lock().is_ok_and(|v| *v == 0) {
                return true;
            }
            if start.elapsed() >= timeout {
                return false;
            }
            std::thread::sleep(Duration::from_millis(25))
        }
    }
    pub fn resume(self: &Arc<Self>) {
        if self.draining.swap(false, Ordering::SeqCst) && !self.paused.load(Ordering::SeqCst) {
            return;
        }
        if let Ok(mut clock) = self.clock.lock() {
            *clock = schedule::Clock::default()
        }
        self.paused.store(false, Ordering::SeqCst);
        if !self.read_only {
            let _ = self.recover_rearchive();
        }
    }
}
