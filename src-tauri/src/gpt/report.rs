//! 进度事件和最终报告共享同一行，直到 IPC 边界才序列化。
use super::{model::SkipReason, Kind, OfficialRejection, TaskFailure, CANCELED};
use serde::Serialize;
use std::borrow::Cow;
use std::num::NonZeroU64;
use std::sync::Arc;

#[derive(Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) enum Outcome {
    Yes,
    No,
    Skip,
    Failed,
    Cancelled,
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) enum Reason {
    Retired,
    OfficialDisabled,
    OfficialUnsaved,
    Isolated,
    InvalidSession,
    InvalidSessionUnsaved,
    TrialRestricted,
}

#[derive(Clone, Serialize)]
pub(crate) struct ReportRow {
    pub(super) id: String,
    #[serde(flatten)]
    pub(super) result: TaskResult,
}

// 范围报告只留卡片需要的错误信息。相邻的相同提示共用文本，不建立额外的全局缓存。
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct FailureRow {
    pub(super) id: String,
    outcome: Outcome,
    #[serde(serialize_with = "str::serialize")]
    text: Arc<str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<Reason>,
    #[serde(skip_serializing_if = "Option::is_none")]
    recorded_at: Option<NonZeroU64>,
}

impl FailureRow {
    pub(super) fn from_report(row: ReportRow, previous: Option<&Self>) -> Self {
        let result = row.result;
        let text = match previous {
            Some(prev) if prev.text.as_ref() == result.text => Arc::clone(&prev.text),
            _ => Arc::from(result.text.as_ref()),
        };
        Self {
            id: row.id,
            outcome: result.outcome,
            text,
            reason: result.reason,
            recorded_at: result.recorded_at,
        }
    }
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct TaskResult {
    pub outcome: Outcome,
    text: Cow<'static, str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) reason: Option<Reason>,
    #[serde(skip_serializing_if = "Option::is_none")]
    official_reason: Option<OfficialRejection>,
    #[serde(skip_serializing_if = "Option::is_none")]
    official_at: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    invalid_at: Option<u64>,
    // 失败历史使用结果产生时的时间，避免读到后来单独检查的时间。
    #[serde(skip_serializing_if = "Option::is_none")]
    recorded_at: Option<NonZeroU64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) plan_source: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) renewed: Option<bool>,
}

impl TaskResult {
    pub fn new(outcome: Outcome, text: impl Into<Cow<'static, str>>) -> Self {
        Self {
            outcome,
            text: text.into(),
            reason: None,
            official_reason: None,
            official_at: None,
            invalid_at: None,
            recorded_at: if outcome == Outcome::Failed {
                NonZeroU64::new(super::now())
            } else {
                None
            },
            plan_source: None,
            renewed: None,
        }
    }

    pub fn with_reason(mut self, reason: Reason) -> Self {
        self.reason = Some(reason);
        self
    }

    pub fn official(reason: OfficialRejection, at: u64, saved: bool) -> Self {
        let mut row = if saved {
            Self::new(Outcome::Failed, reason.message()).with_reason(Reason::OfficialDisabled)
        } else {
            Self::new(Outcome::Failed, "已收到官方结果，保存失败")
                .with_reason(Reason::OfficialUnsaved)
        };
        row.official_reason = Some(reason);
        row.official_at = Some(at);
        row
    }

    pub fn skipped(reason: SkipReason) -> Self {
        match reason {
            SkipReason::LoginRequired => Self::new(Outcome::Skip, "需登录，已跳过"),
            SkipReason::Retired => {
                Self::new(Outcome::Skip, "账号已停用，已跳过").with_reason(Reason::Retired)
            }
            SkipReason::OfficialDisabled => {
                Self::new(Outcome::Skip, "官方禁用，已跳过").with_reason(Reason::OfficialDisabled)
            }
            SkipReason::Damaged => {
                Self::new(Outcome::Skip, "账号资料异常，已隔离").with_reason(Reason::Isolated)
            }
        }
    }

    pub fn invalid(kind: Kind, saved: bool, at: u64) -> Self {
        let mut row = if !saved {
            Self::new(Outcome::Failed, "授权已失效，停用状态未保存")
                .with_reason(Reason::InvalidSessionUnsaved)
        } else {
            let outcome = if kind == Kind::Token {
                Outcome::No
            } else {
                Outcome::Failed
            };
            Self::new(outcome, super::INVALID_SESSION).with_reason(Reason::InvalidSession)
        };
        row.invalid_at = Some(at);
        row
    }

    pub fn error(error: TaskFailure) -> Self {
        match error {
            TaskFailure::Cancelled => Self::new(Outcome::Cancelled, CANCELED),
            other => Self::new(Outcome::Failed, other.into_message()),
        }
    }

    pub fn verified(kind: Kind, renewed: bool, plan: Result<(&str, &'static str), &str>) -> Self {
        let (note, source) = plan.unwrap_or_else(|message| (message, "missing"));
        let result = if kind == Kind::Login {
            "登录成功，Token 有效"
        } else if renewed {
            "Token 已续期并校验通过"
        } else {
            "Token 有效"
        };
        Self {
            plan_source: Some(source),
            renewed: Some(renewed),
            ..Self::new(Outcome::Yes, format!("{result} · {note}"))
        }
    }

    pub fn trial(eligible: bool) -> Self {
        if eligible {
            Self::new(Outcome::Yes, "有 Plus 一个月试用资格")
        } else {
            Self::new(Outcome::No, "无 Plus 一个月试用资格")
        }
    }
}
