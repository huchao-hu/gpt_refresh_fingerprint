//! 总览只读投影。既不触发网络操作，也不把完整地址索引或历史任务传给前端。
use crate::{email_key, jobs, receive, storage, Mailbox, Result};
use rusqlite::{params, Connection, OptionalExtension};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;

#[cfg(test)]
mod tests;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Summary {
    email: Option<String>,
    alias_id: Option<String>,
    job_id: Option<String>,
    #[serde(default)]
    masked: bool,
}

#[derive(Deserialize, Default)]
#[serde(default, rename_all = "camelCase")]
pub(crate) struct Addresses {
    query: String,
    kind: Kind,
    offset: u32,
    limit: Option<u32>,
    selected_id: Option<String>,
    masked: bool,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "lowercase")]
enum Kind {
    #[default]
    All,
    Main,
    Alias,
}

impl Mailbox {
    pub fn dashboard_status(availability: &str, read_only: bool) -> Value {
        json!({"availability":availability,"readOnly":read_only,
               "counts":{"masters":0,"aliases":0},"match":"none","selected":null,
               "activeJob":null,"trackedJob":null,"total":0,"items":[]})
    }

    // 与邮箱页共享连接和导入期间的只读视图。总览遇到写锁不排队，稍后合并刷新。
    fn dashboard_read(&self, query: impl FnOnce(&Connection) -> Result<Value>) -> Result<Value> {
        let read = |db: &Connection| {
            let snapshot = db.unchecked_transaction()?;
            let result = query(&snapshot)?;
            snapshot.commit()?;
            Ok(result)
        };
        if let Ok(db) = self.db.try_lock() {
            return read(&db);
        }
        if let Ok(reader) = self.import_reads.try_lock() {
            if let Some(db) = reader.as_ref() {
                return read(db);
            }
        }
        Ok(Self::dashboard_status("busy", self.read_only))
    }

    pub(crate) fn dashboard_summary(&self, request: Summary) -> Result<Value> {
        let mut result = self.dashboard_read(|db| summary(db, request, self.read_only))?;
        if let Some(fields) = result.as_object_mut() {
            self.attach_progress(fields.iter_mut().filter_map(|(name, value)| {
                matches!(name.as_str(), "activeJob" | "trackedJob").then_some(value)
            }));
        }
        Ok(result)
    }

    pub(crate) fn dashboard_addresses(&self, request: Addresses) -> Result<Value> {
        if request.masked {
            return Ok(
                json!({"availability":"ready","readOnly":self.read_only,"total":0,"items":[]}),
            );
        }
        let limit = request.limit.unwrap_or(50);
        if !(1..=50).contains(&limit) || request.query.chars().count() > 320 {
            return Err("地址查询每页限 1 至 50 个，搜索内容最多 320 个字符".into());
        }
        self.dashboard_read(|db| {
            let logins = storage::ImapLogins::load(db)?;
            let (total, ids) = page(db, &logins, request, limit)?;
            let items = project(db, &logins, &ids, self.read_only)?;
            Ok(json!({"availability":"ready","readOnly":self.read_only,"total":total,"items":items}))
        })
    }
}

const COUNTS: &str = "SELECT
    (SELECT count(*) FROM mail_address WHERE kind='ACCOUNT' AND deleted_at=0),
    (SELECT count(*) FROM mail_address WHERE kind='ALIAS' AND deleted_at=0)";
const FIND_ADDRESS: &str = "SELECT id FROM mail_address
    WHERE email_key=? AND account_service!='ICLOUD' AND deleted_at=0 LIMIT 2";
const ACTIVE_JOB: &str =
    "SELECT id,account_id,alias_id,kind,origin,state,created_at,summary_json FROM mail_job
    WHERE account_id=? AND kind='RECEIVE' AND state IN ('RUNNING','QUEUED')";
const TRACKED_JOB: &str =
    "SELECT id,account_id,alias_id,kind,origin,state,created_at,summary_json FROM mail_job
    WHERE id=? AND kind='RECEIVE'";

