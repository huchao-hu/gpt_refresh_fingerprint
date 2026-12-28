//! qq-code v1. Only address metadata crosses the boundary. No credentials,
//! messages, remote calls, cursor initialization, or activation of schedules.
use crate::{db_error, email_key, id, now, storage, Mailbox, MAX_PACKAGE};
use rusqlite::{params, Connection, OptionalExtension, TransactionBehavior};
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

const MAX_ROWS: usize = 100_000;
const CONCURRENT_ROWS: usize = 1024;
const MAX_TIME: i64 = 253_402_300_799_999;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Package {
    format_version: u32,
    source_id: String,
    package_id: String,
    exported_at: i64,
    accounts: Vec<Address>,
    aliases: Vec<Address>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Address {
    source_row_id: String,
    email: String,
    label: String,
    service: String,
    state: String,
    deleted_at: i64,
    // Every remaining field must match one complete, closed set of fields.
    #[serde(flatten)]
    details: Details,
}

#[derive(Deserialize)]
#[serde(untagged, rename_all_fields = "camelCase", deny_unknown_fields)]
enum Details {
    Account {
        service_login: String,
        region: String,
        imap_host: String,
        imap_port: i64,
        imap_login: String,
        folder: String,
        tls_enabled: bool,
    },
    Alias {
        source_account_id: String,
        remote_id: String,
    },
}

fn valid_id(value: &str) -> bool {
    value.len() == 36 && Uuid::try_parse(value).is_ok_and(|u| !u.is_nil() && u.to_string() == value)
}

fn valid_text(value: &str, max: usize) -> bool {
    value.len() <= 4 * max && !value.chars().any(char::is_control) && value.chars().count() <= max
}

impl Package {
    fn parse(data: &[u8]) -> Result<Self, String> {
        if data.len() as u64 > MAX_PACKAGE {
            return Err("导入文件超过 32 MiB，请按主邮箱分包".into());
        }
        let file: Self = serde_json::from_slice(data)
            .map_err(|_| "文件编码或字段不符合要求，请选择有效的版本 1 邮箱 JSON 资料包")?;
        if file.format_version != 1 {
            return Err("不支持此资料包版本，请选择版本 1 的邮箱 JSON 资料包".into());
        }
        if !valid_id(&file.source_id)
            || !valid_id(&file.package_id)
            || !(1..=MAX_TIME).contains(&file.exported_at)
        {
            return Err("资料包的来源、批次或时间无效".into());
        }
        if file.accounts.len() + file.aliases.len() > MAX_ROWS {
            return Err("主邮箱与别名合计超过 10 万条，请按主邮箱分包".into());
        }
        if file.accounts.iter().any(|r| r.kind() != "ACCOUNT")
            || file.aliases.iter().any(|r| r.kind() != "ALIAS")
        {
            return Err("导入文件的主邮箱与别名字段不匹配".into());
        }
        Ok(file)
    }

    fn rows(&self) -> impl Iterator<Item = &Address> {
        self.accounts.iter().chain(&self.aliases)
    }
}

impl Address {
    fn kind(&self) -> &'static str {
        match self.details {
            Details::Account { .. } => "ACCOUNT",
            Details::Alias { .. } => "ALIAS",
        }
    }

    fn external_id(&self) -> &str {
        match &self.details {
            Details::Account { service_login, .. } => service_login,
            Details::Alias { remote_id, .. } => remote_id,
        }
    }

    fn login_key(&self) -> Option<String> {
        match &self.details {
            Details::Account { imap_login, .. } => email_key(imap_login).ok(),
            Details::Alias { .. } => None,
        }
    }

    fn display_email(&self) -> &str {
        // Never expand an oversized invalid parent field across all of its children.
        if valid_text(&self.email, 255) {
            self.email.trim()
        } else {
            ""
        }
    }

    fn validate(&self) -> Result<String, &'static str> {
        if !valid_id(&self.source_row_id)
            || !matches!(self.service.as_str(), "DUCK" | "ICLOUD")
            || !matches!(self.state.as_str(), "ACTIVE" | "DISABLED")
            || !(0..=MAX_TIME).contains(&self.deleted_at)
            || !valid_text(&self.email, 255)
            || !valid_text(&self.label, 100)
            || !valid_text(self.external_id(), 255)
            || self.external_id().trim() != self.external_id()
        {
            return Err("原始编号、服务、状态或字段格式无效");
        }
        match &self.details {
            Details::Account {
                region,
                imap_host,
                imap_port,
                imap_login,
                folder,
                ..
            } => {
                let host = storage::host(&self.service).map_err(|_| "服务商无效")?;
                if !imap_host.eq_ignore_ascii_case(host) || !(1..=65535).contains(imap_port) {
                    return Err("收件主机与服务商不匹配或端口无效");
                }
                if !valid_text(region, 16)
                    || !valid_text(imap_login, 255)
                    || imap_login.trim().is_empty()
                    || !valid_text(folder, 255)
                    || folder.trim().is_empty()
                {
                    return Err("区域、登录名或文件夹无效");
                }
            }
            Details::Alias {
                source_account_id, ..
            } if !valid_id(source_account_id) => {
                return Err("原主邮箱编号无效");
            }
            _ => {}
        }
        email_key(&self.email).map_err(|_| "邮箱地址格式无效")
    }
}

/// Mark *both* sides of every ambiguous pair. File order must never decide
/// ownership, including across account/alias boundaries and deleted addresses.
fn collisions(file: &Package, keys: &[Result<String, &'static str>]) -> HashSet<usize> {
    let mut sources = HashMap::new();
    let mut accounts = HashMap::new();
    let mut aliases = HashMap::new();
    let mut identifiers = HashMap::new();
    let mut conflicts = HashSet::new();
    // 同一主卡的登录邮箱与展示邮箱可相同。不同记录占用同一收件地址时双方都不写入。
    let mut direct = HashMap::new();
    for (i, account) in file.accounts.iter().enumerate() {
        if account.service == "ICLOUD" {
            if let Some(other) = account.login_key().and_then(|key| direct.insert(key, i)) {
                conflicts.extend([i, other]);
            }
        }
    }
    for (i, (r, key)) in file.rows().zip(keys).enumerate() {
        let source = sources.insert((r.kind(), &r.source_row_id), i);
        let email = key
            .as_deref()
            .map(Cow::Borrowed)
            .or_else(|_| email_key(&r.email).map(Cow::Owned))
            .ok();
        if let Some(&other) = email.as_deref().and_then(|key| direct.get(key)) {
            if other != i {
                conflicts.extend([i, other]);
            }
        }
        if r.service != "ICLOUD" && !direct.is_empty() {
            if let Some(&other) = r.login_key().and_then(|key| direct.get(&key)) {
                conflicts.extend([i, other]);
            }
        }
        let email = email.and_then(|key| match r.details {
            Details::Account { .. } => accounts.insert((key, &r.service), i),
            Details::Alias { .. } => aliases.insert(key, i),
        });
        let external = if r.external_id().is_empty() {
            None
        } else {
            identifiers.insert((r.kind(), &r.service, r.external_id()), i)
        };
        for other in [source, email, external].into_iter().flatten() {
            conflicts.extend([i, other]);
        }
    }
    // 同名主邮箱可以跨服务共存，但普通隐私地址不能占用其中任何一张主卡。
    for ((key, _), i) in accounts {
        if let Some(&other) = aliases.get(&key) {
            conflicts.extend([i, other]);
        }
    }
    conflicts
}

#[derive(Default)]
struct Local {
    id: Option<String>,
    revision: i64,
    same: bool,
    owner: String,
    mapped: Option<String>,
    external: Option<String>,
    changed_source: bool,
    other_kind: bool,
    review: bool,
}

// One indexed lookup per input address. Include tombstones and both kinds.
// Resolve the source mapping, address and provider identifier independently.
const LOOKUP_SQL: &str = "SELECT d.id, COALESCE(d.revision,0),
            COALESCE(d.kind=?2 AND d.label=?3 AND d.state=?4 AND d.deleted_at=?5 AND
              CASE ?2 WHEN 'ACCOUNT' THEN
                a.service=?6 AND a.service_login=?7 AND a.region=?8
                AND a.imap_host=?9 COLLATE NOCASE AND a.imap_port=?10
                AND a.imap_login=?11 AND a.folder=?12 AND a.tls_enabled=?13
              ELSE b.service=?6 AND b.remote_id=?7 AND b.account_id=?14 END,0),
            COALESCE(owner.email, d.email, other.email, mapped_owner.email, mapped.email, ''),
            m.address_id, COALESCE(ax.id,bx.id),
            EXISTS(SELECT 1 FROM mail_import_map old
                   WHERE old.address_id=d.id AND old.source_id=?15
                   AND old.source_kind=?2 AND old.source_row_id<>?16),
            CASE WHEN d.id IS NULL THEN EXISTS(
                SELECT 1 FROM mail_address x WHERE x.email_key=?1 AND x.kind<>?2
            ) ELSE 0 END, coalesce(a.imap_login_state='REVIEW',0)
         FROM (SELECT 1)
         LEFT JOIN mail_address d ON d.email_key=?1
             AND d.account_service=CASE ?2 WHEN 'ACCOUNT' THEN ?6 ELSE '' END
         LEFT JOIN mail_account a ON a.id=d.id
         LEFT JOIN mail_alias b ON b.id=d.id
         LEFT JOIN mail_address owner ON owner.id=b.account_id
         LEFT JOIN mail_import_map m ON m.source_id=?15 AND m.source_kind=?2 AND m.source_row_id=?16
         LEFT JOIN mail_address mapped ON mapped.id=m.address_id
         LEFT JOIN mail_alias mapped_alias ON mapped_alias.id=m.address_id
         LEFT JOIN mail_address mapped_owner ON mapped_owner.id=mapped_alias.account_id
         LEFT JOIN mail_account ax ON ?2='ACCOUNT' AND ax.service=?6 AND ax.service_login=?7 AND ax.service_login<>''
         LEFT JOIN mail_alias bx ON ?2='ALIAS' AND bx.service=?6 AND bx.remote_id=?7 AND bx.remote_id<>''
         LEFT JOIN mail_address other ON other.id=COALESCE(ax.id,bx.account_id)";

fn lookup(
    statement: &mut rusqlite::Statement<'_>,
    file: &Package,
    r: &Address,
    key: &str,
    parent: &str,
) -> rusqlite::Result<Local> {
    let (region, host, port, login, folder, tls) = match &r.details {
        Details::Account {
            region,
            imap_host,
            imap_port,
            imap_login,
            folder,
            tls_enabled,
            ..
        } => (
            region.as_str(),
            imap_host.as_str(),
            *imap_port,
            imap_login.as_str(),
            folder.as_str(),
            *tls_enabled,
        ),
        Details::Alias { .. } => ("", "", 0, "", "", false),
    };
    statement.query_row(
        params![
            key,
            r.kind(),
            r.label,
            r.state,
            r.deleted_at,
            r.service,
            r.external_id(),
            region,
            host,
            port,
            login,
            folder,
            tls,
            parent,
            file.source_id,
            r.source_row_id
        ],
        |row| {
            Ok(Local {
                id: row.get(0)?,
                revision: row.get(1)?,
                same: row.get(2)?,
                owner: row.get(3)?,
                mapped: row.get(4)?,
                external: row.get(5)?,
                changed_source: row.get(6)?,
                other_kind: row.get(7)?,
                review: row.get(8)?,
            })
        },
    )
}

/// Independent of the local database. Parse, hash and validate before acquiring
/// the connection, both at preview and at confirmation.
pub(crate) struct Prepared {
    file: Package,
    digest: String,
    keys: Vec<Result<String, &'static str>>,
    conflicts: HashSet<usize>,
}

pub(crate) struct ReadLease<'a>(&'a Mailbox);

