//! 手动等待队列的后半段。SQLite 空文件名创建私有临时库，关闭连接自动删除。
//! 只保存编号和点击次序。此库不参与账号库的写锁，也不在重启后重放请求。
use super::R;
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::BTreeMap;

const UNAVAILABLE: &str = "手动排队暂不可用，请检查临时目录的可用空间后重试";
const BLOCK: u64 = 256;

#[derive(Default)]
pub(super) struct Spill {
    db: Option<Connection>,
    count: usize,
    // 仅保留每段的数量。查询任意位置时最多对最后一段的 256 个序号计数。
    blocks: BTreeMap<u64, usize>,
    first: u64,
    last: u64,
}

fn unavailable(_: rusqlite::Error) -> String {
    UNAVAILABLE.to_owned()
}

impl Spill {
    pub fn len(&self) -> usize {
        self.count
    }

    pub fn precedes(&self, order: u64) -> bool {
        self.count > 0 && self.first <= order
    }

    pub fn push(&mut self, id: &str, order: u64) -> R<bool> {
        if self.db.is_none() {
            let db = Connection::open("").map_err(unavailable)?;
            db.execute_batch(
                "PRAGMA trusted_schema=OFF; PRAGMA cache_size=-256;
                PRAGMA synchronous=OFF; PRAGMA journal_mode=MEMORY;
                CREATE TABLE waiting(seq INTEGER PRIMARY KEY, id TEXT NOT NULL UNIQUE) STRICT;",
            )
            .map_err(unavailable)?;
            self.db = Some(db);
        }
        let db = self.db.as_ref().unwrap();
        let inserted = db
            .prepare_cached("INSERT INTO waiting(seq,id) VALUES(?1,?2) ON CONFLICT(id) DO NOTHING")
            .map_err(unavailable)?
            .execute(params![order, id])
            .map_err(unavailable)?;
        if inserted == 0 {
            return Ok(false);
        }
        if self.count == 0 {
            self.first = order;
        }
        self.last = order;
        self.count += 1;
        *self.blocks.entry(order / BLOCK).or_default() += 1;
        Ok(true)
    }

    pub fn order(&self, id: &str) -> R<Option<u64>> {
        let Some(db) = &self.db else { return Ok(None) };
        db.prepare_cached("SELECT seq FROM waiting WHERE id=?1")
            .map_err(unavailable)?
            .query_row([id], |r| r.get(0))
            .optional()
            .map_err(unavailable)
    }

    pub fn through(&self, order: u64) -> R<usize> {
        if !self.precedes(order) {
            return Ok(0);
        }
        if order >= self.last {
            return Ok(self.count);
        }
        let block = order / BLOCK;
        let previous: usize = self.blocks.range(..block).map(|(_, n)| *n).sum();
        let here: usize = self
            .db
            .as_ref()
            .unwrap()
            .prepare_cached("SELECT count(*) FROM waiting WHERE seq BETWEEN ?1 AND ?2")
            .map_err(unavailable)?
            .query_row(params![block * BLOCK, order], |r| r.get(0))
            .map_err(unavailable)?;
        Ok(previous + here)
    }

    fn removed(&mut self, order: u64) {
        let block = order / BLOCK;
        let size = self.blocks.get_mut(&block).expect("已删除的编号有对应计数");
        *size -= 1;
        if *size == 0 {
            self.blocks.remove(&block);
        }
        self.count -= 1;
        if self.count == 0 {
            *self = Self::default();
        }
    }

    pub fn remove(&mut self, id: &str) -> R<Option<u64>> {
        let Some(seq) = self.order(id)? else {
            return Ok(None);
        };
        self.db
            .as_ref()
            .unwrap()
            .prepare_cached("DELETE FROM waiting WHERE seq=?1")
            .map_err(unavailable)?
            .execute([seq])
            .map_err(unavailable)?;
        self.removed(seq);
        Ok(Some(seq))
    }

    // 统计按编号顺序读覆盖索引，便于顺序插入临时表。派发仍严格按 seq 取号。
    pub fn page(&self, after: &str) -> R<Vec<String>> {
        let Some(db) = self.db.as_ref() else {
            return Ok(Vec::new());
        };
        let mut stmt = db
            .prepare_cached("SELECT id FROM waiting WHERE id>?1 ORDER BY id LIMIT 512")
            .map_err(unavailable)?;
        let rows = stmt.query_map([after], |r| r.get(0)).map_err(unavailable)?;
        rows.collect::<rusqlite::Result<_>>().map_err(unavailable)
    }

    pub fn pop(&mut self, limit: usize) -> R<Vec<(u64, String)>> {
        let Some(db) = &mut self.db else {
            return Ok(Vec::new());
        };
        let tx = db.transaction().map_err(unavailable)?;
        let rows = tx
            .prepare_cached("SELECT seq,id FROM waiting ORDER BY seq LIMIT ?1")
            .map_err(unavailable)?
            .query_map([limit], |r| {
                Ok((r.get::<_, u64>(0)?, r.get::<_, String>(1)?))
            })
            .map_err(unavailable)?
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(unavailable)?;
        if let Some((last, _)) = rows.last() {
            tx.execute("DELETE FROM waiting WHERE seq<=?1", [last])
                .map_err(unavailable)?;
            tx.commit().map_err(unavailable)?;
            self.first = last + 1;
            for (order, _) in &rows {
                self.removed(*order);
            }
        }
        Ok(rows)
    }
}
