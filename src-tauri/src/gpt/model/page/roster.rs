//! 仅用于跨页全选的界面复核。勾选时记住原始位置和编号摘要，不把全库编号发给窗口。
use super::{
    blocks::{self, Blocks, Builder, Names},
    preview,
    versions::{Versions, SHIFT},
};
use super::{
    invalid_id, open, sql_error, BatchScope, Changes, Connection, Kind, OpenMode, PageQuery,
    PageScope, ScopeSelection, Status, R,
};
use crate::gpt::model::storage::snapshot_key;
use crate::gpt::now;
use rusqlite::params_from_iter;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::path::Path;
use std::sync::{Arc, Mutex};

const SELECTABLE: &str =
    "state IN ('pending','available') AND NOT (has_session AND token_value IS 0)";
// 对齐 record::readable_details 的公开文本。分隔符避免两个损坏字段拼成合法 UTF-8。
const DETAILS: &str = "concat_ws('|',email,note,method,sms,payment,login_error,token_error,
                        trial_error,plan,plan_source,plan_error,official_reason)";

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::gpt::model) struct ScopeCheck {
    all: bool,
    roster: String,
    excluded: Vec<String>,
}

#[derive(Serialize)]
pub(in crate::gpt::model) struct ScopeReview {
    roster: String,
    total: usize,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    removed: Vec<String>,
    #[serde(skip)]
    pub(super) page_keys: Option<Arc<[i64]>>,
}

// 仅缓存少量搜索命中的位置，包含不可勾选的账号。超过四页立即丢弃，
// 大范围仍走现有搜索分页，避免为跨页全选另存完整列表。
fn remember(keys: &mut Option<Vec<i64>>, seq: i64) {
    if let Some(rows) = keys {
        if rows.len() < 4 * super::PAGE_SIZE {
            rows.push(seq);
        } else {
            *keys = None;
        }
    }
}

struct Reconciled {
    parts: Blocks,
    removed: Vec<String>,
    page_keys: Option<Arc<[i64]>>,
}

// 单个窗口只保留最后一次勾选。名单不包含账号文本，也不持有数据库连接。
#[derive(Default)]
pub(in crate::gpt::model) struct RosterCache(Mutex<Option<Arc<Snapshot>>>);

struct Snapshot {
    name: String,
    previous: Option<String>,
    total: usize,
    parts: Blocks,
    filter: Option<&'static str>,
    query_key: [u8; 32],
    page_keys: Option<Arc<[i64]>>,
    versions: Option<Versions>,
    file: Option<[u8; 32]>,
    confirmation: Option<preview::Preview>,
}

// 先在同一个读事务内取得 SQLite 快照，再检查文件标记，避免与并发提交交错。
fn locked_file(db: &rusqlite::Transaction<'_>) -> Option<[u8; 32]> {
    db.query_row("SELECT 1 FROM account_counts LIMIT 1", [], |_| Ok(()))
        .ok()?;
    snapshot_key(db, &[])
}

impl RosterCache {
    // 表头只接收数量和名单标记。确认窗口复用同一次遍历中的计数和校验标记。
    pub(in crate::gpt::model) fn preview(
        &self,
        path: &Path,
        scope: BatchScope,
        changes: &Changes,
    ) -> R<serde_json::Value> {
        if !scope.whole_range() {
            return Err("全选范围无效".into());
        }
        let Some(mut db) = open(path, OpenMode::ReadOnly)? else {
            return Ok(serde_json::json!({"total":0}));
        };
        let txn = db.transaction().map_err(sql_error)?;
        let file = if changes.empty() {
            locked_file(&txn)
        } else {
            None
        };
        let query = scope.query.trim().to_lowercase();
        let predicate = PageScope {
            query: &query,
            filter: scope.filter.map(Status::key),
            ..Default::default()
        };
        let (source, args) = predicate.bind_preview(&txn);
        let conjunction = if args.is_empty() { "WHERE" } else { "AND" };
        let mut keys = (!query.is_empty() && changes.empty()).then(Vec::new);
        let extra = if file.is_some() { preview::FIELDS } else { "" };
        let sql = if keys.is_some() {
            format!("SELECT seq,id,CASE WHEN {SELECTABLE} THEN {DETAILS} END{extra} {source} ORDER BY seq DESC")
        } else {
            format!("SELECT seq,id,{DETAILS}{extra} {source} {conjunction} {SELECTABLE} ORDER BY seq DESC")
        };
        let mut stmt = txn.prepare(&sql).map_err(sql_error)?;
        let mut rows = stmt.query(params_from_iter(args)).map_err(sql_error)?;
        let mut members = Builder::default();
        let confirmation = preview::summarize(file.map(|_| now()), |mut batch| {
            while let Some(row) = rows.next().map_err(sql_error)? {
                let seq = row.get(0).map_err(sql_error)?;
                remember(&mut keys, seq);
                let Ok(id) = row.get_ref(1).map_err(sql_error)?.as_str() else {
                    continue;
                };
                if invalid_id(id)
                    || changes.unavailable_for_selection(id)
                    || row.get_ref(2).map_err(sql_error)?.as_str().is_err()
                {
                    continue;
                }
                members.push(seq, id);
                if let Some(buffer) = batch.as_deref_mut() {
                    buffer.push(seq, id, row).map_err(sql_error)?;
                    if buffer.full() {
                        break;
                    }
                }
            }
            Ok(())
        })?;
        let parts = members.finish();
        let (name, total) = blocks::summary(parts.values().rev());
        let snapshot = Snapshot {
            name,
            total,
            parts,
            previous: None,
            filter: predicate.filter,
            query_key: Sha256::digest(query.as_bytes()).into(),
            page_keys: keys.map(Arc::from),
            versions: if changes.empty() {
                Versions::read(&txn)
            } else {
                None
            },
            file,
            confirmation,
        };
        let response = serde_json::json!({"roster":snapshot.name, "total":snapshot.total});
        *self.0.lock().unwrap_or_else(|e| e.into_inner()) = Some(Arc::new(snapshot));
        Ok(response)
    }

