//! 两个独立的 FIFO 共用账号索引。队列只持有编号和调度状态，到实际执行时才读取会话。
pub(super) use super::subscriptions::READ_GROUP;
use super::{spill::Spill, subscriptions::Limits, R};
use serde::Serialize;
use std::{
    collections::{HashMap, VecDeque},
    time::Duration,
};

#[cfg(test)]
#[path = "queue_tests.rs"]
mod tests;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) enum Lane {
    Automatic,
    Manual,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum AutomaticStep {
    Scan,
    Wait(Option<u64>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
enum Phase {
    Queued,
    Preparing,
    Querying,
    Saving,
}

struct Ticket {
    owner: Lane,
    phase: Phase,
    // 只在查询封口前复用自动任务。单独手动查询不推进计划。
    automatic_at: Option<u64>,
    // 手动提交时的序号。调低并发后，准备中的任务可以按原点击顺序归队。
    manual_order: Option<u64>,
    pending_bytes: usize,
}

#[derive(Default)]
struct Pool {
    waiting: VecDeque<String>,
    preparing: usize,
    readers: usize,
    running: usize,
    saving: usize,
    pending_bytes: usize,
}

// 单组待写入结果的软水位，只在存储持续落后时暂停新增准备，已发出的查询继续完成。
const WRITE_BUFFER_BYTES: usize = 8 * 1024 * 1024;
const MANUAL_WINDOW: usize = 128;

impl Pool {
    fn available(&self, limit: usize) -> usize {
        if self.pending_bytes >= WRITE_BUFFER_BYTES {
            return 0;
        }
        limit.saturating_sub(self.preparing + self.running)
    }

    fn remove(&mut self, id: &str) {
        if let Some(i) = self.waiting.iter().position(|key| key == id) {
            self.waiting.remove(i);
        }
    }
}

#[derive(Default)]
pub(super) struct Queue {
    automatic: Pool,
    manual: Pool,
    tickets: HashMap<String, Ticket>,
    spill: Spill,
    spill_revision: u64,
    spill_error: bool,
    pub limits: Option<Limits>,
    // 合并一个批次内各结果的最早唤醒时间，不为每个账号保留定时器。
    next_scan: Option<u64>,
    // 仅保留尚在恢复期的异常编号。其他账号先到点时也不能提前重领它们。
    rechecks: HashMap<String, u64>,
    // 只在需要重新核对计划时递增，普通任务进度不会使在途账号反复重查。
    pub(super) schedule_epoch: u64,
    revision: u64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Visible {
    owner: Lane,
    phase: Phase,
    #[serde(skip_serializing_if = "Option::is_none")]
    position: Option<usize>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Writes {
    automatic: WriteState,
    manual: WriteState,
    limit_bytes: usize,
}

#[derive(Serialize)]
struct WriteState {
    pending: usize,
    bytes: usize,
    protected: bool,
}

impl From<&Pool> for WriteState {
    fn from(pool: &Pool) -> Self {
        Self {
            pending: pool.saving,
            bytes: pool.pending_bytes,
            protected: pool.pending_bytes >= WRITE_BUFFER_BYTES,
        }
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct Activity<'a> {
    revision: u64,
    automatic: Count,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(super) automatic_wait: Option<&'static str>,
    #[serde(skip_serializing_if = "HashMap::is_empty")]
    recheck_at: HashMap<&'a str, u64>,
    manual: Count,
    preparing: usize,
    saving: usize,
    items: HashMap<&'a str, Visible>,
    outstanding: usize,
    writes: Writes,
    spill_error: bool,
}

#[derive(Serialize)]
struct Count {
    running: usize,
    queued: usize,
}

impl From<&Pool> for Count {
    fn from(pool: &Pool) -> Self {
        Self {
            running: pool.running,
            queued: pool.waiting.len(),
        }
    }
}

impl Queue {
    pub fn rescan(&mut self) {
        self.schedule_epoch = self.schedule_epoch.wrapping_add(1);
        self.next_scan = Some(0);
    }

    pub fn advance_scan(&mut self, next: Option<u64>) -> bool {
        if next.is_some_and(|t| self.next_scan.is_none_or(|current| t < current)) {
            self.next_scan = next;
            return true;
        }
        false
    }

    pub fn automatic_step(&mut self, at: u64, batch: usize) -> AutomaticStep {
        match self.next_scan {
            Some(t) if t <= at => {
                if self.demand(batch) == 0 {
                    // 保留到点标记，只等空位或配置变化，避免零延迟循环。
                    return AutomaticStep::Wait(None);
                }
                // 读库期间允许更早的提交时间进入，返回后只取两者的最小值。
                self.next_scan = None;
                AutomaticStep::Scan
            }
            time => AutomaticStep::Wait(time),
        }
    }

    fn pool(&mut self, lane: Lane) -> &mut Pool {
        match lane {
            Lane::Automatic => &mut self.automatic,
            Lane::Manual => &mut self.manual,
        }
    }

    fn limit(&self, lane: Lane) -> usize {
        self.limits.map_or(0, |limits| match lane {
            Lane::Automatic => limits.automatic,
            Lane::Manual => limits.manual,
        })
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }

    pub fn outstanding(&self) -> usize {
        self.tickets.len() + self.spill.len()
    }

    fn manual_position(&self, order: u64) -> R<usize> {
        let hot = self
            .manual
            .waiting
            .partition_point(|key| self.tickets[key].manual_order <= Some(order));
        Ok(hot + self.spill.through(order)?)
    }

    pub fn activity<'a>(&self, ids: &'a [String]) -> R<Activity<'a>> {
        let mut items = HashMap::new();
        let mut recheck_at = HashMap::new();
        for id in ids {
            if let Some(&at) = self.rechecks.get(id) {
                recheck_at.insert(id.as_str(), at);
            }
            let view = if let Some(t) = self.tickets.get(id) {
                let position = if t.owner == Lane::Manual && t.phase == Phase::Queued {
                    t.manual_order
                        .map(|seq| self.manual_position(seq))
                        .transpose()?
                } else {
                    None
                };
                Visible {
                    owner: t.owner,
                    phase: t.phase,
                    position,
                }
            } else if let Some(seq) = self.spill.order(id)? {
                Visible {
                    owner: Lane::Manual,
                    phase: Phase::Queued,
                    position: Some(self.manual_position(seq)?),
                }
            } else {
                continue;
            };
            items.insert(id.as_str(), view);
        }
        let mut manual = Count::from(&self.manual);
        manual.queued += self.spill.len();
        Ok(Activity {
            revision: self.revision,
            recheck_at,
            automatic: (&self.automatic).into(),
            automatic_wait: if self.automatic.pending_bytes >= WRITE_BUFFER_BYTES {
                Some("writes")
            } else if self
                .limits
                .is_some_and(|l| self.automatic.running >= l.automatic)
            {
                Some("capacity")
            } else {
                None
            },
            manual,
            preparing: self.automatic.preparing + self.manual.preparing,
            saving: self.automatic.saving + self.manual.saving,
            outstanding: self.outstanding(),
            writes: Writes {
                automatic: (&self.automatic).into(),
                manual: (&self.manual).into(),
                limit_bytes: WRITE_BUFFER_BYTES,
            },
            spill_error: self.spill_error,
            items,
        })
    }

    fn add_manual(&mut self, id: String, order: u64, automatic_at: Option<u64>) {
        self.tickets.insert(
            id.clone(),
            Ticket {
                owner: Lane::Manual,
                phase: Phase::Queued,
                manual_order: Some(order),
                automatic_at,
                pending_bytes: 0,
            },
        );
        self.restore_manual(id);
    }

    pub fn enqueue(&mut self, id: String) -> R<()> {
        let order = self.revision + 1;
        if let Some(ticket) = self.tickets.get_mut(&id) {
            if ticket.manual_order.is_some() {
                return Ok(());
            }
            ticket.manual_order = Some(order);
            if ticket.phase == Phase::Queued {
                self.automatic.remove(&id);
                ticket.owner = Lane::Manual;
                self.manual.waiting.push_back(id);
            }
        } else if self.spill.len() != 0 || self.manual.waiting.len() >= MANUAL_WINDOW {
            if !self.spill.push(&id, order)? {
                return Ok(());
            }
            self.spill_revision = order;
        } else {
            self.add_manual(id, order, None);
        }
        self.revision = order;
        Ok(())
    }

    pub fn cancel(&mut self, id: &str) -> R<bool> {
        if let Some(ticket) = self.tickets.get_mut(id) {
            if ticket.phase != Phase::Queued || ticket.owner != Lane::Manual {
                return Ok(false);
            }
            self.manual.remove(id);
            if ticket.automatic_at.is_some() {
                ticket.owner = Lane::Automatic;
                ticket.manual_order = None;
                self.automatic.waiting.push_back(id.into());
            } else {
                self.tickets.remove(id);
            }
        } else {
            if self.spill.remove(id)?.is_none() {
                return Ok(false);
            }
            self.spill_changed();
        }
        self.revision += 1;
        Ok(true)
    }

    pub fn admit(&mut self, id: String, at: u64) -> R<()> {
        // 选号快照建立后，手动与自动合并的任务也可能刚刚失败。
        if self.rechecks.get(&id).is_some_and(|&until| until > at) {
            return Ok(());
        }
        if let Some(ticket) = self.tickets.get_mut(&id) {
            if ticket.phase != Phase::Saving {
                ticket.automatic_at.get_or_insert(at);
            }
            return Ok(());
        }
        // 已在临时库等待的手动请求被自动计划选中时，仍沿用原点击次序，只查一次。
        if let Some(order) = self.spill.remove(&id)? {
            self.spill_changed();
            self.add_manual(id, order, Some(at));
        } else {
            self.tickets.insert(
                id.clone(),
                Ticket {
                    owner: Lane::Automatic,
                    phase: Phase::Queued,
                    automatic_at: Some(at),
                    manual_order: None,
                    pending_bytes: 0,
                },
            );
            self.automatic.waiting.push_back(id);
        }
        self.revision += 1;
        Ok(())
    }

    // 恢复配置或合并自动任务时内存中可能有较晚的编号，先补齐前面的等待项。
    fn ready_prefix(&self) -> usize {
        if self.spill.len() == 0 {
            return self.manual.waiting.len();
        }
        self.manual
            .waiting
            .partition_point(|id| !self.spill.precedes(self.tickets[id].manual_order.unwrap()))
    }

    // 只有临时库的成员改变才会使分页中的统计失效。热队列及在途任务已独立取样。
    fn spill_changed(&mut self) {
        self.spill_revision = self.revision + 1;
        if self.spill.len() == 0 {
            self.spill_error = false;
        }
    }

    pub fn set_spill_error(&mut self, failed: bool) {
        let error = failed && self.spill.len() > 0;
        if self.spill_error != error {
            self.spill_error = error;
            self.revision += 1;
        }
    }

    pub fn manual_active(&self) -> bool {
        self.manual.preparing + self.manual.running + self.manual.saving + self.manual.readers > 0
            || !self.manual.waiting.is_empty()
            || self.spill.len() > 0
    }

    pub fn refill_limit(&self, readers: usize) -> usize {
        if self.spill.len() == 0 {
            return 0;
        }
        let free = readers.saturating_sub(self.manual.readers) * READ_GROUP;
        let need = self
            .manual
            .available(self.limit(Lane::Manual))
            .min(free)
            .saturating_sub(self.ready_prefix());
        if need == 0 {
            0
        } else {
            need.max(MANUAL_WINDOW / 2).min(self.spill.len())
        }
    }

    pub fn refill(&mut self, readers: usize) -> R<()> {
        let limit = self.refill_limit(readers);
        if limit != 0 {
            for (order, id) in self.spill.pop(limit)? {
                self.add_manual(id, order, None);
            }
            self.spill_changed();
            self.revision += 1;
        }
        Ok(())
    }

    fn restore_manual(&mut self, id: String) {
        let ticket = self.tickets.get_mut(&id).unwrap();
        ticket.owner = Lane::Manual;
        let order = ticket.manual_order;
        let at = self
            .manual
            .waiting
            .partition_point(|key| self.tickets[key].manual_order < order);
        self.manual.waiting.insert(at, id);
    }

    pub fn invalidate(&mut self) {
        self.limits = None;
        // 保存设置、暂停或清理代理时重新核对尚未启动的自动任务。
        while let Some(id) = self.automatic.waiting.pop_front() {
            if self.tickets[&id].manual_order.is_some() {
                self.restore_manual(id);
            } else {
                self.tickets.remove(&id);
            }
        }
        for id in &self.manual.waiting {
            self.tickets.get_mut(id).unwrap().automatic_at = None;
        }
        self.revision += 1;
    }

    pub fn resident(&self) -> Vec<String> {
        self.tickets.keys().cloned().collect()
    }

    pub fn waiting_page(&self, revision: u64, after: &str) -> R<Option<Vec<String>>> {
        if self.spill_revision > revision {
            return Ok(None);
        }
        self.spill.page(after).map(Some)
    }

    #[cfg(test)]
    pub fn scheduled(&self) -> Vec<String> {
        self.tickets
            .iter()
            .filter(|(_, t)| t.automatic_at.is_some())
            .map(|(id, _)| id.clone())
            .collect()
    }

    // 手动保存也会暂时从选号中排除账号。若保存失败，恢复原计划；
    // 准备阶段还没读到计划时，使用已领取的自动任务时间。
    pub fn recheck_later(&mut self, id: &str, due: Option<u64>, at: u64, delay: Duration) -> bool {
        let Some(due) = due.or_else(|| self.tickets.get(id)?.automatic_at) else {
            return false;
        };
        if due > at {
            return self.advance_scan(Some(due));
        }
        let until = at.saturating_add(delay.as_secs());
        self.rechecks.insert(id.to_owned(), until);
        self.advance_scan(Some(until))
    }

    pub fn reset_recheck(&mut self, id: &str) {
        self.rechecks.remove(id);
    }

    pub fn excluded(&mut self, at: u64) -> Vec<String> {
        let mut skip: Vec<_> = self
            .tickets
            .iter()
            .filter(|(_, t)| t.automatic_at.is_some() || t.phase == Phase::Saving)
            .map(|(id, _)| id.clone())
            .collect();
        if !self.rechecks.is_empty() {
            self.rechecks.retain(|_, until| *until > at);
            if self.rechecks.is_empty() {
                self.rechecks = HashMap::new();
            } else {
                self.advance_scan(self.rechecks.values().copied().min());
                skip.extend(self.rechecks.keys().cloned());
            }
        }
        skip
    }

    // 分段领取到期任务，参数再大也不会据此预分配数组或一次启动整库任务。
    pub fn demand(&self, batch: usize) -> usize {
        let limit = self.limit(Lane::Automatic);
        let outstanding = self
            .automatic
            .available(limit)
            .min(batch.saturating_sub(self.automatic.preparing));
        let buffer = limit.min(batch);
        // 同时排在手动队列里的到期项已经领取，不能无上限地从临时库提到内存里。
        let shared = self
            .manual
            .waiting
            .iter()
            .filter(|id| self.tickets[*id].automatic_at.is_some())
            .count();
        outstanding
            .saturating_add(buffer)
            .saturating_sub(self.automatic.waiting.len() + shared)
            .min(batch)
    }

    // 只按已经就绪的编号均分，尾组过小时也不多开连接，不等后续任务。
    pub fn take_groups(&mut self, lane: Lane, readers: usize) -> Vec<Vec<String>> {
        let free = readers.saturating_sub(self.pool(lane).readers);
        if free == 0 {
            return Vec::new();
        }
        let ids = self.take(lane, free * READ_GROUP);
        if ids.is_empty() {
            return Vec::new();
        }
        let count = ids.len().div_ceil(READ_GROUP);
        let width = ids.len() / count;
        let extra = ids.len() % count;
        let mut iter = ids.into_iter();
        let mut groups = Vec::with_capacity(count);
        for i in 0..count {
            let len = width + usize::from(i < extra);
            groups.push(iter.by_ref().take(len).collect());
        }
        self.pool(lane).readers += groups.len();
        groups
    }

    pub fn read_complete(&mut self, lane: Lane) {
        self.pool(lane).readers -= 1;
    }

    pub fn take(&mut self, lane: Lane, batch: usize) -> Vec<String> {
        let limit = self.limit(lane);
        let batch = if lane == Lane::Manual {
            batch.min(self.ready_prefix())
        } else {
            batch
        };
        let pool = self.pool(lane);
        let slots = pool.available(limit).min(batch);
        if slots == 0 {
            return Vec::new();
        }
        let mut ids: Vec<_> = pool
            .waiting
            .drain(..slots.min(pool.waiting.len()))
            .collect();
        // 两边都需要时，在真正拿到自动名额后才移除手动等待项。取消按钮仍可用于排队中的请求。
        if lane == Lane::Automatic && ids.len() < slots && !self.manual.waiting.is_empty() {
            let tickets = &self.tickets;
            self.manual.waiting.retain(|id| {
                if ids.len() >= slots || tickets[id].automatic_at.is_none() {
                    return true;
                }
                ids.push(id.clone());
                false
            });
        }
        if ids.is_empty() {
            return ids;
        }
        self.pool(lane).preparing += ids.len();
        for id in &ids {
            let ticket = self.tickets.get_mut(id).unwrap();
            ticket.phase = Phase::Preparing;
            ticket.owner = lane;
        }
        self.revision += 1;
        ids
    }

    // 暂停和下调并发只归还已领取的编号，不能当作查询已结束。手动请求按原点击顺序恢复。
    pub fn defer(&mut self, id: &str) {
        let lane = self.tickets[id].owner;
        self.pool(lane).preparing -= 1;
        self.revision += 1;
        let ticket = self.tickets.get_mut(id).unwrap();
        ticket.phase = Phase::Queued;
        if ticket.manual_order.is_some() {
            if self.limits.is_none() {
                ticket.automatic_at = None;
            }
            self.restore_manual(id.to_owned());
        } else if self.limits.is_some() {
            self.automatic.waiting.push_front(id.to_owned());
        } else {
            // 设置已失效，待重新加载后按新的筛选条件领取。
            self.tickets.remove(id);
        }
    }

    pub fn begin(&mut self, id: &str) -> bool {
        let lane = self.tickets[id].owner;
        let limit = self.limit(lane);
        let pool = self.pool(lane);
        if pool.running >= limit {
            self.defer(id);
            return false;
        }
        pool.preparing -= 1;
        pool.running += 1;
        self.revision += 1;
        self.tickets.get_mut(id).unwrap().phase = Phase::Querying;
        true
    }

    pub fn seal(&mut self, id: &str, bytes: usize) -> Option<u64> {
        let t = &self.tickets[id];
        let (lane, phase, at) = (t.owner, t.phase, t.automatic_at);
        let pool = self.pool(lane);
        if phase == Phase::Querying {
            pool.running -= 1;
        } else {
            pool.preparing -= 1;
        }
        pool.saving += 1;
        pool.pending_bytes += bytes;
        let ticket = self.tickets.get_mut(id).unwrap();
        ticket.phase = Phase::Saving;
        ticket.pending_bytes = bytes;
        self.revision += 1;
        at
    }

    pub fn finish(&mut self, id: &str) -> bool {
        let Some(ticket) = self.tickets.remove(id) else {
            return false;
        };
        let pool = self.pool(ticket.owner);
        match ticket.phase {
            Phase::Preparing => pool.preparing -= 1,
            Phase::Querying => pool.running -= 1,
            Phase::Saving => {
                pool.saving -= 1;
                pool.pending_bytes -= ticket.pending_bytes;
            }
            Phase::Queued => pool.remove(id),
        }
        self.revision += 1;
        ticket.manual_order.is_some()
    }

    pub fn idle(&self) -> bool {
        self.tickets.values().all(|t| t.phase == Phase::Queued)
    }
}
