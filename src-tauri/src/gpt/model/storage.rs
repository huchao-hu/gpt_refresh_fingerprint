//! 本地资料库。每条命令使用一个短连接，在同一事务中完成读取与变更。
use super::{email_key, Account, Database, Form, Kind, Row, Summary, R};
use crate::data_location::{child_metadata, clean_path, GPT_MARKER};
use crate::gpt::metrics::{start, Stage};
use rusqlite::{Connection, Error, ErrorCode, OpenFlags, OptionalExtension, TransactionBehavior};
use serde_json::Value;
use std::{fs, path::Path, time::Duration};
use zeroize::Zeroizing;

#[path = "logout.rs"]
pub(super) mod logout;
#[path = "page.rs"]
mod page;
#[path = "record.rs"]
mod record;
#[path = "subscriptions.rs"]
pub(in crate::gpt) mod subscriptions;
#[path = "task.rs"]
mod task;
pub(super) use page::SearchCount;
pub(in crate::gpt) use page::{BatchScope, ScopeSelection, PAGE_SIZE};
pub(super) use page::{RosterCache, ScopeCheck, ScopeReview};
use record::{record, write};
pub(in crate::gpt) use task::{PendingTask, Prepared, SkipReason};

const INVALID: &str = "GPT 账号库格式异常或版本不受支持，请恢复完整资料库";
pub(in crate::gpt) const DATABASE_BUSY: &str = "账号库正忙，请稍后重试";
const MISSING: &str = "已创建的 GPT 账号库缺失，请恢复原数据库后重试";
const WRITE: &str = "无法保存 GPT 账号资料，请检查目录权限和可用空间";
const NOT_FOUND: &str = "账号不存在，请刷新";
const ISOLATED: &str = "账号资料异常，已隔离";
const DUPLICATE: &str = "该邮箱已添加，请查看已有账号";
const SCHEMA: &str = include_str!("schema.sql");
const SCHEMA_VERSION: i64 = 3;
// 四种账号状态和隔离行。缺失任何一个计数都不能继续分页。
const STATE_COUNT: u32 = 5;

// 触发器在同一事务内只为相关变化换版本。短连接间不能比较 PRAGMA data_version。
enum CountScope {
    Search,
    Members,
}

impl CountScope {
    fn version(self, conn: &Connection) -> Option<[u8; 16]> {
        let sql = match self {
            Self::Search => "SELECT search_key FROM subscription_settings WHERE singleton=1",
            Self::Members => "SELECT membership_key FROM subscription_settings WHERE singleton=1",
        };
        conn.query_row(sql, [], |r| r.get(0)).ok()
    }
}

fn count_key(conn: &Connection, scope: CountScope, inputs: &[&str]) -> Option<[u8; 32]> {
    if !subscriptions::installed(conn).ok()? {
        return snapshot_key(conn, inputs);
    }
    version_key(conn, scope.version(conn)?, inputs)
}

fn version_key(conn: &Connection, version: [u8; 16], inputs: &[&str]) -> Option<[u8; 32]> {
    use sha2::{Digest, Sha256};
    let mut key = Sha256::new()
        .chain_update(version)
        .chain_update(conn.path()?);
    for input in inputs {
        key.update(input.len().to_le_bytes());
        key.update(input);
    }
    Some(key.finalize().into())
}

// 未启用订阅表时保留对数据库快照的校验。
// Windows 下本库使用 DELETE 日志，读锁保护主文件的变更计数；无法核实就正常统计。
#[cfg(windows)]
fn snapshot_key(conn: &Connection, inputs: &[&str]) -> Option<[u8; 32]> {
    use sha2::{Digest, Sha256};
    use std::{io::Read, os::windows::fs::MetadataExt};
    let path = conn.path()?;
    let mut file = fs::File::open(path).ok()?;
    let mut header = [0; 100];
    file.read_exact(&mut header).ok()?;
    if header[18..20] != [1, 1] || header[24..28] != header[92..96] || header[24..28] == [0; 4] {
        return None;
    }
    let meta = file.metadata().ok()?;
    let mut key = Sha256::new()
        .chain_update(header)
        .chain_update(meta.creation_time().to_le_bytes())
        .chain_update(meta.last_write_time().to_le_bytes())
        .chain_update(meta.file_size().to_le_bytes())
        .chain_update(path);
    for value in inputs {
        key.update(value.len().to_le_bytes());
        key.update(value);
    }
    Some(key.finalize().into())
}

