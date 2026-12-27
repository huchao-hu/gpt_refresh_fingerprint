//! 一个迁移阶段共用一组线程。每次只发一个窗口，全部回执到齐后才交还输入。
//! 清单顺序、进度回调和阶段切换始终由调用线程负责。
use super::*;
use std::sync::atomic::AtomicUsize;
use std::sync::mpsc::{sync_channel, SyncSender};
use std::thread;

pub(super) const WINDOW: usize = 512;
pub(super) const LARGE: u64 = 1024 * 1024;
pub(super) const WINDOW_BYTES: u64 = 96 * LARGE;
const INTERRUPTED: &str = "档案处理线程异常退出";

// 每个窗口只取一次业务信号。限制后台并发而不暂停清理，也不持有业务锁等待磁盘。
pub(super) struct Pressure<'a> {
    activity: Option<&'a AtomicBool>,
    until: Option<Instant>,
}

impl<'a> Pressure<'a> {
    pub(super) fn new(activity: Option<&'a AtomicBool>) -> Self {
        Self {
            activity,
            until: None,
        }
    }

    pub(super) fn limit(&mut self, max: usize) -> usize {
        self.limit_at(max, Instant::now())
    }

    fn limit_at(&mut self, max: usize, now: Instant) -> usize {
        if self
            .activity
            .is_some_and(|flag| flag.swap(false, Ordering::Relaxed))
        {
            self.until = self.until.max(Some(now + Duration::from_secs(1)));
        }
        if self.until.is_some_and(|end| now < end) {
            if max > 1 {
                max / 2
            } else {
                max
            }
        } else {
            max
        }
    }

    pub(super) fn observe(&mut self, count: usize, elapsed: Duration) {
        // 短批次抖动不影响后续。持续慢于每件 50ms 时暂时减半，随后重新评估。
        if count >= 16 && elapsed >= Duration::from_millis(50 * count as u64) {
            self.until = Some(Instant::now() + Duration::from_secs(2));
        }
    }
}

struct Batch<I> {
    items: I,
    next: AtomicUsize,
    lanes: Option<Lanes>,
    abort: AtomicBool,
}

// 只有混合批次才分队。最多保存一个窗口的索引，不复制路径和文件内容。
// 处理大文件的线程在队列耗尽后也可取小文件，回执仍按原清单位置写回。
struct Lanes {
    large: Vec<usize>,
    small: Vec<usize>,
    next_large: AtomicUsize,
    limit: usize,
}

impl<I> Batch<I> {
    fn claim(&self, worker: usize) -> Option<usize> {
        if let Some(lanes) = &self.lanes {
            if worker < lanes.limit && lanes.next_large.load(Ordering::Relaxed) < lanes.large.len()
            {
                let n = lanes.next_large.fetch_add(1, Ordering::Relaxed);
                if let Some(&i) = lanes.large.get(n) {
                    return Some(i);
                }
            }
            return lanes
                .small
                .get(self.next.fetch_add(1, Ordering::Relaxed))
                .copied();
        }
        Some(self.next.fetch_add(1, Ordering::Relaxed))
    }
}

struct Job<I, V> {
    // 必须先释放输入，再关闭回执通道。最后一条回执关闭后，调用方独占批次。
    batch: Arc<Batch<I>>,
    reply: SyncSender<(usize, R<V>)>,
}

pub(super) struct Pool<'a, T, I, V> {
    workers: Vec<SyncSender<Job<I, V>>>,
    serial: &'a mut dyn FnMut(&T) -> R<V>,
    active: usize,
}

