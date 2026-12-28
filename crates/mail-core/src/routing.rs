//! 整组收件关系。账户负责管理，目标负责收件，两端的授权和进度始终独立。
use crate::{jobs, now, storage, Mailbox, Result};
use rusqlite::{params, Connection, OptionalExtension, Row};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{path::Path, sync::Arc};

fn verify_backup(path: &Path, version: i64) -> Result<()> {
    let copy = Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    if copy.query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))? != version
        || copy.query_row("PRAGMA quick_check", [], |r| r.get::<_, String>(0))? != "ok"
    {
        return Err("邮箱备份校验失败，升级已停止".into());
    }
    Ok(())
}

fn backup_path(path: &Path) -> Result<std::path::PathBuf> {
    // 已持有本机单写锁。按原文件和未归并日志标识快照，升级回滚后可复用已验证的备份。
    use std::io::{ErrorKind, Read};
    let mut hash = Sha256::new();
    let mut buffer = vec![0; 128 * 1024];
    for (i, file) in [path.to_owned(), path.with_extension("sqlite3-wal")]
        .iter()
        .enumerate()
    {
        let mut input = match std::fs::File::open(file) {
            Ok(input) => input,
            Err(e) if i == 1 && e.kind() == ErrorKind::NotFound => continue,
            Err(_) => return Err("无法读取升级前邮箱库".into()),
        };
        let len = input.metadata().map_err(|_| "无法读取邮箱库大小")?.len();
        if len == 0 {
            continue;
        }
        hash.update(len.to_le_bytes());
        loop {
            let n = input
                .read(&mut buffer)
                .map_err(|_| "无法校验升级前邮箱库")?;
            if n == 0 {
                break;
            }
            hash.update(&buffer[..n]);
        }
    }
    Ok(path.with_file_name(format!(
        "mail.before-v{}-{}.sqlite3",
        storage::SCHEMA_VERSION,
        hex::encode(hash.finalize())
    )))
}

pub fn backup(db: &Connection, version: i64) -> Result<()> {
    let Some(path) = db.path().filter(|s| !s.is_empty()) else {
        return Ok(());
    };
    let file = backup_path(Path::new(path))?;
    if file.exists() {
        return verify_backup(&file, version);
    }
    let parent = file.parent().ok_or("无法确定邮箱备份目录")?;
    let bytes = db.query_row(
        "SELECT page_count*page_size FROM pragma_page_count,pragma_page_size",
        [],
        |r| r.get::<_, u64>(0),
    )?;
    if fs2::available_space(parent).is_ok_and(|space| space < bytes) {
        return Err("邮箱升级备份空间不足".into());
    }
    // VACUUM INTO 获得包含 WAL 中已提交事务的一致快照，禁止复制正在使用的主库文件。
    let temp = parent.join(format!("mail-upgrade-{}.tmp", crate::id()));
    let result = (|| -> Result<()> {
        let output = temp.to_str().ok_or("无法写入邮箱备份路径")?;
        db.execute("VACUUM INTO ?1", [output])?;
        verify_backup(&temp, version)?;
        std::fs::rename(&temp, &file).map_err(|_| "无法保存邮箱备份")?;
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temp);
    }
    result
}

pub fn receiver(db: &Connection, alias: &str) -> Result<String> {
    db.prepare_cached(
        "SELECT CASE WHEN a.id=a.account_id THEN a.id ELSE r.target_id END
     FROM mail_alias a JOIN mail_address d ON a.id=d.id JOIN mail_address p ON p.id=a.account_id
     JOIN mail_receive_route r ON r.source_id=a.account_id AND r.active=1
     WHERE a.id=? AND d.state='ACTIVE' AND d.deleted_at=0 AND p.state='ACTIVE' AND p.deleted_at=0",
    )?
    .query_row([alias], |r| r.get(0))
    .optional()?
    .ok_or_else(|| "请先选择已启用的隐私邮箱".into())
}
pub fn epoch(db: &Connection) -> rusqlite::Result<i64> {
    db.prepare_cached("SELECT revision FROM mail_route_epoch WHERE id=1")?
        .query_row([], |r| r.get(0))
}
const TASK: &str =
    "SELECT r.route_id,r.source_id,r.target_id,t.state,t.checked,t.moved,t.merged,t.kept,
 t.ambiguous,t.missing,t.skipped,r.created_at,t.updated_at,t.error,r.address_count
 FROM mail_rearchive_task t JOIN mail_receive_route r USING(route_id)";
