/// 空白待认领槽位标记（与现有 Python 脚本完全一致）
pub const FRESH_PENDING_MARKER: &str = "fresh_pending";

/// 未登录标记
pub const SIGNED_OUT_MARKER: &str = "signed_out";

/// 当前本地指纹槽位的归属状态
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SlotOwner {
    /// 全新已清洗的空白指纹，等待首个账号认领
    FreshPending,
    /// 已归属给某个具体账号键（如 acct_fb7e91164707）
    Account(String),
}

impl SlotOwner {
    pub fn from_marker(raw: &str) -> Self {
        let trimmed = raw.trim();
        match trimmed {
            "" | FRESH_PENDING_MARKER | SIGNED_OUT_MARKER => Self::FreshPending,
            key => Self::Account(key.to_string()),
        }
    }

    pub fn as_marker(&self) -> &str {
        match self {
            Self::FreshPending => FRESH_PENDING_MARKER,
            Self::Account(key) => key.as_str(),
        }
    }
}

/// 监测到的 auth.json 有效登录态
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ObservedAuth {
    SignedOut,
    Account(String),
}

/// 强类型状态机迁移决策（彻底消除多层嵌套 if-else）
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TransitionDecision {
    /// 状态一致，无需任何动作
    Noop,
    /// 空白新指纹被新登录/首次切号账号认领
    ClaimFresh { target: String },
    /// 通道 B：在 Codex App 内点击退出登录
    ManualLogout { previous: String },
    /// 通道 A / 兜底：从旧账号切换至新账号
    SwitchAccount { previous: String, target: String },
}

/// 纯函数状态迁移判定
pub fn classify_transition(active: &SlotOwner, observed: &ObservedAuth) -> TransitionDecision {
    match (active, observed) {
        (SlotOwner::FreshPending, ObservedAuth::SignedOut) => TransitionDecision::Noop,
        (SlotOwner::FreshPending, ObservedAuth::Account(target)) => {
            TransitionDecision::ClaimFresh {
                target: target.clone(),
            }
        }
        (SlotOwner::Account(prev), ObservedAuth::SignedOut) => TransitionDecision::ManualLogout {
            previous: prev.clone(),
        },
        (SlotOwner::Account(prev), ObservedAuth::Account(target)) if prev == target => {
            TransitionDecision::Noop
        }
        (SlotOwner::Account(prev), ObservedAuth::Account(target)) => {
            TransitionDecision::SwitchAccount {
                previous: prev.clone(),
                target: target.clone(),
            }
        }
    }
}