// POSIX 上关闭另一个文件描述符可能解除本进程的 SQLite 锁。
#[cfg(not(windows))]
fn snapshot_key(_: &Connection, _: &[&str]) -> Option<[u8; 32]> {
    None
}

fn sql_error(error: Error) -> String {
    match error.sqlite_error_code() {
        Some(ErrorCode::DatabaseBusy | ErrorCode::DatabaseLocked) => DATABASE_BUSY,
        Some(
            ErrorCode::ReadOnly
            | ErrorCode::DiskFull
            | ErrorCode::CannotOpen
            | ErrorCode::SystemIoFailure,
        ) => WRITE,
        _ => INVALID,
    }
    .into()
}

struct StoreFiles {
    present: bool,
    marked: bool,
}

fn check_files(path: &Path, transfer: bool) -> R<StoreFiles> {
    // 同一次检查中的五个文件共用父目录。每次打开都重新核验目录和每个文件的链接属性。
    clean_path(path.parent().ok_or(INVALID)?)?;
    let present = child_metadata(path)?.is_some();
    let marker = child_metadata(&path.with_file_name(GPT_MARKER))?;
    if marker.as_ref().is_some_and(|m| !present || !m.is_file()) {
        return Err(MISSING.into());
    }
    // 本库始终使用 DELETE 日志。不得将崩溃恢复用的文件误作空库，也不复制未合并的主库。
    for suffix in ["-journal", "-wal", "-shm"] {
        let mut name = path.as_os_str().to_owned();
        name.push(suffix);
        if child_metadata(Path::new(&name))?.is_none() {
            continue;
        }
        if !present {
            return Err(MISSING.into());
        }
        if transfer || suffix != "-journal" {
            return Err("GPT 账号库有未完成的日志，请先恢复并关闭资料库后再迁移".into());
        }
    }
    Ok(StoreFiles {
        present,
        marked: marker.is_some(),
    })
}

#[derive(Clone, Copy)]
enum OpenMode {
    ReadOnly,
    UpdateExisting,
    CreateIfMissing,
    Page { read_only: bool },
}

fn connect(path: &Path, mode: OpenMode) -> R<Connection> {
    let read_only = matches!(
        mode,
        OpenMode::ReadOnly | OpenMode::Page { read_only: true }
    );
    // 已存在的文件只用 READ_WRITE / READ_ONLY 打开，检查和打开之间丢失也不会重建。
    let flags = if read_only {
        OpenFlags::SQLITE_OPEN_READ_ONLY
    } else {
        OpenFlags::SQLITE_OPEN_READ_WRITE
    };
    let mut conn = Connection::open_with_flags(path, flags | OpenFlags::SQLITE_OPEN_NO_MUTEX)
        .map_err(sql_error)?;
    crate::gpt::metrics::monitor_sql(&mut conn);
    conn.busy_timeout(Duration::from_secs(2))
        .map_err(sql_error)?;
    // 列表按序扫描窄索引，一次只回表取 20 行。缩小这类短连接的缓存，保留写入和核验的原设置。
    let settings = match mode {
        OpenMode::Page { .. } => "PRAGMA trusted_schema=OFF; PRAGMA cache_size=-256;",
        _ => "PRAGMA trusted_schema=OFF; PRAGMA cache_size=-2048;",
    };
    conn.execute_batch(settings).map_err(sql_error)?;
    Ok(conn)
}

