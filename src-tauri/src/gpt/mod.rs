//! GPT 独立账号库。授权只属于本应用，不读取 Codex 登录文件，不修改房卡。
mod activity_sessions;
mod batch;
mod chat;
mod chrome;
mod fingerprint;
mod metrics;
mod model;
mod report;
mod site;
mod subscription;
mod task_control;
#[cfg(test)]
mod tests;

use super::AppRuntimeState;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use model::{Account, Database, Form, Kind, OfficialRejection, PendingTask, Session, TokenCheck};
use report::{Outcome, Reason, ReportRow, TaskResult};
use serde::Deserialize;
use serde_json::Value;
use std::{
    collections::HashSet,
    path::Path,
    sync::{atomic::Ordering, Arc},
    time::{SystemTime, UNIX_EPOCH},
};
pub(super) use subscription::start;
use tauri::{Emitter, State, WebviewWindow};
use zeroize::Zeroizing;

type R<T> = Result<T, String>;
const CANCELED: &str = "操作已取消";
const INVALID_SESSION: &str = "Token 已失效，需重新登录 GPT";

#[derive(Clone, Debug, PartialEq)]
enum TaskFailure {
    Cancelled,
    Official(OfficialRejection),
    InvalidSession,
    Restricted,
    Other(String),
}

impl TaskFailure {
    fn into_message(self) -> String {
        match self {
            Self::Other(message) => message,
            error => error.message().to_owned(),
        }
    }
    fn message(&self) -> &str {
        match self {
            Self::Cancelled => CANCELED,
            Self::Official(reason) => reason.message(),
            Self::InvalidSession => INVALID_SESSION,
            Self::Restricted => "试用查询受限",
            Self::Other(message) => message,
        }
    }
}

impl From<String> for TaskFailure {
    fn from(message: String) -> Self {
        Self::Other(message)
    }
}
impl From<&str> for TaskFailure {
    fn from(message: &str) -> Self {
        Self::Other(message.into())
    }
}

// 同一份拒绝响应只读取一次。明确的官方结论优先于通用会话错误，不根据文案猜测。
fn rejection(status: u16, body: impl std::io::Read) -> Option<TaskFailure> {
    if status < 400 {
        return None;
    }
    let error = serde_json::from_reader::<_, Value>(body.take(16 * 1024)).ok()?;
    let mut revoked = false;
    for code in ["/error/code", "/detail/code", "/code"]
        .into_iter()
        .filter_map(|path| error.pointer(path)?.as_str())
    {
        if let Some(reason) = OfficialRejection::from_code(code) {
            return Some(TaskFailure::Official(reason));
        }
        revoked |= matches!(
            code,
            "account_disabled"
                | "session_revoked"
                | "token_revoked"
                | "token_expired"
                | "invalid_token"
        );
    }
    (revoked && matches!(status, 401 | 403)).then_some(TaskFailure::InvalidSession)
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
fn valid_proxy(proxy: &str) -> bool {
    reqwest::Url::parse(proxy).is_ok_and(|url| {
        matches!(url.scheme(), "http" | "https")
            && url.host().is_some()
            && url.path() == "/"
            && url.port() != Some(0)
            && url.query().is_none()
            && url.fragment().is_none()
    })
}
fn random() -> R<String> {
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes).map_err(|_| "无法创建安全的随机标识")?;
    Ok(URL_SAFE_NO_PAD.encode(bytes))
}

pub(crate) fn verify_store(path: &Path) -> R<()> {
    Database::verify(path)
}

pub(crate) fn check_transfer(path: &Path) -> R<()> {
    Database::check_transfer(path)
}

#[derive(Default)]
pub(super) struct Runtime {
    tasks: task_control::Tasks,
    batch_reports: batch::Reports,
    roster_setup: std::sync::Once,
    restrictions: model::Restrictions,
    copy: model::CopySlot,
    activity_sessions: activity_sessions::ActivitySessions,
    subscriptions: subscription::Refreshes,
    subscription_counts: model::subscriptions::CountsCache,
}

