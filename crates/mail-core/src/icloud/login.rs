#[cfg(all(test, windows))]
use super::owner;
use super::{
    protocol::{self, Flow, Session, Transport, Validation},
    Owner, CHANGED,
};
use crate::{id, now, vault, Mailbox, Result};
use rusqlite::{params, OptionalExtension};
use serde::Deserialize;
use serde_json::{json, Value};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};
use zeroize::Zeroizing;

const EXPIRED: &str = "验证已失效，请重新登录 iCloud";
const CANCELLED: &str = "操作已取消";

#[derive(Deserialize)]
#[serde(
    tag = "mode",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub(crate) enum Login {
    SignIn {
        password: String,
        #[serde(default)]
        china: bool,
        #[serde(default)]
        keep_signed_in: bool,
    },
    Verify {
        challenge_id: String,
        code: String,
    },
}
pub(crate) enum Outcome {
    Prompt(Value),
    List(Vec<u8>),
}

pub(super) enum SessionUpdate<'a> {
    Verified(&'a Session),
    Retry,
    Reauth(CheckSource, &'static str),
}
use SessionUpdate::*;

#[derive(Clone, Copy)]
pub(super) enum CheckSource {
    Renewal,
    Pull,
    Creation,
}

pub(crate) struct Pending {
    account: String,
    revision: i64,
    challenge: String,
    created: Instant,
    attempts: u8,
    session: Session,
}
impl Pending {
    pub(crate) fn for_account(&self, account: &str) -> bool {
        self.account == account && !self.expired()
    }

    pub fn expired(&self) -> bool {
        self.created.elapsed() >= Duration::from_secs(300)
    }
}

impl Mailbox {
    fn remember_challenge(&self, key: &str, pending: Pending) -> Result<Value> {
        if pending.expired() || pending.attempts >= 3 {
            return Err(EXPIRED.into());
        }
        let mut slot = self.preview.lock().map_err(|_| EXPIRED)?;
        if slot.latest != key {
            return Err(CANCELLED.into());
        }
        let mut next = json!({"status":"OTP_REQUIRED","challengeId":pending.challenge,
            "retry":pending.attempts>0,"seconds":300u64.saturating_sub(pending.created.elapsed().as_secs())});
        if pending.session.sms_verification() {
            next["verificationMethod"] = json!("sms");
        }
        slot.pending = Some(pending);
        Ok(next)
    }
    /// 登录仅验证身份、保存会话。这里没有清单请求或创建地址预览的入口。
    pub(crate) fn cloud_login(
        &self,
        target: &Owner,
        key: &str,
        login: Login,
        stopped: &dyn Fn() -> bool,
    ) -> Result<Value> {
        self.cloud_login_with(target, key, login, stopped, &protocol::client()?)
    }

    fn cloud_login_with(
        &self,
        target: &Owner,
        key: &str,
        login: Login,
        stopped: &dyn Fn() -> bool,
        transport: &dyn Transport,
    ) -> Result<Value> {
        let account = &target.id;
        let mut flow = Flow {
            transport,
            stopped,
            session: Session::default(),
        };
        match login {
            Login::SignIn {
                password,
                china,
                keep_signed_in,
            } => {
                flow.session.china = china;
                if keep_signed_in {
                    flow.session.start_web_login();
                }
                let password = Zeroizing::new(password);
                if password.is_empty()
                    || password.len() > 1024
                    || target.login.trim().is_empty()
                    || target.login.len() > 320
                {
                    return Err("请核对 Apple 账户并填写账户密码".into());
                }
                if flow.login(&target.login, &password)? {
                    return self.remember_challenge(
                        key,
                        Pending {
                            account: account.clone(),
                            revision: target.revision,
                            challenge: id(),
                            created: Instant::now(),
                            attempts: 0,
                            session: flow.session,
                        },
                    );
                }
            }
            Login::Verify { challenge_id, code } => {
                let code = Zeroizing::new(code);
                if code.len() != 6 || !code.bytes().all(|b| b.is_ascii_digit()) {
                    return Err("请输入六位验证码".into());
                }
                let mut pending = {
                    let mut slot = self.preview.lock().map_err(|_| EXPIRED)?;
                    if slot.latest != key
                        || !slot.pending.as_ref().is_some_and(|p| {
                            p.challenge == challenge_id
                                && p.account == *account
                                && p.revision == target.revision
                                && !p.expired()
                        })
                    {
                        return Err(EXPIRED.into());
                    }
                    slot.pending.take().ok_or(EXPIRED)?
                };
                flow.session = pending.session;
                if !flow.verify(&code, &target.login)? {
                    pending.session = flow.session;
                    pending.attempts += 1;
                    return self.remember_challenge(key, pending);
                }
            }
        }
        if !matches!(flow.validate()?, Validation::Valid) {
            return Err("Apple 账户未能建立有效会话，请重新登录".into());
        }
        flow.session.login_at = now();
        self.save_cloud_session(target, Verified(&flow.session), stopped)?;
        Ok(json!({"status":"LOGGED_IN","region":if flow.session.china {"CN"} else {"GLOBAL"}}))
    }

    /// 只有手动拉取会调用此处。缺少或失效的会话只能提示登录，绝不代为登录。
    pub(crate) fn cloud_pull(
        &self,
        target: &Owner,
        request_id: &str,
        stopped: &dyn Fn() -> bool,
    ) -> Result<Outcome> {
        self.cloud_pull_with(target, request_id, stopped, &protocol::client()?)
    }

    fn cloud_pull_with(
        &self,
        target: &Owner,
        request_id: &str,
        stopped: &dyn Fn() -> bool,
        transport: &dyn Transport,
    ) -> Result<Outcome> {
        let reauth = || Ok(Outcome::Prompt(json!({"status":"REAUTH"})));
        let Some(mut flow) =
            self.verified_cloud_flow(target, stopped, transport, CheckSource::Pull)?
        else {
            return reauth();
        };
        let result = flow.list(|| {
            (self.notify)(json!({
                "kind":"ICLOUD_PULL", "stage":"READING",
                "requestId":request_id, "accountId":target.id
            }));
        });
        let error = match result {
            Ok(Some(data)) => {
                self.save_rotated_cloud_session(target, &mut flow)?;
                return Ok(Outcome::List(data));
            }
            Ok(None) => match self.check_cloud_session(target, &mut flow, CheckSource::Pull) {
                Ok(false) => return reauth(),
                Ok(true) => "Apple 未允许读取清单，请稍后重试".into(),
                Err(error) => error,
            },
            Err(error) => {
                self.defer_cloud_session(target, &mut flow)?;
                error
            }
        };
        Ok(Outcome::Prompt(super::list_error(error)))
    }

    /// 仅复用已保存的会话。先保存验证时轮换的 Cookie，再允许请求清单或创建地址。
    pub(super) fn verified_cloud_flow<'a>(
        &self,
        target: &Owner,
        stopped: &'a dyn Fn() -> bool,
        transport: &'a dyn Transport,
        source: CheckSource,
    ) -> Result<Option<Flow<'a>>> {
        // 等待同一账户已发出的验证写入轮换凭据，期间不持有数据库锁。网络请求上限为 18 秒。
        {
            let slot = self.preview.lock().map_err(|_| CHANGED)?;
            let (slot, _) = self
                .cloud_renewed
                .wait_timeout_while(slot, Duration::from_secs(20), |s| {
                    s.renewing.as_deref() == Some(&target.id)
                })
                .map_err(|_| CHANGED)?;
            if slot.renewing.as_deref() == Some(&target.id) {
                return Err("iCloud 仍在更新登录状态，请稍后重试".into());
            }
        }
        if stopped() {
            return Err(CANCELLED.into());
        }
        let Some(session) = self.load_cloud_session(target, stopped)? else {
            self.save_cloud_session(target, Reauth(source, "MISSING"), stopped)?;
            return Ok(None);
        };
        let mut flow = Flow {
            transport,
            stopped,
            session,
        };
        Ok(self
            .check_cloud_session(target, &mut flow, source)?
            .then_some(flow))
    }

    /// 保留最近成功响应轮换的凭据。后续复核超时或限流时，重启仍能使用这组凭据。
    pub(super) fn save_rotated_cloud_session(
        &self,
        target: &Owner,
        flow: &mut Flow<'_>,
    ) -> Result<()> {
        if flow.session.rotated {
            self.save_cloud_session(target, Verified(&flow.session), flow.stopped)?;
            flow.session.rotated = false;
        }
        Ok(())
    }

    pub(super) fn defer_cloud_session(&self, target: &Owner, flow: &mut Flow<'_>) -> Result<()> {
        self.save_rotated_cloud_session(target, flow)?;
        self.save_cloud_session(target, Retry, flow.stopped)
    }

    /// 业务接口的 401 只能触发一次令牌复核，不重试业务请求。手动登录独立验证新凭据。
    pub(super) fn check_cloud_session(
        &self,
        target: &Owner,
        flow: &mut Flow<'_>,
        source: CheckSource,
    ) -> Result<bool> {
        self.save_rotated_cloud_session(target, flow)?;
        let result = flow.validate();
        let update = match result {
            Ok(Validation::Valid) => Verified(&flow.session),
            Ok(Validation::Reauth(reason)) => Reauth(source, reason),
            Err(_) => Retry,
        };
        self.save_cloud_session(target, update, flow.stopped)?;
        result.map(|check| matches!(check, Validation::Valid))
    }

    pub(super) fn load_cloud_session(
        &self,
        target: &Owner,
        stopped: &dyn Fn() -> bool,
    ) -> Result<Option<Session>> {
        let result = self.restore_cloud_session(target);
        if result.is_err() {
            // 当前 Windows 用户的凭据存储可能暂不可用，保留原密文，等待下次复核。
            self.save_cloud_session(target, Retry, stopped)?;
        }
        result
    }

    pub(super) fn restore_cloud_session(&self, target: &Owner) -> Result<Option<Session>> {
        let account = &target.id;
        let saved: Option<(Vec<u8>, i64, i64)> = self.read(|db| {
            Ok(db
                .query_row(
                    "SELECT protected_value,icloud_login_at,
                        CASE WHEN updated_at>?2 THEN 0 ELSE icloud_renew_at END FROM mail_auth
                 WHERE account_id=?1 AND channel='SERVICE' AND status='READY'",
                    params![account, now()],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )
                .optional()?)
        })?;
        let Some((blob, login_at, renew_at)) = saved else {
            return Ok(None);
        };
        if blob.len() < std::mem::size_of::<u32>() {
            // 空记录或短到无法包含版本号的占位数据没有可以复用的凭据。
            return Ok(None);
        }
        let bytes = vault::open(&blob, &format!("{account}:icloud-session:v1"))?;
        Ok(Session::restore(&bytes, &target.login).map(|mut s| {
            s.login_at = login_at;
            s.renew_at = renew_at;
            s
        }))
    }

    pub(super) fn save_cloud_session(
        &self,
        target: &Owner,
        update: SessionUpdate<'_>,
        stopped: &dyn Fn() -> bool,
    ) -> Result<()> {
        let account = &target.id;
        let protected = if let Verified(s) = update {
            Some(vault::seal(
                &s.saved(&target.login)?,
                &format!("{account}:icloud-session:v1"),
            )?)
        } else {
            None
        };
        let mut db = self.db()?;
        let tx = db.transaction()?;
        // 登录、拉取与创建互斥。创建任务自身占有运行中的作业，保存会话时只校验归属与版本。
        if super::account_owner(&tx, account)? != *target {
            return Err(CHANGED.into());
        }
        if stopped() {
            return Err(CANCELLED.into());
        }
        let (pending, delay): (bool, i64) = tx
            .query_row(
                "SELECT error_code=?2,icloud_renew_at-updated_at FROM mail_auth
                 WHERE account_id=?1 AND channel='SERVICE' AND status='READY'",
                params![account, super::PENDING],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?
            .unwrap_or_default();
        let t = now();
        let (next, event) = match update {
            Verified(s) => {
                tx.execute(
                    "INSERT INTO mail_auth(account_id,channel,protected_value,status,verified_at,created_at,updated_at,
                        login_region,icloud_login_at,icloud_renew_at)
                     VALUES(?1,'SERVICE',?2,'READY',?3,?3,?3,?4,?5,?6)
                     ON CONFLICT(account_id,channel) DO UPDATE SET protected_value=excluded.protected_value,
                     status='READY',verified_at=?3,error_code='',updated_at=?3,login_region=?4,
                     icloud_login_at=?5,icloud_renew_at=?6",
                    params![account, protected, t, if s.china { "CN" } else { "GLOBAL" }, s.login_at, s.renew_at],
                )?;
                (s.renew_at, pending.then_some("READY"))
            }
            Retry => {
                // 上次退避时长与凭据分开记录，重启不重置。只有首次进入待验证才刷新界面。
                let backoff = if pending { delay.saturating_mul(2) } else { 0 };
                let next = t + backoff.clamp(60_000, super::MAX_RENEW_MS);
                let changed = tx.execute(
                    "UPDATE mail_auth SET error_code=?2,icloud_renew_at=?3,updated_at=?4
                     WHERE account_id=?1 AND channel='SERVICE' AND status='READY'",
                    params![account, super::PENDING, next, t],
                )?;
                (next, (!pending && changed > 0).then_some("READY"))
            }
            Reauth(source, reason) => {
                // 配合 updated_at 和 verified_at 定位停止续期的原因，不写入授权内容或响应正文。
                let trigger = match source {
                    CheckSource::Renewal => "RENEW",
                    CheckSource::Pull => "PULL",
                    CheckSource::Creation => "CREATE",
                };
                let changed = tx.execute(
                    "UPDATE mail_auth SET protected_value=X'',status='REAUTH',error_code=?3,
                        updated_at=?2,icloud_login_at=0,icloud_renew_at=0
                     WHERE account_id=?1 AND channel='SERVICE' AND status='READY'",
                    params![account, t, format!("ICLOUD_{trigger}_{reason}")],
                )?;
                (0, (changed > 0).then_some("REAUTH"))
            }
        };
        tx.commit()?;
        if next > 0 {
            self.cloud_scan_at.fetch_min(next, Ordering::AcqRel);
        }
        drop(db);
        if let Some(state) = event {
            let mut notice = json!({"kind":"ICLOUD_SESSION","accountId":account,"state":state});
            if state == "READY" {
                notice["cloudPending"] = json!(matches!(update, Retry));
            }
            (self.notify)(notice);
        }
        Ok(())
    }
}

