//! 自动、手动刷新各自调度，共用账号去重索引与批量写入任务。数据库操作交给阻塞线程池。
use super::query::{Failure, Lookup};
use crate::gpt::{
    metrics::{start as measure, Stage},
    model::subscriptions::{self, Change, Job},
    now, AppRuntimeState, R,
};
use queue::{AutomaticStep, Lane, Queue};
use serde_json::{json, Value};
use std::{
    sync::{
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
        Arc, Mutex, MutexGuard,
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};
use tauri::{AppHandle, Emitter};
use tokio::{sync::Notify, time::Instant};

mod queue;
mod rate;
mod spill;
mod worker;
mod writer;

const RECOVERY: Duration = Duration::from_secs(30);
const INTERRUPTED: &str = "订阅刷新中断，请重试";

// 根据本机并行度限制每组使用的阻塞读线程。每次按实际空位分组，不按设置值预分配内存。
fn read_parallelism() -> usize {
    static READERS: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *READERS.get_or_init(|| {
        std::thread::available_parallelism()
            .map_or(4, usize::from)
            .clamp(4, 32)
    })
}

fn selection_window() -> usize {
    read_parallelism() * queue::READ_GROUP
}

#[derive(Default)]
pub(in crate::gpt) struct Refreshes {
    queue: Mutex<Queue>,
    #[cfg(test)]
    pause_selection: Mutex<Option<tests::SelectionGate>>,
    sequence: AtomicU64,
    automatic_changed: Notify,
    manual_changed: Notify,
    pending_writes: Arc<AtomicUsize>,
    // 测试可挂起唯一的写入任务，验证查询补位和分批提交。
    #[cfg(test)]
    writer: tokio::sync::Mutex<()>,
    outbox: writer::Outbox,
    rate: Mutex<rate::CommitRate>,
    storage_paused: AtomicBool,
    unavailable: AtomicBool,
}

struct PendingWrite<'a>(&'a AtomicUsize);

impl Drop for PendingWrite<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

impl Refreshes {
    fn queue(&self) -> MutexGuard<'_, Queue> {
        self.queue.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn enqueue(&self, state: &AppRuntimeState, id: String) -> R<Value> {
        if id.is_empty() || id.len() > 128 {
            return Err("账号编号无效".into());
        }
        if state.shutdown_flag.load(Ordering::Relaxed) || self.unavailable.load(Ordering::Acquire) {
            return Err(INTERRUPTED.into());
        }
        if self.storage_paused.load(Ordering::Acquire) {
            return Err("存储异常，暂不能刷新订阅".into());
        }
        let mut queue = self.queue();
        queue.enqueue(id.clone())?;
        let receipt = queue.activity(std::slice::from_ref(&id));
        drop(queue);
        self.notify_both();
        Ok(json!(receipt?))
    }

    pub fn cancel(&self, id: &str) -> R<bool> {
        let cancelled = self.queue().cancel(id)?;
        if cancelled {
            self.notify_both();
        }
        Ok(cancelled)
    }

    pub fn activity(&self, state: &AppRuntimeState, ids: &[String]) -> R<Value> {
        if ids.len() > subscriptions::ROW_LIMIT || ids.iter().any(|id| id.len() > 128) {
            return Err("仅可读取当前页的刷新状态".into());
        }
        let mut snapshot = self.queue().activity(ids)?;
        snapshot.automatic_wait = self.pause(state).or(snapshot.automatic_wait);
        Ok(json!(snapshot))
    }

