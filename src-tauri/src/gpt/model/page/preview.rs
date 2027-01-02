//! 只供跨页全选后的确认窗口。结果中不保留账号、凭据或可提交的 ID 列表。
use super::{
    blocks::Blocks,
    revision::{Revision, Stamp, SHIFT},
    versions::SHIFT as ROSTER_SHIFT,
    Kind, ScopeSelection, R,
};
use crate::gpt::now;
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, sync::Mutex};

#[derive(Clone, Copy, Default)]
struct Counts {
    needs_login: usize,
    expired: usize,
    missing: usize,
    existing: usize,
    observed_at: u64,
    next_expiry: Option<u64>,
    removed: usize,
}

impl Counts {
    fn exclude(&mut self, fields: Fields) -> Option<()> {
        self.removed += 1;
        self.needs_login = self.needs_login.checked_sub(usize::from(!fields.session))?;
        self.expired = self
            .expired
            .checked_sub(usize::from(fields.expired(self.observed_at)))?;
        self.missing = self.missing.checked_sub(usize::from(!fields.complete))?;
        self.existing = self
            .existing
            .checked_sub(usize::from(fields.complete && fields.session))?;
        Some(())
    }
}

struct Builder {
    counts: Counts,
    token: Revision,
    trial: Option<Revision>,
    login: Revision,
}

impl Builder {
    fn new(at: u64) -> Self {
        Self {
            counts: Counts {
                observed_at: at,
                ..Counts::default()
            },
            token: Revision::new(Kind::Token, true),
            trial: None,
            login: Revision::new(Kind::Login, true),
        }
    }

    fn push(&mut self, seq: i64, id: &str, fields: Fields) {
        let c = &mut self.counts;
        if let Some(t) = fields.deadline.filter(|&t| t > c.observed_at) {
            c.next_expiry = Some(c.next_expiry.map_or(t, |next| next.min(t)));
        }
        c.needs_login += usize::from(!fields.session);
        c.expired += usize::from(fields.expired(c.observed_at));
        c.missing += usize::from(!fields.complete);
        c.existing += usize::from(fields.complete && fields.session);
        self.record(seq, id, fields);
    }

    fn record(&mut self, seq: i64, id: &str, fields: Fields) {
        let expired = fields.expired(self.counts.observed_at);
        // 首次出现试用与 Token 结果不同的行，才分离两份校验标记。
        if expired && self.trial.is_none() {
            self.trial = Some(self.token.clone());
        }
        self.token
            .push(Some(seq), id, u8::from(!fields.session), None);
        if let Some(trial) = &mut self.trial {
            trial.push(Some(seq), id, u8::from(!fields.session || expired), None);
        }
        self.login.push(
            Some(seq),
            id,
            if fields.complete { 0 } else { 2 },
            Some(fields.revision),
        );
    }

    fn finish(self) -> Summary {
        Summary {
            counts: self.counts,
            token: self.token.finish(),
            trial: self.trial.map(Revision::finish),
            login: self.login.finish(),
        }
    }
}

// 一份原始摘要和最近一次改选的汇总。后者只保留计数和最终校验值，不复制分段。
pub(super) struct Preview {
    full: Summary,
    recent: Mutex<Option<([u8; 32], Summary)>>,
}

impl Preview {
    pub(super) fn selection(
        &self,
        db: &rusqlite::Transaction<'_>,
        members: &Blocks,
        excluded: &[String],
        kind: Kind,
        roster: &str,
        total: usize,
    ) -> Option<ScopeSelection> {
        let view = |summary: &Summary| summary.selection(kind, now(), roster, total);
        if excluded.is_empty() {
            return view(&self.full);
        }
        // 限制临时分配，超出时走原来的顺序核对。筛选和文件标记已由调用方验证。
        if excluded.len() > MAX_EXCLUSIONS
            || self.full.token.segments.is_none()
            || excluded.iter().any(|id| id.contains('\0'))
            || !self.full.valid_at(kind, now())
        {
            return None;
        }
        let mut ids: Vec<_> = excluded.iter().map(String::as_str).collect();
        ids.sort_unstable();
        ids.dedup();
        let picks = serde_json::to_string(&ids).ok()?;
        let key: [u8; 32] = Sha256::digest(picks.as_bytes()).into();
        {
            let recent = self.recent.lock().unwrap_or_else(|e| e.into_inner());
            if let Some((_, summary)) = recent.as_ref().filter(|(saved, _)| *saved == key) {
                return view(summary);
            }
        }
        let groups = affected_ranges(db, members, &picks)?;
        if groups.is_empty() {
            return view(&self.full);
        }
        let adjusted = self.full.excluding(db, members, groups)?;
        let result = view(&adjusted)?;
        *self.recent.lock().unwrap_or_else(|e| e.into_inner()) = Some((key, adjusted));
        Some(result)
    }
}

