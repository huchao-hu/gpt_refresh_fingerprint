//! 批次内共享并发设置。只准备有空位的账号，网络等待不占用数据库线程。
use super::{
    check_account, model, report::FailureRows, valid_proxy, AppRuntimeState, Database, Kind,
    LoginInput, Outcome, Progress, Reason, Reply, ReportRow, Task, TaskFailure, TaskResult, R,
};
use futures_util::{future::select, future::Either, stream::FuturesUnordered, StreamExt};
use model::{BatchScope, ScopeSelection, SkipReason, PAGE_SIZE};
use serde::Serialize;
use serde_json::{json, Value};
use std::{
    collections::HashSet,
    future::Future,
    pin::pin,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tauri::{Emitter, WebviewWindow};
use zeroize::Zeroizing;

const INTERRUPTED: &str = "账号操作中断，请刷新后核对";
const SCOPE_CHANGED: &str = "batch_scope_changed";

pub(super) enum Selection {
    Ids(Vec<String>),
    Scope { scope: BatchScope, revision: String },
}

struct Job {
    position: usize,
    id: String,
    skip: Option<SkipReason>,
}

struct Prepared {
    job: Job,
    account: model::Prepared<LoginInput>,
}

struct Completed(usize, ReportRow);

impl Job {
    fn complete(self, result: R<TaskResult>) -> Completed {
        Completed(
            self.position,
            ReportRow {
                id: self.id,
                result: result.unwrap_or_else(|e| TaskResult::error(e.into())),
            },
        )
    }
}

struct Batch {
    app: Arc<AppRuntimeState>,
    proxy: Zeroizing<String>,
    kind: Kind,
    task_id: u64,
}

impl Batch {
    fn task(&self) -> Task<'_> {
        Task {
            app: &self.app,
            proxy: self.proxy.trim(),
            kind: self.kind,
            task_id: self.task_id,
            emit: &|_| {},
        }
    }

    async fn prepare(self: Arc<Self>, job: Job) -> Result<Prepared, Completed> {
        let position = job.position;
        let id = job.id.clone();
        tauri::async_runtime::spawn_blocking(move || {
            if self.task().stopped() {
                return Err(job.complete(Ok(TaskResult::error(TaskFailure::Cancelled))));
            }
            if let Some(skip) = job.skip {
                let skip = self.app.gpt.restrictions.skip(&job.id).unwrap_or(skip);
                return Err(job.complete(Ok(TaskResult::skipped(skip))));
            }
            match self.task().prepare(&job.id, self.kind == Kind::Login) {
                Ok(Ok(account)) => Ok(Prepared { job, account }),
                Ok(Err(skip)) => Err(job.complete(Ok(TaskResult::skipped(skip)))),
                Err(error) => Err(job.complete(Err(error))),
            }
        })
        .await
        .unwrap_or_else(|_| {
            Err(Job {
                position,
                id,
                skip: None,
            }
            .complete(Err(INTERRUPTED.into())))
        })
    }

    async fn execute(self: Arc<Self>, prepared: Prepared) -> Completed {
        let Prepared { job, account } = prepared;
        let id = job.id.clone();
        let result = if self.kind == Kind::Login {
            // 登录客户端使用同步入口，每个队列空位只提交一个后台登录。
            tauri::async_runtime::spawn_blocking(move || self.task().login_prepared(&id, account))
                .await
                .unwrap_or_else(|_| Err(INTERRUPTED.into()))
        } else {
            self.check(id, account).await
        };
        job.complete(result)
    }

    async fn check(
        self: Arc<Self>,
        id: String,
        account: model::Prepared<LoginInput>,
    ) -> R<TaskResult> {
        let pending = account.pending;
        let mut session = account.old.ok_or("请先登录 GPT")?;
        let checked = check_account(
            self.kind,
            self.proxy.trim(),
            pending.email(),
            &mut session,
            || self.task().stopped(),
            |_| {},
        )
        .await;
        tauri::async_runtime::spawn_blocking(move || {
            self.task().finish_check(&id, pending, session, checked)
        })
        .await
        .unwrap_or_else(|_| Err(INTERRUPTED.into()))
    }
}

