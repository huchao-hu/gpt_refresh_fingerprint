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
    let mut remaining = ids;
    let mut read = |reader: &subscriptions::JobReader| {
        while let Some((id, tail)) = remaining.split_first() {
            let item = check(state, id).and_then(|_| reader.read(id, automatic, now()));
            if reader.needs_confirmation() {
                return false;
            }
            remaining = tail;
            if !ready(item) {
                break;
            }
        }
        true
    };
    let complete = state.storage.with_gpt_snapshot(|path| {
        drop(wait);
        let _prepare = measure(Stage::SubscriptionPrepare);
        Ok(read(&subscriptions::JobReader::snapshot(path)?))
    })?;
    if !complete {
        // 首次发现代理无法解密时，只核对尚未发出的编号，避免重复派发。
        state.storage.with_gpt(|path| {
            read(&subscriptions::JobReader::confirm_proxy(path)?);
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
        tokio::task::spawn_local(run(state.clone(), driver.clone(), id, lane, job));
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
) -> R<Option<Change>> {
    let scheduler = &state.gpt.subscriptions;
    // 数据库读取期间也可能开始前台任务。只归还编号，不持有已解密的会话等待。
    if lane == Lane::Automatic && state.gpt.tasks.busy() {
        scheduler.queue().defer(id);
        scheduler.notify_both();
        return Ok(None);
    }
    let Some(mut job) = prepared? else {
        return Ok(Some(Change::Skipped));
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
    job: Prepared,
) {
    use futures_util::FutureExt;
    let scheduler = &state.gpt.subscriptions;
    let filtered = matches!(&job, Ok(Some(job)) if job.filtered_follower());
    let saved = std::panic::AssertUnwindSafe(execute(&state, &driver, &id, lane, job))
        .catch_unwind()
        .await
        .unwrap_or_else(|_| Err(INTERRUPTED.into()));
    if matches!(saved, Ok(None)) {
        return;
    }
    let (manual, revision) = {
        let mut queue = scheduler.queue();
        (queue.finish(&id), queue.revision())
    };
    let operation = scheduler.sequence.fetch_add(1, Ordering::Relaxed) + 1;
    let issue = match &saved {
        Err(e) if e == subscriptions::MISSING => Some("missing"),
        Err(e) if e == subscriptions::NO_AUTH => Some("authorization"),
        Err(e) if subscriptions::storage_error(e) => Some("storage"),
        Err(_) | Ok(Some(Change::Skipped)) if manual => Some("skipped"),
        _ => None,
    };
    let change = saved.unwrap_or(None);
    driver.emit(json!({
        "id":id,"running":false,"revision":revision,"manual":manual,"issue":issue,
        "result":{"operation":operation,"change":change.unwrap_or(Change::Skipped)}
    }));
    // 释放同账号的去重标记后再核对原计划。未到期的账号不会因套餐变化而提前刷新。
    if filtered && change == Some(Change::Plan) {
        scheduler.plan_changed.notify_one();
    }
    if manual && lane == Lane::Automatic {
        scheduler.notify_both();
    } else {
        scheduler.notify(lane);
    }
}