struct Summary {
    counts: Counts,
    token: Stamp,
    trial: Option<Stamp>,
    login: Stamp,
}

impl Summary {
    fn stamp(&self, kind: Kind) -> &Stamp {
        match kind {
            Kind::Login => &self.login,
            Kind::Token => &self.token,
            Kind::Trial => self.trial.as_ref().unwrap_or(&self.token),
        }
    }

    // 即使完全没有数据库写入，试用的跳过状态也会随时钟改变。
    fn valid_at(&self, kind: Kind, at: u64) -> bool {
        kind != Kind::Trial
            || (at >= self.counts.observed_at && self.counts.next_expiry.is_none_or(|t| at < t))
    }

    fn selection(&self, kind: Kind, at: u64, roster: &str, total: usize) -> Option<ScopeSelection> {
        if !self.valid_at(kind, at) {
            return None;
        }
        let c = &self.counts;
        let (needs_login, missing_credentials, existing_sessions) = match kind {
            Kind::Login => (0, c.missing, c.existing),
            Kind::Token => (c.needs_login, 0, 0),
            Kind::Trial => (c.needs_login + c.expired, 0, 0),
        };
        Some(ScopeSelection {
            total: total.checked_sub(c.removed)?,
            needs_login,
            missing_credentials,
            existing_sessions,
            revision: self.stamp(kind).hex(),
            ids: Vec::new(),
            roster: Some(roster.to_owned()),
        })
    }

    // 只重算改选涉及的段。所有类型共用一次读取，保留未改选行原来的顺序和修订号。
    fn excluding(
        &self,
        db: &rusqlite::Transaction<'_>,
        members: &Blocks,
        mut affected: BTreeMap<i64, Vec<i64>>,
    ) -> Option<Self> {
        let token = self.token.segments.as_ref()?;
        let login = self.login.segments.as_ref()?;
        let trial = self.stamp(Kind::Trial).segments.as_ref()?;
        let mut builder = Builder {
            counts: self.counts,
            token: Revision::new(Kind::Token, false),
            trial: self
                .trial
                .as_ref()
                .map(|_| Revision::new(Kind::Trial, false)),
            login: Revision::new(Kind::Login, false),
        };
        let sql = format!(
            "SELECT seq,id{FIELDS} FROM accounts WHERE seq BETWEEN ?1 AND ?2 ORDER BY seq DESC"
        );
        let mut stmt = db.prepare(&sql).ok()?;
        for (index, &part) in token.iter().enumerate() {
            let Some(mut omitted) = affected.remove(&part.key) else {
                builder.token.reuse(part);
                builder.login.reuse(*login.get(index)?);
                if let Some(revision) = &mut builder.trial {
                    revision.reuse(*trial.get(index)?);
                }
                continue;
            };
            let first = part.key << SHIFT;
            let last = first | ((1i64 << SHIFT) - 1);
            let block = members.get(&(first >> ROSTER_SHIFT))?;
            let mut rows = stmt.query([first, last]).ok()?;
            while let Some(row) = rows.next().ok()? {
                let seq: i64 = row.get(0).ok()?;
                if !block.contains(seq) {
                    continue;
                }
                let fields = Fields::read(row, 2).ok()?;
                if omitted.last() == Some(&seq) {
                    omitted.pop();
                    builder.counts.exclude(fields)?;
                } else {
                    let id = row.get_ref(1).ok()?.as_str().ok()?;
                    builder.record(seq, id, fields);
                }
            }
            if !omitted.is_empty() {
                return None;
            }
        }
        affected.is_empty().then(|| builder.finish())
    }
}

// 这是选择读取方式的阈值，不限制用户可取消的数量。
const MAX_EXCLUSIONS: usize = 1024;
const MAX_CHANGED_RANGES: usize = 64;

// 只按被取消的 ID 查现有唯一索引。重复项、范围外的行和不可选行不扣减。
// 限制临时分配和随机读取；大量分散改选沿用顺序核对。
fn affected_ranges(
    db: &rusqlite::Transaction<'_>,
    members: &Blocks,
    picks: &str,
) -> Option<BTreeMap<i64, Vec<i64>>> {
    let mut stmt = db
        .prepare("SELECT a.seq FROM json_each(?1) AS x CROSS JOIN accounts AS a WHERE a.id=x.value")
        .ok()?;
    let mut rows = stmt.query([picks]).ok()?;
    let mut groups = BTreeMap::<i64, Vec<i64>>::new();
    while let Some(row) = rows.next().ok()? {
        let seq: i64 = row.get(0).ok()?;
        if members
            .get(&(seq >> ROSTER_SHIFT))
            .is_some_and(|b| b.contains(seq))
        {
            groups.entry(seq >> SHIFT).or_default().push(seq);
            if groups.len() > MAX_CHANGED_RANGES {
                return None;
            }
        }
    }
    // ID 已去重。每段按倒序读出，弹出末尾的序号即可。
    for keys in groups.values_mut() {
        keys.sort_unstable();
    }
    Some(groups)
}