    pub(super) fn confirmation(
        &self,
        db: &mut Connection,
        scope: &BatchScope,
        kind: Kind,
    ) -> Option<ScopeSelection> {
        if scope.ids.is_some() {
            return None;
        }
        let prior = self.0.lock().unwrap_or_else(|e| e.into_inner()).clone()?;
        let summary = prior.confirmation.as_ref()?;
        let query = scope.query.trim().to_lowercase();
        let key: [u8; 32] = Sha256::digest(query.as_bytes()).into();
        if prior.filter != scope.filter.map(Status::key) || prior.query_key != key {
            return None;
        }
        let tx = db.transaction().ok()?;
        if locked_file(&tx)? != prior.file? {
            return None;
        }
        summary.selection(
            &tx,
            &prior.parts,
            &scope.excluded,
            kind,
            &prior.name,
            prior.total,
        )
    }

    pub(super) fn review(
        &self,
        db: &Connection,
        check: ScopeCheck,
        request: &PageQuery,
        pending: Option<&Changes>,
    ) -> Option<ScopeReview> {
        let prior = self.0.lock().unwrap_or_else(|e| e.into_inner()).clone()?;
        // 快速翻页可能丢弃前一次回读，旧标记只可对已经收窄的名单再次核对。
        let current = check.roster == prior.name;
        if !current && prior.previous.as_ref() != Some(&check.roster) {
            return None;
        }
        let (filter, query) = if check.all {
            (None, String::new())
        } else {
            (
                request.filter.map(Status::key),
                request.query.trim().to_lowercase(),
            )
        };
        let query_key: [u8; 32] = Sha256::digest(query.as_bytes()).into();
        if prior.filter != filter || prior.query_key != query_key {
            return None;
        }
        let excluded = check.excluded.len();
        let mut changes = None;
        let mut versions = None;
        let mut file = None;
        if pending.is_none() {
            // 在读事务内先取得 SQLite 快照，再读取文件标记，避免与并发提交交错。
            db.query_row("SELECT 1 FROM account_counts LIMIT 1", [], |_| Ok(()))
                .ok()?;
            file = snapshot_key(db, &[]);
            if current && file.is_some() && file == prior.file {
                return prior.unchanged(excluded);
            }
            versions = Versions::read(db);
            if current {
                changes = prior
                    .versions
                    .as_ref()
                    .zip(versions.as_ref())
                    .and_then(|(old, new)| old.changed(new));
            }
        }
        let empty = Changes::default();
        let pending = pending.unwrap_or(&empty);
        // 迟到的上一页、来源不明的修改以及隔离中的资料，一律完整核对。
        let Reconciled {
            parts,
            removed,
            page_keys,
        } = prior
            .reconcile(db, &check, pending, changes.as_deref(), &query)
            .ok()??;
        let (roster, count) = blocks::summary(parts.values().rev());
        let total = count.checked_sub(excluded.checked_sub(removed.len())?)?;
        let next = Snapshot {
            previous: (check.roster != roster).then_some(check.roster),
            name: roster.clone(),
            total: count,
            filter,
            query_key,
            parts,
            versions,
            file,
            // 复核只重算勾选范围，不能把旧的确认数据绑定到新快照。
            confirmation: None,
            page_keys: page_keys.clone(),
        };
        // 旧页读完后不能覆盖另一轮全选刚发布的快照，也不能把旧答复交给新视图。
        let mut guard = self.0.lock().unwrap_or_else(|e| e.into_inner());
        if !guard.as_ref().is_some_and(|s| Arc::ptr_eq(s, &prior)) {
            return None;
        }
        *guard = Some(Arc::new(next));
        Some(ScopeReview {
            roster,
            total,
            removed,
            page_keys,
        })
    }
}

impl Snapshot {
    fn unchanged(&self, excluded: usize) -> Option<ScopeReview> {
        Some(ScopeReview {
            roster: self.name.clone(),
            total: self.total.checked_sub(excluded)?,
            removed: Vec::new(),
            page_keys: self.page_keys.clone(),
        })
    }

