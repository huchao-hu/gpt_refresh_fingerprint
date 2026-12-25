//! 登录、手动拉取和创建各自独立，按主邮箱复用 Apple 会话。
use crate::{email_key, id, now, storage, Result};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde_json::{json, Value};
use std::collections::HashMap;
mod create;
#[cfg(all(test, windows))]
mod create_tests;
mod login;
mod proof;
mod protocol;
mod renewal;
pub(crate) use login::{Login, Outcome, Pending};

const LIFETIME: i64 = 24 * 60 * 60 * 1000;
pub(crate) const LOGIN_EXPIRED: &str = "iCloud 登录已过期，请重新登录";
pub(crate) const SKIP_EXPIRED: &str = "iCloud 登录已过期，本次跳过，请重新登录";

/// 登录起点跨重启保存。校验成功不会延长 24 小时上限，也不接受未来的时间戳。
pub(crate) fn deadline(login_at: i64, at: i64) -> Option<i64> {
    let end = login_at.checked_add(LIFETIME)?;
    (login_at > 0 && (login_at..end).contains(&at)).then_some(end)
}

pub(crate) fn expire(db: &Connection, account: &str, t: i64) -> Result<()> {
    db.execute(
        "UPDATE mail_auth SET protected_value=X'',status='REAUTH',updated_at=?2,icloud_login_at=0,icloud_renew_at=0
         WHERE account_id=?1 AND channel='SERVICE' AND status='READY'",
        params![account, t],
    )?;
    Ok(())
}

const CHANGED: &str = "邮箱资料已变化，请重新拉取并核对";
const INVALID_LIST: &str = "未能识别 iCloud 隐私邮箱清单，请重新拉取";

#[derive(PartialEq)]
pub(crate) struct Owner {
    id: String,
    email: String,
    login: String,
    revision: i64,
}

pub(crate) fn owner(db: &Connection, key: &str) -> Result<Owner> {
    storage::ensure_idle(db, key)?;
    account_owner(db, key)
}

fn account_owner(db: &Connection, key: &str) -> Result<Owner> {
    if storage::active(db, key)? != "ICLOUD" {
        return Err("仅 iCloud 主邮箱可拉取隐私邮箱".into());
    }
    Ok(db.query_row(
        "SELECT d.id,d.email,d.revision,coalesce(nullif(a.service_login,''),d.email)
         FROM mail_address d JOIN mail_account a ON a.id=d.id WHERE d.id=?",
        [key],
        |r| {
            Ok(Owner {
                id: r.get(0)?,
                email: r.get(1)?,
                revision: r.get(2)?,
                login: r.get(3)?,
            })
        },
    )?)
}

pub(crate) struct Alias {
    email: String,
    label: String,
    remote: String,
    state: &'static str,
    kind: AddressKind,
}

enum AddressKind {
    Private,
    AppleRelay,
    Invalid,
}

/// 已通过 Apple 验证。清单或预览失败时，前端可直接复用本次会话重试。
pub(crate) fn list_error(error: crate::Error) -> Value {
    json!({"status":"LIST_ERROR","message":error.to_string()})
}

// iCloud+ 和 Apple 账户管理页使用不同的清单格式。只保留地址所需字段。
pub(crate) fn parse(bytes: &[u8]) -> Result<Vec<Alias>> {
    if bytes.len() > 4 * 1024 * 1024 {
        return Err("iCloud 隐私邮箱清单过大".into());
    }
    let root: Value = serde_json::from_slice(bytes).map_err(|_| INVALID_LIST)?;
    if root["success"] == false {
        return Err("iCloud 未能读取清单，请稍后重试".into());
    }
    // subscribedToPrivateEmail 为 false 时 Apple 也可能返回已有地址。
    // 只读拉取以实际返回的清单为准，不据此推断创建或修改地址的权限。
    let (active, inactive): (&[_], &[_]) = match root["result"]["hmeEmails"].as_array() {
        Some(rows) => (rows, &[]),
        None => (
            root["privateEmailList"].as_array().ok_or(INVALID_LIST)?,
            root["inactivePrivateEmailList"]
                .as_array()
                .ok_or(INVALID_LIST)?,
        ),
    };
    if active.len() + inactive.len() > 20_000 {
        return Err("iCloud 隐私邮箱清单超过 2 万条".into());
    }
    let mut aliases = Vec::with_capacity(active.len() + inactive.len());
    for (rows, enabled) in [(active, true), (inactive, false)] {
        for r in rows {
            aliases.push(parse_alias(r, enabled));
        }
    }
    Ok(aliases)
}

