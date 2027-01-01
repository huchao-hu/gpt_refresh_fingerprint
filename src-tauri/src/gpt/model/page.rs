//! 页码、数量与摘要来自同一个只读快照。查询词始终作为字面量绑定。
use super::{
    open, record::SummaryColumns, sql_error, start, task, Database, Kind, OpenMode, Row,
    SkipReason, Stage, R,
};
use crate::gpt::model::{restrictions::Changes, AccountList, PageQuery, Status};
use rusqlite::{params, params_from_iter, Connection, OptionalExtension, ToSql};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::borrow::Cow;
use std::collections::{BTreeSet, HashSet};
use std::path::Path;

pub(in crate::gpt) const PAGE_SIZE: usize = 20;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::gpt) struct BatchScope {
    #[serde(default)]
    query: String,
    filter: Option<Status>,
    #[serde(default)]
    excluded: Vec<String>,
}

pub(in crate::gpt) struct ScopeSelection {
    pub total: usize,
    pub needs_login: usize,
    pub revision: String,
    pub ids: Vec<String>,
}

// 报告只传当前页编号。固定小表为外层，按账号唯一索引读取公开摘要。
const REPORT_PAGE_SQL: &str = "SELECT a.* FROM json_each(?1) AS p
    CROSS JOIN account_list AS a ON a.id=p.value ORDER BY p.key";

#[test]
fn report_page_reads_only_the_requested_summaries_in_order() {
    use rusqlite::StatementStatus;
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(super::SCHEMA).unwrap();
    conn.execute_batch(
        "WITH RECURSIVE ids(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM ids WHERE i<2000)
         INSERT INTO accounts(id,email,note_key) SELECT i, i || '@example.test','' FROM ids;",
    )
    .unwrap();
    let mut stmt = conn.prepare(REPORT_PAGE_SQL).unwrap();
    let columns = SummaryColumns::bind(&stmt).unwrap();
    let ids = stmt
        .query_map([r#"["200","2","missing","51"]"#], |row| {
            columns.summary(row)?;
            row.get::<_, String>("id")
        })
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap();
    assert_eq!(ids, ["200", "2", "51"]);
    assert!(stmt.get_status(StatementStatus::FullscanStep) < 20);
    for secret in ["password", "mfa", "session"] {
        assert!(stmt.column_index(secret).is_err());
    }
}

// 只留最近一次搜索的版本摘要、命中数与最多一页主键。账号展示字段每次都从快照重读。
#[derive(Default)]
pub(in crate::gpt::model) struct SearchCount(std::sync::Mutex<Option<SearchHit>>);

struct SearchHit {
    key: [u8; 32],
    matched: usize,
    first: Option<Vec<i64>>,
}

impl SearchCount {
    fn get_or_read(
        &self,
        conn: &Connection,
        word: &str,
        filter: Option<&str>,
        first: bool,
        read: impl FnOnce(Option<usize>) -> rusqlite::Result<(usize, Vec<i64>)>,
    ) -> rusqlite::Result<(usize, Vec<i64>)> {
        let Some(key) = super::count_key(
            conn,
            super::CountScope::Search,
            &[filter.unwrap_or_default(), word],
        ) else {
            return read(None);
        };
        let known = {
            let guard = self.0.lock().unwrap_or_else(|e| e.into_inner());
            let hit = guard.as_ref().filter(|entry| entry.key == key);
            if let Some(hit) = hit {
                if !first {
                    return Ok((hit.matched, Vec::new()));
                }
                if let Some(keys) = &hit.first {
                    return Ok((hit.matched, keys.clone()));
                }
            }
            hit.map(|entry| entry.matched)
        };
        // 从其他页返回第一页时只补主键。扫描期间不持有缓存锁。
        let (matched, keys) = read(known)?;
        let hit = SearchHit {
            key,
            matched,
            first: first.then(|| keys.clone()),
        };
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = Some(hit);
        Ok((matched, keys))
    }
}

