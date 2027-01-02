//! 任务只在开始和提交时持有数据库锁。请求期间只保留当前行需要的状态。
use super::{
    open, record, sql_error, start, Account, Connection, Database, Kind, OpenMode, Stage, ISOLATED,
    NOT_FOUND, R,
};
use crate::gpt::{
    metrics,
    model::{Session, Status},
};
use rusqlite::{params, OptionalExtension, Row, TransactionBehavior};
use std::path::Path;

#[path = "task_result.rs"]
mod task_result;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::gpt) enum SkipReason {
    LoginRequired,
    MissingCredentials,
    Retired,
    OfficialDisabled,
    Damaged,
}

pub(in crate::gpt) struct PendingTask {
    account: Account,
    kind: Kind,
    // 仅用于提交时识别在途订阅更新，不作为本次 Token 校验的结果。
    prior_subscription: Option<(String, u64)>,
}

pub(in crate::gpt) struct Prepared<T> {
    pub pending: PendingTask,
    pub old: Option<Session>,
    pub input: T,
}

// 预检只借用资料文本检查 UTF-8，不构造摘要，不取凭据。缺少编号仍须在整批开始前报错。
pub(super) const CHECK_FIELDS: &str = "id,state,has_session,token_value,renewable,expires_at,
    email,note,method,sms,payment,login_error,token_error,trial_error,official_reason,
    plan,plan_source,plan_error,has_password,has_mfa,revision";

fn prepare_check(db: &Connection) -> rusqlite::Result<rusqlite::Statement<'_>> {
    db.prepare(&format!("SELECT {CHECK_FIELDS} FROM accounts WHERE id=?1"))
}
const TASK: &str =
    "SELECT id,email,state,revision,has_session,has_password,has_mfa,note,method,sms,payment,
    expires_at,renewable,token_value,session,login_error,token_error,trial_error,official_reason,
    plan,plan_source,plan_error,plan_at,
    CASE WHEN ?2 THEN password END AS password, CASE WHEN ?2 THEN mfa END AS mfa
    FROM accounts WHERE id=?1";

// 单条读取沿用列名。确认框只在准备 SQL 后绑定一次，列顺序变化也能安全读取。
macro_rules! check_columns {
    ($($field:ident),+) => {
        pub(super) struct CheckColumns<I> {
            $(pub(super) $field: I,)+
            details: [I; record::DETAIL_FIELDS.len()],
        }
        const NAMED: CheckColumns<&str> = CheckColumns {
            $($field: stringify!($field),)+
            details: record::DETAIL_FIELDS,
        };
        impl CheckColumns<usize> {
            pub(super) fn bind(stmt: &rusqlite::Statement<'_>) -> rusqlite::Result<Self> {
                let mut details = [0; record::DETAIL_FIELDS.len()];
                for (slot, name) in details.iter_mut().zip(record::DETAIL_FIELDS) {
                    *slot = stmt.column_index(name)?;
                }
                Ok(Self { $($field: stmt.column_index(NAMED.$field)?,)+ details })
            }
        }
    };
}
check_columns!(
    state,
    has_session,
    token_value,
    renewable,
    expires_at,
    has_password,
    has_mfa,
    official_reason
);

pub(super) fn selection(row: &Row<'_>, kind: Kind) -> rusqlite::Result<Option<SkipReason>> {
    selection_at(row, kind, &NAMED)
}

fn selection_at<I: rusqlite::RowIndex + Copy>(
    row: &Row<'_>,
    kind: Kind,
    cols: &CheckColumns<I>,
) -> rusqlite::Result<Option<SkipReason>> {
    let status = record::status_at(row, cols.state)?;
    if status.is_none() || !record::readable_details_at(row, &cols.details, cols.official_reason)? {
        return Ok(Some(SkipReason::Damaged));
    }
    if kind != Kind::Login && status.is_some_and(Status::login_only) {
        return Ok(Some(if status == Some(Status::OfficialDisabled) {
            SkipReason::OfficialDisabled
        } else {
            SkipReason::Retired
        }));
    }
    if kind.should_skip(
        row.get(cols.has_session)?,
        row.get(cols.token_value)?,
        row.get(cols.renewable)?,
        row.get(cols.expires_at)?,
    ) {
        Ok(Some(SkipReason::LoginRequired))
    } else {
        Ok(None)
    }
}

// 批量操作沿用列表可勾选的状态。批量登录允许已有会话，凭据不全时只计入跳过。
pub(super) fn scoped_selection(row: &Row<'_>, kind: Kind) -> rusqlite::Result<Option<SkipReason>> {
    scoped_selection_at(row, kind, &NAMED)
}

