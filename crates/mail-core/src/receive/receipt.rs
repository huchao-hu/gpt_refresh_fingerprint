//! 归档定位取当前可见的主记录，不能用历史摘要推断邮件归属。
mod positions;

use crate::{storage, Result};
use positions::Positions;
use rusqlite::{named_params, params, Connection, OptionalExtension};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    collections::HashSet,
    sync::{LazyLock, Mutex, MutexGuard},
};

const PAGE_SIZE: u32 = 50;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ReceiptQuery {
    job_id: String,
    #[serde(default)]
    filters: ReceiptFilters,
    #[serde(default)]
    include_first_page: bool,
    #[serde(default)]
    query: String,
    #[serde(default)]
    offset: u32,
    limit: Option<u32>,
}

// 房卡与地址的唯一匹配由前端已有索引决定。只在筛选匹配状态时传入地址 ID，
// 不传房卡资料和邮箱，也不把当前转发关系当作当时的收件主邮箱。
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AccountMatch {
    linked: bool,
    ids: HashSet<String>,
    // 仅当页面已经看到整批地址且传本批交集更小时提供，最多一页。
    known: Option<HashSet<String>>,
}

impl AccountMatch {
    fn no_links(&self) -> bool {
        // 局部交集为空时仍要核对 known，不能跳过范围校验。
        self.ids.is_empty() && self.known.is_none()
    }
}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields, rename_all = "camelCase")]
struct ReceiptFilters {
    service: String,
    status: String,
    #[serde(rename = "match")]
    account: Option<AccountMatch>,
    page_key: Option<String>,
}

impl ReceiptFilters {
    fn active(&self) -> bool {
        !self.service.is_empty() || !self.status.is_empty() || self.account.is_some()
    }

    fn prepare(&mut self, term: &str) -> Result<()> {
        let known = self.account.as_ref().and_then(|a| a.known.as_ref());
        if !matches!(
            self.service.as_str(),
            "" | "QQ" | "DUCK" | "ICLOUD" | "NETEASE163"
        ) || !matches!(self.status.as_str(), "" | "ACTIVE" | "DISABLED")
            || known.is_some_and(|ids| ids.len() > PAGE_SIZE as usize)
            || (self.page_key.is_some() && (!term.is_empty() || self.active()))
        {
            return Err("本次归档的筛选条件无效".into());
        }
        // 完整集合为空时，未匹配与不限制匹配状态等价。
        if self
            .account
            .as_ref()
            .is_some_and(|a| !a.linked && a.no_links())
        {
            self.account = None;
        }
        Ok(())
    }

    fn projection_threshold(&self, limit: u32) -> u32 {
        // 匹配集合大于一页时，只要可能跨页就复用结果，避免重复传输整份 ID。
        if self
            .account
            .as_ref()
            .is_some_and(|a| a.ids.len() > limit as usize)
        {
            limit
        } else {
            256
        }
    }
}

// 只按本批次的可见主记录分组。小批量直接统计，大批量复用相同顺序的地址行号和数量。
const GROUPED: &str = "
    FROM (
        SELECT display_alias_id AS id,count(*) AS n
        FROM mail_message INDEXED BY receipt_messages
        WHERE receive_job_id=:job AND merged_into IS NULL GROUP BY display_alias_id
    ) c CROSS JOIN mail_address d ON d.id=c.id";
const VISIBLE: &str = "WHERE d.deleted_at=0 OR d.kind='ACCOUNT'
    ORDER BY d.kind='ACCOUNT',d.created_at DESC,c.id";
const MATCH: &str = "(:status='' OR d.state=:status) AND
    (:term='' OR instr(lower(d.label),:term)>0 OR
    CASE WHEN d.account_service='ICLOUD' THEN d.id IS :direct ELSE instr(d.email_key,:term)>0 END)";
// QQ 和网易 163 只匹配直收地址，由主记录判断即可。网易主邮箱下的别名属于 Duck。
const DIRECT_SERVICE: &str = "(:service='' OR d.account_service =
    CASE :service WHEN 'QQ' THEN 'DUCK' ELSE :service END)";