    pub fn progress(&self, state: &AppRuntimeState, version: u64) -> R<Value> {
        let deferred = || -> R<Value> {
            let activity = self.queue().activity(&[])?;
            Ok(json!({
                "deferred":true,"pendingWrites":self.pending_writes.load(Ordering::Acquire),
                "activity":activity
            }))
        };
        // 积压时只获取计数，避免为本轮不会执行的数据库统计复制编号。
        if self.pending_writes.load(Ordering::Acquire) > 0 {
            return deferred();
        }
        state.storage.with_gpt_snapshot(|path| {
            let at = now();
            let excluded = state.gpt.restrictions.subscription_exclusions();
            let (revision, selected, outstanding, activity) = {
                let queue = self.queue();
                (
                    queue.revision(),
                    queue.resident(),
                    queue.outstanding(),
                    queue.activity(&[])?,
                )
            };
            let Some(snapshot) = subscriptions::read_progress(
                path,
                version,
                &excluded,
                &selected,
                at,
                &self.pending_writes,
                |after| self.queue().waiting_page(revision, after),
            )?
            else {
                return deferred();
            };
            let reason = if snapshot.blocked {
                Some("proxy")
            } else {
                self.pause(state)
            };
            let rate = self
                .rate
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .estimate();
            let unclaimed = snapshot.unclaimed();
            Ok(json!({
                "at":at, "activity":activity,
                "unclaimed":unclaimed,"remaining":unclaimed+outstanding as u64,
                "capacity":{
                    "saved":snapshot.concurrency,"manualSaved":snapshot.manual_concurrency,
                    "pendingWrites":self.pending_writes.load(Ordering::Acquire),
                    "estimatedPerHour":rate,"reason":reason
                },
                "groups":snapshot.groups
            }))
        })
    }

    fn pending_write(&self) -> PendingWrite<'_> {
        self.pending_writes.fetch_add(1, Ordering::AcqRel);
        PendingWrite(&self.pending_writes)
    }

    fn pause(&self, state: &AppRuntimeState) -> Option<&'static str> {
        if self.storage_paused.load(Ordering::Acquire) {
            return Some("storage");
        }
        if state.primary().is_err()
            || state.shutdown_flag.load(Ordering::Relaxed)
            || self.unavailable.load(Ordering::Acquire)
        {
            return Some("inactive");
        }
        state.gpt.tasks.busy().then_some("foreground")
    }

    fn notify(&self, lane: Lane) {
        match lane {
            Lane::Manual => self.manual_changed.notify_one(),
            Lane::Automatic => self.automatic_changed.notify_one(),
        }
    }

    fn notify_both(&self) {
        self.manual_changed.notify_one();
        self.automatic_changed.notify_one();
    }

    pub fn wake(&self) {
        self.queue().invalidate();
        self.notify_both();
    }

    pub fn schedule_changed(&self, id: &str) {
        let mut queue = self.queue();
        queue.reset_recheck(id);
        queue.invalidate();
        drop(queue);
        self.notify_both();
    }

    fn configure(&self, state: &AppRuntimeState) -> R<()> {
        state.primary()?;
        if self.storage_paused.load(Ordering::Acquire) {
            if !self.queue().idle() {
                return Err(INTERRUPTED.into());
            }
            state.storage.with_gpt(subscriptions::verify_write)?;
            self.storage_paused.store(false, Ordering::Release);
        }
        state.storage.with_gpt_snapshot(|path| {
            if !state.gpt.restrictions.restored() {
                state.gpt.restrictions.restore(path)?;
            }
            let limits = subscriptions::limits(path)?;
            let mut queue = self.queue();
            queue.limits = Some(limits);
            queue.rescan();
            self.manual_changed.notify_one();
            Ok(())
        })
    }

    // 在同一份只读快照内完成挑选与入队，换配置后不会再塞回旧编号。
    fn fill(&self, state: &AppRuntimeState) -> R<Option<u64>> {
        if self.pause(state).is_some() {
            return Ok(None);
        }
        #[cfg(test)]
        if let Some(gate) = self.pause_selection.lock().unwrap().take() {
            gate.pause();
        }
        let wait = measure(Stage::SubscriptionSelectWait);
        state.storage.with_gpt_snapshot(|path| {
            drop(wait);
            let _select = measure(Stage::SubscriptionSelect);
            let at = now();
            let (mut skip, slots) = {
                let mut queue = self.queue();
                let slots = queue.demand(selection_window());
                if slots == 0 {
                    return Ok(Some(0));
                }
                (queue.excluded(at), slots)
            };
            skip.extend(state.gpt.restrictions.subscription_exclusions());
            let selected = subscriptions::scan(path, at, skip, slots)?;
            let mut queue = self.queue();
            if queue.limits.is_some() {
                for id in selected.ids {
                    queue.admit(id, at)?;
                }
            }
            Ok(selected.next_at)
        })
    }
}