const _: () = assert!(SHIFT <= ROSTER_SHIFT);

// 只使用会话、资料是否齐全、不能续期的截止时间和修订号。
pub(super) const FIELDS: &str = ",has_session,has_password AND has_mfa,
    CASE WHEN has_session AND NOT renewable THEN expires_at END,revision";

struct Fields {
    session: bool,
    complete: bool,
    deadline: Option<u64>,
    revision: u64,
}
impl Fields {
    fn read(row: &rusqlite::Row<'_>, start: usize) -> rusqlite::Result<Self> {
        Ok(Self {
            session: row.get(start)?,
            complete: row.get(start + 1)?,
            deadline: row.get(start + 2)?,
            revision: row.get(start + 3)?,
        })
    }
    fn expired(&self, at: u64) -> bool {
        self.deadline.is_some_and(|t| t <= at)
    }
}

// 每批只暂存内部编号和用于计数的字段。公开文本在读取线程中完成校验。
const CHUNK: usize = 512;

#[derive(Default)]
pub(super) struct Rows {
    ids: String,
    entries: Vec<Entry>,
}

struct Entry {
    end: usize,
    seq: i64,
    fields: Fields,
}

impl Rows {
    pub(super) fn full(&self) -> bool {
        self.entries.len() == CHUNK
    }

    pub(super) fn push(
        &mut self,
        seq: i64,
        id: &str,
        row: &rusqlite::Row<'_>,
    ) -> rusqlite::Result<()> {
        self.ids.push_str(id);
        self.entries.push(Entry {
            end: self.ids.len(),
            seq,
            fields: Fields::read(row, 3)?,
        });
        Ok(())
    }
}

impl Builder {
    fn apply(&mut self, rows: Rows) {
        let mut start = 0;
        for row in rows.entries {
            self.push(row.seq, &rows.ids[start..row.end], row.fields);
            start = row.end;
        }
    }
}

// SQLite 和游标始终在调用线程。大名单由一个短生命周期的线程按原顺序计算摘要。
// 零容量通道让两端各自最多持有一批。小名单或无法启动线程时直接在本地计算。
pub(super) fn summarize(
    at: Option<u64>,
    mut read: impl FnMut(Option<&mut Rows>) -> R<()>,
) -> R<Option<Preview>> {
    let Some(at) = at else {
        read(None)?;
        return Ok(None);
    };
    let mut next = || -> R<Rows> {
        let mut batch = Rows::default();
        read(Some(&mut batch))?;
        Ok(batch)
    };
    let mut batch = next()?;
    let full = std::thread::scope(|scope| -> R<Summary> {
        if batch.full() {
            let (tx, rx) = std::sync::mpsc::sync_channel(0);
            let worker = std::thread::Builder::new().spawn_scoped(scope, move || {
                let mut builder = Builder::new(at);
                for part in rx {
                    builder.apply(part);
                }
                builder.finish()
            });
            if let Ok(worker) = worker {
                while !batch.entries.is_empty() {
                    tx.send(batch).map_err(|_| "勾选名单核对中断")?;
                    batch = next()?;
                }
                drop(tx);
                return worker.join().map_err(|_| "勾选名单核对中断".into());
            }
        }
        let mut builder = Builder::new(at);
        while !batch.entries.is_empty() {
            builder.apply(batch);
            batch = next()?;
        }
        Ok(builder.finish())
    })?;
    Ok(Some(Preview {
        full,
        recent: Mutex::default(),
    }))
}

#[test]
fn confirmation_preview_expiry_only_invalidates_trial() {
    let mut builder = Builder::new(100);
    let fields = |session, complete, deadline, revision| Fields {
        session,
        complete,
        deadline,
        revision,
    };
    builder.push(4, "a", fields(true, true, Some(150), 1));
    builder.push(3, "b", fields(true, false, Some(100), 2));
    builder.push(2, "c", fields(true, false, Some(120), 3));
    builder.push(1, "d", fields(false, true, None, 4));
    let summary = builder.finish();
    let read = |kind, at| summary.selection(kind, at, "example", 4);
    assert_eq!(read(Kind::Token, 119).unwrap().needs_login, 1);
    assert_eq!(read(Kind::Trial, 119).unwrap().needs_login, 2);
    assert!(read(Kind::Trial, 120).is_none());
    assert!(read(Kind::Trial, 99).is_none());
    assert_eq!(read(Kind::Token, 150).unwrap().needs_login, 1);
    let login = read(Kind::Login, 150).unwrap();
    assert_eq!((login.missing_credentials, login.existing_sessions), (2, 1));
    assert!(login.ids.is_empty());
}
