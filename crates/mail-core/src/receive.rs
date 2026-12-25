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
use std::{collections::HashMap, sync::Arc};
use zeroize::Zeroizing;

mod archive;
pub(crate) mod delete;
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

    // 转发信常同时带有主地址与原始 Duck 地址。无法唯一识别时不能落入直收箱。
    fn destination<'a>(
        &self,
        owner: &'a str,
        aliases: &'a HashMap<String, String>,
        mail: &imap::Fetched,
    ) -> Option<&'a str> {
        let netease = self.host == storage::NETEASE_HOST;
        if !netease && !self.qq() {
            return unique(aliases, &mail.recipients);
        }
        let mut child = None;
        // 网易保留原来的密送收件行为。QQ 仅接收有明确直收证据的信件。
        let mut direct = netease;
        for address in &mail.recipients {
            // metadata 对两种协议都已去空格并转为小写。旧资料包也可能有其他域名的转发地址。
            match aliases.get(address).map(String::as_str) {
                Some("") => return None,
                Some(id) if id != owner => {
                    if child.is_some_and(|old| old != id) {
                        return None;
                    }
                    child = Some(id);
                }
                _ if address.ends_with("@duck.com") => return None,
                Some(_) => direct = true,
                None if address.eq_ignore_ascii_case(&self.login) => direct = true,
                None => {}
            }
        }
        child.or_else(|| (direct && !mail.duck_relay).then_some(owner))
    }
}
fn settings(db: &Connection, account: &str) -> Result<Settings> {
    let service = storage::active(db, account)?;
    let (host, login, folder, enabled, revision, email): (String, String, String, bool, i64, String) = db
        .query_row(
        "SELECT a.imap_host,a.imap_login,a.folder,(a.tls_enabled=1 AND a.imap_port=993),d.revision,d.email_key
        FROM mail_account a JOIN mail_address d ON a.id=d.id WHERE a.id=?",
        [account],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?,r.get(5)?)),
    )?;
    if !enabled || host != storage::host(&service)? {
        return Err("请先在主邮箱设置中保存服务商默认 TLS 配置".into());
    }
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
    aliases: Arc<HashMap<String, String>>,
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
    pub(crate) fn add_163(
        &self,
        request_id: &str,
        email: &str,
        label: String,
        secret: Zeroizing<String>,
    ) -> Result<Value> {
        self.add_163_with(email, label, secret, |host, login, token, folder| {
            self.probe_163(request_id, |progress| {
                Ok(imap::connect_reporting(host, login, token, folder, progress)?.range())
            })
        })
    }

    // 验证阶段只在内存登记停止标志，未验证的地址和授权不进入任务表。
    fn probe_163(
        &self,
        request_id: &str,
        probe: impl FnOnce(&imap::Progress<'_>) -> std::result::Result<(u32, u32), String>,
    ) -> std::result::Result<(u32, u32), String> {
        const CANCELLED: &str = "已取消验证，未保存邮箱。";
        let request_id = uuid::Uuid::parse_str(request_id).map_err(|_| "验证任务编号无效")?;
        let job = format!("verify163:{request_id}");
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
            (self.notify)(json!({"kind":"VERIFY_163","jobId":job,"stage":step}));
            Ok(())
        };
        let result = progress("CONNECT").and_then(|()| probe(&progress));
        // 和 cancel 共用同一把锁。撤销登记后才可以进入保存事务。
        self.jobs.lock().map_err(|_| "无法结束验证")?.remove(&job);
        if stop.stopped() {
            return Err(CANCELLED.into());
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
        let email = storage::validate_163(email)?;
        storage::label_ok(&label)?;
        if secret.trim().is_empty() || secret.len() > 8192 || secret.chars().any(char::is_control) {
            return Err("请填写网易 163 客户端授权码".into());
        }
        if self.db()?.query_row(
            "SELECT EXISTS(SELECT 1 FROM mail_address WHERE email_key=?)",
            [&email],
            |r| r.get::<_, bool>(0),
        )? {
            return Err("该地址已存在，请在主邮箱中管理，或在批量管理中恢复已移除的邮箱".into());
        }
        // 不持有数据库锁等待网络。验证失败不留下占用地址的半成品。
        let bounds = examine(storage::NETEASE_HOST, &email, &secret, "INBOX")?;
        let t = now();
        let mut db = self.db()?;
        let tx = db.transaction()?;
        let account = storage::insert_163(&tx, email, label)?;
        let protected = vault::seal(secret.as_bytes(), &format!("{account}:IMAP"))?;
        save_auth(&tx, &account, "IMAP", &protected, t)?;
        set_baseline(&tx, &account, "INBOX", bounds, t)?;
        tx.commit()?;
        Ok(json!({"id":account,"initializedAt":t}))
    }

    pub(crate) fn authorize(
        &self,
        account: &str,
        channel: &str,
        secret: Zeroizing<String>,
        confirm: Option<(u32, u32)>,
    ) -> Result<Value> {
        self.authorize_with(account, channel, secret, confirm, verify_imap)
    }

    fn authorize_with(
        &self,
        account: &str,
        channel: &str,
        mut secret: Zeroizing<String>,
        confirm: Option<(u32, u32)>,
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
            self.receive_with(job, report, imap::connect)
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
        let a = &job.account;
        let (cfg, token, current, aliases) = {
            let db = self.db()?;
            let cfg = settings(&db, a)?;
            let current = cursor(&db, a, &cfg.folder)?.ok_or("请先验证收件连接")?;
            if current.state != "READY" {
                return Err("请在主邮箱管理中重新验证并确认收件起点".into());
            }
            let mut aliases = HashMap::new();
            {
                // 已停用或移除的旧版非 Duck 域名只保留拦截标记，防止误入 QQ 直收。
                let mut query = db.prepare_cached(
                    "SELECT d.email_key,CASE WHEN d.state='ACTIVE' AND d.deleted_at=0 THEN d.id ELSE '' END
                     FROM mail_alias a JOIN mail_address d ON d.id=a.id
                     WHERE a.account_id=? AND ((d.state='ACTIVE' AND d.deleted_at=0)
                        OR (a.service='DUCK' AND d.email_key NOT LIKE '%@duck.com'))",
                )?;
                for row in query.query_map([a], |r| {
                    Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
                })? {
                    let (email, id) = row?;
                    aliases.insert(email, id);
                }
            }
            (cfg, provider::secret(&db, a, "IMAP")?, current, aliases)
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
        aliases: &mut Arc<HashMap<String, String>>,
        mail: &imap::Fetched,
    ) -> Result<Option<String>> {
        let domain = if cfg.qq() || cfg.host == storage::NETEASE_HOST {
            "@duck.com"
        } else {
            "@icloud.com"
        };
        let missing = mail.recipients.iter().filter(|email| {
            email.ends_with(domain)
                && !aliases.contains_key(*email)
                && !email.eq_ignore_ascii_case(&cfg.login)
        });
        let mut pending = false;
        if missing.clone().next().is_some() {
            let db = self.db()?;
            let mut query = db.prepare_cached(
                "SELECT d.id FROM mail_address d JOIN mail_alias a ON a.id=d.id
                 WHERE d.email_key=? AND a.account_id=? AND d.state='ACTIVE' AND d.deleted_at=0",
            )?;
            let mut updates = Vec::new();
            let mut unknown = false;
            for email in missing {
                let id: Option<String> = query
                    .query_row(params![email, account], |row| row.get(0))
                    .optional()?;
                if let Some(id) = id {
                    updates.push((email.clone(), id));
                } else {
                    unknown = true;
                }
            }
            if !updates.is_empty() {
                Arc::make_mut(aliases).extend(updates)
            }
            if unknown {
                pending=db.prepare_cached(
                    "SELECT 1 FROM mail_job j JOIN mail_job_item i ON i.job_id=j.id
                     WHERE j.account_id=? AND j.kind='CREATE_ALIAS' AND j.state='RUNNING' AND i.state='SENDING' LIMIT 1")?
                    .exists([account])?;
            }
        }
        let target = cfg.destination(account, aliases, mail);
        if target.is_none() && pending {
            return Err(
                "隐私地址正在创建，来信归属尚未确定。已保留收件进度，请在创建完成后重新收取".into(),
            );
        }
        Ok(target.map(str::to_owned))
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
                let mut target = Ok(None);
                let mail = conn.fetch_matching(
                    uid,
                    |mail| {
                        target = self.resolve_delivery(a, cfg, aliases, mail);
                        matches!(target, Ok(Some(_)))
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
                    let mut db = self.db()?;
                    if stopped() {
                        return Ok(());
                    }
                    let tx = db.transaction()?;
                    if let Some(alias) = target?.as_deref() {
                        let archive = Archive {
                            account: a,
                            alias,
                            folder: &cfg.folder,
                            validity: current.validity,
                            qq: cfg.qq(),
                        };
                        let stored = archive.store(&tx, Source::Imap(uid), &m, original)?;
                        let matched = stored.is_some()
                            && job.wait().is_some_and(|w| match m.qq_received {
                                Some(receipt) if cfg.qq_inbox() => w.matches_qq(alias, receipt),
                                _ => w.matches(alias, m.internal_date),
                            });
                        advance(&tx, a, cfg, current.validity, uid + 1, matched)?;
                        if stopped() {
                            return Ok(());
                        }
                        tx.commit()?;
                        if let Some(gpt_related) = stored {
                            record(report, alias, gpt_related, matched);
                            if matched {
                                // 在释放写锁前通知另一条连接，只有先提交的目标邮件可以结束等待。
                                if let Some(wait) = job.wait() {
                                    wait.close();
                                }
                                return Ok(());
                            }
                        }
                    } else {
                        advance(&tx, a, cfg, current.validity, uid + 1, false)?;
                        if stopped() {
                            return Ok(());
                        }
                        tx.commit()?;
                        report.unmatched += 1;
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
        let protected: Vec<u8> = self.read(|db| {
            db.query_row(
                "SELECT c.protected_mime FROM mail_content c JOIN mail_message m ON m.id=c.message_id
                 WHERE m.id=? AND m.alias_id=? AND c.format_version=1",
                params![message,alias], |r| r.get(0),
            ).optional()?.ok_or_else(|| "此邮件没有可用的本机原件，请在原邮箱查看".into())
        })?;
        vault::open(&protected, message)
    }
    pub(crate) fn detail(&self, alias: &str, message: &str) -> Result<Value> {
        let (complete, unread, summary_date): (bool, bool, Option<String>) = self.read(|db| {
            Ok(db.query_row(
                "SELECT content_state='COMPLETE',read_at=0,summary_date FROM mail_message WHERE id=?1 AND alias_id=?2",
                params![message, alias], |r| Ok((r.get(0)?,r.get(1)?,r.get(2)?)),
            )?)
        })?;
        let value = if complete {
            imap::detail(&self.raw(alias, message)?)?
        } else {
            json!({"body":"","attachments":[],"headers":{"date":summary_date}})
        };
        if !self.read_only && unread {
            self.db()?.execute("UPDATE mail_message SET read_at=?3,updated_at=?3 WHERE id=?1 AND alias_id=?2 AND read_at=0",params![message,alias,now()])?;
        }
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

fn unique<'a>(aliases: &'a HashMap<String, String>, recipients: &[String]) -> Option<&'a str> {
    let mut target = None;
    for address in recipients {
        if let Some(key) = aliases.get(&address.trim().to_lowercase()) {
            if target.is_some_and(|k| k != key.as_str()) {
                return None;
            }
            target = Some(key.as_str());
        }
    }
    target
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
    query: &str,
    unread: bool,
    gpt_only: bool,
    offset: u32,
    limit: u32,
) -> Result<Value> {
    if query.len() > 500 {
        return Err("搜索词过长".into());
    }
    let q = query.trim();
    // With both partial indexes eligible, scanning alias_unread would recompute
    // the virtual classification for every unread row, including unrelated mail.
    let mut filter = if gpt_only {
        String::from(" FROM mail_message INDEXED BY gpt_time WHERE alias_id=?1 AND gpt_related=1")
    } else {
        String::from(" FROM mail_message WHERE alias_id=?1")
    };
    let mut args: Vec<&dyn rusqlite::ToSql> = vec![&alias];
    if unread {
        filter.push_str(" AND read_at=0");
    }
    if !q.is_empty() {
        filter.push_str(
            " AND (instr(lower(sender),lower(?2))>0 OR instr(lower(subject),lower(?2))>0)",
        );
        args.push(&q);
    }
    let counts = if unread {
        format!("SELECT count(*),count(*){filter}")
    } else if !gpt_only && q.is_empty() {
        // Both counts are covered by the existing indexes. No message bodies or headers needed.
        format!("SELECT (SELECT count(*){filter}),(SELECT count(*){filter} AND read_at=0)")
    } else {
        format!("SELECT count(*),count(*) FILTER (WHERE read_at=0){filter}")
    };
    // Read-only windows may share the file with an active writer.
    let view = db.unchecked_transaction()?;
    let (total, unread_count): (i64, i64) = view
        .prepare_cached(&counts)?
        .query_row(args.as_slice(), |r| Ok((r.get(0)?, r.get(1)?)))?;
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
    view.commit()?;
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
            let map = HashMap::from([
                (login.to_string(), "owner".into()),
                ("one@duck.com".into(), "one".into()),
                ("two@duck.com".into(), "two".into()),
                ("legacy@example.org".into(), "legacy".into()),
                ("removed@example.org".into(), String::new()),
            ]);
            let route = |emails: &[&str]| {
                let header = format!("To: {}\r\n\r\n", emails.join(", "));
                settings.destination(
                    "owner",
                    &map,
                    &imap::mime::metadata(header.as_bytes(), None, 0),
                )
            };
            assert_eq!(route(&[login]), Some("owner"));
            assert_eq!(route(&[]), direct.then_some("owner"));
            assert_eq!(route(&[login, "ONE@Duck.com", "one@duck.com"]), Some("one"));
            assert_eq!(route(&[login, "missing@duck.com"]), None);
            assert_eq!(route(&[login, "one@duck.com", "missing@duck.com"]), None);
            assert_eq!(route(&[login, "one@duck.com", "two@duck.com"]), None);
            assert_eq!(route(&["legacy@example.org", login]), Some("legacy"));
            assert_eq!(route(&["removed@example.org", login]), None);
            let header=format!("Received: from relay.duckduckgo.com by mail.qq.com for <{login}>; Thu, 24 Dec 2026 23:11:59 +0800\r\nTo: {login}\r\n\r\n");
            let mail = imap::mime::metadata(header.as_bytes(), None, 0);
            assert!(mail.duck_relay);
            assert_eq!(settings.destination("owner", &map, &mail), None);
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
                m.probe_163(&request, |progress| {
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
    fn refuses_ambiguous_or_missing_headers() {
        let aliases = HashMap::from([
            ("a@duck.com".into(), "one".into()),
            ("b@duck.com".into(), "two".into()),
        ]);
        assert_eq!(
            unique(&aliases, &["A@duck.com".into(), "owner@qq.com".into()]),
            Some("one")
        );
        assert_eq!(
            unique(&aliases, &["a@duck.com".into(), "b@duck.com".into()]),
            None
        );
        assert_eq!(unique(&aliases, &["owner@qq.com".into()]), None);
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
