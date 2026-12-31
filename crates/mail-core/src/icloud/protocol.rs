//! Apple Account 客户端。所有请求固定目标，禁止重定向和自动重发，不把 Apple 响应、凭据或链接写入错误。
use super::proof::{Challenge, Exchange};
use crate::{id, Result};
use cookie_store::CookieStore;
use reqwest::{
    blocking::{Client, Request},
    header::{HeaderMap, HeaderValue, COOKIE, SET_COOKIE},
    Method, Url,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{io::Read, time::Duration};
use zeroize::Zeroizing;

mod web;

const PORTAL: &str = "https://account.apple.com";
const API: &str = "https://appleid.apple.com";
const ID: &str = "https://idmsa.apple.com";
const AUTH: &str = "/appleauth/auth";
const TOKEN: &str = "/account/manage/gs/ws/token";
const CLIENT: &str = "af1139274f266b22b68c2a3e7ad932cb3c0bbe854e13a79af78dcc73136882c3";
const FORMAT: &str = "Apple 服务响应异常，请稍后重试";
const NETWORK: &str = "无法连接 Apple 服务，请检查网络后重试";
const CAP: u64 = 4 * 1024 * 1024;
const COMPLETE: &str = "/account/manage/email/private/add/complete";

pub(super) struct Reply {
    pub status: u16,
    pub headers: HeaderMap,
    pub data: Vec<u8>,
}
impl Reply {
    fn require(&self, expected: u16) -> Result<()> {
        if self.status == expected {
            return Ok(());
        }
        Err(match self.status {
            412 => "Apple 暂未允许此请求，请检查账户提示后重试".into(),
            429 => "Apple 请求过于频繁，请稍后再试".into(),
            403 => "Apple 未允许此操作，请检查账户和服务权限".into(),
            _ => format!("Apple 服务请求失败（HTTP {}）", self.status).into(),
        })
    }
    // HTTP 成功也可能返回业务错误，不能让错误响应删除本机上次验证过的凭据。
    fn accepts_rotation(&self, path: &str) -> bool {
        if !(200..300).contains(&self.status) {
            return false;
        }
        let Ok(data) = self.json() else { return false };
        if failed(&data) || failed(&data["privateEmail"]) {
            return false;
        }
        let present = |v: &Value| v.as_str().is_some_and(|s| !s.trim().is_empty());
        match path {
            "/account/manage" => present(&data["apiKey"]),
            "/account/manage/email/private" => {
                data["result"]["hmeEmails"].is_array()
                    || (data["privateEmailList"].is_array()
                        && data["inactivePrivateEmailList"].is_array())
            }
            "/account/manage/email/private/add" => {
                present(&data["emailAddress"]) || present(&data["privateEmail"]["emailAddress"])
            }
            COMPLETE => [&data, &data["privateEmail"]].into_iter().any(|row| {
                row["success"] == true
                    || [
                        "emailAddress",
                        "email",
                        "hme",
                        "id",
                        "privateEmailId",
                        "anonymousId",
                    ]
                    .iter()
                    .any(|key| present(&row[*key]))
            }),
            _ => false,
        }
    }
    fn json(&self) -> Result<Value> {
        serde_json::from_slice(&self.data).map_err(|_| FORMAT.into())
    }
}

pub(super) trait Transport {
    fn send(&self, req: Request) -> Result<Reply>;
}

pub(super) fn client() -> Result<Client> {
    Client::builder()
        .https_only(true)
        .redirect(reqwest::redirect::Policy::none())
        .retry(reqwest::retry::never())
        .user_agent(concat!("CodexAegis/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(8))
        .timeout(Duration::from_secs(18))
        .build()
        .map_err(|_| NETWORK.into())
}

impl Transport for Client {
    fn send(&self, req: Request) -> Result<Reply> {
        let res = self.execute(req).map_err(|err| {
            if err.is_timeout() {
                "Apple 服务连接超时，请重试"
            } else {
                NETWORK
            }
        })?;
        let status = res.status().as_u16();
        let headers = res.headers().clone();
        // 已明确拒绝的请求不再读取错误正文，避免正文读取中断掩盖 401、403 或限流。
        if matches!(status, 401 | 403 | 429) {
            return Ok(Reply {
                status,
                headers,
                data: Vec::new(),
            });
        }
        let mut data = Vec::new();
        res.take(CAP + 1)
            .read_to_end(&mut data)
            .map_err(|_| NETWORK)?;
        if data.len() as u64 > CAP {
            return Err("Apple 服务返回的数据过大".into());
        }
        Ok(Reply {
            status,
            headers,
            data,
        })
    }
}

#[derive(Default)]
pub(super) struct Session {
    // 登录时间只记录来源。调度只读 mail_auth 中的下次验证时间，不解密无关账户。
    pub login_at: i64,
    pub renew_at: i64,
    // 已成功的业务请求可能轮换 Cookie 或 scnt，在下一次令牌复核前先持久化。
    pub rotated: bool,
    cookies: CookieStore,
    scnt: String,
    auth_scnt: String,
    attributes: String,
    auth_id: String,
    frame: String,
    pub china: bool,
    web: Option<web::Account>,
    // 仅在登录和本次验证码之间保留，绝不写入 Saved。
    web_auth: web::SignIn,
}

#[derive(Serialize, Deserialize)]
struct Saved {
    cookies: String,
    scnt: String,
    login: String,
    china: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    web: Option<web::Account>,
}

impl Session {
    fn attach_cookies(&self, url: &Url, headers: &mut HeaderMap) -> Result<()> {
        let cookies = self
            .cookies
            .get_request_values(url)
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>()
            .join("; ");
        header(headers, COOKIE.as_str(), &cookies)
    }

    fn receive_cookies(&mut self, url: &Url, reply: &Reply) {
        for value in reply.headers.get_all(SET_COOKIE) {
            if let Ok(cookie) = value.to_str() {
                let _ = self.cookies.parse(cookie, url);
            }
        }
    }

    pub fn saved(&self, login: &str) -> Result<Zeroizing<Vec<u8>>> {
        let mut buf = Vec::new();
        cookie_store::serde::json::save_incl_expired_and_nonpersistent(&self.cookies, &mut buf)
            .map_err(|_| FORMAT)?;
        if buf.len() > 128 * 1024 {
            return Err(FORMAT.into());
        }
        let data = Saved {
            cookies: String::from_utf8(buf).map_err(|_| FORMAT)?,
            scnt: self.scnt.clone(),
            login: login.into(),
            china: self.china,
            web: self.web.clone(),
        };
        Ok(Zeroizing::new(
            serde_json::to_vec(&data).map_err(|_| FORMAT)?,
        ))
    }
    pub fn restore(bytes: &[u8], login: &str) -> Option<Self> {
        let data: Saved = serde_json::from_slice(bytes).ok()?;
        if !data.login.eq_ignore_ascii_case(login) {
            return None;
        }
        if data.web.as_ref().is_some_and(|web| !web.valid(data.china)) {
            return None;
        }
        let cookies = cookie_store::serde::json::load(data.cookies.as_bytes()).ok()?;
        Some(Self {
            cookies,
            scnt: data.scnt,
            china: data.china,
            web: data.web,
            ..Self::default()
        })
    }
}

pub(super) struct Flow<'a> {
    pub session: Session,
    pub transport: &'a dyn Transport,
    pub stopped: &'a dyn Fn() -> bool,
}

#[derive(Clone, Copy)]
pub(super) enum Validation {
    Valid,
    Reauth(&'static str),
}

// 仅明确拒绝授权时才清除本机记录。异常正文、限流等继续按临时错误处理。
fn verification_required(data: &Value) -> Option<&'static str> {
    if data["hsaChallengeRequired"] == true
        || data["hsa2Required"] == true
        || data["twoFactorAuthenticationRequired"] == true
    {
        Some("CHALLENGE")
    } else if data["isSessionValid"] == false {
        Some("INVALID")
    } else {
        None
    }
}

fn header(h: &mut HeaderMap, k: &'static str, v: &str) -> Result<()> {
    if !v.is_empty() {
        let mut value = HeaderValue::from_str(v).map_err(|_| FORMAT)?;
        value.set_sensitive(true);
        h.insert(k, value);
    }
    Ok(())
}

#[derive(PartialEq)]
enum Site {
    Portal,
    Bootstrap,
    Frame,
    Login,
    Account,
}

impl Flow<'_> {
    pub(super) fn uses_icloud_plus(&self) -> bool {
        self.session.web.is_some()
    }

    fn send(&self, req: Request, confirming: bool) -> Result<Reply> {
        if (self.stopped)() {
            return Err("拉取已取消".into());
        }
        let reply = self.transport.send(req)?;
        // 已经发出的创建确认有明确结果时必须保存，取消只阻止后续请求。
        if !confirming && (self.stopped)() {
            return Err("拉取已取消".into());
        }
        Ok(reply)
    }

    fn request(
        &mut self,
        site: Site,
        path: &str,
        body: Option<Value>,
        api_key: &str,
    ) -> Result<Reply> {
        let (portal, client, domain) = self.session.login_site();
        let base = match site {
            Site::Portal | Site::Bootstrap => portal,
            Site::Frame | Site::Login => ID,
            Site::Account => API,
        };
        let url = Url::parse(&format!("{base}{path}")).map_err(|_| FORMAT)?;
        let s = &mut self.session;
        let mut req = Request::new(
            if path == COMPLETE {
                Method::PUT
            } else if body.is_some() {
                Method::POST
            } else {
                Method::GET
            },
            url.clone(),
        );
        let h = req.headers_mut();
        header(
            h,
            "accept-language",
            if s.china {
                "zh-CN,zh;q=0.9"
            } else {
                "en-US,en;q=0.9"
            },
        )?;
        if site != Site::Bootstrap {
            s.attach_cookies(&url, h)?;
        }
        if matches!(site, Site::Frame | Site::Portal) {
            header(h, "accept", "text/html,application/xhtml+xml,*/*")?;
            if site == Site::Frame {
                header(h, "referer", &format!("{portal}/"))?;
            }
        } else {
            header(h, "accept", "application/json, text/plain, */*")?;
            header(h, "content-type", "application/json")?;
            if site == Site::Login {
                for (k, v) in [
                    ("origin", ID),
                    ("referer", "https://idmsa.apple.com/"),
                    ("x-apple-widget-key", client),
                    ("x-apple-app-id", client),
                    ("x-apple-oauth-client-id", client),
                    ("x-apple-oauth-redirect-uri", portal),
                    ("x-apple-oauth-response-type", "code"),
                    ("x-apple-oauth-response-mode", "web_message"),
                    ("x-apple-oauth-client-type", "firstPartyAuth"),
                    ("x-apple-domain-id", domain),
                    ("x-apple-locale", if s.china { "zh_CN" } else { "en_US" }),
                    ("x-apple-frame-id", &s.frame),
                    ("x-apple-oauth-state", &s.frame),
                    ("x-apple-id-session-id", &s.auth_id),
                    ("scnt", &s.auth_scnt),
                    ("x-apple-auth-attributes", &s.attributes),
                ] {
                    header(h, k, v)?;
                }
                if s.web.is_some() {
                    header(h, "x-apple-oauth-require-grant-code", "true")?;
                }
            } else {
                header(h, "origin", PORTAL)?;
                header(h, "referer", "https://account.apple.com/")?;
                header(h, "x-apple-i-timezone", "Asia/Shanghai")?;
                header(h, "x-apple-i-request-context", "ca")?;
                if site == Site::Account {
                    header(h, "scnt", &s.scnt)?;
                    header(h, "x-apple-api-key", api_key)?;
                }
            }
        }
        if let Some(data) = body {
            *req.body_mut() = Some(serde_json::to_vec(&data).map_err(|_| FORMAT)?.into())
        }
        let reply = self.send(req, path == COMPLETE)?;
        let s = &mut self.session;
        // 业务接口拒绝请求时可能附带过期 Cookie。复核必须使用最后一次有效的会话。
        if site == Site::Account && path != TOKEN {
            if !(reply.headers.contains_key(SET_COOKIE) || reply.headers.contains_key("scnt"))
                || !reply.accepts_rotation(path)
            {
                return Ok(reply);
            }
            s.rotated = true;
        }
        if site != Site::Bootstrap {
            s.receive_cookies(&url, &reply);
        }
        let update = |key: &str, target: &mut String| {
            if let Some(v) = reply
                .headers
                .get(key)
                .and_then(|v| v.to_str().ok())
                .filter(|v| !v.is_empty())
            {
                *target = v.to_owned()
            }
        };
        if matches!(site, Site::Login | Site::Frame) {
            update("x-apple-auth-attributes", &mut s.attributes)
        }
        if site == Site::Login {
            update("scnt", &mut s.auth_scnt);
            if s.web.is_some() && matches!(reply.status, 200 | 201 | 204 | 409) {
                update("x-apple-session-token", &mut s.web_auth.token);
                update("x-apple-id-account-country", &mut s.web_auth.country);
            }
            if !path.contains("/federate") && !path.ends_with("/signin/init") {
                update("x-apple-id-session-id", &mut s.auth_id)
            }
        }
        if site == Site::Account {
            update("scnt", &mut s.scnt)
        }
        Ok(reply)
    }

    fn initialize(&mut self) -> Result<()> {
        let frame = id();
        self.session.frame = frame.clone();
        let (portal, client, _) = self.session.login_site();
        let version = if self.uses_icloud_plus() {
            "latest"
        } else {
            "8.0.2"
        };
        let redirect=format!("{AUTH}/authorize/signin?frame_id={frame}&skVersion=7&iframeId={frame}&client_id={client}&redirect_uri={portal}&response_type=code&response_mode=web_message&state={frame}&authVersion={version}");
        self.request(Site::Portal, "/", None, "")?.require(200)?;
        self.request(Site::Frame, &redirect, None, "")?
            .require(200)?;
        if self.uses_icloud_plus() {
            return Ok(());
        }
        let init = self.request(Site::Bootstrap, "/bootstrap/portal", None, "")?;
        init.require(200)?;
        if !matches!(
            init.json()?["apiUrl"].as_str(),
            Some("https://appleid.apple.com" | "https://appleid.apple.com/")
        ) {
            return Err(FORMAT.into());
        }
        self.request(Site::Account, TOKEN, None, "")?.require(401)?;
        self.request(Site::Frame, &redirect, None, "")?.require(200)
    }

    /// 返回 true 时仅允许继续本次双重认证，不保存密码。
    pub fn login(&mut self, login: &str, password: &str) -> Result<bool> {
        self.initialize()?;
        self.request(
            Site::Login,
            &format!("{AUTH}/federate?isRememberMeEnabled=true"),
            Some(json!({"accountName":login,"rememberMe":true})),
            "",
        )?
        .require(200)?;
        let exchange = Exchange::new()?;
        let init = self.request(
            Site::Login,
            &format!("{AUTH}/signin/init"),
            Some(json!({"a":exchange.public(),"accountName":login,"protocols":["s2k","s2k_fo"]})),
            "",
        )?;
        init.require(200)?;
        let challenge: Challenge = serde_json::from_slice(&init.data).map_err(|_| FORMAT)?;
        let (m1, m2) = exchange.respond(login, password, &challenge)?;
        let complete=self.request(Site::Login,&format!("{AUTH}/signin/complete?isRememberMeEnabled=true"),
            Some(json!({"accountName":login,"rememberMe":true,"trustTokens":[],"m1":m1,"m2":m2,"c":challenge.c})),"")?;
        if complete.status == 409 {
            let otp = self.request(Site::Login, AUTH, None, "")?;
            if otp.status != 201 {
                otp.require(200)?
            }
            if self.uses_icloud_plus() {
                self.prepare_web_verification(login, &otp)?;
            }
            return Ok(true);
        }
        if matches!(complete.status, 401 | 403) {
            return Err("Apple 账户或密码未通过验证".into());
        }
        complete.require(200)?;
        if self.uses_icloud_plus() {
            self.web_login(login, false)?;
        }
        Ok(false)
    }

    pub fn verify(&mut self, code: &str, login: &str) -> Result<bool> {
        if self.uses_icloud_plus() {
            return self.verify_web(code, login);
        }
        let reply = self.request(
            Site::Login,
            &format!("{AUTH}/verify/trusteddevice/securitycode"),
            Some(json!({"securityCode":{"code":code}})),
            "",
        )?;
        if matches!(reply.status, 400 | 401 | 403 | 422) {
            return Ok(false);
        }
        reply.require(204)?;
        Ok(true)
    }

    // 独立确认登录状态。后续清单接口故障不应丢弃已通过验证的会话。
    pub(super) fn validate(&mut self) -> Result<Validation> {
        if self.uses_icloud_plus() {
            return self.validate_web();
        }
        let response = self.request(Site::Account, TOKEN, None, "")?;
        if response.status == 401 {
            return Ok(Validation::Reauth("401"));
        }
        // 单独的 403、409 等不能判定凭据失效。只有明确要求交互验证时才提示重新登录。
        if !matches!(response.status, 200 | 409 | 412) {
            response.require(200)?;
        }
        let token = response.json()?;
        if let Some(reason) = verification_required(&token) {
            return Ok(Validation::Reauth(reason));
        }
        response.require(200)?;
        if !token.is_object() || failed(&token) {
            return Err(FORMAT.into());
        }
        self.schedule_next(&token)?;
        Ok(Validation::Valid)
    }

    // 按 Apple 空闲时间的三分之二安排下次检查。省略该字段时使用 20 分钟。
    fn schedule_next(&mut self, token: &Value) -> Result<()> {
        let interval = match token.get("timeOutInterval") {
            Some(n) => {
                let ms = n
                    .as_i64()
                    .or_else(|| n.as_str()?.parse().ok())
                    .filter(|n| *n > 0)
                    .ok_or(FORMAT)?;
                (ms.saturating_mul(2) / 3).clamp(30_000, super::MAX_RENEW_MS)
            }
            None => super::MAX_RENEW_MS,
        };
        self.session.renew_at = crate::now().saturating_add(interval);
        Ok(())
    }

    pub(super) fn account_key(&mut self) -> Result<Option<String>> {
        if self.uses_icloud_plus() {
            return self.web_mail_root().map(Some);
        }
        let account = self.request(Site::Account, "/account/manage", None, "")?;
        if account.status == 401 {
            return Ok(None);
        }
        account.require(200)?;
        let info = account.json()?;
        if failed(&info) {
            return Err(FORMAT.into());
        }
        let key = info["apiKey"]
            .as_str()
            .filter(|v| !v.is_empty())
            .ok_or(FORMAT)?;
        Ok(Some(key.to_owned()))
    }

    pub(super) fn candidate(&mut self, key: &str) -> Result<Reply> {
        if self.uses_icloud_plus() {
            return self.web_candidate(key);
        }
        self.request(
            Site::Account,
            "/account/manage/email/private/add",
            Some(json!({})),
            key,
        )
    }

    pub(super) fn confirm(&mut self, key: &str, email: &str, label: &str) -> Result<Reply> {
        if self.uses_icloud_plus() {
            return self.web_confirm(key, email, label);
        }
        self.request(
            Site::Account,
            COMPLETE,
            Some(json!({"emailAddress":email,"label":label,"note":""})),
            key,
        )
    }

    pub fn list(&mut self, on_read: impl FnOnce()) -> Result<Option<Vec<u8>>> {
        let Some(key) = self.account_key()? else {
            return Ok(None);
        };
        on_read();
        self.list_with_key(&key)
    }

    pub(super) fn list_with_key(&mut self, key: &str) -> Result<Option<Vec<u8>>> {
        if self.uses_icloud_plus() {
            return self.web_list(key);
        }
        let response = self.request(Site::Account, "/account/manage/email/private", None, key)?;
        if response.status == 401 {
            return Ok(None);
        }
        response.require(200)?;
        Ok(Some(response.data))
    }
}

pub(super) fn failed(entry: &Value) -> bool {
    entry["success"] == false
        || ["error", "errors", "serviceErrors"]
            .iter()
            .any(|key| match &entry[*key] {
                Value::Null | Value::Bool(false) => false,
                Value::String(s) => !s.is_empty(),
                Value::Array(a) => !a.is_empty(),
                Value::Object(o) => !o.is_empty(),
                _ => true,
            })
}

#[test]
#[ignore = "network: anonymous Apple sign-in initialization only, no account or login submission"]
fn apple_public_login_initialization() {
    let transport = client().unwrap();
    let mut flow = Flow {
        session: Session::default(),
        transport: &transport,
        stopped: &|| false,
    };
    flow.initialize().unwrap();
}
