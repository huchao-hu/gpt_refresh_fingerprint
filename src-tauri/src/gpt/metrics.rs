//! 仅在启动时显式启用。固定阶段名和数值写入标准错误，不记录账号、路径或消息内容。
use std::{cell::Cell, io::Write, sync::OnceLock, time::Instant};

#[derive(Clone, Copy, Debug)]
pub(super) enum Stage {
    OpenStore,
    InitializeStore,
    LocalCommit,
    Search,
    BuildList,
    Selection,
    TaskRead,
    SessionDecrypt,
    SessionEncrypt,
    SessionVersion,
    SessionUpdate,
    SessionList,
    SessionExit,
    SessionRecheck,
    SubscriptionSelect,
    SubscriptionSelectWait,
    SubscriptionWait,
    SubscriptionWriteWait,
    SubscriptionPrepare,
    SubscriptionLookup,
    SubscriptionCommit,
    SubscriptionRows,
    SubscriptionSettings,
    SubscriptionCounts,
    SubscriptionProgress,
    LogoutPrepare,
    LogoutRecord,
    LogoutClean,
    LogoutRestore,
    LogoutVerify,
    TaskCommit,
    ReadForEdit,
    Edit,
    Write,
    ClientPrepare,
    Request,
    ResponseRead,
    Progress,
    Report,
}

// 一条命令从头到尾在同一阻塞线程执行。任务退出时恢复线程原有计数，避免串入别的命令。
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub(super) struct Totals {
    pub preflight: usize,
    pub reads: usize,
    pub decrypts: usize,
    pub encrypts: usize,
    pub commits: usize,
    pub versions: usize,
    pub updates: usize,
    pub lists: usize,
    pub exits: usize,
    pub rechecks: usize,
    pub verified_receipts: usize,
}

thread_local! {
    static ACTIVE: Cell<Option<Totals>> = const { Cell::new(None) };
}

pub(super) struct TaskMeter(Option<Totals>);

#[derive(Clone, Copy, Default)]
pub(super) struct BatchTotals {
    pub sql: usize,
    pub writes: usize,
    pub commits: usize,
    pub savepoints: usize,
}

thread_local! {
    static SUBSCRIPTION_SQL: Cell<Option<BatchTotals>> = const { Cell::new(None) };
}

// 只统计语句类别，不保存 SQL、绑定值或账号资料。
pub(super) fn monitor_sql(conn: &mut rusqlite::Connection) {
    if (cfg!(test) || enabled()) && SUBSCRIPTION_SQL.get().is_some() {
        conn.profile(Some(|sql, _| {
            let Some(mut n) = SUBSCRIPTION_SQL.get() else {
                return;
            };
            let sql = sql.trim_start();
            n.sql += 1;
            if sql.starts_with("INSERT ")
                || sql.starts_with("UPDATE ")
                || (sql.starts_with("WITH ")
                    && (sql.contains("UPDATE subscriptions")
                        || sql.contains("UPDATE accounts")
                        || sql.contains("INSERT INTO subscriptions")))
            {
                n.writes += 1;
            }
            n.savepoints += usize::from(sql.starts_with("SAVEPOINT "));
            SUBSCRIPTION_SQL.set(Some(n));
        }));
    }
}

pub(super) struct BatchMeter {
    previous: Option<BatchTotals>,
    sample: Option<(Stage, usize, Instant)>,
}

impl BatchMeter {
    pub fn set_rows(&mut self, rows: usize) {
        if let Some((_, count, _)) = self.sample.as_mut() {
            *count = rows;
        }
    }

    fn start(sample: Option<(Stage, usize, Instant)>) -> Self {
        Self {
            previous: SUBSCRIPTION_SQL.replace(Some(BatchTotals::default())),
            sample,
        }
    }

    #[cfg(test)]
    pub fn begin() -> Self {
        Self::start(None)
    }

