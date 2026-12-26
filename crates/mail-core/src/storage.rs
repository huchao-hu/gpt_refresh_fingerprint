use crate::{email_key, id, now, Result};
use rusqlite::{params, Connection, OptionalExtension, Row, Transaction};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;

pub const NETEASE: &str = "NETEASE163";
pub const NETEASE_HOST: &str = "imap.163.com";
pub(crate) const SCHEMA_VERSION: i64 = 10;

pub(crate) fn init(db: &mut Connection, read_only: bool) -> Result<()> {
    db.busy_timeout(std::time::Duration::from_secs(3))?;
    db.pragma_update(None, "foreign_keys", true)?;
    let version: i64 = db.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    match version {
        SCHEMA_VERSION => return Ok(()),
        1..=9 if read_only => return Err("请先在主窗口升级邮箱库".into()),
        1..=9 => {
            crate::routing::backup(db, version)?;
            if version >= 2 {
                return migrate_message_metadata(db, version);
            }
        }
        0 if !read_only => {
            let tx = db.transaction()?;
            let tables: i64 = tx.query_row(
                "SELECT COUNT(*) FROM sqlite_master WHERE type='table'",
                [],
                |r| r.get(0),
            )?;
            if tables != 0 {
                return Err("邮箱库格式未知，已停止写入以保留原数据".into());
            }
            tx.execute_batch(include_str!("schema.sql"))?;
            tx.commit()?;
        }
        0 => return Err("请在主窗口初始化邮箱库".into()),
        _ => return Err("邮箱库版本较新，请升级应用".into()),
    }
    // SQLite 重建被引用的表时必须先在事务外关闭外键，再在提交前检查所有引用。
    db.pragma_update(None, "foreign_keys", false)?;
    let result = migrate_v2(db);
    db.pragma_update(None, "foreign_keys", true)?;
    result?;
    migrate_message_metadata(db, 2)
}

fn migrate_message_metadata(db: &mut Connection, version: i64) -> Result<()> {
    let tx = db.transaction()?;
    if version == 2 {
        tx.execute_batch(include_str!("migrate_v3.sql"))?;
    }
    if version < 4 {
        tx.execute_batch(include_str!("migrate_v4.sql"))?;
    }
    if version < 5 {
        tx.execute_batch(include_str!("migrate_v5.sql"))?;
    }
    if version < 6 {
        tx.execute_batch(include_str!("migrate_v6.sql"))?;
    }
    if version < 7 {
        tx.execute_batch(include_str!("migrate_v7.sql"))?;
    }
    if version < 8 {
        tx.execute_batch(include_str!("migrate_v8.sql"))?;
    }
    if version < 9 {
        tx.execute_batch(include_str!("migrate_v9.sql"))?;
    }
    tx.execute_batch(include_str!("migrate_v10.sql"))?;
    if !valid_relations(&tx)? {
        return Err("邮箱关联数据异常，升级已回滚".into());
    }
    tx.commit()?;
    Ok(())
}

pub(crate) fn valid_relations(db: &Connection) -> Result<bool> {
    Ok(!db.prepare("PRAGMA foreign_key_check")?.exists([])? && !db.prepare(
        "SELECT 1 FROM mail_account a WHERE NOT EXISTS (SELECT 1 FROM mail_receive_route WHERE source_id=a.id AND active=1)
         OR NOT EXISTS(SELECT 1 FROM mail_alias WHERE id=a.id AND account_id=a.id)"
    )?.exists([])?)
}

fn migrate_v2(db: &mut Connection) -> Result<()> {
    let tx = db.transaction()?;
    tx.execute_batch(include_str!("migrate_v2.sql"))?;
    if tx.prepare("PRAGMA foreign_key_check")?.exists([])? {
        return Err("邮箱关联数据异常，升级已回滚，原始数据保留".into());
    }
    tx.commit()?;
    Ok(())
}

