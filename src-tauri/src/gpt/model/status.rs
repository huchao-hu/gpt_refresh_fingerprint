//! 账号状态变化与历史结果。只有明确的检查结论才更新上次确认值。
use super::{Account, R};
use crate::gpt::{now, TaskFailure, INVALID_SESSION};
use serde::{Deserialize, Serialize};
use zeroize::Zeroize;

type CheckResult = Result<bool, TaskFailure>;

#[derive(Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(in crate::gpt) enum Status {
    #[default]
    Pending,
    Available,
    Retired,
    OfficialDisabled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub(in crate::gpt) enum OfficialRejection {
    #[serde(rename = "account_deleted")]
    Deleted,
    #[serde(rename = "account_deactivated")]
    Deactivated,
}

impl OfficialRejection {
    pub fn from_code(code: &str) -> Option<Self> {
        match code {
            "account_deleted" => Some(Self::Deleted),
            "account_deactivated" => Some(Self::Deactivated),
            _ => None,
        }
    }

    pub(super) fn code(self) -> &'static str {
        match self {
            Self::Deleted => "account_deleted",
            Self::Deactivated => "account_deactivated",
        }
    }

    pub fn message(self) -> &'static str {
        match self {
            Self::Deleted => "官方已删除账号",
            Self::Deactivated => "官方已禁用账号",
        }
    }
}

impl Status {
    pub(super) fn login_only(self) -> bool {
        matches!(self, Self::Retired | Self::OfficialDisabled)
    }

    pub(super) fn ensure_editable(self) -> R<()> {
        match self {
            Self::Retired => Err("账号已停用，请通过重新登录恢复".into()),
            Self::OfficialDisabled => Err("账号已被官方禁用，仅可重新登录".into()),
            _ => Ok(()),
        }
    }
}

// 只在本次任务内传递已取得的检查结果，不保存会话内容。
pub(in crate::gpt) struct TokenCheck {
    pub valid: CheckResult,
    pub plan: Option<&'static str>,
    pub renewed: bool,
    pub at: u64,
}

pub(in crate::gpt) fn plan_result(
    label: Option<&str>,
) -> Result<(&str, &'static str), &'static str> {
    label
        .map(|name| (name, "token"))
        .ok_or("登录会话未返回套餐")
}

#[derive(Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub(in crate::gpt) struct History {
    pub attempted_at: u64,
    #[serde(flatten, serialize_with = "serialize_check_error")]
    pub error: String,
    pub cancelled: bool,
    pub checked_at: u64,
    pub value: Option<bool>,
    // 仅限试用接口拒绝访问。与普通查询失败、确认无资格分开。
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub restricted: bool,
    // 仅试用检查使用。前置校验无结论时，两个确认时间都应沿用原记录。
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub precheck_failed: bool,
}

// 本地预写记录使用固定标记。序列化时再生成提示，普通错误即便文案相同也不会被误判。
const INCOMPLETE_CHECK: &str = "gpt:check_interrupted";
const INCOMPLETE_LOGIN: &str = "gpt:login_interrupted";

pub(super) fn serialize_login_error<S: serde::Serializer>(
    error: &str,
    s: S,
) -> Result<S::Ok, S::Error> {
    #[derive(Serialize)]
    #[serde(rename_all = "camelCase")]
    struct LoginError<'a> {
        login_error: &'a str,
        #[serde(skip_serializing_if = "std::ops::Not::not")]
        login_interrupted: bool,
    }
    let login_interrupted = error == INCOMPLETE_LOGIN;
    LoginError {
        login_error: if login_interrupted {
            "上次登录中断"
        } else {
            error
        },
        login_interrupted,
    }
    .serialize(s)
}

fn serialize_check_error<S: serde::Serializer>(error: &str, s: S) -> Result<S::Ok, S::Error> {
    #[derive(Serialize)]
    struct ErrorView<'a> {
        error: &'a str,
        #[serde(skip_serializing_if = "std::ops::Not::not")]
        interrupted: bool,
    }
    let interrupted = error == INCOMPLETE_CHECK;
    ErrorView {
        error: if interrupted {
            "上次检查中断，请重新检查"
        } else {
            error
        },
        interrupted,
    }
    .serialize(s)
}

impl History {
    fn begin(&mut self) {
        self.attempted_at = now();
        self.cancelled = false;
        self.restricted = false;
        self.precheck_failed = false;
        self.error = INCOMPLETE_CHECK.into();
    }
    fn finish(&mut self, result: CheckResult, at: u64) {
        self.attempted_at = at;
        self.restricted = false;
        self.precheck_failed = false;
        self.cancelled = matches!(result, Err(TaskFailure::Cancelled));
        match result {
            Ok(value) => {
                self.checked_at = self.attempted_at;
                self.value = Some(value);
                self.error.clear();
            }
            Err(error) => self.error = error.into_message(),
        }
    }
}

impl Account {
    fn clear_authorization(&mut self) {
        self.session.zeroize();
        self.session_digest = None;
        self.has_session = false;
        self.info.expires_at = 0;
        self.info.renewable = false;
    }

    // 本地失效结果只包含发生时间和来源，补存时不需要访问原会话。
    pub fn invalidate(&mut self, kind: Kind, at: u64) {
        self.clear_authorization();
        self.record_token_at(Ok(false), at);
        if kind == Kind::Trial {
            self.info.trial.finish(Err(INVALID_SESSION.into()), at);
        }
    }