fn summary(db: &Connection, request: Summary, read_only: bool) -> Result<Value> {
    // 三种主邮箱均以主邮箱 ID 作为直收入口，地址总数包含主邮箱本身。
    let (masters, children): (u32, u32) = db
        .prepare_cached(COUNTS)?
        .query_row([], |r| Ok((r.get(0)?, r.get(1)?)))?;
    let (status, selected) = if request.masked {
        ("masked", None)
    } else if request.alias_id.is_some() && request.email.is_some() {
        return Err("请只指定一个收件地址".into());
    } else if let Some(id) = request.alias_id {
        let logins = storage::ImapLogins::load(db)?;
        let row = project(db, &logins, &[id], read_only)?.pop();
        (if row.is_some() { "matched" } else { "missing" }, row)
    } else if let Some(key) = request
        .email
        .as_deref()
        .and_then(|s| email_key(s).ok())
        .filter(|s| !s.contains(['•', '…']) && s.matches('@').count() == 1)
    {
        let logins = storage::ImapLogins::load(db)?;
        // 主邮箱仅按类型判重。同名 iCloud 的主卡邮箱不能当成该账户的直收地址。
        let mut ids = db
            .prepare_cached(FIND_ADDRESS)?
            .query_map([&key], |r| r.get(0))?
            .collect::<rusqlite::Result<Vec<String>>>()?;
        for id in logins.direct_candidates(&key) {
            if logins.direct_email(db, id)? == Ok(key.as_str()) {
                ids.push(id.clone());
            }
        }
        let mut rows = project(db, &logins, &ids, read_only)?;
        match rows.len() {
            0 => ("none", None),
            1 => ("matched", rows.pop()),
            _ => ("ambiguous", None),
        }
    } else {
        ("none", None)
    };
    let active = if let Some(receiver) = selected.as_ref().and_then(|s| s["receiverId"].as_str()) {
        db.prepare_cached(ACTIVE_JOB)?
            .query_row([receiver], jobs::job_header)
            .optional()?
    } else {
        None
    };
    let tracked = if let Some(id) = request.job_id {
        let mut row = db
            .prepare_cached(TRACKED_JOB)?
            .query_row([id], jobs::job_header)
            .optional()?;
        if let Some(job) = row.as_mut().filter(|_| request.masked) {
            // 错误文本可能含有收件地址。打码时仅保留停止和展示状态所需字段。
            job["summary"] = Value::Null;
            job["accountId"] = Value::Null;
            job["aliasId"] = Value::Null;
        }
        row
    } else {
        None
    };
    Ok(
        json!({"availability":if masters == 0 {"empty"} else {"ready"},"readOnly":read_only,
        "counts":{"masters":masters,"aliases":masters+children},"match":status,"selected":selected,
        "activeJob":active,"trackedJob":tracked}),
    )
}

fn page(
    db: &Connection,
    logins: &storage::ImapLogins,
    request: Addresses,
    limit: u32,
) -> Result<(u32, Vec<String>)> {
    let term = request.query.trim().to_lowercase();
    let kind = match request.kind {
        Kind::All => "",
        Kind::Main => "ACCOUNT",
        Kind::Alias => "ALIAS",
    };
    let mut cloud = Vec::new();
    if !term.is_empty() && kind != "ALIAS" {
        for id in logins.direct_candidates(&term) {
            if logins.direct_email(db, id)?.is_ok() {
                cloud.push(id);
            }
        }
    }
    let cloud = json!(cloud).to_string();
    // 只对匹配的地址排序，收件状态和未读数在截取当前页后再计算。
    const FILTER: &str = " FROM mail_address d JOIN mail_alias a ON a.id=d.id
        WHERE d.deleted_at=0 AND (?1='' OR d.kind=?1) AND
         (?2='' OR instr(lower(d.label),?2)
           OR CASE WHEN d.account_service='ICLOUD' THEN d.id IN (SELECT value FROM json_each(?3))
                   ELSE instr(d.email_key,?2) END
           OR instr(CASE WHEN a.service='ICLOUD' THEN 'icloud'
                         WHEN d.kind='ALIAS' THEN 'duck'
                         WHEN a.service='NETEASE163' THEN '网易 163 netease163' ELSE 'qq' END,?2))";
    let total = db
        .prepare_cached(&format!("SELECT count(*){FILTER}"))?
        .query_row(params![kind, term, cloud], |r| r.get(0))?;
    let mut stmt = db.prepare_cached(&format!(
        "SELECT d.id{FILTER}
        ORDER BY d.id=?4 DESC,d.created_at DESC,d.id LIMIT ?5 OFFSET ?6"
    ))?;
    let ids = stmt
        .query_map(
            params![
                kind,
                term,
                cloud,
                request.selected_id,
                limit,
                request.offset
            ],
            |r| r.get(0),
        )?
        .collect::<rusqlite::Result<_>>()?;
    Ok((total, ids))
}