    fn reconcile(
        &self,
        db: &Connection,
        check: &ScopeCheck,
        pending: &Changes,
        changed: Option<&[i64]>,
        query: &str,
    ) -> rusqlite::Result<Option<Reconciled>> {
        // 段数过多时顺序扫描更合适。小范围按主键定位，不为每个账号单独查库。
        let partial = changed.filter(|keys| keys.len() <= 64);
        if let Some([]) = partial {
            return Ok(Some(Reconciled {
                parts: self.parts.clone(),
                removed: Vec::new(),
                page_keys: self.page_keys.clone(),
            }));
        }
        let mut excluded: HashSet<_> = check.excluded.iter().map(String::as_str).collect();
        let mut removed = Vec::new();
        let mut page_keys = match partial {
            Some(keys) => self.page_keys.as_ref().map(|rows| {
                rows.iter()
                    .copied()
                    .filter(|seq| keys.binary_search(&(seq >> SHIFT)).is_err())
                    .collect()
            }),
            None => (!query.is_empty() && pending.empty()).then(Vec::new),
        };
        let range = if partial.is_some() {
            "WHERE seq BETWEEN ?3 AND ?4"
        } else {
            ""
        };
        // 始终比较原位置的身份。未命中的位置只需读编号，不必拼接公开文本。
        let matches =
            "(?1 IS NULL OR state=?1) AND (?2='' OR instr(email,?2) OR instr(note_key,?2))";
        let projection = if query.is_empty() {
            format!("{SELECTABLE} AND {matches}, {DETAILS}")
        } else {
            format!("{matches}, CASE WHEN {SELECTABLE} AND {matches} THEN {DETAILS} END")
        };
        let mut stmt = db.prepare(&format!(
            "SELECT seq,id,{projection} FROM accounts {range} ORDER BY seq DESC"
        ))?;
        let mut ids = Names::default();
        let mut next = Builder::default();
        let mut active = None;
        let mut block = None;
        for &key in partial.unwrap_or(&[0]).iter().rev() {
            let mut rows = if partial.is_some() {
                let low = key << SHIFT;
                stmt.query(rusqlite::params![
                    self.filter,
                    query,
                    low,
                    low | ((1i64 << SHIFT) - 1)
                ])?
            } else {
                stmt.query(rusqlite::params![self.filter, query])?
            };
            while let Some(row) = rows.next()? {
                let seq = row.get::<_, i64>(0)?;
                let part = seq >> SHIFT;
                if active != Some(part) {
                    active = Some(part);
                    block = self.parts.get(&part);
                }
                let known = block.is_some_and(|b| b.contains(seq));
                let matched = row.get::<_, bool>(2)?;
                if matched {
                    remember(&mut page_keys, seq);
                }
                let Ok(id) = row.get_ref(1)?.as_str() else {
                    continue;
                };
                if known {
                    ids.push(seq, id);
                }
                let eligible = matched
                    && !invalid_id(id)
                    && !pending.unavailable_for_selection(id)
                    && row.get_ref(3)?.as_str().is_ok();
                if eligible {
                    if !known {
                        return Ok(None);
                    }
                    next.push(seq, id);
                    if partial.is_none() {
                        excluded.remove(id);
                    }
                } else if partial.is_some() && known && excluded.remove(id) {
                    removed.push(id.to_owned());
                }
            }
        }
        let mut parts = next.finish();
        if let Some(keys) = partial {
            // 限于被改动的分段，同时比较旧位置上的所有原始 ID。禁止同编号位置换人。
            let (original, _) =
                blocks::summary(keys.iter().rev().filter_map(|k| self.parts.get(k)));
            if ids.finish() != original {
                return Ok(None);
            }
            let mut combined = self.parts.clone();
            for key in keys {
                combined.remove(key);
            }
            combined.append(&mut parts);
            parts = combined;
        } else {
            if ids.finish() != self.name {
                return Ok(None);
            }
            removed = excluded.into_iter().map(str::to_owned).collect();
        }
        if let Some(keys) = &mut page_keys {
            keys.sort_unstable_by(|a, b| b.cmp(a));
        }
        Ok(Some(Reconciled {
            parts,
            removed,
            page_keys: page_keys.map(Arc::from),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gpt::model::storage::{open, OpenMode};
    use crate::gpt::model::{Database, Kind, Restrictions};
    use serde_json::{json, Value};
    use std::path::Path;

    fn preview(path: &Path, state: &Restrictions, scope: Value, kind: Kind) -> String {
        let plan = state
            .batch_selection(
                path,
                serde_json::from_value(scope.clone()).unwrap(),
                kind,
                false,
            )
            .unwrap();
        let name = plan.roster.unwrap();
        if scope.get("excluded").is_none() {
            let view = state
                .preview_roster(path, serde_json::from_value(scope).unwrap())
                .unwrap();
            assert_eq!(view, json!({"roster":name,"total":plan.total}));
        }
        name
    }

    fn review(path: &Path, state: &Restrictions, name: &str, all: bool, recheck: bool) -> Value {
        let request = json!({"query":" Office ", "filter":"pending","page":2,"recheck":recheck,
            "reviewScope":{"all":all, "roster":name,"excluded":["row-2"]}});
        let data = state
            .page(path, serde_json::from_value(request).unwrap(), false)
            .unwrap();
        assert_eq!(data.accounts.len(), 20);
        serde_json::to_value(&data).unwrap()["scopeReview"].clone()
    }

    fn fixture(path: &Path) -> Connection {
        let db = open(path, OpenMode::CreateIfMissing).unwrap().unwrap();
        db.execute_batch("WITH RECURSIVE x(n) AS (SELECT 1 UNION ALL SELECT n+1 FROM x WHERE n<130)
            INSERT INTO accounts(seq,id,email,note_key) SELECT n,'row-'||n,n||'@example.test','office' FROM x;
            UPDATE accounts SET status='retired' WHERE seq=1;
            UPDATE accounts SET note_key='home' WHERE seq=130;
            UPDATE accounts SET login_error=CAST(x'ff' AS TEXT) WHERE seq=6;
            UPDATE accounts SET session='AAAA', token_value=0 WHERE seq=5;").unwrap();
        db
    }

    #[test]
    #[cfg(windows)]
    fn confirmation_preview_uses_no_account_reads_and_matches_full_selection() {
        use rusqlite::hooks::{AuthAction, AuthContext, Authorization};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("summary.sqlite");
        let db = fixture(&path);
        db.execute_batch(
            "UPDATE accounts SET session='AAAA',token_value=1 WHERE seq BETWEEN 10 AND 15;
            UPDATE accounts SET renewable=1 WHERE seq=10;
            UPDATE accounts SET expires_at=9223372036854775807 WHERE seq IN (11,12);
            UPDATE accounts SET password='AAAA', mfa='AAAA',revision=seq WHERE seq BETWEEN 9 AND 13;
            UPDATE accounts SET token_error=CAST(x'ff' AS TEXT) WHERE seq=16;
            UPDATE accounts SET status='officialDisabled' WHERE seq=17;
            WITH RECURSIVE a(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM a WHERE i<1024)
            INSERT INTO accounts(id,email,note_key,revision)
            SELECT 'long-'||printf('%0123d',i),'long-'||i||'@example.test','',i FROM a;",
        )
        .unwrap();
        let mut reader = open(&path, OpenMode::ReadOnly).unwrap().unwrap();
        reader.authorizer(Some(|ctx: AuthContext<'_>| match ctx.action {
            AuthAction::Read {
                table_name: "accounts",
                ..
            } => Authorization::Deny,
            _ => Authorization::Allow,
        }));
        assert!(reader.prepare("SELECT id FROM accounts").is_err());
        let cache = RosterCache::default();
        let changes = Changes::default();
        for scope in [json!({}), json!({"query":" OFFICE ","filter":"pending"})] {
            let args = || serde_json::from_value(scope.clone()).unwrap();
            let selected = cache.preview(&path, args(), &changes).unwrap();
            assert_eq!(selected.as_object().unwrap().len(), 2);
            // 全部账号要跨多批，筛选子集在当前线程就能处理完。
            assert_eq!(
                selected["total"],
                if scope.get("query").is_none() {
                    1149
                } else {
                    124
                }
            );
            for kind in [Kind::Login, Kind::Trial, Kind::Token] {
                let shown = cache.confirmation(&mut reader, &args(), kind).unwrap();
                let actual =
                    Database::batch_selection(&path, args(), kind, &changes, false, None).unwrap();
                assert_eq!(shown.roster, actual.roster);
                assert_eq!(shown.total, actual.total);
                assert_eq!(shown.needs_login, actual.needs_login);
                assert_eq!(shown.missing_credentials, actual.missing_credentials);
                assert_eq!(shown.existing_sessions, actual.existing_sessions);
                assert_eq!(shown.revision, actual.revision);
                assert!(shown.ids.is_empty());
                let submission =
                    Database::batch_selection(&path, args(), kind, &changes, true, Some(&cache))
                        .unwrap();
                assert_eq!(submission.revision, actual.revision);
                assert_eq!(
                    submission.ids.len(),
                    actual.total - actual.needs_login - actual.missing_credentials
                );
            }
        }
    }

    #[test]
    fn confirmation_preview_guards_scope_identity_and_late_changes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("refresh.sqlite");
        let db = fixture(&path);
        Database::prepare_roster(&path).unwrap();
        let state = Restrictions::default();
        let pick = || {
            state
                .preview_roster(&path, serde_json::from_value(json!({})).unwrap())
                .unwrap()
        };
        let read = |scope: Value, kind| {
            state
                .batch_selection(&path, serde_json::from_value(scope).unwrap(), kind, false)
                .unwrap()
        };
        let selected = pick();
        let before = read(json!({}), Kind::Login);
        assert_eq!(
            read(json!({"excluded":["row-2"]}), Kind::Token).total,
            before.total - 1
        );
        assert_eq!(read(json!({"query":"HOME"}), Kind::Login).total, 1);
        assert_eq!(read(json!({"filter":"retired"}), Kind::Login).total, 0);
        assert_eq!(read(json!({"ids":["row-3"]}), Kind::Login).total, 1);
        db.execute_batch(
            "UPDATE accounts SET password='AAAA',mfa='AAAA',revision=revision+1 WHERE seq=3;",
        )
        .unwrap();
        let edited = read(json!({}), Kind::Login);
        assert_eq!(edited.roster, before.roster);
        assert_ne!(edited.revision, before.revision);
        assert_eq!(edited.missing_credentials + 1, before.missing_credentials);
        let old = selected["roster"].as_str().unwrap();
        assert_eq!(review(&path, &state, old, true, false)["roster"], old);
        assert_eq!(read(json!({}), Kind::Login).revision, edited.revision);
        pick();
        db.execute("UPDATE accounts SET revision=revision+1 WHERE seq=3", [])
            .unwrap();
        let revised = read(json!({}), Kind::Login);
        assert_eq!(revised.total, edited.total);
        assert_eq!(revised.roster, edited.roster);
        assert_ne!(revised.revision, edited.revision);
        pick();
        db.execute(
            "UPDATE accounts SET session='AAAA',token_value=1,renewable=1 WHERE seq=3",
            [],
        )
        .unwrap();
        assert_eq!(read(json!({}), Kind::Trial).needs_login, before.total - 1);
        assert_eq!(read(json!({}), Kind::Login).existing_sessions, 1);
        pick();
        db.execute_batch(
            "UPDATE accounts SET status='retired' WHERE seq=4;
             UPDATE accounts SET status='pending' WHERE seq=1;",
        )
        .unwrap();
        let changed = read(json!({}), Kind::Token);
        assert_eq!(changed.total, before.total);
        assert_ne!(changed.roster, before.roster);
        pick();
        state.isolate("row-3");
        assert_eq!(read(json!({}), Kind::Token).total, before.total - 1);
        assert_eq!(pick()["total"], before.total - 1);
    }

    #[test]
    #[cfg(windows)]
    fn confirmation_exclusions_only_read_affected_ranges() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("excluded.sqlite");
        let mut db = open(&path, OpenMode::CreateIfMissing).unwrap().unwrap();
        db.execute_batch(
            "WITH RECURSIVE a(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM a WHERE i<50000)
             INSERT INTO accounts(seq,id,email,note_key,session,token_value,renewable,password,mfa,revision)
             SELECT i,'v'||i,i||'@example.test',CASE WHEN i%5=2 THEN 'home' ELSE 'office' END,
                 CASE WHEN i%3=0 THEN '' ELSE 'AAAA' END,1,i%2,
                 CASE WHEN i%4=1 THEN '' ELSE 'AAAA' END,'AAAA',i FROM a;
             UPDATE accounts SET status='retired' WHERE seq=3;
             UPDATE accounts SET note=CAST(x'ff' AS TEXT) WHERE seq=4;
             UPDATE accounts SET session='AAAA',token_value=0 WHERE seq=5;"
        ).unwrap();
        let cache = RosterCache::default();
        let changes = Changes::default();
        let work = Arc::new(AtomicUsize::new(0));
        let meter = work.clone();
        db.progress_handler(
            1000,
            Some(move || {
                meter.fetch_add(1, Ordering::Relaxed);
                false
            }),
        );
        for mut q in [json!({}), json!({"query":" OFFICE ","filter":"pending"})] {
            let base = cache
                .preview(&path, serde_json::from_value(q.clone()).unwrap(), &changes)
                .unwrap();
            // 分散在首、中、尾的排除项，含重复、不可选、损坏、超出筛选及不存在的编号。
            q["excluded"] =
                json!(["v1", "v2", "v3", "v4", "v5", "v6", "v25010", "v50000", "v50000", "gone"]);
            let scope = || serde_json::from_value(q.clone()).unwrap();
            for kind in [Kind::Login, Kind::Token, Kind::Trial] {
                work.store(0, Ordering::Relaxed);
                let local = cache
                    .confirmation(&mut db, &scope(), kind)
                    .expect("少量取消勾选无需重新扫描名单");
                assert!(work.load(Ordering::Relaxed) < 90, "只允许读取受影响的小段");
                let full =
                    Database::batch_selection(&path, scope(), kind, &changes, false, None).unwrap();
                let verified =
                    Database::batch_selection(&path, scope(), kind, &changes, true, Some(&cache))
                        .unwrap();
                assert_eq!(
                    local.total,
                    base["total"].as_u64().unwrap() as usize
                        - if q.get("query").is_some() { 4 } else { 5 }
                );
                assert_eq!(local.roster, full.roster);
                assert_eq!(local.total, full.total);
                assert_eq!(local.needs_login, full.needs_login);
                assert_eq!(local.existing_sessions, full.existing_sessions);
                assert_eq!(local.missing_credentials, full.missing_credentials);
                assert_eq!(local.revision, full.revision);
                assert_eq!(local.revision, verified.revision);
                assert!(local.ids.is_empty());
                assert_eq!(
                    verified.ids.len(),
                    local.total - local.missing_credentials - local.needs_login
                );
                let omitted: BatchScope = scope();
                assert!(!verified.ids.iter().any(|id| omitted.excluded.contains(id)));
            }
            let totals = base["total"].as_u64().unwrap() as usize;
            q["excluded"] = json!([]);
            let all = cache
                .confirmation(&mut db, &serde_json::from_value(q).unwrap(), Kind::Login)
                .unwrap();
            assert_eq!(all.total, totals);
        }
    }

    #[test]
    #[cfg(windows)]
    fn confirmation_exclusions_share_one_adjustment_across_dialogs() {
        use rusqlite::hooks::{AuthAction, AuthContext, Authorization};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("dialogs.sqlite");
        let db = fixture(&path);
        db.execute_batch(
            "UPDATE accounts SET session='AAAA',token_value=1,renewable=0 WHERE seq IN(3,7);
             UPDATE accounts SET password='AAAA',mfa='AAAA' WHERE seq IN(2,3,7);
             INSERT INTO accounts(seq,id,email,note_key) VALUES(4000,'other','far@example.test','');"
        ).unwrap();
        let changes = Changes::default();
        let cache = RosterCache::default();
        let scope = |ids: &[&str]| serde_json::from_value(json!({"excluded":ids})).unwrap();
        cache.preview(&path, scope(&[]), &changes).unwrap();
        let mut reader = open(&path, OpenMode::ReadOnly).unwrap().unwrap();
        let ids = &["row-3", "row-2", "other"];
        let plan = cache
            .confirmation(&mut reader, &scope(ids), Kind::Token)
            .unwrap();
        reader.authorizer(Some(|ctx: AuthContext<'_>| match ctx.action {
            AuthAction::Read {
                table_name: "accounts",
                ..
            } => Authorization::Deny,
            _ => Authorization::Allow,
        }));
        // 同一组取消项无论顺序，后续确认框都不应再打开账号表。
        for kind in [Kind::Trial, Kind::Login, Kind::Token] {
            let view = cache
                .confirmation(
                    &mut reader,
                    &scope(&["other", "row-2", "row-3", "row-2"]),
                    kind,
                )
                .unwrap();
            let full =
                Database::batch_selection(&path, scope(ids), kind, &changes, false, None).unwrap();
            assert_eq!(view.total, plan.total);
            assert_eq!(view.revision, full.revision);
            assert_eq!(view.missing_credentials, full.missing_credentials);
            assert_eq!(view.existing_sessions, full.existing_sessions);
            assert_eq!(view.needs_login, full.needs_login);
        }
        assert!(cache
            .confirmation(
                &mut reader,
                &scope(&["row-3", "row-7", "other"]),
                Kind::Token
            )
            .is_none());
        assert!(cache
            .confirmation(&mut reader, &scope(&[]), Kind::Token)
            .is_some());
        db.execute("UPDATE accounts SET revision=revision+1 WHERE seq=7", [])
            .unwrap();
        assert!(cache
            .confirmation(&mut reader, &scope(ids), Kind::Login)
            .is_none());
    }

    #[test]
    fn confirmation_exclusions_fall_back_without_losing_any_selections() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sparse.sqlite");
        let db = open(&path, OpenMode::CreateIfMissing).unwrap().unwrap();
        db.execute_batch(
            "WITH RECURSIVE x(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM x WHERE i<8300)
             INSERT INTO accounts(seq,id,email,note_key)
             SELECT i*512,'s'||i,i||'@example.test',CASE WHEN i<=1500 THEN 'small' ELSE '' END FROM x;"
        ).unwrap();
        let state = Restrictions::default();
        // 原范围非常稀疏、取消项分散在许多段、取消项很多，均应与直接核对一致。
        for (query, total, omitted) in [("", 8300, 1), ("small", 1500, 65), ("small", 1500, 1025)] {
            let selection = state
                .preview_roster(
                    &path,
                    serde_json::from_value(json!({"query":query})).unwrap(),
                )
                .unwrap();
            let ids: Vec<_> = (1..=omitted).map(|i| format!("s{i}")).collect();
            let scope = || serde_json::from_value(json!({"query":query,"excluded":ids})).unwrap();
            let plan = state
                .batch_selection(&path, scope(), Kind::Token, false)
                .unwrap();
            let checked = state
                .batch_selection(&path, scope(), Kind::Token, true)
                .unwrap();
            assert_eq!(selection["total"], total);
            assert_eq!(plan.total, total - omitted);
            assert_eq!(plan.needs_login, plan.total);
            assert_eq!(plan.roster.as_deref(), selection["roster"].as_str());
            assert_eq!(plan.revision, checked.revision);
        }
    }

