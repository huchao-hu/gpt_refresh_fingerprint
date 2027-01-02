//! 与账号更新在同一事务中记录变更范围。版本表只是加速手段，无法验证时走完整核对。
use super::{open, sql_error, Database, OpenMode, R};
use rusqlite::{Connection, OptionalExtension};
use std::collections::BTreeMap;
use std::path::Path;

const SCHEMA: &str = include_str!("versions.sql");
pub(super) const SHIFT: u32 = 11;
const MAX_PARTS: usize = 2048;
type Mark = [u8; 16];

impl Database {
    pub(in crate::gpt) fn prepare_roster(path: &Path) -> R<()> {
        let Some(mut db) = open(path, OpenMode::UpdateExisting)? else {
            return Ok(());
        };
        let exists = db
            .query_row(
                "SELECT 1 FROM sqlite_schema WHERE name='roster_versions'",
                [],
                |_| Ok(()),
            )
            .optional()
            .map_err(sql_error)?;
        if exists.is_none() {
            let tx = db.transaction().map_err(sql_error)?;
            tx.execute_batch(SCHEMA).map_err(sql_error)?;
            tx.commit().map_err(sql_error)?;
        }
        Ok(())
    }
}

pub(super) struct Versions {
    epoch: Mark,
    schema: i64,
    parts: BTreeMap<i64, Mark>,
}

impl Versions {
    pub(super) fn read(db: &Connection) -> Option<Self> {
        // DDL 被修改、触发器缺失或标记损坏时都不能沿用之前的局部结论。
        let schema = db
            .pragma_query_value(None, "schema_version", |r| r.get(0))
            .ok()?;
        let valid = db
            .query_row(
                "SELECT count(*)=3 FROM sqlite_schema WHERE type='trigger' AND tbl_name='accounts'
             AND name IN ('roster_added','roster_deleted','roster_changed')
             AND instr(replace(?1,char(13),''),replace(sql,char(13),'')||';')>0",
                [SCHEMA],
                |r| r.get::<_, bool>(0),
            )
            .ok()?;
        if !valid {
            return None;
        }
        let mut stmt = db
            .prepare("SELECT part,mark FROM roster_versions ORDER BY part LIMIT ?1")
            .ok()?;
        let mut rows = stmt.query([MAX_PARTS + 2]).ok()?;
        let first = rows.next().ok()??;
        if first.get::<_, i64>(0).ok()? != -1 {
            return None;
        }
        let epoch = first.get(1).ok()?;
        let mut parts = BTreeMap::new();
        while let Some(row) = rows.next().ok()? {
            let key: i64 = row.get(0).ok()?;
            if parts.len() >= MAX_PARTS || !(0..=i64::MAX >> SHIFT).contains(&key) {
                return None;
            }
            parts.insert(key, row.get(1).ok()?);
        }
        Some(Self {
            epoch,
            schema,
            parts,
        })
    }

    pub(super) fn changed(&self, new: &Self) -> Option<Vec<i64>> {
        if self.epoch != new.epoch
            || self.schema != new.schema
            || self.parts.keys().any(|k| !new.parts.contains_key(k))
        {
            return None;
        }
        Some(
            new.parts
                .iter()
                .filter_map(|(&k, v)| (self.parts.get(&k) != Some(v)).then_some(k))
                .collect(),
        )
    }
}
