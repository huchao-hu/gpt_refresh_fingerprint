//! 使用模拟 HTTP 响应走真实的加密保存、重启恢复、定时复核与邮箱任务。
use super::protocol::Reply;
use super::*;
use crate::{
    jobs::{reserve, Report, Reservation, Work},
    tests::{call, ready, setup},
};
use base64::{engine::general_purpose::STANDARD, Engine};
use reqwest::{
    blocking::Request,
    header::{HeaderMap, COOKIE, SET_COOKIE},
    Method,
};
use std::cell::{Cell, RefCell};

const LOGIN: &str = "/setup/ws/1/accountLogin";
const VALIDATE: &str = "/setup/ws/1/validate";
const LIST: &str = "/v2/hme/list";
const GENERATE: &str = "/v1/hme/generate";
const RESERVE: &str = "/v1/hme/reserve";

struct Service {
    china: bool,
    otp: bool,
    verified: Cell<bool>,
    extended: bool,
    paths: RefCell<Vec<String>>,
    validate_status: Cell<u16>,
    validations: Cell<u32>,
    deny_extension: bool,
    has_mail: bool,
    fail_confirm: Cell<bool>,
    service_url: String,
    mismatched_id: Cell<bool>,
    invalid_list: Cell<bool>,
}

impl Service {
    fn new(china: bool) -> Self {
        let suffix = if china { ".cn" } else { "" };
        Self {
            china,
            otp: true,
            verified: Cell::new(false),
            extended: true,
            paths: RefCell::default(),
            validate_status: Cell::new(200),
            validations: Cell::new(0),
            deny_extension: false,
            has_mail: true,
            fail_confirm: Cell::new(false),
            service_url: format!("https://p42-maildomainws.icloud.com{suffix}"),
            mismatched_id: Cell::new(false),
            invalid_list: Cell::new(false),
        }
    }

    fn account(&self) -> &'static str {
        if self.china {
            "cn@example.org"
        } else {
            "global@example.org"
        }
    }

    fn cookie(&self) -> &'static str {
        if self.china {
            "cn"
        } else {
            "global"
        }
    }

    fn sign_in(&self) -> Login {
        serde_json::from_value(json!({"mode":"signIn","password":"example-password",
            "china":self.china,"keepSignedIn":true}))
        .unwrap()
    }

    fn take_paths(&self) -> Vec<String> {
        std::mem::take(&mut *self.paths.borrow_mut())
    }
}