impl Runtime {
    pub(super) fn stop_subscriptions(&self) {
        // 退出标记已设置，唤醒可能仍在等待空位或下次计划的调度器。
        self.subscriptions.wake();
    }
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "camelCase", deny_unknown_fields)]
enum Request {
    List(model::PageQuery),
    Contains {
        email: String,
    },
    Save {
        form: Form,
    },
    RepairLogin {
        id: String,
        #[serde(default)]
        password: String,
        #[serde(default)]
        mfa: String,
    },
    Reveal {
        id: String,
        field: String,
    },
    PrepareCopy {
        id: String,
        field: String,
    },
    FinishCopy {
        ticket: String,
        commit: bool,
    },
    Retire {
        id: String,
        retired: bool,
    },
    ListSessions {
        id: String,
        privacy: bool,
        operation: Option<String>,
    },
    RevokeSession {
        id: String,
        ticket: String,
        privacy: bool,
        #[serde(rename = "requestId", default)]
        request_id: u64,
    },
    LogoutAllSessions {
        id: String,
        ticket: String,
        privacy: bool,
    },
    RetrySessionCleanup {
        id: String,
        operation: String,
    },
    SessionFollowups {
        page: usize,
    },
    SubscriptionSettings,
    SubscriptionCounts {
        version: u64,
    },
    SubscriptionActivity {
        ids: Vec<String>,
    },
    CancelSubscriptionRefresh {
        id: String,
    },
    SubscriptionProgress {
        version: u64,
    },
    SaveSubscriptionSettings {
        settings: model::subscriptions::Settings,
    },
    SubscriptionRows {
        ids: Vec<String>,
    },
    SetSubscriptionSchedule {
        id: String,
        schedule: model::subscriptions::Schedule,
    },
    RefreshSubscription {
        id: String,
    },
    Run {
        #[serde(rename = "taskId")]
        task_id: u64,
        ids: Vec<String>,
        kind: Kind,
        proxy: String,
    },
    BatchPreview {
        scope: model::BatchScope,
        kind: Kind,
        #[serde(default, rename = "rosterOnly")]
        roster_only: bool,
    },
    RunScope {
        #[serde(rename = "taskId")]
        task_id: u64,
        scope: model::BatchScope,
        revision: String,
        kind: Kind,
        proxy: String,
    },
    ScopeFailures {
        #[serde(rename = "taskId")]
        task_id: u64,
        page: usize,
    },
    ScopeFailureMember {
        #[serde(rename = "taskId")]
        task_id: u64,
        id: String,
    },
    DismissScopeReport {
        #[serde(rename = "taskId")]
        task_id: u64,
    },
    Cancel {
        #[serde(rename = "taskId")]
        task_id: u64,
    },
}

#[derive(serde::Serialize)]
#[serde(untagged)]
pub(super) enum Reply {
    List(model::AccountList),
    Sessions(activity_sessions::Response),
    Report {
        rows: Vec<ReportRow>,
        cancelled: bool,
    },
    ScopeReport(batch::ScopeReport),
    Other(Value),
}

impl Reply {
    fn report(rows: Vec<ReportRow>, total: usize, stopped: bool) -> Self {
        let cancelled = (stopped && rows.len() < total)
            || rows.iter().any(|r| r.result.outcome == Outcome::Cancelled);
        Self::Report { rows, cancelled }
    }
}

// 事件在 emit_to 内同步序列化。借用同一行，最终报告直接接管原来的 Vec。
#[derive(Clone, serde::Serialize)]
#[serde(rename_all = "camelCase")]
struct Progress<'a> {
    task_id: u64,
    id: &'a str,
    stage: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    result: Option<&'a ReportRow>,
}

