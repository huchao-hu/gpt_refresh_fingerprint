//! 只读订阅查询。只发送已有会话的访问令牌，不登录、不续期，也不调用试用检查。
use super::{record, subscription_tier, text, tier};
use crate::gpt::{now, site, Session};
use gpt_refresh_core::infra::plan_summary::expiry_seconds;
use reqwest::{redirect, Client};
use serde_json::Value;
use std::time::Duration;

const DETAILS: &str = "https://chatgpt.com/backend-api/subscriptions";
const MAX_BODY: usize = 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::gpt) enum Failure {
    Connection,
    Proxy,
    Restricted,
    Unconfirmed,
    Authorization,
}

impl Failure {
    pub(in crate::gpt) fn code(self) -> &'static str {
        match self {
            Self::Connection => "network",
            Self::Proxy => "proxy",
            Self::Restricted => "restricted",
            Self::Unconfirmed => "unconfirmed",
            Self::Authorization => "authorization",
        }
    }
}

// Ok(None) 专指确认无付费权益。套餐和日期可独立确认，不把响应正文带入待写队列。
pub(in crate::gpt) type Expiry = Result<Option<u64>, Failure>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(in crate::gpt) struct Lookup {
    pub plan: Option<&'static str>,
    pub expiry: Expiry,
}

impl Lookup {
    pub fn failed(error: Failure) -> Self {
        Self {
            plan: None,
            expiry: Err(error),
        }
    }
}

#[cfg(test)]
impl From<Expiry> for Lookup {
    fn from(expiry: Expiry) -> Self {
        Self { plan: None, expiry }
    }
}

fn date(value: &Value) -> Option<u64> {
    let seconds = if let Some(s) = text(value) {
        expiry_seconds(s)?
    } else {
        let n = value.as_f64()?;
        (if n >= 1_000_000_000_000.0 {
            n / 1000.0
        } else {
            n
        }) as i64
    };
    (946_684_800..=253_402_300_799)
        .contains(&seconds)
        .then_some(seconds as u64)
}

