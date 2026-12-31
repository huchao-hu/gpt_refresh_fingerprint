//! 单次查询的三个阶段。只在读、写时持有目录锁，排队和等待网络都不阻塞数据库。
use super::*;

pub(super) fn check(state: &AppRuntimeState, id: &str) -> R<()> {
    state.primary()?;
    if state.shutdown_flag.load(Ordering::Acquire) {
        return Err(INTERRUPTED.into());
    }
    let restrictions = &state.gpt.restrictions;
    restrictions.ensure_editable(id)?;
    if restrictions.awaiting_review(id, None) {
        return Err("请先核对活动会话".into());
    }
    Ok(())
}

type Prepared = R<Option<Job>>;

// 一组只开一个只读连接。每个账号准备好后立即交给执行器，不等组内最后一次解密。
pub(super) fn prepare_group(
    state: &AppRuntimeState,
    ids: &[String],
    automatic: bool,
    mut ready: impl FnMut(Prepared) -> bool,
) -> R<()> {
    let wait = measure(Stage::SubscriptionWait);
    let _sql = crate::gpt::metrics::subscription_batch(Stage::SubscriptionPrepare, ids.len());
    let mut remaining = ids;
    let mut read = |reader: &subscriptions::JobReader| -> R<bool> {
        reader.read_each(
            remaining,
            automatic,
            |id| check(state, id),
            |item| {
                if reader.needs_confirmation() {
                    return false;
                }
                remaining = &remaining[1..];
                ready(item)
            },
        )?;
        Ok(!reader.needs_confirmation())
    };
    let complete = state.storage.with_gpt_snapshot(|path| {
        drop(wait);
        let _prepare = measure(Stage::SubscriptionPrepare);
        read(&subscriptions::JobReader::snapshot(path)?)
    })?;
    if !complete {
        // 首次发现代理无法解密时，只核对尚未发出的编号，避免重复派发。
        state.storage.with_gpt(|path| {
            read(&subscriptions::JobReader::confirm_proxy(path)?)?;
            Ok(())
        })?;
    }
    Ok(())
}

#[cfg(test)]
pub(super) fn prepare(state: &AppRuntimeState, id: &str, automatic: bool) -> Prepared {
    let mut result = None;
    prepare_group(state, &[id.to_owned()], automatic, |item| {
        result = Some(item);
        true
    })?;
    result.unwrap()
}

pub(super) async fn run_group(
    state: Arc<AppRuntimeState>,
    driver: impl Driver,
    ids: Vec<String>,
    lane: Lane,
    epoch: u64,
) {
    // 每个编号至多交付一次，通道容量等于实际分组大小，不挂起持有读锁的线程。
    let (send, mut receive) = tokio::sync::mpsc::channel(ids.len());
    let keys = ids.clone();
    let prepare = blocking(&state, move |s| {
        let automatic = lane == Lane::Automatic;
        if automatic && s.gpt.tasks.busy() {
            return Ok(false);
        }
        prepare_group(s, &keys, automatic, |row| {
            send.try_send(Box::new(row)).is_ok()
        })?;
        Ok(true)
    });
    let mut remaining = ids.into_iter();
    let start = |id, job| {
        tokio::task::spawn_local(run(state.clone(), driver.clone(), id, lane, epoch, job));
    };
    let stream = async {
        while let Some(job) = receive.recv().await {
            start(remaining.next().unwrap(), *job);
        }
    };
    let (result, ()) = futures_util::future::join(prepare, stream).await;
    let jobs = &state.gpt.subscriptions;
    jobs.queue().read_complete(lane);
    match result {
        Ok(false) => {
            let mut queue = jobs.queue();
            for id in remaining.rev() {
                queue.defer(&id);
            }
            drop(queue);
            jobs.notify_both();
            return;
        }
        Err(error) => {
            for id in remaining {
                start(id, Err(error.clone()));
            }
        }
        Ok(true) => debug_assert_eq!(remaining.len(), 0),
    }
    jobs.notify(lane);
}

