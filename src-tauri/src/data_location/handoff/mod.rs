//! 迁移窗口只保留进度，目录和文件的唯一依据仍是 Storage 中的迁移记录。
use super::*;
use std::time::Instant;
#[cfg(windows)]
mod pipe;
#[cfg(windows)]
mod supervisor;
#[cfg(all(test, windows))]
mod tests;
#[cfg(windows)]
mod window;

pub(super) const LABELS: [&str; 6] = [
    "暂停后台任务",
    "复制应用数据",
    "校验数据库与文件",
    "重启 Codex Aegis",
    "验证新数据目录",
    "清理旧数据",
];
pub(super) const FLUSHING_MESSAGE: &str = "正在确认关键文件已写入磁盘";
const BACKGROUND_STATUS: &str = "后台处理中";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(super) enum Phase {
    Preparing,
    Waiting,
    Copying,
    Settings,
    Flushing,
    Verifying,
    Switching,
    Restarting,
    Activating,
    Cleaning,
    Legacy,
    Opening,
    Recovery,
    Reverted,
}

impl Phase {
    fn index(self) -> usize {
        match self {
            Self::Preparing | Self::Waiting => 0,
            Self::Copying | Self::Settings | Self::Flushing => 1,
            Self::Verifying => 2,
            Self::Switching | Self::Restarting => 3,
            Self::Activating | Self::Recovery | Self::Reverted => 4,
            Self::Cleaning | Self::Legacy => 5,
            Self::Opening => 6,
        }
    }
    pub(super) fn cancellable(self) -> bool {
        matches!(
            self,
            Self::Waiting | Self::Copying | Self::Settings | Self::Flushing | Self::Verifying
        )
    }
}