#[tauri::command]
pub(super) async fn gpt_command(
    window: WebviewWindow,
    state: State<'_, Arc<AppRuntimeState>>,
    request: Value,
) -> R<Reply> {
    let timing = metrics::ListTiming::begin(&request);
    let url = window.url().map_err(|_| "无法确认应用窗口")?;
    if window.label() != "main"
        || !matches!(
            (url.scheme(), url.host_str()),
            ("tauri", Some("localhost")) | ("http" | "https", Some("tauri.localhost"))
        )
    {
        return Err("请在应用主窗口中管理 GPT 账号".into());
    }
    let mut req = serde_json::from_value::<Request>(request).map_err(|_| "账号请求参数无效")?;
    if let (Request::List(query), Some(mut timing)) = (&mut req, timing) {
        timing.dispatch = timing.lap();
        query.timing = Some(timing);
    }
    let app = Arc::clone(&state);
    let mut req = match req {
        Request::Run {
            task_id,
            ids,
            kind,
            proxy,
        } if kind != Kind::Login && ids.len() > 1 => {
            return batch::run(
                app,
                window,
                task_id,
                kind,
                proxy,
                batch::Selection::Ids(ids),
            )
            .await;
        }
        Request::RunScope {
            task_id,
            scope,
            revision,
            kind,
            proxy,
        } => {
            return batch::run(
                app,
                window,
                task_id,
                kind,
                proxy,
                batch::Selection::Scope { scope, revision },
            )
            .await;
        }
        req => req,
    };
    let mut reply = tauri::async_runtime::spawn_blocking(move || {
        if let Request::List(query) = &mut req {
            if let Some(t) = &mut query.timing {
                t.queue = t.lap();
            }
        }
        let mut result = handle(
            &app,
            req,
            |v| {
                let _ = window.emit_to("main", "gpt-progress", v);
            },
            |text| model::write_clipboard(&window, text),
        );
        if let Ok(Reply::List(page)) = &mut result {
            if let Some(t) = &mut page.timing {
                t.release = t.lap();
            }
        }
        result
    })
    .await
    .map_err(|_| "账号操作中断，请刷新后核对")??;
    if let Reply::List(page) = &mut reply {
        if let Some(t) = &mut page.timing {
            t.finish();
        }
    }
    Ok(reply)
}

#[cfg(all(test, windows))]
pub(crate) fn seed_test_logout(path: &Path) -> String {
    let id = tests::login_fixture(path, "move@example.test");
    let (task, _) = Database::activity_authorization(path, &id)
        .unwrap()
        .unwrap();
    let mut receipt = model::Receipt::prepare(path, &task).unwrap();
    receipt.accepted = true;
    receipt.record(path, &id).unwrap();
    id
}

#[cfg(test)]
pub(crate) fn test_request(s: &AppRuntimeState, data: Value) -> R<Value> {
    let reply = handle(
        s,
        serde_json::from_value(data).map_err(|_| "请求无效")?,
        |_| {},
        |_| Err("测试不写入系统剪贴板".into()),
    )?;
    serde_json::to_value(reply).map_err(|_| "无法序列化测试结果".into())
}