// 仅异常时按编号核对受影响的行。所有修正与分页在同一只读快照中完成。
#[derive(Default)]
struct Adjustments {
    added: Vec<i64>,
    removed: Vec<i64>,
    isolated: BTreeSet<i64>,
}

impl Adjustments {
    fn read(
        conn: &Connection,
        changes: Option<&Changes>,
        filter: Option<Status>,
    ) -> rusqlite::Result<Self> {
        let mut result = Self::default();
        let Some(changes) = changes else {
            return Ok(result);
        };
        let mut stmt = conn.prepare("SELECT seq,state FROM accounts WHERE id=?1")?;
        for (id, new) in changes.targets() {
            if filter.is_none() && new.is_some() {
                continue;
            }
            let Some((seq, Some(old))) = stmt
                .query_row([id], |row| {
                    Ok((row.get::<_, i64>(0)?, super::record::status(row)?))
                })
                .optional()?
            else {
                continue;
            };
            if new.is_none() {
                result.isolated.insert(seq);
            }
            if filter.is_none() || Some(old) == new {
                continue;
            }
            if Some(old) == filter {
                result.removed.push(seq);
            }
            if new == filter {
                result.added.push(seq);
            }
        }
        Ok(result)
    }

    fn json(ids: &[i64]) -> rusqlite::Result<Option<String>> {
        if ids.is_empty() {
            return Ok(None);
        }
        serde_json::to_string(ids)
            .map(Some)
            .map_err(|_| rusqlite::Error::InvalidQuery)
    }
}

fn page_sql(scope: &str, order: &str) -> String {
    // 用主键集合限定外层查询。直接连接视图会让内置 SQLite 选择再次扫描整个索引。
    format!(
        "SELECT * FROM account_list WHERE seq IN (
        SELECT seq {scope} ORDER BY seq {order} LIMIT ? OFFSET ?
    ) ORDER BY seq DESC"
    )
}

fn first_keys_sql(scope: &str) -> String {
    format!(
        "SELECT seq {scope} ORDER BY seq DESC LIMIT {}",
        PAGE_SIZE + 1
    )
}

fn search_page(
    conn: &Connection,
    scope: &str,
    args: &[&dyn ToSql],
    first: bool,
    known: Option<usize>,
) -> rusqlite::Result<(usize, Vec<i64>)> {
    let mut keys = Vec::new();
    if first {
        keys.reserve_exact(PAGE_SIZE + 1);
        let mut stmt = conn.prepare(&first_keys_sql(scope))?;
        let mut rows = stmt.query(params_from_iter(args))?;
        while let Some(row) = rows.next()? {
            keys.push(row.get(0)?);
        }
        // 多取一个主键即可确认单页命中总数，包括零命中。
        if keys.len() <= PAGE_SIZE {
            return Ok((keys.len(), keys));
        }
        keys.truncate(PAGE_SIZE);
    }
    let matched = match known {
        Some(n) => n,
        None => conn.query_row(
            &format!("SELECT count(*) {scope}"),
            params_from_iter(args),
            |row| row.get(0),
        )?,
    };
    Ok((matched, keys))
}

fn append_pending_filter(scope: &mut String, added: bool, removed: bool, search: bool) {
    if added && search {
        scope.push('(');
    }
    scope.push_str("state=?");
    if removed {
        scope.push_str(" AND seq NOT IN (SELECT value FROM json_each(?))");
    }
    if added {
        scope.push_str(if search {
            " OR seq IN (SELECT value FROM json_each(?)))"
        } else {
            " UNION ALL SELECT value AS seq FROM json_each(?)"
        });
    }
}

// SQL 占位符与参数必须使用相同顺序，包括未写入数据库的状态受限行。
#[derive(Default)]
struct PageScope<'a> {
    query: &'a str,
    filter: Option<&'static str>,
    added: Option<String>,
    removed: Option<String>,
}

