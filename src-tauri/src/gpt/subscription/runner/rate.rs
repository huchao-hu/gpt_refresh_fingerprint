//! 只保存最近几个分钟的成功提交次数。不记录账号、查询结果或每个任务的时间线。
use std::time::Instant;

const MINUTES: u64 = 5;
const BUCKETS: usize = MINUTES as usize + 1;

pub(super) struct CommitRate {
    started: Instant,
    minutes: [(u64, u64); BUCKETS],
}

impl Default for CommitRate {
    fn default() -> Self {
        Self {
            started: Instant::now(),
            minutes: [(0, 0); BUCKETS],
        }
    }
}

impl CommitRate {
    pub(super) fn record(&mut self) {
        self.add(self.started.elapsed().as_secs() / 60);
    }

    pub(super) fn estimate(&self) -> Option<u64> {
        self.estimate_at(self.started.elapsed().as_secs() / 60)
    }

    fn add(&mut self, minute: u64) {
        let slot = &mut self.minutes[(minute % BUCKETS as u64) as usize];
        if slot.0 != minute {
            *slot = (minute, 0);
        }
        slot.1 += 1;
    }

    // 最近五个完整分钟，至少五次成功才折算。分母包含空闲时段，不作为服务容量承诺。
    fn estimate_at(&self, minute: u64) -> Option<u64> {
        let start = minute.checked_sub(MINUTES)?;
        let total: u64 = self
            .minutes
            .iter()
            .filter(|(m, _)| (start..minute).contains(m))
            .map(|(_, n)| n)
            .sum();
        (total >= 5).then_some(total * (60 / MINUTES))
    }
}

#[test]
fn increment_rate_counts_only_complete_minutes_and_drops_idle_history() {
    let mut rate = CommitRate::default();
    for minute in [0, 0, 1, 1, 3, 4, 4, 5] {
        rate.add(minute);
    }
    assert_eq!(rate.estimate_at(4), None);
    assert_eq!(rate.estimate_at(5), Some(84));
    assert_eq!(rate.estimate_at(6), Some(72));
    assert_eq!(rate.estimate_at(7), None);
    for _ in 0..6 {
        rate.add(36);
    }
    assert_eq!(rate.estimate_at(36), None);
    assert_eq!(rate.estimate_at(37), Some(72));
    assert_eq!(rate.estimate_at(42), None);
}
