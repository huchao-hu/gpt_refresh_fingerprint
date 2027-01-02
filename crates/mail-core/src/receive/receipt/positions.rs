// 查询按临时表行号递增返回。每段用一个位图记录最多 64 个连续位置的命中情况，
// 空白区间无需分配。before 是本段前的命中总数，深页可直接二分定位到起始段。
#[derive(Default)]
pub(super) struct Positions {
    blocks: Vec<HitBlock>,
}

struct HitBlock {
    first: u32,
    before: u32,
    bits: u64,
}

impl HitBlock {
    fn end(&self) -> u32 {
        self.before + self.bits.count_ones()
    }
}

impl Positions {
    pub(super) fn len(&self) -> u32 {
        self.blocks.last().map_or(0, HitBlock::end)
    }

    pub(super) fn push(&mut self, row: u32) {
        if let Some(last) = self.blocks.last_mut() {
            debug_assert!(row >= last.first);
            let bit = row - last.first;
            if bit < u64::BITS {
                last.bits |= 1 << bit;
                return;
            }
        }
        self.blocks.push(HitBlock {
            first: row,
            before: self.len(),
            bits: 1,
        });
    }

    pub(super) fn compact(mut self) -> Self {
        self.blocks.shrink_to_fit();
        self
    }

    pub(super) fn page(&self, offset: u32, limit: u32) -> Vec<u32> {
        if limit == 0 {
            return Vec::new();
        }
        let start = self.blocks.partition_point(|b| b.end() <= offset);
        let mut rows = Vec::with_capacity(limit as usize);
        for block in &self.blocks[start..] {
            let mut bits = block.bits;
            // 只跳过首段内不属于本页的命中，每次移除最低位上的一个命中。
            for _ in block.before..offset {
                bits &= bits - 1;
            }
            while bits != 0 {
                rows.push(block.first + bits.trailing_zeros());
                if rows.len() == limit as usize {
                    return rows;
                }
                bits &= bits - 1;
            }
        }
        rows
    }
}

#[test]
fn receipt_scope_filtered_pages_match_flat_positions() {
    let mut index = Positions::default();
    assert!(index.page(0, 50).is_empty());
    // 覆盖满段、稀疏命中、跨段、远距离间隔和越界页。
    let rows = (1..=193)
        .chain((200..=1855).filter(|i| i % 7 == 0))
        .chain([9000, 9063, 9064, u32::MAX])
        .collect::<Vec<_>>();
    for &row in &rows {
        index.push(row);
    }
    let index = index.compact();
    assert_eq!(index.len() as usize, rows.len());
    assert!(
        index.blocks.len() <= 1855_usize.div_ceil(64) + 3,
        "不为空白区间分配空间"
    );
    for offset in 0..=rows.len() {
        for limit in [0, 1, 7, 50] {
            let expected = &rows[offset..(offset + limit).min(rows.len())];
            assert_eq!(index.page(offset as u32, limit as u32), expected);
        }
    }
    assert!(index.page(u32::MAX, 50).is_empty());
}

#[test]
fn receipt_scope_dense_filter_keeps_only_compact_position_data() {
    let mut index = Positions::default();
    for row in 1..=20_000 {
        if (20_001 - row) % 10 != 0 {
            index.push(row);
        }
    }
    let index = index.compact();
    assert_eq!(index.len(), 18_000);
    assert_eq!(index.page(5000, 50)[0], 5557);
    assert!(std::mem::size_of_val(index.blocks.as_slice()) <= 5 * 1024);
}
