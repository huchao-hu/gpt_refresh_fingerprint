//! 页码、数量与摘要来自同一个只读快照。查询词始终作为字面量绑定。
use super::{
    open, record::SummaryColumns, sql_error, start, task, Database, Kind, OpenMode, Row,
    SkipReason, Stage, R,
};
use crate::gpt::model::{restrictions::Changes, AccountList, PageQuery, ReviewedPick, Status};
use rusqlite::{params, params_from_iter, Connection, OptionalExtension, ToSql};
use serde::Deserialize;
use std::borrow::Cow;
use std::collections::{BTreeSet, HashSet};
use std::path::Path;

#[path = "page/blocks.rs"]
mod blocks;
#[path = "page/preview.rs"]
mod preview;
#[path = "page/revision.rs"]
mod revision;
#[path = "page/roster.rs"]
mod roster;
#[path = "page/versions.rs"]
mod versions;
pub(in crate::gpt::model) use roster::{RosterCache, ScopeCheck, ScopeReview};

pub(in crate::gpt) const PAGE_SIZE: usize = 20;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::gpt) struct BatchScope {
    #[serde(default)]
    query: String,
    filter: Option<Status>,
    #[serde(default)]
    excluded: Vec<String>,
    ids: Option<Vec<String>>,
}

impl BatchScope {
    fn whole_range(&self) -> bool {
        self.ids.is_none() && self.excluded.is_empty()
    }
}

pub(in crate::gpt) struct ScopeSelection {
    pub total: usize,
    pub needs_login: usize,
    pub missing_credentials: usize,
    pub existing_sessions: usize,
    pub revision: String,
    pub ids: Vec<String>,
    pub roster: Option<String>,
}

