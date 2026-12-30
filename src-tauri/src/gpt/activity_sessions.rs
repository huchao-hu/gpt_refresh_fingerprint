//! 管理所选 GPT 账号的活动会话。服务端会话编号和登录授权仅在 Rust 内使用。
use super::{
    chat,
    chrome::{Client, RequestBuilder, SendError},
    metrics::{start, Stage},
    model::{CommitError, Database, PendingTask, Receipt, Session, SkipReason},
    now, random, AppRuntimeState, TaskFailure, TaskResult, R,
};
mod devices;
use devices::{complete_ids, known_current, read_list, Device, DeviceView};
use serde::Serialize;
use serde_json::{json, Value};
use std::{
    io::Read,
    sync::{Mutex, MutexGuard},
    time::{Duration, Instant},
};

const CHAT: &str = "https://chatgpt.com";
const LIST: &str = "https://chatgpt.com/backend-api/accounts/sessions";
const REVOKE: &str = "https://chatgpt.com/backend-api/accounts/sessions/revoke";
const LOGOUT: &str = "https://chatgpt.com/backend-api/accounts/logout_all";
const SNAPSHOT_TTL: Duration = Duration::from_secs(120);
const STALE_LIST: &str = "活动会话列表已变化或过期，请刷新后再试";

pub(super) enum Action<'a> {
    List,
    Review(&'a str),
    Revoke(&'a str),
    LogoutAll(&'a str),
}

#[derive(Serialize)]
#[serde(
    tag = "result",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
enum Reply {
    Listed {
        devices: Vec<DeviceView>,
        all_ticket: Option<String>,
        current_known: bool,
        notice: Option<&'static str>,
        #[serde(skip_serializing_if = "Option::is_none")]
        retry: Option<Retry>,
    },
    Replaced,
    Blocked {
        restriction: TaskResult,
        exit_unconfirmed: bool,
    },
    Failed {
        message: String,
    },
    Uncertain {
        message: &'static str,
    },
    LoggedOut {
        local: LocalCleanup,
        operation: String,
    },
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Response {
    #[serde(flatten)]
    result: Reply,
    #[serde(skip_serializing_if = "Option::is_none")]
    authorization: Option<Authorization>,
    logout_count: usize,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Authorization {
    expires_at: u64,
    refreshed_at: Option<u64>,
}

#[derive(Serialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
enum Retry {
    One { index: usize, timeout: bool },
    All,
}

// 重试只暴露新列表中的行号，不把远程会话编号给前端。
enum Feedback<'a> {
    Notice(Option<&'static str>),
    RetryOne(&'a str, bool),
    RetryAll,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
enum LocalCleanup {
    Saved,
    Pending,
    Changed,
}

enum Target {
    One(String),
    All,
}

struct Snapshot {
    account: String,
    version: [u8; 32],
    created: Instant,
    all: Option<String>,
    tickets: Vec<(String, String)>,
}

#[derive(Default)]
struct Slot {
    snapshot: Option<Snapshot>,
    editing: Option<String>,
}

#[derive(Default)]
pub(super) struct ActivitySessions(Mutex<Slot>);

struct Occupied<'a>(&'a ActivitySessions);

impl Drop for Occupied<'_> {
    fn drop(&mut self) {
        self.0.slot().editing = None;
    }
}

impl ActivitySessions {
    fn slot(&self) -> MutexGuard<'_, Slot> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn occupy(&self, id: &str) -> Occupied<'_> {
        self.slot().editing = Some(id.to_owned());
        Occupied(self)
    }

    pub fn edit_account<T>(&self, id: &str, edit: impl FnOnce() -> R<T>) -> R<T> {
        let slot = self.slot();
        if slot.editing.as_deref() == Some(id) {
            return Err("此账号正在处理活动会话，请稍后重试".into());
        }
        edit()
    }

    fn publish(
        &self,
        pending: &PendingTask,
        mut rows: Vec<Device>,
        privacy: bool,
        feedback: Feedback<'_>,
    ) -> R<Reply> {
        let (id, _, version) = pending.restriction_key();
        let mut snapshot = Snapshot {
            account: id.to_owned(),
            version,
            created: Instant::now(),
            all: (!rows.is_empty()).then(random).transpose()?,
            tickets: Vec::with_capacity(rows.len().saturating_sub(1)),
        };
        let current_known = known_current(&rows);
        let may_revoke = current_known && complete_ids(&rows);
        if let Some(index) = rows.iter().position(|r| r.is_current_device == Some(true)) {
            rows[..=index].rotate_right(1);
        }
        let (notice, retry) = match feedback {
            Feedback::Notice(msg) => (msg, None),
            Feedback::RetryAll => (None, Some(Retry::All)),
            Feedback::RetryOne(id, timeout) => {
                let index = rows
                    .iter()
                    .position(|r| r.id() == Some(id) && r.is_current_device == Some(false))
                    .filter(|_| may_revoke)
                    .ok_or(STALE_LIST)?;
                (None, Some(Retry::One { index, timeout }))
            }
        };
        let mut devices = Vec::with_capacity(rows.len());
        for mut row in rows {
            let ticket = if may_revoke && row.is_current_device == Some(false) {
                let ticket = random()?;
                snapshot
                    .tickets
                    .push((ticket.clone(), row.session_id.take().ok_or(STALE_LIST)?));
                Some(ticket)
            } else {
                None
            };
            devices.push(row.view(ticket, privacy));
        }
        let all_ticket = snapshot.all.clone();
        self.slot().snapshot = Some(snapshot);
        Ok(Reply::Listed {
            devices,
            all_ticket,
            current_known: may_revoke,
            notice,
            retry,
        })
    }

    fn consume(&self, id: &str, action: Action<'_>) -> R<Option<([u8; 32], Target)>> {
        let mut slot = self.slot();
        if matches!(action, Action::List | Action::Review(_)) {
            slot.snapshot = None;
            return Ok(None);
        }
        if slot
            .snapshot
            .as_ref()
            .is_some_and(|s| s.created.elapsed() > SNAPSHOT_TTL)
        {
            slot.snapshot = None;
        }
        let snapshot = slot
            .snapshot
            .as_ref()
            .filter(|item| item.account == id)
            .ok_or(STALE_LIST)?;
        let target = match action {
            Action::Revoke(ticket) => {
                let (_, id) = snapshot
                    .tickets
                    .iter()
                    .find(|(key, _)| key == ticket)
                    .ok_or(STALE_LIST)?;
                Target::One(id.clone())
            }
            Action::LogoutAll(ticket) if snapshot.all.as_deref() == Some(ticket) => Target::All,
            _ => return Err(STALE_LIST.into()),
        };
        let version = snapshot.version;
        slot.snapshot = None;
        Ok(Some((version, target)))
    }
}

struct Remote<'a> {
    http: Client,
    session: &'a Session,
}

impl<'a> Remote<'a> {
    fn new(session: &'a Session) -> R<Self> {
        let http = Client::new(
            "",
            &session.chat_device_id,
            session.chat_fingerprint.clone(),
            &session.chat_cookie,
        )?;
        Ok(Self { http, session })
    }

    fn request<'b>(&self, builder: RequestBuilder<'b>) -> RequestBuilder<'b> {
        builder
            .headers(self.session.chat_fingerprint.common_headers(CHAT))
            .bearer_auth(&self.session.access)
            .header("accept", "application/json")
            .header("chatgpt-account-id", &self.session.workspace)
            .header("oai-device-id", &self.session.chat_device_id)
            .header("oai-language", &self.session.chat_fingerprint.locale)
            .header("referer", "https://chatgpt.com/")
    }
}

trait SessionApi {
    fn list(&self) -> Result<Vec<Device>, TaskFailure>;
    fn exit(&self, target: &Target) -> Result<(), ExitError>;
}

impl SessionApi for Remote<'_> {
    fn list(&self) -> Result<Vec<Device>, TaskFailure> {
        let mut response = self.request(self.http.get(LIST)).send()?;
        let status = response.status().as_u16();
        if status == 200 {
            return read_list(response.buffered_body());
        }
        Err(super::rejection(status, &mut response).unwrap_or_else(|| endpoint_error(status)))
    }

    fn exit(&self, target: &Target) -> Result<(), ExitError> {
        let request = match target {
            Target::One(id) => self.http.post(REVOKE).json(&json!({"session_id":id})),
            Target::All => self.http.post(LOGOUT),
        };
        let response = self
            .request(request)
            .header("origin", CHAT)
            .send_classified()
            .map_err(|err| match err {
                SendError::Timeout(_) => ExitError::Timeout,
                SendError::Other(_) => ExitError::Unknown,
            })?;
        exit_response(target, response.status().as_u16(), response)
    }
}

