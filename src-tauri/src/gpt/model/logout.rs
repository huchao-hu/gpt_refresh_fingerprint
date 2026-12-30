//! 全部退出分成提交、服务端回执和本机清理三个阶段。磁盘不保存第二份授权。
use super::{commit_local, open, record, sql_error, start, Connection, OpenMode, Stage, R};
use crate::gpt::{
    model::{CommitError, PendingTask, Status},
    now, random,
};
use rusqlite::{params, OptionalExtension, TransactionBehavior};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, path::Path};

const STALE: &str = "退出记录或账号已变化，请刷新后重试";
const JOURNAL: &str = "
    CREATE TABLE IF NOT EXISTS session_logout (
        account_id TEXT PRIMARY KEY,
        operation TEXT NOT NULL,
        version BLOB NOT NULL CHECK(length(version)=32),
        accepted INTEGER NOT NULL CHECK(accepted IN (0,1)),
        created_at INTEGER NOT NULL
    ) STRICT, WITHOUT ROWID;
    CREATE TRIGGER IF NOT EXISTS session_logout_replace
    AFTER UPDATE OF revision, status, session ON accounts
    WHEN OLD.revision <> NEW.revision OR OLD.status <> NEW.status OR OLD.session <> NEW.session
    BEGIN
        DELETE FROM session_logout WHERE account_id=OLD.id;
    END;
    CREATE TRIGGER IF NOT EXISTS session_logout_remove AFTER DELETE ON accounts BEGIN
        DELETE FROM session_logout WHERE account_id=OLD.id;
    END;";

pub(in crate::gpt::model) fn version(
    revision: u64,
    status: Status,
    email: &str,
    session: &str,
) -> [u8; 32] {
    Sha256::new()
        .chain_update(revision.to_le_bytes())
        .chain_update(status.key())
        .chain_update([0])
        .chain_update(email)
        .chain_update([0])
        .chain_update(session)
        .finalize()
        .into()
}

pub(in crate::gpt) struct Receipt {
    pub operation: String,
    version: [u8; 32],
    pub accepted: bool,
    pub at: u64,
}

// 小表在外层，按编号核对账号。没有待办时不会遍历账号表，也不取密码或 2FA。
const RESTORE: &str = "
    SELECT a.revision, a.state, a.email, a.session,
           j.account_id, j.operation, j.version, j.accepted, j.created_at
    FROM session_logout j CROSS JOIN accounts a ON a.id=j.account_id
    WHERE a.has_session=1 AND length(j.version)=32 AND length(j.operation)=43
      AND j.accepted IN (0,1) AND j.created_at>0";

fn account_version(r: &rusqlite::Row<'_>) -> rusqlite::Result<Option<[u8; 32]>> {
    let _stage = start(Stage::LogoutVerify);
    let Some(status) = record::status(r)? else {
        return Ok(None);
    };
    if status.login_only() {
        return Ok(None);
    }
    Ok(Some(version(
        r.get(0)?,
        status,
        r.get_ref(2)?.as_str()?,
        r.get_ref(3)?.as_str()?,
    )))
}

fn current(conn: &Connection, id: &str) -> R<Option<[u8; 32]>> {
    conn.query_row(
        "SELECT revision,state,email,session FROM accounts WHERE id=?1 AND has_session=1",
        [id],
        account_version,
    )
    .optional()
    .map(Option::flatten)
    .map_err(sql_error)
}

impl Receipt {
    pub(in crate::gpt::model) fn load(path: &Path) -> R<BTreeMap<String, Self>> {
        // 非分页命令只在主窗口进入此分支，允许 SQLite 自动回滚中断的事务。
        let Some(conn) = open(path, OpenMode::UpdateExisting)? else {
            return Ok(BTreeMap::new());
        };
        Self::load_on(&conn)
    }