#[test]
fn selection_review_uses_page_snapshot_and_only_public_offscreen_fields() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("review.sqlite3");
    let db = open(&path, OpenMode::CreateIfMissing).unwrap().unwrap();
    let scope = PageScope {
        filter: Some("pending"),
        query: "example",
        ..Default::default()
    };
    let (source, args) = scope.bind_picked(&"[\"a1\"]");
    let sql =
        format!("EXPLAIN QUERY PLAN SELECT id,email {source} AND state IN ('pending','available')");
    let plan = db
        .prepare(&sql)
        .unwrap()
        .query_map(params_from_iter(args), |row| row.get::<_, String>(3))
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap();
    assert!(plan.iter().any(|line| line.contains("(id=?)")), "{plan:?}");
    db.execute_batch(
        "WITH RECURSIVE items(n) AS (SELECT 1 UNION ALL SELECT n+1 FROM items WHERE n<600)
         INSERT INTO accounts(id,email,note_key,note)
         SELECT 'a'||n,'a'||n||'@example.test','example','Example' FROM items;
         UPDATE accounts SET status='retired' WHERE id='a1';
         UPDATE accounts SET status='officialDisabled' WHERE id='a2';
         UPDATE accounts SET status='available',session='AAAA' WHERE id='a3';
         UPDATE accounts SET session='AAAA',token_value=0 WHERE id='a4';
         UPDATE accounts SET note_key='home',note='Home' WHERE id='a5';",
    )
    .unwrap();
    let mut ids = (1..=600).map(|i| format!("a{i}")).collect::<Vec<_>>();
    ids.push("removed".into());
    let mut changes = Changes::default();
    changes.isolated.insert("a6".into());
    let req = serde_json::from_value(serde_json::json!({
        "page":1,"filter":"pending","query":" EXAMPLE ","reviewIds":ids
    }))
    .unwrap();
    let result =
        Database::page_in_scope(&path, req, false, Some(&mut changes), None, None).unwrap();
    let data = serde_json::to_value(result).unwrap();
    let reviewed = data["reviewed"].as_array().unwrap();
    assert_eq!(data["accounts"].as_array().unwrap().len(), 20);
    assert_eq!(reviewed.len(), 600 - 20 - 5);
    for item in reviewed {
        let n: usize = item["id"].as_str().unwrap()[1..].parse().unwrap();
        assert!(n <= 580 && ![1, 2, 3, 4, 6].contains(&n));
        assert!(item.as_object().unwrap().keys().all(|key| matches!(
            key.as_str(),
            "id" | "email" | "status" | "hasSession" | "renewable" | "expiresAt"
        )));
    }
    let req = serde_json::from_value(serde_json::json!({
        "page":1,"query":"home","reviewIds":["a5","a7"]
    }))
    .unwrap();
    let page = serde_json::to_value(Database::page(&path, req, false).unwrap()).unwrap();
    assert_eq!(page["reviewed"], serde_json::json!([]));
    assert_eq!(page["accounts"][0]["id"], "a5");

    let query = |value| serde_json::from_value::<PageQuery>(value).unwrap();
    let req = query(serde_json::json!({"reviewIds":["a8"],"reportIds":["a8"]}));
    assert!(Database::page(&path, req, false).is_err());
    let req = query(serde_json::json!({"reviewIds":["a8"]}));
    assert!(Database::page(&path, req, true).unwrap().reviewed.is_none());
    let req = query(serde_json::json!({"reviewIds":["a8",""]}));
    let listed = Database::page(&path, req, false).unwrap();
    assert!(listed.reviewed.is_none());
    assert_eq!(listed.accounts.len(), PAGE_SIZE);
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
    total: usize,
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
        drop(rows);
        let boundary = keys[PAGE_SIZE];
        keys.truncate(PAGE_SIZE);
        // 找满一页已扫过半库时，从第 21 个主键之后继续计数，空洞不影响结果。
        // 密集命中沿用原有覆盖索引计数，避免给每一行再加范围比较。
        let visited = stmt.get_status(rusqlite::StatementStatus::FullscanStep);
        if known.is_none() && visited > 0 && (visited as usize) > total / 2 {
            let remaining: usize = conn.query_row(
                &format!("SELECT count(*) {scope} AND seq < ?"),
                params_from_iter(args.iter().copied().chain([&boundary as &dyn ToSql])),
                |row| row.get(0),
            )?;
            return Ok((PAGE_SIZE + 1 + remaining, keys));
        }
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
    fn append_search<'a>(&'a self, scope: &mut String, args: &mut Vec<&'a dyn ToSql>) {
        if self.query.is_empty() {
            return;
        }
        scope.push_str(if args.is_empty() { " WHERE " } else { " AND " });
        scope.push_str("(instr(email, ?) OR instr(note_key, ?))");
        args.extend([&self.query as &dyn ToSql, &self.query]);
    }

    // 手动勾选必须同时满足原始 ID 和筛选条件。只收窄范围，绝不补入新匹配的行。
    fn bind_picked<'a>(&'a self, ids: &'a dyn ToSql) -> (String, Vec<&'a dyn ToSql>) {
        // 与报告翻页一样固定小表为外层，避免 SQLite 先扫描同一状态的所有账号。
        let mut scope = "FROM (SELECT value AS picked_id FROM json_each(?)) AS p
            CROSS JOIN accounts AS a WHERE a.id=p.picked_id"
            .to_owned();
        let mut args: Vec<&dyn ToSql> = vec![ids];
        if self.filter.is_some() {
            scope.push_str(" AND state=?");
            args.push(&self.filter);
        }
        self.append_search(&mut scope, &mut args);
        (scope, args)
    }

    // 只为无筛选的界面预览选择访问路径。候选占多数时按主键倒序一次读完，
    // 避免两个状态索引结果再做临时排序。计数只供选路，绝不作为勾选结果。
    fn bind_preview(&self, db: &Connection) -> (String, Vec<&dyn ToSql>) {
        let (mut source, args) = self.bind();
        if args.is_empty()
            && db
                .query_row(
                    "SELECT sum(n) FILTER (WHERE state IN ('pending','available')) * 2 >= sum(n)
             FROM account_counts",
                    [],
                    |r| r.get::<_, bool>(0),
                )
                .unwrap_or(false)
        {
            source.push_str(" NOT INDEXED");
        }
        (source, args)
    }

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
        self.append_search(&mut scope, &mut args);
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
            reviewed: None,
            scope_review: None,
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
fn sparse_first_search_counts_unvisited_keys_only_and_preserves_filters() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;

    let db = Connection::open_in_memory().unwrap();
    db.execute_batch(super::SCHEMA).unwrap();
    db.execute_batch(
        "WITH RECURSIVE x(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM x WHERE n<4000)
         INSERT INTO accounts(seq,id,email,note_key,status)
         SELECT n*3,n,n||'@example.test',CASE WHEN n<=23 THEN '%_rare' ELSE '' END,
                CASE WHEN n=1 THEN 'retired' ELSE 'pending' END FROM x;",
    )
    .unwrap();
    let steps = Arc::new(AtomicUsize::new(0));
    let counter = steps.clone();
    db.progress_handler(
        100,
        Some(move || {
            counter.fetch_add(1, Ordering::Relaxed);
            false
        }),
    );
    // 序号有空洞、最新的命中在表尾，并有尚未落库的状态变化。
    let mut s = PageScope {
        query: "%_rare",
        filter: Some("pending"),
        added: Some("[3]".into()),
        removed: None,
    };
    for count in [23, 22, 21, 20, 0] {
        let removed: Vec<_> = (count + 1..=23).map(|i| i * 3).collect();
        s.removed = Adjustments::json(&removed).unwrap();
        if count == 0 {
            s.added = None;
        }
        let (scope, args) = s.bind();
        let read = |first, known| {
            steps.store(0, Ordering::Relaxed);
            let result = search_page(&db, &scope, &args, first, known, 4000).unwrap();
            (result, steps.load(Ordering::Relaxed))
        };
        let ((total, _), full) = read(false, None);
        let ((matched, keys), cold) = read(true, None);
        assert_eq!(total, count as usize);
        assert_eq!(matched, total);
        assert_eq!(
            keys,
            (1..=count)
                .rev()
                .take(PAGE_SIZE)
                .map(|i| i * 3)
                .collect::<Vec<_>>()
        );
        assert_eq!(read(true, Some(total)).0, (total, keys));
        assert!(
            cold * 4 < full * 5,
            "初次分页不应重复扫描已访问的区间 cold={cold} full={full}"
        );
    }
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

