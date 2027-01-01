use crate::{
    api::Files,
    id, imap,
    jobs::{Control, Job, Report},
    now, provider, storage, vault,
    wait::Mode,
    Mailbox, Result,
};
use rusqlite::{params, Connection, OptionalExtension};
use serde_json::{json, Value};
use std::sync::Arc;
use zeroize::Zeroizing;

mod archive;
mod delivery;
mod rearchive;
mod receipt;
use delivery::{Address, AddressBook, Delivery};
pub(crate) use receipt::{receipt_addresses, release as release_receipt};
#[cfg(all(test, windows))]
mod bench;
pub(crate) mod delete;
#[cfg(all(test, windows))]
mod unified_tests;
pub(crate) use delete::delete_messages;
mod pop;
mod qq;
use archive::{Archive, Original, Source};

#[derive(Clone)]
struct Settings {
    host: String,
    login: String,
    folder: String,
    revision: i64,
}
impl Settings {
    fn qq(&self) -> bool {
        self.host == "imap.qq.com"
    }

    fn qq_inbox(&self) -> bool {
        self.qq() && self.folder.eq_ignore_ascii_case("INBOX")
    }

    fn icloud(&self) -> bool {
        self.host == "imap.mail.me.com"
    }
}
pub(crate) fn check_route_target(db: &Connection, account: &str) -> Result<()> {
    check_receiver(db, account, None)
}

pub(crate) fn check_receiver(
    db: &Connection,
    account: &str,
    logins: Option<&storage::ImapLogins>,
) -> Result<()> {
    let cfg = settings(db, account)?;
    if cfg.icloud() {
        // 总览一页可能包含多个 iCloud 主邮箱，共用同一读事务内的登录索引。
        if let Some(index) = logins {
            index.direct_email(db, account)??;
        } else {
            storage::icloud_direct_key(db, account, &cfg.login)?;
        }
    }
    if !db
        .prepare_cached("SELECT 1 FROM mail_alias WHERE id=? AND id=account_id")?
        .exists([account])?
    {
        return Err("该主邮箱没有可用的直收地址".into());
    }
    Ok(())
}
fn settings(db: &Connection, account: &str) -> Result<Settings> {
    let service = storage::active(db, account)?;
    let (host, login, folder, enabled, revision, email): (String, String, String, bool, i64, String) = db
        .query_row(
        "SELECT a.imap_host,CASE WHEN a.imap_login_state IN ('REVIEW','UNSET') THEN '' ELSE a.imap_login END,
         a.folder,(a.tls_enabled=1 AND a.imap_port=993),d.revision,d.email_key
        FROM mail_account a JOIN mail_address d ON a.id=d.id WHERE a.id=?",
        [account],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?,r.get(5)?)),
    )?;
    if !enabled || host != storage::host(&service)? {
        return Err("请先在主邮箱设置中保存服务商默认 TLS 配置".into());
    }
    let login = if service == "ICLOUD" {
        if login.trim().is_empty() {
            return Err(storage::INCOMPLETE_LOGIN.into());
        }
        login.trim().to_owned()
    } else {
        login
    };
    if !storage::valid_folder(&folder)
        || login.is_empty()
        || login.len() > 320
        || login.chars().any(char::is_control)
    {
        return Err("请先核对收件登录名和文件夹".into());
    }
    if service == storage::NETEASE && (folder != "INBOX" || login != storage::validate_163(&email)?)
    {
        return Err("网易 163 仅允许主邮箱地址和默认收件箱".into());
    }
    Ok(Settings {
        host,
        login,
        folder,
        revision,
    })
}

struct Cursor {
    validity: u32,
    next: u32,
    initialized: i64,
    state: String,
}

struct Inbox {
    cfg: Settings,
    current: Cursor,
    aliases: Arc<AddressBook>,
}
fn cursor(db: &Connection, account: &str, folder: &str) -> Result<Option<Cursor>> {
    Ok(db
        .query_row(
            "SELECT uid_validity,next_uid,state,initialized_at FROM mail_cursor WHERE account_id=? AND folder=?",
            params![account, folder],
            |r| {
                Ok(Cursor {
                    validity: r.get(0)?,
                    next: r.get(1)?,
                    state: r.get(2)?,
                    initialized: r.get(3)?,
                })
            },
        )
        .optional()?)
}
fn changed(c: &Cursor, range: (u32, u32)) -> bool {
    c.state != "READY" || c.validity != range.0 || range.1 < c.next
}

fn verify_imap(
    host: &str,
    login: &str,
    token: &str,
    folder: &str,
) -> std::result::Result<imap::Bounds, String> {
    Ok(imap::connect(host, login, token, folder)?.bounds())
}