async fn execute(
    state: &Arc<AppRuntimeState>,
    driver: &impl Driver,
    id: &str,
    lane: Lane,
    prepared: Prepared,
) -> R<Option<writer::Saved>> {
    let scheduler = &state.gpt.subscriptions;
    // 数据库读取期间也可能开始前台任务。只归还编号，不持有已解密的会话等待。
    if lane == Lane::Automatic && state.gpt.tasks.busy() {
        scheduler.queue().defer(id);
        scheduler.notify_both();
        return Ok(None);
    }
    let Some(mut job) = prepared? else {
        // 领取后时钟可能回拨，或该账号已改为未来执行。释放编号后重查队首，
        // 避免把这次无需请求误判为以后也没有计划。
        return Ok(Some(writer::Saved {
            change: Change::Skipped,
            next_at: Some(0),
        }));
    };
    let result = if job.session.is_some() {
        check(state, id)?;
        if !scheduler.queue().begin(id) {
            // 降低并发时仍在准备，归还编号后释放本次会话。
            scheduler.notify_both();
            return Ok(None);
        }
        scheduler.notify(lane);
        let revision = scheduler.queue().revision();
        driver.emit(json!({"id":id,"running":true,"owner":lane,"revision":revision}));
        let _lookup = measure(Stage::SubscriptionLookup);
        driver.lookup(&job).await
    } else {
        Lookup::failed(Failure::Authorization)
    };
    let bytes = job.ready_to_save();
    if let Some(joined) = scheduler.queue().seal(id, bytes) {
        job.join_automatic(joined);
    }
    scheduler.notify(lane);
    let _pending = scheduler.pending_write();
    scheduler.outbox.submit(job, result).await.map(Some)
}

async fn run(
    state: Arc<AppRuntimeState>,
    driver: impl Driver,
    id: String,
    lane: Lane,
    epoch: u64,
    job: Prepared,
) {
    use futures_util::FutureExt;
    let scheduler = &state.gpt.subscriptions;
    let (filtered, due) = match &job {
        Ok(Some(job)) => (job.filtered_follower(), job.due_at()),
        _ => (false, None),
    };
    let saved = std::panic::AssertUnwindSafe(execute(&state, &driver, &id, lane, job))
        .catch_unwind()
        .await
        .unwrap_or_else(|_| Err(INTERRUPTED.into()));
    let (saved, next) = match saved {
        Ok(None) => return,
        Ok(Some(saved)) => (Ok(saved.change), saved.next_at),
        Err(error) => (Err(error), None),
    };
    let (manual, revision, earlier) = {
        let mut queue = scheduler.queue();
        // 即使旧结果已提交，在通知到达前也可能切换了计划。释放去重编号后仍须重查。
        let earlier = if epoch != queue.schedule_epoch || (filtered && saved == Ok(Change::Plan)) {
            queue.advance_scan(Some(0))
        } else if let Err(error) = &saved {
            queue.recheck_later(&id, due, now(), recovery_delay(error))
        } else {
            queue.advance_scan(next)
        };
        let manual = queue.finish(&id);
        (manual, queue.revision(), earlier)
    };
    let operation = scheduler.sequence.fetch_add(1, Ordering::Relaxed) + 1;
    let issue = match &saved {
        Err(e) if e == subscriptions::MISSING => Some("missing"),
        Err(e) if e == subscriptions::NO_AUTH => Some("authorization"),
        Err(e) if subscriptions::storage_error(e) || e == subscriptions::DATABASE_BUSY => {
            Some("storage")
        }
        Err(_) | Ok(Change::Skipped) if manual => Some("skipped"),
        _ => None,
    };
    let change = saved.unwrap_or(Change::Skipped);
    driver.emit(json!({
        "id":id,"running":false,"revision":revision,"manual":manual,"issue":issue,
        "result":{"operation":operation,"change":change}
    }));
    if (manual && lane == Lane::Automatic) || (earlier && lane == Lane::Manual) {
        scheduler.notify_both();
    } else {
        scheduler.notify(lane);
    }
}