const SERVICE: &str = ":service=CASE WHEN d.kind='ACCOUNT'
        THEN CASE d.account_service WHEN 'DUCK' THEN 'QQ' ELSE d.account_service END
        WHEN a.service='NETEASE163' THEN 'DUCK' ELSE a.service END";
const SERVICE_JOIN: &str = "LEFT JOIN mail_alias a ON a.id=d.id AND d.kind='ALIAS'";

fn filter_sql(large: bool, alias_service: bool) -> String {
    let (join, test) = if alias_service {
        (SERVICE_JOIN, SERVICE)
    } else {
        ("", DIRECT_SERVICE)
    };
    if large {
        format!(
            "SELECT d.id,c.n,d.kind='ACCOUNT',c.rowid
            FROM temp.batch_addresses c CROSS JOIN mail_address d ON d.rowid=c.address
            {join} WHERE {MATCH} AND {test} ORDER BY c.rowid"
        )
    } else {
        // 小批次同一遍统计整批和匹配结果，不能将筛选提前到 WHERE。
        format!("SELECT d.id,c.n,d.kind='ACCOUNT',{MATCH} AND {test} {GROUPED} {join} {VISIBLE}")
    }
}
static SMALL: LazyLock<String> = LazyLock::new(|| filter_sql(false, false));
static SMALL_SERVICE: LazyLock<String> = LazyLock::new(|| filter_sql(false, true));
static SEARCH: LazyLock<String> = LazyLock::new(|| filter_sql(true, false));
static SEARCH_SERVICE: LazyLock<String> = LazyLock::new(|| filter_sql(true, true));

// 连续 rowid 是排序位置。临时表中不保存邮箱、标签、登录名或任何邮件内容。
static BUILD: LazyLock<String> = LazyLock::new(|| {
    format!(
        "CREATE TEMP TABLE batch_addresses AS SELECT d.rowid AS address,c.n {GROUPED} {VISIBLE}"
    )
});
const PAGE: &str = "
    SELECT d.id,c.n,d.kind='ACCOUNT'
    FROM temp.batch_addresses c CROSS JOIN mail_address d ON d.rowid=c.address
    WHERE c.rowid>?1 ORDER BY c.rowid LIMIT ?2";
const FILTERED_PAGE: &str = "
    SELECT d.id,c.n,d.kind='ACCOUNT'
    FROM json_each(?1) p CROSS JOIN temp.batch_addresses c ON c.rowid=p.value
    CROSS JOIN mail_address d ON d.rowid=c.address ORDER BY p.key";
const DROP: &str =
    "DROP TABLE IF EXISTS temp.batch_meta; DROP TABLE IF EXISTS temp.batch_addresses;";

fn has_projection(db: &Connection) -> rusqlite::Result<bool> {
    db.prepare_cached("SELECT 1 FROM sqlite_temp_schema WHERE name='batch_meta'")?
        .exists([])
}

struct Projection {
    available: u32,
    total: u32,
    generation: i64,
}

fn current_projection(db: &Connection, job: &str) -> rusqlite::Result<Option<Projection>> {
    // 同一读事务先定位主库任务，确保校验版本与随后按行号查询使用同一快照。
    // total_changes 覆盖本连接写入，data_version 覆盖其他窗口提交。
    // generation 同时区分临时读连接与主连接上的同一任务，禁止混用行号。
    const SQL: &str = "SELECT b.available,b.total,b.generation
        FROM main.mail_job j CROSS JOIN temp.batch_meta b ON b.job=j.id
        WHERE j.id=? AND b.writes=total_changes()
          AND b.revision=(SELECT data_version FROM pragma_data_version)";
    db.prepare_cached(SQL)?
        .query_row([job], |r| {
            Ok(Projection {
                available: r.get(0)?,
                total: r.get(1)?,
                generation: r.get(2)?,
            })
        })
        .optional()
}

