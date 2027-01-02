//! 账号资料规则与展示摘要。状态和套餐由业务结果确定，编辑表单不能修改。
use super::{
    chrome::Fingerprint,
    metrics::{start, Stage},
    now, random, R,
};
use base64::{engine::general_purpose::STANDARD, Engine};
use mail_core::vault;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};
use zeroize::{Zeroize, Zeroizing};

mod clipboard;
mod form;
mod restrictions;
mod status;
mod storage;
#[cfg(test)]
mod storage_tests;

pub(super) use clipboard::{write as write_clipboard, CopySlot};
use form::email_key;
pub(super) use form::Form;
pub(super) use restrictions::Restrictions;
pub(super) use status::{plan_result, History, Kind, OfficialRejection, Status, TokenCheck};
pub(super) use storage::logout::Receipt;
pub(super) use storage::subscriptions;
pub(super) use storage::{
    BatchScope, PendingTask, Prepared, ScopeSelection, SkipReason, PAGE_SIZE,
};

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct PageQuery {
    #[serde(skip)]
    pub(super) timing: Option<Box<super::metrics::ListTiming>>,
    query: String,
    filter: Option<Status>,
    page: u32,
    locate: Option<String>,
    #[serde(rename = "reportIds")]
    report_ids: Option<Vec<String>>,
    #[serde(rename = "reviewIds")]
    review_ids: Option<Vec<String>>,
    #[serde(rename = "reviewScope")]
    review_scope: Option<storage::ScopeCheck>,
    recheck: bool,
}

pub(super) const STALE_TASK: &str = "账号资料已变化，请刷新后重试";

#[derive(Debug, PartialEq, Eq)]
pub(super) enum CommitError {
    Stale,
    Storage(String),
}

impl From<String> for CommitError {
    fn from(message: String) -> Self {
        Self::Storage(message)
    }
}
impl From<&str> for CommitError {
    fn from(message: &str) -> Self {
        Self::Storage(message.into())
    }
}
impl From<CommitError> for String {
    fn from(error: CommitError) -> Self {
        match error {
            CommitError::Stale => STALE_TASK.into(),
            CommitError::Storage(message) => message,
        }
    }
}

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Summary {
    pub id: String,
    pub email: String,
    pub status: Status,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub official_reason: Option<OfficialRejection>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub official_at: Option<u64>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub official_unsaved: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub retirement_unsaved: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub logout_unsaved: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub login_attempted_at: Option<u64>,
    pub note: String,
    pub method: String,
    pub sms: String,
    pub payment: String,
    pub login_at: u64,
    #[serde(flatten, serialize_with = "status::serialize_login_error")]
    pub login_error: String,
    pub login_cancelled: bool,
    pub expires_at: u64,
    pub renewable: bool,
    pub refreshed_at: u64,
    pub plan: String,
    pub plan_at: u64,
    pub plan_source: String,
    pub plan_error: String,
    pub token: History,
    pub trial: History,
}

// 完整资料不能直接序列化。命令只能返回公开摘要。
#[derive(Default)]
pub(super) struct Account {
    pub info: Summary,
    password: String,
    mfa: String,
    session: String,
    // 仅本次操作持有。比较完整序列化内容，避免只根据续期标志判断是否需要重加密。
    session_digest: Option<[u8; 32]>,
    pub revision: u64,
    pub issue: Option<&'static str>,
    has_session: bool,
}

// 单条保存结果借用摘要，整页返回时直接移交摘要，避免为每个字段建立 JSON 对象。
#[derive(Serialize)]
#[serde(untagged, rename_all_fields = "camelCase")]
enum Row<T> {
    Normal {
        #[serde(flatten)]
        info: T,
        has_password: bool,
        has_mfa: bool,
        has_session: bool,
    },
    Isolated(Box<IsolatedSummary>),
}

// 明确列出允许恢复的展示字段。不携带账号编号、凭据、会话、房卡或原始错误。
// None 表示这一项无法核实，空字符串表示确认未设置。
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct IsolatedSummary {
    damaged: bool,
    issue: &'static str,
    email: Option<String>,
    note: Option<String>,
    method: Option<String>,
    sms: Option<String>,
    payment: Option<String>,
    plan: Option<String>,
    plan_at: Option<u64>,
    token: Option<Confirmation>,
    trial: Option<Confirmation>,
    login_at: Option<u64>,
    expires_at: Option<u64>,
    refreshed_at: Option<u64>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Confirmation {
    checked_at: Option<u64>,
    value: Option<bool>,
}

// 页外勾选只需要显示标识和按钮条件，不向窗口复制账号详情、历史错误或订阅。
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ReviewedPick {
    id: String,
    email: String,
    status: Status,
    has_session: bool,
    renewable: bool,
    expires_at: u64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AccountList {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) timing: Option<Box<super::metrics::ListTiming>>,
    logout_count: usize,
    read_only: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    subscriptions: Option<subscriptions::Page>,
    accounts: Vec<Row<Summary>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reviewed: Option<Vec<ReviewedPick>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    scope_review: Option<storage::ScopeReview>,
    total: usize,
    matched: usize,
    damaged: usize,
    page: usize,
    pages: usize,
}

#[derive(Serialize, Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub(super) struct Session {
    pub subject: String,
    pub workspace: String,
    pub access: String,
    pub expires: u64,
    pub chat_cookie: String,
    pub chat_device_id: String,
    pub chat_fingerprint: Fingerprint,
}