pub fn host(service: &str) -> Result<&'static str> {
    match service {
        "DUCK" => Ok("imap.qq.com"),
        "ICLOUD" => Ok("imap.mail.me.com"),
        NETEASE => Ok(NETEASE_HOST),
        _ => Err("请选择 QQ、iCloud 或网易 163 主邮箱".into()),
    }
}
pub(crate) fn label_ok(label: &str) -> Result<()> {
    if label.chars().count() > 100 || label.chars().any(char::is_control) {
        return Err("标签最多 100 个字符，不能包含控制字符".into());
    }
    Ok(())
}

pub(crate) const INCOMPLETE_LOGIN: &str = "请在主邮箱设置中填写完整的 iCloud IMAP 登录邮箱";
pub(crate) const CONFLICTING_LOGIN: &str = "iCloud IMAP 登录邮箱与已有地址冲突，请核对主邮箱设置";

struct LoginOwner {
    id: String,
    email: String,
    icloud: bool,
}

/// IMAP 登录名可能与主卡地址不同。按 email_key 统一处理大小写及空白，
/// 每份快照或导入计划只扫描一次主邮箱，已移除和停用的地址仍保留归属。
#[derive(Default)]
pub(crate) struct ImapLogins {
    owners: HashMap<String, Vec<LoginOwner>>,
    direct: HashMap<String, String>,
}

impl ImapLogins {
    pub(crate) fn load(db: &Connection) -> rusqlite::Result<Self> {
        let mut stmt = db.prepare_cached(
            "SELECT a.id,d.email,a.service='ICLOUD',a.imap_login
             FROM mail_account a JOIN mail_address d ON d.id=a.id ORDER BY a.id",
        )?;
        let mut rows = stmt.query([])?;
        let mut index = Self::default();
        while let Some(row) = rows.next()? {
            let Ok(key) = email_key(row.get_ref(3)?.as_str()?) else {
                continue;
            };
            let owner = LoginOwner {
                id: row.get(0)?,
                email: row.get(1)?,
                icloud: row.get(2)?,
            };
            if owner.icloud {
                index.direct.insert(owner.id.clone(), key.clone());
            }
            index.owners.entry(key).or_default().push(owner);
        }
        Ok(index)
    }

    pub(crate) fn icloud_owner(&self, key: &str, except: &str) -> Option<&str> {
        self.owners
            .get(key)?
            .iter()
            .find(|owner| owner.icloud && owner.id != except)
            .map(|owner| owner.email.as_str())
    }

    /// 直收登录不能占用其他 IMAP 登录、主卡或任何历史子地址。只有本人的主卡可同名。
    pub(crate) fn conflict(
        &self,
        db: &Connection,
        service: &str,
        account: &str,
        key: &str,
    ) -> rusqlite::Result<Option<String>> {
        if service != "ICLOUD" {
            return Ok(self.icloud_owner(key, account).map(str::to_owned));
        }
        if let Some(owner) = self
            .owners
            .get(key)
            .and_then(|rows| rows.iter().find(|o| o.id != account))
        {
            return Ok(Some(owner.email.clone()));
        }
        db.prepare_cached(
            "SELECT coalesce(parent.email,d.email) FROM mail_address d
             LEFT JOIN mail_alias a ON a.id=d.id LEFT JOIN mail_address parent ON parent.id=a.account_id
             WHERE d.email_key=?1 AND d.id<>?2",
        )?.query_row(params![key, account], |row| row.get(0)).optional()
    }
}

pub(crate) fn icloud_direct_key(db: &Connection, account: &str, login: &str) -> Result<String> {
    let key = email_key(login).map_err(|_| INCOMPLETE_LOGIN)?;
    if ImapLogins::load(db)?
        .conflict(db, "ICLOUD", account, &key)?
        .is_some()
    {
        return Err(CONFLICTING_LOGIN.into());
    }
    Ok(key)
}

pub(crate) fn ensure_not_icloud_login(db: &Connection, key: &str) -> Result<()> {
    if ImapLogins::load(db)?.icloud_owner(key, "").is_some() {
        return Err(CONFLICTING_LOGIN.into());
    }
    Ok(())
}