fn initialize(path: &Path) -> R<()> {
    let _stage = start(Stage::InitializeStore);
    let parent = path.parent().ok_or(WRITE)?;
    fs::create_dir_all(parent).map_err(|_| WRITE)?;
    let tmp = tempfile::NamedTempFile::new_in(parent).map_err(|_| WRITE)?;
    let mut conn = connect(tmp.path(), OpenMode::UpdateExisting)?;
    let txn = conn.transaction().map_err(sql_error)?;
    txn.execute_batch(SCHEMA).map_err(sql_error)?;
    txn.commit().map_err(sql_error)?;
    conn.close().map_err(|(_, e)| sql_error(e))?;
    tmp.persist_noclobber(path).map_err(|_| WRITE)?;
    Ok(())
}

fn commit_local(txn: rusqlite::Transaction<'_>) -> R<()> {
    let _stage = start(Stage::LocalCommit);
    txn.commit().map_err(sql_error)
}

fn open(path: &Path, mode: OpenMode) -> R<Option<Connection>> {
    let initialize_missing = matches!(
        mode,
        OpenMode::CreateIfMissing | OpenMode::Page { read_only: false }
    );
    let _stage = start(Stage::OpenStore);
    let files = check_files(path, false)?;
    if !files.present {
        if !initialize_missing {
            return Ok(None);
        }
        initialize(path)?;
    }
    let conn = connect(path, mode)?;
    let pragma = |name| {
        conn.pragma_query_value(None, name, |row| row.get::<_, i64>(0))
            .map_err(sql_error)
    };
    if pragma("application_id")? != 0x47505441 || pragma("user_version")? != SCHEMA_VERSION {
        return Err(INVALID.into());
    }
    if initialize_missing && !files.marked {
        let marker = path.with_file_name(GPT_MARKER);
        clean_path(&marker)?;
        fs::File::create_new(marker)
            .and_then(|f| f.sync_all())
            .map_err(|_| WRITE)?;
    }
    Ok(Some(conn))
}

const RECORD_BY_ID: &str = "SELECT * FROM accounts WHERE id=?1";
// 查看和复制都只取一个字段。只有显式复制允许选取受限账号的密文。
const ACTION_BY_ID: &str = "SELECT v.*,a.session,a.revision,
    CASE WHEN ?2='password' AND (?3 OR v.state IN ('pending','available')) THEN a.password ELSE '' END AS password,
    CASE WHEN ?2='mfa' AND (?3 OR v.state IN ('pending','available')) THEN a.mfa ELSE '' END AS mfa
    FROM account_list v JOIN accounts a ON a.seq=v.seq WHERE v.id=?1";

impl Database {
    pub(in crate::gpt) fn check_transfer(path: &Path) -> R<()> {
        check_files(path, true).map(|_| ())
    }

    pub(in crate::gpt) fn verify(path: &Path) -> R<()> {
        Self::check_transfer(path)?;
        let Some(conn) = open(path, OpenMode::ReadOnly)? else {
            return Ok(());
        };
        let result: String = conn
            .query_row("PRAGMA quick_check(1)", [], |row| row.get(0))
            .map_err(sql_error)?;
        if result != "ok" {
            return Err(INVALID.into());
        }
        let consistent: bool = conn
            .query_row(
                "SELECT count(*)=?1 AND min(n=(SELECT count(*) FROM accounts a WHERE a.state=c.state))
                 FROM account_counts c",
                [STATE_COUNT],
                |row| row.get(0),
            )
            .map_err(sql_error)?;
        if !consistent {
            return Err(INVALID.into());
        }
        // 只有迁移核验需要逐条检查整个资料库。
        let mut stmt = conn.prepare("SELECT * FROM accounts").map_err(sql_error)?;
        let columns = record::SummaryColumns::bind(&stmt).map_err(sql_error)?;
        let rows = stmt
            .query_map([], |row| columns.record(row))
            .map_err(sql_error)?;
        for row in rows {
            let account = row.map_err(sql_error)?;
            if account.issue.is_some() {
                return Err("账号库含异常记录，无法确认迁移完整性".into());
            }
            account.verify_secrets()?;
        }
        Ok(())
    }

