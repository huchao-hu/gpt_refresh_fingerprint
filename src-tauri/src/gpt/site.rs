//! 与 qq-code 相同，后台请求 ChatGPT 的身份和试用活动接口。
use super::{
    chrome::{Client, Response},
    model::Session,
    subscription::{record, text},
    TaskFailure as TrialError, R,
};
use chrono::Offset;
use serde_json::Value;
use std::io::Read;

#[cfg(test)]
#[path = "site/tests.rs"]
mod tests;

const MISMATCH: &str = "ChatGPT 返回的账号与所选邮箱不一致，未保存结果";
const INVALID: &str = "ChatGPT 返回的账号资料格式异常";
const ME: &str = "https://chatgpt.com/backend-api/me";
pub(super) const CHECK: &str = "https://chatgpt.com/backend-api/accounts/check/v4-2023-04-27";

#[derive(Clone, Copy)]
enum Endpoint {
    Identity,
    Trial,
}

impl Endpoint {
    fn denial(self, status: u16, body: impl Read) -> TrialError {
        super::rejection(status, body).unwrap_or_else(|| self.failure(status))
    }

    fn label(self) -> &'static str {
        match self {
            Self::Identity => "账号身份接口",
            Self::Trial => "试用资格接口",
        }
    }

    fn failure(self, status: u16) -> TrialError {
        // 身份被明确拒绝与仅试用访问受限分开。未知范围的 403 不能判定账号失效。
        match (self, status) {
            (Self::Identity, 401) => TrialError::InvalidSession,
            (Self::Trial, 401 | 403) => TrialError::Restricted,
            _ => TrialError::Other(format!(
                "{} 返回 HTTP {status}，试用状态未修改",
                self.label()
            )),
        }
    }
}

fn read(response: Response, endpoint: Endpoint) -> Result<Value, TrialError> {
    let status = response.status();
    if !status.is_success() {
        return Err(endpoint.denial(status.as_u16(), response));
    }
    serde_json::from_reader(response.take(512 * 1024)).map_err(|_| {
        TrialError::Other(format!("{} 返回内容无效，试用状态未修改", endpoint.label()))
    })
}

fn identity(value: &Value, email: &str) -> R<()> {
    let actual = text(&value["email"])
        .or_else(|| text(&value["user"]["email"]))
        .ok_or(INVALID)?;
    if !actual.eq_ignore_ascii_case(email) {
        return Err(MISMATCH.into());
    }
    Ok(())
}

fn trial(value: &Value) -> R<bool> {
    // 返回信息不完整时不能覆盖上次确认结果。
    let unknown = "本次未确认试用资格";
    let campaigns = value["eligible_promo_campaigns"]
        .as_object()
        .ok_or(unknown)?;
    let Some(plus) = campaigns.get("plus") else {
        return Ok(false);
    };
    let id = text(&plus["id"])
        .filter(|s| !s.trim().is_empty())
        .ok_or(unknown)?;
    Ok(id == "plus-1-month-free")
}

fn result(me: &Value, accounts: &Value, email: &str, workspace: &str) -> R<bool> {
    identity(me, email)?;
    // /session account.id 与 /accounts/check account_id 不一定是同一种标识。
    // qq-code 在找不到对应 ID 时选服务端标记的 default 行。
    let entry = record(accounts, workspace).or_else(|_| record(accounts, ""))?;
    for address in [text(&entry["email"]), text(&entry["account"]["email"])]
        .into_iter()
        .flatten()
    {
        if !address.eq_ignore_ascii_case(email) {
            return Err(MISMATCH.into());
        }
    }
    trial(entry)
}

pub(super) async fn check(
    proxy: &str,
    email: &str,
    session: &Session,
    cancelled: impl Fn() -> bool,
) -> Result<bool, TrialError> {
    if session.access.is_empty() {
        return Err("账号缺少 Access Token，请先登录".into());
    }
    let device = if session.chat_device_id.is_empty() {
        uuid::Uuid::new_v4().to_string()
    } else {
        session.chat_device_id.clone()
    };
    let fingerprint = &session.chat_fingerprint;
    let http = Client::on_runtime(proxy, &device, fingerprint.clone(), &session.chat_cookie)?;
    let timezone = fingerprint
        .timezone
        .parse::<chrono_tz::Tz>()
        .map_err(|_| "登录指纹的时区无效")?;
    let offset = chrono::Utc::now()
        .with_timezone(&timezone)
        .offset()
        .fix()
        .local_minus_utc();
    let check_url = format!("{CHECK}?timezone_offset_min={}", -offset / 60);
    let fetch = async |url: &str, endpoint: Endpoint| -> Result<Value, TrialError> {
        if cancelled() {
            return Err(super::CANCELED.into());
        }
        let path = reqwest::Url::parse(url)
            .map_err(|_| INVALID)?
            .path()
            .to_string();
        let response = http
            .get(url)
            .headers(fingerprint.common_headers("https://chatgpt.com/"))
            .bearer_auth(&session.access)
            .header("accept", "*/*")
            .header("oai-device-id", &device)
            .header("oai-language", &fingerprint.locale)
            .header("referer", "https://chatgpt.com/")
            .header("x-openai-target-path", &path)
            .header("x-openai-target-route", &path)
            .send_async()
            .await
            .map_err(|e| format!("{} {e}", endpoint.label()))?;
        let value = read(response, endpoint)?;
        if cancelled() {
            return Err(super::CANCELED.into());
        }
        Ok(value)
    };
    let me = fetch(ME, Endpoint::Identity).await?;
    identity(&me, email)?;
    let accounts = fetch(&check_url, Endpoint::Trial).await?;
    result(&me, &accounts, email, &session.workspace).map_err(TrialError::Other)
}
