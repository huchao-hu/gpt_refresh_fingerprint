use super::{id, imap, now, pop, vault, Result};
use rusqlite::{params, Connection, OptionalExtension, Transaction};

pub(super) struct Original {
    id: String,
    protected: Option<Vec<u8>>,
    key: Option<pop::Key>,
    digest: Option<pop::Key>,
}

impl Original {
    pub fn new() -> Self {
        Self {
            id: id(),
            protected: None,
            key: None,
            digest: None,
        }
    }

    pub fn protect(&mut self, raw: &[u8], qq: bool) -> Result<()> {
        self.key = qq.then(|| pop::fingerprint(raw));
        self.digest = Some(delivery_digest(raw));
        self.protected = Some(vault::seal(raw, &self.id)?);
        Ok(())
    }
}

// 只忽略明确属于传输路径的头字段。缺少任一原始身份字段时，必须整个原件相同。
pub(super) fn delivery_digest(raw: &[u8]) -> pop::Key {
    use sha2::{Digest, Sha256};
    let mut hash = Sha256::new();
    let mut seen = 0u8;
    let mut skip = false;
    let mut remaining = raw;
    while let Some(end) = remaining.iter().position(|b| *b == b'\n') {
        let (line, rest) = remaining.split_at(end + 1);
        remaining = rest;
        if line == b"\r\n" || line == b"\n" {
            if seen != 15 {
                break;
            }
            hash.update(line);
            // QQ 的 POP3 可能补行尾。只有四个身份字段齐全时才兼容此差异。
            let end = remaining
                .iter()
                .rposition(|b| !matches!(b, b'\n' | b'\r'))
                .map_or(0, |i| i + 1);
            hash.update(&remaining[..end]);
            return hash.finalize().into();
        }
        if !line[0].is_ascii_whitespace() {
            let Some(colon) = line.iter().position(|b| *b == b':') else {
                break;
            };
            let name = &line[..colon];
            skip = [
                b"received".as_slice(),
                b"return-path",
                b"delivered-to",
                b"x-original-to",
                b"x-envelope-to",
                b"envelope-to",
            ]
            .iter()
            .any(|field| name.eq_ignore_ascii_case(field));
            for (i, field) in [b"message-id".as_slice(), b"from", b"date", b"subject"]
                .iter()
                .enumerate()
            {
                if name.eq_ignore_ascii_case(field) && !line[colon + 1..].trim_ascii().is_empty() {
                    if seen & (1 << i) != 0 {
                        return Sha256::digest(raw).into();
                    }
                    seen |= 1 << i;
                }
            }
        }
        if !skip {
            hash.update(line)
        }
    }
    Sha256::digest(raw).into()
}

// v9 的原件没有跨账户摘要。只为同地址、同发件人和主题的旧投递补算。
// 逐封取出并在锁外解密，损坏的原件不作合并依据，也不阻塞新邮件。
pub(super) fn index_legacy(
    mailbox: &crate::Mailbox,
    alias: &str,
    account: &str,
    mail: &imap::Fetched,
) -> Result<()> {
    if alias == account {
        return Ok(());
    }
    let mut after = 0i64;
    loop {
        let candidate = mailbox.read(|db| {
            Ok(db.prepare_cached(
                "SELECT m.rowid,m.id,c.protected_mime FROM mail_message m INDEXED BY archive_identity
                 JOIN mail_content c ON c.message_id=m.id AND c.format_version=1
                 WHERE m.display_alias_id=? AND m.delivery_digest IS NULL AND m.merged_into IS NULL
                 AND m.rowid>? AND m.account_id<>? AND m.sender=? AND m.subject=?
                 AND m.content_state='COMPLETE' ORDER BY m.rowid LIMIT 1",
            )?.query_row(params![alias, after, account, mail.sender, mail.subject], |r| {
                Ok((r.get::<_,i64>(0)?, r.get::<_,String>(1)?, r.get::<_,Vec<u8>>(2)?))
            }).optional()?)
        })?;
        let Some((row, id, protected)) = candidate else {
            break;
        };
        after = row;
        if let Ok(raw) = vault::open(&protected, &id) {
            let digest = delivery_digest(&raw);
            mailbox.db()?.prepare_cached("UPDATE mail_message SET delivery_digest=?
                WHERE id=? AND display_alias_id=? AND delivery_digest IS NULL AND merged_into IS NULL")?
                .execute(params![digest,id,alias])?;
        }
    }
    Ok(())
}

// 同地址、跨实际账户、完整内容摘要相同，且候选唯一。第二份真实投递仍独立保存。
pub(super) fn counterpart(
    db: &Connection,
    alias: &str,
    account: &str,
    key: &pop::Key,
) -> Result<Option<String>> {
    let mut q = db.prepare_cached(
        "SELECT id,account_id FROM mail_message WHERE display_alias_id=?1
        AND delivery_digest=?2 AND merged_into IS NULL LIMIT 2",
    )?;
    let mut rows = q.query(params![alias, key])?;
    let Some(row) = rows.next()? else {
        return Ok(None);
    };
    let id = row.get::<_, String>(0)?;
    if row.get_ref(1)?.as_str().ok() == Some(account)
        || rows.next()?.is_some()
        || db
            .prepare_cached("SELECT 1 FROM mail_message WHERE merged_into=? AND account_id=?")?
            .exists(params![id, account])?
    {
        return Ok(None);
    }
    Ok(Some(id))
}

#[derive(Clone, Copy)]
pub(super) enum Source {
    Imap(u32),
    Pop(pop::Key),
}

pub(super) struct Archive<'a> {
    pub job_id: Option<&'a str>,
    pub account: &'a str,
    pub alias: &'a str,
    pub folder: &'a str,
    pub validity: u32,
    pub qq: bool,
}

