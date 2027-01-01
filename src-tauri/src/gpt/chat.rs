//! 参考 qq-code 的非交互登录顺序：OAuth、密码、Sentinel、TOTP、回调、会话校验。
//! 只访问 ChatGPT、Auth 和 Sentinel 三个固定域名；不会启动浏览器。
use super::{
    chrome::{Client, Fingerprint, RequestBuilder, Response},
    model::{OfficialRejection, Session},
    now, subscription, TaskFailure as LoginError, CANCELED, R,
};
use base64::{engine::general_purpose::STANDARD, Engine};
use hmac::{Hmac, Mac};
use reqwest::{header::LOCATION, Url};
use serde_json::{json, Value};
use sha1::Sha1;
use std::{io::Read, time::Instant};
use time::{format_description::well_known::Rfc3339, OffsetDateTime};
use zeroize::Zeroizing;

const CHAT: &str = "https://chatgpt.com/";
const AUTH: &str = "https://auth.openai.com/";
const SENTINEL: &str = "https://sentinel.openai.com/";
const NETWORK: &str = "后台登录请求失败，请检查网络或代理";
const IDENTITY: &str = "登录返回的账号与所选邮箱不一致，未保存授权";
const CLIENT_BUILD: &str = "8690212";
const CLIENT_VERSION: &str = "prod-01e2e28be691381cd82f4d9cc32c32f65c723ad8";
const ME_PATH: &str = "/backend-api/me";

#[derive(Clone, Copy)]
enum LoginPhase {
    Password,
    Mfa,
}

fn login_response(status: u16, body: impl Read, phase: LoginPhase) -> Result<Value, LoginError> {
    let body = serde_json::from_reader::<_, Value>(body.take(512 * 1024));
    // 对齐 qq-code：密码阶段同时核对 error.type，MFA 阶段只核对精确的官方错误码。
    if status >= 400 {
        if let Ok(root) = &body {
            if matches!(phase, LoginPhase::Mfa) || root["error"]["type"] == "invalid_request_error"
            {
                let reason = root["error"]["code"]
                    .as_str()
                    .and_then(OfficialRejection::from_code);
                if let Some(reason) = reason {
                    return Err(LoginError::Official(reason));
                }
            }
        }
    }
    let (step, rejected) = match phase {
        LoginPhase::Password => ("验证密码", "账号密码被拒绝"),
        LoginPhase::Mfa => ("验证 2FA", "2FA 验证码被拒绝，请核对密钥和系统时间"),
    };
    if matches!(status, 401 | 403) {
        return Err(rejected.into());
    }
    if !(200..300).contains(&status) {
        return Err(format!("{step} 返回 HTTP {status}").into());
    }
    body.map_err(|_| format!("{step} 返回内容无效").into())
}

fn allowed(url: &Url) -> bool {
    url.scheme() == "https"
        && url.port().is_none()
        && url.username().is_empty()
        && url.password().is_none()
        && matches!(
            url.host_str(),
            Some("chatgpt.com" | "auth.openai.com" | "sentinel.openai.com")
        )
}

fn json_response(response: Response, step: &str) -> R<Value> {
    let status = response.status();
    if !status.is_success() {
        return Err(format!("{step} 返回 HTTP {}", status.as_u16()));
    }
    serde_json::from_reader(response.take(512 * 1024)).map_err(|_| format!("{step} 返回内容无效"))
}

fn account_json(mut response: Response, step: &str) -> Result<Value, LoginError> {
    if let Some(LoginError::Official(reason)) =
        super::rejection(response.status().as_u16(), &mut response)
    {
        return Err(LoginError::Official(reason));
    }
    json_response(response, step).map_err(LoginError::Other)
}

fn text<'a>(body: &'a Value, field: &str) -> Option<&'a str> {
    body[field]
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn same_email(body: &Value, email: &str) -> R<()> {
    let actual = text(body, "email")
        .or_else(|| text(&body["user"], "email"))
        .ok_or("登录响应缺少账号邮箱")?;
    if !actual.eq_ignore_ascii_case(email) {
        return Err(IDENTITY.into());
    }
    Ok(())
}

fn expiry(body: &Value) -> R<u64> {
    let expires = text(body, "expires").ok_or("登录会话缺少过期时间")?;
    let instant = OffsetDateTime::parse(expires, &Rfc3339).map_err(|_| "登录会话的过期时间无效")?;
    let seconds = u64::try_from(instant.unix_timestamp()).map_err(|_| "登录会话已过期")?;
    if seconds <= now() {
        return Err("登录会话已过期".into());
    }
    Ok(seconds)
}

