//! 仅本次迁移存在的原生窗口。业务程序退出后本线程仍然运行。
//! 不持有应用单实例、目录或数据库的锁，永远不操作迁移文件。
use super::{
    pipe::{Pipe, Process},
    window, Home, Message, Phase, Snapshot, R,
};
use std::{
    process::{Child, Command},
    sync::mpsc::{channel, sync_channel, Receiver, SyncSender, TryRecvError, TrySendError},
    time::{Duration, Instant},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Action {
    Cancel,
    Retry,
    Close,
    Shown,
}
pub(super) struct View {
    pub attempt: u32,
    pub completed: [bool; 6],
    pub title: String,
    pub note: String,
    pub elapsed_ms: u64,
    pub rows: [String; 6],
    pub active: usize,
    pub action: Option<Action>,
    pub failed: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    Source,
    Exiting,
    Launching,
    Starting,
    Retry,
}

fn time_text(ms: u64) -> String {
    if ms < 100 {
        "不足 0.1 秒".into()
    } else {
        format!("{:.1} 秒", ms as f64 / 1000.0)
    }
}

impl Snapshot {
    fn view(&self, state: State, elapsed: u64, cancel: bool) -> View {
        let retry = state == State::Retry;
        let background = matches!(self.phase, Phase::Opening | Phase::Legacy)
            && matches!(self.cleanup, super::Cleanup::Background);
        let active = if retry {
            3
        } else if background {
            5
        } else {
            self.phase.index()
        };
        let fraction = || {
            if self.total > 0 {
                format!("{} / {} 个文件", self.done, self.total)
            } else {
                "核对中".into()
            }
        };
        let mut current = "进行中".to_owned();
        let mut note = "请保持磁盘连接，迁移完成后应用会自动重启。";
        let title = if retry {
            current = "启动失败".into();
            note = "应用启动中断。重新打开后会先核对本次迁移记录，无需重复复制。";
            "未能打开应用"
        } else if cancel {
            note = "等待原程序确认取消并恢复后台任务。";
            "正在取消迁移"
        } else if background {
            current = super::BACKGROUND_STATUS.into();
            note = "新目录已启用。文件核对和旧数据清理将在后台继续。";
            "正在打开主界面"
        } else {
            match self.phase {
                Phase::Preparing => "正在保存应用设置",
                Phase::Waiting => "正在等待后台任务结束",
                Phase::Copying => {
                    if self.total > 0 && self.done >= self.total {
                        current = "等待确认".into();
                    } else if self.total > 0 {
                        current = format!(
                            "{:.1} / {:.1} MiB",
                            self.done as f64 / 1048576.,
                            self.total as f64 / 1048576.
                        );
                    }
                    "正在复制应用数据"
                }
                Phase::Settings => "正在保存设置和背景",
                Phase::Flushing => {
                    current = "确认写入中".into();
                    super::FLUSHING_MESSAGE
                }
                Phase::Verifying => {
                    current = fraction();
                    "正在校验数据库与文件"
                }
                Phase::Switching => "正在切换数据目录",
                Phase::Restarting => {
                    note = "已完成复制和校验。请保持磁盘连接，无需重复打开应用。";
                    current = format!("已等待 {} 秒", elapsed.saturating_sub(self.since) / 1000);
                    if state == State::Exiting {
                        "正在等待原程序退出"
                    } else {
                        "正在重启 Codex Aegis"
                    }
                }
                Phase::Activating => {
                    current = fraction();
                    note = "正在检查新目录。核对通过后才会清理旧数据。";
                    "正在验证新数据目录"
                }
                Phase::Cleaning | Phase::Legacy => {
                    current = if self.phase == Phase::Legacy {
                        "核对旧设置".into()
                    } else {
                        fraction()
                    };
                    note = "新目录已启用。只清理本次已迁移且核对一致的旧数据。";
                    "正在核对并清理旧数据"
                }
                Phase::Opening => {
                    note = "请稍候，主窗口将显示本次迁移结果。";
                    "正在打开主界面"
                }
                Phase::Recovery | Phase::Reverted => {
                    current = "待确认".into();
                    note = "正在打开核对结果，请按主窗口提示处理。";
                    "正在核对应用数据位置"
                }
            }
        };
        let rows = std::array::from_fn(|i| {
            if i == active {
                return current.clone();
            }
            if i < active {
                if i == 5 {
                    match self.cleanup {
                        super::Cleanup::Pending => return "待重试".into(),
                        super::Cleanup::Kept(0) => return "旧目录待核对".into(),
                        super::Cleanup::Kept(n) => return format!("已保留 {n} 个文件"),
                        super::Cleanup::Unneeded => return "无需清理".into(),
                        _ => {}
                    }
                }
                if let Some(ms) = self.times[i] {
                    return format!("已完成 · {}", time_text(ms));
                }
                return "未记录".into();
            }
            "待执行".into()
        });
        let completed = std::array::from_fn(|i| {
            i < active
                && self.times[i].is_some()
                && (i < 5
                    || matches!(
                        self.cleanup,
                        super::Cleanup::Done | super::Cleanup::Unneeded
                    ))
        });
        View {
            attempt: self.attempt,
            title: title.into(),
            note: note.into(),
            elapsed_ms: elapsed,
            rows,
            active,
            failed: retry,
            completed,
            action: if retry {
                Some(Action::Retry)
            } else if !cancel && state == State::Source && self.phase.cancellable() {
                Some(Action::Cancel)
            } else {
                None
            },
        }
    }
    pub(super) fn newer(&self, other: &Self) -> bool {
        self.id == other.id
            && self.attempt == other.attempt
            && self.seq < other.seq
            && self.phase.index() <= other.phase.index()
            && other.elapsed >= self.elapsed
    }
}

pub(super) fn run(parent: u32, id: String) -> R<()> {
    let original = Process::peer(parent).map_err(|_| "原程序已退出")?;
    let pipe = Pipe::listen(&Home::system()?).map_err(|_| "无法建立迁移进度通道")?;
    let (send, receive) = sync_channel(2);
    let (action, events) = channel();
    let start = Instant::now();
    std::thread::Builder::new()
        .name("migration-handoff".into())
        .spawn(move || {
            if !matches!(
                events.recv_timeout(Duration::from_secs(8)),
                Ok(Action::Shown)
            ) {
                return;
            }
            let mut task = Supervisor {
                start,
                events,
                send,
                pipe,
                peer: Some(original),
                child: None,
                snapshot: Snapshot::new(id),
                state: State::Source,
                connected: false,
                cancel: false,
                retry_since: None,
            };
            task.run(parent);
        })
        .map_err(|_| "无法启动进度监控")?;
    window::run(receive, action)
}

struct Supervisor {
    start: Instant,
    events: Receiver<Action>,
    send: SyncSender<View>,
    pipe: Pipe,
    peer: Option<Process>,
    child: Option<Child>,
    snapshot: Snapshot,
    state: State,
    connected: bool,
    cancel: bool,
    retry_since: Option<u64>,
}

impl Supervisor {
    fn elapsed(&self) -> u64 {
        self.start.elapsed().as_millis() as u64
    }
    fn unconfirmed(&self) -> bool {
        matches!(self.state, State::Launching | State::Starting)
            && self.elapsed().saturating_sub(self.snapshot.elapsed) >= 30_000
            && (!self.connected
                || matches!(
                    self.snapshot.phase,
                    Phase::Opening | Phase::Legacy | Phase::Recovery | Phase::Reverted
                ))
    }
    fn refresh(&self) -> Option<bool> {
        let mut view = self.snapshot.view(self.state, self.elapsed(), self.cancel);
        if self.unconfirmed() {
            view.title = "正在确认主窗口状态".into();
            view.note = "尚未收到界面确认。如果主窗口已经可用，可以关闭此提示。".into();
            // 超时不代表失败。已启动的进程仍在，不允许重复启动。
            view.action = Some(Action::Close);
            view.failed = true;
        }
        match self.send.try_send(view) {
            Ok(()) => Some(true),
            Err(TrySendError::Full(_)) => Some(false),
            Err(TrySendError::Disconnected(_)) => None,
        }
    }
    fn retry(&mut self) {
        self.state = State::Retry;
        self.retry_since = Some(self.elapsed());
    }
    fn begin_attempt(&mut self) {
        if let Some(start) = self.retry_since.take() {
            let waited = self.elapsed().saturating_sub(start);
            self.snapshot.retry_wait += waited;
            self.snapshot.since = self.snapshot.since.saturating_add(waited);
        }
        self.snapshot.attempt = self.snapshot.attempt.saturating_add(1);
        self.snapshot.phase = Phase::Restarting;
        self.snapshot.elapsed = self.elapsed();
    }
    fn launch(&mut self) {
        self.cancel = false;
        self.begin_attempt();
        self.state = State::Launching;
        // 应用自身的安装路径，不接受管道传入的文件、参数或工作目录。
        match std::env::current_exe()
            .and_then(|exe| Command::new(exe).arg("--aegis-resume").spawn())
        {
            Ok(child) => self.child = Some(child),
            Err(_) => self.retry(),
        }
    }
    fn accept(&mut self, parent: u32) -> bool {
        let pid = match self.pipe.accept() {
            Ok(Some(pid)) => pid,
            Ok(None) => return false,
            Err(_) => {
                self.pipe.disconnect();
                return false;
            }
        };
        if self.state == State::Source {
            if pid != parent {
                self.pipe.disconnect();
                return false;
            }
        } else {
            let Ok(peer) = Process::peer(pid) else {
                self.pipe.disconnect();
                return false;
            };
            // 只有取得主实例的程序才会连接。用户从桌面启动也可以接手。
            self.peer = Some(peer);
            if self.state == State::Retry {
                self.begin_attempt();
            }
            self.state = State::Starting;
        }
        self.snapshot.elapsed = self.elapsed();
        self.connected = self
            .pipe
            .send(&Message::Hello(self.snapshot.clone()))
            .is_ok();
        self.connected
    }
    fn run(&mut self, parent: u32) {
        let mut last = 0;
        let mut changed = true;
        loop {
            if !self.connected
                && matches!(self.state, State::Source | State::Launching | State::Retry)
            {
                changed |= self.accept(parent);
                if self.state == State::Source && !self.connected && self.elapsed() > 8000 {
                    return;
                }
            }
            if self.connected {
                // 帧已包含完整摘要，合并同一次读取中的中间计数，结束消息始终立即响应。
                for _ in 0..64 {
                    match self.pipe.read::<Message>() {
                        Ok(None) => break,
                        Ok(Some(Message::Frame(next))) if self.snapshot.newer(&next) => {
                            if next.phase.index() >= 3 {
                                self.cancel = false
                            }
                            self.snapshot = next;
                            changed = true
                        }
                        Ok(Some(Message::Commit(end)))
                            if self.state == State::Source
                                && end.id == self.snapshot.id
                                && end.phase == Phase::Restarting =>
                        {
                            self.snapshot = end;
                            self.cancel = false;
                            self.state = State::Exiting;
                            let _ = self.pipe.send(&Message::Accepted);
                            changed = true
                        }
                        Ok(Some(Message::Visible)) if self.state == State::Starting => return,
                        Ok(Some(Message::Stop)) if self.state == State::Source => return,
                        Ok(Some(_)) => {}
                        Err(_) => {
                            self.connected = false;
                            self.pipe.disconnect();
                            if self.state == State::Source {
                                return;
                            }
                            break;
                        }
                    }
                }
            }
            let exited = self
                .peer
                .as_ref()
                .is_some_and(|p| matches!(p.exited(), Ok(true)));
            if exited {
                // 原进程或本次接手者已经退出。先消费最后一条消息，再断开。
                if self.connected {
                    if let Ok(Some(Message::Visible)) = self.pipe.read() {
                        return;
                    }
                    self.pipe.disconnect();
                    self.connected = false;
                }
                self.peer = None;
                match self.state {
                    State::Source => return,
                    State::Exiting => self.launch(),
                    _ => self.retry(),
                }
                changed = true;
            }
            if let Some(child) = &mut self.child {
                if matches!(child.try_wait(), Ok(Some(_))) {
                    self.child = None;
                    if self.state == State::Launching {
                        self.retry();
                        changed = true
                    }
                }
            }
            match self.events.try_recv() {
                Ok(Action::Cancel)
                    if self.state == State::Source && self.snapshot.phase.cancellable() =>
                {
                    self.cancel = self.pipe.send(&Message::Cancel).is_ok();
                    changed = true
                }
                Ok(Action::Retry) if self.state == State::Retry => {
                    if !self.accept(parent) {
                        self.launch();
                    }
                    changed = true;
                }
                Ok(Action::Close) if self.state == State::Retry || self.unconfirmed() => return,
                Err(TryRecvError::Disconnected) => return,
                _ => {}
            }
            let second = self.elapsed() / 1000;
            if changed || second != last {
                match self.refresh() {
                    None => return,
                    Some(false) => changed = true,
                    Some(true) => {
                        changed = false;
                        last = second
                    }
                }
            }
            // 握手和退出尽快响应。等待用户重试时没有复制进度，降低唤醒频率。
            std::thread::sleep(Duration::from_millis(match self.state {
                State::Retry => 120,
                State::Exiting | State::Launching => 10,
                State::Source if !self.connected => 10,
                _ => 32,
            }));
        }
    }
}

#[test]
fn copy_step_stays_active_until_disk_writes_are_confirmed() {
    let mut state = Snapshot::new(mail_core::id());
    state.update(Phase::Copying, 10, 10, 1);
    let copied = state.view(State::Source, 1, false);
    assert_eq!(copied.rows[1], "等待确认");
    assert!(!copied.completed[1]);

    state.update(Phase::Settings, 10, 10, 2);
    state.update(Phase::Flushing, 10, 10, 3);
    let flushing = state.view(State::Source, 3, false);
    assert_eq!(flushing.title, super::FLUSHING_MESSAGE);
    assert_eq!(flushing.active, 1);
    assert!(!flushing.completed[1]);
    assert_eq!(flushing.action, Some(Action::Cancel));

    state.update(Phase::Verifying, 0, 1, 4);
    assert!(state.view(State::Source, 4, false).completed[1]);
}

#[test]
fn background_cleanup_never_counts_as_a_completed_step() {
    let mut state = Snapshot::new(mail_core::id());
    state.cleanup = super::Cleanup::Background;
    state.update(Phase::Activating, 0, 1, 25);
    for phase in [Phase::Legacy, Phase::Opening] {
        state.update(phase, 0, 0, 40);
        let view = state.view(State::Starting, 40, false);
        assert_eq!(view.rows[5], "后台处理中");
        assert!(view.completed[4]);
        assert!(!view.completed[5]);
        assert_eq!(view.action, None);
    }
}
