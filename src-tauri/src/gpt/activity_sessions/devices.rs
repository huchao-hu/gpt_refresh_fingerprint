//! 只向页面提供展示字段和本次的临时操作凭据，隐私模式仅保留已知应用和系统名。
use super::TaskFailure;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;

const NO_MANAGER: &str = "服务端暂未开放此账号的活动会话管理";

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct DeviceView {
    name: String,
    platform: Option<String>,
    location: Option<String>,
    last_login_at: Option<u64>,
    current: bool,
    ticket: Option<String>,
}

#[derive(Deserialize)]
struct AppSession {
    client_name: Option<String>,
}

#[derive(Deserialize)]
pub(super) struct Device {
    pub(super) session_id: Option<String>,
    pub(super) is_current_device: Option<bool>,
    display_name: Option<String>,
    platform: Option<String>,
    last_signed_in_timestamp_second: Option<u64>,
    last_signed_in_city: Option<String>,
    last_signed_in_country: Option<String>,
    app_sessions: Option<Vec<AppSession>>,
}

impl Device {
    pub(super) fn id(&self) -> Option<&str> {
        self.session_id
            .as_deref()
            .filter(|s| !s.is_empty() && s.len() <= 256 && s.bytes().all(|b| b.is_ascii_graphic()))
    }

    pub(super) fn view(&self, ticket: Option<String>, privacy: bool) -> DeviceView {
        let clients = self
            .app_sessions
            .as_deref()
            .unwrap_or_default()
            .iter()
            .filter_map(|app| label(app.client_name.as_deref()))
            .filter(|name| {
                !privacy
                    || matches!(
                        name.as_str(),
                        "ChatGPT Web"
                            | "Codex"
                            | "ChatGPT iOS"
                            | "ChatGPT Android"
                            | "ChatGPT Desktop"
                    )
            })
            .take(3);
        let name = joined(clients, " · ")
            .or_else(|| {
                if privacy {
                    None
                } else {
                    label(self.display_name.as_deref())
                }
            })
            .unwrap_or_else(|| "登录设备".into());
        let location = if privacy {
            None
        } else {
            joined(
                [
                    self.last_signed_in_city.as_deref(),
                    self.last_signed_in_country.as_deref(),
                ]
                .into_iter()
                .filter_map(label),
                "，",
            )
        };
        let platform = label(self.platform.as_deref()).and_then(|value| {
            ["Windows", "macOS", "iOS", "Android", "Linux"]
                .into_iter()
                .find(|name| value.eq_ignore_ascii_case(name))
                .map(String::from)
                .or_else(|| (!privacy).then_some(value))
        });
        DeviceView {
            name,
            platform,
            location,
            last_login_at: self
                .last_signed_in_timestamp_second
                .filter(|&n| n > 0 && n <= 8_640_000_000_000),
            current: self.is_current_device == Some(true),
            ticket,
        }
    }
}

fn joined(mut parts: impl Iterator<Item = String>, separator: &str) -> Option<String> {
    let mut result = parts.next()?;
    for part in parts {
        result.push_str(separator);
        result.push_str(&part);
    }
    Some(result)
}

fn label(value: Option<&str>) -> Option<String> {
    let s = value?.trim();
    (!s.is_empty() && !s.chars().any(char::is_control)).then(|| s.chars().take(64).collect())
}

#[derive(Deserialize)]
struct DeviceList {
    show_session_manager: bool,
    devices: Option<Devices>,
}

// 在解析过程中执行原有的 200 条上限，防止大量空对象先膨胀成完整设备数组。
struct Devices(Vec<Device>);
impl<'de> Deserialize<'de> for Devices {
    fn deserialize<D: serde::Deserializer<'de>>(input: D) -> Result<Self, D::Error> {
        struct Visitor;
        impl<'de> serde::de::Visitor<'de> for Visitor {
            type Value = Devices;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("an array of at most 200 devices")
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut seq: A,
            ) -> Result<Self::Value, A::Error> {
                let mut rows = Vec::new();
                while let Some(row) = seq.next_element()? {
                    if rows.len() == 200 {
                        return Err(serde::de::Error::custom("too many devices"));
                    }
                    rows.push(row);
                }
                Ok(Devices(rows))
            }
        }
        input.deserialize_seq(Visitor)
    }
}

pub(super) fn read_list(body: &[u8]) -> Result<Vec<Device>, TaskFailure> {
    let list: DeviceList = serde_json::from_slice(body).map_err(|_| "活动会话响应无效")?;
    if !list.show_session_manager {
        return Err(NO_MANAGER.into());
    }
    list.devices
        .map(|devices| devices.0)
        .ok_or_else(|| "活动会话列表无效".into())
}

pub(super) fn known_current(rows: &[Device]) -> bool {
    rows.iter().all(|row| row.is_current_device.is_some())
        && rows
            .iter()
            .filter(|row| row.is_current_device == Some(true))
            .count()
            == 1
}

pub(super) fn complete_ids(rows: &[Device]) -> bool {
    let mut ids = HashSet::with_capacity(rows.len());
    rows.iter()
        .all(|row| row.id().is_some_and(|id| ids.insert(id)))
}
