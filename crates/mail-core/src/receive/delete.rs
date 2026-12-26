use super::{pop, vault, Result};
use crate::{now, storage, Mailbox};
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashSet;

#[derive(Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Removal {
    id: String,
    revision: i64,
    messages: u64,
    with_attachments: u64,
    stamp: String,
}

fn validate<'a>(ids: impl Iterator<Item = &'a str>) -> Result<()> {
    let mut seen = HashSet::new();
    for id in ids {
        if id.is_empty() || id.len() > 128 || !seen.insert(id) || seen.len() > 500 {
            return Err("请选择不重复的隐私地址，每批最多 500 个".into());
        }
    }
    if seen.is_empty() {
        return Err("请先选择隐私地址".into());
    }
    Ok(())
}

fn eligible(db: &Connection, id: &str, revision: i64) -> Result<()> {
    let owner: String = db
        .prepare_cached(
            "SELECT a.account_id FROM mail_alias a JOIN mail_address d ON d.id=a.id
        JOIN mail_address p ON p.id=a.account_id WHERE a.id=?1 AND d.revision=?2
        AND a.id<>a.account_id AND d.kind='ALIAS' AND d.deleted_at=0 AND p.deleted_at=0",
        )?
        .query_row(params![id, revision], |r| r.get(0))
        .optional()?
        .ok_or("地址已变化或为受保护的直收地址，请刷新列表")?;
    storage::ensure_idle(db, &owner)?;
    // 当前和曾经收取过该地址的账户都可能正在归档，不能只检查管理账户。
    if db.prepare_cached(
        "SELECT 1 FROM mail_alias a JOIN mail_receive_route r ON r.source_id=a.account_id
         JOIN mail_job j ON j.account_id=r.target_id AND j.kind='RECEIVE' AND j.state IN ('RUNNING','QUEUED')
         WHERE a.id=? AND a.first_route_id<=r.route_id")?.exists([id])? {
        return Err("关联主邮箱正在收件，请完成或停止任务后再移除".into());
    }
    Ok(())
}

// 仅流式读取轻量标识，不解密附件。总数相同但邮件被替换时也需要重新确认。
fn summary(db: &Connection, id: &str, revision: i64) -> Result<Removal> {
    let mut stmt=db.prepare_cached("SELECT id,uid,has_attachment,merged_into IS NULL FROM mail_message WHERE display_alias_id=? ORDER BY received_at DESC,id DESC")?;
    let mut rows = stmt.query([id])?;
    let (mut messages, mut with_attachments) = (0, 0);
    let mut hash = Sha256::new();
    hash.update(id.as_bytes());
    hash.update(revision.to_le_bytes());
    while let Some(r) = rows.next()? {
        let key = r
            .get_ref(0)?
            .as_str()
            .map_err(|_| "邮件标识无效")?
            .as_bytes();
        let attached = r.get::<_, bool>(2)?;
        hash.update((key.len() as u64).to_le_bytes());
        hash.update(key);
        hash.update(r.get::<_, i64>(1)?.to_le_bytes());
        hash.update([attached as u8]);
        if r.get::<_, bool>(3)? {
            messages += 1;
            with_attachments += u64::from(attached);
        }
    }
    Ok(Removal {
        id: id.into(),
        revision,
        messages,
        with_attachments,
        stamp: format!("{:x}", hash.finalize()),
    })
}

pub(crate) fn preview(db: &Connection, items: &[storage::Edit]) -> Result<Value> {
    validate(items.iter().map(|e| e.id.as_str()))?;
    let tx = db.unchecked_transaction()?;
    let mut rows = Vec::with_capacity(items.len());
    for edit in items {
        eligible(&tx, &edit.id, edit.revision)?;
        rows.push(summary(&tx, &edit.id, edit.revision)?);
    }
    tx.commit()?;
    Ok(json!({"items":rows}))
}

pub(crate) fn remove(mail: &Mailbox, items: &[Removal]) -> Result<Value> {
    validate(items.iter().map(|e| e.id.as_str()))?;
    let mut results = Vec::with_capacity(items.len());
    for item in items {
        let result = purge(&mut *mail.db()?, item);
        results.push(match result {
            Ok(()) => json!({"id":item.id,"state":"OK","message":"已移除隐私地址并清除本地邮件"}),
            Err(e) => json!({"id":item.id,"state":"FAILED","message":e.to_string()}),
        });
    }
    Ok(json!({"results":results}))
}