impl PageScope<'_> {
    fn bind(&self) -> (String, Vec<&dyn ToSql>) {
        let mut args: Vec<&dyn ToSql> = Vec::with_capacity(
            5 + usize::from(self.added.is_some()) + usize::from(self.removed.is_some()),
        );
        let search = !self.query.is_empty();
        let mut scope = String::from("FROM accounts");
        if search {
            scope.push_str(" INDEXED BY accounts_search");
        }
        // 先排除状态不符的记录，避免为这些行逐个匹配邮箱和备注。
        if self.filter.is_some() {
            scope.push_str(" WHERE ");
            args.push(&self.filter);
            append_pending_filter(
                &mut scope,
                self.added.is_some(),
                self.removed.is_some(),
                search,
            );
            if let Some(ids) = &self.removed {
                args.push(ids);
            }
            if let Some(ids) = &self.added {
                args.push(ids);
            }
        }
        if search {
            scope.push_str(if self.filter.is_some() {
                " AND "
            } else {
                " WHERE "
            });
            scope.push_str("(instr(email, ?) OR instr(note_key, ?))");
            args.extend([&self.query as &dyn ToSql, &self.query]);
        }
        (scope, args)
    }
}

#[cfg(windows)]
#[test]
fn search_count_reuses_only_the_same_snapshot_and_scope() {
    use std::cell::Cell;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("search.sqlite3");
    let mut db = open(&path, OpenMode::CreateIfMissing).unwrap().unwrap();
    db.execute_batch("INSERT INTO accounts(id,email,note_key) VALUES ('a','a@test.test','office')")
        .unwrap();
    let stamp = std::fs::metadata(&path).unwrap().modified().unwrap();
    let calls = Cell::new(0);
    let cached = SearchCount::default();
    let mut read = |word, filter| {
        let txn = db.transaction().unwrap();
        txn.query_row("SELECT n FROM account_counts LIMIT 1", [], |_| Ok(()))
            .unwrap();
        cached
            .get_or_read(&txn, word, filter, false, |_| {
                calls.set(calls.get() + 1);
                txn.query_row(
                    "SELECT count(*) FROM accounts WHERE note_key=?1 AND (?2 IS NULL OR state=?2)",
                    params![word, filter],
                    |r| Ok((r.get(0)?, Vec::new())),
                )
            })
            .unwrap()
            .0
    };
    assert_eq!(read("office", None), 1);
    assert_eq!(read("office", None), 1);
    assert_eq!(calls.get(), 1);
    assert_eq!(read("office", Some("retired")), 0);
    assert_eq!(read("sample", None), 0);
    assert_eq!(read("office", None), 1);
    assert_eq!(calls.get(), 4);
    // 行数、文件大小和修改时间都没变，修改备注仍必须重新统计。
    Connection::open(&path)
        .unwrap()
        .execute_batch("UPDATE accounts SET note_key='sample'")
        .unwrap();
    std::fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(stamp)
        .unwrap();
    assert_eq!(read("office", None), 0);
    assert_eq!(calls.get(), 5);
}

#[test]
fn state_filter_reduces_substring_work_without_losing_unsaved_rows() {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(super::SCHEMA).unwrap();
    conn.execute_batch(
        "WITH RECURSIVE x(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM x WHERE n<2000)
         INSERT INTO accounts(id,email,note_key,status)
         SELECT n,n||'@example.test',CASE WHEN n=3 THEN 'away' ELSE 'office' END,
         CASE WHEN n%20=0 THEN 'retired' ELSE 'pending' END FROM x",
    )
    .unwrap();
    let count = |s: &PageScope<'_>| {
        let (scope, args) = s.bind();
        let mut stmt = conn.prepare(&format!("SELECT count(*) {scope}")).unwrap();
        let n: usize = stmt
            .query_row(params_from_iter(&args), |r| r.get(0))
            .unwrap();
        (n, stmt.get_status(rusqlite::StatementStatus::VmStep))
    };
    let mut s = PageScope {
        query: "office",
        ..Default::default()
    };
    let (all, unfiltered) = count(&s);
    assert_eq!(all, 1999);
    s.filter = Some("retired");
    let (n, filtered) = count(&s);
    assert_eq!(n, 100);
    assert!(
        filtered * 4 < unfiltered * 3,
        "未筛选 {unfiltered}，筛选后 {filtered}"
    );
    s.added = Some("[1,2,3]".into());
    s.removed = Some("[20]".into());
    assert_eq!(count(&s).0, 101);
}