const PROJECT: &str = "SELECT d.id,d.email,d.label,a.service,a.account_id,d.state='ACTIVE',
         p.state='ACTIVE' AND p.deleted_at=0,CASE WHEN a.id=a.account_id THEN a.id ELSE t.target_id END
         FROM json_each(?) page JOIN mail_alias a ON a.id=page.value JOIN mail_address d ON d.id=a.id
         JOIN mail_address p ON p.id=a.account_id
         JOIN mail_receive_route t ON t.source_id=a.account_id AND t.active=1
         WHERE d.deleted_at=0 ORDER BY page.key";

struct Receiver {
    email: String,
    service: String,
    registered_email: String,
    issue: String,
}

fn receiver(db: &Connection, logins: &storage::ImapLogins, id: &str) -> Result<Receiver> {
    let (registered, service): (String, String) = db
        .prepare_cached("SELECT email,account_service FROM mail_address WHERE id=?")?
        .query_row([id], |r| Ok((r.get(0)?, r.get(1)?)))?;
    // 直收尚未配置时，登记地址只用来区分选项，不参与账号匹配、收件或自动回退。
    let (email, registered_email) = if service == "ICLOUD" {
        match logins.direct_email(db, id)? {
            Ok(login) => (login.to_owned(), String::new()),
            Err(_) => (String::new(), registered),
        }
    } else {
        (registered, String::new())
    };
    let issue = receive::check_receiver(db, id, Some(logins))
        .and_then(|()| jobs::ready(db, id, "IMAP"))
        .err()
        .map(|e| e.to_string())
        .unwrap_or_default();
    Ok(Receiver {
        email,
        service,
        registered_email,
        issue,
    })
}

fn project(
    db: &Connection,
    logins: &storage::ImapLogins,
    ids: &[String],
    read_only: bool,
) -> Result<Vec<Value>> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let unread = storage::unread_counts(db, ids)?;
    let mut receivers = HashMap::new();
    let mut stmt = db.prepare_cached(PROJECT)?;
    let mut rows = stmt.query([json!(ids).to_string()])?;
    let mut items = Vec::with_capacity(ids.len());
    while let Some(r) = rows.next()? {
        let text = |column: usize| -> rusqlite::Result<&str> { Ok(r.get_ref(column)?.as_str()?) };
        let id = text(0)?;
        let owner = text(4)?;
        let direct = id == owner;
        let service = match (direct, text(3)?) {
            (false, storage::NETEASE) => "DUCK",
            (_, service) => service,
        };
        let receiver_id = text(7)?;
        let target = match receivers.entry(receiver_id.to_owned()) {
            std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
            std::collections::hash_map::Entry::Vacant(entry) => {
                entry.insert(receiver(db, logins, receiver_id)?)
            }
        };
        let (reason, manage_id) = if read_only {
            ("当前窗口只读，请在主窗口收件。", receiver_id)
        } else if !r.get::<_, bool>(5)? {
            ("收件地址已停用，请在管理中启用。", owner)
        } else if !r.get::<_, bool>(6)? {
            ("请先启用原主邮箱。", owner)
        } else {
            (target.issue.as_str(), receiver_id)
        };
        let address = if direct {
            target.email.as_str()
        } else {
            text(1)?
        };
        items.push(json!({"id":id,"email":address,"label":text(2)?,
            "service":service,"direct":direct,"accountId":owner,"receiverId":receiver_id,
            "receiverEmail":target.email,"receiverService":target.service,"blockedReason":reason,
            "manageId":manage_id,"receiverRegisteredEmail":target.registered_email,
            "unread":unread[id].as_u64().unwrap_or_default()}));
    }
    Ok(items)
}