fn purge(db: &mut Connection, item: &Removal) -> Result<()> {
    let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let alias = &item.id;
    eligible(&tx, alias, item.revision)?;
    if summary(&tx, alias, item.revision)? != *item {
        return Err("邮件已变化，请重新核对后再移除".into());
    }
    {
        // 新邮件可直接批量复制去重标识，只有旧版原件需要逐封补算。
        tx.execute(
            "INSERT INTO mail_qq_seen(account_id,folder,uid_validity,alias_id,uid,uidl,fingerprint,archive_alias_id)
            SELECT account_id,folder,uid_validity,alias_id,CASE WHEN uid>0 THEN uid END,qq_uidl,
                CASE WHEN uid<0 OR qq_uidl IS NULL THEN qq_key END,archive_alias_id
            FROM mail_message WHERE display_alias_id=? AND account_id IN(SELECT id FROM mail_account WHERE imap_host='imap.qq.com') AND folder='INBOX' COLLATE NOCASE
            AND (qq_uidl IS NOT NULL OR qq_key IS NOT NULL)",
            [alias],
        )?;
        let mut legacy=tx.prepare_cached("SELECT m.id FROM mail_message m JOIN mail_content c ON c.message_id=m.id
          WHERE m.display_alias_id=? AND m.account_id IN(SELECT id FROM mail_account WHERE imap_host='imap.qq.com') AND m.qq_key IS NULL AND m.qq_uidl IS NULL AND m.folder='INBOX' COLLATE NOCASE")?;
        let mut rows = legacy.query([alias])?;
        while let Some(row) = rows.next()? {
            remember_qq(&tx, alias, &row.get::<_, String>(0)?)?;
        }
    }
    tx.execute("DELETE FROM mail_content WHERE message_id IN (SELECT id FROM mail_message WHERE display_alias_id=?)",[alias])?;
    tx.execute("DELETE FROM mail_message WHERE display_alias_id=?", [alias])?;
    if tx.execute("UPDATE mail_address SET deleted_at=?1,updated_at=?1,revision=revision+1 WHERE id=?2 AND revision=?3 AND kind='ALIAS' AND deleted_at=0",params![now(),alias,item.revision])?!=1 {
        return Err("地址已变化，未删除任何邮件".into());
    }
    tx.commit()?;
    Ok(())
}

/// 仅删除明确选中的本地记录。整批校验与删除在同一写事务，和收件归档串行提交。
pub(crate) fn delete_messages(db: &mut Connection, alias: &str, ids: &[String]) -> Result<Value> {
    if ids.is_empty()
        || ids.len() > 100
        || ids.iter().any(|s| s.is_empty() || s.len() > 128)
        || ids.iter().collect::<HashSet<_>>().len() != ids.len()
    {
        return Err("请选择当前页的邮件，每次最多删除 100 封".into());
    }
    let tx = db.transaction()?;
    if !tx.prepare_cached("SELECT 1 FROM mail_alias f JOIN mail_address d ON d.id=f.id JOIN mail_address p ON p.id=f.account_id
         WHERE f.id=? AND d.deleted_at=0 AND p.deleted_at=0")?.exists([alias])? {
        return Err("该邮箱地址已移除".into())
    }
    for id in ids {
        // 只允许按可见主记录删除。每份投递都用自己的实际账户处理 QQ 防重标记。
        if !tx.prepare_cached("SELECT 1 FROM mail_message WHERE id=? AND display_alias_id=? AND merged_into IS NULL")?.exists(params![id,alias])?{
            return Err("邮件已变化，请刷新列表后重新选择".into());
        }
        {
            let mut deliveries=tx.prepare_cached("SELECT m.id FROM mail_message m JOIN mail_account a ON a.id=m.account_id
                WHERE (m.id=?1 OR m.merged_into=?1) AND m.display_alias_id=?2 AND a.imap_host='imap.qq.com'")?;
            let mut rows = deliveries.query(params![id, alias])?;
            while let Some(row) = rows.next()? {
                remember_qq(&tx, alias, &row.get::<_, String>(0)?)?;
            }
        }
        tx.prepare_cached(
            "DELETE FROM mail_content WHERE message_id IN
            (SELECT id FROM mail_message WHERE (id=?1 OR merged_into=?1) AND display_alias_id=?2)",
        )?
        .execute(params![id, alias])?;
        tx.prepare_cached(
            "DELETE FROM mail_message WHERE (id=?1 OR merged_into=?1) AND display_alias_id=?2",
        )?
        .execute(params![id, alias])?;
    }
    tx.commit()?;
    Ok(json!({"deleted":ids.len()}))
}

fn remember_qq(tx: &Connection, alias: &str, id: &str) -> Result<()> {
    // 旧版 IMAP 原件没有配对摘要，仅在删除此信时补算，绝不保存原件或发件人。
    let legacy = tx.prepare_cached(
                "SELECT c.protected_mime FROM mail_message m JOIN mail_content c ON c.message_id=m.id
                 WHERE m.id=? AND m.display_alias_id=? AND m.qq_key IS NULL AND m.qq_uidl IS NULL AND m.folder='INBOX' COLLATE NOCASE")?
                .query_row(params![id,alias],|r|r.get::<_,Vec<u8>>(0)).optional()?;
    let key = legacy
        .and_then(|blob| vault::open(&blob, id).ok())
        .map(|raw| pop::fingerprint(&raw));
    tx.prepare_cached(
                "INSERT INTO mail_qq_seen(account_id,folder,uid_validity,alias_id,uid,uidl,fingerprint,archive_alias_id)
                 SELECT account_id,folder,uid_validity,alias_id,CASE WHEN uid>0 THEN uid END,qq_uidl,
                    CASE WHEN uid<0 OR qq_uidl IS NULL THEN coalesce(qq_key,?3) END,archive_alias_id
                 FROM mail_message WHERE id=?1 AND display_alias_id=?2 AND folder='INBOX' COLLATE NOCASE
                    AND (qq_uidl IS NOT NULL OR qq_key IS NOT NULL OR ?3 IS NOT NULL)"
            )?.execute(params![id,alias,key])?;
    Ok(())
}