pub(super) fn scoped_selection_at<I: rusqlite::RowIndex + Copy>(
    row: &Row<'_>,
    kind: Kind,
    cols: &CheckColumns<I>,
) -> rusqlite::Result<Option<SkipReason>> {
    if row.get::<_, bool>(cols.has_session)?
        && row.get::<_, Option<bool>>(cols.token_value)? == Some(false)
    {
        return Ok(Some(SkipReason::Retired));
    }
    if kind != Kind::Login {
        return selection_at(row, kind, cols);
    }
    match selection_at(row, Kind::Token, cols)? {
        None | Some(SkipReason::LoginRequired) => {
            let complete =
                row.get::<_, bool>(cols.has_password)? && row.get::<_, bool>(cols.has_mfa)?;
            Ok((!complete).then_some(SkipReason::MissingCredentials))
        }
        restricted => Ok(restricted),
    }
}

fn task_account(row: &Row<'_>, login: bool) -> rusqlite::Result<Account> {
    // token_value 只供 selection 判断是否跳过。以下历史字段从空开始，表示本次尚未确认。
    Ok(Account {
        info: super::Summary {
            id: row.get("id")?,
            email: row.get("email")?,
            status: record::status(row)?.ok_or(rusqlite::Error::InvalidQuery)?,
            expires_at: row.get("expires_at")?,
            renewable: row.get("renewable")?,
            ..Default::default()
        },
        password: if login {
            row.get("password")?
        } else {
            String::new()
        },
        mfa: if login {
            row.get("mfa")?
        } else {
            String::new()
        },
        session: row.get("session")?,
        has_session: row.get("has_session")?,
        revision: row.get("revision")?,
        ..Default::default()
    })
}

impl Database {
    // 活动会话使用单独的只读入口，不写 Token 或试用的尝试记录。
    pub(in crate::gpt) fn activity_authorization(
        path: &Path,
        id: &str,
    ) -> R<Result<(PendingTask, Session), SkipReason>> {
        let conn = open(path, OpenMode::ReadOnly)?.ok_or(NOT_FOUND)?;
        let read = start(Stage::TaskRead);
        let mut stmt = conn.prepare(TASK).map_err(sql_error)?;
        let mut rows = stmt.query(params![id, false]).map_err(sql_error)?;
        let row = rows.next().map_err(sql_error)?.ok_or(NOT_FOUND)?;
        let kind = Kind::Token;
        if let Some(reason) = selection(row, kind).map_err(sql_error)? {
            return Ok(Err(reason));
        }
        let mut account = task_account(row, false).map_err(|_| ISOLATED)?;
        drop(read);
        drop(rows);
        drop(stmt);
        drop(conn);
        match account.task_session() {
            Ok(Some(session)) if !session.chat_cookie.is_empty() => Ok(Ok((
                PendingTask {
                    account,
                    kind,
                    prior_subscription: None,
                },
                session,
            ))),
            _ => Ok(Err(SkipReason::Damaged)),
        }
    }

    pub(in crate::gpt) fn selection(
        path: &Path,
        ids: &[String],
        kind: Kind,
    ) -> R<Vec<Option<SkipReason>>> {
        let mut conn = open(path, OpenMode::ReadOnly)?.ok_or(NOT_FOUND)?;
        let _stage = start(Stage::Selection);
        let txn = conn.transaction().map_err(sql_error)?;
        let mut stmt = prepare_check(&txn).map_err(sql_error)?;
        ids.iter()
            .map(|id| {
                metrics::preflight();
                stmt.query_row([id], |row| selection(row, kind))
                    .optional()
                    .map_err(sql_error)?
                    .ok_or_else(|| NOT_FOUND.into())
            })
            .collect()
    }

    pub(in crate::gpt) fn begin_task<T>(
        path: &Path,
        id: &str,
        kind: Kind,
        input: impl FnOnce(&Account) -> R<T>,
    ) -> R<Result<Prepared<T>, SkipReason>> {
        Self::begin(path, id, kind, false, input)
    }

    pub(in crate::gpt) fn begin_batch_login<T>(
        path: &Path,
        id: &str,
        input: impl FnOnce(&Account) -> R<T>,
    ) -> R<Result<Prepared<T>, SkipReason>> {
        Self::begin(path, id, Kind::Login, true, input)
    }

