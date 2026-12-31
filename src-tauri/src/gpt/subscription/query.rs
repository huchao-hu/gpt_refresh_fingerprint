//! 只读订阅查询。只发送已有会话的访问令牌，不登录、不续期，也不调用试用检查。
use super::{account_rows, subscription_tier, text, tier};
use crate::gpt::{now, site, Session};
use gpt_refresh_core::infra::plan_summary::expiry_seconds;
use reqwest::{redirect, Client};
use serde_json::Value;
use std::borrow::Cow;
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

fn identifier(value: &Value) -> Option<Cow<'_, str>> {
    match value {
        Value::Number(n) => Some(Cow::Owned(n.to_string())),
        _ => text(value).map(Cow::Borrowed),
    }
}

fn matches_owner(value: &Value, email: &str, workspace: &str) -> bool {
    let account = &value["account"];
    [value, account].iter().all(|item| {
        text(&item["email"]).is_none_or(|s| s.to_lowercase() == email)
            && ["account_id", "workspace_id", "chatgpt_account_id"]
                .iter()
                .filter_map(|key| identifier(&item[*key]))
                .all(|id| id == workspace)
    }) && identifier(&account["account_id"])
        .or_else(|| identifier(&account["id"]))
        .is_none_or(|id| id == workspace)
}

// 列表的键也可能是组织 ID。没有目标工作区时，只能查原 ID 的明细，不能借用默认账号。
fn workspace_record<'a>(
    body: &'a Value,
    email: &str,
    workspace: &str,
) -> Result<Option<&'a Value>, Failure> {
    let mut rows = account_rows(body)
        .filter(|(_, row)| row.is_object())
        .peekable();
    if rows.peek().is_none() {
        return Err(Failure::Unconfirmed);
    }
    let (mut selected, mut alias) = (None, None);
    for (key, row) in rows {
        let key = key.trim();
        let account = row.get("account").filter(|v| v.is_object()).unwrap_or(row);
        let id = ["account_id", "id", "chatgpt_account_id", "workspace_id"]
            .iter()
            .find_map(|field| identifier(&account[*field]))
            .or_else(|| identifier(&row["account_id"]));
        if id.as_deref().unwrap_or(key) != workspace {
            if key == workspace {
                return Err(Failure::Unconfirmed);
            }
            continue;
        }
        if !matches_owner(row, email, workspace)
            || !matches_owner(&row["entitlement"], email, workspace)
        {
            return Err(Failure::Unconfirmed);
        }
        // 同一工作区可能同时由 default 和正式键引用。其余重复记录保持拒绝。
        let slot = if key == "default" {
            &mut alias
        } else {
            &mut selected
        };
        if slot.replace(row).is_some() {
            return Err(Failure::Unconfirmed);
        }
    }
    Ok(selected.or(alias))
}

// 只保留本次已核实的字段，不把列表响应带进下一次 await。
#[derive(Default)]
struct AccountCheck {
    plan: Option<&'static str>,
    until: Option<u64>,
    active: bool,
}

fn account_check(
    body: &Value,
    email: &str,
    workspace: &str,
    timestamp: u64,
) -> Result<AccountCheck, Failure> {
    let Some(entry) = workspace_record(body, email, workspace)? else {
        return Ok(AccountCheck::default());
    };
    let entitlement = &entry["entitlement"];
    let nested = entry.get("account").filter(|v| v.is_object());
    let account = nested.unwrap_or(entry);
    let until = date(&entitlement["expires_at"]).or_else(|| date(&account["expires_at"]));
    let expired = until.is_some_and(|end| end <= timestamp);
    let missing = entitlement["expires_at"].is_null() && account["expires_at"].is_null();
    let account_plan = nested.and_then(tier).or_else(|| tier(entry));
    let active =
        entitlement["has_active_subscription"] == true || account["has_paid_subscription"] == true;
    // 账号已降级时不沿用过期的付费套餐。日期格式错误或明确仍有付费权益时不能判免费。
    let plan = if expired && account_plan == Some("FREE") {
        account_plan
    } else {
        subscription_tier(entitlement).or(account_plan)
    };
    Ok(AccountCheck {
        plan: plan.filter(|p| *p != "FREE" || (!active && (expired || missing))),
        until,
        active,
    })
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
    let AccountCheck {
        plan,
        until,
        active,
    } = match get(Endpoint::Accounts)
        .await
        .and_then(|body| account_check(&body, email, workspace, timestamp))
    {
        Ok(check) => check,
        Err(error) => return Lookup::failed(error),
    };
    if plan == Some("FREE") {
        return Lookup {
            plan,
            expiry: Ok(None),
        };
    }
    let live = until.filter(|&end| end > timestamp);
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
    if !matches_owner(&detail, email, workspace) {
        return Lookup::failed(Failure::Unconfirmed);
    }
    // 当前权益仍生效时，明细可能仍在上一账期。套餐与日期分别择优。
    let end = date(&detail["active_until"]).or_else(|| date(&detail["expires_at"]));
    let missing = detail["active_until"].is_null() && detail["expires_at"].is_null();
    let paid = active
        || detail["has_active_subscription"] == true
        || detail["has_paid_subscription"] == true;
    let plan = if live.is_some() {
        plan
    } else {
        let detail_plan = subscription_tier(&detail);
        if detail_plan == Some("FREE") && !paid && (end.is_some_and(|t| t <= timestamp) || missing)
        {
            return Lookup {
                plan: detail_plan,
                expiry: Ok(None),
            };
        }
        detail_plan.filter(|p| *p != "FREE").or(plan)
    };
    let expiry = end
        .filter(|&t| t > timestamp)
        .or(live)
        .or(end)
        .or_else(|| until.filter(|_| detail.is_object() && missing && !paid))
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
        .retry(reqwest::retry::never())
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