impl Drop for ReadLease<'_> {
    fn drop(&mut self) {
        // 在主写锁释放之后唤醒调度，避免额外等待下一轮。回滚也必须唤醒。
        self.0.wake_scheduler();
        self.0
            .import_reads
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
    }
}

impl Mailbox {
    /// 大包预览和提交都需要写入期间可用的快照。小包、非文件库和
    /// 无法启用 WAL 的环境继续走原单连接路径，保持事务及外键约束。
    fn open_import_reader(&self) -> crate::Result<Option<Connection>> {
        let db = self.db()?;
        let Some(path) = db.path().filter(|s| !s.is_empty()) else {
            return Ok(None);
        };
        let mode: String = db.query_row("PRAGMA journal_mode=WAL", [], |row| row.get(0))?;
        if !mode.eq_ignore_ascii_case("wal") {
            return Ok(None);
        }
        let mut reader =
            Connection::open_with_flags(path, rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)?;
        storage::init(&mut reader, true)?;
        Ok(Some(reader))
    }

    pub(crate) fn import_reader(&self, input: &Prepared) -> Option<Connection> {
        if input.keys.len() < CONCURRENT_ROWS || self.read_only {
            return None;
        }
        self.open_import_reader().ok().flatten()
    }

    /// 在占用主连接前注册，失败和回滚也会释放。
    pub(crate) fn serve_import_reads(
        &self,
        reader: Option<Connection>,
    ) -> crate::Result<Option<ReadLease<'_>>> {
        let Some(reader) = reader else {
            return Ok(None);
        };
        let mut slot = self
            .import_reads
            .lock()
            .map_err(|_| "无法打开导入只读视图")?;
        if slot.is_some() {
            return Err("已有资料正在导入，请完成后重新预览".into());
        }
        *slot = Some(reader);
        Ok(Some(ReadLease(self)))
    }
}

pub(crate) fn prepare(data: &[u8]) -> Result<Prepared, String> {
    let file = Package::parse(data)?;
    let digest = hex::encode(Sha256::digest(data));
    let keys: Vec<_> = file.rows().map(Address::validate).collect();
    let conflicts = collisions(&file, &keys);
    Ok(Prepared {
        file,
        digest,
        keys,
        conflicts,
    })
}

#[derive(serde::Serialize)]
#[serde(rename_all = "UPPERCASE")]
enum PreviewService {
    Duck,
    Icloud,
    #[serde(rename = "")]
    Unknown,
}

struct PreviewRow {
    email: Box<str>,
    account: bool,
    service: PreviewService,
    state: &'static str,
    message: &'static str,
    // A large group of aliases shares one copy of its source account.
    parent: Option<usize>,
    local_account: Box<str>,
    address_state: Cow<'static, str>,
    deleted_at: i64,
}

#[derive(Default)]
pub(crate) struct Rows(Vec<PreviewRow>);

impl Rows {
    pub fn page(&self, filter: &str, offset: usize) -> Result<Value, String> {
        if !matches!(filter, "" | "NEW" | "DUPLICATE" | "CONFLICT" | "INVALID") {
            return Err("导入筛选条件无效".into());
        }
        let page = self.0.iter()
            .filter(|row| filter.is_empty() || row.state == filter)
            .skip(offset)
            .take(50)
            .map(|r| json!({
                "email":r.email, "kind":if r.account {"ACCOUNT"} else {"ALIAS"},
                "service":r.service, "state":r.state, "message":r.message,
                "account":r.parent.map_or("", |index| self.0[index].email.as_ref()),
                "localAccount":r.local_account,"addressState":r.address_state,"deletedAt":r.deleted_at,
            }))
            .collect();
        Ok(Value::Array(page))
    }
}

struct Plan {
    summary: Value,
    rows: Rows,
    snapshot: String,
    targets: Vec<Option<Target>>,
    first_account: Option<usize>,
}

struct Target {
    id: String,
    insert: bool,
    login: ImportLogin,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ImportLogin {
    Normal,
    Legacy,
    Review,
}

impl ImportLogin {
    fn code(self) -> &'static str {
        match self {
            Self::Normal => "NORMAL",
            Self::Legacy => "LEGACY",
            Self::Review => "REVIEW",
        }
    }
}

// 旧包不含授权和收件进度。仅新建的同名 iCloud 可暂存原登录名，
// 不改写已有 iCloud 的配置，也不把已暂存的值当作实际直收地址。
fn import_login(
    db: &Connection,
    key: &str,
    local: &Local,
    snapshot: &mut Sha256,
) -> rusqlite::Result<ImportLogin> {
    if local.review {
        return Ok(ImportLogin::Review);
    }
    if local.id.is_some() {
        return Ok(ImportLogin::Normal);
    }
    let owner = db
        .prepare_cached(
            "SELECT id,revision FROM mail_address
             WHERE email_key=?1 AND account_service='NETEASE163'",
        )?
        .query_row([key], |r| Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?)))
        .optional()?;
    if let Some((id, revision)) = owner {
        snapshot.update(id);
        snapshot.update(revision.to_le_bytes());
        Ok(ImportLogin::Review)
    } else {
        Ok(ImportLogin::Legacy)
    }
}

impl Plan {
    fn into_preview(mut self, digest: &str) -> (Value, Rows) {
        self.summary["rowCount"] = json!(self.rows.0.len());
        self.summary["firstEmail"] = json!(self.first_account.map(|i| &self.rows.0[i].email));
        self.summary["snapshot"] = Value::String(self.snapshot);
        self.summary["digest"] = json!(digest);
        self.summary["alreadyImported"] = json!(false);
        (self.summary, self.rows)
    }
}