fn validate_login_change(db: &Connection, service: &str, account: &str, login: &str) -> Result<()> {
    // 旧资料允许使用短用户名登录。保留资料，但不从卡片邮箱或 Apple ID 猜测直收地址。
    if let Ok(key) = email_key(login) {
        if ImapLogins::load(db)?
            .conflict(db, service, account, &key)?
            .is_some()
        {
            return Err(CONFLICTING_LOGIN.into());
        }
    }
    Ok(())
}

fn address(r: &Row<'_>) -> rusqlite::Result<Value> {
    // Serialize borrowed SQLite text directly into the result, without intermediate Strings.
    Ok(json!({
        "id": r.get_ref(0)?.as_str()?, "email": r.get_ref(1)?.as_str()?,
        "label": r.get_ref(2)?.as_str()?, "state": r.get_ref(3)?.as_str()?,
        "deletedAt": r.get::<_, i64>(4)?, "revision": r.get::<_, i64>(5)?,
        "service": r.get_ref(6)?.as_str()?
    }))
}

fn account_row(r: &Row<'_>) -> rusqlite::Result<Value> {
    let mut v = address(r)?;
    v["folder"] = Value::String(r.get(7)?);
    v["imapLogin"] = Value::String(r.get(8)?);
    v["imapStatus"] = Value::String(r.get(9)?);
    v["serviceStatus"] = Value::String(r.get(10)?);
    v["initializedAt"] = Value::from(r.get::<_, i64>(11)?);
    v["lastCheckedAt"] = Value::from(r.get::<_, i64>(12)?);
    v["cursorState"] = Value::String(r.get(21)?);
    v["tlsEnabled"] = Value::Bool(r.get(22)?);
    if v["service"] == "ICLOUD" {
        v["region"] = Value::String(r.get(23)?);
        v["appleLogin"] = Value::String(r.get(24)?);
        v["lastPullAt"] = Value::from(r.get::<_, i64>(25)?);
        v["cloudPending"] = Value::Bool(
            v["serviceStatus"] == "READY" && r.get_ref(26)?.as_str()? == crate::icloud::PENDING,
        );
    }
    v["schedule"] = if let Some(enabled) = r.get::<_, Option<bool>>(13)? {
        json!({
            "enabled": enabled, "cron": r.get_ref(14)?.as_str()?, "zone": r.get_ref(15)?.as_str()?,
            "count": r.get::<_,i64>(16)?, "nextDueAt": r.get::<_,i64>(17)?,
            "lastDueAt": r.get::<_,i64>(18)?, "lastResult": r.get_ref(19)?.as_str()?,
            "revision": r.get::<_,i64>(20)?
        })
    } else {
        Value::Null
    };
    Ok(v)
}

#[derive(Deserialize)]
pub struct KnownAliases {
    count: i64,
    first: String,
    revision: Option<i64>,
}

pub fn snapshot(
    db: &Connection,
    read_only: bool,
    summary_only: bool,
    known: Option<KnownAliases>,
) -> Result<Value> {
    // 即使导入在读取主邮箱和地址之间提交，也不能混用前后两份数据。
    let view = db.unchecked_transaction()?;
    let data = read_snapshot(&view, read_only, summary_only, known)?;
    view.commit()?;
    Ok(data)
}