    pub(in crate::gpt::model) fn load_on(conn: &Connection) -> R<BTreeMap<String, Self>> {
        let _stage = start(Stage::LogoutRestore);
        let mut out = BTreeMap::new();
        let exists: bool = conn
            .query_row(
                "SELECT EXISTS(SELECT 1 FROM sqlite_schema
                 WHERE type='table' AND name='session_logout')",
                [],
                |r| r.get(0),
            )
            .map_err(sql_error)?;
        if !exists {
            return Ok(out);
        }
        let mut stmt = conn.prepare(RESTORE).map_err(sql_error)?;
        let rows = stmt
            .query_map([], |r| {
                let Some(version) = account_version(r)? else {
                    return Ok(None);
                };
                if version.as_slice() != r.get_ref(6)?.as_blob()? {
                    return Ok(None);
                }
                Ok(Some((
                    r.get::<_, String>(4)?,
                    Self {
                        operation: r.get(5)?,
                        version,
                        accepted: r.get(7)?,
                        at: r.get(8)?,
                    },
                )))
            })
            .map_err(sql_error)?;
        for row in rows {
            if let Some((id, receipt)) = row.map_err(sql_error)? {
                out.insert(id, receipt);
            }
        }
        Ok(out)
    }

    pub fn prepare(path: &Path, pending: &PendingTask) -> R<Self> {
        let _stage = start(Stage::LogoutPrepare);
        let (id, _, version) = pending.restriction_key();
        let receipt = Self {
            operation: random()?,
            version,
            accepted: false,
            at: now(),
        };
        let mut conn = open(path, OpenMode::UpdateExisting)?.ok_or(STALE)?;
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        if current(&tx, id)? != Some(version) {
            return Err(STALE.into());
        }
        tx.execute_batch(JOURNAL).map_err(sql_error)?;
        tx.execute(
            "INSERT INTO session_logout(account_id,operation,version,accepted,created_at)
            VALUES(?1,?2,?3,0,?4)",
            params![id, receipt.operation, version, receipt.at],
        )
        .map_err(sql_error)?;
        commit_local(tx)?;
        Ok(receipt)
    }

    // 确认成功后先单独持久化回执。若进程在清理前退出，下次仍只需清理本机。
    pub fn record(&self, path: &Path, id: &str) -> Result<(), CommitError> {
        let conn = open(path, OpenMode::UpdateExisting)?.ok_or(CommitError::Stale)?;
        self.record_on(&conn, id)
    }

    fn record_on(&self, conn: &Connection, id: &str) -> Result<(), CommitError> {
        let _stage = start(Stage::LogoutRecord);
        let sql = if self.accepted {
            "UPDATE session_logout SET accepted=1 WHERE account_id=?1 AND operation=?2 AND version=?3 AND accepted=0"
        } else {
            "DELETE FROM session_logout WHERE account_id=?1 AND operation=?2 AND version=?3 AND accepted=0"
        };
        let key = params![id, self.operation, self.version];
        if conn.execute(sql, key).map_err(sql_error)? == 1 {
            return Ok(());
        }
        // 已在上次清理前落盘的回执不重复写入。
        if self.accepted
            && conn
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM session_logout
                     WHERE account_id=?1 AND operation=?2 AND version=?3 AND accepted=1)",
                    key,
                    |r| r.get::<_, bool>(0),
                )
                .map_err(sql_error)?
        {
            return Ok(());
        }
        Err(CommitError::Stale)
    }

    pub fn clean(&self, path: &Path, id: &str) -> Result<(), CommitError> {
        if !self.accepted {
            return Err(CommitError::Stale);
        }
        let mut conn = open(path, OpenMode::UpdateExisting)?.ok_or(CommitError::Stale)?;
        // 复用连接，仍然在清理事务之外独立提交回执。
        self.record_on(&conn, id)?;
        let _stage = start(Stage::LogoutClean);
        let tx = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        if current(&tx, id)? != Some(self.version) {
            return Err(CommitError::Stale);
        }
        let deleted = tx
            .execute(
                "DELETE FROM session_logout
                 WHERE account_id=?1 AND operation=?2 AND version=?3 AND accepted=1",
                params![id, self.operation, self.version],
            )
            .map_err(sql_error)?;
        if deleted != 1 {
            return Err(CommitError::Stale);
        }
        let updated = tx
            .execute(
                "UPDATE accounts SET status='pending', session='', expires_at=0,
                 renewable=0, revision=revision+1 WHERE id=?1",
                [id],
            )
            .map_err(sql_error)?;
        if updated != 1 {
            return Err(CommitError::Stale);
        }
        commit_local(tx).map_err(CommitError::from)
    }
}

pub(in crate::gpt::model) fn page(
    path: &Path,
    items: &BTreeMap<String, Receipt>,
    page: usize,
) -> R<serde_json::Value> {
    let conn = open(path, OpenMode::ReadOnly)?.ok_or(STALE)?;
    let mut query = conn
        .prepare("SELECT email FROM accounts WHERE id=?1")
        .map_err(sql_error)?;
    let pages = items.len().div_ceil(20).max(1);
    let page = page.clamp(1, pages);
    let mut rows = Vec::new();
    for (id, receipt) in items.iter().skip((page - 1) * 20).take(20) {
        let email: String = query.query_row([id], |r| r.get(0)).map_err(sql_error)?;
        rows.push(serde_json::json!({
            "id": id, "email": email, "operation": receipt.operation,
            "accepted": receipt.accepted, "at": receipt.at
        }));
    }
    Ok(serde_json::json!({"items":rows,"page":page,"pages":pages,"total":items.len()}))
}