fn projection(db: &Connection, job: &str) -> rusqlite::Result<Projection> {
    if has_projection(db)? {
        if let Some(hit) = current_projection(db, job)? {
            return Ok(hit);
        }
    }
    db.execute_batch(DROP)?;
    db.execute(&BUILD, [job])?;
    db.execute(
        "CREATE TEMP TABLE batch_meta AS SELECT ?1 AS job,random() AS generation,total_changes() AS writes,
        (SELECT data_version FROM pragma_data_version) AS revision,
        coalesce(sum(n),0) AS available,count(*) AS total FROM temp.batch_addresses",
        [job],
    )?;
    current_projection(db, job)?.ok_or(rusqlite::Error::QueryReturnedNoRows)
}

struct Scope {
    account: String,
    large: bool,
    direct_matches: bool,
}

// 只探测是否超过阈值，避免预先执行全批 COUNT。
// 只在实际有直收邮件且需要搜索时读取 iCloud 登录名。
const SCOPE: &str = "SELECT j.receipt_scope_version,j.account_id,
     CASE WHEN ?2<>'' AND a.service='ICLOUD' AND a.imap_login_state NOT IN ('UNSET','REVIEW')
          AND EXISTS(SELECT 1 FROM mail_message INDEXED BY receipt_messages
              WHERE receive_job_id=j.id AND display_alias_id=j.account_id AND merged_into IS NULL)
          THEN a.imap_login END,
     EXISTS(SELECT 1 FROM mail_message INDEXED BY receipt_messages
       WHERE receive_job_id=j.id AND merged_into IS NULL LIMIT 1 OFFSET ?3)
     FROM mail_job j JOIN mail_account a ON a.id=j.account_id
     WHERE j.id=?1 AND j.kind='RECEIVE' AND j.state NOT IN ('QUEUED','RUNNING')";

fn scope(db: &Connection, job: &str, term: &str, threshold: u32) -> Result<Option<Scope>> {
    let (version, account, login, large) = db
        .prepare_cached(SCOPE)?
        .query_row(params![job, term, threshold], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, Option<String>>(2)?,
                r.get::<_, bool>(3)?,
            ))
        })
        .optional()?
        .ok_or("收件任务不存在或尚未结束")?;
    if version == 0 {
        return Ok(None);
    }
    let direct_matches = match login {
        Some(login) => storage::ImapLogins::matches_direct(db, &account, &login, term)?,
        None => false,
    };
    Ok(Some(Scope {
        account,
        large,
        direct_matches,
    }))
}

fn address(row: &rusqlite::Row<'_>) -> rusqlite::Result<Value> {
    Ok(json!({
        "aliasId": row.get_ref(0)?.as_str()?,
        "count": row.get::<_, u32>(1)?,
        "direct": row.get::<_, bool>(2)?,
    }))
}

#[derive(Default)]
struct AddressPage {
    available: u32,
    batch_addresses: u32,
    matched_messages: u32,
    total: u32,
    items: Vec<Value>,
    positions: Positions,
    generation: i64,
}

fn address_page(
    db: &Connection,
    job: &str,
    term: &str,
    filters: &ReceiptFilters,
    scope: &Scope,
    offset: u32,
    limit: u32,
) -> rusqlite::Result<Option<AddressPage>> {
    let mut page = AddressPage::default();
    if scope.large {
        let batch = projection(db, job)?;
        page.available = batch.available;
        page.batch_addresses = batch.total;
        page.generation = batch.generation;
        // 完整匹配集合为空时，已匹配必定没有结果；无需再读地址或关联别名表。
        if filters.account.as_ref().is_some_and(AccountMatch::no_links) {
            return Ok(Some(page));
        }
        if term.is_empty() && !filters.active() {
            page.total = batch.total;
            page.matched_messages = batch.available;
            page.items = db
                .prepare_cached(PAGE)?
                .query_map(params![offset, limit], address)?
                .collect::<rusqlite::Result<_>>()?;
            return Ok(Some(page));
        }
    }
    // 搜索无结果、页码超界时仍返回整批封数和命中的地址数，只有本页生成 JSON。
    let alias_service = matches!(filters.service.as_str(), "DUCK" | "ICLOUD");
    let sql = match (scope.large, alias_service) {
        (false, false) => &SMALL,
        (false, true) => &SMALL_SERVICE,
        (true, false) => &SEARCH,
        (true, true) => &SEARCH_SERVICE,
    };
    let mut stmt = db.prepare_cached(sql)?;
    let direct = scope.direct_matches.then_some(&scope.account);
    let mut rows = if scope.large {
        stmt.query(named_params! {
            ":term": term, ":direct": direct, ":status": filters.status, ":service": filters.service
        })?
    } else {
        stmt.query(named_params! {
            ":job": job, ":term": term, ":direct": direct,
            ":status": filters.status, ":service": filters.service
        })?
    };
    while let Some(row) = rows.next()? {
        let count = row.get::<_, u32>(1)?;
        if !scope.large {
            page.available += count;
            page.batch_addresses += 1;
            if !row.get::<_, bool>(3)? {
                continue;
            }
        }
        if let Some(account) = &filters.account {
            let id = row.get_ref(0)?.as_str()?;
            // 重新归档可能引入其他地址。不能把未核对的地址算作“未匹配”。
            if account
                .known
                .as_ref()
                .is_some_and(|known| !known.contains(id))
            {
                return Ok(None);
            }
            if account.ids.contains(id) != account.linked {
                continue;
            }
        }
        page.total += 1;
        page.matched_messages += count;
        if scope.large && page.batch_addresses > limit {
            page.positions.push(row.get(3)?);
        }
        if page.total > offset && page.items.len() < limit as usize {
            page.items.push(address(row)?);
        }
    }
    Ok(Some(page))
}