fn read_snapshot(
    db: &Connection,
    read_only: bool,
    summary_only: bool,
    known: Option<KnownAliases>,
) -> Result<Value> {
    let mut stmt = db.prepare_cached(
        "SELECT d.id,d.email,d.label,d.state,d.deleted_at,d.revision,a.service,
        a.folder,a.imap_login,ifnull(im.status,'PENDING'),ifnull(sv.status,'PENDING'),
        ifnull(c.initialized_at,0),ifnull(c.last_checked_at,0),s.enabled,s.cron_expr,s.zone_id,s.create_count,
        s.next_due_at,s.last_due_at,s.last_result,s.revision,ifnull(c.state,''),(a.tls_enabled=1 AND a.imap_port=993),
        coalesce(nullif(sv.login_region,''),a.region),
        coalesce(nullif(a.service_login,''),d.email),coalesce(sv.last_pull_at,0),coalesce(sv.error_code,'')
        FROM mail_address d JOIN mail_account a ON d.id=a.id
        LEFT JOIN mail_auth im ON im.account_id=a.id AND im.channel='IMAP'
        LEFT JOIN mail_auth sv ON sv.account_id=a.id AND sv.channel='SERVICE'
        LEFT JOIN mail_cursor c ON c.account_id=a.id AND c.folder=a.folder
        LEFT JOIN mail_schedule s ON s.account_id=a.id ORDER BY d.deleted_at,d.created_at,d.id",
    )?;
    let accounts = stmt
        .query_map([], account_row)?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut data = json!({"readOnly":read_only,"capabilities":{"duck":true,"icloud":cfg!(windows),"sync":cfg!(windows),"directSync":cfg!(windows)}});
    data["accounts"] = Value::Array(accounts);
    crate::routing::snapshot(db, &mut data)?;
    data["jobs"] = Value::Array(crate::jobs::history(db)?);
    let revision: i64 = db
        .prepare_cached("SELECT address_revision FROM mail_route_epoch WHERE id=1")?
        .query_row([], |r| r.get(0))?;
    data["addressVersion"] = revision.into();
    if summary_only {
        let Some(known) = known else { return Ok(data) };
        if known.revision.is_some_and(|v| v != revision) {
            data["aliases"] = Value::Array(address_index(db, None)?);
            return Ok(data);
        }
        let count: i64 = db
            .prepare_cached("SELECT count(*) FROM mail_alias")?
            .query_row([], |row| row.get(0))?;
        if count == known.count {
            return Ok(data);
        }
        // 批量创建逐条提交。只有新地址都排在旧首行之前才允许拼接，
        // 否则（如时间回拨、同毫秒乱序或大批导入）返回完整的有序索引。
        if known.count > 0 && count > known.count && count - known.count <= 50 {
            let mut head = address_index(db, Some(count - known.count + 1))?;
            if head.pop().is_some_and(|row| row["id"] == known.first) {
                data["newAliases"] = Value::Array(head);
                return Ok(data);
            }
        }
    }
    data["aliases"] = Value::Array(address_index(db, None)?);
    Ok(data)
}

