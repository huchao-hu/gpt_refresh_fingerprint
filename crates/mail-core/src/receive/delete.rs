use super::{pop, vault, Result};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use std::collections::HashSet;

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
    let qq: bool = tx.query_row(
        "SELECT a.imap_host='imap.qq.com' FROM mail_alias f JOIN mail_account a ON a.id=f.account_id
         JOIN mail_address d ON d.id=f.id JOIN mail_address p ON p.id=a.id
         WHERE f.id=? AND d.deleted_at=0 AND p.deleted_at=0", [alias], |r|r.get(0))?;
    for id in ids {
        if qq {
            // 旧版 IMAP 原件没有配对摘要，仅在删除此信时补算，绝不保存原件或发件人。
            let legacy = tx.prepare_cached(
                "SELECT c.protected_mime FROM mail_message m JOIN mail_content c ON c.message_id=m.id
                 WHERE m.id=? AND m.alias_id=? AND m.qq_key IS NULL AND m.qq_uidl IS NULL AND m.folder='INBOX' COLLATE NOCASE")?
                .query_row(params![id,alias],|r|r.get::<_,Vec<u8>>(0)).optional()?;
            let key = legacy
                .and_then(|blob| vault::open(&blob, id).ok())
                .map(|raw| pop::fingerprint(&raw));
            tx.prepare_cached(
                "INSERT INTO mail_qq_seen(account_id,folder,uid_validity,alias_id,uid,uidl,fingerprint)
                 SELECT account_id,folder,uid_validity,alias_id,CASE WHEN uid>0 THEN uid END,qq_uidl,
                    CASE WHEN uid<0 OR qq_uidl IS NULL THEN coalesce(qq_key,?3) END
                 FROM mail_message WHERE id=?1 AND alias_id=?2 AND folder='INBOX' COLLATE NOCASE
                    AND (qq_uidl IS NOT NULL OR qq_key IS NOT NULL OR ?3 IS NOT NULL)"
            )?.execute(params![id,alias,key])?;
        }
        tx.prepare_cached(
            "DELETE FROM mail_content WHERE message_id=?1 AND EXISTS
            (SELECT 1 FROM mail_message WHERE id=?1 AND alias_id=?2)",
        )?
        .execute(params![id, alias])?;
        if tx
            .prepare_cached("DELETE FROM mail_message WHERE id=? AND alias_id=?")?
            .execute(params![id, alias])?
            != 1
        {
            return Err("邮件已变化，请刷新列表后重新选择".into());
        }
    }
    tx.commit()?;
    Ok(json!({"deleted":ids.len()}))
}