impl Archive<'_> {
    pub fn known(&self, db: &Connection, uidl: &pop::Key) -> Result<bool> {
        let mut query = db.prepare_cached(
            "SELECT 1 FROM mail_message WHERE account_id=?1 AND folder=?2 AND uid_validity=?3 AND qq_uidl=?4
             UNION ALL SELECT 1 FROM mail_qq_seen WHERE account_id=?1 AND folder=?2 AND uid_validity=?3 AND uidl=?4",
        )?;
        Ok(query.exists(params![self.account, self.folder, self.validity, uidl])?)
    }

    // 同一个协议的两次投递必须保留。仅将对侧尚未配对、且原件一致的记录一对一关联。
    fn link(
        &self,
        tx: &Transaction<'_>,
        source: Source,
        key: &pop::Key,
        receipt: Option<i64>,
    ) -> Result<bool> {
        let (uid, uidl) = match source {
            Source::Imap(uid) => {
                let mut query = tx.prepare_cached(
                    "SELECT 1 FROM mail_message WHERE account_id=?1 AND folder=?2 AND uid_validity=?3 AND uid=?4
                     UNION ALL SELECT 1 FROM mail_qq_seen WHERE account_id=?1 AND folder=?2 AND uid_validity=?3 AND uid=?4",
                )?;
                if query.exists(params![self.account, self.folder, self.validity, uid])? {
                    return Ok(true);
                }
                (Some(uid), None)
            }
            Source::Pop(uidl) => {
                if self.known(tx, &uidl)? {
                    return Ok(true);
                }
                (None, Some(uidl))
            }
        };
        // 同一主邮箱的转发地址可能在两次投递之间才完成登记。按完整原件配对，
        // 保留先到一侧的地址和已读状态。先消耗已删除邮件的标识，防止重新出现。
        if tx.prepare_cached(
            "UPDATE mail_qq_seen SET uid=coalesce(?5,uid),uidl=coalesce(?6,uidl),fingerprint=NULL
             WHERE rowid=(SELECT rowid FROM mail_qq_seen WHERE account_id=?1 AND folder=?2
               AND uid_validity=?3 AND fingerprint=?4
               AND ((?5 IS NOT NULL AND uid IS NULL) OR (?6 IS NOT NULL AND uidl IS NULL))
               ORDER BY rowid LIMIT 1)"
        )?.execute(params![self.account,self.folder,self.validity,key,uid,uidl])? == 1 {
            return Ok(true);
        }
        let mut link = tx.prepare_cached(
            "UPDATE mail_message SET uid=coalesce(?5,uid),qq_uidl=coalesce(?6,qq_uidl),
                received_at=coalesce(?7,received_at)
            WHERE id=(SELECT id FROM mail_message WHERE account_id=?1 AND folder=?2 AND uid_validity=?3
                AND qq_key=?4 AND ((?5 IS NOT NULL AND uid<0) OR (?6 IS NOT NULL AND uid>0 AND qq_uidl IS NULL))
                ORDER BY rowid LIMIT 1)",
        )?;
        let changed = link.execute(params![
            self.account,
            self.folder,
            self.validity,
            key,
            uid,
            uidl,
            receipt
        ])?;
        Ok(changed == 1)
    }

    // 升级前的 IMAP 原件没有摘要。仅核对同地址、近期、大小相近的候选，避免全库解密。
    fn link_legacy(
        &self,
        tx: &Transaction<'_>,
        key: &pop::Key,
        uidl: &pop::Key,
        m: &imap::Fetched,
        receipt: Option<i64>,
    ) -> Result<bool> {
        const WINDOW_MS: i64 = 300_000;
        let mut find = tx.prepare_cached(
            "SELECT m.id,c.protected_mime FROM mail_message m INDEXED BY display_time
            JOIN mail_content c ON c.message_id=m.id
            WHERE m.display_alias_id=?1 AND m.account_id=?2 AND m.folder=?3 AND m.uid_validity=?4
            AND m.received_at BETWEEN ?5-?9 AND ?5+?9 AND m.qq_key IS NULL
            AND m.size_bytes BETWEEN ?6-4 AND ?6+4 AND m.subject=?7 AND m.sender=?8
            ORDER BY m.received_at DESC,m.id DESC LIMIT 4",
        )?;
        // 旧 IMAP 的 INTERNALDATE 可能接近发件时间。延迟超过 5 分钟时再按
        // POP3 原件的 Date 查一个小窗口，时间只用于找候选，仍须比对完整原件。
        let arrival = receipt.unwrap_or(m.received_at);
        let sent = m
            .sent_date
            .map(|d| d.to_timestamp() * 1000)
            .filter(|t| (arrival - t).abs() > WINDOW_MS);
        for center in std::iter::once(arrival).chain(sent) {
            let mut rows = find.query(params![
                self.alias,
                self.account,
                self.folder,
                self.validity,
                center,
                m.size,
                m.subject,
                m.sender,
                WINDOW_MS
            ])?;
            while let Some(row) = rows.next()? {
                let id: String = row.get(0)?;
                let protected: Vec<u8> = row.get(1)?;
                let raw = vault::open(&protected, &id)?;
                if pop::fingerprint(&raw) == *key {
                    tx.execute(
                        "UPDATE mail_message SET qq_uidl=?,qq_key=?,received_at=coalesce(?,received_at) WHERE id=?",
                        params![uidl, key, receipt, id],
                    )?;
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    pub fn store(
        &self,
        tx: &Transaction<'_>,
        source: Source,
        m: &imap::Fetched,
        original: Original,
    ) -> Result<Option<bool>> {
        // 同一封信无论哪个协议先到都按 QQ 投递时间排序，不改原件的 Date 或等待判定用的 INTERNALDATE。
        let receipt = m.qq_received.filter(|_| self.qq);
        if let Some(key) = &original.key {
            if self.link(tx, source, key, receipt)? {
                return Ok(None);
            }
            if let Source::Pop(uidl) = source {
                if self.link_legacy(tx, key, &uidl, m, receipt)? {
                    return Ok(None);
                }
            }
        }
        let (uid, uidl) = match source {
            Source::Imap(uid) => (i64::from(uid), None),
            Source::Pop(uidl) => {
                // IMAP UID 始终为正。负数只在本地临时占位，不能参与收件游标。
                let placeholder: i64 = tx
                    .prepare_cached(
                        "SELECT coalesce(min(uid),0)-1 FROM mail_message
                    WHERE account_id=? AND folder=? AND uid_validity=? AND uid<0",
                    )?
                    .query_row(params![self.account, self.folder, self.validity], |r| {
                        r.get(0)
                    })?;
                (placeholder, Some(uidl))
            }
        };
        let summary_date = m
            .sent_date
            .filter(|_| self.qq && m.content_state != "COMPLETE")
            .map(|d| d.to_rfc822());
        let cross = self.account != self.alias
            && !tx
                .prepare_cached("SELECT 1 FROM mail_alias WHERE account_id=? AND id=?")?
                .exists(params![self.account, self.alias])?;
        let duplicate = match &original.digest {
            Some(key) if self.account != self.alias => {
                counterpart(tx, self.alias, self.account, key)?
            }
            _ => None,
        };
        let mut insert = tx.prepare_cached(
            "INSERT INTO mail_message(id,account_id,alias_id,folder,uid_validity,uid,sender,subject,
            received_at,size_bytes,has_attachment,content_state,created_at,updated_at,qq_key,qq_uidl,summary_date,
            archive_alias_id,merged_into,delivery_digest,ingest_route_id,receipt_login,receive_job_id)
            VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?13,?14,?15,?16,?17,?18,?19,
              (SELECT max(route_id) FROM mail_receive_route),(SELECT trim(imap_login) FROM mail_account WHERE id=?2),?20)
            ON CONFLICT(account_id,folder,uid_validity,uid) DO NOTHING RETURNING gpt_related",
        )?;
        let stored = insert
            .query_row(
                params![
                    original.id,
                    self.account,
                    if cross { self.account } else { self.alias },
                    self.folder,
                    self.validity,
                    uid,
                    m.sender,
                    m.subject,
                    receipt.unwrap_or(m.received_at),
                    m.size,
                    m.has_attachment,
                    m.content_state,
                    now(),
                    original.key,
                    uidl,
                    summary_date,
                    cross.then_some(self.alias),
                    duplicate,
                    original.digest,
                    // 合并的投递副本不计入本次新增，也不改写主记录的任务归属。
                    self.job_id.filter(|_| duplicate.is_none())
                ],
                |r| r.get::<_, bool>(0),
            )
            .optional()?;
        if stored.is_some() {
            if let Some(raw) = original.protected {
                tx.prepare_cached(
                    "INSERT INTO mail_content(message_id,protected_mime,created_at,updated_at)
                    VALUES(?1,?2,?3,?3)",
                )?
                .execute(params![original.id, raw, now()])?;
            }
        }
        Ok(stored.filter(|_| duplicate.is_none()))
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use crate::tests::setup;

    #[test]
    fn local_delete_does_not_resurrect_qq_on_delayed_delivery_or_drop_distinct_mail() {
        for pop_first in [false, true] {
            let (_dir, m, account, alias) = setup();
            let archive = Archive {
                job_id: None,
                account: &account,
                alias: &alias,
                folder: "INBOX",
                validity: 45,
                qq: true,
            };
            let raw = b"To: note@duck.com\r\nSubject: Test\r\n\r\nBody\r\n";
            let mut meta = imap::mime::metadata(raw, None, raw.len() as u32);
            meta.content_state = "COMPLETE".into();
            let save = |src| {
                let mut db = m.db().unwrap();
                let tx = db.transaction().unwrap();
                let mut original = Original::new();
                original.protect(raw, true).unwrap();
                let stored = archive.store(&tx, src, &meta, original).unwrap();
                tx.commit().unwrap();
                stored
            };
            let uid = Source::Imap(23);
            let pop = Source::Pop([7; 32]);
            assert!(save(if pop_first { pop } else { uid }).is_some());
            let id: String = m
                .db()
                .unwrap()
                .query_row("SELECT id FROM mail_message", [], |r| r.get(0))
                .unwrap();
            let deleted = crate::tests::call(
                &m,
                serde_json::json!({"action":"deleteMessages","aliasId":alias,"messageIds":[id]}),
            );
            assert_eq!(deleted["deleted"], 1);
            assert_eq!(save(pop), None);
            assert_eq!(save(uid), None);
            assert_eq!(save(pop), None);
            assert_eq!(
                m.db()
                    .unwrap()
                    .query_row("SELECT count(*) FROM mail_content", [], |r| r
                        .get::<_, i64>(0))
                    .unwrap(),
                0
            );
            assert!(save(Source::Imap(24)).is_some());
            assert_eq!(save(Source::Pop([8; 32])), None);
            assert_eq!(
                m.db()
                    .unwrap()
                    .query_row("SELECT count(*) FROM mail_message", [], |r| r
                        .get::<_, i64>(0))
                    .unwrap(),
                1
            );
        }
    }

    #[test]
    fn qq_delivery_links_delayed_legacy_mail_and_corrects_only_the_matched_row() {
        let (_dir, m, account, alias) = setup();
        let mut db = m.db().unwrap();
        let tx = db.transaction().unwrap();
        let archive = Archive {
            job_id: None,
            account: &account,
            alias: &alias,
            folder: "INBOX",
            validity: 45,
            qq: true,
        };
        let raw = concat!(
            "Received: from relay.test by mx1.qq.com; Thu, 24 Dec 2026 23:11:59 +0800\r\n",
            "Date: Thu, 24 Dec 2026 23:04:38 +0800\r\nTo: note@duck.com\r\nSubject: GPT\r\n\r\nBody A\r\n"
        );
        let sent = 1_798_124_678_000_i64;
        let mut meta = imap::mime::metadata(raw.as_bytes(), None, raw.len() as u32);
        meta.content_state = "COMPLETE".into();
        // 旧版仅存 INTERNALDATE，两个候选的发件人、主题、字节数完全一致。
        for (uid, body) in [(1, raw.to_owned()), (2, raw.replace("Body A", "Body B"))] {
            let mut old = Original::new();
            old.protect(body.as_bytes(), false).unwrap();
            let mut old_meta = imap::mime::metadata(
                body.as_bytes(),
                Some(sent + i64::from(uid)),
                body.len() as u32,
            );
            old_meta.qq_received = None;
            old_meta.content_state = "COMPLETE".into();
            archive
                .store(&tx, Source::Imap(uid), &old_meta, old)
                .unwrap();
        }
        tx.execute("UPDATE mail_message SET read_at=88 WHERE uid=1", [])
            .unwrap();
        let mut incoming = Original::new();
        incoming.protect(raw.as_bytes(), true).unwrap();
        assert_eq!(
            archive
                .store(&tx, Source::Pop([7; 32]), &meta, incoming)
                .unwrap(),
            None
        );
        let state = tx.query_row(
            "SELECT count(*), max(received_at) FILTER (WHERE qq_uidl IS NOT NULL AND uid=1 AND read_at=88),
             max(received_at) FILTER (WHERE qq_uidl IS NULL AND uid=2 AND read_at=0) FROM mail_message",
            [], |r| Ok((r.get::<_,u32>(0)?, r.get::<_,i64>(1)?, r.get::<_,i64>(2)?))
        ).unwrap();
        assert_eq!(state, (2, sent + 441_000, sent + 2));
    }

    #[test]
    fn qq_existing_v2_original_links_without_replacing_content_or_read_state() {
        let (_dir, m, account, alias) = setup();
        let mut db = m.db().unwrap();
        let tx = db.transaction().unwrap();
        let archive = Archive {
            job_id: None,
            account: &account,
            alias: &alias,
            folder: "INBOX",
            validity: 45,
            qq: true,
        };
        let raw = b"To: note@duck.com\r\nSubject: Test\r\n\r\nMail\r\n";
        let mut meta = imap::mime::metadata(raw, Some(1001), raw.len() as u32);
        meta.content_state = "COMPLETE".into();
        let mut old = Original::new();
        old.protect(raw, false).unwrap();
        let key = old.id.clone();
        archive.store(&tx, Source::Imap(3), &meta, old).unwrap();
        tx.execute("UPDATE mail_message SET read_at=22", [])
            .unwrap();
        let mut incoming = Original::new();
        incoming.protect(raw, true).unwrap();
        assert!(archive
            .store(&tx, Source::Pop([8; 32]), &meta, incoming)
            .unwrap()
            .is_none());
        assert!(archive.known(&tx, &[8; 32]).unwrap());
        assert_eq!(
            tx.query_row(
                "SELECT id FROM mail_message WHERE read_at=22 AND qq_uidl IS NOT NULL",
                [],
                |r| r.get::<_, String>(0)
            )
            .unwrap(),
            key
        );
        tx.commit().unwrap();
        drop(db);
        assert_eq!(m.raw(&alias, &key).unwrap().as_slice(), raw);
    }

    #[test]
    #[ignore = "100k QQ rows, 1000 POP3 first and delayed IMAP deliveries"]
    fn large_qq_cross_protocol_merge() {
        let (_dir, m, account, alias) = setup();
        let mut db = m.db().unwrap();
        let tx = db.transaction().unwrap();
        let archive = Archive {
            job_id: None,
            account: &account,
            alias: &alias,
            folder: "INBOX",
            validity: 45,
            qq: true,
        };
        tx.execute("WITH RECURSIVE items(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM items WHERE i<100000)
            INSERT INTO mail_message(id,account_id,alias_id,folder,uid_validity,uid,sender,subject,received_at,read_at,
              size_bytes,has_attachment,content_state,created_at,updated_at,qq_key)
            SELECT printf('id-%d', i),?1,?2,'INBOX',45,i,'sender','test',i,i,1024,0,'COMPLETE',i,i,randomblob(32) FROM items",
            params![account,alias]).unwrap();
        let start = std::time::Instant::now();
        for i in 1_u32..=1000 {
            let body = format!("Subject: ChatGPT\r\nMessage-ID: <same@test>\r\n\r\nbody {i}\r\n");
            let mut meta = imap::mime::metadata(body.as_bytes(), Some(now()), body.len() as u32);
            meta.content_state = "COMPLETE".into();
            let uidl = pop::fingerprint(&i.to_le_bytes());
            for source in [Source::Pop(uidl), Source::Imap(i + 100000)] {
                let mut original = Original::new();
                original.protect(body.as_bytes(), true).unwrap();
                let inserted = archive.store(&tx, source, &meta, original).unwrap();
                assert_eq!(inserted.is_some(), matches!(source, Source::Pop(_)));
            }
            assert!(archive.known(&tx, &uidl).unwrap());
        }
        tx.commit().unwrap();
        eprintln!("100k QQ rows, 1000 delivery pairs in {:?}", start.elapsed());
        assert_eq!(
            db.query_row("SELECT count(*) FROM mail_message WHERE uid>0", [], |r| {
                r.get::<_, usize>(0)
            })
            .unwrap(),
            101000
        );
        assert_eq!(
            db.query_row("SELECT count(*) FROM mail_content", [], |r| r
                .get::<_, usize>(0))
                .unwrap(),
            1000
        );
    }

    #[test]
    fn qq_pop_first_imap_first_replays_same_id_and_missing_id() {
        for pop_first in [false, true] {
            for message_id in ["Message-ID: <id@test>\r\n", ""] {
                let (_dir, mailbox, account, alias) = setup();
                let mut db = mailbox.db().unwrap();
                let tx = db.transaction().unwrap();
                let archive = Archive {
                    job_id: None,
                    account: &account,
                    alias: &alias,
                    folder: "INBOX",
                    validity: 45,
                    qq: true,
                };
                let store = |source: Source, body: &str| {
                    let mut raw = format!(
                        "Received: by mx.qq.com; Thu, 24 Dec 2026 23:11:59 +0800\r\n\
                         Date: Thu, 24 Dec 2026 23:04:38 +0800\r\n\
                         {message_id}To: note@duck.com\r\nSubject: ChatGPT\r\n\r\n{body}\r\n"
                    );
                    if matches!(source, Source::Pop(_)) {
                        raw.push_str("\r\n");
                    }
                    let mut original = Original::new();
                    original.protect(raw.as_bytes(), true).unwrap();
                    let internal = matches!(source, Source::Imap(_)).then_some(1_798_124_678_000);
                    let mut m = imap::mime::metadata(raw.as_bytes(), internal, raw.len() as u32);
                    m.content_state = "COMPLETE".into();
                    archive.store(&tx, source, &m, original).unwrap()
                };
                let a = Source::Imap(54);
                let b = Source::Pop([1; 32]);
                let (first, last) = if pop_first { (b, a) } else { (a, b) };
                assert_eq!(store(first, "original"), Some(true));
                let receipt = || {
                    tx.query_row("SELECT received_at FROM mail_message", [], |r| {
                        r.get::<_, i64>(0)
                    })
                    .unwrap()
                };
                assert_eq!(receipt(), 1_798_125_119_000);
                // 模拟时间仍按 INTERNALDATE 保存的早期 IMAP 记录。
                tx.execute("UPDATE mail_message SET read_at=99,received_at=CASE WHEN uid>0 THEN 1 ELSE received_at END", [])
                    .unwrap();
                assert_eq!(store(first, "original"), None);
                assert_eq!(store(last, "original"), None);
                assert_eq!(receipt(), 1_798_125_119_000);
                assert_eq!(store(last, "original"), None);
                assert_eq!(tx.query_row("SELECT count(*) FROM mail_message WHERE read_at=99 AND uid=54 AND qq_uidl IS NOT NULL",[],|r|r.get::<_,u32>(0)).unwrap(),1);
                assert!(store(Source::Pop([2; 32]), "new content").is_some());
                assert!(store(Source::Imap(55), "original").is_some());
                assert!(store(Source::Imap(56), "new content").is_none());
                assert!(store(Source::Pop([3; 32]), "original").is_none());
                assert_eq!(
                    tx.query_row("SELECT count(*) FROM mail_content", [], |r| r
                        .get::<_, u32>(0))
                        .unwrap(),
                    3
                );
                assert_eq!(
                    tx.query_row(
                        "SELECT count(*) FROM mail_message WHERE uid>0 AND qq_uidl IS NOT NULL",
                        [],
                        |r| r.get::<_, u32>(0)
                    )
                    .unwrap(),
                    3
                );
                tx.commit().unwrap();
            }
        }
    }
}