fn task(r: &Row<'_>) -> rusqlite::Result<Value> {
    let n = |i: usize| r.get::<_, i64>(i);
    let s = |i: usize| r.get::<_, String>(i);
    Ok(
        json!({"id":n(0)?,"sourceId":s(1)?,"targetId":s(2)?,"state":s(3)?,
        "checked":n(4)?,"moved":n(5)?,"merged":n(6)?,"kept":n(7)?,"ambiguous":n(8)?,
        "missing":n(9)?,"skipped":n(10)?,"createdAt":n(11)?,"updatedAt":n(12)?,"error":s(13)?,"count":n(14)?}),
    )
}
pub fn status(db: &Connection, request: Option<&str>, route: Option<i64>) -> Result<Value> {
    let sql = match (request, route) {
        (Some(req), None) if !req.is_empty() => " WHERE r.request_id=?",
        (None, Some(_)) => " WHERE r.route_id=?",
        _ => return Err("请选择一项转移记录".into()),
    };
    let mut q = db.prepare_cached(&format!("{TASK}{sql}"))?;
    let mut result = if let Some(key) = request {
        q.query_row([key], task)?
    } else {
        q.query_row([route], task)?
    };
    result["currentTargetId"] = db
        .prepare_cached("SELECT target_id FROM mail_receive_route WHERE active=1 AND source_id=?")?
        .query_row([result["sourceId"].as_str()], |r| r.get::<_, String>(0))?
        .into();
    Ok(result)
}
pub fn snapshot(db: &Connection, data: &mut Value) -> Result<()> {
    let mut current = db.prepare_cached(
        "SELECT source_id,target_id,route_id FROM mail_receive_route WHERE active=1",
    )?;
    let mut map = current
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                (r.get::<_, String>(1)?, r.get::<_, i64>(2)?),
            ))
        })?
        .collect::<rusqlite::Result<std::collections::HashMap<_, _>>>()?;
    // 仅返回曾经收过本组的其他目标，避免对每个隐私地址重复传输账户列表。
    let mut prior = std::collections::HashMap::<String, Vec<String>>::new();
    let mut history = db.prepare_cached(
        "SELECT DISTINCT source_id,target_id FROM mail_receive_route
         WHERE active=0 ORDER BY source_id,target_id",
    )?;
    let mut rows = history.query([])?;
    while let Some(r) = rows.next()? {
        let source: String = r.get(0)?;
        let target: String = r.get(1)?;
        if map.get(&source).is_some_and(|(to, _)| *to != target) {
            prior.entry(source).or_default().push(target);
        }
    }
    let mut version = 0;
    if let Some(accounts) = data["accounts"].as_array_mut() {
        for account in accounts {
            let id = account["id"].as_str().unwrap_or_default();
            if let Some((to, key)) = map.remove(id) {
                if let Some(previous) = prior.remove(id) {
                    account["previousReceiverIds"] = json!(previous);
                }
                account["receiveAccountId"] = to.into();
                account["routeId"] = key.into();
                version = version.max(key);
            }
        }
    }
    data["routeVersion"] = version.into();
    let tasks=db.prepare_cached(&format!("{TASK} WHERE r.active=1 OR r.route_id IN (SELECT route_id FROM mail_rearchive_task ORDER BY route_id DESC LIMIT 50) ORDER BY r.route_id DESC"))?
        .query_map([],task)?.collect::<rusqlite::Result<Vec<_>>>()?;
    data["rearchiveTasks"] = Value::Array(tasks);
    Ok(())
}