fn endpoint_error(status: u16) -> TaskFailure {
    match status {
        401 => TaskFailure::InvalidSession,
        403 => "会话管理请求被拒绝".into(),
        429 => "会话管理请求过于频繁，请稍后刷新".into(),
        _ => format!("会话管理接口返回 HTTP {status}").into(),
    }
}

enum ExitError {
    Timeout,
    Unknown,
    Limited,
    Rejected(TaskFailure),
}

fn exit_response(target: &Target, status: u16, mut body: impl Read) -> Result<(), ExitError> {
    if status == 200 {
        let value: Value = serde_json::from_reader(body).map_err(|_| ExitError::Unknown)?;
        let accepted = match target {
            Target::One(_) => {
                value["revoked_unified_sessions"].is_array()
                    && value["revoked_app_sessions"].is_array()
            }
            Target::All => value.is_null(),
        };
        return if accepted {
            Ok(())
        } else {
            Err(ExitError::Unknown)
        };
    }
    if let Some(error) = super::rejection(status, &mut body) {
        return Err(ExitError::Rejected(error));
    }
    if matches!(status, 408 | 504) {
        return Err(ExitError::Timeout);
    }
    if status == 429 {
        return Err(ExitError::Limited);
    }
    if matches!(status, 400..=407 | 410 | 422) {
        Err(ExitError::Rejected(endpoint_error(status)))
    } else {
        Err(ExitError::Unknown)
    }
}

