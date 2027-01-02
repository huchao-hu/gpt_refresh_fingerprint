//! 范围失败报告只保留卡片字段，分块追加以免扩容时搬移整批记录。
use super::{Outcome, Reason, ReportRow};
use serde::Serialize;
use std::num::NonZeroU64;
use std::ops::Range;

// 每块最多 256 种不同错误，位置用一个字节即可表示。
const BLOCK_SIZE: usize = u8::MAX as usize + 1;

#[derive(Default)]
pub(in crate::gpt) struct FailureRows {
    blocks: Vec<Block>,
    slots: Vec<u8>,
    len: usize,
}

struct Block {
    ids: String,
    messages: String,
    message_ends: Vec<usize>,
    entries: Vec<Entry>,
}

struct Entry {
    // 每块 256 行，每个本地编号至多 128 字节。压缩偏移量让整条记录保持 16 字节。
    id_end: u32,
    message: u8,
    outcome: Outcome,
    reason: Option<Reason>,
    recorded_at: Option<NonZeroU64>,
}

// 仅复制请求的这一页，释放报告锁后再序列化。
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(in crate::gpt) struct FailureRow {
    id: String,
    outcome: Outcome,
    text: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<Reason>,
    #[serde(skip_serializing_if = "Option::is_none")]
    recorded_at: Option<NonZeroU64>,
}

impl Block {
    fn new(capacity: usize, id_len: usize) -> Self {
        Self {
            ids: String::with_capacity(capacity * id_len.min(128)),
            entries: Vec::with_capacity(capacity),
            messages: String::new(),
            message_ends: vec![0],
        }
    }

    // 只有正在追加的块需要查找表。按正文排序的是槽号，记录顺序、编号和原文均不移动。
    fn message_index(&mut self, text: &str, slots: &mut Vec<u8>) -> u8 {
        let bytes = self.messages.as_bytes();
        // 少量重复提示直接比较字节，避免每行都按字典序查找公共前缀很长的文本。
        if slots.len() <= 8 {
            let mut spans = self.message_ends.windows(2);
            if let Some(i) = spans.rposition(|r| &bytes[r[0]..r[1]] == text.as_bytes()) {
                return i as u8;
            }
        }
        let message = |&slot: &u8| {
            let i = slot as usize;
            &bytes[self.message_ends[i]..self.message_ends[i + 1]]
        };
        let at = if slots
            .last()
            .is_none_or(|slot| message(slot) < text.as_bytes())
        {
            slots.len()
        } else {
            match slots.binary_search_by(|slot| message(slot).cmp(text.as_bytes())) {
                Ok(i) => return slots[i],
                Err(i) => i,
            }
        };
        // 每个新槽至少对应一行，插入前最多有 BLOCK_SIZE - 1 个。
        let index = slots.len() as u8;
        slots.insert(at, index);
        self.messages.push_str(text);
        self.message_ends.push(self.messages.len());
        index
    }

    fn push(&mut self, row: ReportRow, slots: &mut Vec<u8>) {
        let result = row.result;
        self.ids.push_str(&row.id);
        let message = self.message_index(&result.text, slots);
        self.entries.push(Entry {
            id_end: u32::try_from(self.ids.len()).expect("账号编号块超出表示范围"),
            message,
            outcome: result.outcome,
            reason: result.reason,
            recorded_at: result.recorded_at,
        });
        if self.entries.len() == BLOCK_SIZE {
            self.ids.shrink_to_fit();
            self.message_ends.shrink_to_fit();
            self.messages.shrink_to_fit();
        }
    }

    fn row(&self, n: usize) -> FailureRow {
        let first = if n == 0 {
            0
        } else {
            self.entries[n - 1].id_end
        };
        let entry = &self.entries[n];
        let i = entry.message as usize;
        FailureRow {
            id: self.ids[first as usize..entry.id_end as usize].to_owned(),
            text: self.messages[self.message_ends[i]..self.message_ends[i + 1]].to_owned(),
            outcome: entry.outcome,
            reason: entry.reason,
            recorded_at: entry.recorded_at,
        }
    }