#[test]
fn repeated_search_reuses_empty_and_short_pages_but_reloads_visible_fields() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    let db = Connection::open_in_memory().unwrap();
    db.execute_batch(super::SCHEMA).unwrap();
    db.execute_batch(
        "WITH RECURSIVE x(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM x WHERE n<2000)
         INSERT INTO accounts(id,email,note_key)
         SELECT n,n||'@example.test',CASE WHEN n<=10 THEN 'needle' ELSE '' END FROM x",
    )
    .unwrap();
    db.execute_batch(include_str!("subscriptions.sql")).unwrap();
    db.execute_batch(include_str!("subscriptions/account_changed.sql"))
        .unwrap();
    let cache = SearchCount::default();
    let steps = Arc::new(AtomicUsize::new(0));
    let counter = steps.clone();
    db.progress_handler(
        1000,
        Some(move || {
            counter.fetch_add(1, Ordering::Relaxed);
            false
        }),
    );
    let read = |query: &str, page, filter| {
        let request = PageQuery {
            query: query.into(),
            page,
            filter,
            ..Default::default()
        };
        let mut list = AccountList {
            timing: None,
            logout_count: 0,
            read_only: false,
            subscriptions: None,
            accounts: Vec::new(),
            total: 0,
            matched: 0,
            damaged: 0,
            page: 1,
            pages: 1,
        };
        steps.store(0, Ordering::Relaxed);
        list.load(&db, request, None, Some(&cache)).unwrap();
        (list, steps.load(Ordering::Relaxed))
    };
    for (query, n) in [("absent", 0), ("needle", 10), ("example", 2000)] {
        let (old, cold) = read(query, 1, None);
        let (new, warm) = read(query, 1, None);
        assert_eq!((old.matched, new.matched), (n, n));
        assert_eq!(new.accounts.len(), n.min(PAGE_SIZE));
        assert!(cold > warm + 5, "{query} cold={cold} warm={warm}");
    }
    assert_eq!(read("needle", 1, None).0.matched, 10);
    db.execute_batch("UPDATE accounts SET note='Fresh' WHERE seq=10")
        .unwrap();
    let (fresh, _) = read("needle", 1, None);
    assert!(matches!(&fresh.accounts[0],Row::Normal{info,..} if info.note=="Fresh"));
    db.execute_batch("UPDATE accounts SET note_key='different' WHERE seq=10")
        .unwrap();
    assert_eq!(read("needle", 1, None).0.matched, 9);
    assert_eq!(read("needle", 1, Some(Status::Retired)).0.matched, 0);
    db.execute_batch("UPDATE accounts SET status='retired' WHERE seq=1")
        .unwrap();
    assert_eq!(read("needle", 1, Some(Status::Retired)).0.matched, 1);
    assert_eq!(read("example", 2, None).0.page, 2);
    assert_eq!(read("example", 1, None).0.accounts.len(), PAGE_SIZE);
    db.execute_batch("DELETE FROM accounts WHERE seq=2000")
        .unwrap();
    let (last, _) = read("example", 1, None);
    assert_eq!(last.matched, 1999);
    assert!(matches!(&last.accounts[0],Row::Normal{info,..} if info.id=="1999"));
}

#[test]
fn first_search_limits_matches_before_constructing_summaries() {
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(super::SCHEMA).unwrap();
    conn.execute_batch(
        "WITH RECURSIVE x(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM x WHERE n<1000)
        INSERT INTO accounts(id,email,note_key) SELECT n,n||'@example.test','' FROM x",
    )
    .unwrap();
    let scope = "FROM accounts INDEXED BY accounts_search WHERE instr(email,?)";
    let mut stmt = conn.prepare(&first_keys_sql(scope)).unwrap();
    let keys = stmt
        .query_map(["example"], |r| r.get::<_, i64>(0))
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap();
    assert_eq!(keys, (980..=1000).rev().collect::<Vec<_>>());
    assert!(stmt.get_status(rusqlite::StatementStatus::FullscanStep) < 40);
}

