//! 用户明确选择「保持登录状态」时使用的 iCloud 网页会话。
//! 登录挑战只存活于本次 Pending。定时复核只使用已验证的地区、身份和 Cookie。
use super::{
    failed, header, verification_required, Flow, Reply, Session, Site, Validation, AUTH, CLIENT,
    FORMAT, PORTAL,
};
use crate::{id, Result};
use reqwest::{blocking::Request, header::SET_COOKIE, Method, Url};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use zeroize::Zeroizing;

const WEB_CLIENT: &str = "d39ba9916b7251055b22c7f910e2ea796ee65e98b2ddecea8f5dde8d9d1a815d";
const BUILD: &str = "2646Build26";
const LOGIN: &str = "/setup/ws/1/accountLogin";
const VALIDATE: &str = "/setup/ws/1/validate";
const LIST: &str = "/v2/hme/list";
const GENERATE: &str = "/v1/hme/generate";
const RESERVE: &str = "/v1/hme/reserve";
const UNCONFIRMED: &str = "Apple 未确认保持登录，原会话未更改。可取消勾选后重新登录。";
const WRONG_ACCOUNT: &str = "iCloud 返回的账户与当前主邮箱不匹配，请检查登录账户和地区";
const NO_MAIL: &str = "iCloud 未提供隐藏邮件地址服务，请检查账户地区和 iCloud+ 权限";

#[derive(Default)]
pub(super) struct SignIn {
    pub(super) token: Zeroizing<String>,
    pub(super) country: String,
    phone: Option<u64>,
}

#[derive(Clone, Serialize, Deserialize)]
pub(super) struct Account {
    client_id: String,
    dsid: String,
    mail: Option<String>,
}

impl Account {
    pub(super) fn valid(&self, china: bool) -> bool {
        uuid::Uuid::parse_str(&self.client_id).is_ok()
            && valid_id(&self.dsid)
            && self
                .mail
                .as_ref()
                .is_none_or(|base| valid_mail(base, china))
    }
}

fn valid_id(value: &str) -> bool {
    !value.is_empty() && value.len() <= 32 && value.bytes().all(|b| b.is_ascii_digit())
}

// 服务分区由 Apple 分配。只允许本区的邮件服务，禁止将响应中的任意 URL 用作请求目标。
fn valid_mail(base: &str, china: bool) -> bool {
    let suffix = if china {
        "maildomainws.icloud.com.cn"
    } else {
        "maildomainws.icloud.com"
    };
    let Some(prefix) = base
        .strip_prefix("https://")
        .and_then(|v| v.strip_suffix(suffix))
    else {
        return false;
    };
    prefix.is_empty()
        || prefix
            .strip_prefix('p')
            .and_then(|p| p.strip_suffix('-'))
            .is_some_and(|n| n.len() <= 6 && valid_id(n))
}

impl Session {
    pub(in crate::icloud) fn start_web_login(&mut self) {
        self.web = Some(Account {
            client_id: id().to_ascii_uppercase(),
            dsid: String::new(),
            mail: None,
        });
    }

    pub(in crate::icloud) fn sms_verification(&self) -> bool {
        self.web_auth.phone.is_some()
    }

    pub(super) fn login_site(&self) -> (&'static str, &'static str, &'static str) {
        match (self.web.is_some(), self.china) {
            (false, _) => (PORTAL, CLIENT, "11"),
            (true, true) => ("https://www.icloud.com.cn", WEB_CLIENT, "6"),
            (true, false) => ("https://www.icloud.com", WEB_CLIENT, "6"),
        }
    }

    fn setup(&self) -> &'static str {
        if self.china {
            "https://setup.icloud.com.cn"
        } else {
            "https://setup.icloud.com"
        }
    }
}