fn invalid_id(id: &str) -> bool {
    id.is_empty() || id.len() > 128
}

#[test]
fn preview_display_avoids_sort_for_dense_scope_and_keeps_sparse_lookup() {
    use rusqlite::StatementStatus;
    let db = Connection::open_in_memory().unwrap();
    db.execute_batch(super::SCHEMA).unwrap();
    db.execute_batch(
        "WITH RECURSIVE a(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM a WHERE i<1000)
         INSERT INTO accounts(id,email,note_key) SELECT i,i||'@example.test','' FROM a;",
    )
    .unwrap();
    let scan = |count: usize| {
        let predicate = PageScope::default();
        let (source, args) = predicate.bind_preview(&db);
        let mut stmt = db
            .prepare(&format!(
                "SELECT {},seq {source} WHERE state IN ('pending','available') ORDER BY seq DESC",
                task::CHECK_FIELDS
            ))
            .unwrap();
        let mut rows = stmt.query(params_from_iter(args)).unwrap();
        for expected in (1..=count).rev() {
            assert_eq!(
                rows.next()
                    .unwrap()
                    .unwrap()
                    .get::<_, usize>("seq")
                    .unwrap(),
                expected
            );
        }
        assert!(rows.next().unwrap().is_none());
        drop(rows);
        if count == 1000 {
            assert_eq!(
                stmt.get_status(StatementStatus::Sort),
                0,
                "全范围预览不应额外排序"
            );
        } else {
            assert!(
                stmt.get_status(StatementStatus::FullscanStep) < 10,
                "少数可选时保留状态索引"
            );
        }
    };
    scan(1000);
    db.execute("UPDATE accounts SET status='retired' WHERE seq>3", [])
        .unwrap();
    scan(3);
}

