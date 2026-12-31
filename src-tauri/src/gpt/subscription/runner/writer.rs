//! 只合并已经就绪的订阅结果，不等待凑满一批。持久化之后才唤醒相应的完成事件。
use super::*;
use std::collections::VecDeque;
use tokio::sync::oneshot;

// 一次事务最多容纳两组正常大小的 SQL。每条语句仍单独受行数和绑定字节数限制。
const TRANSACTION_ROWS: usize = 2 * subscriptions::WRITE_GROUP;

fn transaction_size(ready: usize) -> usize {
    if ready <= TRANSACTION_ROWS {
        return ready;
    }
    // 超过一笔事务时为下一笔保留至少一组。159 条按 95 + 64 提交，
    // 多数账号在第一笔完成，末批也无需为了凑整组等待新结果。
    (ready - subscriptions::WRITE_GROUP).min(TRANSACTION_ROWS)
}

pub(super) struct Saved {
    pub change: Change,
    pub next_at: Option<u64>,
}

struct Ready {
    job: Job,
    result: Lookup,
    wait: Option<crate::gpt::metrics::Span>,
    done: oneshot::Sender<R<Saved>>,
}

#[derive(Default)]
pub(super) struct Outbox {
    // 每个账号的待写入内存由原队列分组统计。队列扩容时只移动指针。
    pending: Mutex<VecDeque<Box<Ready>>>,
    ready: Notify,
}

impl Outbox {
    fn pending(&self) -> MutexGuard<'_, VecDeque<Box<Ready>>> {
        self.pending.lock().unwrap_or_else(|e| e.into_inner())
    }

    #[cfg(test)]
    pub fn waiting(&self) -> usize {
        self.pending().len()
    }

    pub fn clear(&self) {
        self.pending().clear();
    }

    pub async fn submit(&self, job: Job, result: Lookup) -> R<Saved> {
        let (done, receive) = oneshot::channel();
        let wait = measure(Stage::SubscriptionWriteWait);
        self.pending().push_back(Box::new(Ready {
            job,
            result,
            wait,
            done,
        }));
        self.ready.notify_one();
        receive.await.unwrap_or_else(|_| Err(INTERRUPTED.into()))
    }

    fn drain(&self) -> VecDeque<Box<Ready>> {
        let mut queue = self.pending();
        let n = queue.len().min(subscriptions::WRITE_GROUP);
        queue.drain(..n).collect()
    }

    // 已持有 SQLite 写事务，只尝试一次。入队锁被占用时立即处理原批次。
    fn try_fill(&self, batch: &mut VecDeque<Box<Ready>>) {
        if let Ok(mut queue) = self.pending.try_lock() {
            let target = transaction_size(batch.len() + queue.len());
            let extra = target.saturating_sub(batch.len());
            if extra != 0 {
                batch.extend(queue.drain(..extra));
            }
        }
    }
}