const UNCONFIRMED: &str = "未能确认退出结果，请刷新会话列表核对";
const SUBMITTED: &str = "已提交退出，暂未确认列表结果，请稍后刷新";
const LIMITED: &str = "会话管理请求过于频繁，请稍后刷新";

fn restriction(error: &TaskFailure) -> bool {
    matches!(
        error,
        TaskFailure::InvalidSession | TaskFailure::Official(_)
    )
}

// 只有单退明确受理或超时才复查。复查绝不提交请求，也不递归重试。
enum Single<'a> {
    Listed(Vec<Device>, Feedback<'a>),
    Uncertain(&'static str),
    Blocked(TaskFailure, bool),
}

fn revoke<'a>(
    remote: &impl SessionApi,
    rows: Vec<Device>,
    target: &'a Target,
    checking: impl FnOnce(),
) -> R<Single<'a>> {
    let Target::One(id) = target else {
        return Err(STALE_LIST.into());
    };
    if !complete_ids(&rows) || !known_current(&rows) {
        return Err(STALE_LIST.into());
    }
    match rows.iter().find(|r| r.id() == Some(id.as_str())) {
        None => {
            return Ok(Single::Listed(
                rows,
                Feedback::Notice(Some("该会话已不在列表中")),
            ))
        }
        Some(row) if row.is_current_device == Some(false) => {}
        _ => return Err(STALE_LIST.into()),
    }
    let submission = {
        let _stage = start(Stage::SessionExit);
        remote.exit(target)
    };
    let timeout = match submission {
        Ok(()) => false,
        Err(ExitError::Timeout) => {
            checking();
            true
        }
        Err(ExitError::Unknown) => return Ok(Single::Uncertain(UNCONFIRMED)),
        Err(ExitError::Limited) => return Err(LIMITED.into()),
        Err(ExitError::Rejected(error)) if restriction(&error) => {
            return Ok(Single::Blocked(error, false))
        }
        Err(ExitError::Rejected(_)) => {
            return Ok(Single::Listed(rows, Feedback::RetryOne(id, false)))
        }
    };
    drop(rows);
    let unknown = if timeout { UNCONFIRMED } else { SUBMITTED };
    let check = {
        let _stage = start(Stage::SessionRecheck);
        remote.list()
    };
    let rows = match check {
        Ok(rows) if complete_ids(&rows) => rows,
        Err(error) if restriction(&error) => return Ok(Single::Blocked(error, true)),
        _ => return Ok(Single::Uncertain(unknown)),
    };
    let feedback = match rows.iter().find(|r| r.id() == Some(id.as_str())) {
        None => Feedback::Notice(Some(if timeout {
            "最新列表中已没有该会话"
        } else {
            "会话已退出，列表已刷新"
        })),
        Some(row) if timeout && row.is_current_device == Some(false) && known_current(&rows) => {
            Feedback::RetryOne(id, true)
        }
        _ => return Ok(Single::Uncertain(unknown)),
    };
    Ok(Single::Listed(rows, feedback))
}