fn has_session_cookie(cookie: &str) -> bool {
    cookie.split(';').any(|part| {
        let Some((name, value)) = part.trim().split_once('=') else {
            return false;
        };
        if value.is_empty() {
            return false;
        }
        name.ends_with("session-token")
            || name
                .rsplit_once("session-token.")
                .is_some_and(|(_, chunk)| {
                    !chunk.is_empty() && chunk.bytes().all(|c| c.is_ascii_digit())
                })
    })
}

fn session_fields(body: &Value, email: &str, prior: Option<&Session>) -> R<(String, String, u64)> {
    same_email(body, email)?;
    let subject = text(&body["user"], "id").unwrap_or(email);
    let workspace = text(&body["account"], "id").ok_or("登录会话缺少工作区 ID")?;
    if let Some(old) = prior.filter(|s| !s.chat_cookie.is_empty()) {
        if old.subject != subject || (!old.workspace.is_empty() && old.workspace != workspace) {
            return Err(IDENTITY.into());
        }
    }
    Ok((subject.into(), workspace.into(), expiry(body)?))
}

fn totp_at(secret: &str, seconds: u64) -> R<String> {
    let mut key = Zeroizing::new(Vec::new());
    let mut bits = 0_u32;
    let mut buffer = 0_u32;
    for ch in secret.chars().filter(|c| !matches!(c, ' ' | '=')) {
        let digit = match ch.to_ascii_uppercase() {
            'A'..='Z' => ch.to_ascii_uppercase() as u32 - 'A' as u32,
            '2'..='7' => ch as u32 - '2' as u32 + 26,
            _ => return Err("保存的 2FA 密钥不是有效的 Base32".into()),
        };
        buffer = (buffer << 5) | digit;
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            key.push(((buffer >> bits) & 255) as u8);
        }
    }
    if key.is_empty() {
        return Err("请先保存 2FA 密钥".into());
    }
    let mut mac = Hmac::<Sha1>::new_from_slice(&key).map_err(|_| "无法计算 2FA 验证码")?;
    mac.update(&(seconds / 30).to_be_bytes());
    let bytes = mac.finalize().into_bytes();
    let offset = (bytes[19] & 0x0f) as usize;
    let value = (u32::from(bytes[offset] & 0x7f) << 24)
        | (u32::from(bytes[offset + 1]) << 16)
        | (u32::from(bytes[offset + 2]) << 8)
        | u32::from(bytes[offset + 3]);
    Ok(format!("{:06}", value % 1_000_000))
}

fn pow_hash(value: &str) -> String {
    let mut hash = 0x811c9dc5_u32;
    for byte in value.bytes() {
        hash = (hash ^ u32::from(byte)).wrapping_mul(0x01000193);
    }
    hash ^= hash >> 16;
    hash = hash.wrapping_mul(0x85ebca6b);
    hash ^= hash >> 13;
    hash = hash.wrapping_mul(0xc2b2ae35);
    hash ^= hash >> 16;
    format!("{hash:08x}")
}

fn proof_data(session_id: &str, fingerprint: &Fingerprint) -> Value {
    let timezone = fingerprint
        .timezone
        .parse::<chrono_tz::Tz>()
        .unwrap_or(chrono_tz::America::New_York);
    let utc = chrono::Utc::now();
    let local = utc.with_timezone(&timezone);
    let zone_name = match fingerprint.timezone.as_str() {
        "America/New_York" | "America/Toronto" => "北美东部时间",
        "America/Chicago" => "北美中部时间",
        "America/Los_Angeles" => "北美太平洋时间",
        "Europe/London" => "英国时间",
        "Australia/Sydney" => "澳大利亚东部时间",
        _ => "北美东部时间",
    };
    let date = format!(
        "{} ({})",
        local.format("%a %b %d %Y %H:%M:%S GMT%z"),
        zone_name
    );
    let performance = 4_000.0 + (uuid::Uuid::new_v4().as_u128() % 6_000_000) as f64 / 1000.0;
    let origin = utc.timestamp_millis() as f64 - performance;
    json!([
        3000,
        date,
        4395630592_u64,
        0,
        fingerprint.user_agent,
        "https://sentinel.openai.com/backend-api/sentinel/sdk.js",
        null,
        fingerprint.locale,
        format!(
            "{},{}",
            fingerprint.locale,
            fingerprint.locale.split('-').next().unwrap_or("en")
        ),
        0,
        "storageBuckets−[object StorageBucketManager]",
        format!(
            "__reactContainer${}",
            &uuid::Uuid::new_v4().simple().to_string()[..11]
        ),
        "captureEvents",
        performance,
        session_id,
        "",
        24,
        origin,
        0,
        0,
        0,
        0,
        0,
        0,
        0
    ])
}