impl<T, I: AsRef<[T]>, V> Pool<'_, T, I, V> {
    #[cfg(test)]
    pub(super) fn width(&self) -> usize {
        self.active
    }

    // 慢盘或繁忙时只降低本阶段允许参与下一批的线程数，不重发已处理过的文件。
    pub(super) fn limit(&mut self, count: usize) {
        self.active = self.workers.len().min(count);
    }

    pub(super) fn run(&mut self, items: I, finished: impl FnMut(&T)) -> R<(I, Vec<V>)> {
        self.dispatch(items, None, finished)
    }

    pub(super) fn run_limited(
        &mut self,
        items: I,
        limit: usize,
        large: impl Fn(&T) -> bool,
        finished: impl FnMut(&T),
    ) -> R<(I, Vec<V>)> {
        let rows = items.as_ref();
        let lanes = if limit < self.active
            && rows.iter().filter(|i| large(i)).take(limit + 1).count() > limit
        {
            let (large, small) = (0..rows.len()).partition(|&i| large(&rows[i]));
            Some(Lanes {
                large,
                small,
                next_large: AtomicUsize::new(0),
                limit: limit.max(1),
            })
        } else {
            None
        };
        self.dispatch(items, lanes, finished)
    }

    fn dispatch(
        &mut self,
        items: I,
        lanes: Option<Lanes>,
        mut finished: impl FnMut(&T),
    ) -> R<(I, Vec<V>)> {
        let len = items.as_ref().len();
        let count = self.active.min(len);
        if count < 2 || len < 4 {
            let mut values = Vec::with_capacity(len);
            for item in items.as_ref() {
                values.push((self.serial)(item)?);
                finished(item);
            }
            return Ok((items, values));
        }

        let batch = Arc::new(Batch {
            items,
            next: AtomicUsize::new(0),
            lanes,
            abort: AtomicBool::new(false),
        });
        let (send, receive) = sync_channel(2 * count);
        let mut error = None;
        for worker in &self.workers[..count] {
            if worker
                .send(Job {
                    batch: Arc::clone(&batch),
                    reply: send.clone(),
                })
                .is_err()
            {
                batch.abort.store(true, Ordering::Release);
                error = Some(INTERRUPTED.to_owned());
                break;
            }
        }
        drop(send);
        let mut values: Vec<Option<V>> = (0..len).map(|_| None).collect();
        for (i, result) in receive {
            match result {
                Ok(value) => {
                    values[i] = Some(value);
                    finished(&batch.items.as_ref()[i]);
                }
                Err(e) => {
                    error.get_or_insert(e);
                }
            }
        }
        if let Some(error) = error {
            return Err(error);
        }
        let items = Arc::try_unwrap(batch).map_err(|_| INTERRUPTED)?.items;
        let values = values
            .into_iter()
            .map(|v| v.ok_or_else(|| "档案处理未完成".to_owned()))
            .collect::<R<_>>()?;
        Ok((items, values))
    }
}