// 准备和写回走短阻塞操作。等待一项准备时，也继续驱动已启动的查询。
async fn schedule<J, I, O, P, W>(
    jobs: impl Iterator<Item = J>,
    limit: usize,
    stopped: impl Fn() -> bool,
    prepare: impl Fn(J) -> P,
    work: impl Fn(I) -> W,
    mut complete: impl FnMut(O),
) where
    P: Future<Output = Result<I, O>>,
    W: Future<Output = O>,
{
    let mut active = FuturesUnordered::new();
    let mut queue = jobs;
    while !stopped() {
        if active.len() >= limit {
            if let Some(result) = active.next().await {
                complete(result);
            }
            continue;
        }
        let Some(job) = queue.next() else { break };
        let mut preparing = pin!(prepare(job));
        let prepared = loop {
            if active.is_empty() {
                break preparing.await;
            }
            match select(preparing.as_mut(), active.next()).await {
                Either::Left((prepared, _)) => break prepared,
                Either::Right((Some(result), _)) => complete(result),
                Either::Right((None, _)) => break preparing.await,
            }
        };
        match prepared {
            Ok(input) => active.push(work(input)),
            Err(result) => complete(result),
        }
    }
    while let Some(result) = active.next().await {
        complete(result);
    }
}

#[derive(Default, Serialize, Clone, Copy)]
struct Counts {
    yes: usize,
    no: usize,
    invalid: usize,
    official: usize,
    skip: usize,
    failed: usize,
    cancelled: usize,
}

#[derive(Default, Serialize, Clone, Copy)]
struct Plans {
    token: usize,
    missing: usize,
    renewed: usize,
}

#[derive(Default, Serialize, Clone, Copy)]
struct Skipped {
    login: usize,
    credentials: usize,
}

#[derive(Default, Serialize, Clone, Copy)]
struct Summary {
    total: usize,
    processed: usize,
    counts: Counts,
    plans: Plans,
    skipped: Skipped,
}

impl Summary {
    /// 返回是否属于可在本批失败列表重新查看的结果。
    fn record(&mut self, kind: Kind, row: &TaskResult) -> bool {
        self.processed += 1;
        match row.outcome {
            Outcome::Skip => {
                self.counts.skip += 1;
                self.skipped.login += usize::from(kind != Kind::Login && row.reason.is_none());
                self.skipped.credentials +=
                    usize::from(matches!(row.reason, Some(Reason::MissingCredentials)));
            }
            Outcome::Cancelled => self.counts.cancelled += 1,
            _ if matches!(
                row.reason,
                Some(Reason::OfficialDisabled | Reason::OfficialUnsaved)
            ) =>
            {
                self.counts.official += 1;
            }
            _ if matches!(
                row.reason,
                Some(Reason::InvalidSession | Reason::InvalidSessionUnsaved)
            ) || (kind == Kind::Token && row.outcome == Outcome::No) =>
            {
                self.counts.invalid += 1;
            }
            Outcome::Yes => {
                self.counts.yes += 1;
                self.plans.token += usize::from(row.plan_source == Some("token"));
                self.plans.missing += usize::from(row.plan_source == Some("missing"));
                self.plans.renewed += usize::from(row.renewed == Some(true));
            }
            Outcome::No => self.counts.no += 1,
            Outcome::Failed => {
                self.counts.failed += 1;
                return true;
            }
        }
        false
    }
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct ScopeProgress {
    task_id: u64,
    stage: &'static str,
    summary: Summary,
    #[serde(skip_serializing_if = "Option::is_none")]
    changed_ids: Option<Vec<String>>,
}

// 仅供列表判断是否需要重读。超过一页就省略编号，由页面按原方式核对。
struct ViewChanges(Option<Vec<String>>);

impl Default for ViewChanges {
    fn default() -> Self {
        Self(Some(Vec::new()))
    }
}

impl ViewChanges {
    fn record(&mut self, id: &str) {
        if let Some(ids) = &mut self.0 {
            if ids.len() == PAGE_SIZE || id.is_empty() || id.len() > 128 {
                self.0 = None;
            } else {
                ids.push(id.to_owned());
            }
        }
    }