fn proof(
    seed: &str,
    difficulty: &str,
    data: &mut Value,
    cancelled: &dyn Fn() -> bool,
) -> R<String> {
    if seed.is_empty() || difficulty.is_empty() || difficulty.len() > 8 {
        return Err("Sentinel 挑战参数无效".into());
    }
    let started = Instant::now();
    for nonce in 0..500_000 {
        if nonce % 1024 == 0 && cancelled() {
            return Err(CANCELED.into());
        }
        data[3] = json!(nonce);
        data[9] = json!(started.elapsed().as_millis());
        let payload = STANDARD.encode(serde_json::to_vec(data).map_err(|_| "Sentinel 编码失败")?);
        if pow_hash(&(seed.to_owned() + &payload))[..difficulty.len()] <= *difficulty {
            return Ok(payload + "~S");
        }
    }
    Err("Sentinel 挑战计算失败".into())
}

struct Flow {
    http: Client,
    fingerprint: Fingerprint,
    device: String,
    session: String,
    logging: String,
}

impl Flow {
    fn new(proxy: &str) -> R<Self> {
        let device = uuid::Uuid::new_v4().to_string();
        let fingerprint = Fingerprint::random()?;
        let http = Client::new(proxy, &device, fingerprint.clone(), "")?;
        Ok(Self {
            http,
            fingerprint,
            device,
            session: uuid::Uuid::new_v4().to_string(),
            logging: uuid::Uuid::new_v4().to_string(),
        })
    }

    fn request<'a>(&self, request: RequestBuilder<'a>) -> RequestBuilder<'a> {
        request.headers(self.fingerprint.common_headers(CHAT))
    }

    fn get_json(&self, url: &str, step: &str) -> Result<Value, LoginError> {
        let response = self
            .request(self.http.get(url))
            .header("referer", CHAT)
            .header("content-type", "application/json")
            .send()
            .map_err(|_| NETWORK)?;
        account_json(response, step)
    }

    fn navigate(&self, start: Url, document: bool, cancelled: &dyn Fn() -> bool) -> R<()> {
        let mut url = start;
        for _ in 0..20 {
            if cancelled() {
                return Err(CANCELED.into());
            }
            if !allowed(&url) {
                return Err("登录跳转地址不在允许的域名内".into());
            }
            let mut request = self
                .request(self.http.get(url.as_str()))
                .header("referer", if document { CHAT } else { AUTH });
            if document {
                request = request
                    .header("accept", "text/html,application/xhtml+xml,application/xml;q=0.9,image/avif,image/webp,image/apng,*/*;q=0.8,application/signed-exchange;v=b3;q=0.7")
                    .header("sec-fetch-dest", "document")
                    .header("sec-fetch-mode", "navigate")
                    .header("upgrade-insecure-requests", "1");
            }
            let response = request.send().map_err(|_| NETWORK)?;
            if response.status().is_redirection() {
                let location = response
                    .headers()
                    .get(LOCATION)
                    .and_then(|v| v.to_str().ok())
                    .ok_or("登录跳转缺少地址")?;
                url = url.join(location).map_err(|_| "登录跳转地址无效")?;
                continue;
            }
            if !response.status().is_success() {
                return Err(format!("登录页面返回 HTTP {}", response.status().as_u16()));
            }
            return Ok(());
        }
        Err("登录跳转次数过多".into())
    }

    fn sentinel_token(&self, cancelled: &dyn Fn() -> bool) -> R<String> {
        let mut data = proof_data(&self.session, &self.fingerprint);
        let seed = format!("0.{}", uuid::Uuid::new_v4().as_u128());
        let requirements = "gAAAAAC".to_owned() + &proof(&seed, "0", &mut data, cancelled)?;
        let endpoint = "https://sentinel.openai.com/backend-api/sentinel/req";
        let challenge = json_response(
            self.request(self.http.post(endpoint))
                .header("accept", "application/json")
                .header("content-type", "text/plain;charset=UTF-8")
                .header("origin", SENTINEL.trim_end_matches('/'))
                .header(
                    "referer",
                    "https://sentinel.openai.com/backend-api/sentinel/frame.html?sv=20260219f9f6",
                )
                .body(
                    json!({"p":requirements,"id":self.device,"flow":"password_verify"}).to_string(),
                )
                .send()
                .map_err(|_| NETWORK)?,
            "Sentinel 挑战",
        )?;
        let token = text(&challenge, "token").ok_or("Sentinel 未返回挑战令牌")?;
        let pow_seed = text(&challenge["proofofwork"], "seed").ok_or("Sentinel 缺少计算参数")?;
        let difficulty =
            text(&challenge["proofofwork"], "difficulty").ok_or("Sentinel 缺少计算参数")?;
        let enforcement =
            "gAAAAAB".to_owned() + &proof(pow_seed, difficulty, &mut data, cancelled)?;
        // qq-code 的密码流程允许 t/so 缺失；官方要求交互挑战时由 HTTP 状态明确报错。
        Ok(
            json!({"p":enforcement,"t":"","c":token,"id":self.device,"flow":"password_verify"})
                .to_string(),
        )
    }

    fn cookie(&self) -> R<String> {
        let cookie = self.http.cookie();
        if !has_session_cookie(&cookie) {
            return Err("登录回调没有建立 ChatGPT 会话".into());
        }
        Ok(cookie)
    }
}

