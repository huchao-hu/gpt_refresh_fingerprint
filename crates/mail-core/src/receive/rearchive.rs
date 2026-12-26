//! 只重分本地直收原件。按稳定标识续页，解密与信头解析不持有数据库锁。
use super::{archive, imap, settings, vault, AddressBook, Delivery, Settings};
use crate::{now, routing, Mailbox, Result};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::json;
use std::{
    sync::{atomic::Ordering, Arc},
    time::{Duration, Instant},
};

struct Task {
    id: i64,
    source: String,
    target: String,
    last: String,
}
impl Task {
    fn next(db: &Connection) -> Result<Option<Self>> {
        Ok(db.prepare_cached("SELECT t.route_id,r.source_id,r.target_id,t.last_id FROM mail_rearchive_task t
        JOIN mail_receive_route r USING(route_id) WHERE t.state IN ('PENDING','RUNNING') AND r.active=1 ORDER BY t.route_id LIMIT 1")?
        .query_row([],|r|Ok(Self{id:r.get(0)?,source:r.get(1)?,target:r.get(2)?,last:r.get(3)?})).optional()?)
    }
}
enum Decision {
    Keep,
    Ambiguous,
    Missing,
    Skip,
    Assign(String, super::pop::Key),
}
struct Context {
    cfg: Settings,
    book: AddressBook,
}
impl Context {
    fn load(db: &Connection, task: &Task) -> Result<Self> {
        let cfg = settings(db, &task.target)?;
        let book = AddressBook::load(db, &task.target, &cfg)?;
        if book.direct_issue.is_some() {
            return Err("请核对目标主邮箱的直收地址".into());
        }
        Ok(Self { cfg, book })
    }
    fn classify(&self, mailbox: &Mailbox, task: &Task, id: &str) -> Result<Decision> {
        let bytes=mailbox.read(|db| Ok(db.prepare_cached("SELECT protected_mime FROM mail_content WHERE message_id=? AND format_version=1")?
            .query_row([id],|r|r.get::<_,Vec<u8>>(0)).optional()?))?;
        let Some(raw) = bytes.and_then(|b| vault::open(&b, id).ok()) else {
            return Ok(Decision::Missing);
        };
        let mail = imap::mime::metadata(&raw, None, raw.len() as u32);
        let destination = self.book.destination(&self.cfg, &task.target, &mail);
        Ok(match destination {
            Delivery::Child(alias) => {
                let ambiguous = mailbox.read(|db| {
                    let mut q = db.prepare_cached(
                        "SELECT 1 FROM mail_address WHERE kind='ALIAS' AND email_key=? AND id<>?",
                    )?;
                    for address in &mail.recipients {
                        if q.exists(params![address, alias])? {
                            return Ok(true);
                        }
                    }
                    Ok(false)
                })?;
                if ambiguous {
                    Decision::Ambiguous
                } else {
                    archive::index_legacy(mailbox, &alias, &task.target, &mail)?;
                    Decision::Assign(alias, archive::delivery_digest(&raw))
                }
            }
            Delivery::Disabled | Delivery::Removed => Decision::Skip,
            Delivery::Fallback
                if mail
                    .recipients
                    .iter()
                    .filter(|key| self.book.entries.contains_key(*key))
                    .count()
                    > 1 =>
            {
                Decision::Ambiguous
            }
            _ => Decision::Keep,
        })
    }
}
impl Mailbox {
    pub(crate) fn recover_rearchive(self: &Arc<Self>) -> Result<()> {
        let pending = Task::next(&*self.db()?)?.is_some();
        if pending {
            self.start_rearchive()
        }
        Ok(())
    }
    pub(crate) fn start_rearchive(self: &Arc<Self>) {
        let Ok(permit) = self.enter() else { return };
        if self.rearchiving.swap(true, Ordering::AcqRel) {
            return;
        }
        let worker = std::thread::Builder::new()
            .name("mail-rearchive".into())
            .spawn(move || {
                let mail = &permit.0;
                if mail.process_archive_queue().is_err() {
                    mail.rearchiving.store(false, Ordering::Release);
                }
            });
        if worker.is_err() {
            if let Ok(db) = self.db() {
                let _ = db.execute(
                    "UPDATE mail_rearchive_task SET state='FAILED',error='未能启动历史整理，请重试'
                     WHERE state IN ('PENDING','RUNNING')",
                    [],
                );
                self.rearchiving.store(false, Ordering::Release);
            } else {
                self.rearchiving.store(false, Ordering::Release);
            }
        }
    }