fn save_auth(
    db: &Connection,
    account: &str,
    channel: &str,
    protected: &[u8],
    t: i64,
) -> Result<()> {
    db.execute("INSERT INTO mail_auth(account_id,channel,protected_value,status,verified_at,created_at,updated_at)
        VALUES(?1,?2,?3,'READY',?4,?4,?4) ON CONFLICT(account_id,channel) DO UPDATE SET protected_value=excluded.protected_value,
        status='READY',verified_at=excluded.verified_at,error_code='',updated_at=excluded.updated_at",params![account,channel,protected,t])?;
    Ok(())
}

fn set_baseline(
    db: &Connection,
    account: &str,
    folder: &str,
    bounds: (u32, u32),
    t: i64,
) -> Result<()> {
    db.execute("INSERT INTO mail_cursor(account_id,folder,uid_validity,next_uid,initialized_at,created_at,updated_at)
        VALUES(?1,?2,?3,?4,?5,?5,?5) ON CONFLICT(account_id,folder) DO UPDATE SET uid_validity=excluded.uid_validity,
        next_uid=excluded.next_uid,initialized_at=excluded.initialized_at,updated_at=excluded.updated_at,state='READY',last_checked_at=0",params![account,folder,bounds.0,bounds.1,t])?;
    Ok(())
}

impl Mailbox {
    pub(crate) fn add_account(
        &self,
        mut account: storage::Account,
        verification: Option<(String, Zeroizing<String>)>,
    ) -> Result<Value> {
        if account.service == storage::NETEASE {
            account.address.email = storage::validate_163(&account.address.email)?;
            account.imap_login.make_ascii_lowercase();
        }
        if let Some((request_id, secret)) = verification {
            self.add_verified(&account, secret, |host, login, token, folder| {
                self.probe_account(&request_id, false, |progress| {
                    Ok(imap::connect_reporting(host, login, token, folder, progress)?.range())
                })
            })
        } else {
            let mut db = self.db()?;
            let tx = db.transaction()?;
            let id = storage::NewAccount::later(&tx, &account)?;
            tx.commit()?;
            Ok(json!({"id":id,"imapStatus":"PENDING"}))
        }
    }

    pub(crate) fn add_163(
        &self,
        request_id: &str,
        email: &str,
        label: String,
        secret: Zeroizing<String>,
    ) -> Result<Value> {
        self.add_163_with(email, label, secret, |host, login, token, folder| {
            self.probe_account(request_id, true, |progress| {
                Ok(imap::connect_reporting(host, login, token, folder, progress)?.range())
            })
        })
    }

    // 验证阶段只在内存登记停止标志，未验证的地址和授权不进入任务表。
    fn probe_account(
        &self,
        request_id: &str,
        legacy: bool,
        probe: impl FnOnce(&imap::Progress<'_>) -> std::result::Result<(u32, u32), String>,
    ) -> std::result::Result<(u32, u32), String> {
        const CANCELLED: &str = "已取消验证，未保存邮箱。";
        let request_id = uuid::Uuid::parse_str(request_id).map_err(|_| "验证任务编号无效")?;
        let (prefix, kind) = if legacy {
            ("verify163", "VERIFY_163")
        } else {
            ("verifyAccount", "VERIFY_ACCOUNT")
        };
        let job = format!("{prefix}:{request_id}");
        let stop = Arc::new(Control::default());
        {
            let mut jobs = self.jobs.lock().map_err(|_| "无法开始验证")?;
            if jobs.contains_key(&job) {
                return Err("此验证正在进行中".into());
            }
            jobs.insert(job.clone(), Arc::clone(&stop));
        }
        let progress = |step: &'static str| {
            if stop.stopped() {
                return Err(CANCELLED.to_owned());
            }
            (self.notify)(json!({"kind":kind,"jobId":job,"stage":step}));
            Ok(())
        };
        let result = progress("CONNECT").and_then(|()| probe(&progress));
        // 和 cancel 共用同一把锁。撤销登记后才可以进入保存事务。
        self.jobs.lock().map_err(|_| "无法结束验证")?.remove(&job);
        if stop.stopped() {
            return Err(CANCELLED.into());
        }
        if !legacy && result.is_ok() {
            (self.notify)(json!({"kind":kind,"jobId":job,"stage":"SAVE"}));
        }
        result
    }

    fn add_163_with(
        &self,
        email: &str,
        label: String,
        secret: Zeroizing<String>,
        examine: impl FnOnce(&str, &str, &str, &str) -> std::result::Result<(u32, u32), String>,
    ) -> Result<Value> {
        let a = storage::Account {
            address: storage::Address {
                id: String::new(),
                email: storage::validate_163(email)?,
                label,
                revision: 0,
                state: None,
            },
            service: storage::NETEASE.into(),
            folder: "INBOX".into(),
            imap_login: String::new(),
        };
        self.add_verified(&a, secret, examine)
    }

    fn add_verified(
        &self,
        a: &storage::Account,
        secret: Zeroizing<String>,
        examine: impl FnOnce(&str, &str, &str, &str) -> std::result::Result<(u32, u32), String>,
    ) -> Result<Value> {
        if secret.trim().is_empty() || secret.len() > 8192 || secret.chars().any(char::is_control) {
            return Err("请填写有效的 IMAP 收件授权".into());
        }
        let checked = storage::NewAccount::verify(&*self.db()?, a)?;
        // 网络检查不占用数据库锁。资料、直收关系、授权和新起点必须一起提交。
        let folder = checked.folder;
        let bounds = examine(checked.host, checked.login, &secret, folder)?;
        let t = now();
        let mut db = self.db()?;
        let tx = db.transaction()?;
        let account = checked.commit_verified(&tx)?;
        let protected = vault::seal(secret.as_bytes(), &format!("{account}:IMAP"))?;
        save_auth(&tx, &account, "IMAP", &protected, t)?;
        set_baseline(&tx, &account, folder, bounds, t)?;
        tx.commit()?;
        Ok(json!({"id":account,"imapStatus":"READY","initializedAt":t}))
    }

    pub(crate) fn authorize(
        &self,
        account: &str,
        channel: &str,
        secret: Zeroizing<String>,
        confirm: Option<(u32, u32)>,
        expected_revision: Option<i64>,
    ) -> Result<Value> {
        self.authorize_with(
            account,
            channel,
            secret,
            confirm,
            expected_revision,
            verify_imap,
        )
    }

    fn authorize_with(
        &self,
        account: &str,
        channel: &str,
        mut secret: Zeroizing<String>,
        confirm: Option<(u32, u32)>,
        expected_revision: Option<i64>,
        examine: impl FnOnce(&str, &str, &str, &str) -> std::result::Result<imap::Bounds, String>,
    ) -> Result<Value> {
        let reusing = secret.is_empty();
        let (service, config, revision) = {
            let db = self.db()?;
            storage::ensure_idle(&db, account)?;
            let service = storage::active(&db, account)?;
            let revision: i64 = db.query_row(
                "SELECT revision FROM mail_address WHERE id=?",
                [account],
                |r| r.get(0),
            )?;
            if expected_revision.is_some_and(|r| r != revision) {
                return Err("主邮箱资料已变化，请刷新后再验证".into());
            }
            let config = match channel {
                "IMAP" => Some(settings(&db, account)?),
                "SERVICE" if matches!(service.as_str(), "DUCK" | storage::NETEASE) => None,
                _ => return Err("请通过 iCloud 登录完成授权".into()),
            };
            if reusing {
                secret = provider::secret(&db, account, channel)?;
            }
            (service, config, revision)
        };
        if secret.trim().is_empty()
            || secret.len() > 8192
            || secret.chars().any(char::is_control)
            || (channel == "SERVICE"
                && (!secret.is_ascii() || secret.contains(char::is_whitespace)))
        {
            return Err("请检查授权内容，不能包含换行或无效字符".into());
        }
        // 验证只检查文件夹和必要的末封 UID，不读取信头或正文。
        let range = if let Some(c) = &config {
            match examine(&c.host, &c.login, &secret, &c.folder) {
                Ok(bounds) => Some(bounds),
                Err(message) => {
                    // 新凭据输错时保留此前可用的授权。只让明确失效的旧凭据进入待授权状态。
                    if reusing && message == imap::AUTH_ERROR {
                        self.db()?.execute(
                            "UPDATE mail_auth SET status='REAUTH',updated_at=?2
                             WHERE account_id=?1 AND channel='IMAP' AND EXISTS
                             (SELECT 1 FROM mail_address WHERE id=?1 AND revision=?3)",
                            params![account, now(), revision],
                        )?;
                    }
                    return Err(message.into());
                }
            }
        } else {
            None
        };
        let protected = vault::seal(secret.as_bytes(), &format!("{account}:{channel}"))?;
        let t = now();
        let mut db = self.db()?;
        let tx = db.transaction()?;
        storage::ensure_idle(&tx, account)?;
        if storage::active(&tx,account)? != service ||
            tx.execute(
                "UPDATE mail_address SET revision=revision+1,updated_at=?3 WHERE id=?1 AND revision=?2",
                params![account,revision,t],
            )? != 1 {
            return Err("配置已变化，请重新验证".into());
        }
        save_auth(&tx, account, channel, &protected, t)?;
        let mut reply = json!({"message":"已保存 Duck 授权，创建时由服务商验证"});
        if let (Some(cfg), Some(bounds)) = (config, range) {
            let old = cursor(&tx, account, &cfg.folder)?;
            let bounds = bounds.resume(old.as_ref().map(|c| (c.validity, c.next)));
            let mismatch = old.as_ref().is_some_and(|c| changed(c, bounds));
            let reset = confirm == Some(bounds) && mismatch;
            if mismatch && !reset {
                tx.execute("UPDATE mail_cursor SET state='RANGE_CHANGED',updated_at=?3 WHERE account_id=?1 AND folder=?2",params![account,cfg.folder,t])?;
                reply = json!({"needsReset":true,"uidValidity":bounds.0,"nextUid":bounds.1,"message":"收件编号或范围已变化。请确认新的收件起点，历史邮件将保留。"});
            } else if old.is_none() || reset {
                set_baseline(&tx, account, &cfg.folder, bounds, t)?;
                reply = json!({"message":"验证成功，已设置收件起点，未下载邮件","initializedAt":t});
            } else {
                reply = json!({"message":"验证成功，保留原收件进度，未下载邮件"});
            }
        }
        tx.commit()?;
        reply["revision"] = json!(revision + 1);
        Ok(reply)
    }

    pub(crate) fn receive(self: &Arc<Self>, job: &Arc<Job>, report: &mut Report) -> Result<()> {
        if let Some(wait) = job.wait() {
            let service = Arc::clone(self);
            let task = Arc::clone(job);
            self.receive_using(
                job,
                report,
                |host, login, token, folder| {
                    imap::connect_wait(
                        host,
                        login,
                        token,
                        folder,
                        wait,
                        Box::new(move || {
                            service
                                .wait_mode(&task, Mode::Push)
                                .map_err(std::io::Error::other)
                        }),
                    )
                },
                Some(&qq::run),
            )
        } else {
            self.receive_with(job, report, |host, login, token, folder| {
                imap::connect_manual(host, login, token, folder, job.manual_connection()?)
            })
        }
    }
    pub(crate) fn receive_with<S: imap::Transport>(
        &self,
        job: &Job,
        report: &mut Report,
        connect: impl FnOnce(&str, &str, &str, &str) -> std::result::Result<imap::Session<S>, String>,
    ) -> Result<()> {
        self.receive_using(job, report, connect, None)
    }

    fn receive_using<S: imap::Transport>(
        &self,
        job: &Job,
        report: &mut Report,
        connect: impl FnOnce(&str, &str, &str, &str) -> std::result::Result<imap::Session<S>, String>,
        supplement: Option<&qq::Runner<'_>>,
    ) -> Result<()> {
        report.wait = job.wait().map(|w| w.status());
        report.progress.get_or_insert_default();
        let a = &job.account;
        let (cfg, token, current) = {
            let db = self.db()?;
            let cfg = settings(&db, a)?;
            let current = cursor(&db, a, &cfg.folder)?.ok_or("请先验证收件连接")?;
            if current.state != "READY" {
                return Err("请在主邮箱管理中重新验证并确认收件起点".into());
            }
            (cfg, provider::secret(&db, a, "IMAP")?, current)
        };
        if job.cancelled() {
            return Ok(());
        }
        let mut conn = match connect(&cfg.host, &cfg.login, &token, &cfg.folder) {
            Ok(s) => s,
            Err(msg) => {
                if msg == imap::AUTH_ERROR && !job.cancelled() {
                    self.db()?.execute("UPDATE mail_auth SET status='REAUTH',updated_at=?2 WHERE account_id=?1 AND channel='IMAP'",params![a,now()])?;
                }
                return Err(msg.into());
            }
        };
        if job.cancelled() {
            return Ok(());
        }
        // 空收件只更新检查时间，避免为每次空查询读取大批隐私地址。等待模式仍要为后续推送准备索引。
        let aliases = if job.wait().is_some() || conn.range().1 > current.next {
            let book = AddressBook::load(&*self.db()?, a, &cfg)?;
            if let Some(issue) = &book.direct_issue {
                if job.wait().is_some_and(|w| w.matches(a, None)) {
                    return Err(issue.to_owned().into());
                }
            }
            book
        } else {
            AddressBook::default()
        };
        let mut inbox = Inbox {
            cfg,
            current,
            aliases: Arc::new(aliases),
        };
        let supplement = supplement.filter(|_| inbox.cfg.qq_inbox() && job.wait().is_some());
        let token = supplement.map(|_| token);
        self.scan(job, report, &mut inbox, &mut conn)?;
        let Some(wait) = job.wait() else {
            return Ok(());
        };
        if job.cancelled() || report.wait.as_ref().is_some_and(|w| w.matched > 0) {
            return Ok(());
        }
        if let (Some(run), Some(token)) = (supplement, token) {
            let watch = qq::Watch::new(self, job, wait, &inbox);
            return std::thread::scope(|scope| {
                let worker = std::thread::Builder::new()
                    .name("mail-qq-pop".into())
                    .spawn_scoped(scope, || run(&watch, &token))
                    .ok();
                let result = self.watch_imap(job, report, &mut inbox, &mut conn);
                wait.close();
                if let Some((alias, gpt)) = worker.and_then(|h| h.join().ok()).flatten() {
                    record(report, &alias, gpt, true);
                    let p = report.progress.get_or_insert_default();
                    p.added += 1;
                    p.direct += u32::from(&alias == a);
                    p.checked += 1;
                    return Ok(());
                }
                result
            });
        }
        self.watch_imap(job, report, &mut inbox, &mut conn)
    }

    fn watch_imap<S: imap::Transport>(
        &self,
        job: &Job,
        report: &mut Report,
        inbox: &mut Inbox,
        conn: &mut imap::Session<S>,
    ) -> Result<()> {
        let wait = job.wait().ok_or("等待任务未初始化")?;
        let mut push = conn.supports_idle()?;
        while !job.cancelled() && !wait.closed() {
            let status = report.wait.as_mut().ok_or("等待任务未初始化")?;
            if push {
                status.mode = Mode::Push;
                match conn.idle_once(wait.remaining())? {
                    imap::IdleOutcome::MailboxChanged => {}
                    imap::IdleOutcome::TimedOut => break,
                    imap::IdleOutcome::Refused => {
                        push = false;
                        continue;
                    }
                }
            } else {
                if status.mode != Mode::Poll {
                    status.mode = Mode::Poll;
                    self.wait_mode(job, Mode::Poll)?;
                }
                if !wait.next_check() {
                    break;
                }
            }
            if job.cancelled() || wait.closed() {
                break;
            }
            conn.refresh(&inbox.cfg.folder)?;
            self.scan(job, report, inbox, conn)?;
            if report.wait.as_ref().is_some_and(|w| w.matched > 0) {
                break;
            }
        }
        Ok(())
    }

    // 等待期间允许定时或手动创建地址。只对索引里没有的服务商地址查库，
    // 避免每封邮件重读整张地址表。POP3 仅等开始时选择的目标，仍可沿用其只读快照。
    fn resolve_delivery(
        &self,
        account: &str,
        cfg: &Settings,
        aliases: &mut Arc<AddressBook>,
        mail: &imap::Fetched,
    ) -> Result<Delivery> {
        let missing = mail
            .recipients
            .iter()
            .filter(|email| aliases.missing(cfg, email));
        let mut pending = false;
        if missing.clone().next().is_some() {
            let db = self.db()?;
            let mut query = db.prepare_cached(
                "SELECT id,state,deleted_at FROM mail_route_members WHERE email_key=? AND target_id=? AND id<>account_id",
            )?;
            let mut updates = Vec::new();
            let mut unknown = false;
            for email in missing {
                if let Some(address) = query
                    .query_row(params![email, account], Address::read)
                    .optional()?
                {
                    updates.push((email.clone(), address));
                } else {
                    unknown = true;
                }
            }
            if !updates.is_empty() {
                Arc::make_mut(aliases).entries.extend(updates);
            }
            if unknown {
                pending = db.prepare_cached(
                    "SELECT 1 FROM mail_job j JOIN mail_job_item i ON i.job_id=j.id
                     JOIN mail_receive_route r ON r.source_id=j.account_id AND r.active=1
                     WHERE r.target_id=? AND j.kind='CREATE_ALIAS' AND j.state='RUNNING' AND i.state IN ('SENDING','UNKNOWN') LIMIT 1")?
                    .exists([account])?;
            }
        }
        let target = aliases.destination(cfg, account, mail);
        // 旧资料中的同名直收邮箱和子地址归属不明，修正前不得按停用子地址跳过。
        if let (Some(issue), Some(key)) = (&aliases.direct_issue, &aliases.conflicting_key) {
            if mail.recipients.contains(key) {
                return Err(format!("{issue}，已保留收件进度").into());
            }
        }
        if matches!(target, Delivery::Disabled | Delivery::Removed) {
            return Ok(target);
        }
        if pending {
            return Err(
                "隐私地址正在创建，来信归属尚未确定。已保留收件进度，请在创建完成后重新收取".into(),
            );
        }
        if let Some(issue) = &aliases.direct_issue {
            if !matches!(target, Delivery::Child(_)) {
                return Err(format!("{issue}，已保留收件进度").into());
            }
        }
        Ok(target)
    }

    fn scan<S: imap::Transport>(
        &self,
        job: &Job,
        report: &mut Report,
        inbox: &mut Inbox,
        conn: &mut imap::Session<S>,
    ) -> Result<()> {
        let stopped = || job.cancelled() || job.wait().is_some_and(|w| w.closed());
        if stopped() {
            return Ok(());
        }
        let a = &job.account;
        let Inbox {
            cfg,
            current,
            aliases,
        } = inbox;
        let upper = conn.bounds().resume(Some((current.validity, current.next)));
        if changed(current, upper) {
            self.db()?.execute("UPDATE mail_cursor SET state='RANGE_CHANGED',updated_at=?3 WHERE account_id=?1 AND folder=?2",params![a,cfg.folder,now()])?;
            return Err("收件范围已变动，请先在主邮箱中验证并确认新起点".into());
        }
        let mut start = current.next;
        while start < upper.1 {
            if stopped() {
                return Ok(());
            }
            let Some(end) = conn.page_end(start, stopped)? else {
                return Ok(());
            };
            if stopped() {
                return Ok(());
            }
            let uids = conn.uids(start, end - 1)?;
            for uid in uids {
                if stopped() {
                    return Ok(());
                }
                let mut original = Original::new();
                let mut target = Ok(Delivery::Unmatched);
                let mail = conn.fetch_matching(
                    uid,
                    |mail| {
                        target = self.resolve_delivery(a, cfg, aliases, mail);
                        target.as_ref().is_ok_and(|d| d.alias(a).is_some())
                    },
                    |bytes| {
                        if !stopped() {
                            original
                                .protect(bytes, cfg.qq_inbox())
                                .map_err(|err| err.to_string())?;
                        }
                        Ok(())
                    },
                )?;
                if stopped() {
                    return Ok(());
                }
                if let Some(m) = mail {
                    if let Ok(Delivery::Child(alias)) = &target {
                        archive::index_legacy(self, alias, a, &m)?;
                    }
                    let mut db = self.db()?;
                    if stopped() {
                        return Ok(());
                    }
                    let tx = db.transaction()?;
                    let mut delivery = target?;
                    if aliases.revision != crate::routing::epoch(&tx)? {
                        *aliases = Arc::new(AddressBook::load(&tx, a, cfg)?);
                        let fresh = aliases.destination(cfg, a, &m);
                        if delivery.alias(a).is_none() && fresh.alias(a).is_some() {
                            return Err("地址状态已更新，已保留进度，请继续收件".into());
                        }
                        delivery = fresh;
                    }
                    let alias = delivery.alias(a);
                    let stored = if let Some(alias) = alias {
                        Archive {
                            job_id: Some(&job.id),
                            account: a,
                            alias,
                            folder: &cfg.folder,
                            validity: current.validity,
                            qq: cfg.qq(),
                        }
                        .store(&tx, Source::Imap(uid), &m, original)?
                    } else {
                        None
                    };
                    let matched = stored.is_some()
                        && job
                            .wait()
                            .zip(alias)
                            .is_some_and(|(w, alias)| match m.qq_received {
                                Some(receipt) if cfg.qq_inbox() => w.matches_qq(alias, receipt),
                                _ => w.matches(alias, m.internal_date),
                            });
                    advance(&tx, a, cfg, current.validity, uid + 1, matched)?;
                    if stopped() {
                        return Ok(());
                    }
                    tx.commit()?;
                    // 先提交再关闭另一条 QQ 连接，释放数据库锁后才能向界面发送进度。
                    if let Some(wait) = job.wait().filter(|_| matched) {
                        wait.close();
                    }
                    drop(db);
                    if let (Some(alias), Some(gpt)) = (alias, stored) {
                        record(report, alias, gpt, matched);
                    }
                    let progress = report.progress.get_or_insert_default();
                    progress.checked += 1;
                    progress.added = report.added;
                    match delivery {
                        Delivery::Disabled => progress.skipped_disabled += 1,
                        Delivery::Removed => progress.skipped_removed += 1,
                        Delivery::Unmatched => {
                            report.unmatched += 1;
                            progress.unmatched += 1;
                        }
                        _ if stored.is_none() => progress.duplicates += 1,
                        Delivery::Direct => progress.direct += 1,
                        Delivery::Fallback => {
                            progress.direct += 1;
                            progress.fallback_to_direct += 1;
                        }
                        Delivery::Child(_) => {}
                    }
                    self.publish_progress(job, *progress);
                    if matched {
                        return Ok(());
                    }
                }
            }
            // UID 允许空洞；只有本页查询及处理全部成功才越过尾部空洞。
            if stopped() {
                return Ok(());
            }
            advance(&*self.db()?, a, cfg, current.validity, end, false)?;
            start = end;
        }
        if !stopped() {
            advance(&*self.db()?, a, cfg, current.validity, upper.1, true)?;
            current.next = upper.1;
        }
        Ok(())
    }

    fn raw(&self, alias: &str, message: &str) -> Result<Zeroizing<Vec<u8>>> {
        let protected = self.read(|db| {
            Ok(db.prepare_cached(
                "SELECT c.protected_mime FROM mail_content c JOIN mail_message m ON m.id=c.message_id
                 WHERE m.id=? AND m.display_alias_id=? AND m.merged_into IS NULL AND c.format_version=1")?
                .query_row(params![message,alias], |r| r.get::<_,Vec<u8>>(0)).optional()?)
        })?;
        if let Some(bytes) = protected {
            if let Ok(raw) = vault::open(&bytes, message) {
                return Ok(raw);
            }
        }
        // 仅在主件不可用时逐份读取同组投递。每份都以自己的标识解密，再核对完整内容。
        let mut after = 0i64;
        loop {
            let candidate = self.read(|db| {
                Ok(db.prepare_cached(
                    "SELECT d.rowid,d.id,d.delivery_digest,c.protected_mime
                     FROM mail_message m JOIN mail_message d ON d.merged_into=m.id
                     JOIN mail_content c ON c.message_id=d.id AND c.format_version=1
                     WHERE m.id=?1 AND m.display_alias_id=?2 AND m.merged_into IS NULL
                     AND d.display_alias_id=?2 AND m.delivery_digest=d.delivery_digest AND d.rowid>?3
                     ORDER BY d.rowid LIMIT 1")?
                    .query_row(params![message,alias,after],|r|Ok((r.get::<_,i64>(0)?,r.get::<_,String>(1)?,
                        r.get::<_,Vec<u8>>(2)?,r.get::<_,Vec<u8>>(3)?))).optional()?)
            })?;
            let Some((row, id, digest, bytes)) = candidate else {
                return Err("此邮件没有可用的本机原件，请在原邮箱查看".into());
            };
            after = row;
            if let Ok(raw) = vault::open(&bytes, &id) {
                if archive::delivery_digest(&raw).as_slice() == digest {
                    return Ok(raw);
                }
            }
        }
    }
    pub(crate) fn detail(&self, alias: &str, message: &str) -> Result<Value> {
        let (complete, unread, summary_date): (bool, bool, Option<String>) = self.read(|db| {
            Ok(db.query_row(
                "SELECT content_state='COMPLETE',read_at=0,summary_date FROM mail_message WHERE id=?1 AND display_alias_id=?2 AND merged_into IS NULL",
                params![message, alias], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?)),
            )?)
        })?;
        let mut value = if complete {
            imap::detail(&self.raw(alias, message)?)?
        } else {
            json!({"body":"","attachments":[],"headers":{"date":summary_date}})
        };
        // 解析大原件时可能恰逢后台重新归档。提交已读和返回来源前在同一事务核对展示归属。
        let finish = |db: &Connection| -> Result<Value> {
            let tx = db.unchecked_transaction()?;
            if !self.read_only && unread {
                tx.prepare_cached("UPDATE mail_message SET read_at=?3,updated_at=?3 WHERE id=?1 AND display_alias_id=?2 AND merged_into IS NULL AND read_at=0")?
                    .execute(params![message,alias,now()])?;
            }
            let mut q = tx.prepare_cached(
                "SELECT account_id,received_at,receipt_login FROM mail_message
                 WHERE ((id=?1 AND merged_into IS NULL) OR merged_into=?1) AND display_alias_id=?2
                 ORDER BY id<>?1,received_at",
            )?;
            let rows = q
                .query_map(params![message, alias], |r| {
                    Ok(json!({"accountId":r.get::<_,String>(0)?,
                "receivedAt":r.get::<_,i64>(1)?,"address":r.get::<_,Option<String>>(2)?}))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            drop(q);
            if rows.is_empty() {
                return Err("邮件已移动或删除，请刷新后重新打开".into());
            }
            tx.commit()?;
            Ok(Value::Array(rows))
        };
        value["deliveries"] = if !self.read_only && unread {
            finish(&*self.db()?)?
        } else {
            self.read(finish)?
        };
        Ok(value)
    }
    pub(crate) fn save_part(
        &self,
        alias: &str,
        message: &str,
        part: &str,
        files: &dyn Files,
    ) -> Result<Value> {
        let raw = self.raw(alias, message)?;
        let saved = if part.is_empty() {
            files.save("邮件原件.eml", &raw)?
        } else {
            let (name, data) = imap::attachment(&raw, part)?;
            match data {
                std::borrow::Cow::Borrowed(bytes) => files.save(&name, bytes)?,
                std::borrow::Cow::Owned(bytes) => {
                    drop(raw);
                    files.save(&name, &Zeroizing::new(bytes))?
                }
            }
        };
        Ok(json!({"saved":saved}))
    }
}

fn record(report: &mut Report, alias: &str, gpt: bool, matched: bool) {
    *report.gpt_counts.entry(alias.to_owned()).or_default() += u32::from(gpt);
    *report.counts.entry(alias.to_owned()).or_default() += 1;
    report.added += 1;
    if let Some(status) = &mut report.wait {
        status.matched += u32::from(matched);
    }
}

fn advance(
    db: &Connection,
    account: &str,
    cfg: &Settings,
    validity: u32,
    next: u32,
    checked: bool,
) -> Result<()> {
    let updated = db.prepare_cached(
        "UPDATE mail_cursor SET next_uid=?4,updated_at=?5,last_checked_at=CASE WHEN ?6 THEN ?5 ELSE last_checked_at END
        WHERE account_id=?1 AND folder=?2 AND uid_validity=?3 AND next_uid<=?4 AND state='READY'
        AND EXISTS(SELECT 1 FROM mail_address WHERE id=?1 AND state='ACTIVE' AND deleted_at=0 AND revision=?7)",
    )?.execute(params![account, cfg.folder, validity, next, now(), checked, cfg.revision])?;
    if updated != 1 {
        return Err("邮箱设置已变化，已停止本次收件".into());
    }
    Ok(())
}

pub fn messages(
    db: &Connection,
    alias: &str,
    job_id: Option<&str>,
    query: &str,
    unread: bool,
    gpt_only: bool,
    page: (u32, u32),
) -> Result<Value> {
    let view = db.unchecked_transaction()?;
    let result = message_page(&view, alias, job_id, query, unread, gpt_only, page)?;
    view.commit()?;
    Ok(result)
}

// 首次打开归档时与地址统计共享读事务，避免其他窗口在两栏查询之间改动邮件。
fn message_page(
    view: &rusqlite::Transaction<'_>,
    alias: &str,
    job_id: Option<&str>,
    query: &str,
    unread: bool,
    gpt_only: bool,
    (offset, limit): (u32, u32),
) -> Result<Value> {
    if query.len() > 500 {
        return Err("搜索词过长".into());
    }
    let q = query.trim();
    // With both partial indexes eligible, scanning display_unread would recompute
    // the virtual classification for every unread row, including unrelated mail.
    let index = match (job_id, gpt_only) {
        (Some(_), _) => " INDEXED BY receipt_messages",
        (None, true) => " INDEXED BY display_gpt",
        _ => "",
    };
    let mut filter =
        format!(" FROM mail_message{index} WHERE display_alias_id=?1 AND merged_into IS NULL");
    let mut args: Vec<&dyn rusqlite::ToSql> = vec![&alias];
    if gpt_only {
        filter.push_str(" AND gpt_related=1");
    }
    if unread {
        filter.push_str(" AND read_at=0");
    }
    if !q.is_empty() {
        filter.push_str(
            " AND (instr(lower(sender),lower(?2))>0 OR instr(lower(subject),lower(?2))>0)",
        );
        args.push(&q);
    }
    if job_id.is_some() {
        filter.push_str(" AND receive_job_id=?");
        args.push(&job_id);
    }
    let filter_args = args.len();
    let mut stmt = view.prepare_cached(&format!(
        "SELECT id,sender,subject,received_at,read_at,size_bytes,has_attachment,content_state,gpt_related
         {filter} ORDER BY received_at DESC,id DESC LIMIT ? OFFSET ?"
    ))?;
    args.push(&limit);
    args.push(&offset);
    let items = stmt
        .query_map(args.as_slice(), |r| {
            Ok(json!({
                "id": r.get_ref(0)?.as_str()?, "sender": r.get_ref(1)?.as_str()?,
                "subject": r.get_ref(2)?.as_str()?, "receivedAt": r.get::<_,i64>(3)?,
                "readAt": r.get::<_,i64>(4)?, "size": r.get::<_,i64>(5)?,
                "hasAttachment": r.get::<_,bool>(6)?, "contentState": r.get_ref(7)?.as_str()?,
                "gptRelated": r.get::<_,bool>(8)?
            }))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    drop(stmt);
    let (total, unread_count): (usize, usize) =
        if job_id.is_some() && offset == 0 && items.len() < limit as usize {
            // 不足一页已取齐，复用本次查询的已读状态，不再次扫描搜索条件。
            (
                items.len(),
                items.iter().filter(|item| item["readAt"] == 0).count(),
            )
        } else {
            let counts = if unread {
                format!("SELECT count(*),count(*){filter}")
            } else if job_id.is_none() && !gpt_only && q.is_empty() {
                format!("SELECT (SELECT count(*){filter}),(SELECT count(*){filter} AND read_at=0)")
            } else {
                format!("SELECT count(*),count(*) FILTER (WHERE read_at=0){filter}")
            };
            view.prepare_cached(&counts)?
                .query_row(&args[..filter_args], |r| Ok((r.get(0)?, r.get(1)?)))?
        };
    let mut page = json!({"total":total,"unread":unread_count});
    page["items"] = Value::Array(items);
    Ok(page)
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    #[test]
    fn duck_routing_precedes_direct_for_qq_and_netease() {
        for (host, login, direct) in [
            ("imap.qq.com", "me@qq.com", false),
            ("imap.163.com", "me@163.com", true),
        ] {
            let settings = Settings {
                host: host.into(),
                login: login.into(),
                folder: "INBOX".into(),
                revision: 1,
            };
            let mut map = AddressBook::default();
            map.entries.extend([
                (login.into(), Address::Active("owner".into())),
                ("one@duck.com".into(), Address::Active("one".into())),
                ("two@duck.com".into(), Address::Active("two".into())),
                (
                    "legacy@example.org".into(),
                    Address::Active("legacy".into()),
                ),
                ("removed@example.org".into(), Address::Removed),
            ]);
            let route = |emails: &[&str]| {
                let header = format!("To: {}\r\n\r\n", emails.join(", "));
                map.destination(
                    &settings,
                    "owner",
                    &imap::mime::metadata(header.as_bytes(), None, 0),
                )
            };
            assert_eq!(route(&[login]), Delivery::Direct);
            assert_eq!(
                route(&[]),
                if direct {
                    Delivery::Direct
                } else {
                    Delivery::Unmatched
                }
            );
            assert_eq!(
                route(&[login, "ONE@Duck.com", "one@duck.com"]),
                Delivery::Child("one".into())
            );
            assert_eq!(route(&[login, "missing@duck.com"]), Delivery::Fallback);
            assert_eq!(
                route(&[login, "one@duck.com", "missing@duck.com"]),
                Delivery::Child("one".into())
            );
            assert_eq!(
                route(&[login, "one@duck.com", "two@duck.com"]),
                Delivery::Fallback
            );
            assert_eq!(
                route(&["legacy@example.org", login]),
                Delivery::Child("legacy".into())
            );
            assert_eq!(
                route(&["removed@example.org", login, "one@duck.com"]),
                Delivery::Removed
            );
            let header=format!("Received: from relay.duckduckgo.com by mail.qq.com for <{login}>; Thu, 24 Dec 2026 23:11:59 +0800\r\nTo: {login}\r\n\r\n");
            let mail = imap::mime::metadata(header.as_bytes(), None, 0);
            assert!(mail.duck_relay);
            assert_eq!(
                map.destination(&settings, "owner", &mail),
                Delivery::Fallback
            );
        }
    }

    #[cfg(windows)]
    pub(crate) fn wait_mailbox(service: &str) -> (tempfile::TempDir, Arc<Mailbox>, String) {
        use crate::tests::{call, ready};
        let dir = tempfile::tempdir().unwrap();
        let m = Mailbox::open(dir.path(), true, |_| {}).unwrap();
        let alias = if service == storage::NETEASE {
            m.add_163_with(
                "owner@163.com",
                String::new(),
                Zeroizing::new("fixture".into()),
                |_, _, _, _| Ok((45, 54)),
            )
            .unwrap()
        } else {
            let (owner, address) = match service {
                "DUCK" => ("owner@qq.com", "note@duck.com"),
                "ICLOUD" => ("owner@icloud.com", "note@icloud.com"),
                _ => panic!("unexpected service"),
            };
            let account = call(
                &m,
                json!({"action":"saveAccount","service":service,"email":owner}),
            );
            let key = account["id"].as_str().unwrap();
            let alias = call(
                &m,
                json!({"action":"saveAlias","accountId":key,"email":address}),
            );
            ready(&m, key, "IMAP");
            alias
        };
        (dir, m, alias["id"].as_str().unwrap().to_owned())
    }

    fn sample_account(service: &str) -> storage::Account {
        let (email, login, folder) = match service {
            "DUCK" => ("work@qq.com", "work@qq.com", "Project"),
            "ICLOUD" => ("contact@example.test", "inbox@icloud.com", "INBOX"),
            _ => ("work@163.com", "work@163.com", "INBOX"),
        };
        serde_json::from_value(
            json!({"service":service, "email":email, "imapLogin":login, "folder":folder}),
        )
        .unwrap()
    }

    #[test]
    fn add_later_has_one_direct_address_and_no_credentials_or_cursor() {
        use crate::tests::{call, NoFiles};
        let dir = tempfile::tempdir().unwrap();
        let m = Mailbox::open(dir.path(), true, |_| {}).unwrap();
        for service in ["DUCK", "ICLOUD", "NETEASE163"] {
            let a = sample_account(service);
            let mut request = json!({"action":"addAccount","service":service,"email":a.address.email,
                "imapLogin":a.imap_login,"folder":a.folder,"mode":"later"});
            let result = call(&m, request.clone());
            let key = result["id"].as_str().unwrap();
            assert!(m.handle(request.clone(), &NoFiles).is_err());
            let snapshot = call(&m, json!({"action":"snapshot"}));
            let rows: Vec<_> = snapshot["aliases"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|row| row["accountId"] == key)
                .collect();
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0]["id"], key);
            assert_eq!(rows[0]["email"], a.imap_login);
            let db = m.db().unwrap();
            assert!(cursor(&db, key, &a.folder).unwrap().is_none());
            let count: i64 = db.query_row(
                "SELECT COUNT(*) FROM mail_auth WHERE account_id=? AND status='PENDING' AND length(protected_value)=0",
                [key], |r| r.get(0),
            ).unwrap();
            assert_eq!(count, 2);
            drop(db);
            request["email"] = json!("another@163.com");
            request["imapLogin"] = request["email"].clone();
            request["secret"] = json!("not-allowed");
            assert!(m.handle(request.clone(), &NoFiles).is_err());
            request["mode"] = json!("verify");
            assert!(m.handle(request, &NoFiles).is_err());
            for (operation, secret) in [("update", ""), ("test", "unwanted")] {
                let request = json!({"action":"authorize","accountId":key,"channel":"IMAP",
                    "operation":operation,"revision":1,"secret":secret});
                assert!(m.handle(request, &NoFiles).is_err());
            }
        }
        assert_eq!(
            call(&m, json!({"action":"snapshot"}))["accounts"]
                .as_array()
                .unwrap()
                .len(),
            3
        );
    }

    #[test]
    fn new_account_validates_before_connect_and_rechecks_before_commit() {
        let (_dir, m, _, _) = crate::tests::setup();
        let mut a = sample_account("ICLOUD");
        a.imap_login = "short".into();
        assert!(m
            .add_verified(&a, Zeroizing::new("fixture".into()), |_, _, _, _| panic!(
                "invalid login"
            ))
            .is_err());
        a.imap_login = "owner@qq.com".into();
        assert!(m
            .add_verified(&a, Zeroizing::new("fixture".into()), |_, _, _, _| panic!(
                "duplicate login"
            ))
            .is_err());
        let a = sample_account("DUCK");
        let before = crate::tests::call(&m, json!({"action":"snapshot"}));
        assert!(m
            .add_verified(&a, Zeroizing::new("fixture".into()), |_, _, _, _| Err(
                "offline".into()
            ))
            .is_err());
        assert_eq!(before, crate::tests::call(&m, json!({"action":"snapshot"})));
        let result = m.add_verified(&a, Zeroizing::new("fixture".into()), |_, _, _, _| {
            m.add_account(sample_account("DUCK"), None).unwrap();
            Ok((8, 100))
        });
        assert!(result.is_err());
        let db = m.db().unwrap();
        let remaining: i64 = db
            .query_row(
                "SELECT count(*) FROM mail_address WHERE email_key='work@qq.com'",
                [],
                |r| r.get(0),
            )
            .unwrap();
        assert_eq!(remaining, 1);
        assert!(!db
            .prepare("SELECT 1 FROM mail_cursor")
            .unwrap()
            .exists([])
            .unwrap());
    }

    #[test]
    #[cfg(windows)]
    fn verified_163_rechecks_and_atomically_releases_only_an_unused_legacy_login() {
        use crate::tests::call;
        let (_dir, m, _, _) = crate::tests::setup();
        let net = sample_account(storage::NETEASE);
        let cloud = call(
            &m,
            json!({"action":"saveAccount","service":"ICLOUD","email":net.address.email}),
        );
        let id = cloud["id"].as_str().unwrap();
        let secret = || Zeroizing::new("fixture".to_owned());
        let status = || {
            m.db()
                .unwrap()
                .query_row(
                    "SELECT imap_login_state FROM mail_account WHERE id=?",
                    [id],
                    |r| r.get::<_, String>(0),
                )
                .unwrap()
        };
        assert!(m
            .add_verified(&net, secret(), |_, _, _, _| Err("offline".into()))
            .is_err());
        assert_eq!(status(), "LEGACY");
        let conflict = m.add_verified(&net, secret(), |_, _, _, _| {
            m.db()
                .unwrap()
                .execute(
                    "UPDATE mail_address SET revision=revision+1 WHERE id=?",
                    [id],
                )
                .unwrap();
            Ok((45, 54))
        });
        assert!(conflict.unwrap_err().to_string().contains("资料已变化"));
        assert_eq!(status(), "LEGACY");
        m.db().unwrap().execute_batch(
            "CREATE TEMP TRIGGER reject_net BEFORE INSERT ON mail_account WHEN NEW.service='NETEASE163'
             BEGIN SELECT RAISE(ABORT,'fixture'); END;"
        ).unwrap();
        assert!(m
            .add_verified(&net, secret(), |_, _, _, _| Ok((45, 54)))
            .is_err());
        assert_eq!(status(), "LEGACY");
        m.db()
            .unwrap()
            .execute_batch("DROP TRIGGER reject_net")
            .unwrap();
        let result = m
            .add_verified(&net, secret(), |_, _, _, _| Ok((45, 54)))
            .unwrap();
        let net_id = result["id"].as_str().unwrap();
        assert_eq!(status(), "REVIEW");
        assert!(m
            .authorize_with(id, "IMAP", secret(), None, None, |_, _, _, _| panic!(
                "pending login"
            ))
            .is_err());
        call(
            &m,
            json!({"action":"saveAccount","service":"ICLOUD","id":id,"email":net.address.email,
            "revision":3,"imapLogin":"actual@icloud.com"}),
        );
        m.authorize_with(id, "IMAP", secret(), None, None, |_, login, _, _| {
            assert_eq!(login, "actual@icloud.com");
            Ok((8, 200).into())
        })
        .unwrap();
        let db = m.db().unwrap();
        assert_eq!(cursor(&db, id, "INBOX").unwrap().unwrap().next, 200);
        assert_eq!(cursor(&db, net_id, "INBOX").unwrap().unwrap().next, 54);
    }

    #[test]
    fn cancel_shared_verification_before_commit() {
        let (_dir, m, _, _) = crate::tests::setup();
        let request = id();
        let key = format!("verifyAccount:{request}");
        let result = m.probe_account(&request, false, |progress| {
            progress("AUTH")?;
            m.cancel(&key).unwrap();
            Ok((3, 20))
        });
        assert!(result.unwrap_err().contains("取消验证"));
        assert!(m.cancel(&key).is_err());
    }

    #[cfg(windows)]
    #[cfg(windows)]
    #[test]
    fn pending_mailboxes_start_at_verification_and_ignore_obsolete_failures() {
        use crate::tests::call;
        for service in ["DUCK", "ICLOUD", "NETEASE163"] {
            let dir = tempfile::tempdir().unwrap();
            let m = Mailbox::open(dir.path(), true, |_| {}).unwrap();
            let row = m.add_account(sample_account(service), None).unwrap();
            assert_eq!(row["imapStatus"], "PENDING");
            let key = row["id"].as_str().unwrap();
            let snapshot = || call(&m, json!({"action":"snapshot"}));
            let revision = snapshot()["accounts"][0]["revision"].as_i64().unwrap();
            let update = |rev, value: &str| {
                m.authorize_with(
                    key,
                    "IMAP",
                    Zeroizing::new(value.to_owned()),
                    None,
                    Some(rev),
                    |_, _, _, _| Ok((17, 500).into()),
                )
                .unwrap()["revision"]
                    .as_i64()
                    .unwrap()
            };
            let rev = update(revision, "first");
            let test = |reject: bool| {
                m.authorize_with(
                    key,
                    "IMAP",
                    Zeroizing::new(String::new()),
                    None,
                    Some(rev),
                    |_, _, _, _| {
                        if reject {
                            // 复测返回前另一窗口已成功换码，原凭据的失败不能覆盖新状态。
                            update(rev, "replacement");
                            Err(imap::AUTH_ERROR.into())
                        } else {
                            Err("offline".into())
                        }
                    },
                )
            };
            assert!(test(false).is_err());
            assert_eq!(snapshot()["accounts"][0]["imapStatus"], "READY");
            assert!(test(true).is_err());
            let data = snapshot();
            assert_eq!(data["accounts"][0]["imapStatus"], "READY");
            assert_eq!(data["accounts"][0]["serviceStatus"], "PENDING");
            assert_eq!(data["jobs"], json!([]));
            let db = m.db().unwrap();
            let folder = sample_account(service).folder;
            assert_eq!(cursor(&db, key, &folder).unwrap().unwrap().next, 500);
            assert_eq!(
                provider::secret(&db, key, "IMAP").unwrap().as_str(),
                "replacement"
            );
        }
    }

    #[cfg(windows)]
    #[test]
    fn verified_add_and_rotate_preserve_position_and_reject_stale_updates() {
        use crate::tests::call;
        for service in ["DUCK", "ICLOUD", "NETEASE163"] {
            let dir = tempfile::tempdir().unwrap();
            let m = Mailbox::open(dir.path(), true, |_| {}).unwrap();
            let a = sample_account(service);
            let row = m
                .add_verified(
                    &a,
                    Zeroizing::new("fixture".into()),
                    |host, login, _, folder| {
                        assert_eq!(host, storage::host(service).unwrap());
                        assert_eq!(login, a.imap_login);
                        assert_eq!(folder, a.folder);
                        Ok((7, 43))
                    },
                )
                .unwrap();
            let key = row["id"].as_str().unwrap();
            let snap = call(&m, json!({"action":"snapshot"}));
            assert_eq!(snap["aliases"].as_array().unwrap().len(), 1);
            assert_eq!(snap["accounts"][0]["imapStatus"], "READY");
            let revision = snap["accounts"][0]["revision"].as_i64().unwrap();
            let rotate = |value: &str, rev: i64, valid: bool| {
                m.authorize_with(
                    key,
                    "IMAP",
                    Zeroizing::new(value.to_owned()),
                    None,
                    Some(rev),
                    |_, _, _, _| {
                        if valid {
                            Ok((7, 100).into())
                        } else {
                            Err(imap::AUTH_ERROR.into())
                        }
                    },
                )
            };
            assert!(rotate("wrong", revision, false).is_err());
            assert_eq!(
                provider::secret(&m.db().unwrap(), key, "IMAP")
                    .unwrap()
                    .as_str(),
                "fixture"
            );
            assert_eq!(
                rotate("new", revision, true).unwrap()["revision"],
                revision + 1
            );
            assert!(rotate("stale", revision, true).is_err());
            drop(m);
            let reopened = Mailbox::open(dir.path(), true, |_| {}).unwrap();
            let db = reopened.db().unwrap();
            assert_eq!(provider::secret(&db, key, "IMAP").unwrap().as_str(), "new");
            assert_eq!(cursor(&db, key, &a.folder).unwrap().unwrap().next, 43);
        }
    }

    #[test]
    fn cancelling_163_during_examine_discards_the_successful_probe() {
        let (_dir, m, _, _) = crate::tests::setup();
        let before = crate::tests::call(&m, json!({"action":"snapshot"}));
        let request = id();
        let task = format!("verify163:{request}");
        let result = m.add_163_with(
            "studio@163.com",
            String::new(),
            Zeroizing::new("dummy".into()),
            |_, _, _, _| {
                m.probe_account(&request, true, |progress| {
                    progress("AUTH")?;
                    progress("INBOX")?;
                    assert!(m.cancel(&task).is_ok());
                    Ok((50, 90))
                })
            },
        );
        assert!(result.unwrap_err().to_string().contains("取消验证"));
        assert!(m.cancel(&task).is_err());
        assert_eq!(before, crate::tests::call(&m, json!({"action":"snapshot"})));
    }

    #[test]
    fn invalid_or_failed_163_validation_cannot_create_a_partial_address() {
        let (_dir, m, _, _) = crate::tests::setup();
        let before = crate::tests::call(&m, json!({"action":"snapshot"}));
        for email in [
            "owner@qq.com",
            "owner@163.com.test",
            "@163.com",
            "person@126.com",
        ] {
            assert!(m
                .add_163_with(
                    email,
                    "".into(),
                    Zeroizing::new("fake".into()),
                    |_, _, _, _| panic!("no connection expected")
                )
                .is_err());
        }
        for (address, secret) in [("user@163.com", ""), ("user@163.com", "bad\nsecret")] {
            assert!(m
                .handle(
                    json!({"action":"add163","email":address,"secret":secret}),
                    &crate::tests::NoFiles
                )
                .is_err());
        }
        let failure = m.add_163_with(
            "person@163.com",
            "".into(),
            Zeroizing::new("fake".into()),
            |_, _, _, _| Err(imap::AUTH_ERROR.into()),
        );
        assert_eq!(failure.unwrap_err().to_string(), imap::AUTH_ERROR);
        assert_eq!(before, crate::tests::call(&m, json!({"action":"snapshot"})));
    }

    #[cfg(windows)]
    #[test]
    fn netease_reverification_clamps_only_inferred_tail_in_the_same_uidvalidity() {
        let (_dir, m, alias) = wait_mailbox(storage::NETEASE);
        let position = || cursor(&m.db().unwrap(), &alias, "INBOX").unwrap().unwrap();
        let check = |validity, confirm| {
            let (session, _) = imap::tests::open_163(&format!(
                "* 1 EXISTS\r\n* OK [UIDVALIDITY {validity}] valid\r\na3 OK examined\r\n\
                * 1 FETCH (UID 30)\r\na4 OK tail\r\n"
            ));
            m.authorize_with(
                &alias,
                "IMAP",
                Zeroizing::new(String::new()),
                confirm,
                None,
                |_, _, _, _| Ok(session.bounds()),
            )
            .unwrap()
        };
        assert!(check(45, None)["needsReset"].is_null());
        assert_eq!(position().next, 54);
        assert_eq!(position().state, "READY");
        let changed = check(46, None);
        assert_eq!(changed["needsReset"], true);
        assert_eq!(changed["nextUid"], 31);
        assert_eq!(position().next, 54);
        assert_eq!(position().state, "RANGE_CHANGED");
        assert_eq!(check(46, Some((46, 31)))["needsReset"], Value::Null);
        assert_eq!(position().next, 31);
        assert_eq!(position().state, "READY");
        let (session, _) = imap::tests::open_163(
            "* 1 EXISTS\r\n* OK [UIDVALIDITY 46] valid\r\n* OK [UIDNEXT 20] next\r\na3 OK examined\r\n"
        );
        let reply = m
            .authorize_with(
                &alias,
                "IMAP",
                Zeroizing::new(String::new()),
                None,
                None,
                |_, _, _, _| Ok(session.bounds()),
            )
            .unwrap();
        assert_eq!(reply["needsReset"], true);
        assert_eq!(position().next, 31);
    }

    #[cfg(windows)]
    #[test]
    fn netease_manual_receive_skips_empty_uid_ranges_and_keeps_progress_after_deletion() {
        use crate::jobs::{self, Reservation, Work};
        let (_dir, m, alias) = wait_mailbox(storage::NETEASE);
        let position = || cursor(&m.db().unwrap(), &alias, "INBOX").unwrap().unwrap();
        let receive = |replies: &str, success: bool| {
            let Reservation::Started(job) = jobs::reserve(
                &m.db().unwrap(),
                Work::Receive {
                    alias_id: alias.clone(),
                },
                &id(),
                0,
            )
            .unwrap() else {
                panic!("receive did not start")
            };
            let mut report = Report::default();
            let (session, output) = imap::tests::open_163(replies);
            let result = m.receive_with(&job, &mut report, |_, _, _, _| Ok(session));
            assert_eq!(result.is_ok(), success, "{result:?}");
            m.finish(&job, report, result).unwrap();
            String::from_utf8(output.take()).unwrap()
        };
        let empty = "* 0 EXISTS\r\n* OK [UIDVALIDITY 45] valid\r\na3 OK examined\r\n";
        assert!(!receive(empty, true).contains("SEARCH"));
        assert_eq!(position().next, 54);
        let examined = "* 1 EXISTS\r\n* OK [UIDVALIDITY 45] valid\r\na3 OK examined\r\n* 1 FETCH (UID 1521371011)\r\na4 OK tail\r\n";
        let incomplete = format!("{examined}* SEARCH 1521371011\r\na5 OK search\r\n");
        assert!(receive(&incomplete, false).contains("UID FETCH 1521371011 "));
        assert_eq!(position().next, 54);
        let h = "Subject: fixture\r\n\r\n";
        let raw = format!("{h}message\r\n");
        let replies = format!(
            "{examined}* SEARCH 53 1521371011 1521371012\r\na5 OK search\r\n\
            * 1 FETCH (UID 1521371011 RFC822.SIZE {} BODY[HEADER.FIELDS (SUBJECT)]<0> {{{}}}\r\n{h})\r\na6 OK headers\r\n\
            * 1 FETCH (BODY[]<0> {{{}}}\r\n{raw} UID 1521371011)\r\na7 OK body\r\n",
            raw.len(), h.len(), raw.len()
        );
        let wire = receive(&replies, true);
        assert_eq!(wire.matches("UID SEARCH").count(), 1);
        assert!(wire.contains("UID SEARCH UID 54:1521371011"));
        assert!(!wire.contains("UID FETCH 53 ") && !wire.contains("UID FETCH 1521371012 "));
        assert_eq!(position().next, 1_521_371_012);
        assert_eq!(
            crate::tests::call(&m, json!({"action":"messages","aliasId":alias}))["total"],
            1
        );
        assert!(!receive(empty, true).contains("SEARCH"));
        assert_eq!(position().next, 1_521_371_012);
        receive(&empty.replace("VALIDITY 45", "VALIDITY 46"), false);
        assert_eq!(position().state, "RANGE_CHANGED");
        assert_eq!(position().next, 1_521_371_012);
    }

    #[cfg(windows)]
    #[test]
    fn direct_163_keeps_one_address_and_receives_hidden_recipients_after_baseline() {
        use crate::jobs::{self, Reservation, Work};
        use crate::tests::{call, NoFiles};
        let dir = tempfile::tempdir().unwrap();
        let m = Mailbox::open(dir.path(), true, |_| {}).unwrap();
        let snapshot = || call(&m, json!({"action":"snapshot"}));
        let create = || {
            m.add_163_with(
                " Paper@163.COM ",
                "日志".into(),
                Zeroizing::new("test-only-code".into()),
                |host, login, _, folder| {
                    assert_eq!(
                        (host, login, folder),
                        ("imap.163.com", "paper@163.com", "INBOX")
                    );
                    Ok((45, 60))
                },
            )
        };
        let reply = create().unwrap();
        let id = reply["id"].as_str().unwrap();
        let data = snapshot();
        assert_eq!(data["accounts"].as_array().unwrap().len(), 1);
        assert_eq!(data["aliases"].as_array().unwrap().len(), 1);
        assert_eq!(data["aliases"][0]["id"], id);
        assert_eq!(data["aliases"][0]["accountId"], id);
        assert_eq!(data["aliases"][0]["email"], "paper@163.com");
        assert_eq!(data["accounts"][0]["imapStatus"], "READY");
        assert_eq!(data["accounts"][0]["lastCheckedAt"], 0);
        assert_eq!(data["jobs"], json!([]));
        assert!(!data.to_string().contains("test-only-code"));
        assert_eq!(
            call(&m, json!({"action":"messages","aliasId":id}))["total"],
            0
        );
        assert!(m
            .add_163_with(
                "paper@163.com",
                "".into(),
                Zeroizing::new("dummy".into()),
                |_, _, _, _| panic!("duplicate address")
            )
            .is_err());
        for item in [
            json!({"action":"saveAlias","accountId":id,"email":"other@163.com"}),
            json!({"action":"create","accountId":id,"count":1,"label":"","requestId":"no-create"}),
            json!({"action":"saveSchedule","accountId":id,"enabled":true,"cron":"0 0 9 * * *","zone":"UTC","count":1,"revision":0}),
            json!({"action":"authorize","channel":"SERVICE","accountId":id,"secret":"invalid token"}),
            json!({"action":"saveAccount","service":"NETEASE163","email":"paper@163.com","revision":1,"id":id,"folder":"Junk"}),
            json!({"action":"saveAccount","service":"NETEASE163","email":"paper@163.com","revision":1,"id":id,"imapLogin":"another@163.com"}),
        ] {
            assert!(m.handle(item, &NoFiles).is_err())
        }
        assert_eq!(snapshot(), data);
        m.authorize_with(
            id,
            "IMAP",
            Zeroizing::new("updated".into()),
            None,
            None,
            |_, _, _, _| Ok((45, 80).into()),
        )
        .unwrap();
        let Reservation::Started(job) = jobs::reserve(
            &m.db().unwrap(),
            Work::Receive {
                alias_id: id.to_owned(),
            },
            "test",
            0,
        )
        .unwrap() else {
            panic!()
        };
        let mut response = String::from("* SEARCH 20 59 60 77 81\r\na3 OK search\r\n");
        for (cmd, uid, header) in [
            (
                4,
                60,
                "From: OpenAI <notice@example.test>\r\nSubject: receipt",
            ),
            (
                6,
                77,
                "From: News <news@example.test>\r\nTo: other@example.test\r\nSubject: news",
            ),
        ] {
            let h = format!("{header}\r\n\r\n");
            let raw = format!("{h}Body {uid}\r\n");
            response+=&format!("* 1 FETCH (UID {uid} RFC822.SIZE {} BODY[HEADER.FIELDS (FROM SUBJECT)]<0> {{{}}}\r\n{h})\r\na{cmd} OK headers\r\n",raw.len(),h.len());
            response += &format!(
                "* 1 FETCH (BODY[]<0> {{{}}}\r\n{raw} UID {uid})\r\na{} OK body\r\n",
                raw.len(),
                cmd + 1
            );
        }
        let (session, output) = imap::tests::open(&response);
        let mut report = Report::default();
        m.receive_with(&job, &mut report, |host, login, secret, folder| {
            assert_eq!(
                (host, login, secret, folder),
                ("imap.163.com", "paper@163.com", "updated", "INBOX")
            );
            Ok(session)
        })
        .unwrap();
        let sent = String::from_utf8(output.borrow().clone()).unwrap();
        assert!(sent.contains("UID SEARCH UID 60:80"));
        assert_eq!(sent.matches("BODY.PEEK[]").count(), 2);
        assert_eq!(
            (report.added, report.unmatched, report.gpt_counts[id]),
            (2, 0, 1)
        );
        m.finish(&job, report, Ok(())).unwrap();
        let unread = || call(&m, json!({"action":"unreadCounts","aliasIds":[id]}));
        assert_eq!(unread()[id], 2);
        let job_id = &snapshot()["jobs"][0]["id"];
        assert_eq!(
            call(&m, json!({"action":"jobDetail","jobId":job_id}))["gptCounts"][id],
            1
        );
        assert_eq!(
            call(
                &m,
                json!({"action":"jobDetail","jobId":job_id,"aliasId":id})
            ),
            json!({"count":2,"gpt":1,"added":2})
        );
        let list = call(&m, json!({"action":"messages","aliasId":id,"gptOnly":true}));
        assert_eq!(list["total"], 1);
        let key = &list["items"][0]["id"];
        assert!(m
            .handle(
                json!({"action":"detail","aliasId":"other","messageId":key}),
                &NoFiles
            )
            .is_err());
        let read = call(&m, json!({"action":"detail","aliasId":id,"messageId":key}));
        assert!(read["body"].as_str().unwrap().contains("Body 60"));
        assert_eq!(
            call(
                &m,
                json!({"action":"messages","aliasId":id,"gptOnly":true,"unreadOnly":true})
            )["total"],
            0
        );
        assert_eq!(
            call(&m, json!({"action":"messages","aliasId":id}))["total"],
            2
        );
        for op in ["disable", "enable", "remove", "restore"] {
            let rev = &snapshot()["accounts"][0]["revision"];
            let result = call(
                &m,
                json!({"action":"change","operation":op,"items":[{"id":id,"revision":rev}]}),
            );
            assert_eq!(result["results"][0]["state"], "OK");
            let data = snapshot();
            for field in ["label", "state", "revision", "email", "deletedAt"] {
                assert_eq!(data["accounts"][0][field], data["aliases"][0][field]);
            }
        }
        assert_eq!(unread()[id], 1);
        assert_eq!(
            cursor(&m.db().unwrap(), id, "INBOX").unwrap().unwrap().next,
            81
        );
    }
    #[cfg(windows)]
    #[test]
    fn initial_examine_retest_and_explicit_reset_preserve_mail_position() {
        let (_d, m, a, _) = crate::tests::setup();
        let check = |token: &str, confirm, result: std::result::Result<(u32, u32), String>| {
            m.authorize_with(
                &a,
                "IMAP",
                Zeroizing::new(token.to_owned()),
                confirm,
                None,
                |host, login, _, folder| {
                    assert_eq!(
                        (host, login, folder),
                        ("imap.qq.com", "owner@qq.com", "INBOX")
                    );
                    result.map(Into::into)
                },
            )
        };
        let position = || cursor(&m.db().unwrap(), &a, "INBOX").unwrap().unwrap().next;
        check("sample", None, Ok((45, 20))).unwrap();
        check("", None, Ok((45, 26))).unwrap();
        assert_eq!(position(), 20);
        assert_eq!(check("", None, Ok((46, 29))).unwrap()["needsReset"], true);
        assert_eq!(
            check("", Some((46, 29)), Ok((46, 31))).unwrap()["needsReset"],
            true
        );
        assert_eq!(position(), 20);
        check("", Some((46, 31)), Ok((46, 31))).unwrap();
        assert_eq!(position(), 31);
        let snapshot = || crate::tests::call(&m, json!({"action":"snapshot"}));
        assert!(check("wrong", None, Err(imap::AUTH_ERROR.into())).is_err());
        assert_eq!(snapshot()["accounts"][0]["imapStatus"], "READY");
        assert!(check("", None, Err(imap::AUTH_ERROR.into())).is_err());
        assert_eq!(snapshot()["accounts"][0]["imapStatus"], "REAUTH");
        assert_eq!(snapshot()["jobs"], json!([]));
        assert_eq!(snapshot()["accounts"][0]["lastCheckedAt"], 0);
    }
    #[test]
    fn icloud_routes_known_and_ambiguous_addresses_consistently() {
        let cfg = Settings {
            host: "imap.mail.me.com".into(),
            login: "owner@icloud.com".into(),
            folder: "INBOX".into(),
            revision: 1,
        };
        let mut book = AddressBook::default();
        for s in ["a", "b"] {
            book.entries
                .insert(format!("{s}@icloud.com"), Address::Active(s.into()));
        }
        for (to, expected) in [
            (
                "A@icloud.com, owner@icloud.com",
                Delivery::Child("a".into()),
            ),
            ("a@icloud.com, b@icloud.com", Delivery::Fallback),
            ("new@icloud.com", Delivery::Fallback),
            ("other@example.org", Delivery::Unmatched),
        ] {
            let mail = imap::mime::metadata(format!("To: {to}\r\n\r\n").as_bytes(), None, 0);
            assert_eq!(book.destination(&cfg, "owner", &mail), expected);
        }
    }
    #[test]
    fn baseline_must_not_move_backwards() {
        let c = Cursor {
            validity: 7,
            next: 401,
            initialized: 1,
            state: "READY".into(),
        };
        assert!(!changed(&c, (7, 401)));
        assert!(!changed(&c, (7, 403)));
        assert!(changed(&c, (6, 404)));
        assert!(changed(&c, (7, 400)));
    }
}