fn continue_url(body: &Value) -> R<Url> {
    if body["page"]["type"] != "external_url" {
        return Err("2FA 验证没有返回登录回调".into());
    }
    let value = text(body, "continue_url")
        .or_else(|| text(&body["page"]["payload"], "url"))
        .ok_or("2FA 验证缺少登录回调地址")?;
    let url = Url::parse(value).map_err(|_| "2FA 登录回调地址无效")?;
    if !allowed(&url) {
        return Err("2FA 登录回调地址不在允许的域名内".into());
    }
    Ok(url)
}

pub(super) fn login(
    proxy: &str,
    email: &str,
    password: &str,
    secret: &str,
    old: Option<&Session>,
    cancelled: &dyn Fn() -> bool,
    progress: &dyn Fn(&str),
) -> Result<(Session, Option<&'static str>), LoginError> {
    if password.is_empty() {
        return Err("请先保存登录密码".into());
    }
    if secret.trim().is_empty() {
        return Err("请先保存 2FA 密钥".into());
    }
    let flow = Flow::new(proxy)?;
    progress("login");
    let providers = flow.get_json("https://chatgpt.com/api/auth/providers", "OAuth 服务列表")?;
    if providers["openai"]["id"] != "openai" {
        return Err("ChatGPT 未返回 OpenAI 登录方式".into());
    }
    let csrf = flow.get_json("https://chatgpt.com/api/auth/csrf", "CSRF")?;
    let csrf = text(&csrf, "csrfToken").ok_or("CSRF 令牌缺失")?;
    let mut url = Url::parse("https://chatgpt.com/api/auth/signin/openai").map_err(|_| NETWORK)?;
    url.query_pairs_mut()
        .append_pair("prompt", "login")
        .append_pair("ext-passkey-client-capabilities", "11111")
        .append_pair("ext-oai-did", &flow.device)
        .append_pair("auth_session_logging_id", &flow.logging)
        .append_pair("screen_hint", "login_or_signup")
        .append_pair("login_hint", email);
    let sign_in = account_json(
        flow.request(flow.http.post(url.as_str()))
            .header("referer", CHAT)
            .form(&[("callbackUrl", CHAT), ("csrfToken", csrf), ("json", "true")])
            .send()
            .map_err(|_| NETWORK)?,
        "启动 OAuth",
    )?;
    let auth_url = text(&sign_in, "url").ok_or("OAuth 未返回授权地址")?;
    flow.navigate(
        Url::parse(auth_url).map_err(|_| "OAuth 授权地址无效")?,
        true,
        cancelled,
    )?;
    if cancelled() {
        return Err(CANCELED.into());
    }
    progress("password");
    let sentinel = flow.sentinel_token(cancelled)?;
    let password = Zeroizing::new(password.to_owned());
    let verify = flow
        .request(
            flow.http
                .post("https://auth.openai.com/api/accounts/password/verify"),
        )
        .header("origin", AUTH.trim_end_matches('/'))
        .header("referer", AUTH)
        .header("accept", "application/json")
        .header("openai-sentinel-token", sentinel)
        .header(
            "x-access-flow-invocation-id",
            uuid::Uuid::new_v4().to_string(),
        )
        .json(&json!({"password":password.as_str()}))
        .send()
        .map_err(|_| NETWORK)?;
    let password_result = login_response(verify.status().as_u16(), verify, LoginPhase::Password)?;
    if password_result["page"]["type"] != "mfa_challenge" {
        return Err("登录未进入 2FA 验证，请检查账号的验证方式".into());
    }
    let factors = password_result["page"]["payload"]["factors"].as_array();
    let factor = factors.and_then(|items| items.iter().find(|f| f["factor_type"] == "totp"));
    let factor_id = factor
        .and_then(|f| text(f, "id"))
        .or_else(|| text(&password_result["page"]["payload"], "factor_id"))
        .ok_or("2FA 挑战缺少验证器 ID")?;
    progress("mfa");
    let issue = flow
        .request(
            flow.http
                .post("https://auth.openai.com/api/accounts/mfa/issue_challenge"),
        )
        .header("origin", AUTH.trim_end_matches('/'))
        .header("referer", AUTH)
        .json(&json!({"id":factor_id,"type":"totp","force_fresh_challenge":false}))
        .send()
        .map_err(|_| NETWORK)?;
    if !issue.status().is_success() {
        let status = issue.status().as_u16();
        if let Some(error @ LoginError::Official(_)) = super::rejection(status, issue) {
            return Err(error);
        }
        return Err(format!("发起 2FA 验证返回 HTTP {status}").into());
    }
    let code = Zeroizing::new(totp_at(secret, now())?);
    let mfa = flow
        .request(
            flow.http
                .post("https://auth.openai.com/api/accounts/mfa/verify"),
        )
        .header("origin", AUTH.trim_end_matches('/'))
        .header("referer", AUTH)
        .json(&json!({"id":factor_id,"type":"totp","code":code.as_str()}))
        .send()
        .map_err(|_| NETWORK)?;
    let next = continue_url(&login_response(
        mfa.status().as_u16(),
        mfa,
        LoginPhase::Mfa,
    )?)?;
    progress("callback");
    flow.navigate(next, false, cancelled)?;
    let session_json = flow.get_json("https://chatgpt.com/api/auth/session", "登录会话")?;
    let cookie = flow.cookie()?;
    let (subject, workspace, expires) = session_fields(&session_json, email, old)?;
    let access = text(&session_json, "accessToken").ok_or("登录会话缺少 Access Token")?;
    let me = flow
        .request(flow.http.get("https://chatgpt.com/backend-api/me"))
        .bearer_auth(access)
        .header("referer", CHAT)
        .header("oai-client-build-number", CLIENT_BUILD)
        .header("oai-client-version", CLIENT_VERSION)
        .header("oai-device-id", &flow.device)
        .header("oai-language", &flow.fingerprint.locale)
        .header("oai-session-id", &flow.session)
        .header("x-openai-target-path", ME_PATH)
        .header("x-openai-target-route", ME_PATH)
        .send()
        .map_err(|_| NETWORK)?;
    let me = account_json(me, "登录身份")?;
    same_email(&me, email)?;
    if me["object"] != "user" || text(&me, "id").is_none() {
        return Err("ChatGPT 未确认登录身份".into());
    }
    let plan = subscription::plan(&session_json, email, &workspace);
    Ok((
        Session {
            subject,
            workspace,
            access: access.into(),
            expires,
            chat_cookie: cookie,
            chat_device_id: flow.device,
            chat_fingerprint: flow.fingerprint,
        },
        plan,
    ))
}