    #[test]
    fn confirmation_exclusions_handle_empty_parts_reselection_and_edits() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("recheck.sqlite");
        let db = open(&path, OpenMode::CreateIfMissing).unwrap().unwrap();
        db.execute_batch(
            "INSERT INTO accounts(seq,id,email,note_key) VALUES
             (1,'first','first@example.test',''),(1024,'second','second@example.test',''),
             (1025,'third','third@example.test',''),(5000,'last','last@example.test','');",
        )
        .unwrap();
        let state = Restrictions::default();
        let all = state
            .preview_roster(&path, serde_json::from_value(json!({})).unwrap())
            .unwrap();
        let read = |omitted: &[&str], collect| {
            state
                .batch_selection(
                    &path,
                    serde_json::from_value(json!({"excluded":omitted})).unwrap(),
                    Kind::Login,
                    collect,
                )
                .unwrap()
        };
        let original = read(&[], false);
        let omitted = &["second", "third"];
        let partial = read(omitted, false);
        assert_eq!(partial.total, 2);
        assert_eq!(partial.roster.as_deref(), all["roster"].as_str());
        assert_eq!(partial.revision, read(omitted, true).revision);
        assert_eq!(
            partial.revision,
            read(&["third", "second", "second"], false).revision
        );
        assert_ne!(partial.revision, read(&["second", "last"], false).revision);
        let none = &["first", "second", "third", "last"];
        assert_eq!(read(none, false).total, 0);
        assert_eq!(read(none, false).revision, read(none, true).revision);
        assert_eq!(read(&[], false).revision, original.revision);
        db.execute("UPDATE accounts SET revision=1 WHERE id='second'", [])
            .unwrap();
        assert_eq!(read(omitted, false).revision, partial.revision);
        db.execute("UPDATE accounts SET revision=1 WHERE id='first'", [])
            .unwrap();
        assert_ne!(read(omitted, false).revision, partial.revision);
    }

    #[test]
    fn roster_review_tracking_is_lazy_and_adds_no_indexes() {
        crate::data_location::with_sandbox_runtime(|app| {
            let path = app.storage.with_gpt(|path| Ok(path.to_owned())).unwrap();
            let db = fixture(&path);
            let indexes = || {
                db.query_row(
                    "SELECT count(*) FROM sqlite_schema WHERE type='index'",
                    [],
                    |r| r.get::<_, usize>(0),
                )
                .unwrap()
            };
            let before = indexes();
            let read = |request| crate::gpt::test_request(app, request).unwrap();
            read(json!({"action":"list","page":1}));
            read(json!({"action":"batchPreview","kind":"login","scope":{"ids":["row-2"]}}));
            assert!(
                Versions::read(&db).is_none(),
                "普通页面和手动勾选不安装标记"
            );
            let all = json!({"action":"batchPreview","kind":"token","scope":{},"rosterOnly":true});
            let first = read(all.clone());
            let version = Versions::read(&db).unwrap();
            assert_eq!(indexes(), before);
            assert_eq!(read(all), first);
            db.execute("UPDATE accounts SET login_at=3 WHERE seq=9", [])
                .unwrap();
            assert_eq!(version.changed(&Versions::read(&db).unwrap()), Some(vec![]));
            db.execute("UPDATE accounts SET status='retired' WHERE seq=9", [])
                .unwrap();
            assert_eq!(
                version.changed(&Versions::read(&db).unwrap()),
                Some(vec![0])
            );
        })
    }

    #[test]
    fn roster_review_desktop_commands_keep_list_and_confirmation_in_sync() {
        crate::data_location::with_sandbox_runtime(|app| {
            let path = app.storage.with_gpt(|path| Ok(path.to_owned())).unwrap();
            let db = fixture(&path);
            let read = |request| crate::gpt::test_request(app, request).unwrap();
            let selected = read(json!({
                "action":"batchPreview","kind":"token","scope":{},"rosterOnly":true
            }));
            assert_eq!(selected["total"], 127);
            assert_eq!(selected.as_object().unwrap().len(), 2);
            db.execute("UPDATE accounts SET status='retired' WHERE seq=3", [])
                .unwrap();
            let view = read(json!({
                "action":"list","page":2,"filter":"pending",
                "reviewScope":{"all":true,"roster":selected["roster"],"excluded":["row-2"]}
            }));
            assert_eq!(view["accounts"].as_array().unwrap().len(), 20);
            assert_eq!(view["scopeReview"]["total"], 125);
            for kind in ["login", "token", "trial"] {
                let confirmation = read(json!({
                    "action":"batchPreview","kind":kind,"scope":{"excluded":["row-2"]}
                }));
                assert_eq!(view["scopeReview"]["total"], confirmation["total"]);
                assert_eq!(view["scopeReview"]["roster"], confirmation["roster"]);
                assert!(confirmation["revision"].is_string());
            }
        })
    }

    #[test]
    fn roster_review_honors_filter_exclusions_and_rejects_expansion() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("local.sqlite");
        let db = fixture(&path);
        db.execute_batch(concat!(
            include_str!("../subscriptions.sql"),
            "\n",
            include_str!("../subscriptions/account_changed.sql")
        ))
        .unwrap();
        let state = Restrictions::default();
        let scope = json!({"query":"office","filter":"pending"});
        let name = preview(&path, &state, scope.clone(), Kind::Token);
        assert_eq!(
            review(&path, &state, &name, false, false),
            json!({"roster":name,"total":125})
        );
        let mut omitted = scope.clone();
        omitted["excluded"] = json!(["row-2"]);
        assert_eq!(preview(&path, &state, omitted, Kind::Login), name);
        db.execute_batch("UPDATE accounts SET note_key='home' WHERE seq IN (2,3,64,65);")
            .unwrap();
        let changed = review(&path, &state, &name, false, false);
        assert_eq!(changed["total"], 122);
        assert_eq!(changed["removed"], json!(["row-2"]));
        let next = changed["roster"].as_str().unwrap();
        assert_ne!(next, name);
        // 上一次翻页可能已经被窗口丢弃。重复提交旧标记仍只能得到原名单的子集。
        assert_eq!(review(&path, &state, &name, false, false), changed);
        let q = json!({"query":"office","filter":"pending","reviewScope":{
            "all":false,"roster":next,"excluded":[]
        }});
        let data = state
            .page(&path, serde_json::from_value(q).unwrap(), false)
            .unwrap();
        assert_eq!(
            serde_json::to_value(data).unwrap()["scopeReview"],
            json!({"roster":next,"total":122})
        );
        assert_eq!(preview(&path, &state, scope, Kind::Trial), next);
        db.execute_batch(
            "UPDATE accounts SET note_key='home' WHERE seq IN (4,7);
                          UPDATE accounts SET note_key='office' WHERE seq=130;",
        )
        .unwrap();
        assert_eq!(review(&path, &state, next, false, false), Value::Null);
    }

    #[test]
    fn roster_review_agrees_with_preview_for_isolation_and_empty_ranges() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("local.sqlite");
        let _db = fixture(&path);
        let state = Restrictions::default();
        let original = preview(&path, &state, json!({}), Kind::Token);
        state.isolate("row-2");
        state.isolate("row-4");
        let changed = review(&path, &state, &original, true, false);
        assert_eq!(changed["total"], 125);
        assert_eq!(changed["removed"], json!(["row-2"]));
        for kind in [Kind::Login, Kind::Token, Kind::Trial] {
            assert_eq!(preview(&path, &state, json!({}), kind), changed["roster"]);
        }
        for scope in [json!({"filter":"retired"}), json!({"query":"no-matches"})] {
            let view = state
                .preview_roster(&path, serde_json::from_value(scope).unwrap())
                .unwrap();
            assert_eq!(view["total"], 0);
        }
        for scope in [json!({"ids":["row-3"]}), json!({"excluded":["row-3"]})] {
            assert!(state
                .preview_roster(&path, serde_json::from_value(scope).unwrap())
                .is_err());
        }
    }

    #[test]
    fn roster_review_rejects_spliced_corrupt_text_and_same_position_replacement() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("local.sqlite");
        let db = fixture(&path);
        db.execute_batch(concat!(
            include_str!("../subscriptions.sql"),
            "\n",
            include_str!("../subscriptions/account_changed.sql")
        ))
        .unwrap();
        let state = Restrictions::default();
        let name = preview(&path, &state, json!({}), Kind::Token);
        // 相邻字段拼起来是合法的 UTF-8，单个字段必须分别隔离。
        db.execute_batch(
            "UPDATE accounts SET note=CAST(x'e4' AS TEXT),method=CAST(x'b8ad' AS TEXT) WHERE seq=3;
             UPDATE accounts SET official_reason=CAST(x'00ff' AS TEXT) WHERE seq=4;",
        )
        .unwrap();
        let review_data = review(&path, &state, &name, true, true);
        assert_eq!(review_data["total"], 124);
        let old = review_data["roster"].as_str().unwrap();
        assert_eq!(preview(&path, &state, json!({}), Kind::Token), old);
        db.execute_batch("UPDATE accounts SET id='other' WHERE seq=7;")
            .unwrap();
        assert_eq!(review(&path, &state, old, true, true), Value::Null);
    }

    #[test]
    fn roster_review_handles_hidden_and_same_count_changes_without_settings() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("local.sqlite");
        let db = fixture(&path);
        let state = Restrictions::default();
        let name = preview(&path, &state, json!({}), Kind::Token);
        db.execute_batch("UPDATE accounts SET status='officialDisabled' WHERE seq=130;")
            .unwrap();
        let changed = review(&path, &state, &name, true, true);
        assert_eq!(changed["total"], 125);
        let next = changed["roster"].as_str().unwrap();
        db.execute_batch(
            "UPDATE accounts SET status='pending' WHERE seq=1;
                          UPDATE accounts SET status='retired' WHERE seq=3;",
        )
        .unwrap();
        assert_eq!(review(&path, &state, next, true, true), Value::Null);
        let old = preview(&path, &state, json!({}), Kind::Token);
        db.execute_batch("UPDATE accounts SET id='new-id' WHERE seq=4;")
            .unwrap();
        assert_eq!(review(&path, &state, &old, true, true), Value::Null);
    }

    #[test]
    fn roster_review_limits_work_to_modified_ranges_and_keeps_exclusions() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("range.sqlite");
        let db = open(&path, OpenMode::CreateIfMissing).unwrap().unwrap();
        db.execute_batch(
            "WITH RECURSIVE a(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM a WHERE i<45000)
             INSERT INTO accounts(id,email,note_key) SELECT 'v'||i,i||'@example.test','' FROM a;",
        )
        .unwrap();
        Database::prepare_roster(&path).unwrap();
        let cache = RosterCache::default();
        let original = cache
            .preview(
                &path,
                serde_json::from_value(json!({})).unwrap(),
                &Changes::default(),
            )
            .unwrap();
        db.execute_batch("UPDATE accounts SET status='retired' WHERE seq IN(1,4096,4097);")
            .unwrap();
        let work = Arc::new(AtomicUsize::new(0));
        let meter = work.clone();
        db.progress_handler(
            1000,
            Some(move || {
                meter.fetch_add(1, Ordering::Relaxed);
                false
            }),
        );
        let check = || ScopeCheck {
            all: true,
            roster: original["roster"].as_str().unwrap().to_owned(),
            excluded: vec!["v4096".into(), "v44000".into()],
        };
        let q = PageQuery::default();
        let updated = cache.review(&db, check(), &q, None).unwrap();
        assert_eq!(updated.total, 44996);
        assert_eq!(updated.removed, ["v4096"]);
        let steps = work.load(Ordering::Relaxed);
        assert!(
            steps < 300,
            "两段变化不应重扫整库，执行了约 {steps} 千条指令"
        );
        db.progress_handler(0, None::<fn() -> bool>);
        let repeated = cache.review(&db, check(), &q, None).unwrap();
        assert_eq!(updated.roster, repeated.roster);
        assert_eq!(updated.total, repeated.total);
        assert_eq!(updated.removed, repeated.removed);
        let plan = Database::batch_selection(
            &path,
            serde_json::from_value(json!({"excluded":["v44000"]})).unwrap(),
            Kind::Token,
            &Changes::default(),
            false,
            None,
        )
        .unwrap();
        assert_eq!(plan.roster.as_deref(), Some(updated.roster.as_str()));
        assert_eq!(plan.total, updated.total);
    }

    #[test]
    fn roster_review_detects_hidden_changes_when_search_counts_stay_equal() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("hidden.sqlite");
        let db = fixture(&path);
        Database::prepare_roster(&path).unwrap();
        db.execute_batch(concat!(
            include_str!("../subscriptions.sql"),
            "\n",
            include_str!("../subscriptions/account_changed.sql")
        ))
        .unwrap();
        let state = Restrictions::default();
        let original = preview(&path, &state, json!({}), Kind::Token);
        db.execute_batch(
            "UPDATE accounts SET trial_error=CAST(x'ff' AS TEXT) WHERE seq=3;
                          UPDATE accounts SET session='AAAA',token_value=0 WHERE seq=7;",
        )
        .unwrap();
        let change = review(&path, &state, &original, true, false);
        assert_eq!(change["total"], 124);
        let now = change["roster"].as_str().unwrap();
        assert_eq!(now, preview(&path, &state, json!({}), Kind::Token));
        db.execute_batch("UPDATE accounts SET id='changed' WHERE seq=4;")
            .unwrap();
        assert_eq!(review(&path, &state, now, true, false), Value::Null);
    }

    #[test]
    fn roster_review_sparse_search_keeps_visible_rows_separate_from_selected_rows() {
        use crate::gpt::model::AccountList;
        use std::sync::atomic::{AtomicUsize, Ordering};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("search.sqlite");
        let db = open(&path, OpenMode::CreateIfMissing).unwrap().unwrap();
        db.execute_batch(
            "WITH RECURSIVE a(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM a WHERE i<25000)
             INSERT INTO accounts(id,email,note_key) SELECT 's'||i,i||'@example.test',
                 CASE WHEN i<=25 THEN 'needle' ELSE '' END FROM a;
             UPDATE accounts SET status='retired' WHERE seq=5;
             UPDATE accounts SET trial_error=CAST(x'ff' AS TEXT) WHERE seq=6;",
        )
        .unwrap();
        Database::prepare_roster(&path).unwrap();
        let cache = RosterCache::default();
        let first = cache
            .preview(
                &path,
                serde_json::from_value(json!({"query":"needle"})).unwrap(),
                &Changes::default(),
            )
            .unwrap();
        assert_eq!(first["total"], 23);
        db.execute_batch(
            "UPDATE accounts SET status='officialDisabled' WHERE seq=23;
            UPDATE accounts SET note_key='other' WHERE seq=2;
            UPDATE accounts SET note='Fresh' WHERE seq=24;",
        )
        .unwrap();
        let steps = Arc::new(AtomicUsize::new(0));
        let counter = steps.clone();
        db.progress_handler(
            1000,
            Some(move || {
                counter.fetch_add(1, Ordering::Relaxed);
                false
            }),
        );
        let mut name = first["roster"].as_str().unwrap().to_owned();
        for page in [1, 2] {
            let request = PageQuery {
                page,
                query: " NeeDLe ".into(),
                ..Default::default()
            };
            let check = ScopeCheck {
                all: false,
                roster: name,
                excluded: vec!["s3".into()],
            };
            let reviewed = cache.review(&db, check, &request, None).unwrap();
            name = reviewed.roster.clone();
            assert_eq!(reviewed.total, 20);
            assert_eq!(
                serde_json::to_value(&reviewed)
                    .unwrap()
                    .as_object()
                    .unwrap()
                    .len(),
                2
            );
            let mut list = AccountList {
                timing: None,
                reviewed: None,
                scope_review: Some(reviewed),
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
            list.load(&db, request, None, None).unwrap();
            let data = serde_json::to_value(&list).unwrap();
            assert_eq!(data["matched"], 24);
            assert_eq!(data["pages"], 2);
            if page == 1 {
                assert_eq!(data["accounts"][1]["note"], "Fresh");
                assert_eq!(data["accounts"][2]["status"], "officialDisabled");
            } else {
                assert_eq!(data["accounts"].as_array().unwrap().len(), 4);
                assert_eq!(data["accounts"][0]["id"], "s5");
                assert_eq!(data["accounts"][3]["id"], "s1");
            }
            assert!(
                steps.load(Ordering::Relaxed) < 20,
                "翻页时不应为少数搜索结果重扫全部地址"
            );
        }
    }

    #[test]
    fn roster_review_rejects_swaps_across_blocks_and_reused_positions() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("swaps.sqlite");
        let db = fixture(&path);
        db.execute_batch(
            "INSERT INTO accounts(seq,id,email,note_key,status)
              VALUES(6000,'far','far@example.test','office','retired');",
        )
        .unwrap();
        Database::prepare_roster(&path).unwrap();
        let state = Restrictions::default();
        let old = preview(&path, &state, json!({}), Kind::Token);
        db.execute_batch(
            "UPDATE accounts SET status='retired' WHERE seq=3;
                          UPDATE accounts SET status='pending' WHERE seq=6000;",
        )
        .unwrap();
        assert_eq!(review(&path, &state, &old, true, false), Value::Null);
        let current = preview(&path, &state, json!({}), Kind::Token);
        assert_ne!(old, current);
        db.execute_batch("DELETE FROM accounts WHERE seq=6000;
              INSERT INTO accounts(seq,id,email,note_key) VALUES(6000,'reused','again@example.test','office');").unwrap();
        assert_eq!(review(&path, &state, &current, true, false), Value::Null);
    }

    #[test]
    fn roster_review_search_key_limit_never_truncates_the_next_page() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("limit.sqlite");
        let db = fixture(&path);
        db.execute_batch("UPDATE accounts SET note_key='find' WHERE seq<=80;")
            .unwrap();
        Database::prepare_roster(&path).unwrap();
        let state = Restrictions::default();
        let selected = preview(&path, &state, json!({"query":"find"}), Kind::Token);
        // 第 81 个搜索结果不可勾选。应增加一页，但已选数量和名单不变。
        db.execute(
            "UPDATE accounts SET status='retired',note_key='find' WHERE seq=81",
            [],
        )
        .unwrap();
        let request = json!({"query":"find","page":5,"reviewScope":{"all":false,"roster":selected,"excluded":[]}});
        let page = state
            .page(&path, serde_json::from_value(request).unwrap(), false)
            .unwrap();
        let data = serde_json::to_value(page).unwrap();
        assert_eq!(data["matched"], 81);
        assert_eq!(data["pages"], 5);
        assert_eq!(data["accounts"][0]["id"], "row-1");
        assert_eq!(data["scopeReview"], json!({"roster":selected,"total":77}));
    }

    #[test]
    fn roster_review_distrusts_replaced_tracking_trigger() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("replaced.sqlite");
        let db = fixture(&path);
        Database::prepare_roster(&path).unwrap();
        db.execute_batch(
            "DROP TRIGGER roster_changed;
            CREATE TRIGGER roster_changed AFTER UPDATE ON accounts BEGIN SELECT 1; END;",
        )
        .unwrap();
        let state = Restrictions::default();
        let old = preview(&path, &state, json!({}), Kind::Token);
        db.execute("UPDATE accounts SET status='retired' WHERE seq=3", [])
            .unwrap();
        assert_eq!(review(&path, &state, &old, true, false)["total"], 125);
    }
}