fn handle(
    s: &AppRuntimeState,
    req: Request,
    emit: impl Fn(Progress<'_>),
    write_clipboard: impl FnOnce(&str) -> R<()>,
) -> R<Reply> {
    if let Request::List(mut query) = req {
        let read_only = s.primary().is_err();
        return s.storage.with_gpt_snapshot(|path| {
            if let Some(t) = &mut query.timing {
                t.access = t.lap();
            }
            s.gpt
                .restrictions
                .page(path, query, read_only)
                .map(Reply::List)
        });
    }
    s.primary()?;
    if !matches!(req, Request::Cancel { .. }) && !s.gpt.restrictions.restored() {
        s.storage
            .with_gpt(|path| s.gpt.restrictions.restore(path))?;
    }
    match req {
        Request::Contains { email } => s
            .storage
            .with_gpt(|path| Database::contains(path, &email).map(Value::Bool)),
        Request::Save { form } => s.storage.with_gpt(|path| {
            if let Some(id) = form.id.clone() {
                return s.gpt.activity_sessions.edit_account(&id, || {
                    s.gpt.restrictions.ensure_editable(&id)?;
                    let new_version=!form.password.is_empty() || !form.mfa.trim().is_empty();
                    let result=Database::save_form(path, form)?;
                    if new_version {s.gpt.restrictions.forget_logout(&id);}
                    Ok(result)
                });
            }
            Database::save_form(path, form)
        }),
        Request::RepairLogin { id, password, mfa } => s.storage.with_gpt(|path| {
            s.gpt.activity_sessions.edit_account(&id, || {
                s.gpt.restrictions.retry(path, &id)?;
                Database::repair_login(path, &id, password, mfa)?;
                Ok(Value::Null)
            })
        }),
        Request::Reveal { id, field } => s.storage.with_gpt(|path| {
            s.gpt.restrictions.ensure_editable(&id)?;
            Database::reveal(path, &id, &field).map(Value::String)
        }),
        Request::PrepareCopy { id, field } => s.storage.with_gpt(|path| {
            s.gpt
                .copy
                .prepare(path, &s.gpt.restrictions, id, field)
                .map(Value::String)
        }),
        Request::FinishCopy { ticket, commit } => {
            s.gpt
                .copy
                .finish(&s.gpt.restrictions, &ticket, commit, |text| {
                    // 两次请求之间可能开始迁移。仅复核资料位置，调用主线程前释放目录锁。
                    s.storage.with_gpt(|_| Ok(()))?;
                    write_clipboard(text)
                })?;
            Ok(Value::Null)
        }
        Request::Retire { id, retired } => s.storage.with_gpt(|path| {
            s.gpt.activity_sessions.edit_account(&id, || {
                s.gpt.restrictions.ensure_editable(&id)?;
                let result=Database::retire(path, &id, retired)?;
                s.gpt.restrictions.forget_logout(&id);
                Ok(result)
            })
        }),
        Request::ListSessions { id, privacy, operation } => {
            let action=operation.as_deref().map_or(activity_sessions::Action::List,activity_sessions::Action::Review);
            return Ok(Reply::Sessions(activity_sessions::handle(s, &id, privacy, action, ||{})));
        }
        Request::RevokeSession {
            id,
            ticket,
            privacy,
            request_id,
        } => return Ok(Reply::Sessions(activity_sessions::handle(s, &id, privacy, activity_sessions::Action::Revoke(&ticket),
             ||emit(Progress{task_id:request_id,id:&id,stage:"sessionCheck",result:None})))),
        Request::LogoutAllSessions {
            id,
            ticket,
            privacy,
        } => return Ok(Reply::Sessions(activity_sessions::handle(
            s,
            &id,
            privacy,
            activity_sessions::Action::LogoutAll(&ticket),
            ||{}
        ))),
        Request::SessionFollowups {page} => s.storage.with_gpt(|path|s.gpt.restrictions.followups(path,page)),
        Request::SubscriptionSettings => {
            let counts = &s.gpt.subscription_counts;
            let read = s.storage.with_gpt_snapshot(|path| {
                counts.read_settings(path, &s.gpt.restrictions.subscription_exclusions())
            })?;
            match read {
                Some(view) => Ok(view),
                None => s.storage.with_gpt(|path| {
                    counts.settings(path, &s.gpt.restrictions.subscription_exclusions())
                }),
            }
        }
        Request::SubscriptionCounts { version } => s.storage.with_gpt_snapshot(|path| {
            s.gpt.subscription_counts.complete(path, &s.gpt.restrictions.subscription_exclusions(), version)
        }),
        Request::SubscriptionActivity { ids } => s.gpt.subscriptions.activity(s, &ids),
        Request::CancelSubscriptionRefresh { id } => s.gpt.subscriptions.cancel(&id).map(Value::Bool),
        Request::SubscriptionProgress { version } => s.gpt.subscriptions.progress(s, version),
        Request::SaveSubscriptionSettings { settings } => s.storage.with_gpt(|path| {
            model::subscriptions::save_settings(path, settings).inspect(|_| s.gpt.subscriptions.wake())
        }),
        Request::SubscriptionRows { ids } => s.storage.with_gpt_snapshot(|path| {
            model::subscriptions::visible(path, &ids, &s.gpt.restrictions.subscription_exclusions())
        }),
        Request::SetSubscriptionSchedule { id, schedule } => s.storage.with_gpt(|path| {
            if schedule != model::subscriptions::Schedule::Off {
                s.gpt.restrictions.ensure_editable(&id)?;
                if s.gpt.restrictions.awaiting_review(&id, None) {
                    return Err("请先核对活动会话".into());
                }
            }
            model::subscriptions::set_schedule(path, &id, schedule).inspect(|_| s.gpt.subscriptions.schedule_changed(&id))
        }),
        Request::RefreshSubscription { id } => s.gpt.subscriptions.enqueue(s, id),
        Request::RetrySessionCleanup { id, operation } => {
            let _task = s.gpt.tasks.start(0)?;
            s.storage.with_gpt(|path| {
                match s.gpt.restrictions.retry_logout(path, &id, &operation) {
                    Ok(()) => Ok(serde_json::json!({"logoutCount":s.gpt.restrictions.logout_count()})),
                    Err(model::CommitError::Stale) => Ok(serde_json::json!({"changed":true,"logoutCount":s.gpt.restrictions.logout_count()})),
                    Err(e)=>Err(e.into())
                }
            })
        }
        Request::Cancel { task_id } => {
            s.gpt.tasks.cancel(task_id);
            Ok(Value::Null)
        }
        Request::BatchPreview { scope, roster_only: true, .. } => {
            // 仅首次跨页全选尝试安装变更标记。失败时仍可完整核对，读名单时不持有独占锁。
            s.gpt.roster_setup.call_once(|| {
                let _ = s.storage.with_gpt(Database::prepare_roster);
            });
            s.storage.with_gpt_snapshot(|path| s.gpt.restrictions.preview_roster(path, scope))
        }
        Request::BatchPreview { scope, kind, .. } => batch::preview(s, scope, kind),
        Request::ScopeFailures { task_id, page } => s.gpt.batch_reports.page(task_id, page),
        Request::ScopeFailureMember { task_id, id } => {
            Ok(Value::Bool(s.gpt.batch_reports.contains(task_id, &id)))
        }
        Request::DismissScopeReport { task_id } => {
            s.gpt.batch_reports.dismiss(task_id, s.gpt.tasks.busy());
            Ok(Value::Null)
        }
        Request::RunScope { .. } => return Err("批量操作需由主窗口启动".into()),
        Request::Run {
            task_id,
            ids,
            kind,
            proxy,
        } => {
            if !proxy.trim().is_empty() && !valid_proxy(proxy.trim()) {
                return Err("代理地址格式无效".into());
            }
            let _one = s.gpt.tasks.start(task_id)?;
            if s.gpt.tasks.cancelled(task_id) {
                return Ok(Reply::report(Vec::new(), ids.len(), true));
            }
            if ids.is_empty()
                || (kind == Kind::Login && ids.len() != 1)
                || (ids.len() > 1 && ids.iter().collect::<HashSet<_>>().len() != ids.len())
            {
                return Err("请选择有效账号".into());
            }
            let _meter = metrics::TaskMeter::begin();
            // 单项直接在开始事务内判断。批量先检查选中的编号，避免缺失编号时已开始部分任务。
            let selection = if ids.len() == 1 {
                vec![None]
            } else {
                s.storage
                    .with_gpt(|path| Database::selection(path, &ids, kind))?
            };
            let proxy = zeroize::Zeroizing::new(proxy);
            let task = Task {
                app: s,
                proxy: proxy.trim(),
                kind,
                task_id,
                emit: &emit,
            };
            let total = ids.len();
            let mut rows = Vec::with_capacity(total);
            for (id, selected) in ids.into_iter().zip(selection) {
                if task.stopped() {
                    break;
                }
                let result = match selected {
                    None => task
                        .run(&id)
                        .unwrap_or_else(|e| TaskResult::error(e.into())),
                    Some(reason) => {
                        TaskResult::skipped(s.gpt.restrictions.skip(&id).unwrap_or(reason))
                    }
                };
                let row = ReportRow { id, result };
                let _stage = metrics::start(metrics::Stage::Progress);
                emit(Progress {
                    task_id,
                    id: &row.id,
                    stage: "done",
                    result: Some(&row),
                });
                rows.push(row);
            }
            let _stage = metrics::start(metrics::Stage::Report);
            return Ok(Reply::report(rows, total, task.stopped()));
        }
        Request::List(_) => unreachable!(),
    }
    .map(Reply::Other)
}

struct Task<'a> {
    app: &'a AppRuntimeState,
    proxy: &'a str,
    kind: Kind,
    task_id: u64,
    emit: &'a dyn Fn(Progress<'_>),
}

