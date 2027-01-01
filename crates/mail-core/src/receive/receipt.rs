//! 归档定位取当前可见的主记录，不能用历史摘要推断邮件归属。
use crate::{storage, Result};
use rusqlite::{named_params, params, Connection, OptionalExtension};
use serde_json::{json, Value};
use std::sync::LazyLock;

// 只按本批次的可见主记录分组。小批量直接统计，大批量复用相同顺序的地址行号和数量。
const GROUPED: &str = "
    FROM (
        SELECT display_alias_id AS id,count(*) AS n
        FROM mail_message INDEXED BY receipt_messages
        WHERE receive_job_id=:job AND merged_into IS NULL GROUP BY display_alias_id
    ) c CROSS JOIN mail_address d ON d.id=c.id
    WHERE d.deleted_at=0 OR d.kind='ACCOUNT'
    ORDER BY d.kind='ACCOUNT',d.created_at DESC,c.id";
const MATCH: &str = "instr(lower(d.label),:term)>0 OR
    CASE WHEN d.account_service='ICLOUD' THEN d.id IS :direct ELSE instr(d.email_key,:term)>0 END";
static SMALL: LazyLock<String> =
    LazyLock::new(|| format!("SELECT d.id,c.n,d.kind='ACCOUNT',:term='' OR {MATCH} {GROUPED}"));

// 连续 rowid 是排序位置。临时表中不保存邮箱、标签、登录名或任何邮件内容。
static BUILD: LazyLock<String> = LazyLock::new(|| {
    format!("CREATE TEMP TABLE batch_addresses AS SELECT d.rowid AS address,c.n {GROUPED}")
});
const PAGE: &str = "
    SELECT d.id,c.n,d.kind='ACCOUNT'
    FROM temp.batch_addresses c CROSS JOIN mail_address d ON d.rowid=c.address
    WHERE c.rowid>?1 ORDER BY c.rowid LIMIT ?2";
static SEARCH: LazyLock<String> = LazyLock::new(|| {
    format!(
        "SELECT d.id,c.n,d.kind='ACCOUNT'
     FROM temp.batch_addresses c CROSS JOIN mail_address d ON d.rowid=c.address
     WHERE {MATCH} ORDER BY c.rowid"
    )
});
const DROP: &str =
    "DROP TABLE IF EXISTS temp.batch_meta; DROP TABLE IF EXISTS temp.batch_addresses;";

fn has_projection(db: &Connection) -> rusqlite::Result<bool> {
    db.prepare_cached("SELECT 1 FROM sqlite_temp_schema WHERE name='batch_meta'")?
        .exists([])
}

pub(crate) fn release(db: &Connection, job: &str) -> rusqlite::Result<()> {
    if has_projection(db)?
        && db
            .prepare_cached("SELECT 1 FROM temp.batch_meta WHERE job=?")?
            .exists([job])?
    {
        db.execute_batch(DROP)?;
    }
    Ok(())
}

fn projection(db: &Connection, job: &str) -> rusqlite::Result<(u32, u32)> {
    // total_changes 覆盖本连接写入，data_version 覆盖其他窗口提交。校验与使用在同一读事务内。
    if has_projection(db)? {
        let hit = db
            .prepare_cached(
                "SELECT available,total FROM temp.batch_meta WHERE job=? AND writes=total_changes()
            AND revision=(SELECT data_version FROM pragma_data_version)",
            )?
            .query_row([job], |r| Ok((r.get(0)?, r.get(1)?)))
            .optional()?;
        if let Some(totals) = hit {
            return Ok(totals);
        }
        db.execute_batch(DROP)?;
    }
    db.execute(&BUILD, [job])?;
    db.execute(
        "CREATE TEMP TABLE batch_meta AS SELECT ?1 AS job,total_changes() AS writes,
        (SELECT data_version FROM pragma_data_version) AS revision,
        coalesce(sum(n),0) AS available,count(*) AS total FROM temp.batch_addresses",
        [job],
    )?;
    db.query_row("SELECT available,total FROM temp.batch_meta", [], |r| {
        Ok((r.get(0)?, r.get(1)?))
    })
}

struct Scope {
    large: bool,
    direct: Option<String>,
}

