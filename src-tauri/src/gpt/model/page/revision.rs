//! 确认窗口的本地校验值。跨页范围按 seq 固定分段，按降序汇总。
//! 预览能复用未改选的段。提交时始终从当前选中的行独立重算，不使用缓存。
use super::{blocks::BufferedHash, Kind};
use sha2::{Digest, Sha256};

// 与名单的位图分开，限制每处改选需要重读的行数。过于稀疏时只保留总摘要。
pub(super) const SHIFT: u32 = 8;
const MAX_SEGMENTS: usize = 8192;
type Hash = [u8; 32];

#[derive(Clone, Copy)]
pub(super) struct Segment {
    pub key: i64,
    hash: Hash,
}

pub(super) struct Stamp {
    hash: Hash,
    pub segments: Option<Vec<Segment>>,
}

impl Stamp {
    pub(super) fn hex(&self) -> String {
        hex::encode(self.hash)
    }
}

#[derive(Clone)]
pub(super) struct Revision {
    root: Sha256,
    current: Option<i64>,
    rows: BufferedHash,
    retained: Option<Vec<Segment>>,
}

impl Revision {
    pub(super) fn new(kind: Kind, retain: bool) -> Self {
        let mut root = Sha256::new();
        if kind == Kind::Login {
            root.update(b"login");
        }
        Self {
            root,
            current: None,
            rows: BufferedHash::default(),
            retained: retain.then(Vec::new),
        }
    }

    fn append(&mut self, part: Segment) {
        self.root.update(part.key.to_le_bytes());
        self.root.update(part.hash);
        if let Some(parts) = &mut self.retained {
            if parts.len() < MAX_SEGMENTS {
                parts.push(part);
            } else {
                self.retained = None;
            }
        }
    }

    fn seal(&mut self) {
        if let Some(key) = self.current.take() {
            let hash = self.rows.finish();
            self.append(Segment { key, hash });
        }
    }

    pub(super) fn reuse(&mut self, part: Segment) {
        self.seal();
        self.append(part);
    }

    pub(super) fn push(&mut self, seq: Option<i64>, id: &str, skip: u8, revision: Option<u64>) {
        let Some(seq) = seq else {
            // 手动逐条勾选沿用原来的连续编码。
            encode(&mut self.root, id, skip, revision);
            return;
        };
        let key = seq >> SHIFT;
        if self.current != Some(key) {
            self.seal();
            self.current = Some(key);
        }
        encode(&mut self.rows, id, skip, revision);
    }

    pub(super) fn finish(mut self) -> Stamp {
        self.seal();
        Stamp {
            hash: self.root.finalize().into(),
            segments: self.retained,
        }
    }
}

// 复用、局部重算和完整核对共用相同的行编码。只有登录需要记录账号修订号。
fn encode(hash: &mut impl sha2::digest::Update, id: &str, skip: u8, revision: Option<u64>) {
    hash.update(&(id.len() as u64).to_le_bytes());
    hash.update(id.as_bytes());
    hash.update(&[skip]);
    if let Some(value) = revision {
        hash.update(&value.to_le_bytes());
    }
}