impl Session {
    pub fn clear(&mut self) {
        self.access.zeroize();
        self.chat_cookie.zeroize();
        self.expires = 0;
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.clear();
    }
}

fn protect(id: &str, field: &str, input: &[u8]) -> R<String> {
    vault::seal(input, &format!("gpt:{id}:{field}"))
        .map(|v| STANDARD.encode(v))
        .map_err(|_| "无法保护账号资料，请检查当前 Windows 用户环境".into())
}
fn decrypt(id: &str, field: &str, value: &str) -> R<Zeroizing<Vec<u8>>> {
    let encrypted = STANDARD.decode(value).map_err(|_| "受保护的账号资料损坏")?;
    vault::open(&encrypted, &format!("gpt:{id}:{field}"))
        .map_err(|_| "无法解密，请使用保存资料时的 Windows 用户".into())
}

impl Account {
    #[cfg(test)]
    pub fn should_skip(&self, kind: Kind) -> bool {
        (kind != Kind::Login && self.info.status.login_only())
            || kind.should_skip(
                self.has_session,
                self.info.token.value,
                self.info.renewable,
                self.info.expires_at,
            )
    }
    pub fn verify_secrets(&self) -> R<()> {
        for (k, v) in [("password", &self.password), ("mfa", &self.mfa)] {
            if !v.is_empty() {
                decrypt(&self.info.id, k, v)?;
            }
        }
        Ok(())
    }
    pub fn view(&self) -> Value {
        serde_json::json!(Row::Normal {
            info: &self.info,
            has_password: !self.password.is_empty(),
            has_mfa: !self.mfa.is_empty(),
            has_session: self.has_session,
        })
    }
    pub fn reveal(&self, field: &str) -> R<String> {
        self.info.status.ensure_editable()?;
        self.login_field(field, "尚未设置")
    }
    // 重新登录可使用已保存的资料，停用期间不允许向界面返回明文。
    pub fn login_field(&self, field: &str, missing: &str) -> R<String> {
        let value = match field {
            "password" => &self.password,
            "mfa" => &self.mfa,
            _ => return Err("该字段不可查看".into()),
        };
        if value.is_empty() {
            return Err(missing.into());
        }
        let raw = decrypt(&self.info.id, field, value)?;
        std::str::from_utf8(&raw)
            .map(str::to_owned)
            .map_err(|_| "无法读取资料".into())
    }
    pub fn session(&self) -> R<Option<Session>> {
        self.decode_session(|_| {})
    }
    fn decode_session(&self, inspect: impl FnOnce(&[u8])) -> R<Option<Session>> {
        if self.session.is_empty() {
            return Ok(None);
        }
        let _stage = start(Stage::SessionDecrypt);
        let bytes = decrypt(&self.info.id, "session", &self.session)?;
        let session = serde_json::from_slice(&bytes).map_err(|_| "无法读取登录授权，请重新登录")?;
        inspect(&bytes);
        Ok(Some(session))
    }
    fn task_session(&mut self) -> R<Option<Session>> {
        let mut digest = None;
        let session = self.decode_session(|bytes| digest = Some(Sha256::digest(bytes).into()))?;
        self.session_digest = digest;
        Ok(session)
    }
    pub fn authorize(&mut self, s: &Session) -> R<()> {
        self.save_session(s)?;
        self.info.login_at = now();
        self.info.login_attempted_at = None;
        self.info.login_error.clear();
        self.info.login_cancelled = false;
        self.info.refreshed_at = 0;
        Ok(())
    }
    pub fn save_session(&mut self, s: &Session) -> R<()> {
        if s.chat_cookie.is_empty() || s.access.is_empty() {
            return Err("请先在后台登录 GPT".into());
        }
        let bytes = Zeroizing::new(serde_json::to_vec(s).map_err(|_| "无法保存登录授权")?);
        if !self
            .session_digest
            .take()
            .is_some_and(|old| old == <[u8; 32]>::from(Sha256::digest(&bytes)))
        {
            let _stage = start(Stage::SessionEncrypt);
            self.session = protect(&self.info.id, "session", &bytes)?;
        }
        self.has_session = true;
        self.info.expires_at = s.expires;
        self.info.renewable = true;
        Ok(())
    }
}

#[derive(Default)]
pub(super) struct Database {
    pub accounts: Vec<Account>,
}

impl Database {
    pub fn get(&mut self, id: &str) -> R<&mut Account> {
        self.accounts
            .iter_mut()
            .find(|a| a.issue.is_none() && a.info.id == id)
            .ok_or_else(|| "账号不存在，请刷新".into())
    }
}