#[test]
fn unsaved_restriction_never_scans_every_official_record_to_read_one_page() {
    use rusqlite::StatementStatus;
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(super::SCHEMA).unwrap();
    conn.execute_batch(
        "WITH RECURSIVE ids(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM ids WHERE i<5000)
         INSERT INTO accounts(id,email,note_key,status) SELECT i,i||'@example.test','',
            CASE WHEN i=1 THEN 'pending' ELSE 'officialDisabled' END FROM ids;",
    )
    .unwrap();
    let mut scope = String::from("FROM accounts WHERE ");
    append_pending_filter(&mut scope, true, false, false);
    for order in ["ASC", "DESC"] {
        let mut stmt = conn.prepare(&page_sql(&scope, order)).unwrap();
        let rows = stmt
            .query_map(params!["officialDisabled", "[1]", 20, 0], |r| {
                r.get::<_, i64>("seq")
            })
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap();
        assert_eq!(rows.len(), 20);
        assert_eq!(rows[0], if order == "ASC" { 20 } else { 5000 });
        let steps = stmt.get_status(StatementStatus::VmStep);
        assert!(steps < 5000, "读取单页执行了 {steps} 条 SQLite 指令");
    }
}

#[cfg(test)]
#[test]
fn outer_page_lookup_does_not_rescan_the_directory() {
    use rusqlite::StatementStatus;
    let conn = Connection::open_in_memory().unwrap();
    conn.execute_batch(super::SCHEMA).unwrap();
    conn.execute_batch(
        "WITH RECURSIVE ids(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM ids WHERE i<2000)
        INSERT INTO accounts(id,email,note_key) SELECT i, i || '@example.test','' FROM ids;",
    )
    .unwrap();
    for order in ["ASC", "DESC"] {
        let mut stmt = conn.prepare(&page_sql("FROM accounts", order)).unwrap();
        let columns = SummaryColumns::bind(&stmt).unwrap();
        let rows = stmt
            .query_map([20, 0], |row| columns.summary(row))
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap();
        assert_eq!(rows.len(), 20);
        assert!(
            stmt.get_status(StatementStatus::FullscanStep) < 80,
            "读取一页时不应再遍历全部账号"
        );
    }
}

impl Database {
    /// 使用列表的筛选语句，只读取编号和任务预检字段。
    pub(in crate::gpt::model) fn batch_selection(
        path: &Path,
        scope: BatchScope,
        kind: Kind,
        changes: &Changes,
        collect: bool,
    ) -> R<ScopeSelection> {
        let _stage = start(Stage::Selection);
        let mut digest = Sha256::new();
        let mut result = ScopeSelection {
            total: 0,
            needs_login: 0,
            revision: String::new(),
            ids: Vec::new(),
        };
        if kind == Kind::Login
            || scope
                .excluded
                .iter()
                .any(|id| id.is_empty() || id.len() > 128)
        {
            return Err("批量检查范围无效".into());
        }
        if let Some(db) = open(path, OpenMode::ReadOnly)? {
            let excluded: HashSet<&str> = scope
                .excluded
                .iter()
                .map(String::as_str)
                .chain(changes.targets().map(|(id, _)| id))
                .collect();
            let query = scope.query.trim().to_lowercase();
            let predicate = PageScope {
                query: &query,
                filter: scope.filter.map(Status::key),
                ..Default::default()
            };
            let (source, args) = predicate.bind();
            let conjunction = if args.is_empty() { "WHERE" } else { "AND" };
            let sql = format!(
                "SELECT {} {source} {conjunction} state IN ('pending','available') ORDER BY seq DESC",
                task::CHECK_FIELDS,
            );
            let mut stmt = db.prepare(&sql).map_err(sql_error)?;
            let mut rows = stmt.query(params_from_iter(args)).map_err(sql_error)?;
            while let Some(row) = rows.next().map_err(sql_error)? {
                let Some(id) = row.get_ref("id").ok().and_then(|id| id.as_str().ok()) else {
                    continue;
                };
                if id.is_empty()
                    || id.len() > 128
                    || excluded.contains(id)
                    || (row.get::<_, bool>("has_session").map_err(sql_error)?
                        && row
                            .get::<_, Option<bool>>("token_value")
                            .map_err(sql_error)?
                            == Some(false))
                {
                    continue;
                }
                let skip = match task::selection(row, kind).map_err(sql_error)? {
                    None => false,
                    Some(SkipReason::LoginRequired) => true,
                    Some(_) => continue,
                };
                result.total += 1;
                result.needs_login += usize::from(skip);
                digest.update((id.len() as u64).to_le_bytes());
                digest.update(id.as_bytes());
                digest.update([u8::from(skip)]);
                if collect && !skip {
                    result.ids.push(id.to_owned());
                }
            }
        }
        result.revision = format!("{:x}", digest.finalize());
        Ok(result)
    }