impl Transport for Service {
    fn send(&self, req: Request) -> Result<Reply> {
        let url = req.url();
        let path = url.path();
        let domain = if self.china {
            "icloud.com.cn"
        } else {
            "icloud.com"
        };
        let origin = format!("https://www.{domain}");
        self.paths.borrow_mut().push(path.into());
        let mut headers = HeaderMap::new();
        let mut status = 200;
        let body = req.body().and_then(|b| b.as_bytes()).unwrap_or_default();
        assert!(!String::from_utf8_lossy(body).contains("example-password"));
        let json_body = || serde_json::from_slice::<Value>(body).unwrap();
        if path.starts_with("/appleauth") {
            assert_eq!(url.host_str(), Some("idmsa.apple.com"));
            if path != "/appleauth/auth/authorize/signin" {
                assert_eq!(req.headers()["x-apple-oauth-redirect-uri"], origin);
                assert_eq!(req.headers()["x-apple-domain-id"], "6");
            }
        } else if path != "/" {
            assert_eq!(req.headers()["origin"], origin);
            if matches!(path, LOGIN | VALIDATE) {
                assert_eq!(url.host_str().unwrap(), format!("setup.{domain}"));
                assert_eq!(req.method(), Method::POST);
            } else {
                assert_eq!(url.origin().ascii_serialization(), self.service_url);
                assert!(url
                    .query_pairs()
                    .any(|(key, val)| key == "dsid"
                        && val == if self.china { "1001" } else { "1002" }));
            }
            if path != LOGIN {
                let cookies = req.headers()[COOKIE].to_str().unwrap();
                assert!(cookies.contains(&format!("web={}", self.cookie())));
                if self.validations.get() > 0 {
                    assert!(cookies.contains(&format!("renewed={}", self.validations.get())));
                }
                assert!(!cookies.contains("invalid"));
                assert!(!req.headers().contains_key("x-apple-api-key"));
                assert!(!String::from_utf8_lossy(body).contains("extended_login"));
            }
        }
        let data = match path {
            "/" => {
                assert_eq!(url.origin().ascii_serialization(), origin);
                json!({})
            }
            "/appleauth/auth/authorize/signin" | "/appleauth/auth/federate" => json!({}),
            "/appleauth/auth/signin/init" => {
                json!({"b":STANDARD.encode([2;256]),"salt":STANDARD.encode([7;16]),"iteration":2,"protocol":"s2k","c":"round"})
            }
            "/appleauth/auth/signin/complete" => {
                if self.otp {
                    status = 409;
                }
                assert_eq!(json_body()["rememberMe"], true);
                headers.insert("x-apple-session-token", "temporary-first".parse().unwrap());
                headers.insert(
                    "x-apple-id-account-country",
                    if self.china { "CHN" } else { "USA" }.parse().unwrap(),
                );
                json!({})
            }
            "/appleauth/auth" if self.china => {
                return Ok(Reply {status,headers,data:br#"<script class="boot_args" type="application/json">{"direct":{"twoSV":{"mode":"sms","trustedPhoneNumber":{"id":5}}}}</script>"#.to_vec()});
            }
            "/appleauth/auth" => json!({"hasTrustedDevices":true}),
            "/appleauth/auth/verify/phone/securitycode"
            | "/appleauth/auth/verify/trusteddevice/securitycode" => {
                assert_eq!(path.contains("/phone/"), self.china);
                let data = json_body();
                if self.china {
                    assert_eq!(data["phoneNumber"]["id"], 5);
                    assert_eq!(data["mode"], "sms");
                }
                if data["securityCode"]["code"] == "000000" {
                    status = 422;
                } else {
                    self.verified.set(true);
                    headers.insert("x-apple-session-token", "temporary-final".parse().unwrap());
                    if !self.china {
                        status = 204;
                    }
                }
                json!({})
            }
            LOGIN => {
                self.validations.set(0);
                let input = json_body();
                assert_eq!(input.as_object().unwrap().len(), 3);
                assert_eq!(input["extended_login"], true);
                assert_eq!(
                    input["dsWebAuthToken"],
                    if self.verified.get() {
                        "temporary-final"
                    } else {
                        "temporary-first"
                    }
                );
                assert_eq!(
                    input["accountCountryCode"],
                    if self.china { "CHN" } else { "USA" }
                );
                headers.insert(
                    SET_COOKIE,
                    format!(
                        "web={}; Domain={domain}; Secure; Path=/; HttpOnly",
                        self.cookie()
                    )
                    .parse()
                    .unwrap(),
                );
                json!({"dsInfo":{"dsid":if self.china {"1001"}else{"1002"},"appleId":self.account()},
                    "isExtendedLogin":self.extended, "hsaTrustedBrowser":false,
                    "hsaChallengeRequired":self.otp && !self.verified.get(),
                    "webservices":{"premiummailsettings":{"url":format!("{}:443/", self.service_url),
                        "status":if self.has_mail {"active"}else{"inactive"}}}})
            }
            VALIDATE => {
                assert_eq!(body, b"null");
                status = self.validate_status.get();
                if status == 200 {
                    self.validations.set(self.validations.get() + 1);
                    headers.insert(
                        SET_COOKIE,
                        format!(
                            "renewed={}; Domain={domain}; Secure; Path=/; HttpOnly",
                            self.validations.get()
                        )
                        .parse()
                        .unwrap(),
                    );
                } else {
                    headers.insert(
                        SET_COOKIE,
                        format!("web=invalid; Domain={domain}; Secure; Path=/")
                            .parse()
                            .unwrap(),
                    );
                }
                let mut result = json!({
                    "dsInfo":{"dsid":if self.mismatched_id.get() {"999"} else if self.china {"1001"}else{"1002"}},
                    "hsaChallengeRequired":false
                });
                if self.deny_extension {
                    result["isExtendedLogin"] = json!(false);
                }
                // 两份模拟响应分别覆盖带空闲时长和省略空闲时长的情况。
                if self.china {
                    result["timeOutInterval"] = json!("600000");
                }
                result
            }
            LIST => {
                assert_eq!(req.method(), Method::GET);
                json!({"success":true,"result":{"hmeEmails":[{"hme":"available@icloud.com","label":"样例",
                       "anonymousId":"unique","isActive":true,"success":!self.invalid_list.get()}]}})
            }
            GENERATE => {
                assert_eq!(req.method(), Method::POST);
                json!({"success":true,"result":{"hme":"available@icloud.com"}})
            }
            RESERVE => {
                assert_eq!(req.method(), Method::POST);
                assert_eq!(json_body()["hme"], "available@icloud.com");
                assert!(!json_body()["label"].as_str().unwrap().is_empty());
                if self.fail_confirm.get() {
                    return Err("模拟连接中断".into());
                }
                json!({"success":true,"result":{"hme":{"hme":"available@icloud.com","anonymousId":"unique"}}})
            }
            _ => panic!("网页会话走了未预期的接口 {path}"),
        };
        Ok(Reply {
            status,
            headers,
            data: serde_json::to_vec(&data).unwrap(),
        })
    }
}

fn register(mail: &std::sync::Arc<Mailbox>, service: &Service) -> Owner {
    let account = call(
        mail,
        json!({"action":"saveAccount","service":"ICLOUD","email":service.account()}),
    );
    owner(&mail.db().unwrap(), account["id"].as_str().unwrap()).unwrap()
}

fn begin(mail: &Mailbox, target: &Owner, service: &Service) -> Result<Value> {
    mail.preview.lock().unwrap().latest = "test".into();
    mail.cloud_login_with(target, "test", service.sign_in(), &|| false, service)
}

fn due(mail: &Mailbox, target: &Owner) {
    mail.db()
        .unwrap()
        .execute(
            "UPDATE mail_auth SET icloud_renew_at=0 WHERE channel='SERVICE' AND account_id=?",
            [&target.id],
        )
        .unwrap();
}

#[test]
fn regions_survive_verification_restart_and_independent_scheduled_renewal() {
    let (dir, m, _, _) = setup();
    let services = [Service::new(true), Service::new(false)];
    let targets = services.each_ref().map(|s| register(&m, s));
    for (s, t) in services.iter().zip(&targets) {
        ready(&m, &t.id, "IMAP");
        let otp = begin(&m, t, s).unwrap();
        assert_eq!(otp["status"], "OTP_REQUIRED");
        assert_eq!(otp["verificationMethod"] == "sms", s.china);
        assert!(m.restore_cloud_session(t).unwrap().is_none());
        let submit = |code: &str| {
            m.cloud_login_with(
                t,
                "test",
                Login::Verify {
                    challenge_id: otp["challengeId"].as_str().unwrap().into(),
                    code: code.into(),
                },
                &|| false,
                s,
            )
        };
        assert_eq!(submit("000000").unwrap()["retry"], true);
        assert_eq!(submit("123456").unwrap()["status"], "LOGGED_IN");
        assert!(submit("123456").is_err());
        let paths = s.take_paths();
        assert_eq!(paths.iter().filter(|p| *p == LOGIN).count(), 2);
        assert_eq!(paths.last().unwrap(), VALIDATE);
        assert!(!paths
            .iter()
            .any(|p| matches!(p.as_str(), LIST | GENERATE | RESERVE)));
        let session = m.restore_cloud_session(t).unwrap().unwrap();
        assert_eq!(session.china, s.china);
        let stored = session.saved(&t.login).unwrap();
        assert!(!String::from_utf8_lossy(&stored).contains("temporary-"));
        due(&m, t);
    }
    drop(m);
    let m = Mailbox::open(dir.path(), true, |_| {}).unwrap();
    for (s, t) in services.iter().zip(&targets) {
        let start = now();
        m.renew_cloud_with(&t.id, s).unwrap();
        let recovered = m.restore_cloud_session(t).unwrap().unwrap();
        let interval = if s.china { 400_000 } else { 20 * 60_000 };
        assert!((start + interval..=now() + interval).contains(&recovered.renew_at));
        m.renew_cloud_with(&t.id, s).unwrap();
        assert_eq!(s.take_paths(), [VALIDATE]);
        assert!(matches!(
            m.cloud_pull_with(t, "req", &|| false, s).unwrap(),
            Outcome::List(_)
        ));
        assert_eq!(s.take_paths(), [VALIDATE, LIST]);
        assert_eq!(
            &*crate::provider::secret(&m.db().unwrap(), &t.id, "IMAP").unwrap(),
            "fixture"
        );
    }
    let (s, t) = (&services[0], &targets[0]);
    for status in [503, 429, 403] {
        due(&m, t);
        s.validate_status.set(status);
        assert!(m.renew_cloud_with(&t.id, s).is_err());
        assert!(m.restore_cloud_session(t).unwrap().unwrap().renew_at > now());
    }
    due(&m, t);
    s.validate_status.set(401);
    m.renew_cloud_with(&t.id, s).unwrap();
    assert!(m.restore_cloud_session(t).unwrap().is_none());
    let cause: String=m.db().unwrap().query_row(
        "SELECT error_code FROM mail_auth WHERE channel='SERVICE' AND account_id=? AND status='REAUTH'",
        [&t.id], |row| row.get(0)).unwrap();
    assert_eq!(cause, "ICLOUD_RENEW_401");
    assert!(matches!(
        m.cloud_pull_with(&targets[1], "req", &|| false, &services[1])
            .unwrap(),
        Outcome::List(_)
    ));
}

#[test]
fn unconfirmed_mismatched_or_cross_region_login_preserves_previous_session() {
    let (_dir, m, _, _) = setup();
    let mut s = Service::new(true);
    s.otp = false;
    let target = register(&m, &s);
    let old = Session::default();
    m.save_cloud_session(&target, Verified(&old), &|| false)
        .unwrap();
    s.extended = false;
    assert!(begin(&m, &target, &s)
        .unwrap_err()
        .to_string()
        .contains("未确认保持登录"));
    s.extended = true;
    s.deny_extension = true;
    assert!(begin(&m, &target, &s).is_err());
    s.deny_extension = false;
    s.has_mail = false;
    assert!(begin(&m, &target, &s).is_err());
    s.has_mail = true;
    s.mismatched_id.set(true);
    assert!(begin(&m, &target, &s).is_err());
    s.mismatched_id.set(false);
    s.service_url = "https://p1-maildomainws.icloud.com".into();
    assert!(begin(&m, &target, &s).is_err());
    assert!(!m.restore_cloud_session(&target).unwrap().unwrap().china);
    assert!(!s.take_paths().iter().any(|p| p.contains("/account/manage")));
}

#[test]
fn web_manual_and_scheduled_creation_never_replays_ambiguous_write() {
    for scheduled in [false, true] {
        let (_dir, m, _, _) = setup();
        let mut s = Service::new(scheduled);
        s.otp = false;
        let t = register(&m, &s);
        assert_eq!(begin(&m, &t, &s).unwrap()["status"], "LOGGED_IN");
        s.take_paths();
        s.invalid_list.set(true);
        let outcome = m.cloud_pull_with(&t, "req", &|| false, &s).unwrap();
        assert!(matches!(outcome,Outcome::Prompt(p) if p["status"]=="LIST_ERROR"));
        s.take_paths();
        s.invalid_list.set(false);
        s.fail_confirm.set(scheduled);
        let work = Work::Create {
            account_id: t.id.clone(),
            label: "样例".into(),
            count: 1,
        };
        let Reservation::Started(job) = reserve(
            &m.db().unwrap(),
            work,
            "web-create",
            if scheduled { now() } else { 0 },
        )
        .unwrap() else {
            panic!()
        };
        let mut report = Report::default();
        let result = m.cloud_batch_with(&job, &mut report, &s);
        assert!(result.is_ok(), "{result:?}");
        m.finish(&job, report, result).unwrap();
        let mut paths = vec![VALIDATE, GENERATE, RESERVE];
        if scheduled {
            paths.push(LIST);
        }
        assert_eq!(s.take_paths(), paths);
    }
}

#[test]
fn omitted_login_option_still_uses_legacy_mode() {
    for data in [
        json!({"mode":"signIn","password":"fixture"}),
        json!({"mode":"signIn","password":"fixture","china":true,"keepSignedIn":false}),
    ] {
        assert!(matches!(
            serde_json::from_value::<Login>(data).unwrap(),
            Login::SignIn {
                keep_signed_in: false,
                ..
            }
        ));
    }
}
