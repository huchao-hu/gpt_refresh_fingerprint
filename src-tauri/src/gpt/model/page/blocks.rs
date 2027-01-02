//! 名单按 seq 分段。只缓存选中位置和编号摘要，确认预览按同样的顺序独立计算标记。
use super::versions::SHIFT;
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, sync::Arc};

type Hash = [u8; 32];
const WORDS: usize = 1 << (SHIFT - 6);

// 全选时编号、长度和标志都是小片段。分批送入相同的 SHA-256，
// 只在遍历期间每路使用 4 KiB，快照不保留原始字节。
#[derive(Clone)]
pub(super) struct BufferedHash {
    hash: Sha256,
    bytes: Box<[u8; 4096]>,
    used: usize,
}
impl Default for BufferedHash {
    fn default() -> Self {
        Self {
            hash: Sha256::new(),
            bytes: Box::new([0; 4096]),
            used: 0,
        }
    }
}
impl BufferedHash {
    fn flush(&mut self) {
        self.hash.update(&self.bytes[..self.used]);
        self.used = 0;
    }
    pub(super) fn finish(&mut self) -> Hash {
        self.flush();
        self.hash.finalize_reset().into()
    }
}
impl sha2::digest::Update for BufferedHash {
    fn update(&mut self, bytes: &[u8]) {
        if bytes.len() > self.bytes.len() - self.used {
            self.flush();
            if bytes.len() > self.bytes.len() {
                Digest::update(&mut self.hash, bytes);
                return;
            }
        }
        let end = self.used + bytes.len();
        self.bytes[self.used..end].copy_from_slice(bytes);
        self.used = end;
    }
}

fn identity(hash: &mut impl sha2::digest::Update, seq: i64, id: &str) {
    hash.update(&seq.to_le_bytes());
    hash.update(&[id.len() as u8]);
    hash.update(id.as_bytes());
}

// 分段边界由主键决定。每一段包含位置和原始编号，汇总顺序始终由大到小。
#[derive(Default)]
pub(super) struct Names {
    part: Option<i64>,
    ids: Sha256,
    all: Sha256,
}
impl Names {
    fn seal(&mut self) {
        if self.part.is_some() {
            self.all.update(std::mem::take(&mut self.ids).finalize());
        }
    }
    pub(super) fn push(&mut self, seq: i64, id: &str) {
        let key = seq >> SHIFT;
        if self.part != Some(key) {
            self.seal();
            self.part = Some(key);
        }
        identity(&mut self.ids, seq, id);
    }
    pub(super) fn finish(mut self) -> String {
        self.seal();
        hex::encode(self.all.finalize())
    }
}

#[derive(Clone)]
pub(super) struct Block {
    hash: Hash,
    count: usize,
    // 省略首尾未选中的空字，局部修订时未变的位图直接复用。
    first: usize,
    words: Arc<[u64]>,
}
impl Block {
    pub(super) fn contains(&self, seq: i64) -> bool {
        let i = ((seq >> 6) as usize) & (WORDS - 1);
        self.words
            .get(i.wrapping_sub(self.first))
            .is_some_and(|v| v & (1 << (seq & 63)) != 0)
    }
}
pub(super) type Blocks = BTreeMap<i64, Block>;

pub(super) fn summary<'a>(parts: impl Iterator<Item = &'a Block>) -> (String, usize) {
    let mut hash = Sha256::new();
    let mut total = 0;
    for part in parts {
        hash.update(part.hash);
        total += part.count;
    }
    (hex::encode(hash.finalize()), total)
}

#[derive(Default)]
pub(super) struct Builder {
    parts: Blocks,
    current: Option<i64>,
    words: [u64; WORDS],
    count: usize,
    ids: BufferedHash,
}
impl Builder {
    fn seal(&mut self) {
        let Some(key) = self.current.take() else {
            return;
        };
        let first = self.words.iter().take_while(|v| **v == 0).count();
        let tail = self.words.iter().rev().take_while(|v| **v == 0).count();
        self.parts.insert(
            key,
            Block {
                hash: self.ids.finish(),
                count: std::mem::take(&mut self.count),
                first,
                words: Arc::from(&self.words[first..WORDS - tail]),
            },
        );
        self.words.fill(0);
    }
    pub(super) fn push(&mut self, seq: i64, id: &str) {
        let key = seq >> SHIFT;
        if self.current != Some(key) {
            self.seal();
            self.current = Some(key);
        }
        identity(&mut self.ids, seq, id);
        self.words[((seq >> 6) as usize) & (WORDS - 1)] |= 1 << (seq & 63);
        self.count += 1;
    }
    pub(super) fn finish(mut self) -> Blocks {
        self.seal();
        self.parts
    }
}