    pub(in crate::gpt) fn contains(path: &Path, email: &str) -> R<bool> {
        let key = email_key(email)?;
        let Some(conn) = open(path, OpenMode::ReadOnly)? else {
            return Ok(false);
        };
        conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM accounts WHERE email=?1)",
            [key],
            |row| row.get(0),
        )
        .map_err(sql_error)
    }

    // 修改展示资料时只使用这五个字段。空密码、空 2FA 表示保留原值。
    pub(in crate::gpt) fn save_form(path: &Path, form: Form) -> R<Value> {
        if form.id.is_none() || !form.password.is_empty() || !form.mfa.is_empty() {
            return Self::change(path, form.id.clone().as_deref(), |db| db.save(form));
        }
        let mut conn = open(path, OpenMode::CreateIfMissing)?.ok_or(WRITE)?;
        Self::save_details(&mut conn, form)
    }

    // 停用期间只能从重新登录入口更正凭据。无需读取旧密文，也不允许修改状态或其他资料。
    pub(in crate::gpt) fn repair_login(
        path: &Path,
        id: &str,
        password: String,
        mfa: String,
    ) -> R<()> {
        let password = Zeroizing::new(password);
        let mfa = Zeroizing::new(mfa);
        let mfa = mfa.trim();
        if password.len() > 4096 || mfa.len() > 2048 || (password.is_empty() && mfa.is_empty()) {
            return Err("请核对需要更正的登录资料".into());
        }
        let seal = |field, value: &str| {
            (!value.is_empty())
                .then(|| super::protect(id, field, value.as_bytes()))
                .transpose()
        };
        let password = seal("password", &password)?;
        let mfa = seal("mfa", mfa)?;
        let mut conn = open(path, OpenMode::UpdateExisting)?.ok_or(NOT_FOUND)?;
        let txn = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        let write = start(Stage::Write);
        let readable = txn.query_row(
            "UPDATE accounts SET password=coalesce(?2,password),mfa=coalesce(?3,mfa),revision=revision+1
             WHERE id=?1 AND state IN ('retired','officialDisabled') AND (has_password OR ?2 IS NOT NULL)
                 AND (has_mfa OR ?3 IS NOT NULL) RETURNING email,note,method,sms,payment,
                 login_error,token_error,trial_error,official_reason,plan,plan_source,plan_error",
            rusqlite::params![id,password,mfa], record::readable_details,
        ).optional().map_err(sql_error)?.ok_or("请刷新账号并核对登录密码和 2FA 密钥")?;
        if !readable {
            return Err(ISOLATED.into());
        }
        drop(write);
        commit_local(txn)
    }

    pub(super) fn save_details(conn: &mut Connection, form: Form) -> R<Value> {
        let email = form.checked_email()?;
        let id = form.id.as_deref().ok_or(INVALID)?;
        let txn = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        let mut result = {
            let _stage = start(Stage::ReadForEdit);
            txn.query_row(
                "SELECT * FROM account_list WHERE id=?1",
                [id],
                record::summary,
            )
            .optional()
            .map_err(sql_error)?
            .ok_or("账号不存在，请刷新")?
        };
        let Row::Normal { info, .. } = &mut result else {
            return Err(ISOLATED.into());
        };
        info.status.ensure_editable()?;
        if info.email != email {
            return Err("编辑账号时不能修改邮箱".into());
        }
        let changed = form.apply_details(info);
        if changed {
            let write = start(Stage::Write);
            let affected = txn
                .execute(
                    "UPDATE accounts SET note=?2, note_key=?3, method=?4, sms=?5, payment=?6
                     WHERE id=?1",
                    [
                        &info.id,
                        &info.note,
                        &info.note.to_lowercase(),
                        &info.method,
                        &info.sms,
                        &info.payment,
                    ],
                )
                .map_err(sql_error)?;
            if affected != 1 {
                return Err(WRITE.into());
            }
            drop(write);
            commit_local(txn)?;
        }
        serde_json::to_value(result).map_err(|_| WRITE.into())
    }

    #[cfg(test)]
    pub(in crate::gpt) fn one(path: &Path, id: &str) -> R<Account> {
        let conn = open(path, OpenMode::ReadOnly)?.ok_or(NOT_FOUND)?;
        Self::lookup(&conn, id)
    }

    pub(in crate::gpt) fn reveal(path: &Path, id: &str, field: &str) -> R<String> {
        let conn = open(path, OpenMode::ReadOnly)?.ok_or(NOT_FOUND)?;
        let (account, ..) = Self::local_action(&conn, id, field, false)?;
        account.reveal(field)
    }

    pub(super) fn encrypted_copy_field(path: &Path, id: &str, field: &str) -> R<String> {
        let conn = open(path, OpenMode::ReadOnly)?.ok_or(NOT_FOUND)?;
        let (account, ..) = Self::local_action(&conn, id, field, true)?;
        let encrypted = match field {
            "password" => account.password,
            "mfa" => account.mfa,
            _ => return Err("该字段不可复制".into()),
        };
        if encrypted.is_empty() {
            return Err("尚未设置".into());
        }
        Ok(encrypted)
    }

    pub(super) fn local_action(
        conn: &Connection,
        id: &str,
        field: &str,
        for_copy: bool,
    ) -> R<(Account, bool, bool)> {
        let item = conn
            .query_row(
                ACTION_BY_ID,
                rusqlite::params![id, field, for_copy],
                |row| Ok((record(row)?, row.get("has_password")?, row.get("has_mfa")?)),
            )
            .optional()
            .map_err(sql_error)?
            .ok_or(NOT_FOUND)?;
        if item.0.issue.is_some() {
            return Err(ISOLATED.into());
        }
        Ok(item)
    }

    // 仅手动刷新时逐一复核本进程已隔离的编号。失败或记录仍损坏时保持只读。
    pub(in crate::gpt::model) fn recheck_isolated(
        path: &Path,
        ids: &mut std::collections::BTreeSet<String>,
    ) -> R<()> {
        let conn = open(path, OpenMode::ReadOnly)?.ok_or(NOT_FOUND)?;
        let mut stmt = conn.prepare(RECORD_BY_ID).map_err(sql_error)?;
        let columns = record::SummaryColumns::bind(&stmt).map_err(sql_error)?;
        ids.retain(|id| {
            !stmt
                .query_row([id], |r| columns.record(r))
                .is_ok_and(|a| a.issue.is_none() && a.verify_secrets().is_ok())
        });
        Ok(())
    }

    fn lookup(conn: &Connection, id: &str) -> R<Account> {
        let item = conn
            .query_row(RECORD_BY_ID, [id], record)
            .optional()
            .map_err(sql_error)?
            .ok_or(NOT_FOUND)?;
        if item.issue.is_some() {
            return Err(ISOLATED.into());
        }
        Ok(item)
    }

    // 沿用单行完整性校验和状态规则。停用只写两个字段，保留授权、凭据和历史。
    pub(in crate::gpt) fn retire(path: &Path, id: &str, retired: bool) -> R<Value> {
        let mut conn = open(path, OpenMode::UpdateExisting)?.ok_or(NOT_FOUND)?;
        let txn = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        let (mut account, has_password, has_mfa) = {
            let _stage = start(Stage::ReadForEdit);
            Self::local_action(&txn, id, "", false)?
        };
        account.set_retired(retired)?;
        {
            let _stage = start(Stage::Write);
            let changed = txn
                .execute(
                    "UPDATE accounts SET status='retired', revision=?2
                     WHERE id=?1 AND state IN ('pending','available')",
                    rusqlite::params![id, account.revision],
                )
                .map_err(sql_error)?;
            if changed != 1 {
                return Err(super::STALE_TASK.into());
            }
        }
        commit_local(txn)?;
        Ok(serde_json::json!(Row::Normal {
            info: &account.info,
            has_password,
            has_mfa,
            has_session: account.has_session
        }))
    }

    pub(in crate::gpt) fn change<T>(
        path: &Path,
        id: Option<&str>,
        edit: impl FnOnce(&mut Self) -> R<T>,
    ) -> R<T> {
        let mut conn = open(path, OpenMode::CreateIfMissing)?.ok_or(WRITE)?;
        let txn = conn
            .transaction_with_behavior(TransactionBehavior::Immediate)
            .map_err(sql_error)?;
        let mut db = Self::default();
        if let Some(id) = id {
            let _stage = start(Stage::ReadForEdit);
            db.accounts.push(Self::lookup(&txn, id)?);
        }
        let result = {
            let _stage = start(Stage::Edit);
            edit(&mut db)?
        };
        let [item] = db.accounts.as_slice() else {
            return Err(INVALID.into());
        };
        if id.is_some_and(|id| item.info.id != id) {
            return Err(INVALID.into());
        }
        {
            let _stage = start(Stage::Write);
            write(&txn, item, id.is_some())?;
        }
        commit_local(txn)?;
        Ok(result)
    }
}