    fn process_archive_queue(&self) -> Result<()> {
        let mut last_notice = Instant::now();
        loop {
            // 在同一把锁内检查空队列和释放标记，避免恰好错过新提交的任务。
            let mut task = {
                let db = self.db()?;
                let next = Task::next(&db)?;
                let Some(next) = next.filter(|_| !self.paused.load(Ordering::SeqCst)) else {
                    self.rearchiving.store(false, Ordering::Release);
                    return Ok(());
                };
                next
            };
            if let Err(e) = self.organize(&mut task, &mut last_notice) {
                self.db()?.execute(
                    "UPDATE mail_rearchive_task SET state='FAILED',error=?,updated_at=?
                     WHERE route_id=? AND state IN ('PENDING','RUNNING')",
                    params![e.to_string(), now(), task.id],
                )?;
            }
            self.notify_archive(&task);
        }
    }
    fn notify_archive(&self, t: &Task) {
        (self.notify)(
            json!({"kind":"REARCHIVE","accountId":t.target,"sourceId":t.source,"routeId":t.id}),
        );
    }
    fn organize(&self, task: &mut Task, notice: &mut Instant) -> Result<()> {
        let mut context = Context::load(&*self.db()?, task)?;
        loop {
            if self.paused.load(Ordering::SeqCst) {
                return Ok(());
            }
            let ids = {
                let db = self.db()?;
                if !db
                    .prepare_cached(
                        "SELECT 1 FROM mail_receive_route WHERE route_id=? AND active=1",
                    )?
                    .exists([task.id])?
                {
                    return Ok(());
                }
                if context.book.revision != routing::epoch(&db)? {
                    context = Context::load(&db, task)?
                }
                let mut q=db.prepare_cached("SELECT id FROM mail_message INDEXED BY archive_direct WHERE account_id=? AND id>? AND ingest_route_id<?
                AND display_alias_id=account_id AND merged_into IS NULL ORDER BY id LIMIT 50")?;
                let batch = q
                    .query_map(params![task.target, task.last, task.id], |r| {
                        r.get::<_, String>(0)
                    })?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                batch
            };
            let mut decisions = Vec::with_capacity(ids.len());
            for id in ids {
                if self.paused.load(Ordering::SeqCst) {
                    return Ok(());
                }
                decisions.push((context.classify(self, task, &id)?, id));
            }
            let mut db = self.db()?;
            let tx = db.transaction()?;
            if !tx
                .prepare_cached("SELECT 1 FROM mail_receive_route WHERE route_id=? AND active=1")?
                .exists([task.id])?
            {
                return Ok(());
            }
            if context.book.revision != routing::epoch(&tx)? {
                continue;
            }
            let mut moved = 0;
            let mut merged = 0;
            let mut missing = 0;
            let mut ambiguous = 0;
            let mut skipped = 0;
            for (decision, id) in &decisions {
                if !tx.prepare_cached("SELECT 1 FROM mail_message WHERE id=? AND account_id=? AND display_alias_id=account_id AND merged_into IS NULL")?.exists(params![id,task.target])?{
                    skipped+=1;
                    continue;
                }
                match decision {
                    Decision::Keep => (),
                    Decision::Missing => missing += 1,
                    Decision::Ambiguous => ambiguous += 1,
                    Decision::Skip => skipped += 1,
                    Decision::Assign(alias, key) => {
                        if !tx.prepare_cached("SELECT 1 FROM mail_alias WHERE id=? AND account_id=? AND first_route_id<?")?.exists(params![alias,task.source,task.id])? {
                            continue;
                        }
                        let duplicate = archive::counterpart(&tx, alias, &task.target, key)?;
                        tx.prepare_cached("UPDATE mail_message SET archive_alias_id=?,delivery_digest=?,merged_into=? WHERE id=?")?
                            .execute(params![alias,key,duplicate,id])?;
                        moved += 1;
                        merged += i64::from(duplicate.is_some());
                    }
                }
            }
            let checked = decisions.len() as i64;
            let kept = checked - moved - skipped;
            let done = checked < 50;
            if let Some((_, last)) = decisions.last() {
                task.last.clone_from(last)
            }
            tx.execute("UPDATE mail_rearchive_task SET state=?,last_id=?,checked=checked+?,moved=moved+?,merged=merged+?,
              kept=kept+?,ambiguous=ambiguous+?,missing=missing+?,skipped=skipped+?,updated_at=? WHERE route_id=?",
              params![if done{"DONE"}else{"RUNNING"},task.last,checked,moved,merged,kept,ambiguous,missing,skipped,now(),task.id])?;
            tx.commit()?;
            drop(db);
            if done {
                return Ok(());
            }
            if notice.elapsed() >= Duration::from_millis(400) {
                self.notify_archive(task);
                *notice = Instant::now()
            }
            std::thread::yield_now();
        }
    }
}