// 测试替换查询和窗口通知，领取、解密、保存和统计均经过正式调度器。
trait Driver: Send + Sync + Clone + 'static {
    fn lookup(&self, job: &Job) -> impl std::future::Future<Output = Lookup>;
    fn emit(&self, event: Value);
}

impl Driver for AppHandle {
    async fn lookup(&self, job: &Job) -> Lookup {
        let Some(session) = job.session.as_ref() else {
            return Lookup::failed(Failure::Authorization);
        };
        super::query::fetch(
            session,
            job.email(),
            job.proxy.as_deref().map(String::as_str),
        )
        .await
    }
    fn emit(&self, event: Value) {
        let _ = self.emit_to("main", "gpt-subscription", event);
    }
}

async fn blocking<T: Send + 'static>(
    state: &Arc<AppRuntimeState>,
    f: impl FnOnce(&AppRuntimeState) -> R<T> + Send + 'static,
) -> R<T> {
    let state = Arc::clone(state);
    tauri::async_runtime::spawn_blocking(move || f(&state))
        .await
        .map_err(|_| INTERRUPTED.to_owned())?
}

fn dispatch(state: &Arc<AppRuntimeState>, driver: &impl Driver, lane: Lane) {
    let (groups, epoch) = {
        let mut queue = state.gpt.subscriptions.queue();
        (
            queue.take_groups(lane, read_parallelism()),
            queue.schedule_epoch,
        )
    };
    for ids in groups {
        tokio::task::spawn_local(worker::run_group(
            state.clone(),
            driver.clone(),
            ids,
            lane,
            epoch,
        ));
    }
}

// 没有手动任务时只等通知。需要处理时借用一条阻塞线程运行本地异步执行器，
// 这一轮全部排空后归还。自动组的同步回调和选号都不会挡住手动入口。
async fn manual_service(state: Arc<AppRuntimeState>, driver: impl Driver) {
    let jobs = &state.gpt.subscriptions;
    while !state.shutdown_flag.load(Ordering::Acquire) {
        jobs.manual_changed.notified().await;
        if state.shutdown_flag.load(Ordering::Acquire) {
            return;
        }
        if !jobs.queue().manual_active() {
            continue;
        }
        let app = state.clone();
        let driver = driver.clone();
        let task = tauri::async_runtime::spawn_blocking(move || {
            let local = tokio::task::LocalSet::new();
            tauri::async_runtime::block_on(local.run_until(drive_manual(app, driver)));
        });
        if task.await.is_err() {
            jobs.unavailable.store(true, Ordering::Release);
            return;
        }
    }
}

async fn drive_manual(state: Arc<AppRuntimeState>, driver: impl Driver) {
    let jobs = &state.gpt.subscriptions;
    while !state.shutdown_flag.load(Ordering::Acquire) && jobs.queue().manual_active() {
        if state.primary().is_ok() && !jobs.storage_paused.load(Ordering::Acquire) {
            if jobs.queue().refill_limit(read_parallelism()) > 0 {
                let result = blocking(&state, |s| {
                    s.gpt.subscriptions.queue().refill(read_parallelism())
                })
                .await;
                jobs.queue().set_spill_error(result.is_err());
                if result.is_err() {
                    // 保留排队记录，临时目录恢复后从原位置继续。
                    let _ = tokio::time::timeout(RECOVERY, jobs.manual_changed.notified()).await;
                    continue;
                }
            }
            if !jobs.storage_paused.load(Ordering::Acquire) {
                dispatch(&state, &driver, Lane::Manual);
            }
        }
        jobs.manual_changed.notified().await;
    }
}

// 普通通知只检查空位和队列的下一次计划。前台任务可能更新授权，结束时重新核对。
async fn automatic_event(state: &AppRuntimeState) -> bool {
    use futures_util::future::{select, Either};
    use std::pin::pin;
    let finished = pin!(state.gpt.tasks.finished());
    let changed = pin!(state.gpt.subscriptions.automatic_changed.notified());
    matches!(select(finished, changed).await, Either::Left(_))
}