pub(super) fn with_workers<T, I, V, S, O>(
    count: usize,
    background: bool,
    task: impl Fn(&mut S, &T) -> R<V> + Sync,
    run: impl FnOnce(&mut Pool<'_, T, I, V>) -> R<O>,
) -> R<O>
where
    I: AsRef<[T]> + Send + Sync,
    V: Send,
    S: Default,
{
    thread::scope(|scope| {
        let mut handles = Vec::with_capacity(count);
        let mut workers = Vec::with_capacity(count);
        for worker_id in 0..count {
            let (send, jobs) = sync_channel::<Job<I, V>>(1);
            let task = &task;
            let worker = thread::Builder::new()
                .name("migration-files".into())
                .spawn_scoped(scope, move || {
                    if background {
                        lower_priority();
                    }
                    let mut state = S::default();
                    for job in jobs {
                        let batch = &job.batch;
                        while !batch.abort.load(Ordering::Acquire) {
                            let Some(i) = batch.claim(worker_id) else {
                                break;
                            };
                            let Some(item) = batch.items.as_ref().get(i) else {
                                break;
                            };
                            let result = task(&mut state, item);
                            if result.is_err() {
                                batch.abort.store(true, Ordering::Release);
                            }
                            if job.reply.send((i, result)).is_err() {
                                break;
                            }
                        }
                    }
                });
            let Ok(handle) = worker else { break };
            handles.push(handle);
            workers.push(send);
        }
        // 资源受限时就地串行处理。主线程的优先级不会被修改。
        let mut state = S::default();
        let result = run(&mut Pool {
            active: workers.len(),
            workers,
            serial: &mut |item| task(&mut state, item),
        });
        let mut failed = false;
        for handle in handles {
            failed |= handle.join().is_err();
        }
        if failed {
            Err(INTERRUPTED.into())
        } else {
            result
        }
    })
}

pub(in crate::data_location) fn lower_priority() {
    #[cfg(windows)]
    {
        use windows_sys::Win32::System::Threading::{
            GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL,
        };
        // SAFETY: 只在迁移专用的短生命周期线程调用，不修改进程和业务线程的优先级。
        unsafe {
            SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cleanup_yields_to_business_and_recovers_without_restarting_workers() {
        let activity = AtomicBool::new(false);
        let mut pressure = Pressure::new(Some(&activity));
        let t = Instant::now();
        assert_eq!(pressure.limit_at(12, t), 12);
        activity.store(true, Ordering::Relaxed);
        assert_eq!(pressure.limit_at(12, t), 6);
        assert_eq!(pressure.limit_at(3, t + Duration::from_millis(500)), 1);
        assert_eq!(pressure.limit_at(12, t + Duration::from_secs(1)), 12);
        pressure.observe(32, Duration::from_secs(2));
        assert_eq!(pressure.limit_at(8, t), 4);
        let deadline = pressure.until.unwrap();
        activity.store(true, Ordering::Relaxed);
        assert_eq!(pressure.limit_at(8, t), 4);
        assert_eq!(pressure.until, Some(deadline));
        assert_eq!(pressure.limit_at(8, pressure.until.unwrap()), 8);
    }

    fn ordered<T: Sync, V: Send, S: Default>(
        items: &[T],
        task: impl Fn(&mut S, &T) -> R<V> + Sync,
        finished: impl FnMut(&T),
    ) -> R<Vec<V>> {
        with_workers(3, false, task, |pool| {
            pool.run(items, finished).map(|(_, values)| values)
        })
    }

    #[test]
    fn limited_batch_still_commits_each_small_and_large_item_in_input_order() {
        for count in [0, 1, 2, 3] {
            with_workers(
                count,
                false,
                |_: &mut (), i: &usize| Ok(*i),
                |pool| {
                    for large_count in [0, 2, 3, 10, WINDOW] {
                        let mut visits = vec![0; WINDOW];
                        let (items, values) = pool.run_limited(
                            (0..WINDOW).collect::<Vec<_>>(),
                            2,
                            |i| *i < large_count,
                            |i| visits[*i] += 1,
                        )?;
                        assert_eq!(items, values);
                        assert!(visits.iter().all(|&n| n == 1));
                    }
                    Ok(())
                },
            )
            .unwrap();
        }
    }

    #[test]
    fn third_worker_only_takes_small_items_and_large_workers_can_help() {
        let batch = Batch {
            items: [0; 6],
            next: AtomicUsize::new(0),
            abort: AtomicBool::new(false),
            lanes: Some(Lanes {
                large: vec![0, 3, 4],
                small: vec![1, 2, 5],
                next_large: AtomicUsize::new(0),
                limit: 2,
            }),
        };
        assert_eq!(batch.claim(2), Some(1));
        assert_eq!(batch.claim(0), Some(0));
        assert_eq!(batch.claim(1), Some(3));
        assert_eq!(batch.claim(1), Some(4));
        assert_eq!(batch.claim(1), Some(2));
        assert_eq!(batch.claim(2), Some(5));
        assert_eq!(batch.claim(2), None);
        assert_eq!(batch.claim(0), None);
    }

    #[test]
    fn workers_and_scratch_state_are_reused_and_joined_at_stage_end() {
        let created = AtomicUsize::new(0);
        let input = [1; 128];
        with_workers(
            3,
            false,
            |used: &mut bool, _: &i32| {
                if !*used {
                    created.fetch_add(1, Ordering::Relaxed);
                    *used = true;
                }
                Ok(1)
            },
            |pool| {
                for _ in 0..20 {
                    let (_, values) = pool.run(&input[..], |_| {})?;
                    assert_eq!(values, input);
                }
                Ok(())
            },
        )
        .unwrap();
        assert!((1..=3).contains(&created.load(Ordering::Relaxed)));
    }

    #[test]
    fn failed_batch_drains_before_next_group_and_serial_fallback_works() {
        for count in [0, 3] {
            with_workers(
                count,
                false,
                |_: &mut (), i: &usize| {
                    if *i == 6 {
                        return Err("中断".into());
                    }
                    Ok(*i)
                },
                |pool| {
                    assert_eq!(
                        pool.run((0..128).collect::<Vec<_>>(), |_| {}).unwrap_err(),
                        "中断"
                    );
                    let (input, out) = pool.run((7..512).collect(), |_| {})?;
                    assert_eq!(input, out);
                    Ok(())
                },
            )
            .unwrap();
        }
    }

    #[test]
    #[cfg(panic = "unwind")]
    fn panicked_worker_cannot_publish_a_partial_window_or_strand_the_others() {
        let result = ordered(
            &[0u8; 128],
            |_: &mut (), _| -> R<()> { panic!("模拟任务异常退出") },
            |_| panic!("异常任务不能标记完成"),
        );
        assert_eq!(result.unwrap_err(), INTERRUPTED);
    }

    #[test]
    fn order_matches_input_when_completion_order_differs() {
        let inputs: Vec<_> = (0..WINDOW).collect();
        let mut completed = 0;
        let rows = ordered(
            &inputs,
            |_: &mut (), index| {
                if *index == 0 {
                    thread::sleep(Duration::from_millis(10));
                }
                Ok(*index)
            },
            |_| completed += 1,
        )
        .unwrap();
        assert_eq!(rows, inputs);
        assert_eq!(completed, inputs.len());
    }

    #[test]
    fn producer_cancellation_is_seen_before_another_window() {
        let stop = AtomicBool::new(false);
        let mut completed = 0;
        let rows = ordered(
            &[0u8; WINDOW],
            |_: &mut (), _| check_stop(&stop),
            |_| {
                completed += 1;
                stop.store(true, Ordering::Release);
            },
        );
        assert_eq!(rows.unwrap_err(), STOP);
        assert!((1..WINDOW).contains(&completed));
    }

    #[test]
    fn last_file_error_never_yields_a_partial_inventory() {
        let inputs: Vec<_> = (0..WINDOW).collect();
        let result = ordered(
            &inputs,
            |_: &mut (), index| {
                if *index == WINDOW - 1 {
                    return Err("末文件写入失败".into());
                }
                Ok(*index)
            },
            |_| {},
        );
        assert_eq!(result.unwrap_err(), "末文件写入失败");
    }
}