type LoginInput = (Option<Zeroizing<String>>, Option<Zeroizing<String>>);

enum CheckOutcome {
    Official(OfficialRejection),
    Token(TokenCheck),
    Trial(TokenCheck, Result<bool, TaskFailure>),
}

fn after_stop<T>(stopped: bool, result: Result<T, TaskFailure>) -> Result<T, TaskFailure> {
    // 停止后续操作，但保留已经确认的官方拒绝和授权失效。
    if stopped
        && !matches!(
            result,
            Err(TaskFailure::Official(_) | TaskFailure::InvalidSession)
        )
    {
        Err(TaskFailure::Cancelled)
    } else {
        result
    }
}

async fn check_account(
    kind: Kind,
    proxy: &str,
    email: &str,
    session: &mut Session,
    stopped: impl Fn() -> bool,
    stage: impl Fn(&str),
) -> CheckOutcome {
    let profile = if stopped() {
        Err(TaskFailure::Cancelled)
    } else if session.chat_cookie.is_empty() {
        Err("请先使用保存的密码和 2FA 在后台重新登录 GPT".into())
    } else {
        stage(if kind == Kind::Trial {
            "trialAuth"
        } else {
            "token"
        });
        let result = chat::profile_async(proxy, email, session).await.and_then(
            |(profile, plan, renewed)| {
                profile.ok_or(TaskFailure::InvalidSession)?;
                Ok((plan, renewed))
            },
        );
        after_stop(stopped(), result)
    };
    let (valid, plan, renewed) = match profile {
        Ok((plan, renewed)) => (Ok(true), plan, renewed),
        Err(TaskFailure::Official(reason)) => return CheckOutcome::Official(reason),
        Err(TaskFailure::InvalidSession) => (Ok(false), None, false),
        Err(error) => (Err(error), None, false),
    };
    let check = TokenCheck {
        valid,
        plan,
        renewed,
        at: now(),
    };
    if kind != Kind::Trial {
        return CheckOutcome::Token(check);
    }
    let result = match &check.valid {
        Ok(true) if stopped() => Err(TaskFailure::Cancelled),
        Ok(true) => {
            stage("trial");
            let result = site::check(proxy, email, session, &stopped).await;
            after_stop(stopped(), result)
        }
        Ok(false) => Err(TaskFailure::InvalidSession),
        Err(error) => Err(error.clone()),
    };
    CheckOutcome::Trial(check, result)
}