// 仅保留最近一组跨页筛选的排序位置。不持有查询词、账号匹配集合、地址或邮件。
#[derive(Default)]
pub(crate) struct ReceiptPages {
    latest: Mutex<Option<Selection>>,
}

struct Selection {
    job: String,
    account: String,
    key: String,
    generation: i64,
    matched_messages: u32,
    positions: Positions,
}

impl ReceiptPages {
    fn selection(&self) -> MutexGuard<'_, Option<Selection>> {
        self.latest.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) fn release(&self, db: &Connection, job: &str) -> rusqlite::Result<()> {
        let mut saved = self.selection();
        if saved.as_ref().is_some_and(|s| s.job == job) {
            *saved = None;
        }
        drop(saved);
        if has_projection(db)?
            && db
                .prepare_cached("SELECT 1 FROM temp.batch_meta WHERE job=?")?
                .exists([job])?
        {
            db.execute_batch(DROP)?;
        }
        Ok(())
    }

    fn resume(
        &self,
        db: &Connection,
        job: &str,
        key: &str,
        offset: u32,
        limit: u32,
    ) -> Result<Option<(String, AddressPage)>> {
        if !has_projection(db)? {
            return Ok(None);
        }
        let Some(batch) = current_projection(db, job)? else {
            return Ok(None);
        };
        let saved = self.selection();
        let Some(s) = saved
            .as_ref()
            .filter(|s| s.job == job && s.key == key && s.generation == batch.generation)
        else {
            return Ok(None);
        };
        let positions = s.positions.page(offset, limit);
        let mut page = AddressPage {
            total: s.positions.len(),
            available: batch.available,
            batch_addresses: batch.total,
            matched_messages: s.matched_messages,
            ..Default::default()
        };
        let account = s.account.clone();
        drop(saved);
        if !positions.is_empty() {
            let rows = serde_json::to_string(&positions).map_err(|_| "无法读取归档页码")?;
            page.items = db
                .prepare_cached(FILTERED_PAGE)?
                .query_map([rows], address)?
                .collect::<rusqlite::Result<_>>()?;
        }
        Ok(Some((account, page)))
    }

    pub(crate) fn query(&self, db: &Connection, request: ReceiptQuery) -> Result<Value> {
        let ReceiptQuery {
            job_id,
            mut filters,
            query,
            offset,
            limit,
            include_first_page,
        } = request;
        if query.len() > 500 {
            return Err("搜索词过长".into());
        }
        filters.prepare(query.trim())?;
        let job = job_id.as_str();
        let limit = limit.unwrap_or(PAGE_SIZE).clamp(1, PAGE_SIZE);
        let view = db.unchecked_transaction()?;
        let (account, page, cached) = if let Some(key) = &filters.page_key {
            let Some((account, page)) = self.resume(&view, job, key, offset, limit)? else {
                // 数据或筛选已变化时必须带原条件重查，绝不回退到无筛选列表。
                return Ok(json!({"scope":"expired"}));
            };
            (account, page, true)
        } else {
            let term = query.trim().to_lowercase();
            let threshold = filters.projection_threshold(limit);
            let Some(scope) = scope(&view, job, &term, threshold)? else {
                return Ok(json!({"scope":"legacy"}));
            };
            let Some(page) = address_page(&view, job, &term, &filters, &scope, offset, limit)?
            else {
                return Ok(json!({"scope":"expired"}));
            };
            (scope.account, page, scope.large)
        };
        let mut result = json!({
            "scope": "exact", "accountId":account, "available": page.available,
            "batchAddresses":page.batch_addresses, "matchedMessages":page.matched_messages,
            "totalAddresses": page.total, "cached": cached,
        });
        if include_first_page {
            if let Some(first) = page.items.first() {
                let id = first["aliasId"].as_str().ok_or("收件地址缺少编号")?;
                // 摘要预取失败只影响右栏，保留可用地址供切换和单独重试。
                let mut list =
                    super::message_page(&view, id, Some(job), "", false, false, (0, PAGE_SIZE))
                        .unwrap_or_else(|error| json!({"error": error.to_string()}));
                list["aliasId"] = id.into();
                result["firstPage"] = list;
            }
        }
        result["items"] = Value::Array(page.items);
        view.commit()?;
        if let Some(key) = filters.page_key {
            result["pageKey"] = key.into();
        } else {
            let index = if page.positions.len() > limit {
                let key = crate::id();
                result["pageKey"] = key.clone().into();
                Some(Selection {
                    job: job_id,
                    account,
                    key,
                    generation: page.generation,
                    matched_messages: page.matched_messages,
                    positions: page.positions.compact(),
                })
            } else {
                None
            };
            *self.selection() = index;
        }
        Ok(result)
    }
}