#[test]
fn preview_display_matches_existing_revision_and_rejects_corrupt_rows() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("preview.sqlite");
    let db = open(&path, OpenMode::CreateIfMissing).unwrap().unwrap();
    db.execute_batch(
        "WITH RECURSIVE a(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM a WHERE i<45)
         INSERT INTO accounts(id,email,note_key) SELECT 'p'||i,i||'@example.test','example' FROM a;
         UPDATE accounts SET note=CAST(x'ff' AS TEXT) WHERE seq=2;
         UPDATE accounts SET official_reason=CAST(x'80' AS TEXT) WHERE seq=3;
         UPDATE accounts SET status='retired' WHERE seq=4;
         UPDATE accounts SET status='officialDisabled' WHERE seq=5;
         UPDATE accounts SET session='AAAA', token_value=0 WHERE seq=6;
         UPDATE accounts SET session='AAAA',token_value=1 WHERE seq IN(7,8);
         UPDATE accounts SET password='AAAA',mfa='AAAA' WHERE seq IN(7,9);",
    )
    .unwrap();
    let scope = serde_json::json!({"excluded":["p8"]});
    for kind in [Kind::Token, Kind::Trial, Kind::Login] {
        let plan = |collect| {
            Database::batch_selection(
                &path,
                serde_json::from_value(scope.clone()).unwrap(),
                kind,
                &Changes::default(),
                collect,
                None,
            )
            .unwrap()
        };
        let display = plan(false);
        let check = plan(true);
        assert_eq!(display.total, 39);
        assert_eq!(display.total, check.total);
        assert_eq!(display.revision, check.revision);
        assert_eq!(display.needs_login, check.needs_login);
        assert_eq!(display.missing_credentials, check.missing_credentials);
        assert_eq!(display.existing_sessions, usize::from(kind == Kind::Login));
        assert!(display.ids.is_empty());
        let cache = RosterCache::default();
        let all = cache
            .preview(
                &path,
                serde_json::from_value(serde_json::json!({})).unwrap(),
                &Changes::default(),
            )
            .unwrap();
        assert_eq!(all["roster"], display.roster.unwrap());
        assert_eq!(all["total"], 40);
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
        cache: Option<&RosterCache>,
    ) -> R<ScopeSelection> {
        let _stage = start(Stage::Selection);
        let mut result = ScopeSelection {
            total: 0,
            needs_login: 0,
            missing_credentials: 0,
            existing_sessions: 0,
            revision: String::new(),
            ids: Vec::new(),
            roster: None,
        };
        if scope.excluded.iter().any(|id| invalid_id(id))
            || scope.ids.as_ref().is_some_and(|ids| {
                ids.is_empty()
                    || ids.iter().any(|id| invalid_id(id))
                    || ids.iter().collect::<HashSet<_>>().len() != ids.len()
            })
        {
            return Err("批量操作范围无效".into());
        }
        let mut db = open(path, OpenMode::ReadOnly)?;
        // 缓存命中时不分配完整核对用的缓冲区。提交始终独立读取并核对实际名单。
        if !collect && changes.empty() {
            if let Some(plan) = db
                .as_mut()
                .zip(cache)
                .and_then(|(db, c)| c.confirmation(db, &scope, kind))
            {
                return Ok(plan);
            }
        }
        let mut digest = revision::Revision::new(kind, false);
        if let Some(db) = db {
            let excluded: HashSet<&str> = scope
                .excluded
                .iter()
                .map(String::as_str)
                .chain(changes.targets().map(|(id, _)| id))
                .collect();
            // 仅全选预览生成与操作类型无关的显示标记，原有提交校验独立保留。
            let mut roster = (!collect && scope.ids.is_none()).then(blocks::Names::default);
            let query = scope.query.trim().to_lowercase();
            let predicate = PageScope {
                query: &query,
                filter: scope.filter.map(Status::key),
                ..Default::default()
            };
            let picked = scope
                .ids
                .as_ref()
                .map(serde_json::to_string)
                .transpose()
                .map_err(|_| "批量操作范围无效")?;
            let (source, args) = if let Some(ids) = &picked {
                predicate.bind_picked(ids)
            } else if !collect {
                predicate.bind_preview(&db)
            } else {
                predicate.bind()
            };
            let conjunction = if args.is_empty() { "WHERE" } else { "AND" };
            let position = if scope.ids.is_none() { ",seq" } else { "" };
            let sql = format!(
                "SELECT {}{position} {source} {conjunction} state IN ('pending','available') ORDER BY seq DESC",
                task::CHECK_FIELDS,
            );
            let mut stmt = db.prepare(&sql).map_err(sql_error)?;
            let preview = (!collect)
                .then(|| task::CheckColumns::bind(&stmt))
                .transpose()
                .map_err(sql_error)?;
            let id_column = stmt.column_index("id").map_err(sql_error)?;
            let revision_column = stmt.column_index("revision").map_err(sql_error)?;
            let position = scope.ids.is_none().then(|| stmt.column_count() - 1);
            let mut rows = stmt.query(params_from_iter(args)).map_err(sql_error)?;
            while let Some(row) = rows.next().map_err(sql_error)? {
                let Some(id) = row.get_ref(id_column).ok().and_then(|id| id.as_str().ok()) else {
                    continue;
                };
                let omitted = excluded.contains(id);
                if invalid_id(id)
                    || (omitted && (roster.is_none() || changes.unavailable_for_selection(id)))
                {
                    continue;
                }
                let reason = match &preview {
                    Some(cols) => task::scoped_selection_at(row, kind, cols),
                    None => task::scoped_selection(row, kind),
                };
                let skip = match reason.map_err(sql_error)? {
                    None => 0,
                    Some(SkipReason::LoginRequired) => 1,
                    Some(SkipReason::MissingCredentials) => 2,
                    Some(_) => continue,
                };
                // 名单标记覆盖原始范围。计数和确认校验值只覆盖仍勾选的行。
                let seq = position
                    .map(|i| row.get::<_, i64>(i))
                    .transpose()
                    .map_err(sql_error)?;
                if let (Some(hash), Some(seq)) = (&mut roster, seq) {
                    hash.push(seq, id);
                }
                if omitted {
                    continue;
                }
                result.needs_login += usize::from(skip == 1);
                result.missing_credentials += usize::from(skip == 2);
                result.total += 1;
                let account_revision = if kind == Kind::Login {
                    // 确认框只提示可能被替换的本地会话数，沿用当前行的布尔摘要。
                    if let Some(cols) = &preview {
                        if skip == 0 && row.get::<_, bool>(cols.has_session).map_err(sql_error)? {
                            result.existing_sessions += 1;
                        }
                    }
                    Some(row.get::<_, u64>(revision_column).map_err(sql_error)?)
                } else {
                    None
                };
                digest.push(seq, id, skip, account_revision);
                if collect && skip == 0 {
                    result.ids.push(id.to_owned());
                }
            }
            result.roster = roster.map(blocks::Names::finish);
        }
        result.revision = digest.finish().hex();
        Ok(result)
    }

    pub(in crate::gpt) fn page(path: &Path, request: PageQuery, read_only: bool) -> R<AccountList> {
        Self::page_in_scope(path, request, read_only, None, None, None)
    }

    pub(in crate::gpt::model) fn page_in_scope(
        path: &Path,
        mut request: PageQuery,
        read_only: bool,
        mut pending: Option<&mut Changes>,
        search: Option<&SearchCount>,
        cache: Option<&RosterCache>,
    ) -> R<AccountList> {
        if let Some(ids) = &request.report_ids {
            if ids.is_empty()
                || request.review_ids.is_some()
                || request.review_scope.is_some()
                || ids.len() > PAGE_SIZE
                || request.page > 1
                || request.filter.is_some()
                || request.locate.is_some()
                || !request.query.is_empty()
                || ids
                    .iter()
                    .enumerate()
                    .any(|(i, id)| invalid_id(id) || ids[..i].contains(id))
            {
                return Err("报告分页条件无效".into());
            }
        }
        let mut result = AccountList {
            timing: request.timing.take(),
            reviewed: None,
            scope_review: None,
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
        if let (Some(check), Some(cache)) = (request.review_scope.take(), cache) {
            if !read_only && request.review_ids.is_none() {
                result.scope_review = cache.review(&txn, check, &request, pending);
            }
        }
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
                ids: None,
            },
            kind,
            &Changes::default(),
            collect,
            None,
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

#[test]
fn batch_login_includes_saved_sessions_and_checks_credentials_again_before_dispatch() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("accounts.sqlite3");
    let db = open(&path, OpenMode::CreateIfMissing).unwrap().unwrap();
    for n in 0..22 {
        db.execute(
            "INSERT INTO accounts(id,email,note_key,password,mfa) VALUES (?1,?2,'office','AAAA','AAAA')",
            params![format!("a{n}"), format!("account{n}@example.test")],
        )
        .unwrap();
    }
    db.execute_batch(
        "UPDATE accounts SET status='available',session='AAAA',token_value=1 WHERE id='a0';
         INSERT INTO accounts(id,email,note_key,status,password,mfa,session,token_value) VALUES
         ('missing','missing@example.test','office','pending','AAAA','','',NULL),
         ('retired','retired@example.test','office','retired','AAAA','AAAA','',NULL),
         ('disabled','disabled@example.test','office','officialDisabled','AAAA','AAAA','',NULL),
         ('invalid','invalid@example.test','office','pending','AAAA','AAAA','AAAA',0),
         ('damaged','invalid-address','office','pending','AAAA','AAAA','',NULL);",
    )
    .unwrap();

    let read = |scope: serde_json::Value, collect| {
        Database::batch_selection(
            &path,
            serde_json::from_value(scope).unwrap(),
            Kind::Login,
            &Changes::default(),
            collect,
            None,
        )
        .unwrap()
    };
    let filtered = read(
        serde_json::json!({"query":"office","excluded":["a21"]}),
        true,
    );
    assert_eq!((filtered.total, filtered.missing_credentials), (22, 1));
    assert_eq!(filtered.ids.len(), 21);
    assert!(filtered.ids.iter().any(|id| id == "a0"));

    let picked =
        serde_json::json!({"ids":["a0","a1","missing","retired","disabled","damaged","invalid"]});
    let preview = read(picked.clone(), false);
    let queued = read(picked.clone(), true);
    assert!(preview.ids.is_empty());
    assert_eq!(preview.existing_sessions, 1);
    assert_eq!(
        read(serde_json::json!({"excluded":["a0"]}), false).existing_sessions,
        0
    );
    assert_eq!(preview.revision, queued.revision);
    assert_eq!(
        (queued.total, queued.needs_login, queued.missing_credentials),
        (3, 0, 1)
    );
    assert_eq!(queued.ids, ["a1", "a0"]);

    // 手动跨页勾选只能缩小到原筛选内的账号，数量相同的替补项也不能被加入。
    let guarded =
        serde_json::json!({"ids":["a0","a1","other"],"filter":"pending","query":" OFFICE "});
    let original = read(guarded.clone(), false);
    assert_eq!(original.total, 1);
    assert_eq!(read(guarded.clone(), true).ids, ["a1"]);
    db.execute("UPDATE accounts SET note_key='home' WHERE id='a1'", [])
        .unwrap();
    let changed = read(guarded, false);
    assert_eq!(changed.total, 0);
    assert_ne!(original.revision, changed.revision);

    db.execute("UPDATE accounts SET revision=revision+1 WHERE id='a0'", [])
        .unwrap();
    assert_ne!(read(picked, false).revision, preview.revision);
    db.execute("UPDATE accounts SET status='retired' WHERE id='a1'", [])
        .unwrap();
    for (id, reason) in [
        ("a1", SkipReason::Retired),
        ("missing", SkipReason::MissingCredentials),
    ] {
        let result = Database::begin_batch_login(&path, id, |_| -> R<()> {
            panic!("跳过的账号不应读取凭据")
        });
        assert!(matches!(result, Ok(Err(actual)) if actual == reason));
        let attempted: Option<u64> = db
            .query_row(
                "SELECT login_attempted_at FROM accounts WHERE id=?1",
                [id],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(attempted, None);
    }
}

impl AccountList {
    fn review_picks(
        &self,
        conn: &Connection,
        scope: &PageScope<'_>,
        mut ids: Vec<String>,
        pending: Option<&Changes>,
    ) -> rusqlite::Result<Vec<ReviewedPick>> {
        if ids.iter().any(|id| invalid_id(id)) {
            return Err(rusqlite::Error::InvalidQuery);
        }
        if self.pages == 1 {
            return Ok(Vec::new());
        }
        let visible: HashSet<_> = self
            .accounts
            .iter()
            .filter_map(|row| match row {
                Row::Normal { info, .. } => Some(info.id.as_str()),
                Row::Isolated(_) => None,
            })
            .collect();
        ids.retain(|id| {
            !visible.contains(id.as_str())
                && !pending.is_some_and(|p| p.unavailable_for_selection(id))
        });
        let mut result = Vec::with_capacity(ids.len());
        // 限制临时 JSON 参数的大小，分组沿用本页事务，不再打开数据库或装配订阅。
        const REVIEW_CHUNK: usize = 512;
        for part in ids.chunks(REVIEW_CHUNK) {
            let keys = serde_json::to_string(part).map_err(|_| rusqlite::Error::InvalidQuery)?;
            let (source, args) = scope.bind_picked(&keys);
            let sql = format!(
                "SELECT {} {source} AND state IN ('pending','available')",
                task::CHECK_FIELDS
            );
            let mut stmt = conn.prepare_cached(&sql)?;
            let mut rows = stmt.query(params_from_iter(args))?;
            while let Some(row) = rows.next()? {
                let Some(status) = super::record::status(row)? else {
                    continue;
                };
                let has_session: bool = row.get("has_session")?;
                if (has_session && row.get::<_, Option<bool>>("token_value")? == Some(false))
                    || !super::record::readable_details(row)?
                {
                    continue;
                }
                result.push(ReviewedPick {
                    id: row.get("id")?,
                    email: row.get("email")?,
                    status,
                    has_session,
                    renewable: row.get("renewable")?,
                    expires_at: row.get("expires_at")?,
                });
            }
        }
        Ok(result)
    }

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
        // 本次复核与页面共用同一个事务。只复用完全相同筛选条件下的搜索位置，
        // 不用勾选数量代替搜索数量，不缓存页面展示数据。
        let reviewed_keys = self
            .scope_review
            .as_ref()
            .and_then(|v| v.page_keys.as_deref());
        let (matched, keys) = if let Some(visible) = reviewed_keys {
            (visible.len(), Vec::new())
        } else if args.is_empty() {
            (self.total, Vec::new())
        } else if query.is_empty() {
            (filtered, Vec::new())
        } else {
            let read = |known| search_page(conn, &scope, &args, first_search, known, self.total);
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
        let sql = if first_search || reviewed_keys.is_some() {
            // 只绑定已查出的本页主键，不把第 21 条作为账号摘要传到前端。
            let visible = reviewed_keys
                .unwrap_or(&keys)
                .get(start_at..start_at + limit)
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
        if let Some(ids) = request.review_ids.filter(|_| !self.read_only) {
            // 共用本页查询条件和快照。核对失败时保留当前页，前端撤销旧选择。
            self.reviewed = self.review_picks(conn, &predicate, ids, pending).ok();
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