fn plan(db: &Connection, input: &Prepared, with_rows: bool) -> Result<Plan, String> {
    let Prepared {
        file,
        keys,
        conflicts,
        ..
    } = input;
    let parents: HashMap<_, _> = file
        .accounts
        .iter()
        .enumerate()
        .map(|(i, r)| (&r.source_row_id, i))
        .collect();
    // 空库首次导入仍检查包内冲突。提交事务会重新判断，已移除的地址也参与查重。
    let has_local: bool = db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM mail_address) OR EXISTS(SELECT 1 FROM mail_import_map)
                 OR EXISTS(SELECT 1 FROM mail_account) OR EXISTS(SELECT 1 FROM mail_alias)",
            [],
            |row| row.get(0),
        )
        .map_err(db_error)?;
    let mut lookup_stmt = db.prepare_cached(LOOKUP_SQL).map_err(db_error)?;
    let logins = if has_local {
        storage::ImapLogins::load(db).map_err(db_error)?
    } else {
        storage::ImapLogins::default()
    };
    // 预览只需保留主邮箱编号来校验子地址。提交时才需要所有写入目标。
    let mut targets: Vec<Option<Target>> = Vec::with_capacity(if with_rows {
        file.accounts.len()
    } else {
        keys.len()
    });
    let mut rows = Vec::with_capacity(if with_rows { keys.len() } else { 0 });
    let mut snapshot = Sha256::new();
    let mut first_account = None;
    let (mut accounts, mut aliases, mut duplicates, mut blocked, mut invalid) = (0, 0, 0, 0, 0);
    for (i, r) in file.rows().enumerate() {
        let parent = match &r.details {
            Details::Account { .. } => Some(i),
            Details::Alias {
                source_account_id, ..
            } => parents.get(source_account_id).copied(),
        };
        let account = parent.map(|p| &file.accounts[p]);
        let parent_id = parent
            .and_then(|p| targets.get(p)?.as_ref())
            .map(|t| t.id.as_str());
        let local = match &keys[i] {
            Ok(key) if has_local => {
                lookup(&mut lookup_stmt, file, r, key, parent_id.unwrap_or("")).map_err(db_error)?
            }
            _ => Local::default(),
        };
        // 直收入口没有独立的来源映射。复用主邮箱仍须按主卡地址、来源编号和配置精确匹配。
        let existing = local.id.as_deref().unwrap_or_default();
        let login_key = r.login_key();
        let login = match &keys[i] {
            Ok(key) if r.service == "ICLOUD" && login_key.as_ref() == Some(key) => {
                if has_local {
                    import_login(db, key, &local, &mut snapshot).map_err(db_error)?
                } else {
                    ImportLogin::Legacy
                }
            }
            _ => ImportLogin::Normal,
        };
        let overlap = match &keys[i] {
            Ok(key) if has_local => match logins.icloud_owner(key, existing) {
                Some(owner) => Some(owner.to_owned()),
                None if login == ImportLogin::Review => None,
                None => match login_key {
                    Some(login) => logins
                        .conflict(db, &r.service, existing, &login)
                        .map_err(db_error)?,
                    None => None,
                },
            },
            _ => None,
        };
        for value in [&local.id, &local.mapped, &local.external] {
            snapshot.update(value.as_deref().unwrap_or_default());
            snapshot.update([0]);
        }
        snapshot.update(local.revision.to_le_bytes());
        if r.kind() == "ACCOUNT" {
            snapshot.update(login.code());
        }
        if let Some(owner) = &overlap {
            snapshot.update(owner);
        }
        let (state, message) = match (&keys[i], account) {
            (Err(message), _) => ("INVALID", *message),
            (_, None) => ("INVALID", "找不到原主邮箱"),
            _ if conflicts.contains(&i) => ("CONFLICT", "包内地址、原编号或服务标识重复"),
            (_, Some(a)) if a.service != r.service => ("CONFLICT", "别名与主邮箱服务商不同"),
            (_, Some(a)) if a.deleted_at > 0 && r.deleted_at == 0 => ("CONFLICT", "主邮箱已删除"),
            _ if r.kind() == "ALIAS" && parent_id.is_none() => ("CONFLICT", "原主邮箱无法导入"),
            _ if local.changed_source => ("CONFLICT", "该地址已绑定同一来源的其他编号"),
            _ if local.mapped.is_some() && local.mapped != local.id => {
                ("CONFLICT", "原编号已映射到其他地址")
            }
            _ if local.external.is_some() && local.external != local.id => {
                ("CONFLICT", "服务标识已被其他地址占用")
            }
            _ if local.other_kind || overlap.is_some() => {
                ("CONFLICT", "地址或 IMAP 登录邮箱与已有收件地址冲突")
            }
            _ if local.same => ("DUPLICATE", "复用已有地址，保留本地配置和授权"),
            _ if local.id.is_some() => ("CONFLICT", "地址类型、归属、状态或配置不同"),
            _ if matches!(&r.details, Details::Account { tls_enabled, imap_port, .. }
                if !tls_enabled || *imap_port != 993) =>
            {
                ("NEW", "仅导入资料，请先在主邮箱设置中保存安全连接配置")
            }
            _ if r.deleted_at != 0 => ("NEW", "保留已删除状态"),
            _ if r.state == "DISABLED" => ("NEW", "保留停用状态"),
            _ if login == ImportLogin::Review => (
                "NEW",
                "同名网易 163 已直收，保留原登录名，待配置 iCloud 收件",
            ),
            _ if r.kind() == "ACCOUNT" => ("NEW", "导入后待授权"),
            _ => ("NEW", "新增别名"),
        };
        let target = match state {
            "NEW" => {
                if r.kind() == "ACCOUNT" {
                    accounts += 1;
                    if r.state == "ACTIVE" && r.deleted_at == 0 {
                        first_account.get_or_insert(i);
                    }
                } else {
                    aliases += 1;
                }
                Some(Target {
                    id: String::new(),
                    insert: true,
                    login,
                })
            }
            "DUPLICATE" => {
                duplicates += 1;
                local.id.map(|id| Target {
                    id,
                    insert: false,
                    login,
                })
            }
            "INVALID" => {
                invalid += 1;
                None
            }
            _ => {
                blocked += 1;
                None
            }
        };
        if !with_rows || i < file.accounts.len() {
            targets.push(target);
        }
        snapshot.update(state);
        snapshot.update(message);
        if with_rows {
            rows.push(PreviewRow {
                email: r.display_email().into(),
                account: r.kind() == "ACCOUNT",
                service: match r.service.as_str() {
                    "DUCK" => PreviewService::Duck,
                    "ICLOUD" => PreviewService::Icloud,
                    _ => PreviewService::Unknown,
                },
                state,
                message,
                parent,
                local_account: overlap.unwrap_or(local.owner).into_boxed_str(),
                address_state: match r.state.as_str() {
                    "ACTIVE" => Cow::Borrowed("ACTIVE"),
                    "DISABLED" => Cow::Borrowed("DISABLED"),
                    _ => Cow::Owned(r.state.clone()),
                },
                deleted_at: r.deleted_at,
            });
        }
    }
    Ok(Plan {
        summary: json!({"added": accounts + aliases, "accounts": accounts, "aliases": aliases,
            "pendingAuth": accounts, "duplicates": duplicates, "conflicts": blocked, "invalid": invalid}),
        rows: Rows(rows),
        targets,
        first_account,
        snapshot: hex::encode(snapshot.finalize()),
    })
}

fn previous(db: &Connection, file: &Package, digest: &str) -> Result<Option<Value>, String> {
    let saved: Option<(String,String)> = db.query_row(
        "SELECT package_digest,summary_json FROM mail_import WHERE source_id=?1 AND package_id=?2",
        params![file.source_id, file.package_id], |row| Ok((row.get(0)?,row.get(1)?))
    ).optional().map_err(db_error)?;
    match saved {
        Some((old, _)) if old != digest => {
            Err("同一批次的内容已变化，请选择未经修改的原始资料包".into())
        }
        Some((_, summary)) => {
            let summary: Value = serde_json::from_str(&summary).map_err(|_| "导入批次记录异常")?;
            if ["added", "duplicates", "invalid", "conflicts", "pendingAuth"]
                .iter()
                .any(|field| !summary[*field].is_u64())
            {
                return Err("导入批次记录异常".into());
            }
            Ok(Some(summary))
        }
        None => Ok(None),
    }
}