    pub(in crate::gpt) fn page(path: &Path, request: PageQuery, read_only: bool) -> R<AccountList> {
        Self::page_in_scope(path, request, read_only, None, None)
    }

    pub(in crate::gpt::model) fn page_in_scope(
        path: &Path,
        mut request: PageQuery,
        read_only: bool,
        mut pending: Option<&mut Changes>,
        search: Option<&SearchCount>,
    ) -> R<AccountList> {
        if let Some(ids) = &request.report_ids {
            if ids.is_empty()
                || ids.len() > PAGE_SIZE
                || request.page > 1
                || request.filter.is_some()
                || request.locate.is_some()
                || !request.query.is_empty()
                || ids
                    .iter()
                    .enumerate()
                    .any(|(i, id)| id.is_empty() || id.len() > 128 || ids[..i].contains(id))
            {
                return Err("报告分页条件无效".into());
            }
        }
        let mut result = AccountList {
            timing: request.timing.take(),
            logout_count: 0,
            read_only,
            subscriptions: None,
            accounts: Vec::new(),
            total: 0,
            matched: 0,
            damaged: 0,
            page: 1,
            pages: 1,
        };
        let Some(mut conn) = open(path, OpenMode::Page { read_only })? else {
            return Ok(result);
        };
        let txn = conn.transaction().map_err(sql_error)?;
        if let Some(changes) = pending.as_deref_mut() {
            changes.restore_on(&txn)?;
        }
        let pending = pending.as_deref().filter(|changes| !changes.empty());
        let search = if pending.is_none() { search } else { None };
        result
            .load(&txn, request, pending, search)
            .map_err(sql_error)?;
        if let Some(t) = &mut result.timing {
            t.query = t.lap();
        }
        // 附属表不可用时只暂停订阅，不能让账号列表、登录和本地资料同时失效。
        result.subscriptions = super::subscriptions::page(&txn, &result.accounts)
            .unwrap_or_else(|error| Some(super::subscriptions::Page::unavailable(&error)));
        if let Some(t) = &mut result.timing {
            t.subscriptions = t.lap();
        }
        Ok(result)
    }
}

