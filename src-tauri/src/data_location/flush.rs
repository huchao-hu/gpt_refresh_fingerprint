//! 只在本次迁移期间并行等待落盘。生产者仍按清单顺序读取、复制和计算摘要。
use super::{check_stop, io, R};
use std::{
    fs::File,
    sync::{
        atomic::AtomicBool,
        mpsc::{sync_channel, RecvTimeoutError, TrySendError},
        Mutex,
    },
    thread,
    time::Duration,
};

const WORKERS: usize = 3;
const QUEUED: usize = 3;
const POLL: Duration = Duration::from_millis(25);
const STALL_LIMIT: Duration = Duration::from_secs(1);
const INTERRUPTED: &str = "数据写入线程异常";

#[cfg(test)]
thread_local! {
    pub(super) static FAIL_FINAL_SYNC: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

pub(super) fn with_flushes(
    count: usize,
    grouped: bool,
    stop: &AtomicBool,
    copy: impl FnOnce(&mut dyn FnMut(File) -> R<()>) -> R<()>,
) -> R<()> {
    let workers = if count < 8 { 0 } else { WORKERS };
    #[cfg(test)]
    let failure = FAIL_FINAL_SYNC
        .with(|flag| flag.replace(false))
        .then(|| std::sync::atomic::AtomicUsize::new(count));
    schedule(
        workers,
        grouped,
        stop,
        |file: File| {
            #[cfg(test)]
            if failure.as_ref().is_some_and(|remaining| {
                remaining.fetch_sub(1, std::sync::atomic::Ordering::Relaxed) == 1
            }) {
                return Err("最后一次写盘确认失败".into());
            }
            file.sync_all().map_err(io)
        },
        copy,
    )
}

fn schedule<T: Send>(
    workers: usize,
    grouped: bool,
    stop: &AtomicBool,
    sync: impl Fn(T) -> R<()> + Sync,
    copy: impl FnOnce(&mut dyn FnMut(T) -> R<()>) -> R<()>,
) -> R<()> {
    check_stop(stop)?;
    if workers == 0 {
        copy(&mut |file| {
            check_stop(stop)?;
            sync(file)
        })?;
        return check_stop(stop);
    }
    // 最多三个正在落盘、三个排队。队列仅保存句柄，空闲线程领取下一份文件。
    let (send, receive) = sync_channel(QUEUED);
    let queue = Mutex::new(receive);
    thread::scope(|scope| {
        let mut handles = Vec::with_capacity(workers);
        // 普通模式合并空位通知。分组模式下每组最多 WORKERS 份回执，工作线程无需等生产者读取。
        let (notify, available) = sync_channel(WORKERS);
        for _ in 0..workers {
            let (queue, sync, notify) = (&queue, &sync, notify.clone());
            let worker = thread::Builder::new()
                .name("migration-flush".into())
                .spawn_scoped(scope, move || loop {
                    // 单独绑定领取结果，让互斥锁在执行磁盘操作前释放。
                    let next = queue.lock().map_err(|_| INTERRUPTED)?.recv();
                    let Ok(file) = next else { return Ok(()) };
                    if !grouped {
                        let _ = notify.try_send(());
                    }
                    check_stop(stop)?;
                    sync(file)?;
                    if grouped {
                        let _ = notify.try_send(());
                    }
                });
            match worker {
                Ok(handle) => handles.push(handle),
                Err(_) => break,
            }
        }
        drop(notify);
        #[cfg(test)]
        let wait = std::cell::Cell::new(Duration::ZERO);
        let check = || -> R<()> {
            check_stop(stop)?;
            if handles.iter().any(|h| h.is_finished()) {
                return Err(INTERRUPTED.into());
            }
            Ok(())
        };
        let receive = || -> R<bool> {
            check()?;
            #[cfg(test)]
            let start = std::time::Instant::now();
            let signal = available.recv_timeout(POLL);
            #[cfg(test)]
            wait.set(wait.get() + start.elapsed());
            match signal {
                Ok(()) => Ok(true),
                Err(RecvTimeoutError::Timeout) => Ok(false),
                Err(RecvTimeoutError::Disconnected) => Err(INTERRUPTED.into()),
            }
        };
        let mut submit = |mut file| {
            check()?;
            if handles.is_empty() {
                return sync(file);
            }
            loop {
                match send.try_send(file) {
                    Ok(()) => return Ok(()),
                    Err(TrySendError::Full(pending)) => file = pending,
                    Err(TrySendError::Disconnected(_)) => return Err(INTERRUPTED.into()),
                }
                receive()?;
                check()?;
            }
        };
        let group_writes = grouped && handles.len() == WORKERS;
        let result = if group_writes {
            grouped_copy(copy, submit, receive)
        } else {
            copy(&mut submit)
        };
        #[cfg(test)]
        let drain = std::time::Instant::now();
        drop(send);
        // 最后一次提交仍可能失败。无论复制结果如何，都等所有线程释放文件再返回。
        let mut synced = Ok(());
        for handle in handles {
            let done = handle.join().unwrap_or_else(|_| Err(INTERRUPTED.into()));
            synced = synced.and(done);
        }
        #[cfg(test)]
        if std::env::var_os("AEGIS_BENCH_SAMPLE").is_some() {
            eprintln!(
                "group_writes={group_writes} flush_dispatch_wait_ms={:.3} flush_drain_ms={:.3}",
                wait.get().as_secs_f64() * 1000.0,
                drain.elapsed().as_secs_f64() * 1000.0
            );
        }
        synced.and(result).and_then(|()| check_stop(stop))
    })
}

// 机械盘上先连续写好三个文件，再一起交给三个线程分别确认写盘。
// 每组等完所有回执再开启下一组，慢盘长时间没有进展时退回普通派发，不重发已提交的文件。
fn grouped_copy<T>(
    copy: impl FnOnce(&mut dyn FnMut(T) -> R<()>) -> R<()>,
    mut submit: impl FnMut(T) -> R<()>,
    mut receive: impl FnMut() -> R<bool>,
) -> R<()> {
    let mut group = Vec::with_capacity(WORKERS);
    let mut grouped = true;
    copy(&mut |file| {
        if !grouped {
            return submit(file);
        }
        group.push(file);
        if group.len() < WORKERS {
            return Ok(());
        }
        group.drain(..).try_for_each(&mut submit)?;
        for _ in 0..WORKERS {
            let mut idle = Duration::ZERO;
            while !receive()? {
                idle += POLL;
                if idle >= STALL_LIMIT {
                    #[cfg(test)]
                    if std::env::var_os("AEGIS_BENCH_SAMPLE").is_some() {
                        eprintln!("flush_mode=stream_after_stall");
                    }
                    grouped = false;
                    return Ok(());
                }
            }
        }
        Ok(())
    })?;
    // 尾批不足三个，外层 join 已覆盖最后一次写盘结果。
    group.into_iter().try_for_each(submit)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    const LIMIT: Duration = Duration::from_secs(5);

    #[test]
    fn final_error_is_observed_even_without_another_dispatch() {
        for (workers, grouped) in [(0, false), (1, false), (WORKERS, false), (WORKERS, true)] {
            let calls = AtomicUsize::new(0);
            let result = schedule(
                workers,
                grouped,
                &AtomicBool::new(false),
                |i| {
                    calls.fetch_add(1, Ordering::Relaxed);
                    if i == 31 {
                        Err("最后一次写入失败".into())
                    } else {
                        Ok(())
                    }
                },
                |send| (0..32).try_for_each(send),
            );
            assert_eq!(result.unwrap_err(), "最后一次写入失败");
            assert_eq!(calls.load(Ordering::Relaxed), 32);
        }
    }

    #[test]
    fn slow_first_file_does_not_block_other_workers() {
        let (release, done) = sync_channel(1);
        let done = Mutex::new(done);
        schedule(
            WORKERS,
            true,
            &AtomicBool::new(false),
            |i| {
                if i == 0 {
                    done.lock()
                        .unwrap()
                        .recv_timeout(LIMIT)
                        .map_err(|_| "其他线程未领取任务")?;
                } else if i == 31 {
                    release.send(()).unwrap();
                }
                Ok(())
            },
            |send| (0..32).try_for_each(send),
        )
        .unwrap();
    }

    #[test]
    fn partial_group_is_dropped_on_failure_and_each_success_is_sent_once() {
        for count in 0..=10 {
            let mut sent = Vec::new();
            let mut confirmed = 0;
            grouped_copy(
                |push| (0..count).try_for_each(push),
                |item| {
                    sent.push(item);
                    Ok(())
                },
                || {
                    confirmed += 1;
                    Ok(true)
                },
            )
            .unwrap();
            assert!(sent.into_iter().eq(0..count));
            assert_eq!(confirmed, count / WORKERS * WORKERS);
        }
        let mut sent = Vec::new();
        let result = grouped_copy(
            |push| {
                (0..5).try_for_each(push)?;
                Err("已取消".into())
            },
            |item| {
                sent.push(item);
                Ok(())
            },
            || Ok(true),
        );
        assert!(result.is_err());
        assert_eq!(sent, [0, 1, 2]);
    }

    #[test]
    fn full_queue_can_be_cancelled_before_the_busy_worker_finishes() {
        let stop = AtomicBool::new(false);
        let (full, start) = sync_channel(1);
        let (returned, finish) = sync_channel(1);
        let gates = Mutex::new((start, finish));
        let result = schedule(
            1,
            false,
            &stop,
            |i| {
                assert_eq!(i, 0);
                let gates = gates.lock().unwrap();
                gates.0.recv_timeout(LIMIT).unwrap();
                stop.store(true, Ordering::Release);
                gates.1.recv_timeout(LIMIT).unwrap();
                Ok(())
            },
            |send| {
                for i in 0..=QUEUED {
                    send(i)?;
                }
                full.send(()).unwrap();
                let result = send(QUEUED + 1);
                returned.send(()).unwrap();
                result
            },
        );
        assert_eq!(result, check_stop(&stop));
        assert!(result.is_err());
    }

    #[cfg(panic = "unwind")]
    #[test]
    fn disconnected_worker_releases_the_producer() {
        let result = schedule(
            1,
            false,
            &AtomicBool::new(false),
            |_| panic!("模拟写入线程异常退出"),
            |send| (0..32).try_for_each(send),
        );
        assert_eq!(result.unwrap_err(), INTERRUPTED);
    }
}
