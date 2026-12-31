//! 保存任务结果。按原版本提交，区分资料已变更和需要补存的写入失败。
use super::{
    commit, open, record, sql_error, start, task_account, Account, Connection, Kind, OpenMode,
    PendingTask, Stage, ISOLATED, NOT_FOUND, R, TASK,
};
use crate::gpt::model::{CommitError, Session};
use rusqlite::{params, OptionalExtension, TransactionBehavior};
use std::path::Path;

// 两条写入路径的第 9 至 15 个参数一致。订阅和 Token 可能在同一秒确认：
// 比较任务开始时看到的套餐，保留并发写入的新结论，同时正常保存 Token 和试用结果。
const PLAN_UPDATE: &str = "(plan,plan_at,plan_source,plan_error)=(
    SELECT coalesce(?9,plan),coalesce(?10,plan_at),coalesce(?11,plan_source),coalesce(?12,plan_error)
    WHERE ?15 OR plan_source<>'subscription' OR plan_at<?10
       OR ((plan,plan_at) IS (?13,?14) AND (?10 IS NULL OR plan_at=?10))
    UNION ALL SELECT plan,plan_at,plan_source,plan_error LIMIT 1
)";

impl PendingTask {
    pub(in crate::gpt) fn update_activity_authorization(
        &mut self,
        path: &Path,
        session: &Session,
        renewed_at: Option<u64>,
    ) -> Result<bool, CommitError> {
        let account = &mut self.account;
        let was_current = account.info.expires_at == session.expires && account.info.renewable;
        let previous = std::mem::take(&mut account.session);
        account.save_session(session)?;
        let changed = !account.session.is_empty();
        let previous = if changed {
            &previous
        } else {
            account.session = previous;
            &account.session
        };
        let a = &account.info;
        let key = params![a.id, a.email, previous, account.revision, a.status.key()];
        // 查看设备时只存已验证的续期授权，不触碰各类历史确认。
        if !changed && was_current && renewed_at.is_none() {
            let _stage = start(Stage::SessionVersion);
            let conn = open(path, OpenMode::ReadOnly)?.ok_or(CommitError::Stale)?;
            let found: bool = conn
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM accounts WHERE id=?1 AND email=?2
                 AND session=?3 AND revision=?4 AND state=?5)",
                    key,
                    |r| r.get(0),
                )
                .map_err(sql_error)?;
            return if found {
                Ok(false)
            } else {
                Err(CommitError::Stale)
            };
        }
        let _stage = start(Stage::SessionUpdate);
        let mut conn = open(path, OpenMode::UpdateExisting)?.ok_or(CommitError::Stale)?;
        let txn = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        let authorization = params![account.session, a.expires_at, renewed_at];
        let updated = txn
            .execute(
                "UPDATE accounts SET session=?6,expires_at=?7,renewable=1,
             refreshed_at=coalesce(?8,refreshed_at)
             WHERE id=?1 AND email=?2 AND session=?3 AND revision=?4 AND state=?5",
                rusqlite::params_from_iter(key.iter().chain(authorization)),
            )
            .map_err(sql_error)?;
        if updated != 1 {
            return Err(CommitError::Stale);
        }
        commit(txn)?;
        Ok(true)
    }

    // 官方拒绝或会话失效写入失败时，保存校验摘要，不在内存中保留原账号和会话。
    pub(in crate::gpt) fn restriction_key(&self) -> (&str, Kind, [u8; 32]) {
        let a = &self.account;
        let key =
            super::super::logout::version(a.revision, a.info.status, &a.info.email, &a.session);
        (&a.info.id, self.kind, key)
    }

    pub(in crate::gpt) fn for_restriction_retry(
        path: &Path,
        id: &str,
        kind: Kind,
        expected: [u8; 32],
    ) -> Result<Self, CommitError> {
        let conn = open(path, OpenMode::ReadOnly)?.ok_or(CommitError::Stale)?;
        // 只核对写入条件，不读取密码和 2FA，不解密、不启动新的任务。
        let account = conn
            .query_row(TASK, params![id, false], |row| {
                if record::status(row)?.is_none() || !record::readable_details(row)? {
                    return Ok(None);
                }
                task_account(row, false).map(Some)
            })
            .optional()
            .map_err(sql_error)?
            .flatten()
            .ok_or(CommitError::Stale)?;
        let pending = Self {
            account,
            kind,
            prior_subscription: None,
        };
        if pending.restriction_key().2 != expected {
            return Err(CommitError::Stale);
        }
        Ok(pending)
    }

    pub(in crate::gpt) fn finish(
        mut self,
        path: &Path,
        edit: impl FnOnce(&mut Account) -> R<()>,
    ) -> Result<(), CommitError> {
        // 原密文仅用作乐观并发校验。新密文为空且仍有授权，表示内容未变。
        let prior = std::mem::take(&mut self.account.session);
        // 重新登录可能返回相同会话。对照启动时的状态，避免旧任务覆盖已恢复的账号。
        let initial = self.account.info.status.key();
        edit(&mut self.account)?;
        let mut conn = open(path, OpenMode::UpdateExisting)?.ok_or(NOT_FOUND)?;
        let txn = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        let state = self
            .apply(&txn, &prior, initial)?
            .ok_or(CommitError::Stale)?;
        if state == "damaged" {
            return Err(ISOLATED.into());
        }
        commit(txn).map_err(CommitError::from)
    }

    fn apply(&self, conn: &Connection, prior: &str, initial: &str) -> R<Option<String>> {
        let _stage = start(Stage::Write);
        let row = &self.account;
        let a = &row.info;
        let has_plan = !a.plan.is_empty();
        let previous = self.prior_subscription.as_ref();
        let plan = params![
            has_plan.then_some(&a.plan),
            has_plan.then_some(a.plan_at),
            has_plan.then_some(&a.plan_source),
            (has_plan || !a.plan_error.is_empty()).then_some(&a.plan_error),
            previous.map(|(name, _)| name),
            previous.map(|(_, at)| *at),
            self.kind == Kind::Login,
        ];
        if let Some(reason) = a.official_reason {
            // task_account 不载入旧原因。仅本次明确拒绝走这里，清掉对应入口的中断标记。
            // 递增版本让更早的任务失效，即使原会话内容完全相同也不能解除限制。
            let attempt = match self.kind {
                Kind::Login => "login_error='',login_cancelled=0,login_attempted_at=?2",
                Kind::Token => "token_error='',token_cancelled=0,token_attempted_at=?2",
                Kind::Trial => "trial_error='',trial_cancelled=0,trial_attempted_at=?2",
            };
            // 仅试用查询前已经确认的资料可作为历史保存。禁用时不写入新会话或试用结论。
            let verified = self.kind == Kind::Trial && a.token.value == Some(true);
            let history = if verified {
                format!(",token_value=1,token_checked_at=?8,token_attempted_at=?8,token_error='',token_cancelled=0,
                 {PLAN_UPDATE},refreshed_at=coalesce(?16,refreshed_at)")
            } else {
                String::new()
            };
            let key = params![
                reason.code(),
                a.official_at,
                a.id,
                a.email,
                prior,
                row.revision,
                initial
            ];
            let checked = params![a.token.checked_at];
            let refreshed = params![(a.refreshed_at != 0).then_some(a.refreshed_at)];
            let extra = checked
                .iter()
                .chain(plan)
                .chain(refreshed)
                .filter(|_| verified);
            return conn
                .query_row(
                    &format!(
                        "UPDATE accounts SET status='officialDisabled',official_reason=?1,
                       official_at=?2,revision=revision+1,{attempt}{history}
                     WHERE id=?3 AND email=?4 AND session=?5 AND revision=?6
                       AND state=?7 RETURNING state"
                    ),
                    rusqlite::params_from_iter(key.iter().chain(extra)),
                    |r| r.get(0),
                )
                .optional()
                .map_err(sql_error);
        }
        if a.token.value.is_none() {
            // 登录失败、校验失败或在取得结论前取消，仅记录本次尝试。
            let (sql, args) = match self.kind {
                Kind::Login => (
                    "UPDATE accounts SET login_error=?,login_cancelled=?,login_attempted_at=?
                     WHERE id=? AND email=? AND session=? AND revision=? AND state=? RETURNING state",
                    params![a.login_error, a.login_cancelled, a.login_attempted_at, a.id, a.email, prior, row.revision, initial],
                ),
                Kind::Token => (
                    "UPDATE accounts SET token_attempted_at=?,token_error=?,token_cancelled=?
                     WHERE id=? AND email=? AND session=? AND revision=? AND state=? RETURNING state",
                    params![
                        a.token.attempted_at,
                        a.token.error,
                        a.token.cancelled,
                        a.id,
                        a.email,
                        prior,
                        row.revision,
                        initial
                    ],
                ),
                Kind::Trial => (
                    "UPDATE accounts SET trial_attempted_at=?,trial_error=?,trial_cancelled=?
                     WHERE id=? AND email=? AND session=? AND revision=? AND state=? RETURNING state",
                    params![
                        a.trial.attempted_at,
                        record::trial_error(&a.trial),
                        a.trial.cancelled,
                        a.id,
                        a.email,
                        prior,
                        row.revision,
                        initial
                    ],
                ),
            };
            return conn
                .query_row(sql, args, |r| r.get(0))
                .optional()
                .map_err(sql_error);
        }

        // 未取得的新值用 NULL 表示，SQL 保留库中最新的确认值。重新登录会重置续期时间。
        let refresh = self.kind == Kind::Login || a.refreshed_at != 0;
        let common = params![
            a.status.key(),
            a.token.attempted_at,
            a.token.error,
            a.token.cancelled,
            a.token.checked_at,
            a.token.value,
            refresh.then_some(a.refreshed_at),
            a.expires_at,
        ];
        let renewable = params![a.renewable];
        let extra: &[&dyn rusqlite::ToSql] = match self.kind {
            Kind::Login => params![a.login_at, a.login_error, a.login_cancelled],
            Kind::Token => &[],
            Kind::Trial => params![
                a.trial.attempted_at,
                record::trial_error(&a.trial),
                a.trial.cancelled,
                a.trial.value.map(|_| a.trial.checked_at),
                a.trial.value
            ],
        };
        let changed = !row.session.is_empty() || (!prior.is_empty() && !row.has_session);
        let secret: &[&dyn rusqlite::ToSql] = if changed { params![row.session] } else { &[] };
        let key = params![a.id, a.email, prior, row.revision, initial];
        let args = common
            .iter()
            .chain(plan)
            .chain(renewable)
            .chain(extra)
            .chain(secret)
            .chain(key);
        conn.query_row(
            result_sql(self.kind, changed),
            rusqlite::params_from_iter(args),
            |r| r.get(0),
        )
        .optional()
        .map_err(sql_error)
    }
}