#[test]
fn batch_scope_crosses_pages_and_detects_replacement_at_the_same_count() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("accounts.sqlite3");
    let db = open(&path, OpenMode::CreateIfMissing).unwrap().unwrap();
    for n in 0..25 {
        db.execute(
            "INSERT INTO accounts(id,email,note_key,status,session,token_value,renewable)
             VALUES (?1,?2,'office','available','AAAA',1,1)",
            params![format!("a{n}"), format!("account{n}@example.test")],
        )
        .unwrap();
    }
    db.execute_batch(
        "INSERT INTO accounts(id,email,note_key,status) VALUES
         ('retired','retired@example.test','office','retired'),
         ('disabled','disabled@example.test','office','officialDisabled'),
         ('pending','pending@example.test','office','pending'),
         ('other','other@example.test','home','pending'),
         ('damaged','invalid-address','office','pending');
         INSERT INTO accounts(id,email,note_key,session,token_value)
         VALUES ('invalid','invalid@example.test','office','AAAA',0);",
    )
    .unwrap();
    let read = |kind, filter, collect| {
        Database::batch_selection(
            &path,
            BatchScope {
                query: " OFFICE  ".into(),
                filter,
                excluded: vec!["a24".into()],
            },
            kind,
            &Changes::default(),
            collect,
        )
        .unwrap()
    };
    let trial = read(Kind::Trial, None, true);
    assert_eq!(
        (trial.total, trial.needs_login, trial.ids.len()),
        (25, 1, 24)
    );
    assert_eq!(trial.ids.first().map(String::as_str), Some("a23"));
    assert_eq!(trial.ids.last().map(String::as_str), Some("a0"));
    let preview = read(Kind::Trial, None, false);
    assert!(preview.ids.is_empty());
    assert_eq!(trial.revision, preview.revision);
    let available = read(Kind::Token, Some(Status::Available), false);
    assert_eq!((available.total, available.needs_login), (24, 0));
    db.execute("UPDATE accounts SET renewable=0 WHERE id='a0'", [])
        .unwrap();
    let expired = read(Kind::Trial, None, false);
    assert_eq!(expired.total, preview.total);
    assert_eq!(expired.needs_login, 2);
    assert_ne!(expired.revision, preview.revision);
    db.execute("UPDATE accounts SET id='different' WHERE id='a0'", [])
        .unwrap();
    let replacement = read(Kind::Trial, None, false);
    assert_eq!(replacement.total, preview.total);
    assert_ne!(replacement.revision, expired.revision);
}