    fn take(&mut self) -> Option<Vec<String>> {
        std::mem::take(self).0
    }
}

#[derive(Serialize)]
pub(crate) struct ScopeReport {
    summary: Summary,
    cancelled: bool,
}

struct Failures {
    task_id: u64,
    rows: FailureRows,
    finished: bool,
}

// 只保存最近一批的失败明细，正在执行的结果按页取回。
#[derive(Default)]
pub(super) struct Reports(Mutex<Option<Failures>>);

impl Reports {
    fn with<T>(&self, read: impl FnOnce(&mut Option<Failures>) -> T) -> T {
        read(&mut self.0.lock().unwrap_or_else(|e| e.into_inner()))
    }

    fn start(&self, task_id: u64) {
        // 大报告在释放锁后析构，避免关闭时阻塞下一次读页。
        self.with(|report| {
            report.replace(Failures {
                task_id,
                rows: FailureRows::default(),
                finished: false,
            })
        });
    }

    fn record(&self, task_id: u64, row: Completed) {
        self.with(|report| {
            if let Some(report) = report
                .as_mut()
                .filter(|r| r.task_id == task_id && !r.finished)
            {
                report.rows.push(row.1);
            }
        });
    }

    fn finish(&self, task_id: u64) {
        self.with(|report| {
            if let Some(report) = report.as_mut().filter(|r| r.task_id == task_id) {
                // 已经展示的页不能因收尾重排而移动，封存后也不再接受迟到的记录。
                report.finished = true;
            }
        });
    }

    pub fn page(&self, task_id: u64, page: usize) -> R<Value> {
        if page == 0 {
            return Err("本批失败记录页码无效".into());
        }
        let (rows, total, page, pages) = self.with(|report| {
            let report = report
                .as_ref()
                .filter(|r| r.task_id == task_id)
                .ok_or("批量报告已关闭")?;
            let total = report.rows.len();
            let pages = total.div_ceil(PAGE_SIZE).max(1);
            let page = page.min(pages);
            let start = (page - 1) * PAGE_SIZE;
            let rows = report.rows.page(start..(start + PAGE_SIZE).min(total));
            Ok::<_, &str>((rows, total, page, pages))
        })?;
        Ok(json!({ "rows": rows, "total": total, "page": page, "pages": pages }))
    }

    pub fn dismiss(&self, task_id: u64, busy: bool) {
        // 只保护尚在追加的报告。单项操作进行中也能释放已经封存的旧报告。
        self.with(|report| report.take_if(|r| r.task_id == task_id && (r.finished || !busy)));
    }