fn parse_alias(r: &Value, enabled: bool) -> Alias {
    let field = |keys: &[&str]| {
        keys.iter()
            .find_map(|k| r[*k].as_str())
            .unwrap_or("")
            .trim()
    };
    let raw = field(&["hme", "emailAddress", "email"]);
    let remote = field(&["anonymousId", "id", "privateEmailId"]);
    let label = field(&["label"]);
    let key = email_key(raw).ok();
    let flag = r.get("isActive").or_else(|| r.get("active"));
    let kind = match key.as_deref().and_then(|email| email.split_once('@')) {
        Some((_, "privaterelay.appleid.com")) => AddressKind::AppleRelay,
        Some((_, "icloud.com"))
            if storage::label_ok(label).is_ok()
                && remote.chars().count() <= 255
                && !remote.chars().any(char::is_control)
                && flag.is_none_or(Value::is_boolean) =>
        {
            AddressKind::Private
        }
        _ => AddressKind::Invalid,
    };
    let live = enabled && flag.and_then(Value::as_bool).unwrap_or(true) && r["isDisabled"] != true;
    Alias {
        email: key.unwrap_or_else(|| raw.chars().take(320).collect()),
        remote: remote.to_owned(),
        label: label.to_owned(),
        state: if live { "ACTIVE" } else { "DISABLED" },
        kind,
    }
}

#[derive(PartialEq)]
enum Status {
    New,
    Duplicate,
    Conflict(String),
    AppleRelay,
    Invalid,
}
impl Status {
    fn code(&self) -> &'static str {
        match self {
            Self::New => "NEW",
            Self::Duplicate => "DUPLICATE",
            Self::Conflict(_) => "CONFLICT",
            Self::AppleRelay => "APPLE_RELAY",
            Self::Invalid => "INVALID",
        }
    }
}

fn classify(db: &Connection, target: &Owner, aliases: &[Alias]) -> Result<Vec<Status>> {
    let logins = storage::ImapLogins::load(db)?;
    let mut by_email = db.prepare_cached(
        "SELECT ifnull(a.account_id,''),ifnull(a.remote_id,''),ifnull(parent.email,d.email)
         FROM mail_address d LEFT JOIN mail_alias a ON a.id=d.id AND a.id<>a.account_id
         LEFT JOIN mail_address parent ON parent.id=a.account_id WHERE d.email_key=?",
    )?;
    let mut by_remote = db.prepare_cached(
        "SELECT parent.email FROM mail_alias a JOIN mail_address parent ON parent.id=a.account_id
         JOIN mail_address d ON d.id=a.id
         WHERE a.service='ICLOUD' AND a.remote_id<>'' AND a.remote_id=?1 AND d.email_key<>?2",
    )?;
    let mut seen = HashMap::new();
    let mut ids = HashMap::new();
    let mut result = Vec::with_capacity(aliases.len());
    for a in aliases {
        // Apple 登录专用地址仅供核对，不参与普通地址去重、冲突检测或入库。
        match a.kind {
            AddressKind::Private => {}
            AddressKind::AppleRelay => {
                result.push(Status::AppleRelay);
                continue;
            }
            AddressKind::Invalid => {
                result.push(Status::Invalid);
                continue;
            }
        }
        if !a.remote.is_empty()
            && ids
                .insert(&a.remote, &a.email)
                .is_some_and(|e| e != &a.email)
        {
            return Err("清单中的服务标识对应多个地址，已停止导入".into());
        }
        if let Some(previous) = seen.insert(&a.email, &a.remote) {
            if previous != &a.remote {
                return Err("清单中的同一地址对应多个服务标识，已停止导入".into());
            }
            result.push(Status::Duplicate);
            continue;
        }
        if let Some(owner) = logins.icloud_owner(&a.email, "") {
            result.push(Status::Conflict(owner.to_owned()));
            continue;
        }
        let local = by_email
            .query_row([&a.email], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })
            .optional()?;
        let collision = by_remote
            .query_row(params![a.remote, a.email], |r| r.get(0))
            .optional()?;
        result.push(match (local, collision) {
            (_, Some(email)) => Status::Conflict(email),
            (Some((account, remote, local)), _)
                if account != target.id
                    || (!remote.is_empty() && !a.remote.is_empty() && remote != a.remote) =>
            {
                Status::Conflict(local)
            }
            (Some(_), _) => Status::Duplicate,
            _ => Status::New,
        });
    }
    Ok(result)
}