#[derive(Debug, Default, Clone, Copy, Serialize, Deserialize)]
pub(super) enum Cleanup {
    #[default]
    Done,
    Kept(u64),
    Pending,
    Unneeded,
    Background,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct Snapshot {
    id: String,
    attempt: u32,
    seq: u64,
    phase: Phase,
    done: u64,
    total: u64,
    elapsed: u64,
    retry_wait: u64,
    since: u64,
    times: [Option<u64>; 6],
    cleanup: Cleanup,
}

impl Snapshot {
    fn new(id: String) -> Self {
        Self {
            id,
            attempt: 0,
            seq: 0,
            phase: Phase::Preparing,
            done: 0,
            total: 0,
            elapsed: 0,
            retry_wait: 0,
            since: 0,
            times: [None; 6],
            cleanup: Cleanup::Done,
        }
    }
    fn update(&mut self, phase: Phase, done: u64, total: u64, at: u64) {
        let index = self.phase.index();
        self.elapsed = self.elapsed.max(at);
        if index != phase.index() {
            if index < 6 && phase.index() > index {
                self.times[index] = Some(self.elapsed.saturating_sub(self.since));
            }
            self.since = self.elapsed;
        }
        self.phase = phase;
        self.done = done;
        self.total = total;
        self.seq += 1;
    }
    fn summary(&self) -> Value {
        let mut steps = Vec::with_capacity(6);
        for (i, label) in LABELS.iter().enumerate() {
            let status = match (i, self.phase) {
                (4, Phase::Reverted) => "未通过，已回退".into(),
                (4, Phase::Recovery) => "需要恢复".into(),
                (5, Phase::Reverted | Phase::Recovery) => "未执行".into(),
                (5, Phase::Opening | Phase::Legacy) => match self.cleanup {
                    Cleanup::Background => BACKGROUND_STATUS.into(),
                    _ if self.phase == Phase::Legacy => "正在清理设置".into(),
                    Cleanup::Pending => "待重试".into(),
                    Cleanup::Kept(0) => "旧目录待核对".into(),
                    Cleanup::Kept(n) => format!("已保留 {n} 个文件"),
                    Cleanup::Unneeded => "无需清理".into(),
                    Cleanup::Done => "已完成".into(),
                },
                _ if self.times[i].is_some() => "已完成".to_owned(),
                _ => "未记录".into(),
            };
            let ms =
                self.times[i].filter(|_| i != 5 || !matches!(self.cleanup, Cleanup::Background));
            steps.push(json!({"label":label,"ms":ms,"status":status}));
        }
        json!({"id":self.id,"attempt":self.attempt,"elapsedMs":self.elapsed,
               "retryWaitMs":self.retry_wait,"steps":steps})
    }
}

#[cfg(windows)]
#[derive(Serialize, Deserialize, Debug)]
enum Message {
    Hello(Snapshot),
    Frame(Snapshot),
    Commit(Snapshot),
    Accepted,
    Stop,
    Cancel,
    Visible,
}

pub(super) struct Link {
    #[cfg(windows)]
    pipe: pipe::Pipe,
    #[cfg(windows)]
    helper: Option<std::process::Child>,
    snapshot: Snapshot,
    started: Instant,
    base: u64,
    pub request: String,
    pub connected: bool,
}
impl Link {
    #[cfg(windows)]
    fn connect(pipe: pipe::Pipe, request: String, id: &str, timeout: Duration) -> R<Self> {
        let Message::Hello(snapshot) = pipe.wait(timeout)? else {
            return Err("进度窗口未能接手".into());
        };
        if snapshot.id != id || request.is_empty() != (snapshot.attempt > 0) {
            return Err("迁移记录不一致".into());
        }
        Ok(Self {
            pipe,
            helper: None,
            request,
            base: snapshot.elapsed,
            snapshot,
            started: Instant::now(),
            connected: true,
        })
    }
    pub fn prepare(home: &Home, request: String, id: &str) -> R<Self> {
        #[cfg(windows)]
        {
            let mut child = std::process::Command::new(std::env::current_exe().map_err(io)?)
                .arg(format!("--aegis-progress={}:{}", std::process::id(), id))
                .spawn()
                .map_err(|_| "无法创建进度窗口，请重试")?;
            let pipe = pipe::Pipe::open(home, Some(child.id()), Duration::from_secs(4))
                .map_err(|_| "无法连接进度窗口，请重试")?;
            let mut link = Self::connect(pipe, request, id, Duration::from_secs(5))?;
            if child.try_wait().map_err(io)?.is_some() {
                return Err("进度窗口已退出".into());
            }
            link.helper = Some(child);
            Ok(link)
        }
        #[cfg(not(windows))]
        {
            let _ = home;
            Ok(Self {
                request,
                snapshot: Snapshot::new(id.into()),
                started: Instant::now(),
                base: 0,
                connected: false,
            })
        }
    }
    pub fn resume(home: &Home, record: &Record) -> Option<Self> {
        #[cfg(windows)]
        {
            let dest = record
                .pending
                .as_ref()
                .map(|op| &op.to)
                .or(record.active.as_ref())?;
            if !std::env::args().any(|a| a == "--aegis-resume") && !pipe::exists(home) {
                return None;
            }
            let pipe = pipe::Pipe::open(home, None, Duration::from_millis(700)).ok()?;
            Self::connect(pipe, String::new(), &dest.id, Duration::from_secs(2)).ok()
        }
        #[cfg(not(windows))]
        {
            let _ = (home, record);
            None
        }
    }
    pub fn step(&mut self, phase: Phase, done: u64, total: u64) {
        self.record(phase, done, total);
        self.publish();
    }
    fn record(&mut self, phase: Phase, done: u64, total: u64) {
        let at = self.base + self.started.elapsed().as_millis() as u64;
        self.snapshot.update(phase, done, total, at);
    }
    fn publish(&mut self) {
        #[cfg(windows)]
        if self.connected {
            if let Err(e) = self.pipe.send(&Message::Frame(self.snapshot.clone())) {
                if e.kind() != std::io::ErrorKind::WouldBlock {
                    self.connected = false
                }
            }
        }
    }
    pub fn finish(&mut self, phase: Phase, result: Cleanup) {
        // 前一次启动可能已安全保留变更文件并提交清理结果，随后才在加载界面时中断。
        if !matches!(
            (self.snapshot.cleanup, result),
            (Cleanup::Kept(_), Cleanup::Unneeded)
        ) {
            self.snapshot.cleanup = result;
        }
        self.step(phase, 0, 0)
    }
    pub fn legacy_done(&mut self, ok: bool, ms: Option<u64>) {
        if self.snapshot.phase == Phase::Legacy {
            // 旧设置由 legacyCleanup 单独提示，不能覆盖已保留的文件数或后台清理状态。
            if !ok
                && !matches!(
                    self.snapshot.cleanup,
                    Cleanup::Kept(_) | Cleanup::Background
                )
            {
                self.snapshot.cleanup = Cleanup::Pending
            }
            // 旧版偏好需等 WebView2 创建后才能处理，不能将整个界面加载时间计入文件清理。
            let files = self.snapshot.elapsed.saturating_sub(self.snapshot.since);
            self.record(Phase::Opening, 0, 0);
            self.snapshot.times[5] = Some(
                files
                    .saturating_add(ms.unwrap_or_default())
                    .min(self.snapshot.elapsed),
            );
            self.publish();
        }
    }
    pub fn summary(&self) -> Option<Value> {
        self.request.is_empty().then(|| {
            let mut snapshot = self.snapshot.clone();
            snapshot.elapsed = self.base + self.started.elapsed().as_millis() as u64;
            snapshot.summary()
        })
    }
    pub fn matches(&self, id: &str) -> bool {
        self.snapshot.id == id
    }
    pub fn focus(&self) -> bool {
        #[cfg(windows)]
        if let Some(helper) = &self.helper {
            return self.connected && window::focus(helper.id());
        }
        false
    }
    pub fn stop(&self) {
        #[cfg(windows)]
        let _ = self.pipe.send(&Message::Stop);
    }
    pub fn visible(&self) -> bool {
        #[cfg(windows)]
        if let Err(e) = self.pipe.send(&Message::Visible) {
            return e.kind() != std::io::ErrorKind::WouldBlock;
        }
        true
    }
    pub fn cancel_requested(&mut self) -> bool {
        #[cfg(windows)]
        match self.pipe.read::<Message>() {
            Ok(Some(Message::Cancel)) => return true,
            Err(_) => self.connected = false,
            _ => {}
        }
        false
    }
    pub fn commit(&mut self) -> bool {
        self.step(Phase::Restarting, 0, 0);
        #[cfg(windows)]
        if self.connected
            && self
                .pipe
                .send(&Message::Commit(self.snapshot.clone()))
                .is_ok()
        {
            // 切换前用户最后一次点击的取消可能正在回传，不能当成接手确认。
            for _ in 0..2 {
                match self.pipe.wait(Duration::from_secs(2)) {
                    Ok(Message::Accepted) => break,
                    Ok(Message::Cancel) => continue,
                    _ => break,
                }
            }
            // 写入成功后，即使确认迟到也不能再启动一次。仅在监控进程
            // 已确定退出时才走原程序的后备路径。
            return !matches!(
                self.helper.as_mut().map(|h| h.try_wait()),
                Some(Ok(Some(_)))
            );
        }
        false
    }
}

pub(crate) fn run_progress_window() -> bool {
    #[cfg(windows)]
    if let Some(arg) =
        std::env::args().find_map(|v| v.strip_prefix("--aegis-progress=").map(str::to_owned))
    {
        if let Some((pid, id)) = arg.split_once(':') {
            if let Ok(parent) = pid.parse::<u32>() {
                if safe_id(id) {
                    let _ = supervisor::run(parent, id.to_owned());
                }
            }
        }
        return true;
    }
    false
}

pub(crate) fn handoff_active() -> bool {
    #[cfg(windows)]
    {
        Home::system().is_ok_and(|home| pipe::exists(&home))
    }
    #[cfg(not(windows))]
    {
        false
    }
}

#[cfg(windows)]
use supervisor::{Action, View};