    // 仅在单项操作覆盖旧提示时核对，避免把整批失败编号常驻到前端。
    pub fn contains(&self, task_id: u64, id: &str) -> bool {
        self.with(|report| {
            report
                .as_ref()
                .is_some_and(|r| r.task_id == task_id && r.finished && r.rows.contains(id))
        })
    }
}

pub(super) fn preview(app: &AppRuntimeState, scope: BatchScope, kind: Kind) -> R<Value> {
    app.storage.with_gpt_snapshot(|path| {
        let plan = app
            .gpt
            .restrictions
            .batch_selection(path, scope, kind, false)?;
        let concurrency = model::subscriptions::check_concurrency(path)?;
        Ok(json!({
            "total": plan.total, "needsLogin": plan.needs_login, "roster":plan.roster,
            "missingCredentials": plan.missing_credentials,
            "existingSessions": plan.existing_sessions,
            "revision": format!("{concurrency}:{}",plan.revision), "concurrency":concurrency,
        }))
    })
}

pub(super) async fn run(
    app: Arc<AppRuntimeState>,
    window: WebviewWindow,
    task_id: u64,
    kind: Kind,
    proxy: String,
    selection: Selection,
) -> R<Reply> {
    app.primary()?;
    let is_scope = matches!(&selection, Selection::Scope { .. });
    if kind == Kind::Login && !is_scope {
        return Err("批量登录需要先确认账号范围".into());
    }
    if !proxy.trim().is_empty() && !valid_proxy(proxy.trim()) {
        return Err("代理地址格式无效".into());
    }
    let _running = app.gpt.tasks.start(task_id)?;
    let batch = Arc::new(Batch {
        app: app.clone(),
        proxy: Zeroizing::new(proxy),
        kind,
        task_id,
    });
    let source = app.clone();
    let (ids, skips, limit, pre_skipped, total) = tauri::async_runtime::spawn_blocking(move || {
        if !source.gpt.restrictions.restored() {
            source
                .storage
                .with_gpt(|path| source.gpt.restrictions.restore(path))?;
        }
        source.storage.with_gpt_snapshot(|path| {
            let limit = model::subscriptions::check_concurrency(path)?;
            match selection {
                Selection::Ids(ids) => {
                    if ids.is_empty() || ids.iter().collect::<HashSet<_>>().len() != ids.len() {
                        return Err("请选择有效账号".into());
                    }
                    let skips = Database::selection(path, &ids, kind)?;
                    let total = ids.len();
                    Ok((ids, skips, limit, Skipped::default(), total))
                }
                Selection::Scope { scope, revision } => {
                    let ScopeSelection {
                        ids,
                        total,
                        needs_login,
                        missing_credentials,
                        revision: current,
                        ..
                    } = source
                        .gpt
                        .restrictions
                        .batch_selection(path, scope, kind, true)?;
                    if format!("{limit}:{current}") != revision {
                        return Err(SCOPE_CHANGED.into());
                    }
                    if total == 0 {
                        return Err("请选择有效账号".into());
                    }
                    if kind == Kind::Login && ids.is_empty() {
                        return Err("没有可登录的账号，请先保存密码和 2FA 密钥".into());
                    }
                    let skipped = Skipped {
                        login: needs_login,
                        credentials: missing_credentials,
                    };
                    Ok((ids, Vec::new(), limit, skipped, total))
                }
            }
        })
    })
    .await
    .map_err(|_| INTERRUPTED)??;
    let mut skips = skips.into_iter();
    let jobs = ids.into_iter().enumerate().map(|(position, id)| Job {
        position,
        id,
        skip: skips.next().flatten(),
    });
    let stopped = || batch.task().stopped();
    let prepare = |job| batch.clone().prepare(job);
    let execute = |input| batch.clone().execute(input);
    if is_scope {
        let reports = &app.gpt.batch_reports;
        reports.start(task_id);
        let mut summary = Summary {
            total,
            ..Default::default()
        };
        if !stopped() {
            summary.skipped = pre_skipped;
            summary.counts.skip = pre_skipped.login + pre_skipped.credentials;
            summary.processed = summary.counts.skip;
        }
        let publish = |summary, changed_ids| {
            let _ = window.emit_to(
                "main",
                "gpt-progress",
                ScopeProgress {
                    task_id,
                    stage: "summary",
                    summary,
                    changed_ids,
                },
            );
        };
        let mut changes = ViewChanges::default();
        publish(summary, changes.take());
        let mut last = Instant::now();
        schedule(jobs, limit, stopped, prepare, execute, |done| {
            changes.record(&done.1.id);
            if summary.record(kind, &done.1.result) {
                reports.record(task_id, done);
            }
            if last.elapsed() >= Duration::from_millis(100) {
                last = Instant::now();
                publish(summary, changes.take());
            }
        })
        .await;
        reports.finish(task_id);
        let cancelled = summary.counts.cancelled > 0 || (stopped() && summary.processed < total);
        return Ok(Reply::ScopeReport(ScopeReport { summary, cancelled }));
    }

    let mut rows = Vec::with_capacity(total);
    schedule(jobs, limit, stopped, prepare, execute, |done| {
        let row = &done.1;
        let _ = window.emit_to(
            "main",
            "gpt-progress",
            Progress {
                task_id,
                id: &row.id,
                stage: "done",
                result: Some(row),
            },
        );
        rows.push(done);
    })
    .await;
    rows.sort_unstable_by_key(|row| row.0);
    Ok(Reply::report(
        rows.into_iter().map(|row| row.1).collect(),
        total,
        stopped(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};

    #[test]
    fn report_changes_fit_one_page_or_require_a_full_refresh() {
        let mut changes = ViewChanges::default();
        for n in 0..PAGE_SIZE {
            changes.record(&format!("local-{n}"));
        }
        let event = |changes: &mut ViewChanges| {
            json!(ScopeProgress {
                task_id: 12,
                stage: "summary",
                summary: Summary::default(),
                changed_ids: changes.take(),
            })
        };
        let first = event(&mut changes);
        assert_eq!(first["changedIds"].as_array().unwrap().len(), PAGE_SIZE);
        assert_eq!(first["changedIds"][0], "local-0");
        for _ in 0..(PAGE_SIZE * 2) {
            changes.record("other");
        }
        assert!(event(&mut changes).get("changedIds").is_none());
        changes.record("next");
        assert_eq!(event(&mut changes)["changedIds"], json!(["next"]));
        assert_eq!(event(&mut changes)["changedIds"], json!([]));
    }

    #[test]
    fn report_keeps_page_order_after_completion_and_rejects_late_rows() {
        let reports = Reports::default();
        reports.start(41);
        let note = |position| {
            Completed(
                position,
                ReportRow {
                    id: format!("row-{position}"),
                    result: TaskResult::new(Outcome::Failed, "模拟错误"),
                },
            )
        };
        for position in (1..=PAGE_SIZE).rev() {
            reports.record(41, note(position));
        }
        let first = reports.page(41, 1).unwrap();
        reports.record(41, note(0));
        assert!(!reports.contains(41, "row-0"));
        reports.finish(41);
        assert!(reports.contains(41, "row-0"));
        assert!(!reports.contains(42, "row-0"));
        assert!(!reports.contains(41, "missing"));
        assert_eq!(reports.page(41, 1).unwrap()["rows"], first["rows"]);
        reports.record(41, note(99));
        let last = reports.page(41, 2).unwrap();
        assert_eq!(last["total"], PAGE_SIZE + 1);
        assert_eq!(last["rows"][0]["id"], "row-0");
        reports.start(42);
        assert!(!reports.contains(41, "row-0"));
        reports.dismiss(41, false);
        assert!(reports.page(41, 1).is_err());
        assert_eq!(reports.page(42, 1).unwrap()["total"], 0);
        // 在途报告不能误删。已经完成的报告可在另一任务执行时立即释放。
        reports.dismiss(42, true);
        assert!(reports.page(42, 1).is_ok());
        reports.finish(42);
        reports.dismiss(42, true);
        assert!(reports.page(42, 1).is_err());
        reports.start(43);
        reports.dismiss(43, false);
        assert!(reports.page(43, 1).is_err());
    }

    #[test]
    fn report_preserves_exact_ids_and_messages_across_blocks() {
        let reports = Reports::default();
        reports.start(7);
        let count = 535;
        let message = |i: usize| match i {
            256 => "长错误🙂".repeat(7000),
            257 => String::new(),
            _ => format!("第 {} 类错误", i % 5),
        };
        for i in 0..count {
            reports.record(
                7,
                Completed(
                    i,
                    ReportRow {
                        id: format!("本地-{i}"),
                        result: TaskResult::new(Outcome::Failed, message(i)),
                    },
                ),
            );
        }
        reports.finish(7);
        for id in ["本地-0", "本地-255", "本地-256", "本地-534"] {
            assert!(reports.contains(7, id));
        }
        for id in ["", "本地-", "1本地-2", "本地-535"] {
            assert!(!reports.contains(7, id));
        }
        let mut i = 0;
        for page in 1..=count.div_ceil(PAGE_SIZE) {
            let data = reports.page(7, page).unwrap();
            for row in data["rows"].as_array().unwrap() {
                assert_eq!(row["id"], format!("本地-{i}"));
                assert_eq!(row["text"], message(i));
                i += 1;
            }
        }
        assert_eq!(i, count);
        assert_eq!(
            reports.page(7, usize::MAX).unwrap()["page"],
            count.div_ceil(PAGE_SIZE)
        );
    }

    #[test]
    fn report_keeps_only_fields_used_for_failure_history() {
        let reports = Reports::default();
        reports.start(1);
        let mut result =
            TaskResult::new(Outcome::Failed, "模拟错误").with_reason(Reason::TrialRestricted);
        result.plan_source = Some("token");
        result.renewed = Some(true);
        reports.record(
            1,
            Completed(
                0,
                ReportRow {
                    id: "item".into(),
                    result,
                },
            ),
        );
        let page = reports.page(1, 1).unwrap();
        let row = &page["rows"][0];
        assert_eq!(row["id"], "item");
        assert_eq!(row["text"], "模拟错误");
        assert_eq!(row["outcome"], "failed");
        assert_eq!(row["reason"], "trialRestricted");
        assert!(row["recordedAt"].is_u64());
        assert_eq!(row.as_object().unwrap().len(), 5);
        assert!(reports.page(1, 0).is_err());
    }

    #[test]
    fn scheduler_fills_slots_and_stops_dispatching_after_cancellation() {
        let runtime = super::super::chrome::Client::runtime().unwrap();
        runtime.block_on(async {
            for (limit, stop_on_result) in [(1, false), (3, false), (3, true)] {
                let active = Cell::new(0);
                let peak = Cell::new(0);
                let stopped = Cell::new(false);
                let finished = RefCell::new(Vec::new());
                schedule(
                    0..8,
                    limit,
                    || stopped.get(),
                    |id| std::future::ready(Ok(id)),
                    |id| {
                        let (active, peak) = (&active, &peak);
                        async move {
                            active.set(active.get() + 1);
                            peak.set(peak.get().max(active.get()));
                            tokio::task::yield_now().await;
                            active.set(active.get() - 1);
                            id
                        }
                    },
                    |id| {
                        finished.borrow_mut().push(id);
                        if stop_on_result {
                            stopped.set(true);
                        }
                    },
                )
                .await;
                assert_eq!(peak.get(), limit);
                let mut finished = finished.into_inner();
                finished.sort_unstable();
                let count = if stop_on_result { limit } else { 8 };
                assert_eq!(finished, (0..count).collect::<Vec<_>>());
            }
        });
    }

    #[test]
    fn a_free_slot_starts_the_next_account_while_the_first_is_waiting() {
        let runtime = super::super::chrome::Client::runtime().unwrap();
        runtime.block_on(async {
            let next = tokio::sync::Notify::new();
            let mut completed = Vec::new();
            let work = schedule(
                0..4,
                3,
                || false,
                |id| std::future::ready(Ok(id)),
                |id| {
                    let next = &next;
                    async move {
                        if id == 0 {
                            next.notified().await;
                        } else if id == 3 {
                            next.notify_one();
                        }
                        id
                    }
                },
                |id| completed.push(id),
            );
            tokio::time::timeout(Duration::from_secs(2), work)
                .await
                .unwrap();
            assert_eq!(completed.len(), 4);
            assert_eq!(completed.last(), Some(&0));
        });
    }
}