    #[cfg(test)]
    pub fn totals(&self) -> BatchTotals {
        SUBSCRIPTION_SQL.get().unwrap()
    }
}

// 只在显式启用诊断的读写线程中安装 SQLite 计数器，普通运行不注册回调。
pub(super) fn subscription_batch(stage: Stage, rows: usize) -> Option<BatchMeter> {
    (enabled() && SUBSCRIPTION_SQL.get().is_none())
        .then(|| BatchMeter::start(Some((stage, rows, Instant::now()))))
}

impl Drop for BatchMeter {
    fn drop(&mut self) {
        let totals = SUBSCRIPTION_SQL.replace(self.previous);
        let (Some((stage, rows, start)), Some(n)) = (self.sample, totals) else {
            return;
        };
        let micros = start.elapsed().as_micros();
        // 分开累计读组与写批次，记录的是当前批次接收的行数，包含随后被判定为过期的行。
        static SIZES: std::sync::Mutex<[(u64, u64); 2]> = std::sync::Mutex::new([(0, 0); 2]);
        let avg = {
            let mut sizes = SIZES.lock().unwrap_or_else(|e| e.into_inner());
            let (batches, sum) =
                &mut sizes[usize::from(matches!(stage, Stage::SubscriptionCommit))];
            *batches += 1;
            *sum += rows as u64;
            *sum as f64 / *batches as f64
        };
        let _= writeln!(std::io::stderr().lock(),
            "gpt_sql stage={stage:?} rows={rows} avg_rows={avg:.2} sql={} writes={} savepoints={} commits={} elapsed_us={micros}",
            n.sql,n.writes,n.savepoints,n.commits);
    }
}

pub(super) fn batch_committed() {
    if let Some(mut n) = SUBSCRIPTION_SQL.get() {
        n.commits += 1;
        SUBSCRIPTION_SQL.set(Some(n));
    }
}

impl TaskMeter {
    pub fn begin() -> Option<Self> {
        (enabled() || cfg!(test)).then(|| Self(ACTIVE.replace(Some(Totals::default()))))
    }

    #[cfg(test)]
    pub fn totals(&self) -> Totals {
        ACTIVE.get().unwrap()
    }
}

impl Drop for TaskMeter {
    fn drop(&mut self) {
        if let Some(n) = ACTIVE.replace(self.0) {
            if enabled() {
                let _ = writeln!(std::io::stderr().lock(),
                    "gpt_local stage=TaskTotals preflight={} reads={} decrypts={} encrypts={} commits={} versions={} updates={} lists={} exits={} rechecks={} verified_receipts={}",
                    n.preflight,n.reads,n.decrypts,n.encrypts,n.commits,n.versions,n.updates,n.lists,n.exits,n.rechecks,n.verified_receipts);
            }
        }
    }
}

fn count(update: impl FnOnce(&mut Totals)) {
    if enabled() || cfg!(test) {
        if let Some(mut totals) = ACTIVE.get() {
            update(&mut totals);
            ACTIVE.set(Some(totals));
        }
    }
}

pub(super) fn preflight() {
    count(|n| n.preflight += 1);
}

pub(super) fn committed() {
    count(|n| n.commits += 1);
}

pub(super) struct Span {
    stage: Stage,
    started: Instant,
    before: Option<usize>,
}

fn enabled() -> bool {
    static ENABLED: OnceLock<bool> = OnceLock::new();
    *ENABLED.get_or_init(|| std::env::var("AEGIS_GPT_METRICS").as_deref() == Ok("1"))
}

// 只有显式开启诊断的列表请求才携带这个小对象。跨进程对时用毫秒时间戳，
// Rust 内部各段用单调时钟计时。整条记录不含查询、账号或错误原文。
#[derive(serde::Serialize)]
pub(super) struct ListTiming {
    id: u64,
    entered: u64,
    returned: u64,
    pub dispatch: u64,
    pub queue: u64,
    pub access: u64,
    pub query: u64,
    pub subscriptions: u64,
    pub release: u64,
    resume: u64,
    #[serde(skip)]
    previous: Instant,
}