struct Operation<'a> {
    app: &'a AppRuntimeState,
    id: &'a str,
    privacy: bool,
    authorization: Option<Authorization>,
}

impl Operation<'_> {
    fn blocked(
        &mut self,
        pending: PendingTask,
        error: TaskFailure,
        exit_unconfirmed: bool,
    ) -> R<Reply> {
        let restrictions = &self.app.gpt.restrictions;
        let restriction = match error {
            TaskFailure::Official(reason) => {
                restrictions.save(pending, reason, now(), None, |task, edit| {
                    self.finish(task, edit)
                })?
            }
            TaskFailure::InvalidSession => {
                restrictions.save_invalid(pending, now(), |task, edit| self.finish(task, edit))?
            }
            _ => return Err(error.into_message()),
        };
        self.authorization = None;
        Ok(Reply::Blocked {
            restriction,
            exit_unconfirmed,
        })
    }

    fn finish(
        &self,
        pending: PendingTask,
        edit: &dyn Fn(&mut super::model::Account) -> R<()>,
    ) -> Result<(), CommitError> {
        self.app.primary()?;
        self.app
            .storage
            .with_gpt(|path| Ok(pending.finish(path, edit)))?
    }

    fn show(&self, pending: &PendingTask, rows: Vec<Device>, feedback: Feedback<'_>) -> R<Reply> {
        self.app
            .gpt
            .activity_sessions
            .publish(pending, rows, self.privacy, feedback)
    }

    fn logout(
        &mut self,
        pending: PendingTask,
        remote: &impl SessionApi,
        rows: Vec<Device>,
    ) -> R<Reply> {
        let _guard = self.app.storage.begin_gpt_logout()?;
        let mut receipt = self
            .app
            .storage
            .with_gpt(|path| Receipt::prepare(path, &pending))
            .map_err(|_| "本机无法保存退出记录，尚未提交全部退出")?;
        let restrictions = &self.app.gpt.restrictions;
        let result = {
            let _stage = start(Stage::SessionExit);
            remote.exit(&Target::All)
        };
        match result {
            Err(error @ (ExitError::Timeout | ExitError::Unknown)) => {
                restrictions.remember_logout(self.id, receipt);
                Ok(Reply::Uncertain {
                    message: if matches!(error, ExitError::Timeout) {
                        "全部退出请求超时，请刷新核对"
                    } else {
                        UNCONFIRMED
                    },
                })
            }
            Err(err) => {
                if self
                    .app
                    .storage
                    .with_gpt(|path| receipt.record(path, self.id).map_err(String::from))
                    .is_err()
                {
                    restrictions.remember_logout(self.id, receipt);
                }
                match err {
                    ExitError::Rejected(e) if restriction(&e) => self.blocked(pending, e, false),
                    ExitError::Rejected(_) => self.show(&pending, rows, Feedback::RetryAll),
                    _ => Err(LIMITED.into()),
                }
            }
            Ok(()) => {
                receipt.accepted = true;
                let operation = receipt.operation.clone();
                self.authorization = None;
                // 先锁定旧授权，即使本机补存暂时失败也不能再次提交退出。
                restrictions.remember_logout(self.id, receipt);
                let saved = self
                    .app
                    .storage
                    .with_gpt(|path| Ok(restrictions.retry_logout(path, self.id, &operation)));
                let local = match saved {
                    Ok(Ok(())) => LocalCleanup::Saved,
                    Ok(Err(CommitError::Stale)) => LocalCleanup::Changed,
                    _ => LocalCleanup::Pending,
                };
                Ok(Reply::LoggedOut { local, operation })
            }
        }
    }

    fn run(&mut self, action: Action<'_>, checking: impl FnOnce()) -> R<Reply> {
        let runtime = &self.app.gpt;
        // 窗口的读取和退出共用 GPT 任务槽。只在发起操作的账号上限制资料修改。
        let _task = runtime.tasks.start(0)?;
        let _account = runtime.activity_sessions.occupy(self.id);
        if let Action::Review(operation) = action {
            if !runtime
                .restrictions
                .awaiting_review(self.id, Some(operation))
            {
                return Ok(Reply::Replaced);
            }
        }
        let target = runtime.activity_sessions.consume(self.id, action)?;
        let access = self.app.storage.with_gpt(|path| {
            if let Some(reason) = runtime.restrictions.skip(self.id) {
                return Ok(Err(reason));
            }
            Database::activity_authorization(path, self.id)
        })?;
        let (mut pending, mut session) = match access {
            Ok(access) => access,
            Err(reason) => {
                if reason == SkipReason::Damaged {
                    runtime.restrictions.isolate(self.id);
                }
                return Ok(Reply::Blocked {
                    restriction: TaskResult::skipped(reason),
                    exit_unconfirmed: false,
                });
            }
        };
        if target
            .as_ref()
            .is_some_and(|(version, _)| *version != pending.restriction_key().2)
        {
            return Err(STALE_LIST.into());
        }
        let renewed = match chat::profile("", pending.email(), &mut session) {
            Ok((Some(_), _, renewed)) => renewed.then(now),
            Ok((None, _, _)) => return self.blocked(pending, TaskFailure::InvalidSession, false),
            Err(error) => return self.blocked(pending, error, false),
        };
        let changed = self.app.storage.with_gpt(|path| {
            pending
                .update_activity_authorization(path, &session, renewed)
                .map_err(String::from)
        })?;
        if changed {
            self.authorization = Some(Authorization {
                expires_at: session.expires,
                refreshed_at: renewed,
            });
        }
        let remote = Remote::new(&session)?;
        self.execute(pending, &remote, target.map(|(_, target)| target), checking)
    }

    fn execute(
        &mut self,
        pending: PendingTask,
        remote: &impl SessionApi,
        target: Option<Target>,
        checking: impl FnOnce(),
    ) -> R<Reply> {
        let runtime = &self.app.gpt;
        let list = {
            let _stage = start(Stage::SessionList);
            remote.list()
        };
        let rows = match list {
            Ok(rows) => rows,
            Err(error) => return self.blocked(pending, error, false),
        };
        // 只有核对成功才撤销未确认的预记录。明确拒绝后本机撤销失败也能在下一次核对时收尾。
        if runtime.restrictions.awaiting_review(self.id, None) {
            self.app
                .storage
                .with_gpt(|path| runtime.restrictions.reviewed(path, self.id))?;
        }
        let Some(target) = target else {
            return self.show(&pending, rows, Feedback::Notice(None));
        };
        if rows.is_empty() {
            return self.show(
                &pending,
                rows,
                Feedback::Notice(Some("当前没有可退出的会话")),
            );
        }
        self.app.primary()?;
        if self
            .app
            .shutdown_flag
            .load(std::sync::atomic::Ordering::Acquire)
        {
            return Err("应用正在关闭，请稍后重试".into());
        }
        if matches!(target, Target::All) {
            return self.logout(pending, remote, rows);
        }
        self.app.storage.with_gpt(|_| Ok(()))?;
        match revoke(remote, rows, &target, checking)? {
            Single::Listed(rows, feedback) => self.show(&pending, rows, feedback),
            Single::Blocked(error, submitted) => self.blocked(pending, error, submitted),
            Single::Uncertain(message) => Ok(Reply::Uncertain { message }),
        }
    }
}

pub(super) fn handle(
    app: &AppRuntimeState,
    id: &str,
    privacy: bool,
    action: Action<'_>,
    checking: impl FnOnce(),
) -> Response {
    let _meter = super::metrics::TaskMeter::begin();
    let mut operation = Operation {
        app,
        id,
        privacy,
        authorization: None,
    };
    let result = operation
        .run(action, checking)
        .unwrap_or_else(|message| Reply::Failed { message });
    Response {
        result,
        authorization: operation.authorization,
        logout_count: app.gpt.restrictions.logout_count(),
    }
}

#[cfg(test)]
mod tests;