#[test]
fn receipt_scope_search_only_scans_the_current_batch() {
    use rusqlite::StatementStatus;

    let (_dir, mailbox, _, alias) = crate::tests::setup();
    let db = mailbox.db().unwrap();
    db.execute_batch(
        "WITH RECURSIVE seq(n) AS (SELECT 1 UNION ALL SELECT n+1 FROM seq WHERE n<8192)
         INSERT INTO mail_address(id,kind,email,email_key,created_at,updated_at)
           SELECT 'other-'||n,'ALIAS',n||'@duck.com',n||'@duck.com',1,1 FROM seq;
         ANALYZE main.mail_address;
         CREATE TEMP TABLE batch_addresses AS
           SELECT rowid AS address,300 AS n FROM mail_address WHERE label='收件';",
    )
    .unwrap();
    let mut stmt = db.prepare(&SEARCH_SERVICE).unwrap();
    let rows = stmt
        .query_map(
            named_params! {":term":"duck", ":direct":None::<String>, ":status":"", ":service":"DUCK"},
            address,
        )
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["aliasId"], alias);
    // 只有一行属于本次归档，避免先遍历全部地址建立筛选表或再次排序。
    assert!(stmt.get_status(StatementStatus::VmStep) < 8192);
    assert_eq!(stmt.get_status(StatementStatus::Sort), 0);
    assert_eq!(stmt.get_status(StatementStatus::FullscanStep), 0);

    // 深页只读取本页指定的位置，不能再从第一条开始扫描。
    db.execute(
        "INSERT INTO temp.batch_addresses SELECT rowid,1 FROM mail_address
         WHERE id LIKE 'other-%' ORDER BY rowid",
        [],
    )
    .unwrap();
    let mut stmt = db.prepare(FILTERED_PAGE).unwrap();
    let rows = stmt
        .query_map(["[8011,8151,8193]"], address)
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap();
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0]["aliasId"], "other-8010");
    assert_eq!(rows[2]["aliasId"], "other-8192");
    assert!(stmt.get_status(StatementStatus::VmStep) < 1000);
    assert_eq!(stmt.get_status(StatementStatus::FullscanStep), 0);
}
