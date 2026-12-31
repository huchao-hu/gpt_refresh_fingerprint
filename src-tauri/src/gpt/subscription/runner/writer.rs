//! 只合并已经就绪的订阅结果，不等待凑满一批。持久化之后才唤醒相应的完成事件。
use super::*;
use std::collections::VecDeque;
use tokio::sync::oneshot;

const BATCH: usize = 64;

struct Ready {
    job: Job,
    result: Lookup,
    wait: Option<crate::gpt::metrics::Span>,
    done: oneshot::Sender<R<Change>>,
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

    pub async fn submit(&self, job: Job, result: Lookup) -> R<Change> {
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
        let n = queue.len().min(BATCH);
        queue.drain(..n).collect()
    }
}

pub(super) async fn run(state: Arc<AppRuntimeState>) {
    let jobs = &state.gpt.subscriptions;
    loop {
        jobs.outbox.ready.notified().await;
        // 给本轮已经返回的查询一次提交机会，无固定延时。
        tokio::task::yield_now().await;
        #[cfg(test)]
        let _writer = jobs.writer.lock().await;
        let batch = jobs.outbox.drain();
        if batch.is_empty() {
            continue;
        }
        let more = batch.len() == BATCH;
        // 阻塞任务异常时，发送端随任务释放，调用方按中断处理。
        let _ = blocking(&state, move |s| {
            commit(s, batch);
            Ok(())
        })
        .await;
        if more {
            jobs.outbox.ready.notify_one();
        }
    }
}

fn commit(state: &AppRuntimeState, mut batch: VecDeque<Box<Ready>>) {
    let jobs = &state.gpt.subscriptions;
    let saved = state.storage.with_gpt_snapshot(|path| {
        for row in &mut batch {
            row.wait.take();
        }
        let _commit = measure(Stage::SubscriptionCommit);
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
        subscriptions::finish_batch(
            path,
            &rows,
            now(),
            &excluded,
            &state.gpt.subscription_counts,
            |id| worker::check(state, id),
        )
    });
    let results = saved.unwrap_or_else(|error| vec![Err(error); batch.len()]);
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
        let _ = row.done.send(result);
    }
}

#[cfg(test)]
pub(super) fn commit_one(state: &AppRuntimeState, job: Job, result: Lookup) -> R<Change> {
    let (done, mut receive) = oneshot::channel();
    commit(
        state,
        VecDeque::from([Box::new(Ready {
            job,
            result,
            wait: None,
            done,
        })]),
    );
    receive.try_recv().unwrap()
}