// 只使用服务端为当前挑战指定的短信目标。不能仅根据账户中存在手机号码推断验证码类型。
fn sms_phone(data: &[u8]) -> Result<Option<u64>> {
    fn parse(root: &Value) -> Result<Option<u64>> {
        let options = root
            .pointer("/direct/twoSV")
            .or_else(|| root.get("twoSV"))
            .unwrap_or(root);
        let phones = &options["phoneNumberVerification"];
        let selected = options
            .get("trustedPhoneNumber")
            .or_else(|| phones.get("trustedPhoneNumber"));
        let mode = options
            .get("mode")
            .or_else(|| phones.get("mode"))
            .and_then(Value::as_str);
        let sms = match mode {
            Some("sms") => true,
            Some(_) => false,
            None => {
                options["hasTrustedDevices"] != true
                    && selected.is_some_and(|p| p["pushMode"] == "sms")
            }
        };
        if !sms {
            return Ok(None);
        }
        let number = selected.or_else(|| {
            let entries = phones
                .get("trustedPhoneNumbers")
                .or_else(|| options.get("trustedPhoneNumbers"))?
                .as_array()?;
            (entries.len() == 1).then(|| &entries[0])
        });
        let phone = number
            .and_then(|v| v["id"].as_u64())
            .ok_or("Apple 未指定短信验证号码，请重新登录")?;
        Ok(Some(phone))
    }
    if let Ok(json) = serde_json::from_slice::<Value>(data) {
        return parse(&json);
    }
    // /auth 也可能返回包含初始化数据的页面。只读取其中的 JSON，不运行页面脚本。
    if let Ok(html) = std::str::from_utf8(data) {
        for script in html.split("<script").skip(1) {
            let Some((tag, body)) = script.split_once('>') else {
                continue;
            };
            if !(tag.contains("boot_args") || tag.contains("application/json")) {
                continue;
            }
            let Some((raw, _)) = body.split_once("</script>") else {
                continue;
            };
            if let Ok(value) = serde_json::from_str::<Value>(raw) {
                if let Some(phone) = parse(&value)? {
                    return Ok(Some(phone));
                }
            }
        }
    }
    Ok(None)
}

fn matches_login(info: &Value, login: &str) -> bool {
    let matches = |v: &Value| {
        v.as_str()
            .is_some_and(|s| s.trim().eq_ignore_ascii_case(login))
    };
    [
        "appleId",
        "primaryEmail",
        "appleIdAlias",
        "iCloudAppleIdAlias",
    ]
    .iter()
    .any(|key| matches(&info[*key]))
        || info["appleIdAliases"]
            .as_array()
            .is_some_and(|a| a.iter().any(matches))
        || info["appleIdEntries"]
            .as_array()
            .is_some_and(|a| a.iter().any(|v| matches(&v["value"])))
}