pub(crate) struct Plan {
    target: Owner,
    aliases: Vec<Alias>,
    status: Vec<Status>,
}

impl Plan {
    pub(crate) fn account_id(&self) -> &str {
        &self.target.id
    }

    pub fn new(db: &Connection, target: Owner, aliases: Vec<Alias>) -> Result<Self> {
        if owner(db, &target.id)? != target {
            return Err(CHANGED.into());
        }
        let status = classify(db, &target, &aliases)?;
        Ok(Self {
            target,
            aliases,
            status,
        })
    }
    pub fn summary(&self) -> Value {
        let count = |code: &str| self.status.iter().filter(|s| s.code() == code).count();
        json!({"added":count("NEW"),"duplicates":count("DUPLICATE"),"conflicts":count("CONFLICT"),
               "appleRelay":count("APPLE_RELAY"),"invalid":count("INVALID"),"rowCount":self.status.len()})
    }
    pub fn page(&self, filter: &str, offset: usize) -> Result<Value> {
        if !matches!(
            filter,
            "" | "NEW" | "DUPLICATE" | "CONFLICT" | "APPLE_RELAY" | "INVALID"
        ) {
            return Err("清单筛选条件无效".into());
        }
        let rows=self.aliases.iter().zip(&self.status)
            .filter(|(_,s)|filter.is_empty() || s.code()==filter).skip(offset).take(50)
            .map(|(a,s)|{
                let (local,message)=match s {
                    Status::Conflict(local)=>(local.as_str(),"地址归属或服务标识冲突"),
                    Status::New=>("","新增隐私邮箱"),
                    Status::Duplicate=>("","重复地址，保留本机资料"),
                    Status::AppleRelay=>("","仅用于通过 Apple 登录，不导入普通隐私邮箱"),
                    Status::Invalid=>("","地址或资料格式无效"),
                };
                json!({"email":a.email,"kind":"ALIAS","label":a.label,"state":s.code(),
                   "message":message,"addressState":a.state,"account":self.target.email,"localAccount":local})
            }).collect();
        Ok(Value::Array(rows))
    }
    pub fn apply(self, db: &mut Connection) -> Result<Value> {
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if owner(&tx, &self.target.id)? != self.target
            || classify(&tx, &self.target, &self.aliases)? != self.status
        {
            return Err(CHANGED.into());
        }
        let mut first = None;
        {
            let mut addr=tx.prepare_cached(
                "INSERT INTO mail_address(id,kind,email,email_key,label,state,created_at,updated_at)
                 VALUES(?1,'ALIAS',?2,?2,?3,?4,?5,?5)")?;
            let mut alias = tx.prepare_cached(
                "INSERT INTO mail_alias(id,account_id,service,remote_id,created_at,updated_at)
                 VALUES(?1,?2,'ICLOUD',?3,?4,?4)",
            )?;
            let time = now();
            for (a, s) in self.aliases.iter().zip(&self.status) {
                if *s == Status::New {
                    let key = id();
                    addr.execute(params![key, a.email, a.label, a.state, time])?;
                    alias.execute(params![key, self.target.id, a.remote, time])?;
                    if first.is_none() {
                        first = Some(key);
                    }
                }
            }
        }
        tx.commit()?;
        let mut result = self.summary();
        result["firstAliasId"] = json!(first);
        Ok(result)
    }
}
