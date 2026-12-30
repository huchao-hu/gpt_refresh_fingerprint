//! 页码、数量与摘要来自同一个只读快照。查询词始终作为字面量绑定。
use super::{open, record::SummaryColumns, sql_error, start, Database, OpenMode, Row, Stage, R};
use crate::gpt::model::{restrictions::Changes, AccountList, PageQuery, Status};
use rusqlite::{params, params_from_iter, Connection, OptionalExtension, ToSql};
use std::borrow::Cow;
use std::collections::BTreeSet;
use std::path::Path;

const PAGE_SIZE: usize = 20;

// 仅保存最近一次多页搜索的摘要和命中数。翻页始终重新读取当前页的账号。
#[derive(Default)]
pub(in crate::gpt::model) struct SearchCount(std::sync::Mutex<Option<([u8; 32], usize)>>);

impl SearchCount {
    fn get_or_count(
        &self,
        conn: &Connection,
        word: &str,
        filter: Option<&str>,
        count: impl FnOnce() -> rusqlite::Result<usize>,
    ) -> rusqlite::Result<usize> {
        let Some(key) = search_key(conn, word, filter) else {
            return count();
        };
        let mut last = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if let Some((_, n)) = last.filter(|(previous, _)| *previous == key) {
            return Ok(n);
        }
        let n = count()?;
        *last = Some((key, n));
        Ok(n)
    }
}

// 仅在读取 account_counts 建立事务快照后调用。短连接之间不能比较 PRAGMA data_version。
// Windows 下本库使用 DELETE 日志，读锁保护主文件的变更计数；无法核实就正常统计。
#[cfg(windows)]
fn search_key(conn: &Connection, word: &str, filter: Option<&str>) -> Option<[u8; 32]> {
    use sha2::{Digest, Sha256};
    use std::{io::Read, os::windows::fs::MetadataExt};
    let path = conn.path()?;
    let mut file = std::fs::File::open(path).ok()?;
    let mut header = [0; 100];
    file.read_exact(&mut header).ok()?;
    // 排除 WAL、未提交到主库的版本和没有有效变更计数的文件头。
    if header[18..20] != [1, 1] || header[24..28] != header[92..96] || header[24..28] == [0; 4] {
        return None;
    }
    let meta = file.metadata().ok()?;
    Some(
        Sha256::new()
            .chain_update(header)
            .chain_update(meta.creation_time().to_le_bytes())
            .chain_update(meta.last_write_time().to_le_bytes())
            .chain_update(meta.file_size().to_le_bytes())
            .chain_update(path)
            .chain_update([0])
            .chain_update(filter.unwrap_or_default())
            .chain_update([0])
            .chain_update(word)
            .finalize()
            .into(),
    )
}

// POSIX 上关闭另一个文件描述符可能解除本进程的 SQLite 锁。
#[cfg(not(windows))]
fn search_key(_: &Connection, _: &str, _: Option<&str>) -> Option<[u8; 32]> {
    None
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
            .get_or_count(&txn, word, filter, || {
                calls.set(calls.get() + 1);
                txn.query_row(
                    "SELECT count(*) FROM accounts WHERE note_key=?1 AND (?2 IS NULL OR state=?2)",
                    params![word, filter],
                    |r| r.get(0),
                )
            })
            .unwrap()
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
    pub(in crate::gpt) fn page(path: &Path, request: PageQuery, read_only: bool) -> R<AccountList> {
        Self::page_in_scope(path, request, read_only, None, None)
    }

    pub(in crate::gpt::model) fn page_in_scope(
        path: &Path,
        request: PageQuery,
        read_only: bool,
        mut pending: Option<&mut Changes>,
        search: Option<&SearchCount>,
    ) -> R<AccountList> {
        let mut result = AccountList {
            logout_count: 0,
            read_only,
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
        Ok(result)
    }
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
        // 首屏用额外一个编号判断是否还有下一页。少量命中时不再重复扫描搜索索引。
        let first_search = !query.is_empty() && request.page <= 1;
        let mut keys = Vec::new();
        if first_search {
            keys.reserve_exact(PAGE_SIZE + 1);
            let mut stmt = conn.prepare(&first_keys_sql(&scope))?;
            let mut rows = stmt.query(params_from_iter(&args))?;
            while let Some(row) = rows.next()? {
                keys.push(row.get::<_, i64>(0)?);
            }
        }
        self.matched = if args.is_empty() {
            self.total
        } else if query.is_empty() {
            filtered
        } else if first_search && keys.len() <= PAGE_SIZE {
            keys.len()
        } else {
            let count = || {
                conn.query_row(
                    &format!("SELECT count(*) {scope}"),
                    params_from_iter(&args),
                    |row| row.get(0),
                )
            };
            match search {
                Some(cache) => cache.get_or_count(conn, &query, filter, count)?,
                None => count()?,
            }
        };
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
            if !delta.isolated.is_empty() && delta.isolated.contains(&row.get::<_, i64>("seq")?) {
                self.accounts
                    .push(Row::Isolated(Box::new(super::record::isolated_summary(
                        row,
                    )?)));
                continue;
            }
            let decoded = columns.summary(row)?;
            // 补计只有解码时才发现的异常，避免把已在状态计数中的隔离行计算两次。
            if matches!(decoded, Row::Isolated(_)) && row.get_ref("state")?.as_str()? != "damaged" {
                self.damaged += 1;
            }
            self.accounts.push(decoded);
        }
        if self.accounts.len() != limit {
            return Err(rusqlite::Error::QueryReturnedNoRows);
        }
        Ok(())
    }
}