impl Flow<'_> {
    fn web_request(&self, path: &str, body: Option<Value>) -> Result<(Url, Reply)> {
        let s = &self.session;
        let account = s.web.as_ref().ok_or(FORMAT)?;
        let setup = matches!(path, LOGIN | VALIDATE);
        let base = if setup {
            s.setup()
        } else {
            account
                .mail
                .as_deref()
                .filter(|url| valid_mail(url, s.china))
                .ok_or(NO_MAIL)?
        };
        let mut url = Url::parse(&format!("{base}{path}")).map_err(|_| FORMAT)?;
        {
            let mut params = url.query_pairs_mut();
            params
                .append_pair("clientBuildNumber", BUILD)
                .append_pair("clientMasteringNumber", BUILD)
                .append_pair("clientId", &account.client_id);
            if setup {
                params.append_pair("requestId", &id());
            } else {
                params.append_pair("dsid", &account.dsid);
                if path == GENERATE {
                    params.append_pair("langCode", if s.china { "zh-cn" } else { "en-us" });
                }
            }
        }
        let method = if path == LIST {
            Method::GET
        } else {
            Method::POST
        };
        let mut req = Request::new(method, url.clone());
        let headers = req.headers_mut();
        let (portal, _, _) = s.login_site();
        header(headers, "origin", portal)?;
        header(headers, "referer", &format!("{portal}/"))?;
        header(headers, "accept", "application/json, text/plain, */*")?;
        header(
            headers,
            "accept-language",
            if s.china {
                "zh-CN,zh;q=0.9"
            } else {
                "en-US,en;q=0.9"
            },
        )?;
        s.attach_cookies(&url, headers)?;
        if let Some(data) = body {
            header(headers, "content-type", "text/plain;charset=UTF-8")?;
            *req.body_mut() = Some(serde_json::to_vec(&data).map_err(|_| FORMAT)?.into());
        }
        Ok((url, self.send(req, path == RESERVE)?))
    }

    pub(super) fn prepare_web_verification(&mut self, login: &str, otp: &Reply) -> Result<()> {
        self.session.web_auth.phone = sms_phone(&otp.data)?;
        // 有些账号仅在完成验证码后才取得登录材料。不能为此提前结束验证或重复提交密码。
        if !self.session.web_auth.token.is_empty() && !self.session.web_auth.country.is_empty() {
            self.web_login(login, true)?;
        }
        Ok(())
    }

    pub(super) fn verify_web(&mut self, code: &str, login: &str) -> Result<bool> {
        let (kind, body) = if let Some(phone) = self.session.web_auth.phone {
            (
                "phone",
                json!({"mode":"sms","phoneNumber":{"id":phone},"securityCode":{"code":code}}),
            )
        } else {
            ("trusteddevice", json!({"securityCode":{"code":code}}))
        };
        let reply = self.request(
            Site::Login,
            &format!("{AUTH}/verify/{kind}/securitycode"),
            Some(body),
            "",
        )?;
        if matches!(reply.status, 400 | 401 | 403 | 422) {
            return Ok(false);
        }
        if reply.status != 204 {
            reply.require(200)?;
            if !reply.data.is_empty() && failed(&reply.json()?) {
                return Ok(false);
            }
        }
        self.web_login(login, false)?;
        Ok(true)
    }

    pub(super) fn web_login(&mut self, login: &str, pending: bool) -> Result<()> {
        let auth = &self.session.web_auth;
        if auth.token.is_empty() || auth.country.is_empty() {
            return Err(UNCONFIRMED.into());
        }
        let (url, reply) = self.web_request(LOGIN, Some(json!({
            "dsWebAuthToken":auth.token.as_str(), "accountCountryCode":auth.country, "extended_login":true
        })))?;
        reply.require(200)?;
        let data = reply.json()?;
        if failed(&data) || data["isExtendedLogin"] != true {
            return Err(UNCONFIRMED.into());
        }
        if !pending
            && (data["hsaChallengeRequired"] != false || verification_required(&data).is_some())
        {
            return Err("Apple 仍需完成安全验证，未替换原会话".into());
        }
        self.apply_web_account(&data, Some(login))?;
        self.session.receive_cookies(&url, &reply);
        if !pending {
            self.session.web_auth = SignIn::default();
        }
        Ok(())
    }

    fn apply_web_account(&mut self, data: &Value, login: Option<&str>) -> Result<()> {
        if data["isUnderMaintenance"] == true {
            return Err("iCloud 服务维护中，请稍后重试".into());
        }
        let info = &data["dsInfo"];
        let dsid = info["dsid"]
            .as_str()
            .filter(|s| valid_id(s))
            .ok_or(FORMAT)?;
        let account = self.session.web.as_mut().ok_or(FORMAT)?;
        if login.is_some_and(|name| !matches_login(info, name))
            || (!account.dsid.is_empty() && account.dsid != dsid)
        {
            return Err(WRONG_ACCOUNT.into());
        }
        if let Some(settings) = data["webservices"].get("premiummailsettings") {
            let mail = settings["url"].as_str().map(|v| {
                let base = v.strip_suffix('/').unwrap_or(v);
                base.strip_suffix(":443").unwrap_or(base)
            });
            if mail.is_some_and(|value| !valid_mail(value, self.session.china)) {
                return Err("iCloud 邮件服务地址与账户地区不符".into());
            }
            account.mail = mail
                .filter(|_| settings["status"].is_null() || settings["status"] == "active")
                .map(str::to_owned);
        }
        account.dsid = dsid.to_owned();
        Ok(())
    }

    pub(super) fn validate_web(&mut self) -> Result<Validation> {
        // 登录后、重启恢复、后台到期及业务前复核都只验证会话，绝不重放登录。
        let (url, reply) = self.web_request(VALIDATE, Some(Value::Null))?;
        if reply.status == 401 {
            return Ok(Validation::Reauth("401"));
        }
        if !matches!(reply.status, 200 | 409 | 412) {
            reply.require(200)?;
        }
        let data = reply.json()?;
        if let Some(reason) = verification_required(&data) {
            return Ok(Validation::Reauth(reason));
        }
        reply.require(200)?;
        if failed(&data) {
            return Err(FORMAT.into());
        }
        self.apply_web_account(&data, None)?;
        // 首次复核时只核对服务地址，不发起清单请求。新凭据不可用时保留原有会话。
        if self.session.login_at == 0 {
            if data["isExtendedLogin"] == false {
                return Err(UNCONFIRMED.into());
            }
            self.web_mail_root()?;
        }
        self.schedule_next(&data)?;
        self.session.receive_cookies(&url, &reply);
        Ok(Validation::Valid)
    }

    pub(super) fn web_mail_root(&self) -> Result<String> {
        self.session
            .web
            .as_ref()
            .and_then(|w| w.mail.clone())
            .ok_or_else(|| NO_MAIL.into())
    }

    fn mail_request(&mut self, key: &str, path: &str, body: Option<Value>) -> Result<Reply> {
        if key != self.web_mail_root()? {
            return Err(NO_MAIL.into());
        }
        let (url, reply) = self.web_request(path, body)?;
        if (200..300).contains(&reply.status)
            && reply.headers.contains_key(SET_COOKIE)
            && reply.json().is_ok_and(|data| mail_success(&data, path))
        {
            self.session.receive_cookies(&url, &reply);
            self.session.rotated = true;
        }
        Ok(reply)
    }

    pub(super) fn web_list(&mut self, key: &str) -> Result<Option<Vec<u8>>> {
        let response = self.mail_request(key, LIST, None)?;
        if response.status == 401 {
            return Ok(None);
        }
        response.require(200)?;
        let data = response.json()?;
        if !mail_success(&data, LIST) {
            return Err("未能读取 iCloud+ 隐私邮箱清单，请检查服务权限后重试".into());
        }
        Ok(Some(response.data))
    }

    pub(super) fn web_candidate(&mut self, key: &str) -> Result<Reply> {
        self.mail_request(key, GENERATE, None)
    }

    pub(super) fn web_confirm(&mut self, key: &str, email: &str, label: &str) -> Result<Reply> {
        self.mail_request(
            key,
            RESERVE,
            Some(json!({"hme":email,"label":label,"note":""})),
        )
    }
}