    fn contains(&self, id: &str) -> bool {
        let bytes = self.ids.as_bytes();
        let mut start = 0;
        for entry in &self.entries {
            if &bytes[start as usize..entry.id_end as usize] == id.as_bytes() {
                return true;
            }
            start = entry.id_end;
        }
        false
    }
}

impl FailureRows {
    pub(in crate::gpt) fn len(&self) -> usize {
        self.len
    }

    pub(in crate::gpt) fn push(&mut self, row: ReportRow) {
        if self.len.is_multiple_of(BLOCK_SIZE) {
            // 第一块按需增长，避免少量失败也预留几百条的空间。
            let capacity = if self.len == 0 { 0 } else { BLOCK_SIZE };
            self.blocks.push(Block::new(capacity, row.id.len()));
            self.slots.clear();
        }
        self.blocks[self.len / BLOCK_SIZE].push(row, &mut self.slots);
        self.len += 1;
    }

    pub(in crate::gpt) fn page(&self, range: Range<usize>) -> Vec<FailureRow> {
        range
            .map(|n| self.blocks[n / BLOCK_SIZE].row(n % BLOCK_SIZE))
            .collect()
    }

    pub(in crate::gpt) fn contains(&self, id: &str) -> bool {
        self.blocks.iter().any(|block| block.contains(id))
    }
}

#[test]
fn failure_storage_small_reports_do_not_reserve_a_whole_block() {
    let mut rows = FailureRows::default();
    rows.push(ReportRow {
        id: "single".to_owned(),
        result: super::TaskResult::new(Outcome::Failed, "测试错误"),
    });
    assert!(rows.blocks[0].entries.capacity() < BLOCK_SIZE);
    assert!(rows.blocks[0].ids.capacity() < BLOCK_SIZE * "single".len());
    assert_eq!(rows.page(0..1)[0].id, "single");
}

#[test]
fn failure_storage_reuses_interleaved_messages_and_supports_full_distinct_blocks() {
    use super::TaskResult;
    let mut rows = FailureRows::default();
    let row = |i: usize| ReportRow {
        id: format!("row-{i}"),
        result: TaskResult::new(Outcome::Failed, format!("错误-{i}")),
    };
    for i in 0..BLOCK_SIZE {
        rows.push(row(i));
    }
    for i in 0..BLOCK_SIZE {
        rows.push(row(i % 9));
    }
    assert_eq!(rows.blocks[0].message_ends.len(), BLOCK_SIZE + 1);
    assert_eq!(rows.blocks[1].message_ends.len(), 9 + 1);
    let page = rows.page(BLOCK_SIZE - 1..BLOCK_SIZE + 2);
    assert_eq!(page[0].text, format!("错误-{}", BLOCK_SIZE - 1));
    assert_eq!(page[1].text, "错误-0");
    assert_eq!(page[2].text, "错误-1");
}

#[test]
fn failure_storage_deduplicates_whole_blocks_without_changing_order_or_history() {
    let mut rows = FailureRows::default();
    let cases = [1, 8, 9, 17, 32, 255, 256];
    let message = |code| match code {
        0 => String::new(),
        1 => "中文🙂".repeat(7000),
        _ => format!("超时 {code}"),
    };
    for (b, distinct) in cases.into_iter().enumerate() {
        for i in 0..BLOCK_SIZE {
            let n = b * BLOCK_SIZE + i;
            rows.push(ReportRow {
                id: format!("{n:0128}"),
                result: super::TaskResult::new(Outcome::Failed, message(i % distinct)),
            });
        }
        assert_eq!(rows.blocks[b].message_ends.len(), distinct + 1);
    }
    for i in (0..rows.len()).step_by(20) {
        for (offset, row) in rows.page(i..rows.len().min(i + 20)).iter().enumerate() {
            let n = i + offset;
            assert_eq!(row.id, format!("{n:0128}"));
            assert_eq!(row.text, message((n % BLOCK_SIZE) % cases[n / BLOCK_SIZE]));
            assert!(row.recorded_at.is_some());
        }
    }
    assert!(rows.contains(&format!("{:0128}", rows.len() - 1)));
    assert!(!rows.contains("0"));
}