fn matches_owner(value: &Value, email: &str, workspace: &str) -> bool {
    [value, &value["account"]].iter().all(|item| {
        text(&item["email"]).is_none_or(|s| s.to_lowercase() == email)
            && ["account_id", "workspace_id", "chatgpt_account_id"]
                .iter()
                .filter_map(|key| text(&item[*key]))
                .all(|id| id == workspace)
    }) && text(&value["account"]["id"]).is_none_or(|id| id == workspace)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Endpoint {
    Accounts,
    Details,
}

async fn resolve(
    email: &str,
    workspace: &str,
    timestamp: u64,
    get: impl AsyncFn(Endpoint) -> Result<Value, Failure>,
) -> Lookup {
    if workspace.is_empty() || email.is_empty() {
        return Lookup::failed(Failure::Authorization);
    }
    let body = match get(Endpoint::Accounts).await {
        Ok(body) => body,
        Err(error) => return Lookup::failed(error),
    };
    let Ok(entry) = record(&body, workspace) else {
        return Lookup::failed(Failure::Unconfirmed);
    };
    if !matches_owner(entry, email, workspace)
        || !matches_owner(&entry["entitlement"], email, workspace)
    {
        return Lookup::failed(Failure::Unconfirmed);
    }
    let entitlement = &entry["entitlement"];
    let nested = entry.get("account").filter(|v| v.is_object());
    let account = nested.unwrap_or(entry);
    let until = date(&entitlement["expires_at"]).or_else(|| date(&account["expires_at"]));
    let live = until.filter(|&end| end > timestamp);
    let account_plan = nested.and_then(tier).or_else(|| tier(entry));
    let active =
        entitlement["has_active_subscription"] == true || account["has_paid_subscription"] == true;
    // 仅免费且日期缺失时需要额外判断付费标记，付费账号只解析一次权益套餐。
    let missing = entitlement["expires_at"].is_null() && account["expires_at"].is_null();
    if !active
        && live.is_none()
        && account_plan == Some("FREE")
        && (until.is_some() || (missing && tier(entitlement).is_none_or(|plan| plan == "FREE")))
    {
        return Lookup {
            plan: Some("FREE"),
            expiry: Ok(None),
        };
    }
    // 只有上面的分支能确认降级。账号为 FREE 但仍有付费标记时，不能采用已过期的旧套餐。
    let plan = if account_plan == Some("FREE") && until.is_some_and(|end| end <= timestamp) {
        None
    } else {
        subscription_tier(entitlement)
            .or(account_plan)
            .filter(|plan| *plan != "FREE")
    };
    drop(body);
    // 明细可能比已续费的权益滞后一个周期。只用本次的有效权益兜底，不把历史缓存当新结果。
    let detail = match get(Endpoint::Details).await {
        Ok(value) => value,
        Err(error) => {
            let expiry = if error == Failure::Proxy {
                Err(error)
            } else {
                live.map(Some).ok_or(error)
            };
            return Lookup { plan, expiry };
        }
    };
    if !detail.is_object() {
        return Lookup {
            plan,
            expiry: Err(Failure::Unconfirmed),
        };
    }
    if !matches_owner(&detail, email, workspace) {
        return Lookup::failed(Failure::Unconfirmed);
    }
    // 当前权益仍生效时，明细可能仍在上一账期。套餐与日期分别择优。
    let plan = if live.is_some() {
        plan
    } else {
        subscription_tier(&detail).filter(|p| *p != "FREE").or(plan)
    };
    let end = date(&detail["active_until"]).or_else(|| date(&detail["expires_at"]));
    let expiry = end
        .filter(|&t| t > timestamp)
        .or(live)
        .or(end)
        .map(Some)
        .ok_or(Failure::Unconfirmed);
    Lookup { plan, expiry }
}

async fn read(request: reqwest::RequestBuilder, via_proxy: bool) -> Result<Value, Failure> {
    let mut response = request.send().await.map_err(|error| {
        // 等待目标响应超时不能证明共用代理不可用，只报告给本次请求。
        if via_proxy && error.is_connect() && !error.is_timeout() {
            Failure::Proxy
        } else {
            Failure::Connection
        }
    })?;
    match response.status().as_u16() {
        200 => {}
        407 if via_proxy => return Err(Failure::Proxy),
        401 | 403 | 429 => return Err(Failure::Restricted),
        _ => return Err(Failure::Connection),
    }
    if response
        .content_length()
        .is_some_and(|n| n > MAX_BODY as u64)
    {
        return Err(Failure::Unconfirmed);
    }
    let mut bytes = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(|_| Failure::Connection)? {
        if chunk.len() > MAX_BODY - bytes.len() {
            return Err(Failure::Unconfirmed);
        }
        bytes.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&bytes).map_err(|_| Failure::Unconfirmed)
}

fn request(
    client: &Client,
    endpoint: Endpoint,
    session: &Session,
) -> Result<reqwest::RequestBuilder, Failure> {
    let (address, key, value) = match endpoint {
        Endpoint::Accounts => {
            let offset = -chrono::Local::now().offset().local_minus_utc() / 60;
            (site::CHECK, "timezone_offset_min", offset.to_string())
        }
        Endpoint::Details => (DETAILS, "account_id", session.workspace.clone()),
    };
    let mut url = reqwest::Url::parse(address).map_err(|_| Failure::Unconfirmed)?;
    url.query_pairs_mut().append_pair(key, &value);
    let path = url.path().to_owned();
    Ok(client
        .get(url)
        .bearer_auth(&session.access)
        .header("accept", "application/json")
        .header("x-openai-target-path", &path)
        .header("x-openai-target-route", &path))
}

mod transport;

fn build_client(proxy: Option<&str>) -> Result<Client, Failure> {
    let mut builder = Client::builder()
        .https_only(true)
        .redirect(redirect::Policy::none())
        .connect_timeout(Duration::from_secs(8))
        .timeout(Duration::from_secs(20));
    if let Some(url) = proxy {
        builder = builder.proxy(reqwest::Proxy::all(url).map_err(|_| Failure::Proxy)?);
    }
    builder.build().map_err(|_| Failure::Connection)
}

pub(in crate::gpt) async fn fetch(session: &Session, email: &str, proxy: Option<&str>) -> Lookup {
    let client = match transport::acquire(proxy) {
        Ok(client) => client,
        Err(error) => return Lookup::failed(error),
    };
    resolve(email, &session.workspace, now(), async |endpoint| {
        read(request(&client, endpoint, session)?, proxy.is_some()).await
    })
    .await
}

#[cfg(test)]
mod tests;