fn mail_success(data: &Value, path: &str) -> bool {
    let result = &data["result"];
    if data["success"] != true || failed(data) || failed(result) || failed(&result["hme"]) {
        return false;
    }
    if path == LIST {
        return result["hmeEmails"]
            .as_array()
            .is_some_and(|rows| rows.iter().all(|row| row.is_object() && !failed(row)));
    }
    let row = if result["hme"].is_object() {
        &result["hme"]
    } else {
        result
    };
    [row, &row["hme"], &row["emailAddress"], &row["email"]]
        .into_iter()
        .any(|v| v.as_str().is_some_and(|s| s.ends_with("@icloud.com")))
        || (path == RESERVE && row["anonymousId"].as_str().is_some_and(|s| !s.is_empty()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mail_endpoints_and_codes_are_bound_to_current_region_and_challenge() {
        assert!(valid_mail("https://p27-maildomainws.icloud.com.cn", true));
        assert!(valid_mail("https://p9-maildomainws.icloud.com", false));
        for base in [
            "https://p27-maildomainws.icloud.com.cn",
            "http://p2-maildomainws.icloud.com",
            "https://maildomainws.icloud.com:8443",
            "https://maildomainws.icloud.com.other.invalid",
            "https://other.invalid/p1-maildomainws.icloud.com",
            "https://me@p8-maildomainws.icloud.com",
        ] {
            assert!(!valid_mail(base, false));
        }
        assert_eq!(
            sms_phone(
                br#"{"mode":"sms","phoneNumberVerification":{"trustedPhoneNumbers":[{"id":2}]}}"#
            )
            .unwrap(),
            Some(2)
        );
        assert!(sms_phone(br#"{"mode":"sms","trustedPhoneNumbers":[{"id":1},{"id":2}]}"#).is_err());
        assert_eq!(
            sms_phone(
                br#"{"hasTrustedDevices":true,"trustedPhoneNumber":{"id":1,"pushMode":"sms"}}"#
            )
            .unwrap(),
            None
        );
    }

    #[test]
    fn malformed_mail_replies_do_not_rotate_authorization() {
        for data in [
            json!({"success":true,"result":{"hme":{"success":false,"hme":"bad@icloud.com"}}}),
            json!({"success":true,"result":{"hmeEmails":[{"error":"failure"}]}}),
            json!({"success":true,"result":{}}),
            json!({"result":{"hme":"test@icloud.com"}}),
        ] {
            for path in [LIST, GENERATE, RESERVE] {
                assert!(!mail_success(&data, path));
            }
        }
    }

    #[test]
    #[ignore = "network: anonymous iCloud landing page and sign-in frame, no account or password"]
    fn public_icloud_initialization() {
        let transport = super::super::client().unwrap();
        for china in [false, true] {
            let mut session = Session {
                china,
                ..Default::default()
            };
            session.start_web_login();
            let mut flow = Flow {
                session,
                transport: &transport,
                stopped: &|| false,
            };
            let region = if china { "CN" } else { "GLOBAL" };
            let result = flow.initialize();
            assert!(result.is_ok(), "{region} initialization failed: {result:?}");
            println!("{region} portal and sign-in frame OK");
        }
    }
}