#[cfg(all(test, windows))]
mod web_tests;

#[cfg(all(test, windows))]
mod tests {
    use super::protocol::Reply;
    use super::*;
    use crate::tests::{call, setup};
    use base64::{engine::general_purpose::STANDARD, Engine};
    use reqwest::{
        blocking::Request,
        header::{HeaderMap, COOKIE, SET_COOKIE},
    };
    use std::cell::RefCell;

    struct Mock(RefCell<Vec<(&'static str, u16)>>);
    impl Mock {
        fn new(steps: &[(&'static str, u16)]) -> Self {
            Self(RefCell::new(steps.iter().copied().rev().collect()))
        }
    }
    const START: &[(&str, u16)] = &[
        ("/", 200),
        ("/authorize/signin", 200),
        ("/bootstrap/portal", 200),
        ("/token", 401),
        ("/authorize/signin", 200),
        ("/federate", 200),
        ("/signin/init", 200),
        ("/signin/complete", 409),
        ("/auth", 200),
    ];
    const LIST: &[(&str, u16)] = &[("/token", 200), ("/manage", 200), ("/private", 200)];
    impl Transport for Mock {
        fn send(&self, r: Request) -> Result<Reply> {
            let (path, status) = self.0.borrow_mut().pop().expect("unexpected request");
            assert!(r.url().path().ends_with(path));
            assert!(matches!(
                r.url().host_str(),
                Some("account.apple.com" | "idmsa.apple.com" | "appleid.apple.com")
            ));
            assert_eq!(r.url().scheme(), "https");
            if let Some(bytes) = r.body().and_then(|b| b.as_bytes()) {
                assert!(!String::from_utf8_lossy(bytes).contains("test-login-password"));
                assert!(!String::from_utf8_lossy(bytes).contains("extended_login"));
                if matches!(path, "/federate" | "/signin/complete") {
                    assert_eq!(r.url().query(), Some("isRememberMeEnabled=true"));
                    assert_eq!(
                        serde_json::from_slice::<Value>(bytes).unwrap()["rememberMe"],
                        true
                    );
                    assert_eq!(r.headers()["x-apple-domain-id"], "11");
                }
            }
            let mut headers = HeaderMap::new();
            let data = match path {
                "/bootstrap/portal" => json!({"apiUrl":"https://appleid.apple.com"}),
                "/signin/init" => {
                    json!({"b":STANDARD.encode([2;256]),"salt":STANDARD.encode([7;16]),"iteration":2,"protocol":"s2k","c":"round"})
                }
                "/signin/complete" => {
                    headers.insert(
                        SET_COOKIE,
                        "session=fixture; Domain=apple.com; Secure; Path=/; HttpOnly"
                            .parse()
                            .unwrap(),
                    );
                    headers.insert("scnt", "auth-stage".parse().unwrap());
                    json!({})
                }
                "/auth" | "/securitycode" => {
                    assert_eq!(r.headers()["scnt"], "auth-stage");
                    json!({})
                }
                "/token" if status == 200 => {
                    assert!(r.headers()[COOKIE]
                        .to_str()
                        .unwrap()
                        .contains("session=fixture"));
                    headers.insert("scnt", "next".parse().unwrap());
                    json!({})
                }
                "/manage" => {
                    assert_eq!(r.headers()["scnt"], "next");
                    json!({"apiKey":"key"})
                }
                "/private" => {
                    assert_eq!(r.headers()["x-apple-api-key"], "key");
                    json!({"privateEmailList":[{"emailAddress":"new@icloud.com","id":"new","label":"测试"}],"inactivePrivateEmailList":[]})
                }
                _ => json!({}),
            };
            Ok(Reply {
                status,
                headers,
                data: serde_json::to_vec(&data).unwrap(),
            })
        }
    }
    fn sign() -> Login {
        Login::SignIn {
            password: "test-login-password".into(),
            china: true,
            keep_signed_in: false,
        }
    }
    #[test]
    fn icloud_renewal_preserves_login_and_retries_without_pulling() {
        let (_dir, m, _, _) = setup();
        let a = call(
            &m,
            json!({"action":"saveAccount","service":"ICLOUD","email":"timer@icloud.com"}),
        )["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let target = owner(&m.db().unwrap(), &a).unwrap();
        let login = [&START[..7], &[("/signin/complete", 200), ("/token", 200)]].concat();
        m.cloud_login_with(&target, "test", sign(), &|| false, &Mock::new(&login))
            .unwrap();
        let original = m.restore_cloud_session(&target).unwrap().unwrap();
        assert!((1_190_000..=1_200_000).contains(&(original.renew_at - original.login_at)));
        let due = || {
            m.db().unwrap().execute(
            "UPDATE mail_auth SET icloud_renew_at=1 WHERE account_id=? AND channel='SERVICE'",[&a]).unwrap()
        };
        let check = |steps: &[(&'static str, u16)]| {
            let mock = Mock::new(steps);
            let result = m.renew_cloud_with(&a, &mock);
            assert!(mock.0.borrow().is_empty());
            result
        };
        check(&[]).unwrap();
        due();
        assert!(check(&[("/token", 503)]).is_err());
        assert!(m.restore_cloud_session(&target).unwrap().is_some());
        check(&[]).unwrap();
        due();
        check(&[("/token", 200)]).unwrap();
        let updated = m.restore_cloud_session(&target).unwrap().unwrap();
        assert_eq!(updated.login_at, original.login_at);
        assert!(updated.renew_at > now());
        let db = m.db().unwrap();
        assert_eq!(
            db.query_row(
                "SELECT last_pull_at FROM mail_auth WHERE account_id=? AND channel='SERVICE'",
                [&a],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
            0
        );
        drop(db);
        due();
        check(&[("/token", 401)]).unwrap();
        assert!(m.restore_cloud_session(&target).unwrap().is_none());
    }

    #[test]
    fn icloud_login_otp_reuse_after_restart_and_no_imap_changes() {
        let (dir, m, _, _) = setup();
        let key = "icloud:request";
        let a = call(
            &m,
            json!({"action":"saveAccount","service":"ICLOUD","email":"test@icloud.com"}),
        )["id"]
            .as_str()
            .unwrap()
            .to_string();
        crate::tests::ready(&m, &a, "IMAP");
        let target = owner(&m.db().unwrap(), &a).unwrap();
        m.preview.lock().unwrap().latest = key.into();
        let run = |login, script: &[(&'static str, u16)]| {
            m.cloud_login_with(&target, key, login, &|| false, &Mock::new(script))
        };
        let otp = run(sign(), START).unwrap();
        assert_eq!(otp["status"], "OTP_REQUIRED");
        assert!(!m.preview.lock().unwrap().can_renew(&a));
        m.renew_cloud_with(&a, &Mock::new(&[])).unwrap();
        let verify = |id: &str| Login::Verify {
            challenge_id: id.into(),
            code: "123456".into(),
        };
        assert!(run(verify("wrong"), &[]).is_err());
        let challenge = otp["challengeId"].as_str().unwrap();
        let bad = run(verify(challenge), &[("/securitycode", 422)]).unwrap();
        assert_eq!(bad["retry"], true);
        let done = run(
            verify(challenge),
            &[("/securitycode", 204), ("/token", 200)],
        )
        .unwrap();
        assert_eq!(done["status"], "LOGGED_IN");
        assert!(done.get("cloudExpiresAt").is_none());
        assert!(done.get("previewId").is_none());
        assert!(m.preview.lock().unwrap().current.is_none());
        assert!(run(verify(challenge), &[]).is_err());
        let snapshot = call(&m, json!({"action":"snapshot"})).to_string();
        let db = m.db().unwrap();
        let (original,login):(String,String)=db.query_row(
            "SELECT a.region,b.login_region FROM mail_account a JOIN mail_auth b ON b.account_id=a.id
             WHERE a.id=? AND b.channel='SERVICE'",[&a],|r|Ok((r.get(0)?,r.get(1)?))).unwrap();
        assert_eq!((original.as_str(), login.as_str()), ("", "CN"));
        drop(db);
        assert!(!snapshot.contains("fixture") && !snapshot.contains("test-login-password"));
        let blob: Vec<u8> = m
            .db()
            .unwrap()
            .query_row(
                "SELECT protected_value FROM mail_auth WHERE account_id=? AND channel='SERVICE'",
                [&a],
                |r| r.get(0),
            )
            .unwrap();
        assert!(!String::from_utf8_lossy(&blob).contains("fixture"));
        assert!(vault::open(&blob, &format!("{a}:IMAP")).is_err());
        m.db()
            .unwrap()
            .execute(
                "UPDATE mail_auth SET icloud_login_at=? WHERE account_id=? AND channel='SERVICE'",
                params![now() - 7 * 86_400_000, a],
            )
            .unwrap();
        drop(m);
        let m = Mailbox::open(dir.path(), true, |_| {}).unwrap();
        let reuse = |script: &[(&'static str, u16)]| {
            m.cloud_pull_with(&target, key, &|| false, &Mock::new(script))
        };
        assert!(matches!(reuse(LIST), Ok(Outcome::List(_))));
        let snapshot = call(&m, json!({"action":"snapshot","summaryOnly":true}));
        let card = snapshot["accounts"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["id"] == a)
            .unwrap();
        assert!(card.get("cloudExpiresAt").is_none());
        assert_eq!(card["serviceStatus"], "READY");
        assert!(reuse(&[("/token", 503)]).is_err());
        assert!(matches!(reuse(LIST), Ok(Outcome::List(_))));
        let Outcome::Prompt(p) = reuse(&[("/token", 401)]).unwrap() else {
            panic!()
        };
        assert_eq!(p["status"], "REAUTH");
        assert_eq!(
            &*crate::provider::secret(&m.db().unwrap(), &a, "IMAP").unwrap(),
            "fixture"
        );
        assert!(matches!(reuse(&[]), Ok(Outcome::Prompt(_))));
    }
    #[test]
    fn verified_icloud_session_survives_list_failure_and_retries_without_password() {
        let (dir, m, _, _) = setup();
        let key = "icloud:verify";
        let account = call(
            &m,
            json!({"action":"saveAccount","service":"ICLOUD","email":"test@icloud.com"}),
        )["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let target = owner(&m.db().unwrap(), &account).unwrap();
        m.preview.lock().unwrap().latest = key.into();
        let otp = m
            .cloud_login_with(&target, key, sign(), &|| false, &Mock::new(START))
            .unwrap();
        let verify = Login::Verify {
            challenge_id: otp["challengeId"].as_str().unwrap().into(),
            code: "123456".into(),
        };
        let login = m
            .cloud_login_with(
                &target,
                key,
                verify,
                &|| false,
                &Mock::new(&[("/securitycode", 204), ("/token", 200)]),
            )
            .unwrap();
        assert_eq!(login["status"], "LOGGED_IN");
        let steps = [("/token", 200), ("/manage", 200), ("/private", 503)];
        let Outcome::Prompt(issue) = m
            .cloud_pull_with(&target, key, &|| false, &Mock::new(&steps))
            .unwrap()
        else {
            panic!()
        };
        assert_eq!(issue["status"], "LIST_ERROR");
        assert!(issue["message"].as_str().unwrap().contains("503"));
        drop(m);
        let m = Mailbox::open(dir.path(), true, |_| {}).unwrap();
        let reuse = |script: &[(&'static str, u16)]| {
            m.cloud_pull_with(&target, key, &|| false, &Mock::new(script))
        };
        assert!(matches!(reuse(LIST), Ok(Outcome::List(_))));
        for script in [
            vec![("/token", 200), ("/manage", 401), ("/token", 200)],
            vec![
                ("/token", 200),
                ("/manage", 200),
                ("/private", 401),
                ("/token", 503),
            ],
        ] {
            let mock = Mock::new(&script);
            let Outcome::Prompt(issue) = m.cloud_pull_with(&target, key, &|| false, &mock).unwrap()
            else {
                panic!()
            };
            assert!(mock.0.borrow().is_empty());
            assert_eq!(issue["status"], "LIST_ERROR");
            assert!(m.restore_cloud_session(&target).unwrap().is_some());
        }
        let Outcome::Prompt(expired) = reuse(&[
            ("/token", 200),
            ("/manage", 200),
            ("/private", 401),
            ("/token", 401),
        ])
        .unwrap() else {
            panic!()
        };
        assert_eq!(expired["status"], "REAUTH");
    }

    #[test]
    fn icloud_list_rechecks_rotated_cookie_and_keeps_it_after_restart() {
        use std::cell::Cell;
        struct Rotated(Cell<u8>);
        impl Transport for Rotated {
            fn send(&self, r: Request) -> Result<Reply> {
                let index = self.0.get();
                self.0.set(index + 1);
                let (path, expected, status, replacement) = match index {
                    0 => ("/token", "fixture", 200, "valid-token"),
                    1 => ("/manage", "valid-token", 200, "valid-account"),
                    2 => ("/private", "valid-account", 401, "rejected"),
                    3 => ("/token", "valid-account", 503, "unavailable"),
                    4 => ("/token", "valid-account", 200, "refreshed"),
                    5 => ("/token", "refreshed", 200, "usable"),
                    6 => ("/manage", "usable", 200, "invalid-replacement"),
                    7 => ("/token", "usable", 200, "final"),
                    _ => panic!("不得重复拉取或调用其他接口"),
                };
                assert!(r.url().path().ends_with(path));
                assert_eq!(r.headers()[COOKIE], format!("session={expected}"));
                let mut headers = HeaderMap::new();
                headers.insert(
                    SET_COOKIE,
                    format!("session={replacement}; Domain=apple.com; Secure; Path=/; HttpOnly")
                        .parse()
                        .unwrap(),
                );
                Ok(Reply {
                    status,
                    headers,
                    data: if index == 6 {
                        br#"{"success":false}"#.to_vec()
                    } else {
                        br#"{"apiKey":"key"}"#.to_vec()
                    },
                })
            }
        }
        let (dir, m, _, _) = setup();
        let a = call(
            &m,
            json!({"action":"saveAccount","service":"ICLOUD","email":"rotate@icloud.com"}),
        );
        let target = owner(&m.db().unwrap(), a["id"].as_str().unwrap()).unwrap();
        let login = [&START[..7], &[("/signin/complete", 200), ("/token", 200)]].concat();
        m.cloud_login_with(&target, "test", sign(), &|| false, &Mock::new(&login))
            .unwrap();
        let mock = Rotated(Cell::new(0));
        let Outcome::Prompt(issue) = m
            .cloud_pull_with(&target, "test", &|| false, &mock)
            .unwrap()
        else {
            panic!()
        };
        assert_eq!(issue["status"], "LIST_ERROR");
        assert_eq!(mock.0.get(), 4);
        drop(m);
        let m = Mailbox::open(dir.path(), true, |_| {}).unwrap();
        let a = &target.id;
        m.renew_cloud_with(a, &mock).unwrap();
        assert_eq!(mock.0.get(), 4, "重启后仍需退避");
        let account = || {
            call(&m, json!({"action":"snapshot","summaryOnly":true}))["accounts"]
                .as_array()
                .unwrap()
                .iter()
                .find(|v| v["id"] == *a)
                .unwrap()
                .clone()
        };
        assert_eq!(account()["cloudPending"], true);
        m.db()
            .unwrap()
            .execute(
                "UPDATE mail_auth SET icloud_renew_at=0 WHERE account_id=? AND channel='SERVICE'",
                [a],
            )
            .unwrap();
        m.renew_cloud_with(a, &mock).unwrap();
        assert_eq!(mock.0.get(), 5);
        assert_eq!(account()["cloudPending"], false);
        let Outcome::Prompt(issue) = m
            .cloud_pull_with(&target, "second", &|| false, &mock)
            .unwrap()
        else {
            panic!()
        };
        assert_eq!(issue["status"], "LIST_ERROR");
        assert!(m
            .verified_cloud_flow(&target, &|| false, &mock, CheckSource::Pull)
            .unwrap()
            .is_some());
        assert_eq!(mock.0.get(), 8);
        assert_eq!(account()["lastPullAt"], 0);
    }

    #[test]
    fn icloud_only_explicit_pull_produces_preview_and_persistent_timestamp() {
        use std::sync::{
            atomic::{AtomicUsize, Ordering},
            Arc,
        };
        let (dir, m, _, _) = setup();
        let a = call(
            &m,
            json!({"action":"saveAccount","service":"ICLOUD","email":"test@icloud.com"}),
        )["id"]
            .as_str()
            .unwrap()
            .to_owned();
        drop(m);
        let reads = Arc::new(AtomicUsize::new(0));
        let open = || {
            let counter = Arc::clone(&reads);
            Mailbox::open(dir.path(), true, move |msg| {
                if msg["kind"] == "ICLOUD_PULL" {
                    assert_eq!(msg["stage"], "READING");
                    counter.fetch_add(1, Ordering::Relaxed);
                }
            })
            .unwrap()
        };
        let m = open();
        let stamp = |m: &Arc<Mailbox>| {
            call(m, json!({"action":"snapshot","summaryOnly":true}))["accounts"]
                .as_array()
                .unwrap()
                .iter()
                .find(|item| item["id"] == a)
                .unwrap()["lastPullAt"]
                .as_i64()
                .unwrap()
        };
        let login = |m: &Mailbox| {
            let script = [&START[..7], &[("/signin/complete", 200), ("/token", 200)]].concat();
            let answer = m
                .with_cloud(
                    &a,
                    &id(),
                    crate::api::CloudRequest::Login,
                    |target, key, stopped| {
                        m.cloud_login_with(&target, &key, sign(), stopped, &Mock::new(&script))
                    },
                )
                .unwrap();
            assert_eq!(answer["status"], "LOGGED_IN");
            assert!(answer.get("rows").is_none());
        };
        login(&m);
        assert_eq!(stamp(&m), 0);
        drop(m);
        let m = open();
        assert_eq!(stamp(&m), 0);
        assert_eq!(reads.load(Ordering::Relaxed), 0);
        let request = id();
        let preview = m
            .with_cloud(
                &a,
                &request,
                crate::api::CloudRequest::Pull,
                |target, key, stopped| {
                    let Outcome::List(bytes) =
                        m.cloud_pull_with(&target, &request, stopped, &Mock::new(LIST))?
                    else {
                        panic!()
                    };
                    m.cloud_preview(target, key, bytes)
                },
            )
            .unwrap();
        let last = stamp(&m);
        assert!(last > 0);
        assert_eq!(preview["lastPullAt"], last);
        assert_eq!(preview["added"], 1);
        assert_eq!(reads.load(Ordering::Relaxed), 1);
        login(&m);
        assert!(m
            .handle(
                json!({"action":"syncApply","previewId":preview["previewId"]}),
                &crate::tests::NoFiles
            )
            .is_err());
        assert_eq!(stamp(&m), last);
        drop(m);
        let m = open();
        assert_eq!(stamp(&m), last);
        assert_eq!(reads.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn icloud_login_or_otp_failure_does_not_invalidate_old_session() {
        let (_dir, m, _, _) = setup();
        let a = call(
            &m,
            json!({"action":"saveAccount","service":"ICLOUD","email":"saved@icloud.com"}),
        );
        let target = owner(&m.db().unwrap(), a["id"].as_str().unwrap()).unwrap();
        let key = "icloud:test";
        m.preview.lock().unwrap().latest = key.into();
        let run = |login, script: &[(&'static str, u16)]| {
            m.cloud_login_with(&target, key, login, &|| false, &Mock::new(script))
        };
        run(
            sign(),
            &[&START[..7], &[("/signin/complete", 200), ("/token", 200)]].concat(),
        )
        .unwrap();
        let saved = m.restore_cloud_session(&target).unwrap().unwrap().login_at;
        assert!(run(
            sign(),
            &[&START[..7], &[("/signin/complete", 401)]].concat()
        )
        .is_err());
        assert!(run(
            sign(),
            &[&START[..7], &[("/signin/complete", 200), ("/token", 401)]].concat()
        )
        .is_err());
        let otp = run(sign(), START).unwrap();
        for n in 1..=3 {
            let verify = Login::Verify {
                challenge_id: otp["challengeId"].as_str().unwrap().into(),
                code: "123456".into(),
            };
            let result = run(verify, &[("/securitycode", 401)]);
            if n < 3 {
                assert_eq!(result.unwrap()["retry"], true);
            } else {
                assert!(result.is_err());
            }
        }
        assert_eq!(
            m.restore_cloud_session(&target).unwrap().unwrap().login_at,
            saved
        );
    }

    #[test]
    fn icloud_no_otp_cancel_and_expired_challenge() {
        let (_dir, m, _, _) = setup();
        let a = call(
            &m,
            json!({"action":"saveAccount","service":"ICLOUD","email":"test@icloud.com"}),
        )["id"]
            .as_str()
            .unwrap()
            .to_string();
        let target = owner(&m.db().unwrap(), &a).unwrap();
        let key = "icloud:request";
        m.preview.lock().unwrap().latest = key.into();
        let run = |login, stop: bool, script: &[(&'static str, u16)]| {
            m.cloud_login_with(&target, key, login, &|| stop, &Mock::new(script))
        };
        assert!(run(sign(), true, &[]).is_err());
        let otp = run(sign(), false, START).unwrap();
        m.preview.lock().unwrap().pending.as_mut().unwrap().created -= Duration::from_secs(301);
        m.expire_preview();
        assert!(run(
            Login::Verify {
                challenge_id: otp["challengeId"].as_str().unwrap().into(),
                code: "123456".into()
            },
            false,
            &[]
        )
        .is_err());
        assert!(matches!(
            run(
                sign(),
                false,
                &[&START[..7], &[("/signin/complete", 200), ("/token", 200)]].concat()
            ),
            Ok(value) if value["status"]=="LOGGED_IN"
        ));
    }
}