pub(crate) fn preview_prepared(db: &Connection, input: &Prepared) -> Result<(Value, Rows), String> {
    // 整包在同一份只读快照中核对，避免每个地址查询都重新取得文件锁。
    let view = db.unchecked_transaction().map_err(db_error)?;
    let result = if let Some(mut summary) = previous(&view, &input.file, &input.digest)? {
        // 历史批次仅供查看，不再把上次新增的主卡交给当前窗口配置。
        if let Some(fields) = summary.as_object_mut() {
            fields.remove("firstAccountId");
        }
        summary["alreadyImported"] = json!(true);
        summary["rows"] = json!([]);
        summary["digest"] = json!(input.digest);
        (summary, Rows::default())
    } else {
        plan(&view, input, true)?.into_preview(&input.digest)
    };
    view.commit().map_err(db_error)?;
    Ok(result)
}

#[cfg(test)]
fn preview(db: &Connection, data: &[u8]) -> Result<Value, String> {
    let (mut result, rows) = preview_prepared(db, &prepare(data)?)?;
    result["rows"] = rows.page("", 0)?;
    Ok(result)
}

// 触发器会用到 SQLite 语句日志。复用多行语句，避免每个地址单独创建日志。
// 所有行只借用预览中复核过的字段，最多绑定 64 × 10 项，无需复制整份资料。
fn insert_rows<'a, const N: usize>(
    db: &Connection,
    insert: &str,
    mut rows: impl Iterator<Item = Result<[rusqlite::types::ToSqlOutput<'a>; N], &'static str>>,
) -> Result<(), String> {
    const BATCH: usize = 64;
    let mut fields = Vec::with_capacity(BATCH * N);
    let row = format!("({})", ["?"; N].join(","));
    let sql = |count| format!("{insert} VALUES {}", vec![row.as_str(); count].join(","));
    let mut full = None;
    loop {
        fields.clear();
        for values in rows.by_ref().take(BATCH) {
            fields.extend(values?);
        }
        let count = fields.len() / N;
        if count == 0 {
            return Ok(());
        }
        let args = rusqlite::params_from_iter(&fields);
        if count < BATCH {
            db.execute(&sql(count), args).map_err(db_error)?;
            return Ok(());
        }
        let statement = match &mut full {
            Some(statement) => statement,
            None => full.insert(db.prepare(&sql(BATCH)).map_err(db_error)?),
        };
        statement.execute(args).map_err(db_error)?;
    }
}

fn write_targets(
    tx: &rusqlite::Transaction<'_>,
    input: &Prepared,
    targets: &[Option<Target>],
    time: i64,
) -> Result<(), String> {
    let file = &input.file;
    let addresses = file
        .rows()
        .zip(targets)
        .zip(&input.keys)
        .filter_map(|((r, target), key)| target.as_ref().filter(|t| t.insert).map(|t| (r, t, key)))
        .map(|(r, t, key)| {
            let service = if r.kind() == "ACCOUNT" {
                r.service.as_str()
            } else {
                ""
            };
            Ok([
                t.id.as_str().into(),
                r.kind().into(),
                r.email.trim().into(),
                key.as_deref().map_err(|e| *e)?.into(),
                r.label.as_str().into(),
                r.state.as_str().into(),
                r.deleted_at.into(),
                time.into(),
                time.into(),
                service.into(),
            ])
        });
    insert_rows(tx, "INSERT INTO mail_address(id,kind,email,email_key,label,state,deleted_at,created_at,updated_at,account_service)", addresses)?;

    let mut account = tx.prepare(
        "INSERT INTO mail_account(id,service,service_login,region,imap_host,imap_port,imap_login,folder,tls_enabled,created_at,updated_at,imap_login_state)
         VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?10,?11)").map_err(db_error)?;
    let mut auth = tx
        .prepare(
            "INSERT INTO mail_auth(account_id,channel,status,created_at,updated_at)
         VALUES(?1,'IMAP','PENDING',?2,?2),(?1,'SERVICE','PENDING',?2,?2)",
        )
        .map_err(db_error)?;
    let mut parents = HashMap::new();
    let (masters, children) = targets.split_at(file.accounts.len());
    for (r, target) in file.accounts.iter().zip(masters) {
        let Some(t) = target else { continue };
        parents.insert(&r.source_row_id, t.id.as_str());
        if !t.insert {
            continue;
        }
        let Details::Account {
            service_login,
            region,
            imap_host,
            imap_port,
            imap_login,
            folder,
            tls_enabled,
        } = &r.details
        else {
            return Err("主邮箱资料无效".into());
        };
        account
            .execute(params![
                t.id,
                r.service,
                service_login,
                region,
                imap_host.to_ascii_lowercase(),
                imap_port,
                imap_login,
                folder,
                tls_enabled,
                time,
                t.login.code()
            ])
            .map_err(db_error)?;
        auth.execute(params![t.id, time]).map_err(db_error)?;
    }

    let aliases = file
        .aliases
        .iter()
        .zip(children)
        .filter_map(|(r, target)| target.as_ref().filter(|t| t.insert).map(|t| (r, t)))
        .map(|(r, t)| {
            let Details::Alias {
                source_account_id,
                remote_id,
            } = &r.details
            else {
                return Err("隐私地址资料无效");
            };
            let parent = *parents
                .get(source_account_id)
                .ok_or("主邮箱映射不完整，请重新预览")?;
            Ok([
                t.id.as_str().into(),
                parent.into(),
                r.service.as_str().into(),
                remote_id.as_str().into(),
                time.into(),
                time.into(),
            ])
        });
    insert_rows(
        tx,
        "INSERT INTO mail_alias(id,account_id,service,remote_id,created_at,updated_at)",
        aliases,
    )
}

#[cfg(test)]
fn apply(
    db: &mut Connection,
    data: &[u8],
    request_id: &str,
    expected: &Value,
) -> Result<Value, String> {
    apply_prepared(db, &prepare(data)?, request_id, expected)
}