    pub fn set_retired(&mut self, retired: bool) -> R<()> {
        if !retired {
            return Err("请重新登录并通过 Token 校验后恢复账号".into());
        }
        if self.info.status.login_only() {
            return Err("账号状态已变更，请刷新".into());
        }
        self.info.status = Status::Retired;
        self.bump_revision()
    }
    pub(super) fn bump_revision(&mut self) -> R<()> {
        self.revision = self.revision.checked_add(1).ok_or("账号版本异常")?;
        Ok(())
    }
    pub fn set_login_error(&mut self, error: &TaskFailure) {
        self.info.login_attempted_at = Some(now());
        self.info.login_cancelled = matches!(error, TaskFailure::Cancelled);
        self.info.login_error = error.message().into();
    }
    pub fn reject_official(&mut self, reason: OfficialRejection, at: u64) {
        self.info.status = Status::OfficialDisabled;
        self.info.official_reason = Some(reason);
        self.info.official_at = Some(at);
    }
    pub fn begin(&mut self, kind: Kind) {
        match kind {
            Kind::Login => self.set_login_error(&INCOMPLETE_LOGIN.into()),
            Kind::Token => self.info.token.begin(),
            Kind::Trial => self.info.trial.begin(),
        }
    }
    pub fn checked(&mut self, kind: Kind, result: CheckResult, revision: u64) {
        if self.revision != revision || (self.info.status.login_only() && kind != Kind::Login) {
            return;
        }
        // 登录失败或取消只影响本次登录记录，不覆盖原会话的 Token 结论。
        if kind == Kind::Login {
            if result != Ok(true) {
                return;
            }
            self.info.official_reason = None;
            self.info.official_at = None;
        }
        if kind == Kind::Trial {
            self.info.trial.finish(result, now());
            return;
        }
        self.record_token_at(result, now());
    }
    fn record_token_at(&mut self, result: CheckResult, at: u64) {
        // 只接受已确认的结论。超时、取消、缺少套餐均不能改变账号状态。
        if let Ok(valid) = &result {
            self.info.status = if *valid {
                Status::Available
            } else {
                Status::Retired
            };
        }
        self.info.token.finish(result, at);
    }
    pub fn record_plan(&mut self, result: Result<(&str, &str), &str>) {
        self.record_plan_at(result, now());
    }
    fn record_plan_at(&mut self, result: Result<(&str, &str), &str>, at: u64) {
        match result {
            Ok((label, source)) => {
                self.info.plan = label.into();
                self.info.plan_at = at;
                self.info.plan_source = source.into();
                self.info.plan_error.clear();
            }
            Err(message) => self.info.plan_error = message.into(),
        }
    }

    pub fn record_trial_result(&mut self, check: &TokenCheck, result: CheckResult, revision: u64) {
        if self.revision != revision || self.info.status.login_only() {
            return;
        }
        self.record_precheck(check);
        self.info.trial.finish(result, now());
        self.info.trial.precheck_failed = check.valid.is_err();
    }

    pub fn record_precheck(&mut self, check: &TokenCheck) {
        // 只记录前置校验已确认的事实。试用查询失败或取消时，保留已确认的 Token 和套餐。
        if let Ok(valid) = check.valid {
            self.record_token_at(Ok(valid), check.at);
            if valid {
                self.record_plan_at(plan_result(check.plan), check.at);
                if check.renewed {
                    self.info.refreshed_at = check.at;
                }
            }
        }
    }
}
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(in crate::gpt) enum Kind {
    Login,
    Token,
    Trial,
}

impl Kind {
    pub(super) fn should_skip(
        self,
        has_session: bool,
        token: Option<bool>,
        renewable: bool,
        expires: u64,
    ) -> bool {
        self != Self::Login
            && (!has_session
                || token == Some(false)
                || (self == Self::Trial && !renewable && expires <= now()))
    }
}

#[test]
fn display_login_interruption_is_distinct_from_error_text() {
    let mut a = Account::default();
    a.begin(Kind::Login);
    let pending = serde_json::json!(&a.info);
    assert_eq!(pending["loginInterrupted"], true);
    assert_eq!(pending["loginError"], "上次登录中断");
    a.set_login_error(&"上次登录中断".into());
    let failed = serde_json::json!(&a.info);
    assert_eq!(failed["loginError"], pending["loginError"]);
    assert!(failed.get("loginInterrupted").is_none());
}

#[test]
fn report_history_distinguishes_an_unfinished_check_from_error_text() {
    let mut h = History::default();
    h.begin();
    let pending = serde_json::json!(&h);
    assert_eq!(pending["interrupted"], true);
    assert_eq!(pending["error"], "上次检查中断，请重新检查");
    h.finish(
        Err(TaskFailure::Other("上次检查中断，请重新检查".into())),
        123,
    );
    let failed = serde_json::json!(&h);
    assert!(failed.get("interrupted").is_none());
    assert_eq!(failed["error"], pending["error"]);
    h.finish(Ok(true), 124);
    let completed = serde_json::json!(&h);
    assert!(completed.get("interrupted").is_none());
    assert_eq!(completed["error"], "");
}