// 数据库保存 Unix 秒，按当前时间的毫秒部分补足到整秒，避免每次多等近 1 秒。
// 无计划时只等通知。长时间休眠期间只校准时钟，不打开数据库。
async fn wait_for_plan(state: &AppRuntimeState, next_at: Option<u64>) -> bool {
    let Some(at) = next_at else {
        return automatic_event(state).await;
    };
    let elapsed = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    let remaining = Duration::from_secs(at).saturating_sub(elapsed);
    let delay = remaining.min(Duration::from_secs(60));
    matches!(
        tokio::time::timeout(delay, automatic_event(state)).await,
        Ok(true)
    )
}

async fn drive_automatic(state: Arc<AppRuntimeState>, driver: impl Driver) {
    let jobs = &state.gpt.subscriptions;
    // 让出启动预加载时间。保存配置、首次指定账号或手动点击均可立即唤醒。
    let _ = tokio::time::timeout(Duration::from_secs(8), automatic_event(&state)).await;
    jobs.queue().rescan();
    let mut storage_retry = None;
    loop {
        if state.shutdown_flag.load(Ordering::Acquire) {
            break;
        }
        if state.primary().is_err() {
            let _ = tokio::time::timeout(RECOVERY, jobs.automatic_changed.notified()).await;
            continue;
        }
        // 写入错误才触发保护期。其他任务的完成通知不能提前启动失败账号。
        if jobs.storage_paused.load(Ordering::Acquire) {
            let deadline = *storage_retry.get_or_insert_with(|| Instant::now() + RECOVERY);
            if Instant::now() < deadline {
                let _ = tokio::time::timeout_at(deadline, jobs.automatic_changed.notified()).await;
                continue;
            }
            storage_retry = None;
        }
        if jobs.queue().limits.is_none() {
            if let Err(error) = blocking(&state, |s| s.gpt.subscriptions.configure(s)).await {
                if !jobs.storage_paused.load(Ordering::Acquire) {
                    let _ = tokio::time::timeout(
                        recovery_delay(&error),
                        jobs.automatic_changed.notified(),
                    )
                    .await;
                }
                continue;
            }
        }

        if jobs.pause(&state).is_some() {
            let _ = tokio::time::timeout(RECOVERY, automatic_event(&state)).await;
            jobs.queue().rescan();
            continue;
        }
        dispatch(&state, &driver, Lane::Automatic);
        let step = jobs.queue().automatic_step(now(), selection_window());
        match step {
            AutomaticStep::Scan => {
                let next = blocking(&state, |s| s.gpt.subscriptions.fill(s))
                    .await
                    .unwrap_or_else(|error| Some(now() + recovery_delay(&error).as_secs()));
                jobs.queue().advance_scan(next);
            }
            AutomaticStep::Wait(next) => {
                if wait_for_plan(&state, next).await {
                    jobs.queue().rescan();
                }
            }
        }
    }
}

fn recovery_delay(error: &str) -> Duration {
    if error == subscriptions::DATABASE_BUSY {
        Duration::from_secs(1)
    } else {
        RECOVERY
    }
}

// 两组的网络 future 各自留在本地执行器，仍使用 Tauri 的 I/O 和计时器。
// 保存任务无需绑定到任何一组，应用关闭时先停止派发再清理临时队列。
fn launch(
    state: Arc<AppRuntimeState>,
    driver: impl Driver,
) -> std::io::Result<std::thread::JoinHandle<()>> {
    std::thread::Builder::new()
        .name("gpt-subscriptions".into())
        .spawn(move || {
            tauri::async_runtime::block_on(async {
                let jobs = &state.gpt.subscriptions;
                let writer = tokio::spawn(writer::run(state.clone()));
                let manual = tokio::spawn(manual_service(state.clone(), driver.clone()));
                tokio::task::LocalSet::new()
                    .run_until(drive_automatic(state.clone(), driver))
                    .await;
                jobs.manual_changed.notify_one();
                let _ = manual.await;
                writer.abort();
                let _ = writer.await;
                jobs.outbox.clear();
                *jobs.queue() = Queue::default();
            });
        })
}

pub(crate) fn start(app: &AppHandle, state: Arc<AppRuntimeState>) {
    if launch(state.clone(), app.clone()).is_err() {
        state
            .gpt
            .subscriptions
            .unavailable
            .store(true, Ordering::Release);
    }
}

#[cfg(test)]
mod tests;