fn address_index(db: &Connection, limit: Option<i64>) -> Result<Vec<Value>> {
    const SQL: &str = "SELECT d.id,d.email,d.label,d.state,d.deleted_at,d.revision,a.service,a.account_id
        FROM mail_alias a JOIN mail_address d ON a.id=d.id ORDER BY d.deleted_at,d.created_at DESC,d.id";
    // 完整索引保留 SQLite 的全量排序计划。LIMIT -1 也会切换到临时 B 树。
    let mut aliases = match limit {
        Some(_) => db.prepare_cached(&format!("{SQL} LIMIT ?"))?,
        None => db.prepare_cached(SQL)?,
    };
    let logins = ImapLogins::load(db)?;
    let rows = aliases
        .query_map(rusqlite::params_from_iter(limit), |r| {
            let mut v = address(r)?;
            v["accountId"] = Value::String(r.get(7)?);
            let direct = v["id"] == v["accountId"];
            v["direct"] = direct.into();
            if direct && v["service"] == "ICLOUD" {
                let id = r.get_ref(0)?.as_str()?;
                let email = match logins.direct.get(id) {
                    None => Err(INCOMPLETE_LOGIN),
                    Some(key) if logins.conflict(db, "ICLOUD", id, key)?.is_some() => {
                        Err(CONFLICTING_LOGIN)
                    }
                    Some(key) => Ok(key.as_str()),
                };
                v["email"] = email.unwrap_or_default().into();
                if let Err(reason) = email {
                    v["directIssue"] = reason.into();
                }
            }
            // 库内 service 随主邮箱参与组合外键，子地址对外展示实际的别名服务。
            if !direct && v["service"] == NETEASE {
                v["service"] = "DUCK".into();
            }
            Ok(v)
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows)
}

/// The visible page is a subset of the complete, filtered address list.
pub fn unread_counts(db: &Connection, ids: &[String]) -> Result<Value> {
    if ids.len() > 50 {
        return Err("一次最多查询 50 个地址的未读数".into());
    }
    let mut counts = serde_json::Map::new();
    if !ids.is_empty() {
        let marks = vec!["?"; ids.len()].join(",");
        let mut stmt = db.prepare_cached(&format!(
            "SELECT display_alias_id,count(*) FROM mail_message WHERE read_at=0 AND merged_into IS NULL AND display_alias_id IN ({marks}) GROUP BY display_alias_id"
        ))?;
        let mut rows = stmt.query(rusqlite::params_from_iter(ids))?;
        while let Some(row) = rows.next()? {
            counts.insert(row.get(0)?, Value::from(row.get::<_, i64>(1)?));
        }
    }
    Ok(Value::Object(counts))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Address {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub state: Option<String>,
    pub email: String,
    #[serde(default)]
    pub revision: i64,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Account {
    #[serde(flatten)]
    pub address: Address,
    pub service: String,
    #[serde(default)]
    pub folder: String,
    #[serde(default)]
    pub imap_login: String,
}
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Alias {
    #[serde(flatten)]
    pub address: Address,
    pub account_id: String,
}

fn save_address(tx: &Transaction<'_>, addr: &Address, kind: &str) -> Result<String> {
    let key = email_key(&addr.email)?;
    label_ok(&addr.label)?;
    if addr.id.is_empty() {
        ensure_not_icloud_login(tx, &key)?;
        let new = id();
        tx.execute("INSERT INTO mail_address(id,kind,email,email_key,label,created_at,updated_at) VALUES(?1,?2,?3,?4,?5,?6,?6)",
            params![new,kind,addr.email.trim(),key,addr.label.trim(),now()])?;
        Ok(new)
    } else {
        // 身份不随普通编辑改变。防止历史邮件在编辑地址后被挂到另一个账号。
        if tx.execute("UPDATE mail_address SET label=?1,updated_at=?2,revision=revision+1 WHERE id=?3 AND revision=?4 AND kind=?5 AND email_key=?6 AND deleted_at=0",
            params![addr.label.trim(),now(),addr.id,addr.revision,kind,key])?!=1{
            return Err("地址已变化或不可编辑，请刷新后重试".into())
        }
        Ok(addr.id.clone())
    }
}

pub fn validate_163(email: &str) -> Result<String> {
    let key = email_key(email)?;
    if !key.ends_with("@163.com") {
        return Err("请填写以 @163.com 结尾的完整邮箱地址".into());
    }
    Ok(key)
}

pub fn insert_163(tx: &Transaction<'_>, email: String, label: String) -> Result<String> {
    let address = Address {
        email,
        label,
        id: String::new(),
        revision: 0,
        state: None,
    };
    let key = save_address(tx, &address, "ACCOUNT")?;
    let t = now();
    tx.execute("INSERT INTO mail_account(id,service,imap_host,imap_port,imap_login,folder,tls_enabled,created_at,updated_at)
        VALUES(?1,?2,?3,993,?4,'INBOX',1,?5,?5)",params![key,NETEASE,NETEASE_HOST,address.email,t])?;
    // 共用 mail_address 主键，邮箱状态、标签、未读和历史归档只有一份。
    tx.execute(
        "INSERT INTO mail_alias(id,account_id,service,created_at,updated_at)
        VALUES(?1,?1,?2,?3,?3)",
        params![key, NETEASE, t],
    )?;
    tx.execute("INSERT INTO mail_auth(account_id,channel,created_at,updated_at) VALUES(?1,'SERVICE',?2,?2)",params![key,t])?;
    Ok(key)
}

fn connection(a: &Account) -> Result<(&'static str, &str, &str)> {
    let server = host(&a.service)?;
    let folder = if a.folder.trim().is_empty() {
        "INBOX"
    } else {
        a.folder.trim()
    };
    let login = if a.imap_login.trim().is_empty() {
        a.address.email.trim()
    } else {
        a.imap_login.trim()
    };
    if a.service == NETEASE && (folder != "INBOX" || login != validate_163(&a.address.email)?) {
        return Err("网易 163 只允许使用主邮箱地址和默认收件箱".into());
    }
    if [folder, login]
        .iter()
        .any(|s| s.len() > 320 || s.chars().any(char::is_control))
    {
        return Err("登录名或文件夹不合法".into());
    }
    Ok((server, login, folder))
}

fn new_connection<'a>(db: &Connection, a: &'a Account) -> Result<(&'static str, &'a str, &'a str)> {
    if !a.address.id.is_empty() || a.address.state.is_some() || a.address.revision != 0 {
        return Err("添加邮箱不能修改已有资料".into());
    }
    let key = email_key(&a.address.email)?;
    label_ok(&a.address.label)?;
    let cfg = connection(a)?;
    if db
        .prepare_cached("SELECT 1 FROM mail_address WHERE email_key=?")?
        .exists([&key])?
    {
        return Err("该地址已存在，请在主邮箱中管理，或在批量管理中恢复已移除的邮箱".into());
    }
    if a.service == "ICLOUD" {
        email_key(cfg.1).map_err(|_| INCOMPLETE_LOGIN)?;
    }
    Ok(cfg)
}

// 联网前先用同一份主邮箱索引排除地址与登录名冲突。
// 落库时仍由 save_address 和 write_account 在事务中核对最新归属。
pub(crate) fn check_new<'a>(
    db: &Connection,
    a: &'a Account,
) -> Result<(&'static str, &'a str, &'a str)> {
    let cfg = new_connection(db, a)?;
    let logins = ImapLogins::load(db)?;
    if logins
        .icloud_owner(&email_key(&a.address.email)?, "")
        .is_some()
    {
        return Err(CONFLICTING_LOGIN.into());
    }
    if let Ok(login) = email_key(cfg.1) {
        if logins.conflict(db, &a.service, "", &login)?.is_some() {
            return Err(CONFLICTING_LOGIN.into());
        }
    }
    Ok(cfg)
}

pub(crate) fn insert_account(tx: &Transaction<'_>, a: &Account) -> Result<String> {
    let cfg = new_connection(tx, a)?;
    if a.service == NETEASE {
        let id = insert_163(tx, validate_163(&a.address.email)?, a.address.label.clone())?;
        let t = now();
        tx.execute(
            "INSERT INTO mail_auth(account_id,channel,created_at,updated_at) VALUES(?1,'IMAP',?2,?2)",
            params![id, t],
        )?;
        return Ok(id);
    }
    write_account(tx, a, cfg)
}

fn write_account(
    tx: &Transaction<'_>,
    a: &Account,
    (server, login, folder): (&str, &str, &str),
) -> Result<String> {
    let key = save_address(tx, &a.address, "ACCOUNT")?;
    let t = now();
    if a.address.id.is_empty() {
        validate_login_change(tx, &a.service, &key, login)?;
        tx.execute("INSERT INTO mail_account(id,service,imap_host,imap_port,imap_login,folder,tls_enabled,created_at,updated_at)
            VALUES(?1,?2,?3,993,?4,?5,1,?6,?6)",params![key,a.service,server,login,folder,t])?;
        for channel in ["IMAP", "SERVICE"] {
            tx.execute("INSERT INTO mail_auth(account_id,channel,created_at,updated_at) VALUES(?1,?2,?3,?3)",params![key,channel,t])?;
        }
    } else {
        ensure_idle(tx, &key)?;
        let (service,old,old_folder,secure):(String,String,String,bool)=tx.query_row("SELECT service,imap_login,folder,(tls_enabled=1 AND imap_port=993 AND imap_host=?2) FROM mail_account WHERE id=?1",params![key,server],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?)))?;
        if service != a.service {
            return Err("不能更换已有邮箱的服务商".into());
        }
        // 旧资料即使已有冲突，也允许修改标签或清理同一登录邮箱的大小写和首尾空白。
        if old != login && email_key(&old).ok() != email_key(login).ok() {
            validate_login_change(tx, &a.service, &key, login)?;
        }
        // 旧资料包的登录名可能有首尾空白，表单保存时会去空格。仅修改标签不重置已验证的收件起点。
        let same_login = old == login || (service == "ICLOUD" && old.trim() == login);
        if !same_login || old_folder != folder || !secure {
            tx.execute("UPDATE mail_account SET imap_login=?1,imap_host=?2,imap_port=993,folder=?3,tls_enabled=1,updated_at=?4 WHERE id=?5",params![login,server,folder,t,key])?;
            tx.execute("UPDATE mail_auth SET status='PENDING',protected_value=X'',verified_at=0,updated_at=?2 WHERE account_id=?1 AND channel='IMAP'",params![key,t])?;
            tx.execute(
                "UPDATE mail_cursor SET state='RANGE_CHANGED',updated_at=?2 WHERE account_id=?1",
                params![key, t],
            )?;
        } else if old != login {
            tx.execute(
                "UPDATE mail_account SET imap_login=?1,updated_at=?2 WHERE id=?3",
                params![login, t, key],
            )?;
        }
    }
    edit_state(tx, &key, &a.address)?;
    Ok(key)
}

pub fn save_account(db: &mut Connection, a: Account) -> Result<Value> {
    if a.service == NETEASE && a.address.id.is_empty() {
        return Err("网易 163 需使用客户端授权码验证后添加".into());
    }
    let cfg = connection(&a)?;
    let tx = db.transaction()?;
    let key = write_account(&tx, &a, cfg)?;
    tx.commit()?;
    Ok(json!({"id":key}))
}

pub fn active(db: &Connection, key: &str) -> Result<String> {
    db.query_row("SELECT service FROM mail_account a JOIN mail_address d ON a.id=d.id WHERE a.id=? AND d.state='ACTIVE' AND d.deleted_at=0",[key],|r|r.get(0)).optional()?.ok_or_else(||"请先启用或恢复主邮箱".into())
}
pub fn ensure_idle(db: &Connection, key: &str) -> Result<()> {
    if db.query_row("SELECT EXISTS(SELECT 1 FROM mail_job WHERE account_id=? AND state IN ('RUNNING','QUEUED'))",[key],|r|r.get::<_,bool>(0))?{
        return Err("该主邮箱正在处理任务，请完成或停止任务后再编辑".into())
    }
    Ok(())
}
pub fn save_alias(db: &mut Connection, a: Alias) -> Result<Value> {
    let tx = db.transaction()?;
    ensure_idle(&tx, &a.account_id)?;
    let service = active(&tx, &a.account_id)?;
    let key = save_address(&tx, &a.address, "ALIAS")?;
    if a.address.id.is_empty() {
        let email = email_key(&a.address.email)?;
        if (matches!(service.as_str(), "DUCK" | NETEASE) && !email.ends_with("@duck.com"))
            || (service == "ICLOUD" && !email.ends_with("@icloud.com"))
        {
            return Err("隐私地址域名与该主邮箱的别名服务不匹配".into());
        }
        tx.execute("INSERT INTO mail_alias(id,account_id,service,created_at,updated_at) VALUES(?1,?2,?3,?4,?4)",params![key,a.account_id,service,now()])?;
    } else if !tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM mail_alias WHERE id=? AND account_id=?)",
        params![key, a.account_id],
        |r| r.get::<_, bool>(0),
    )? {
        return Err("不能更改隐私邮箱的归属".into());
    }
    edit_state(&tx, &key, &a.address)?;
    tx.commit()?;
    Ok(json!({"id":key}))
}
fn edit_state(tx: &Transaction<'_>, key: &str, address: &Address) -> Result<()> {
    if let Some(state) = &address.state {
        if !matches!(state.as_str(), "ACTIVE" | "DISABLED") {
            return Err("邮箱状态不正确".into());
        }
        tx.execute(
            "UPDATE mail_address SET state=?1 WHERE id=?2",
            params![state, key],
        )?;
        if state == "DISABLED" {
            tx.execute("UPDATE mail_schedule SET enabled=0,next_due_at=0,revision=revision+1,updated_at=?2 WHERE account_id=?1 AND enabled=1",params![key,now()])?;
        }
    }
    Ok(())
}
#[derive(Deserialize)]
pub struct Edit {
    pub(crate) id: String,
    pub(crate) revision: i64,
}
fn change_one(db: &mut Connection, edit: &Edit, operation: &str) -> Result<bool> {
    let tx = db.transaction()?;
    let (kind,state,deleted,rev,owner):(String,String,i64,i64,String)=tx.query_row(
        "SELECT d.kind,d.state,d.deleted_at,d.revision,ifnull(a.account_id,d.id) FROM mail_address d LEFT JOIN mail_alias a ON a.id=d.id WHERE d.id=?",
        [&edit.id],|r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?)))?;
    if rev != edit.revision {
        return Err("记录已变化，请刷新后重试".into());
    }
    ensure_idle(&tx, &owner)?;
    let t = now();
    let main = kind == "ACCOUNT";
    if !main && operation == "remove" {
        return Err("请先预览隐私邮箱及将删除的本地邮件".into());
    }
    let (new, removed) = match operation {
        "enable" | "disable" if deleted != 0 => return Err("请先恢复已移除地址".into()),
        "enable" => ("ACTIVE", 0),
        "disable" => ("DISABLED", 0),
        "remove" if deleted == 0 => (state.as_str(), t),
        "remove" => return Ok(false),
        "restore" => (state.as_str(), 0),
        _ => return Err("不支持的操作".into()),
    };
    if state == new && deleted == removed {
        return Ok(false);
    }
    if !main && removed == 0 && operation != "disable" {
        active(&tx, &owner)?;
    }
    if main&&removed!=0&&tx.query_row("SELECT EXISTS(SELECT 1 FROM mail_alias a JOIN mail_address d ON d.id=a.id WHERE a.account_id=? AND a.id<>a.account_id AND d.deleted_at=0)",[&owner],|r|r.get::<_,bool>(0))? {
        return Err("请先处理仍关联的隐私地址".into())
    }
    if main && removed!=0 && tx.prepare_cached("SELECT 1 FROM mail_receive_route WHERE target_id=?1 AND source_id<>?1 AND active=1")?.exists([&owner])? {
        return Err("该主邮箱仍在为其他账户收件，请先转移关联的隐私地址组".into());
    }
    if main && removed!=0 && tx.prepare_cached("SELECT 1 FROM mail_receive_route WHERE source_id=?1 AND target_id<>?1 AND active=1")?.exists([&owner])? {
        return Err("该账户仍关联其他收件邮箱，请先将本组收件转回本邮箱".into());
    }
    if main && (new == "DISABLED" || removed != 0) {
        tx.execute("UPDATE mail_schedule SET enabled=0,next_due_at=0,revision=revision+1,updated_at=?2 WHERE account_id=?1",params![owner,t])?;
    }
    tx.execute("UPDATE mail_address SET state=?1,deleted_at=?2,revision=revision+1,updated_at=?3 WHERE id=?4",params![new,removed,t,edit.id])?;
    tx.commit()?;
    Ok(true)
}
pub fn change(db: &mut Connection, items: &[Edit], operation: &str) -> Result<Value> {
    if items.len() > 500 {
        return Err("每批最多处理 500 条地址".into());
    }
    let results = items
        .iter()
        .map(|e| {
            let (state, message) = match change_one(db, e, operation) {
                Ok(true) => ("OK", "已更新".to_string()),
                Ok(false) => ("UNCHANGED", "未变化".to_string()),
                Err(err) => ("FAILED", err.to_string()),
            };
            json!({"id":e.id,"state":state,"message":message})
        })
        .collect::<Vec<_>>();
    Ok(json!({"results":results}))
}

pub fn valid_folder(folder: &str) -> bool {
    !folder.is_empty() && folder.len() <= 320 && !folder.chars().any(char::is_control)
}