#[test]
fn paging_uses_a_smaller_private_cache_without_changing_write_connections() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("accounts.sqlite3");
    let cache = |db: &Connection| {
        assert_eq!(
            db.pragma_query_value(None, "trusted_schema", |r| r.get::<_, i32>(0))
                .unwrap(),
            0
        );
        db.pragma_query_value(None, "cache_size", |r| r.get::<_, i32>(0))
            .unwrap()
    };
    assert!(open(&path, OpenMode::Page { read_only: true })
        .unwrap()
        .is_none());
    let page = open(&path, OpenMode::Page { read_only: false })
        .unwrap()
        .unwrap();
    assert_eq!(cache(&page), -256);
    let readonly_page = open(&path, OpenMode::Page { read_only: true })
        .unwrap()
        .unwrap();
    assert_eq!(cache(&readonly_page), -256);
    assert!(readonly_page
        .is_readonly(rusqlite::DatabaseName::Main)
        .unwrap());
    let write = open(&path, OpenMode::UpdateExisting).unwrap().unwrap();
    assert_eq!(cache(&write), -2048);
    assert_eq!(cache(&page), -256);
}

#[test]
fn record_by_id_never_scans_the_account_table() {
    use rusqlite::StatementStatus;
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(SCHEMA).unwrap();
    conn.execute_batch(
        "WITH RECURSIVE ids(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM ids WHERE i<2000)
         INSERT INTO accounts(id,email,note_key) SELECT i, i || '@example.test','' FROM ids;",
    )
    .unwrap();
    let mut stmt = conn.prepare(RECORD_BY_ID).unwrap();
    for id in ["2000", "1", "997"] {
        assert_eq!(stmt.query_row([id], record).unwrap().info.id, id);
    }
    assert!(stmt
        .query_row(["missing"], record)
        .optional()
        .unwrap()
        .is_none());
    assert_eq!(stmt.get_status(StatementStatus::FullscanStep), 0);
    let mut copy = conn.prepare(ACTION_BY_ID).unwrap();
    let selected = copy
        .query_row(rusqlite::params!["997", "mfa", true], record)
        .unwrap();
    assert_eq!(selected.info.id, "997");
    assert_eq!(copy.get_status(StatementStatus::FullscanStep), 0);
}