impl Task<'_> {
    fn stopped(&self) -> bool {
        self.app.gpt.tasks.cancelled(self.task_id)
            || self.app.storage.busy()
            || self.app.shutdown_flag.load(Ordering::Acquire)
    }
    fn stage(&self, id: &str, stage: &str) {
        (self.emit)(Progress {
            task_id: self.task_id,
            id,
            stage,
            result: None,
        });
    }
    fn finish(
        &self,
        pending: PendingTask,
        edit: impl FnOnce(&mut Account) -> R<()>,
    ) -> Result<(), model::CommitError> {
        self.app.primary()?;
        // 外层是资料目录访问，内层保留提交版本冲突的类型。
        self.app
            .storage
            .with_gpt(|path| Ok(pending.finish(path, edit)))?
    }

    fn official(
        &self,
        pending: PendingTask,
        reason: OfficialRejection,
        check: Option<TokenCheck>,
    ) -> R<TaskResult> {
        self.app
            .gpt
            .restrictions
            .save(pending, reason, now(), check, |task, edit| {
                self.finish(task, edit)
            })
    }

    fn invalid(&self, pending: PendingTask, at: u64) -> R<TaskResult> {
        self.app
            .gpt
            .restrictions
            .save_invalid(pending, at, |task, edit| self.finish(task, edit))
    }

    fn prepare(
        &self,
        id: &str,
        batch_login: bool,
    ) -> R<Result<model::Prepared<LoginInput>, model::SkipReason>> {
        self.app.primary()?;
        self.app.storage.with_gpt(|path| {
            let restrictions = &self.app.gpt.restrictions;
            if let Some(reason) = restrictions.skip(id) {
                if batch_login || self.kind != Kind::Login || reason == model::SkipReason::Damaged {
                    return Ok(Err(reason));
                }
                restrictions.retry(path, id)?;
            }
            let input = |a: &model::Account| {
                if self.kind != Kind::Login {
                    return Ok((None, None));
                }
                let password =
                    zeroize::Zeroizing::new(a.login_field("password", "请先保存登录密码")?);
                let mfa = zeroize::Zeroizing::new(a.login_field("mfa", "请先保存 2FA 密钥")?);
                Ok((Some(password), Some(mfa)))
            };
            let prepared = if batch_login {
                Database::begin_batch_login(path, id, input)
            } else {
                Database::begin_task(path, id, self.kind, input)
            }?;
            if matches!(prepared, Err(model::SkipReason::Damaged)) {
                restrictions.isolate(id);
            }
            Ok(prepared)
        })
    }

    fn run(&self, id: &str) -> R<TaskResult> {
        let prepared = match self.prepare(id, false)? {
            Ok(prepared) => prepared,
            Err(reason) => return Ok(TaskResult::skipped(reason)),
        };
        if self.kind == Kind::Login {
            return self.login_prepared(id, prepared);
        }
        let pending = prepared.pending;
        let mut session = prepared.old.ok_or("请先登录 GPT")?;
        let checked = chrome::Client::runtime()?.block_on(check_account(
            self.kind,
            self.proxy,
            pending.email(),
            &mut session,
            || self.stopped(),
            |stage| self.stage(id, stage),
        ));
        self.finish_check(id, pending, session, checked)
    }

    fn login_prepared(&self, id: &str, prepared: model::Prepared<LoginInput>) -> R<TaskResult> {
        let pending = prepared.pending;
        let old = prepared.old;
        let (password, mfa) = prepared.input;
        self.stage(id, "login");
        let login = self.unless_stopped(|| {
            chat::login(
                self.proxy,
                pending.email(),
                password.as_ref().map(|s| s.as_str()).unwrap_or_default(),
                mfa.as_ref().map(|s| s.as_str()).unwrap_or_default(),
                old.as_ref(),
                &|| self.stopped(),
                &|stage| self.stage(id, stage),
            )
        });
        drop((old, password, mfa));
        match login {
            Ok((session, plan)) => self.finish_token(
                id,
                pending,
                session,
                TokenCheck {
                    valid: Ok(true),
                    plan,
                    renewed: false,
                    at: now(),
                },
            ),
            Err(TaskFailure::Official(reason)) => self.official(pending, reason, None),
            Err(error) => {
                self.finish(pending, |a| {
                    a.set_login_error(&error);
                    Ok(())
                })?;
                Ok(TaskResult::error(error))
            }
        }
    }

    fn finish_check(
        &self,
        id: &str,
        pending: PendingTask,
        mut session: Session,
        checked: CheckOutcome,
    ) -> R<TaskResult> {
        match checked {
            CheckOutcome::Official(reason) => self.official(pending, reason, None),
            CheckOutcome::Token(check) => self.finish_token(id, pending, session, check),
            CheckOutcome::Trial(check, result) => {
                self.finish_trial(id, pending, &mut session, check, result)
            }
        }
    }

    fn finish_token(
        &self,
        id: &str,
        pending: PendingTask,
        session: Session,
        check: TokenCheck,
    ) -> R<TaskResult> {
        let TokenCheck {
            valid,
            plan,
            renewed,
            at,
        } = check;
        let login = self.kind == Kind::Login;
        // 报告和账号存档使用同一份本次套餐结果，缺失时不把历史套餐算成本次获取。
        let plan = model::plan_result(plan);
        if !login && valid == Ok(false) {
            drop(session);
            return self.invalid(pending, at);
        }
        let valid = if self.stopped() {
            Err(TaskFailure::Cancelled)
        } else {
            valid
        };
        self.finish(pending, |a| {
            if self.kind == Kind::Login {
                if valid != Ok(true) {
                    let invalid = TaskFailure::from("新登录会话无效，请重试");
                    a.set_login_error(valid.as_ref().err().unwrap_or(&invalid));
                    return Ok(());
                }
                a.authorize(&session)?;
            } else if valid == Ok(true) {
                a.save_session(&session)?;
                if renewed {
                    a.info.refreshed_at = now();
                }
            }
            a.checked(self.kind, valid.clone(), a.revision);
            if valid == Ok(true) {
                a.record_plan(plan);
            }
            Ok(())
        })?;
        match valid {
            Ok(true) => {
                if login || renewed {
                    self.app.gpt.restrictions.forget_logout(id);
                }
                Ok(TaskResult::verified(self.kind, renewed, plan))
            }
            Ok(false) => Err("新登录会话无效，请重试".into()),
            Err(error) => Ok(TaskResult::error(error)),
        }
    }

    fn finish_trial(
        &self,
        id: &str,
        pending: PendingTask,
        session: &mut Session,
        check: TokenCheck,
        result: Result<bool, TaskFailure>,
    ) -> R<TaskResult> {
        let result = after_stop(self.stopped(), result);
        let (result, reason) = match result {
            Ok(value) => (Ok(value), None),
            Err(TaskFailure::Official(reason)) => {
                return self.official(pending, reason, Some(check))
            }
            Err(error @ (TaskFailure::Cancelled | TaskFailure::Other(_))) => (Err(error), None),
            Err(TaskFailure::Restricted) => {
                (Err(TaskFailure::Restricted), Some(Reason::TrialRestricted))
            }
            Err(TaskFailure::InvalidSession) => {
                session.clear();
                return self.invalid(pending, check.at);
            }
        };
        self.finish(pending, |a| {
            if check.valid == Ok(true) {
                a.save_session(session)?;
            }
            a.record_trial_result(&check, result.clone(), a.revision);
            a.info.trial.restricted = matches!(reason, Some(Reason::TrialRestricted));
            Ok(())
        })?;
        if check.valid == Ok(true) && check.renewed {
            self.app.gpt.restrictions.forget_logout(id);
        }
        match (result, reason) {
            (Ok(eligible), _) => Ok(TaskResult::trial(eligible)),
            (Err(message), Some(reason)) => Ok(TaskResult::error(message).with_reason(reason)),
            (Err(error), None) => Ok(TaskResult::error(error)),
        }
    }

    fn unless_stopped<T>(
        &self,
        call: impl FnOnce() -> Result<T, TaskFailure>,
    ) -> Result<T, TaskFailure> {
        if self.stopped() {
            return Err(TaskFailure::Cancelled);
        }
        let result = call();
        after_stop(self.stopped(), result)
    }
}
