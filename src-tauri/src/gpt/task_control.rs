//! 同一时间最多一个任务。取消消息即使先到，也只能影响指定任务。
use super::R;
use std::sync::Mutex;

#[derive(Default)]
struct Slot {
    active: Option<u64>,
    cancelled: Option<u64>,
}

#[derive(Default)]
pub(super) struct Tasks {
    slot: Mutex<Slot>,
    finished: tokio::sync::Notify,
}

pub(super) struct Running<'a>(&'a Tasks);

impl Tasks {
    fn slot(&self) -> std::sync::MutexGuard<'_, Slot> {
        self.slot.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn start(&self, id: u64) -> R<Running<'_>> {
        let mut slot = self.slot();
        if slot.active.is_some() {
            return Err("已有登录或检查任务正在执行".into());
        }
        slot.cancelled = slot.cancelled.filter(|pending| *pending == id);
        slot.active = Some(id);
        Ok(Running(self))
    }

    // 仅自动订阅调度器消费，结束信号可在它进入等待前留存一次。
    pub async fn finished(&self) {
        self.finished.notified().await;
    }

    pub fn busy(&self) -> bool {
        self.slot().active.is_some()
    }

    pub fn cancel(&self, id: u64) {
        let mut slot = self.slot();
        // 同一窗口按递增编号发起任务。过期取消不能覆盖当前任务的取消。
        if slot.active.is_none_or(|active| active == id) {
            slot.cancelled = Some(slot.cancelled.map_or(id, |old| old.max(id)));
        }
    }

    pub fn cancelled(&self, id: u64) -> bool {
        self.slot().cancelled == Some(id)
    }
}

impl Drop for Running<'_> {
    fn drop(&mut self) {
        *self.0.slot() = Slot::default();
        self.0.finished.notify_one();
    }
}

#[test]
fn cancellation_never_crosses_task_boundaries() {
    let tasks = Tasks::default();
    tasks.cancel(7);
    tasks.cancel(6);
    let first = tasks.start(7).unwrap();
    assert!(tasks.cancelled(7));
    assert!(tasks.start(8).is_err());
    drop(first);
    let _second = tasks.start(8).unwrap();
    tasks.cancel(7);
    assert!(!tasks.cancelled(8));
    tasks.cancel(8);
    tasks.cancel(7);
    assert!(tasks.cancelled(8));
}