pub(super) async fn run(state: Arc<AppRuntimeState>) {
    let jobs = &state.gpt.subscriptions;
    loop {
        jobs.outbox.ready.notified().await;
        #[cfg(test)]
        let _writer = jobs.writer.lock().await;
        if jobs.outbox.pending().is_empty() {
            continue;
        }
        // 立刻派发写任务，到阻塞线程真正开始时再取已到达的结果，不让出时间等凑批。
        let mut retry = None;
        // 阻塞任务异常时，发送端随任务释放，调用方按中断处理。
        // 只有 SQLite 明确返回忙锁、事务未提交时才复用本批结果。
        // 等待时已释放连接与目录锁，仍按原队列计入待写入字节，不重复查询订阅。
        while let Ok(Some(batch)) = blocking(&state, move |s| {
            let fresh = retry.is_none();
            let batch = retry.unwrap_or_else(|| s.gpt.subscriptions.outbox.drain());
            Ok(if batch.is_empty() {
                None
            } else {
                commit(s, batch, fresh)
            })
        })
        .await
        {
            if state.shutdown_flag.load(Ordering::Acquire) {
                return;
            }
            retry = Some(batch);
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        if !jobs.outbox.pending().is_empty() {
            jobs.outbox.ready.notify_one();
        }
    }
}

fn commit(
    state: &AppRuntimeState,
    mut batch: VecDeque<Box<Ready>>,
    fresh: bool,
) -> Option<VecDeque<Box<Ready>>> {
    let jobs = &state.gpt.subscriptions;
    let saved = state.storage.with_gpt_snapshot(|path| {
        let initial = batch.len();
        for row in &mut batch {
            row.wait.take();
        }
        let _commit = measure(Stage::SubscriptionCommit);
        subscriptions::with_writer(path, initial, |writer| {
            // 忙锁重试必须沿用相同的结果，避免重试期间不断扩大本批次。
            if fresh {
                jobs.outbox.try_fill(&mut batch);
                for row in batch.iter_mut().skip(initial) {
                    row.wait.take();
                }
            }
            let excluded = if batch
                .iter()
                .any(|row| row.result.expiry == Err(Failure::Proxy))
            {
                state.gpt.restrictions.subscription_exclusions()
            } else {
                Vec::new()
            };
            let rows = batch
                .iter()
                .map(|row| (&row.job, row.result))
                .collect::<Vec<_>>();
            let at = now();
            writer
                .finish(&rows, at, &excluded, &state.gpt.subscription_counts, |id| {
                    worker::check(state, id)
                })
                .map(|results| (results, at))
        })
    });
    let (results, at) = match saved {
        Ok(saved) => saved,
        Err(error) if error == subscriptions::DATABASE_BUSY => return Some(batch),
        Err(error) => (vec![Err(error); batch.len()], 0),
    };
    let failed = results
        .iter()
        .any(|r| r.as_ref().is_err_and(|e| subscriptions::storage_error(e)));
    if failed {
        jobs.storage_paused.store(true, Ordering::Release);
    }
    if failed || results.contains(&Ok(Change::Page)) {
        jobs.wake();
    }
    let mut rate = jobs.rate.lock().unwrap_or_else(|e| e.into_inner());
    for (row, result) in batch.into_iter().zip(results) {
        if row.job.automatic() && row.result.expiry.is_ok() && result.is_ok() {
            rate.record();
        }
        let _ = row.done.send(result.map(|change| Saved {
            change,
            next_at: row.job.wake_after_commit(row.result, at),
        }));
    }
    None
}

#[cfg(test)]
pub(super) fn commit_one(state: &AppRuntimeState, job: Job, result: Lookup) -> R<Change> {
    let (done, mut receive) = oneshot::channel();
    let retry = commit(
        state,
        VecDeque::from([Box::new(Ready {
            job,
            result,
            wait: None,
            done,
        })]),
        false,
    );
    if retry.is_some() {
        return Err(subscriptions::DATABASE_BUSY.into());
    }
    receive.try_recv().unwrap().map(|saved| saved.change)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ready_results_bound_each_transaction_and_keep_a_full_final_group() {
        assert_eq!(subscriptions::WRITE_GROUP, 64);
        for (ready, expected) in [
            (0, 0),
            (1, 1),
            (64, 64),
            (65, 65),
            (128, 128),
            (129, 65),
            (159, 95),
            (192, 128),
            (193, 128),
            (256, 128),
        ] {
            assert_eq!(transaction_size(ready), expected);
        }
        for ready in 1..=1024 {
            let mut left = ready;
            let mut commits = 0;
            while left != 0 {
                let n = transaction_size(left);
                assert!((1..=left.min(128)).contains(&n));
                left -= n;
                assert!(left == 0 || left >= subscriptions::WRITE_GROUP);
                commits += 1;
            }
            assert_eq!(commits, ready.div_ceil(128));
        }
    }

    #[test]
    fn ready_results_never_wait_for_a_busy_queue_during_transaction() {
        let outbox = Outbox::default();
        let (done, received) = std::sync::mpsc::channel();
        std::thread::scope(|scope| {
            let held = outbox.pending();
            scope.spawn(|| {
                let mut batch = VecDeque::new();
                outbox.try_fill(&mut batch);
                done.send(batch.len()).unwrap();
            });
            let result = received.recv_timeout(Duration::from_secs(2));
            drop(held);
            assert_eq!(result, Ok(0));
        });
    }
}
