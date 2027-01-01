//! 只在 QQ 默认收件箱等待期间运行。IMAP 仍拥有唯一的增量游标。
use super::{
    imap, pop, AddressBook, Archive, Delivery, Inbox, Job, Mailbox, Original, Settings, Source,
};
use crate::{wait::Window, Result};
use rusqlite::params;
use std::{
    collections::HashSet,
    io::{self, Read, Write},
    sync::Arc,
    time::Duration,
};

const CHECKS: [u64; 5] = [1, 5, 15, 30, 55];
const TAIL: u32 = 16;
type Hit = (String, bool);
pub(super) type Runner<'a> = dyn Fn(&Watch<'_>, &str) -> Option<Hit> + Sync + 'a;

pub(super) struct Watch<'a> {
    mailbox: &'a Mailbox,
    job: &'a Job,
    window: Window,
    cfg: Settings,
    aliases: Arc<AddressBook>,
    validity: u32,
    initialized: i64,
}

pub(super) fn run(watch: &Watch<'_>, token: &str) -> Option<Hit> {
    let mut seen = HashSet::new();
    schedule(&watch.window, || {
        let mut client = pop::connect(&watch.window, &watch.cfg.login, token)?;
        watch.probe(&mut client, &mut seen)
    })
}

fn schedule(window: &Window, mut check: impl FnMut() -> io::Result<Option<Hit>>) -> Option<Hit> {
    for second in CHECKS {
        // 首次检查若被初始 IMAP 扫描推迟，立即做一次。其余错过的时间点不追赶。
        if second != CHECKS[0] && window.remaining() < Duration::from_secs(60 - second) {
            continue;
        }
        if !window.at_second(second) {
            break;
        }
        match check() {
            Ok(Some(found)) => return Some(found),
            // POP3 授权独立于 IMAP。服务未启用或拒绝命令时，不重复登录或污染主授权。
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::PermissionDenied | io::ErrorKind::InvalidData
                ) =>
            {
                break
            }
            _ => {}
        }
    }
    None
}

impl<'a> Watch<'a> {
    pub(super) fn new(mailbox: &'a Mailbox, job: &'a Job, wait: &Window, inbox: &Inbox) -> Self {
        Self {
            mailbox,
            job,
            window: wait.companion(),
            cfg: inbox.cfg.clone(),
            aliases: Arc::clone(&inbox.aliases),
            validity: inbox.current.validity,
            initialized: inbox.current.initialized,
        }
    }

    fn stopped(&self) -> bool {
        self.job.cancelled() || self.window.closed()
    }

    fn target(&self, mail: &imap::Fetched) -> Option<(String, i64)> {
        // POP3 只补收能确定目标的邮件。未登记转发及冲突由 IMAP 按最新索引分拣。
        if mail
            .recipients
            .iter()
            .any(|address| self.aliases.missing(&self.cfg, address))
        {
            return None;
        }
        let alias = match self.aliases.destination(&self.cfg, &self.job.account, mail) {
            Delivery::Child(alias) => alias,
            Delivery::Direct => self.job.account.clone(),
            _ => return None,
        };
        let arrival = mail.qq_received?;
        (arrival >= self.initialized && self.window.matches_qq(&alias, arrival))
            .then_some((alias, arrival))
    }

    fn probe<S: Read + Write>(
        &self,
        client: &mut pop::Client<S>,
        seen: &mut HashSet<pop::Key>,
    ) -> io::Result<Option<Hit>> {
        let count = client.count()?;
        // POP3 序号只在本次连接有效，即使总数未变化也要核对 UIDL。避免全量拉取 UIDL 及历史正文。
        for n in (count.saturating_sub(TAIL)..count).rev().map(|n| n + 1) {
            if self.stopped() {
                break;
            }
            let uidl = client.uidl(n)?;
            if seen.contains(&uidl) {
                continue;
            }
            let header = client.header(n)?;
            let meta = imap::mime::metadata(&header, None, 0);
            let Some((alias, arrival)) = self.target(&meta) else {
                seen.insert(uidl);
                continue;
            };
            let archive = Archive {
                job_id: Some(&self.job.id),
                account: &self.job.account,
                alias: &alias,
                folder: &self.cfg.folder,
                validity: self.validity,
                qq: true,
            };
            if self
                .mailbox
                .read(|db| archive.known(db, &uidl))
                .map_err(io::Error::other)?
            {
                seen.insert(uidl);
                continue;
            }
            if self.stopped() {
                break;
            }
            let Some(raw) = client.message(n)? else {
                seen.insert(uidl);
                continue;
            };
            // 一次连接最多下载一个目标原件。入库后将唤醒并关闭两条连接，先发退出命令。
            client.quit();
            let mut mail = imap::mime::metadata(&raw, None, raw.len() as u32);
            if self.target(&mail) != Some((alias.clone(), arrival)) || self.stopped() {
                return Ok(None);
            }
            let Ok(parsed) = imap::mime::parse(&raw) else {
                seen.insert(uidl);
                return Ok(None);
            };
            mail.has_attachment = parsed.attachment_count() > 0;
            drop(parsed);
            mail.content_state = "COMPLETE".into();
            let mut original = Original::new();
            original.protect(&raw, true).map_err(io::Error::other)?;
            drop(raw);
            let stored = self
                .commit(&archive, uidl, &mail, original)
                .map_err(io::Error::other)?;
            seen.insert(uidl);
            return Ok(stored.map(|gpt| (alias, gpt)));
        }
        client.quit();
        Ok(None)
    }

    fn commit(
        &self,
        archive: &Archive<'_>,
        uidl: pop::Key,
        mail: &imap::Fetched,
        raw: Original,
    ) -> Result<Option<bool>> {
        super::archive::index_legacy(self.mailbox, archive.alias, archive.account, mail)?;
        let mut db = self.mailbox.db()?;
        if self.stopped() {
            return Ok(None);
        }
        let tx = db.transaction()?;
        let active = tx.prepare_cached(
            "SELECT 1 FROM mail_cursor c JOIN mail_address a ON c.account_id=a.id
             WHERE c.account_id=? AND c.folder=? AND c.uid_validity=? AND c.initialized_at=? AND c.state='READY'
             AND a.revision=? AND a.state='ACTIVE' AND a.deleted_at=0",
        )?.exists(params![
            self.job.account, self.cfg.folder, self.validity, self.initialized, self.cfg.revision
        ])?;
        if !active
            || self.aliases.revision != crate::routing::epoch(&tx)?
                && AddressBook::load(&tx, &self.job.account, &self.cfg)?
                    .destination(&self.cfg, &self.job.account, mail)
                    .alias(&self.job.account)
                    != Some(archive.alias)
        {
            return Ok(None);
        }
        let stored = archive.store(&tx, Source::Pop(uidl), mail, raw)?;
        if self.stopped() {
            return Ok(None);
        }
        tx.commit()?;
        if stored.is_some() {
            self.window.close();
        }
        Ok(stored)
    }
}

#[cfg(all(test, windows))]
mod tests;