// 探测第 257 封即可决定是否复用统计，避免预先执行全批 COUNT。
// 只在实际有直收邮件且需要搜索时读取 iCloud 登录名。
const SCOPE: &str = "SELECT j.receipt_scope_version,j.account_id,
     CASE WHEN ?2<>'' AND a.service='ICLOUD' AND a.imap_login_state NOT IN ('UNSET','REVIEW')
          AND EXISTS(SELECT 1 FROM mail_message INDEXED BY receipt_messages
              WHERE receive_job_id=j.id AND display_alias_id=j.account_id AND merged_into IS NULL)
          THEN a.imap_login END,
     EXISTS(SELECT 1 FROM mail_message INDEXED BY receipt_messages
       WHERE receive_job_id=j.id AND merged_into IS NULL LIMIT 1 OFFSET 256)
     FROM mail_job j JOIN mail_account a ON a.id=j.account_id
     WHERE j.id=?1 AND j.kind='RECEIVE' AND j.state NOT IN ('QUEUED','RUNNING')";

fn scope(db: &Connection, job: &str, term: &str) -> Result<Option<Scope>> {
    let (version, account, login, large) = db
        .prepare_cached(SCOPE)?
        .query_row(params![job, term], |r| {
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
    let direct = match login {
        Some(login) if storage::ImapLogins::matches_direct(db, &account, &login, term)? => {
            Some(account)
        }
        _ => None,
    };
    Ok(Some(Scope { large, direct }))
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
    total: u32,
    items: Vec<Value>,
}

fn address_page(
    db: &Connection,
    job: &str,
    term: &str,
    scope: &Scope,
    offset: u32,
    limit: u32,
) -> rusqlite::Result<AddressPage> {
    let mut page = AddressPage::default();
    if scope.large {
        let (available, total) = projection(db, job)?;
        page.available = available;
        if term.is_empty() {
            page.total = total;
            page.items = db
                .prepare_cached(PAGE)?
                .query_map(params![offset, limit], address)?
                .collect::<rusqlite::Result<_>>()?;
            return Ok(page);
        }
    }
    // 搜索无结果、页码超界时仍返回整批封数和命中的地址数，只有本页生成 JSON。
    let mut stmt = db.prepare_cached(if scope.large { &SEARCH } else { &SMALL })?;
    let mut rows = if scope.large {
        stmt.query(named_params! {":term": term, ":direct": scope.direct})?
    } else {
        stmt.query(named_params! {":job": job, ":term": term, ":direct": scope.direct})?
    };
    while let Some(row) = rows.next()? {
        if !scope.large {
            page.available += row.get::<_, u32>(1)?;
            if !row.get::<_, bool>(3)? {
                continue;
            }
        }
        page.total += 1;
        if page.total > offset && page.items.len() < limit as usize {
            page.items.push(address(row)?);
        }
    }
    Ok(page)
}

pub(crate) fn receipt_addresses(
    db: &Connection,
    job: &str,
    query: &str,
    offset: u32,
    limit: u32,
    include_first_page: bool,
) -> Result<Value> {
    if query.len() > 500 {
        return Err("搜索词过长".into());
    }
    let view = db.unchecked_transaction()?;
    let term = query.trim().to_lowercase();
    let Some(scope) = scope(&view, job, &term)? else {
        return Ok(json!({"scope":"legacy"}));
    };
    let page = address_page(&view, job, &term, &scope, offset, limit)?;
    let mut result = json!({
        "scope": "exact", "available": page.available,
        "totalAddresses": page.total, "cached": scope.large,
    });
    if include_first_page {
        if let Some(first) = page.items.first() {
            let id = first["aliasId"].as_str().ok_or("收件地址缺少编号")?;
            // 摘要预取失败只影响右栏，保留可用地址供切换和单独重试。
            let mut list = super::message_page(&view, id, Some(job), "", false, false, (0, 50))
                .unwrap_or_else(|error| json!({"error": error.to_string()}));
            list["aliasId"] = id.into();
            result["firstPage"] = list;
        }
    }
    result["items"] = Value::Array(page.items);
    view.commit()?;
    Ok(result)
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
    let mut stmt = db.prepare(&SEARCH).unwrap();
    let rows = stmt
        .query_map(
            named_params! {":term":"duck", ":direct":None::<String>},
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
}