    fn begin<T>(
        path: &Path,
        id: &str,
        kind: Kind,
        batch_login: bool,
        input: impl FnOnce(&Account) -> R<T>,
    ) -> R<Result<Prepared<T>, SkipReason>> {
        let mut conn = open(path, OpenMode::UpdateExisting)?.ok_or(NOT_FOUND)?;
        let txn = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        let (mut account, prior_subscription) = {
            let _stage = start(Stage::TaskRead);
            let mut stmt = txn.prepare(TASK).map_err(sql_error)?;
            let mut rows = stmt
                .query(params![id, kind == Kind::Login])
                .map_err(sql_error)?;
            let row = rows.next().map_err(sql_error)?.ok_or(NOT_FOUND)?;
            // 预检与真正执行可能相隔很久。先重读该行状态，跳过时不解密、不写开始记录。
            let skip = if batch_login {
                scoped_selection(row, kind)
            } else {
                selection(row, kind)
            }
            .map_err(sql_error)?;
            if let Some(reason) = skip {
                return Ok(Err(reason));
            }
            let account = task_account(row, kind == Kind::Login).map_err(|_| ISOLATED)?;
            let prior = if kind != Kind::Login
                && row.get_ref("plan_source").map_err(sql_error)?.as_str().ok()
                    == Some("subscription")
            {
                Some((
                    row.get("plan").map_err(sql_error)?,
                    row.get("plan_at").map_err(sql_error)?,
                ))
            } else {
                None
            };
            (account, prior)
        };
        // 校验与使用同一份会话。完整性错误只影响本行，绝不以空会话继续。
        let old = match account.task_session() {
            Ok(old)
                if account.has_session
                    == old.as_ref().is_some_and(|s| !s.chat_cookie.is_empty()) =>
            {
                old
            }
            _ => return Ok(Err(SkipReason::Damaged)),
        };
        let input = input(&account)?;
        account.password = String::new();
        account.mfa = String::new();
        account.begin(kind);
        if mark_started(&txn, kind, &account)? {
            commit(txn)?;
        }
        Ok(Ok(Prepared {
            pending: PendingTask {
                account,
                kind,
                prior_subscription,
            },
            old,
            input,
        }))
    }
}

fn commit(txn: rusqlite::Transaction<'_>) -> R<()> {
    let _stage = start(Stage::TaskCommit);
    txn.commit().map_err(sql_error)?;
    metrics::committed();
    Ok(())
}

fn mark_started(conn: &Connection, kind: Kind, account: &Account) -> R<bool> {
    let _stage = start(Stage::Write);
    let a = &account.info;
    let result = match kind {
        Kind::Login => conn.execute(
            "UPDATE accounts SET login_error=?2, login_cancelled=0, login_attempted_at=?3
             WHERE id=?1 AND (login_error,login_cancelled,login_attempted_at) IS NOT (?2,0,?3)",
            params![a.id, a.login_error, a.login_attempted_at],
        ),
        Kind::Token => conn.execute(
            "UPDATE accounts SET token_attempted_at=?2, token_error=?3, token_cancelled=0
             WHERE id=?1 AND (token_attempted_at,token_error,token_cancelled) IS NOT (?2,?3,0)",
            params![a.id, a.token.attempted_at, a.token.error],
        ),
        Kind::Trial => conn.execute(
            "UPDATE accounts SET trial_attempted_at=?2, trial_error=?3, trial_cancelled=0
             WHERE id=?1 AND (trial_attempted_at,trial_error,trial_cancelled) IS NOT (?2,?3,0)",
            params![a.id, a.trial.attempted_at, a.trial.error],
        ),
    };
    Ok(result.map_err(sql_error)? != 0)
}

impl PendingTask {
    pub(in crate::gpt) fn kind(&self) -> Kind {
        self.kind
    }

    pub(in crate::gpt) fn email(&self) -> &str {
        &self.account.info.email
    }
}

#[test]
fn task_queries_use_the_id_index_and_limit_their_columns() {
    use rusqlite::StatementStatus;
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(super::SCHEMA).unwrap();
    conn.execute_batch(
        "WITH RECURSIVE ids(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM ids WHERE i<2000)
         INSERT INTO accounts(id,email,note_key,password,mfa)
         SELECT i,i||'@example.test','','AAAA','BBBB' FROM ids;",
    )
    .unwrap();
    let mut check = prepare_check(&conn).unwrap();
    let mut task = conn.prepare(TASK).unwrap();
    for name in ["password", "mfa", "session"] {
        assert!(check.column_index(name).is_err());
    }
    assert!(task.column_index("plan_at").is_ok());
    for name in ["login_at", "token_checked_at", "trial_checked_at"] {
        assert!(task.column_index(name).is_err());
    }
    for id in ["1", "997", "2000", "missing"] {
        let found = check
            .query_row([id], |r| selection(r, Kind::Token))
            .optional()
            .unwrap();
        assert_eq!(found.is_some(), id != "missing");
        for login in [false, true] {
            let found = task
                .query_row(params![id, login], |r| {
                    for name in ["password", "mfa"] {
                        assert_eq!(r.get::<_, Option<String>>(name)?.is_some(), login);
                    }
                    r.get::<_, String>("id")
                })
                .optional()
                .unwrap();
            assert_eq!(found.as_deref(), (id != "missing").then_some(id));
        }
    }
    assert_eq!(check.get_status(StatementStatus::FullscanStep), 0);
    assert_eq!(task.get_status(StatementStatus::FullscanStep), 0);
}