impl ListTiming {
    fn wall() -> u64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_millis() as u64
    }

    pub fn begin(request: &serde_json::Value) -> Option<Box<Self>> {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(1);
        (enabled() && request.get("action").and_then(|v| v.as_str()) == Some("list")).then(|| {
            Box::new(Self {
                id: NEXT.fetch_add(1, Ordering::Relaxed),
                entered: Self::wall(),
                returned: 0,
                dispatch: 0,
                queue: 0,
                access: 0,
                query: 0,
                subscriptions: 0,
                release: 0,
                resume: 0,
                previous: Instant::now(),
            })
        })
    }

    pub fn lap(&mut self) -> u64 {
        let now = Instant::now();
        let ms = now.duration_since(self.previous).as_millis() as u64;
        self.previous = now;
        ms
    }

    pub fn finish(&mut self) {
        self.resume = self.lap();
        self.returned = Self::wall();
        if self.returned.saturating_sub(self.entered) >= 200 {
            if let Ok(line) = serde_json::to_string(self) {
                let _ = writeln!(std::io::stderr().lock(), "gpt_slow_list_ms {line}");
            }
        }
    }
}

pub(super) fn start(stage: Stage) -> Option<Span> {
    match stage {
        Stage::TaskRead => count(|n| n.reads += 1),
        Stage::SessionDecrypt => count(|n| n.decrypts += 1),
        Stage::SessionEncrypt => count(|n| n.encrypts += 1),
        Stage::SessionVersion => count(|n| n.versions += 1),
        Stage::SessionUpdate => count(|n| n.updates += 1),
        Stage::SessionList => count(|n| n.lists += 1),
        Stage::SessionExit => count(|n| n.exits += 1),
        Stage::SessionRecheck => count(|n| n.rechecks += 1),
        Stage::LogoutVerify => count(|n| n.verified_receipts += 1),
        _ => {}
    }
    enabled().then(|| Span {
        stage,
        before: working_set(),
        started: Instant::now(),
    })
}

impl Drop for Span {
    fn drop(&mut self) {
        let elapsed = self.started.elapsed().as_micros();
        let line = sample(self.stage, elapsed, self.before, working_set());
        let _ = writeln!(std::io::stderr().lock(), "{line}");
    }
}

pub(super) fn sample(
    stage: Stage,
    us: u128,
    before: Option<usize>,
    after: Option<usize>,
) -> String {
    let memory = match (before, after) {
        (Some(a), Some(b)) => format!(
            "rss_before={a} rss_after={b} rss_delta={}",
            b as i128 - a as i128
        ),
        _ => "rss=unavailable".into(),
    };
    format!("gpt_local stage={stage:?} elapsed_us={us} {memory}")
}

#[cfg(windows)]
fn memory(handle: windows_sys::Win32::Foundation::HANDLE) -> Option<(usize, usize)> {
    use windows_sys::Win32::System::ProcessStatus::{
        K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS,
    };
    // 只借用当前进程句柄，调用期间句柄有效。
    unsafe {
        let mut counters: PROCESS_MEMORY_COUNTERS = std::mem::zeroed();
        let size = std::mem::size_of_val(&counters) as u32;
        counters.cb = size;
        (K32GetProcessMemoryInfo(handle, &mut counters, size) != 0)
            .then_some((counters.WorkingSetSize, counters.PeakWorkingSetSize))
    }
}

#[cfg(windows)]
pub(super) fn working_set() -> Option<usize> {
    use windows_sys::Win32::System::Threading::GetCurrentProcess;
    memory(unsafe { GetCurrentProcess() }).map(|(current, _)| current)
}

#[cfg(not(windows))]
pub(super) fn working_set() -> Option<usize> {
    None
}
