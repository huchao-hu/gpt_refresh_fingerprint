//! 只解析已校验身份的账号资料。套餐读取不持有窗口、浏览器或任何外部账号的凭据。
use super::R;
use serde_json::Value;

mod query;
mod runner;
pub(super) use query::{Failure, Lookup};
pub(crate) use runner::start;
pub(super) use runner::Refreshes;

const AMBIGUOUS: &str = "未能唯一确认当前工作区，已保留上次结果";
const INVALID: &str = "账号资料格式异常";

pub(super) fn text(v: &Value) -> Option<&str> {
    v.as_str().map(str::trim).filter(|s| !s.is_empty())
}

pub(super) fn record<'a>(body: &'a Value, workspace: &str) -> R<&'a Value> {
    // Cockpit 同时兼容按键索引、accounts 数组和顶层数组。已知工作区不能退回其它工作区。
    let rows: Vec<(&str, &Value)> = match body.get("accounts").unwrap_or(body) {
        Value::Object(map) if body.get("accounts").is_some() => {
            map.iter().map(|(k, v)| (k.as_str(), v)).collect()
        }
        Value::Array(list) => list.iter().map(|v| ("", v)).collect(),
        _ => return Err(INVALID.into()),
    };
    if rows.is_empty() {
        return Err(INVALID.into());
    }
    let has_default = rows.iter().any(|(k, _)| *k == "default");
    let mut matching = rows.iter().copied().filter(|(key, row)| {
        let account = row.get("account").filter(|a| a.is_object()).unwrap_or(row);
        if workspace.is_empty() {
            return *key == "default"
                || (!has_default
                    && (rows.len() == 1
                        || account["is_default"] == true
                        || row["is_default"] == true));
        }
        ["account_id", "id", "chatgpt_account_id", "workspace_id"]
            .iter()
            .find_map(|key| text(&account[*key]))
            .or_else(|| text(&row["account_id"]))
            .unwrap_or(key)
            == workspace
    });
    let (_, entry) = matching.next().ok_or(AMBIGUOUS)?;
    if matching.next().is_some() || !entry.is_object() {
        return Err(AMBIGUOUS.into());
    }
    Ok(entry)
}

fn tier(value: &Value) -> Option<&'static str> {
    [
        &value["plan_type"],
        &value["planType"],
        &value["subscription_plan"],
        &value["chatgpt_plan_type"],
        &value["https://api.openai.com/auth"]["chatgpt_plan_type"],
    ]
    .into_iter()
    .filter_map(Value::as_str)
    .find_map(gpt_refresh_core::infra::plan_summary::explicit_plan)
}

// 权益和订阅明细可能同时提供套餐和账号档位，优先使用明确的订阅套餐。
fn subscription_tier(value: &Value) -> Option<&'static str> {
    text(&value["subscription_plan"])
        .and_then(gpt_refresh_core::infra::plan_summary::explicit_plan)
        .or_else(|| tier(value))
}

/// 优先选择已绑定的工作区，不能把同邮箱的另一个团队套餐写入当前账号。
pub(super) fn plan(data: &Value, email: &str, workspace: &str) -> Option<&'static str> {
    let entry = if data.is_array() || data.get("accounts").is_some() {
        record(data, workspace).ok()?
    } else {
        data
    };
    if [text(&entry["email"]), text(&entry["account"]["email"])]
        .into_iter()
        .flatten()
        .any(|address| address.to_lowercase() != email)
    {
        return None;
    }
    let account = &entry["account"];
    if !workspace.is_empty()
        && ["account_id", "id", "workspace_id", "chatgpt_account_id"]
            .iter()
            .find_map(|key| text(&account[*key]))
            .is_some_and(|key| key != workspace)
    {
        return None;
    }
    let entitlement = &entry["entitlement"];
    let account_tier = tier(account).or_else(|| tier(entry));
    let subscription = subscription_tier(entitlement);
    let expires = entitlement
        .get("expires_at")
        .filter(|v| !v.is_null())
        .or_else(|| account.get("expires_at"))
        .or_else(|| entry.get("expires_at"));
    let expired = expires.is_some_and(|e| {
        let value = e
            .as_str()
            .map(str::to_owned)
            .unwrap_or_else(|| e.to_string());
        gpt_refresh_core::infra::plan_summary::subscription_expired(&value)
    });
    if expired {
        account_tier.filter(|t| *t == "FREE")
    } else {
        subscription.or(account_tier)
    }
}