fn receive_count(db: &Connection, key: &str) -> Result<i64> {
    Ok(db.prepare_cached("SELECT 1+count(*) FROM mail_receive_route r JOIN mail_alias a ON a.account_id=r.source_id
          JOIN mail_address d ON d.id=a.id WHERE r.active=1 AND r.target_id=? AND a.id<>a.account_id AND d.deleted_at=0")?
        .query_row([key],|r|r.get(0))?)
}

pub fn preview(db: &Connection, source: &str, target: &str) -> Result<Value> {
    let tx = db.unchecked_transaction()?;
    let data = inspect(&tx, source, target)?;
    tx.commit()?;
    Ok(data)
}
fn inspect(db: &Connection, source: &str, target: &str) -> Result<Value> {
    let (prior, version): (String, i64) = db.query_row(
        "SELECT target_id,route_id FROM mail_receive_route WHERE source_id=? AND active=1",
        [source],
        |r| Ok((r.get(0)?, r.get(1)?)),
    )?;
    let count:i64=db.query_row("SELECT count(*) FROM mail_alias a JOIN mail_address d ON a.id=d.id WHERE a.account_id=? AND a.id<>a.account_id AND d.deleted_at=0",[source],|r|r.get(0))?;
    let old = receive_count(db, &prior)?;
    let new = receive_count(db, target)?;
    let mut stamp = Sha256::new();
    let eligibility = (|| -> Result<()> {
        storage::active(db, source)?;
        if count == 0 && target != source {
            return Err("该主邮箱没有可转移的隐私地址".into());
        }
        if prior == target {
            return Err("已由该主邮箱收件".into());
        }
        for key in [source, prior.as_str(), target] {
            storage::ensure_idle(db, key)?;
            let revision: i64 =
                db.query_row("SELECT revision FROM mail_address WHERE id=?", [key], |r| {
                    r.get(0)
                })?;
            stamp.update(revision.to_le_bytes());
        }
        // 空组只解除外部收件关联，不会远程收件或重分历史。
        if count == 0 {
            return Ok(());
        }
        jobs::ready(db, target, "IMAP")?;
        crate::receive::check_route_target(db, target)?;
        let cursor: (i64, i64, i64) = db.query_row(
            "SELECT c.uid_validity,c.initialized_at,im.updated_at FROM mail_account a
          JOIN mail_cursor c ON c.account_id=a.id AND a.folder=c.folder
          JOIN mail_auth im ON im.account_id=a.id AND im.channel='IMAP' WHERE a.id=?",
            [target],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        stamp.update(format!("{cursor:?}"));
        Ok(())
    })();
    let blocked = eligibility.err().map(|e| e.to_string()).unwrap_or_default();
    stamp.update(
        json!([
            source,
            target,
            version,
            count,
            old,
            new,
            epoch(db)?,
            blocked
        ])
        .to_string(),
    );
    Ok(
        json!({"sourceId":source,"previousId":prior,"targetId":target,"count":count,"routeId":version,
      "previousCount":old,"targetCount":new,"blocked":blocked,"token":hex::encode(stamp.finalize())}),
    )
}
impl Mailbox {
    pub fn apply_receive_route(
        self: &Arc<Self>,
        source: &str,
        target: &str,
        token: &str,
        request: &str,
    ) -> Result<Value> {
        if request.trim().is_empty() || request.len() > 128 {
            return Err("缺少有效的转移请求编号".into());
        }
        let result = {
            let mut db = self.db()?;
            let tx = db.transaction()?;
            if tx
                .prepare_cached("SELECT 1 FROM mail_receive_route WHERE request_id=?")?
                .exists([request])?
            {
                let saved = status(&tx, Some(request), None)?;
                if saved["sourceId"] != source || saved["targetId"] != target {
                    return Err("请求编号已使用，请重新预览".into());
                }
                return Ok(saved);
            }
            let data = inspect(&tx, source, target)?;
            if let Some(reason) = data["blocked"].as_str().filter(|s| !s.is_empty()) {
                return Err(reason.into());
            }
            if data["token"] != token {
                return Err("收件关系或地址已变化，请重新预览".into());
            }
            let old = data["routeId"].as_i64().ok_or("收件关系已变化")?;
            let t = now();
            tx.execute("UPDATE mail_rearchive_task SET state='SUPERSEDED',updated_at=? WHERE route_id=? AND state<>'DONE'",params![t,old])?;
            tx.execute(
                "UPDATE mail_receive_route SET active=0 WHERE route_id=?",
                [old],
            )?;
            tx.execute("INSERT INTO mail_receive_route(source_id,target_id,previous_id,request_id,address_count,created_at) VALUES(?,?,?,?,?,?)",
                params![source,target,old,request,data["count"].as_i64(),t])?;
            let route = tx.last_insert_rowid();
            tx.execute(
                "INSERT INTO mail_rearchive_task(route_id,state,updated_at) VALUES(?,?,?)",
                params![
                    route,
                    if data["count"] == 0 {
                        "DONE"
                    } else {
                        "PENDING"
                    },
                    t
                ],
            )?;
            tx.execute("UPDATE mail_route_epoch SET revision=revision+1", [])?;
            let result = status(&tx, None, Some(route))?;
            tx.commit()?;
            result
        };
        (self.notify)(
            json!({"kind":"RECEIVE_ROUTE","accountId":source,"targetId":target,"routeId":result["id"]}),
        );
        if result["state"] == "PENDING" {
            self.start_rearchive();
        }
        Ok(result)
    }
    pub fn resume_rearchive(self: &Arc<Self>, route: i64) -> Result<Value> {
        let result = {
            let db = self.db()?;
            if db.execute("UPDATE mail_rearchive_task SET state='PENDING',error='',updated_at=? WHERE route_id=? AND state='FAILED'
             AND route_id IN (SELECT route_id FROM mail_receive_route WHERE active=1)",params![now(),route])?!=1{
                return Err("整理任务状态已变化，请刷新".into())
            }
            status(&db, None, Some(route))?
        };
        self.start_rearchive();
        Ok(result)
    }
}
