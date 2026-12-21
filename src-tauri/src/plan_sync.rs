//! 独立于守护线程和仪表盘轮询。只向界面返回已有卡片对应的套餐。
use gpt_refresh_core::infra::plan_summary::{CardIdentity, PlanIndex};
use serde::Serialize;
use std::collections::HashMap;
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Manager, State};

struct Request {
    revision: u32,
    minutes: u32,
    cards: Vec<CardIdentity>,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct Report {
    revision: u32,
    read_at: Option<i64>,
    badges: HashMap<String, &'static str>,
}

pub(crate) struct PlanSync {
    sender: Sender<Request>,
}

pub(crate) fn start(app: &AppHandle) {
    let (tx, rx) = mpsc::channel();
    app.manage(PlanSync { sender: tx });
    let handle = app.clone();
    // 线程不可用时只让套餐面板提示失败，不能阻止主窗口或守护服务启动。
    let _ = std::thread::Builder::new()
        .name("plan-summary".into())
        .spawn(move || {
            let Ok(first) = rx.recv() else { return };
            watch(
                first,
                |delay| rx.recv_timeout(delay),
                PlanIndex::load,
                |report| {
                    let _ = handle.emit("plan-badges-updated", report);
                },
            );
        });
}

#[tauri::command]
pub(crate) fn watch_plan_badges(
    sync: State<'_, PlanSync>,
    revision: u32,
    minutes: u32,
    cards: Vec<CardIdentity>,
) -> Result<(), &'static str> {
    if minutes == 0 {
        return Err("同步间隔必须为正整数");
    }
    sync.sender
        .send(Request {
            revision,
            minutes,
            cards,
        })
        .map_err(|_| "套餐同步暂时不可用")
}

fn interval(minutes: u32) -> Duration {
    Duration::from_secs(u64::from(minutes) * 60)
}

fn watch(
    mut request: Request,
    mut wait: impl FnMut(Duration) -> Result<Request, RecvTimeoutError>,
    mut load: impl FnMut() -> Option<PlanIndex>,
    mut publish: impl FnMut(Report),
) {
    let mut index = load();
    let mut deadline = Instant::now() + interval(request.minutes);
    loop {
        publish(Report {
            revision: request.revision,
            read_at: index.as_ref().map(|data| data.read_at),
            badges: index
                .as_ref()
                .map(|data| data.badges(&request.cards))
                .unwrap_or_default(),
        });
        match wait(deadline.saturating_duration_since(Instant::now())) {
            Ok(next) => {
                // 卡片变化仅重新匹配内存中的摘要，不触发查库，也不推迟原来的同步时间。
                if request.minutes != next.minutes {
                    deadline = Instant::now() + interval(next.minutes);
                }
                request = next;
            }
            Err(RecvTimeoutError::Timeout) => {
                index = load();
                deadline = Instant::now() + interval(request.minutes);
            }
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(revision: u32, minutes: u32) -> Request {
        Request {
            revision,
            minutes,
            cards: Vec::new(),
        }
    }

    #[test]
    fn config_changes_rematch_without_rereading_and_replace_the_deadline() {
        let mut events = [
            Ok(request(2, 5)),
            Ok(request(3, 12)),
            Err(RecvTimeoutError::Timeout),
            Err(RecvTimeoutError::Disconnected),
        ]
        .into_iter();
        let mut delays = Vec::new();
        let mut reads = 0;
        let mut reports = Vec::new();
        watch(
            request(1, 5),
            |delay| {
                delays.push(delay);
                events.next().unwrap()
            },
            || {
                reads += 1;
                None
            },
            |report| reports.push(report.revision),
        );
        assert_eq!(reads, 2);
        assert_eq!(reports, [1, 2, 3, 3]);
        assert!(delays[1] <= delays[0]);
        for (delay, minutes) in delays.into_iter().zip([5, 5, 12, 12]) {
            assert!(delay <= interval(minutes));
            assert!(delay > interval(minutes - 1));
        }
    }
}