// 会话未变化时不写密文。版本不符时整条结果失效，不能用旧响应换掉手动停用后的会话或历史。
fn result_sql(kind: Kind, changed: bool) -> &'static str {
    static SQL: std::sync::LazyLock<[[String; 2]; 3]> = std::sync::LazyLock::new(|| {
        [
            ", login_at=?,login_error=?,login_cancelled=?,login_attempted_at=NULL,revision=revision+1,
               official_reason=NULL,official_at=NULL",
            "",
            ", trial_attempted_at=?,trial_error=?,trial_cancelled=?,
               trial_checked_at=coalesce(?,trial_checked_at),trial_value=coalesce(?,trial_value)",
        ].map(|extra| ["", ", session=?"].map(|secret| format!(
            "UPDATE accounts SET status=?,
            token_attempted_at=?,token_error=?,token_cancelled=?,token_checked_at=?,token_value=?,
            refreshed_at=coalesce(?,refreshed_at),expires_at=?,{PLAN_UPDATE},renewable=?
            {extra}{secret}
            WHERE id=? AND email=? AND session=? AND revision=? AND state=? RETURNING state"
        )))
    });
    let group = match kind {
        Kind::Login => 0,
        Kind::Token => 1,
        Kind::Trial => 2,
    };
    &SQL[group][usize::from(changed)]
}