fn rejected_session(status: u16, body: impl Read) -> Result<bool, LoginError> {
    match super::rejection(status, body) {
        Some(LoginError::Official(reason)) => Err(LoginError::Official(reason)),
        Some(LoginError::InvalidSession) => Ok(true),
        _ => Ok(status == 401),
    }
}

pub(super) fn profile(
    proxy: &str,
    email: &str,
    session: &mut Session,
) -> Result<(Option<Value>, Option<&'static str>, bool), LoginError> {
    Client::runtime()?.block_on(profile_async(proxy, email, session))
}

pub(super) async fn profile_async(
    proxy: &str,
    email: &str,
    session: &mut Session,
) -> Result<(Option<Value>, Option<&'static str>, bool), LoginError> {
    if session.chat_cookie.is_empty() {
        return Err("不是 ChatGPT 登录会话".into());
    }
    let device = if session.chat_device_id.is_empty() {
        uuid::Uuid::new_v4().to_string()
    } else {
        session.chat_device_id.clone()
    };
    let http = Client::on_runtime(
        proxy,
        &device,
        session.chat_fingerprint.clone(),
        &session.chat_cookie,
    )?;
    let mut response = http
        .get("https://chatgpt.com/api/auth/session")
        .headers(session.chat_fingerprint.common_headers(CHAT))
        .header("content-type", "application/json")
        .send_async()
        .await?;
    if rejected_session(response.status().as_u16(), &mut response)? {
        return Ok((None, None, false));
    }
    let cookie = http.cookie();
    // 失败响应可能没有 Cookie。让原错误处理保留 403、限流和服务器异常的原因。
    if response.status().is_success() && !has_session_cookie(&cookie) {
        return Ok((None, None, false));
    }
    let body = json_response(response, "刷新登录会话")?;
    if body.as_object().is_some_and(|fields| fields.is_empty()) {
        return Ok((None, None, false));
    }
    let (subject, workspace, expires) = session_fields(&body, email, Some(session))?;
    let access = text(&body, "accessToken").ok_or("登录会话缺少 Access Token")?;
    let renewed = access != session.access || cookie != session.chat_cookie;
    let task_session = uuid::Uuid::new_v4().to_string();
    let mut me = http
        .get("https://chatgpt.com/backend-api/me")
        .bearer_auth(access)
        .headers(session.chat_fingerprint.common_headers(CHAT))
        .header("oai-client-build-number", CLIENT_BUILD)
        .header("oai-client-version", CLIENT_VERSION)
        .header("oai-device-id", &device)
        .header("oai-language", &session.chat_fingerprint.locale)
        .header("oai-session-id", task_session)
        .header("x-openai-target-path", ME_PATH)
        .header("x-openai-target-route", ME_PATH)
        .send_async()
        .await?;
    if rejected_session(me.status().as_u16(), &mut me)? {
        return Ok((None, None, false));
    }
    let me = json_response(me, "校验登录身份")?;
    same_email(&me, email)?;
    if me["object"] != "user" || text(&me, "id").is_none() {
        return Err("ChatGPT 未确认登录身份".into());
    }
    let plan = subscription::plan(&body, email, &workspace);
    session.subject = subject;
    session.workspace = workspace;
    zeroize::Zeroize::zeroize(&mut session.access);
    session.access = access.into();
    zeroize::Zeroize::zeroize(&mut session.chat_cookie);
    session.chat_cookie = cookie;
    session.chat_device_id = device;
    session.expires = expires;
    Ok((Some(me), plan, renewed))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn explicit_account_denial_is_not_an_expired_session() {
        for status in [400, 401, 403] {
            for (code, reason) in [
                ("account_deleted", OfficialRejection::Deleted),
                ("account_deactivated", OfficialRejection::Deactivated),
            ] {
                let body = json!({"error":{"code":code}});
                assert_eq!(
                    rejected_session(status, body.to_string().as_bytes()),
                    Err(LoginError::Official(reason))
                );
            }
        }
        assert_eq!(rejected_session(401, &b""[..]), Ok(true));
        assert_eq!(rejected_session(403, &b""[..]), Ok(false));
        assert_eq!(
            rejected_session(403, br#"{"code":"token_revoked"}"#.as_slice()),
            Ok(true)
        );
        assert_eq!(
            rejected_session(200, br#"{"code":"account_deleted"}"#.as_slice()),
            Ok(false)
        );
    }
    #[test]
    fn official_login_rejections_follow_qq_code_in_both_phases() {
        for phase in [LoginPhase::Password, LoginPhase::Mfa] {
            for (code, reason) in [
                ("account_deleted", OfficialRejection::Deleted),
                ("account_deactivated", OfficialRejection::Deactivated),
            ] {
                let body =
                    json!({"error":{"type":"invalid_request_error","code":code}}).to_string();
                for status in [400, 401, 403, 500] {
                    let error = login_response(status, body.as_bytes(), phase).unwrap_err();
                    assert!(matches!(error, LoginError::Official(actual) if actual == reason));
                    assert_eq!(error.message(), reason.message());
                }
                assert!(login_response(200, body.as_bytes(), phase).is_ok());
            }
        }
        let body = br#"{"error":{"code":"account_deleted"}}"#;
        assert!(matches!(
            login_response(403, body.as_slice(), LoginPhase::Password),
            Err(LoginError::Other(_))
        ));
        assert!(matches!(
            login_response(403, body.as_slice(), LoginPhase::Mfa),
            Err(LoginError::Official(OfficialRejection::Deleted))
        ));
    }

    #[test]
    fn ordinary_login_errors_are_not_official_account_rejections() {
        for phase in [LoginPhase::Password, LoginPhase::Mfa] {
            for body in [
                "<html>account_deleted</html>",
                r#"{"error":{"type":"invalid_request_error","message":"account_deleted"}}"#,
                r#"{"error":{"type":"invalid_request_error","code":"invalid_credentials"}}"#,
                r#"{"error":{"type":"invalid_request_error","code":"invalid_totp"}}"#,
                r#"{"code":"account_deactivated"}"#,
                "",
            ] {
                for status in [400, 401, 403, 429, 500] {
                    assert!(matches!(
                        login_response(status, body.as_bytes(), phase),
                        Err(LoginError::Other(_))
                    ));
                }
            }
        }
        assert_eq!(
            login_response(401, &b""[..], LoginPhase::Password)
                .unwrap_err()
                .message(),
            "账号密码被拒绝"
        );
        assert_eq!(
            login_response(403, &b""[..], LoginPhase::Mfa)
                .unwrap_err()
                .message(),
            "2FA 验证码被拒绝，请核对密钥和系统时间"
        );
    }

    #[test]
    fn totp_matches_rfc_vector_and_rejects_bad_secret() {
        assert_eq!(
            totp_at("GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ", 59).unwrap(),
            "287082"
        );
        assert!(totp_at("bad!", 59).is_err());
    }
    #[test]
    fn only_fixed_https_origins_are_allowed() {
        for url in [
            "https://chatgpt.com/",
            "https://auth.openai.com/a",
            "https://sentinel.openai.com/b",
        ] {
            assert!(allowed(&Url::parse(url).unwrap()));
        }
        for url in [
            "http://chatgpt.com/",
            "https://chatgpt.com.evil.test/",
            "https://chatgpt.com:444/",
        ] {
            assert!(!allowed(&Url::parse(url).unwrap()));
        }
    }

    #[test]
    fn proof_and_session_binding_are_explicit() {
        let mut data = proof_data("session-test", &Fingerprint::default());
        let answer = proof("seed", "0", &mut data, &|| false).unwrap();
        let payload = answer.strip_suffix("~S").unwrap();
        assert_eq!(&pow_hash(&(String::from("seed") + payload))[..1], "0");
        assert!(STANDARD.decode(payload).is_ok());

        let expiry = (OffsetDateTime::now_utc() + time::Duration::hours(1))
            .format(&Rfc3339)
            .unwrap();
        let body = json!({"user":{"id":"user-1","email":"Owner@example.test"},
            "account":{"id":"work-1"},"expires":expiry});
        let (subject, workspace, _) = session_fields(&body, "owner@example.test", None).unwrap();
        assert_eq!((subject.as_str(), workspace.as_str()), ("user-1", "work-1"));
        let mut previous = Session::default();
        previous.subject = subject;
        previous.workspace = workspace;
        previous.chat_cookie = "session-token=old".into();
        assert!(session_fields(&body, "other@example.test", Some(&previous)).is_err());
        let mut changed = body;
        changed["account"]["id"] = json!("work-2");
        assert!(session_fields(&changed, "owner@example.test", Some(&previous)).is_err());
    }

    #[test]
    fn accepts_chunked_session_cookie() {
        assert!(has_session_cookie("__Secure-next-auth.session-token=one"));
        assert!(has_session_cookie(
            "__Secure-next-auth.session-token.0=one; __Secure-next-auth.session-token.1=two"
        ));
        assert!(!has_session_cookie("session-token.x=one"));
        assert!(!has_session_cookie("other=one"));
    }
}