impl AccountList {
    fn load(
        &mut self,
        conn: &Connection,
        request: PageQuery,
        pending: Option<&Changes>,
        search: Option<&SearchCount>,
    ) -> rusqlite::Result<()> {
        let stage = start(Stage::Search);
        let query = request.query.trim().to_lowercase();
        let filter = request.filter.map(Status::key);
        let (total, damaged, mut filtered) = conn.query_row(
            "SELECT sum(n),
                    max(n) FILTER(WHERE state='damaged'),
                    coalesce(max(n) FILTER(WHERE state=?1), 0)
             FROM account_counts HAVING count(*)=?2",
            params![filter, super::STATE_COUNT],
            |r| {
                Ok((
                    r.get::<_, usize>(0)?,
                    r.get::<_, usize>(1)?,
                    r.get::<_, usize>(2)?,
                ))
            },
        )?;
        self.total = total;
        self.damaged = damaged;
        if self.total == 0 {
            return Ok(());
        }
        if let Some(ids) = request.report_ids {
            let keys = serde_json::to_string(&ids).map_err(|_| rusqlite::Error::InvalidQuery)?;
            let mut stmt = conn.prepare(REPORT_PAGE_SQL)?;
            let columns = SummaryColumns::bind(&stmt)?;
            let mut rows = stmt.query([keys])?;
            drop(stage);
            let _stage = start(Stage::BuildList);
            self.accounts.reserve_exact(ids.len());
            while let Some(row) = rows.next()? {
                let id = row.get_ref("id")?.as_str()?;
                let isolated = pending.is_some_and(|changes| changes.isolated.contains(id));
                if isolated && row.get_ref("state")?.as_str()? != "damaged" {
                    self.damaged += 1;
                }
                self.push_summary(&columns, row, isolated)?;
            }
            // 报告中的个别记录可能已经不存在。保持原顺序，不用其他账号补位。
            self.matched = self.accounts.len();
            return Ok(());
        }
        let delta = Adjustments::read(conn, pending, request.filter)?;
        self.damaged += delta.isolated.len();
        if filter.is_some() {
            filtered = filtered
                .checked_sub(delta.removed.len())
                .and_then(|n| n.checked_add(delta.added.len()))
                .ok_or(rusqlite::Error::InvalidQuery)?;
            if filtered == 0 {
                return Ok(());
            }
        }
        let predicate = PageScope {
            query: &query,
            filter,
            added: Adjustments::json(&delta.added)?,
            removed: Adjustments::json(&delta.removed)?,
        };
        let (scope, mut args) = predicate.bind();
        let first_search = !query.is_empty() && request.page <= 1;
        let (matched, keys) = if args.is_empty() {
            (self.total, Vec::new())
        } else if query.is_empty() {
            (filtered, Vec::new())
        } else {
            let read = |known| search_page(conn, &scope, &args, first_search, known);
            match search {
                Some(cache) => cache.get_or_read(conn, &query, filter, first_search, read)?,
                None => read(None)?,
            }
        };
        self.matched = matched;
        if self.matched == 0 {
            return Ok(());
        }
        self.pages = self.matched.div_ceil(PAGE_SIZE);
        self.page = (request.page as usize).clamp(1, self.pages);
        if let Some(id) = request.locate.filter(|_| args.is_empty()) {
            let position: usize = conn.query_row(
                "SELECT count(*) FROM accounts WHERE seq > (SELECT seq FROM accounts WHERE id=?1)",
                [id],
                |row| row.get(0),
            )?;
            if position >= self.matched {
                return Err(rusqlite::Error::InvalidQuery);
            }
            self.page = 1 + position / PAGE_SIZE;
        }
        // 末页从最早的记录开始找。即使序号有空洞也能保持新增在前、编辑不置顶。
        let start_at = (self.page - 1) * PAGE_SIZE;
        let limit = PAGE_SIZE.min(self.matched - start_at);
        let from_end = self.matched - start_at - limit;
        let (order, offset) = if from_end < start_at {
            ("ASC", from_end)
        } else {
            ("DESC", start_at)
        };
        let key_list;
        let sql = if first_search {
            // 只绑定已查出的本页主键，不把第 21 条作为账号摘要传到前端。
            let visible = keys
                .get(..limit)
                .ok_or(rusqlite::Error::QueryReturnedNoRows)?;
            key_list = serde_json::to_string(visible).map_err(|_| rusqlite::Error::InvalidQuery)?;
            args.clear();
            args.push(&key_list);
            Cow::Borrowed("SELECT * FROM account_list WHERE seq IN (SELECT value FROM json_each(?)) ORDER BY seq DESC")
        } else {
            args.push(&limit);
            args.push(&offset);
            Cow::Owned(page_sql(&scope, order))
        };
        drop(stage);
        let _stage = start(Stage::BuildList);
        // 先定位最多 20 个主键，再取摘要。投影中没有任何受保护字段。
        let mut stmt = conn.prepare(&sql)?;
        let columns = SummaryColumns::bind(&stmt)?;
        let mut rows = stmt.query(params_from_iter(&args))?;
        self.accounts = Vec::with_capacity(limit);
        while let Some(row) = rows.next()? {
            let isolated =
                !delta.isolated.is_empty() && delta.isolated.contains(&row.get::<_, i64>("seq")?);
            self.push_summary(&columns, row, isolated)?;
        }
        if self.accounts.len() != limit {
            return Err(rusqlite::Error::QueryReturnedNoRows);
        }
        Ok(())
    }

    fn push_summary(
        &mut self,
        columns: &SummaryColumns,
        row: &rusqlite::Row<'_>,
        isolated: bool,
    ) -> rusqlite::Result<()> {
        let decoded = if isolated {
            Row::Isolated(Box::new(super::record::isolated_summary(row)?))
        } else {
            columns.summary(row)?
        };
        // 已知隔离项由调用方计数，这里只补计解码时才发现的异常。
        if matches!(decoded, Row::Isolated(_))
            && !isolated
            && row.get_ref("state")?.as_str()? != "damaged"
        {
            self.damaged += 1;
        }
        self.accounts.push(decoded);
        Ok(())
    }
}