pub(crate) fn apply_prepared(
    db: &mut Connection,
    input: &Prepared,
    request_id: &str,
    expected: &Value,
) -> Result<Value, String> {
    let Prepared { file, digest, .. } = input;
    if expected["digest"] != digest.as_str() || request_id.trim().is_empty() {
        return Err("文件已变更或提交标识无效，请重新预览".into());
    }
    let tx = db
        .transaction_with_behavior(TransactionBehavior::Immediate)
        .map_err(db_error)?;
    if let Some(summary) = previous(&tx, file, digest)? {
        return Ok(summary);
    }
    // The UI supplies no address IDs or write decisions. Rebuild every target
    // under the write lock, checking both revisions and per-record decisions.
    let mut checked = plan(&tx, input, false)?;
    if expected["snapshot"] != checked.snapshot {
        return Err("本地地址或配置已变化，请重新预览".into());
    }
    // 只给新地址分配随机编号，按索引顺序写入，减少大量随机页回写。
    // 已有地址及来源映射不变。先分配主邮箱编号，再据此写入它的别名。
    let mut ids: Vec<_> = checked
        .targets
        .iter()
        .flatten()
        .filter(|t| t.insert)
        .map(|_| Uuid::new_v4())
        .collect();
    ids.sort_unstable();
    for (target, key) in checked
        .targets
        .iter_mut()
        .flatten()
        .filter(|t| t.insert)
        .zip(ids)
    {
        target.id = key.to_string();
    }
    let mut summary = checked.summary;
    if let Some(index) = checked.first_account {
        let account = checked.targets[index]
            .as_ref()
            .ok_or("首个主邮箱映射异常")?;
        summary["firstAccountId"] = json!(account.id);
    }
    let batch = id();
    let time = now();
    tx.execute(
        "INSERT INTO mail_import(id,request_id,source_id,package_id,format_version,package_digest,created_at,updated_at)
         VALUES(?1,?2,?3,?4,1,?5,?6,?6)",
        params![batch, request_id, file.source_id, file.package_id, digest, time],
    ).map_err(db_error)?;
    let mut mapping = tx.prepare_cached(
            "INSERT INTO mail_import_map(source_id,source_kind,source_row_id,address_id,import_id,created_at,updated_at)
             VALUES(?1,?2,?3,?4,?5,?6,?6)
             ON CONFLICT(source_id,source_kind,source_row_id) DO NOTHING"
        ).map_err(db_error)?;
    write_targets(&tx, input, &checked.targets, time)?;
    for (r, target) in file.rows().zip(&checked.targets) {
        let Some(target) = target else {
            continue;
        };
        // Never redirect an older mapping, even when reusing a local address.
        mapping
            .execute(params![
                file.source_id,
                r.kind(),
                r.source_row_id,
                target.id,
                batch,
                time
            ])
            .map_err(db_error)?;
    }
    drop(mapping);
    tx.execute(
        "UPDATE mail_import SET summary_json=?1 WHERE id=?2",
        params![summary.to_string(), batch],
    )
    .map_err(db_error)?;
    tx.commit().map_err(db_error)?;
    Ok(summary)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn database() -> Connection {
        let mut db = Connection::open_in_memory().unwrap();
        storage::init(&mut db, false).unwrap();
        db
    }

    fn example() -> Value {
        let account = id();
        json!({
            "formatVersion":1, "sourceId":id(), "packageId":id(), "exportedAt":1767225600000_i64,
            "accounts":[{
                "sourceRowId":account,"email":"Primary+X@example.test","label":"示例主邮箱",
                "service":"DUCK","serviceLogin":"CaseSensitive","region":"","imapHost":"imap.qq.com",
                "imapPort":993,"imapLogin":"LoginCase","folder":"INBOX","tlsEnabled":true,
                "state":"ACTIVE","deletedAt":0
            }],
            "aliases":[{
                "sourceRowId":id(),"sourceAccountId":account,"email":"private-a@duck.com",
                "label":"别名 A","service":"DUCK","remoteId":"remote-a","state":"DISABLED","deletedAt":0
            }]
        })
    }

    fn count(db: &Connection, table: &str) -> i64 {
        db.query_row(&format!("SELECT COUNT(*) FROM {table}"), [], |r| r.get(0))
            .unwrap()
    }

    fn commit(db: &mut Connection, file: &Value) -> Value {
        let data = serde_json::to_vec(file).unwrap();
        let expected = preview(db, &data).unwrap();
        apply(db, &data, &id(), &expected).unwrap()
    }

    fn cloud_file() -> Value {
        let mut file = example();
        file["accounts"][0]["service"] = json!("ICLOUD");
        file["accounts"][0]["imapHost"] = json!("imap.mail.me.com");
        file["accounts"][0]["imapLogin"] = json!("Inbox@iCloud.com");
        file["aliases"][0]["service"] = json!("ICLOUD");
        file["aliases"][0]["email"] = json!("child@icloud.com");
        file
    }

    #[test]
    fn import_distinguishes_same_address_across_services_in_either_order() {
        for reverse in [false, true] {
            let mut db = database();
            let mut file = example();
            let cloud = cloud_file();
            file["accounts"][0]["state"] = json!("DISABLED");
            file["accounts"][0]["email"] = json!(" PRIMARY+X@example.test ");
            file["accounts"]
                .as_array_mut()
                .unwrap()
                .push(cloud["accounts"][0].clone());
            file["aliases"]
                .as_array_mut()
                .unwrap()
                .push(cloud["aliases"][0].clone());
            if reverse {
                file["accounts"].as_array_mut().unwrap().reverse();
            }
            let data = serde_json::to_vec(&file).unwrap();
            let before = preview(&db, &data).unwrap();
            assert_eq!(before["added"], 4);
            assert_eq!(before["firstEmail"], cloud["accounts"][0]["email"]);
            assert_eq!(before["rows"][usize::from(!reverse)]["service"], "ICLOUD");
            let summary = apply(&mut db, &data, &id(), &before).unwrap();
            let added: String = db
                .query_row(
                    "SELECT a.id FROM mail_account a JOIN mail_alias b ON b.account_id=a.id
                 WHERE a.service='ICLOUD' AND b.remote_id='remote-a'",
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            assert_eq!(summary["firstAccountId"], added);
            assert_eq!(
                count(&db, "mail_address WHERE email_key='primary+x@example.test'"),
                2
            );
            file["packageId"] = json!(id());
            let repeated = commit(&mut db, &file);
            assert_eq!(repeated["duplicates"], 4);
            assert!(repeated.get("firstAccountId").is_none());
            assert_eq!(count(&db, "mail_import_map"), 4);

            // 同名子地址会使所有关联主卡都产生冲突，不能由包内排序决定归属。
            file["aliases"][0]["email"] = json!("primary+x@example.test");
            let empty = database();
            let p = preview(&empty, &serde_json::to_vec(&file).unwrap()).unwrap();
            assert_eq!(p["conflicts"], 4);
        }
    }

    #[test]
    fn import_does_not_reuse_163_for_icloud_or_claim_its_direct_address() {
        for (login, expected) in [("Inbox@icloud.com", "NORMAL"), (" DEMO@163.com ", "REVIEW")] {
            let mut db = database();
            let mut file = cloud_file();
            file["accounts"][0]["email"] = json!("Demo@163.com");
            file["accounts"][0]["imapLogin"] = json!(login);
            let data = serde_json::to_vec(&file).unwrap();
            let empty = preview(&db, &data).unwrap();
            let tx = db.transaction().unwrap();
            let account = serde_json::from_value(
                json!({"service": storage::NETEASE, "email":"demo@163.com"}),
            )
            .unwrap();
            let owner = storage::NewAccount::later(&tx, &account).unwrap();
            tx.commit().unwrap();
            let before = preview(&db, &data).unwrap();
            assert_eq!(before["added"], 2);
            if expected == "REVIEW" {
                assert!(before["rows"][0]["message"]
                    .as_str()
                    .unwrap()
                    .contains("待配置"));
                assert!(apply(&mut db, &data, &id(), &empty)
                    .unwrap_err()
                    .contains("重新预览"));
                db.execute(
                    "UPDATE mail_address SET revision=revision+1 WHERE id=?",
                    [&owner],
                )
                .unwrap();
                assert!(apply(&mut db, &data, &id(), &before)
                    .unwrap_err()
                    .contains("重新预览"));
            }
            let summary = commit(&mut db, &file);
            let cloud_id = summary["firstAccountId"].as_str().unwrap();
            assert_ne!(cloud_id, owner);
            let saved: (String, String) = db.query_row(
                "SELECT imap_login,imap_login_state FROM mail_account WHERE service='ICLOUD' AND id=?",
                [cloud_id], |r| Ok((r.get(0)?, r.get(1)?))
            ).unwrap();
            assert_eq!(saved, (login.to_owned(), expected.to_owned()));
            assert_eq!(count(&db, "mail_cursor"), 0);
            assert!(storage::ImapLogins::load(&db)
                .unwrap()
                .icloud_owner("demo@163.com", "")
                .is_none());
            let replay = preview(&db, &data).unwrap();
            assert_eq!(replay["alreadyImported"], true);
            assert!(replay.get("firstAccountId").is_none());
            file["packageId"] = json!(id());
            assert_eq!(commit(&mut db, &file)["duplicates"], 2);
            assert_eq!(count(&db, "mail_import_map"), 2);
        }
    }

    #[test]
    fn ordinary_aliases_and_main_addresses_remain_mutually_exclusive() {
        let mut db = database();
        commit(&mut db, &example());
        let mut file = cloud_file();
        file["accounts"][0]["email"] = json!("Private-A@duck.com");
        assert_eq!(commit(&mut db, &file)["conflicts"], 2);
        file["packageId"] = json!(id());
        file["accounts"][0]["email"] = json!("another@example.test");
        file["aliases"][0]["email"] = json!("PRIMARY+x@example.test");
        let result = commit(&mut db, &file);
        assert_eq!(result["conflicts"], 1);
        assert_eq!(result["added"], 1);
        assert_eq!(count(&db, "mail_address WHERE kind='ALIAS'"), 1);
    }

    #[test]
    fn icloud_direct_import_conflicts_on_both_sides_even_in_empty_library() {
        let mut db = database();
        let mut file = cloud_file();
        file["aliases"][0]["email"] = json!(" INBOX@icloud.com ");
        let data = serde_json::to_vec(&file).unwrap();
        let plan = preview(&db, &data).unwrap();
        assert_eq!(plan["conflicts"], 2);
        assert_eq!(apply(&mut db, &data, &id(), &plan).unwrap()["added"], 0);
        assert_eq!(count(&db, "mail_import_map"), 0);
        for field in ["email", "imapLogin"] {
            let mut file = cloud_file();
            let mut other = example()["accounts"][0].clone();
            other["serviceLogin"] = json!("");
            other["email"] = json!("other@qq.com");
            other[field] = json!("INBOX@icloud.com");
            file["accounts"].as_array_mut().unwrap().push(other);
            assert_eq!(commit(&mut db, &file)["conflicts"], 3);
        }
        assert_eq!(count(&db, "mail_address"), 0);
        let mut same = cloud_file();
        same["accounts"][0]["email"] = json!("inbox@icloud.com");
        assert_eq!(commit(&mut db, &same)["added"], 2);
        assert_eq!(
            count(&db, "mail_account WHERE imap_login_state='LEGACY'"),
            1
        );
        assert_eq!(
            count(&db, "mail_alias WHERE id=account_id AND remote_id=''"),
            1
        );
    }

    #[test]
    fn icloud_direct_import_revalidates_logins_and_never_redirects_source_ids() {
        let mut db = database();
        let mut incoming = cloud_file();
        incoming["accounts"][0]["email"] = json!("other@icloud.com");
        incoming["accounts"][0]["imapLogin"] = json!("another@icloud.com");
        incoming["accounts"][0]["serviceLogin"] = json!("");
        incoming["aliases"][0]["remoteId"] = json!("");
        incoming["aliases"][0]["email"] = json!("inbox@icloud.com");
        let data = serde_json::to_vec(&incoming).unwrap();
        let before = preview(&db, &data).unwrap();
        assert_eq!(before["added"], 2);
        let mut file = cloud_file();
        let first = commit(&mut db, &file);
        assert_eq!(
            (first["accounts"].as_u64(), first["aliases"].as_u64()),
            (Some(1), Some(1))
        );
        assert_eq!(count(&db, "mail_alias"), 2);
        assert_eq!(count(&db, "mail_import_map"), 2);
        assert!(apply(&mut db, &data, &id(), &before)
            .unwrap_err()
            .contains("重新预览"));
        let after = preview(&db, &data).unwrap();
        assert_eq!(after["conflicts"], 1);
        assert_eq!(after["rows"][1]["localAccount"], "Primary+X@example.test");
        file["packageId"] = json!(id());
        assert_eq!(commit(&mut db, &file)["duplicates"], 2);
        file["packageId"] = json!(id());
        file["accounts"][0]["email"] = json!("inbox@icloud.com");
        assert_eq!(commit(&mut db, &file)["conflicts"], 2);
        assert_eq!(count(&db, "mail_import_map"), 2);
        for login in [
            "inbox@icloud.com",
            "CHILD@icloud.com",
            "primary+x@example.test",
        ] {
            incoming["packageId"] = json!(id());
            incoming["accounts"][0]["imapLogin"] = json!(login);
            incoming["aliases"] = json!([]);
            assert_eq!(commit(&mut db, &incoming)["conflicts"], 1, "{login}");
        }
        assert_eq!(count(&db, "mail_account"), 1);
    }

    #[test]
    fn large_import_keeps_committed_views_readable_and_timer_polls_non_blocking() {
        use crate::tests::{call, ready, setup};
        let (_dir, m, owner, alias) = setup();
        ready(&m, &owner, "SERVICE");
        call(
            &m,
            json!({"action":"saveSchedule","accountId":owner,"cron":"0 */5 * * * *",
            "zone":"Asia/Shanghai","enabled":true,"count":1,"revision":0}),
        );
        m.db()
            .unwrap()
            .execute("UPDATE mail_schedule SET next_due_at=?", [now() - 60_000])
            .unwrap();
        let input = prepare(&crate::perf_tests::import_fixture(2000)).unwrap();
        let reader = m.import_reader(&input).unwrap();
        let mut writer = m.db().unwrap();
        let previous = call_on(&reader, &alias);
        let tx = writer.transaction().unwrap();
        tx.execute(
            "UPDATE mail_address SET label='uncommitted' WHERE id=?",
            [&alias],
        )
        .unwrap();
        let lease = m.serve_import_reads(Some(reader)).unwrap();
        assert!(m.tick().is_ok());
        let snapshot = call(&m, json!({"action":"snapshot"}));
        assert_eq!(snapshot["aliases"][0]["label"], previous);
        assert_eq!(snapshot["jobs"], json!([]));
        tx.rollback().unwrap();
        drop(lease);
        drop(writer);
        assert!(m.import_reads.lock().unwrap().is_none());
        assert_eq!(call_on(&m.db().unwrap(), &alias), previous);
        m.tick().unwrap();
        m.tick().unwrap();
        let jobs = crate::jobs::history(&m.db().unwrap()).unwrap();
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0]["state"], "SKIPPED");
        fn call_on(db: &Connection, alias: &str) -> String {
            db.query_row("SELECT label FROM mail_address WHERE id=?", [alias], |r| {
                r.get(0)
            })
            .unwrap()
        }
    }

    #[test]
    fn scheduled_job_before_apply_keeps_both_active_states_safe() {
        use crate::tests::{call, setup, NoFiles};
        for state in ["RUNNING", "QUEUED"] {
            let (_dir, m, owner, _) = setup();
            let fixture = crate::perf_tests::ImportFixture(std::cell::RefCell::new(Some(
                crate::perf_tests::import_fixture(1024),
            )));
            let preview = m
                .handle(json!({"action":"importPreview"}), &fixture)
                .unwrap();
            m.db().unwrap().execute(
                "INSERT INTO mail_job(id,account_id,kind,origin,request_id,state,scheduled_at,created_at,updated_at)
                 VALUES('other',?1,'CREATE_ALIAS','SCHEDULE','timer:fixture',?2,1,1,1)",
                params![owner,state]).unwrap();
            let reply = m.handle(
                json!({"action":"importApply","requestId":id(),"previewId":preview["previewId"]}),
                &NoFiles,
            );
            assert!(reply.is_err(), "{state} must prevent concurrent import");
            assert_eq!(count(&m.db().unwrap(), "mail_import"), 0);
            assert!(m.import_reads.lock().unwrap().is_none());
            let data = call(&m, json!({"action":"snapshot"}));
            assert_eq!(data["jobs"][0]["state"], state);
            assert_eq!(data["aliases"].as_array().unwrap().len(), 2);
            assert_eq!(
                data["aliases"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter(|r| r["direct"] == true)
                    .count(),
                1
            );
        }
    }

    #[test]
    fn import_failure_releases_reader_and_retry_preserves_sorted_parent_ids() {
        use crate::tests::{call, setup, NoFiles};
        let (_dir, m, _, _) = setup();
        let mut file = example();
        let mut parent = file["accounts"][0].clone();
        parent["sourceRowId"] = json!(id());
        parent["email"] = json!("second@qq.com");
        parent["serviceLogin"] = json!("second");
        file["accounts"].as_array_mut().unwrap().push(parent);
        for i in 1..1100 {
            let mut child = file["aliases"][0].clone();
            child["sourceRowId"] = json!(id());
            child["sourceAccountId"] = file["accounts"][i % 2]["sourceRowId"].clone();
            child["email"] = json!(format!("item{i}@duck.com"));
            child["remoteId"] = json!(format!("key-{i}"));
            file["aliases"].as_array_mut().unwrap().push(child);
        }
        let attempt = || {
            let pick = crate::perf_tests::ImportFixture(std::cell::RefCell::new(Some(
                serde_json::to_vec(&file).unwrap(),
            )));
            let preview = m.handle(json!({"action":"importPreview"}), &pick).unwrap();
            assert_eq!(preview["added"], 1102);
            m.handle(
                json!({"action":"importApply","requestId":id(),"previewId":preview["previewId"]}),
                &NoFiles,
            )
        };
        m.db().unwrap().execute_batch(
            "CREATE TRIGGER reject_last BEFORE INSERT ON mail_alias WHEN NEW.remote_id='key-1099'
             BEGIN SELECT RAISE(ABORT,'test'); END;"
        ).unwrap();
        assert!(attempt().is_err());
        assert!(m.import_reads.lock().unwrap().is_none());
        assert_eq!(
            call(&m, json!({"action":"snapshot"}))["aliases"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
        assert_eq!(count(&m.db().unwrap(), "mail_import_map"), 0);
        m.db()
            .unwrap()
            .execute_batch("DROP TRIGGER reject_last")
            .unwrap();
        assert_eq!(attempt().unwrap()["added"], 1102);
        let db = m.db().unwrap();
        assert_eq!(count(&db, "mail_import_map"), 1102);
        assert_eq!(count(&db,"mail_alias b JOIN mail_account a ON a.id=b.account_id
            WHERE b.remote_id LIKE 'key-%' AND (CAST(substr(b.remote_id,5) AS INTEGER)%2=1)<>(a.service_login='second')"),0);
        assert!(!db
            .prepare("PRAGMA foreign_key_check")
            .unwrap()
            .exists([])
            .unwrap());
    }

    #[test]
    fn empty_preview_skips_lookups_but_rechecks_local_changes_before_apply() {
        let mut db = database();
        let mut file = example();
        let duplicate = file["aliases"][0].clone();
        file["aliases"].as_array_mut().unwrap().push(duplicate);
        let data = serde_json::to_vec(&file).unwrap();
        let first = preview(&db, &data).unwrap();
        assert_eq!(first["added"], 1);
        assert_eq!(first["conflicts"], 2);
        let lookups = |db: &Connection| {
            db.prepare_cached(LOOKUP_SQL)
                .unwrap()
                .get_status(rusqlite::StatementStatus::Run)
        };
        assert_eq!(lookups(&db), 0);
        let mut removed = example();
        removed["accounts"][0]["email"] = json!("other@example.test");
        removed["accounts"][0]["serviceLogin"] = json!("");
        removed["accounts"][0]["deletedAt"] = json!(1);
        removed["aliases"] = json!([]);
        assert_eq!(commit(&mut db, &removed)["added"], 1);
        assert_eq!(preview(&db, &data).unwrap(), first);
        assert!(lookups(&db) > 0);
        db.execute(
            "UPDATE mail_address SET email='primary+x@example.test',email_key='primary+x@example.test'",
            [],
        )
        .unwrap();
        assert!(apply(&mut db, &data, &id(), &first).is_err());
        assert_eq!(count(&db, "mail_address"), 1);
        assert_eq!(count(&db, "mail_import"), 1);
    }

    #[test]
    fn a_slow_file_selection_cannot_replace_a_later_preview() {
        use crate::tests::{setup, NoFiles};
        use std::cell::RefCell;
        struct Picker<F>(F);
        impl<F: Fn() -> Value> crate::Files for Picker<F> {
            fn pick(&self) -> Result<Option<Vec<u8>>, String> {
                Ok(Some(serde_json::to_vec(&(self.0)()).unwrap()))
            }
            fn save(&self, _: &str, _: &[u8]) -> Result<bool, String> {
                panic!("unexpected save")
            }
        }
        let (_d, m, _, _) = setup();
        let newer = RefCell::new(Value::Null);
        let request = json!({"action":"importPreview"});
        // While A is waiting for its file, B finishes. Then A returns.
        let slow = Picker(|| {
            *newer.borrow_mut() = m.handle(request.clone(), &Picker(example)).unwrap();
            example()
        });
        let result = m.handle(request.clone(), &slow);
        let page = m.handle(
            json!({"action":"importPage","previewId":newer.borrow()["previewId"],
            "filter":"NEW","offset":0}),
            &NoFiles,
        );
        assert_eq!(page.unwrap().as_array().unwrap().len(), 2);
        assert!(result.is_err());
    }

    #[test]
    fn preview_pages_cancel_and_apply_are_scoped_to_the_selected_package() {
        use crate::tests::{call, setup, NoFiles};
        struct Pick(Vec<u8>);
        impl crate::Files for Pick {
            fn pick(&self) -> Result<Option<Vec<u8>>, String> {
                Ok(Some(self.0.clone()))
            }
            fn save(&self, _: &str, _: &[u8]) -> Result<bool, String> {
                panic!("unexpected save")
            }
        }
        let (_d, m, _, _) = setup();
        let mut data = example();
        let mut invalid = data["accounts"][0].clone();
        invalid["email"] = json!("invalid");
        invalid["serviceLogin"] = json!("");
        invalid["sourceRowId"] = json!("invalid");
        data["accounts"]
            .as_array_mut()
            .unwrap()
            .splice(..0, vec![invalid; 51]);
        let file = Pick(serde_json::to_vec(&data).unwrap());
        let preview = || m.handle(json!({"action":"importPreview"}), &file).unwrap();
        let a = preview();
        let b = preview();
        assert_eq!(b["rowCount"], 53);
        assert_eq!(b["rows"].as_array().unwrap().len(), 50);
        assert_eq!(b["firstEmail"], "Primary+X@example.test");
        assert_eq!(b["added"], 2);
        let cancel = |p: &Value| {
            call(
                &m,
                json!({"action":"importCancel","previewId":p["previewId"]}),
            )
        };
        let apply = |p: &Value| {
            m.handle(
                json!({"action":"importApply","previewId":p["previewId"],"requestId":id()}),
                &NoFiles,
            )
        };
        cancel(&a);
        assert!(apply(&a).is_err());
        let rows = call(
            &m,
            json!({"action":"importPage","previewId":b["previewId"],"filter":"NEW","offset":1}),
        );
        assert_eq!(rows.as_array().unwrap().len(), 1);
        assert_eq!(rows[0]["account"], b["firstEmail"]);
        cancel(&b);
        assert!(m.preview.lock().unwrap().current.is_none());
        assert!(apply(&b).is_err());
        let c = preview();
        assert_eq!(apply(&c).unwrap()["added"], 2);
        assert!(apply(&c).is_err());
        assert_eq!(preview()["alreadyImported"], true);
    }
    #[test]
    fn import_is_local_preserves_status_and_replays_saved_summary() {
        let mut db = database();
        let file = example();
        let data = serde_json::to_vec(&file).unwrap();
        let before = preview(&db, &data).unwrap();
        assert_eq!(before["added"], 2);
        assert_eq!(before["pendingAuth"], 1);
        assert_eq!(count(&db, "mail_address"), 0);
        let summary = apply(&mut db, &data, &id(), &before).unwrap();
        assert_eq!(summary, apply(&mut db, &data, &id(), &before).unwrap());
        assert_eq!(preview(&db, &data).unwrap()["alreadyImported"], true);
        for (table, expected) in [
            ("mail_address", 2),
            ("mail_account", 1),
            ("mail_alias", 2),
            ("mail_auth", 2),
            ("mail_import", 1),
            ("mail_import_map", 2),
            ("mail_message", 0),
            ("mail_content", 0),
            ("mail_cursor", 0),
            ("mail_job", 0),
            ("mail_schedule", 0),
        ] {
            assert_eq!(count(&db, table), expected, "{table}");
        }
        assert_eq!(
            count(
                &db,
                "mail_auth WHERE status='PENDING' AND length(protected_value)=0"
            ),
            2
        );
        assert_eq!(
            count(&db, "mail_address WHERE kind='ALIAS' AND state='DISABLED'"),
            1
        );
        assert_eq!(count(&db,"mail_address WHERE email_key='primary+x@example.test' AND email='Primary+X@example.test'"),1);
        assert_eq!(
            count(
                &db,
                "mail_account WHERE imap_login='LoginCase' AND service_login='CaseSensitive'"
            ),
            1
        );
        assert_eq!(
            count(&db, "mail_import_map WHERE address_id=source_row_id"),
            0
        );
        let mut changed = data.clone();
        changed.push(b' ');
        assert!(preview(&db, &changed).unwrap_err().contains("原始资料包"));
        assert!(apply(&mut db, &changed, &id(), &before).is_err());
        assert_eq!(count(&db, "mail_import"), 1);
        assert_eq!(preview(&db, &data).unwrap()["alreadyImported"], true);
    }

    #[test]
    fn reject_unknown_fields_and_bad_envelopes_without_echoing_values() {
        let db = database();
        for path in ["", "/accounts/0", "/aliases/0"] {
            let mut file = example();
            file.pointer_mut(path).unwrap()["extra"] = json!("do-not-echo");
            let err = preview(&db, &serde_json::to_vec(&file).unwrap()).unwrap_err();
            assert!(err.contains("版本 1") && err.contains("JSON"));
            assert!(!err.contains("do-not-echo"));
        }
        let mut file = example();
        file["formatVersion"] = json!(2);
        let err = preview(&db, &serde_json::to_vec(&file).unwrap()).unwrap_err();
        assert!(err.contains("版本 1") && err.contains("JSON"));
        assert!(preview(&db, &[0xff]).unwrap_err().contains("版本 1"));
        file["formatVersion"] = json!(1);
        file["accounts"][0]["remoteId"] = json!("wrong-kind");
        assert!(preview(&db, &serde_json::to_vec(&file).unwrap()).is_err());
        assert_eq!(count(&db, "mail_import"), 0);
        assert_eq!(count(&db, "mail_address"), 0);
    }

    #[test]
    fn never_restore_deleted_addresses_or_enable_unsafe_transport() {
        let mut db = database();
        let mut file = example();
        file["accounts"][0]["tlsEnabled"] = json!(false);
        file["accounts"][0]["imapPort"] = json!(143);
        file["accounts"][0]["deletedAt"] = json!(1767225600000_i64);
        file["accounts"][0]["state"] = json!("DISABLED");
        file["aliases"][0]["deletedAt"] = json!(1767225599000_i64);
        assert_eq!(commit(&mut db, &file)["added"], 2);
        assert_eq!(
            count(&db, "mail_account WHERE tls_enabled=0 AND imap_port=143"),
            1
        );
        file["packageId"] = json!(id());
        file["accounts"][0]["deletedAt"] = json!(0);
        file["aliases"][0]["deletedAt"] = json!(0);
        assert_eq!(commit(&mut db, &file)["conflicts"], 2);
        assert_eq!(
            count(&db, "mail_address WHERE state='DISABLED' AND deleted_at>0"),
            2
        );
    }

    #[test]
    fn invalid_host_ambiguous_addresses_and_missing_parents_cannot_attach() {
        let db = database();
        let inspect = |f: &Value| preview(&db, &serde_json::to_vec(f).unwrap()).unwrap();
        let mut file = example();
        file["accounts"][0]["imapHost"] = json!("imap.qq.com.example.test");
        assert_eq!(inspect(&file)["invalid"], 1);
        assert_eq!(inspect(&file)["conflicts"], 1);
        file["accounts"][0]["imapHost"] = json!("imap.qq.com");
        file["aliases"][0]["email"] = json!(" PRIMARY+X@example.test ");
        assert_eq!(inspect(&file)["conflicts"], 2);
        file["aliases"][0]["email"] = json!("different@duck.com");
        file["aliases"][0]["sourceAccountId"] = json!(id());
        assert_eq!(inspect(&file)["invalid"], 1);
        let mut file = example();
        let mut other = file["aliases"][0].clone();
        other["sourceRowId"] = json!(id());
        other["email"] = json!("another@duck.com");
        file["aliases"].as_array_mut().unwrap().push(other);
        assert_eq!(inspect(&file)["conflicts"], 2);
    }

    #[test]
    fn new_export_reuses_matches_keeps_auth_and_rejects_reparenting() {
        let mut db = database();
        let mut file = example();
        commit(&mut db, &file);
        db.execute(
            "UPDATE mail_auth SET protected_value=X'01',status='READY'",
            [],
        )
        .unwrap();
        file["packageId"] = json!(id());
        assert_eq!(commit(&mut db, &file)["duplicates"], 2);
        assert_eq!(count(&db, "mail_auth WHERE status='READY'"), 2);
        assert_eq!(count(&db, "mail_import_map"), 2);
        let mut other = file["accounts"][0].clone();
        other["sourceRowId"] = json!(id());
        other["email"] = json!("other@example.test");
        other["serviceLogin"] = json!("other");
        file["aliases"][0]["sourceAccountId"] = other["sourceRowId"].clone();
        file["accounts"].as_array_mut().unwrap().push(other);
        file["packageId"] = json!(id());
        let summary = commit(&mut db, &file);
        assert_eq!(summary["conflicts"], 1);
        assert_eq!(summary["added"], 1);
        assert_eq!(count(&db,"mail_alias b JOIN mail_account a ON b.account_id=a.id WHERE a.service_login='CaseSensitive' AND b.id<>b.account_id"),1);
        file["packageId"] = json!(id());
        file["aliases"][0]["email"] = json!("renamed@duck.com");
        file["aliases"][0]["remoteId"] = json!("new-remote");
        assert_eq!(commit(&mut db, &file)["conflicts"], 1);
        assert_eq!(count(&db, "mail_alias WHERE id<>account_id"), 1);
    }

    #[test]
    fn multi_batch_import_preserves_ids_and_rolls_back_on_the_last_alias() {
        let mut db = database();
        let data = crate::perf_tests::import_fixture(130);
        let expected = preview(&db, &data).unwrap();
        assert_eq!(expected["added"], 130);
        db.execute_batch(
            "CREATE TEMP TRIGGER fail_last BEFORE INSERT ON mail_alias
            WHEN (SELECT email FROM mail_address WHERE id=NEW.id)='user129@duck.com'
            BEGIN SELECT RAISE(ABORT,'stop'); END;",
        )
        .unwrap();
        assert!(apply(&mut db, &data, &id(), &expected).is_err());
        for table in [
            "mail_address",
            "mail_account",
            "mail_alias",
            "mail_auth",
            "mail_import_map",
            "mail_import",
        ] {
            assert_eq!(count(&db, table), 0);
        }
        db.execute_batch("DROP TRIGGER fail_last").unwrap();
        let result = apply(&mut db, &data, &id(), &expected).unwrap();
        assert_eq!(result["added"], 130);
        assert_eq!(count(&db, "mail_import_map"), 130);
        let owner = result["firstAccountId"].as_str().unwrap();
        assert_eq!(
            db.query_row(
                "SELECT count(*) FROM mail_alias WHERE account_id=? AND id<>account_id",
                [owner],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
            129
        );
        assert!(!db
            .prepare("PRAGMA foreign_key_check")
            .unwrap()
            .exists([])
            .unwrap());
    }

    #[test]
    fn revision_changes_and_sql_failures_leave_no_partial_batch() {
        let mut db = database();
        let mut file = example();
        let data = serde_json::to_vec(&file).unwrap();
        let before = preview(&db, &data).unwrap();
        db.execute_batch("CREATE TRIGGER refuse BEFORE INSERT ON mail_alias BEGIN SELECT RAISE(ABORT,'test'); END;").unwrap();
        assert!(apply(&mut db, &data, &id(), &before).is_err());
        for table in [
            "mail_address",
            "mail_auth",
            "mail_import",
            "mail_import_map",
        ] {
            assert_eq!(count(&db, table), 0);
        }
        db.execute_batch("DROP TRIGGER refuse").unwrap();
        commit(&mut db, &file);
        file["packageId"] = json!(id());
        let data = serde_json::to_vec(&file).unwrap();
        let before = preview(&db, &data).unwrap();
        db.execute(
            "UPDATE mail_address SET revision=revision+1 WHERE kind='ACCOUNT'",
            [],
        )
        .unwrap();
        assert!(apply(&mut db, &data, &id(), &before).is_err());
        assert_eq!(count(&db, "mail_import"), 1);
    }

    #[test]
    fn compact_preview_and_mixed_icloud_batch_only_insert_eligible_addresses() {
        let mut db = database();
        let mut file = example();
        let main = &mut file["accounts"][0];
        main["service"] = json!("ICLOUD");
        main["imapHost"] = json!("IMAP.MAIL.ME.COM");
        main["region"] = json!("CN");
        let mut apple = file["aliases"][0].clone();
        apple["sourceRowId"] = json!(id());
        apple["email"] = json!("private-b@icloud.com");
        apple["service"] = json!("ICLOUD");
        apple["remoteId"] = json!("apple-id");
        let mut invalid = apple.clone();
        invalid["sourceRowId"] = json!(id());
        invalid["remoteId"] = json!("");
        invalid["email"] = json!("invalid");
        file["aliases"]
            .as_array_mut()
            .unwrap()
            .extend([apple, invalid]);
        let data = serde_json::to_vec(&file).unwrap();
        let preview = preview(&db, &data).unwrap();
        let guard = json!({"digest":preview["digest"], "snapshot":preview["snapshot"]});
        let result = apply(&mut db, &data, &id(), &guard).unwrap();
        assert_eq!(result["added"], 2);
        assert_eq!(result["conflicts"], 1);
        assert_eq!(result["invalid"], 1);
        assert_eq!(count(&db,"mail_account WHERE service='ICLOUD' AND region='CN' AND imap_host='imap.mail.me.com'"),1);
        assert_eq!(
            count(
                &db,
                "mail_alias WHERE service='ICLOUD' AND remote_id='apple-id'"
            ),
            1
        );
        assert_eq!(count(&db, "mail_import_map"), 2);
    }

    #[test]
    fn new_alias_may_reuse_exact_parent_only_and_never_steal_a_remote_id() {
        let mut db = database();
        let mut file = example();
        commit(&mut db, &file);
        file["packageId"] = json!(id());
        file["aliases"][0]["sourceRowId"] = json!(id());
        file["aliases"][0]["email"] = json!("other@duck.com");
        let summary = commit(&mut db, &file);
        assert_eq!(summary["conflicts"], 1);
        assert_eq!(summary["duplicates"], 1);
        file["packageId"] = json!(id());
        file["aliases"][0]["remoteId"] = json!("new-remote");
        let summary = commit(&mut db, &file);
        assert_eq!(summary["added"], 1);
        assert_eq!(summary["pendingAuth"], 0);
        assert_eq!(count(&db, "mail_alias WHERE id<>account_id"), 2);
        assert_eq!(count(&db, "mail_auth"), 2);
        file["packageId"] = json!(id());
        file["accounts"][0]["label"] = json!("改名");
        assert_eq!(commit(&mut db, &file)["conflicts"], 2);
        assert_eq!(count(&db, "mail_address WHERE label='改名'"), 0);
    }
}
