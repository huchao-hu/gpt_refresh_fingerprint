//! 只阻塞指定的阶段，验证同一调度器里其他工作仍能前进。所有查询使用 Probe。
use super::*;
use std::time::Instant as Clock;

pub(in super::super) struct SelectionGate {
    entered: mpsc::Sender<()>,
    resume: mpsc::Receiver<()>,
}

impl SelectionGate {
    fn install(jobs: &Refreshes) -> (mpsc::Receiver<()>, mpsc::Sender<()>) {
        let (entered, reached) = mpsc::channel();
        let (release, resume) = mpsc::channel();
        *jobs.pause_selection.lock().unwrap() = Some(Self { entered, resume });
        (reached, release)
    }

    pub(in super::super) fn pause(self) {
        let _ = self.entered.send(());
        let _ = self.resume.recv_timeout(Duration::from_secs(4));
    }
}

#[test]
fn deadline_starts_adjacent_accounts_without_waiting_for_a_free_slot_event() {
    with_sandbox_runtime(|app| {
        let path = app.storage.with_gpt(|p| Ok(p.to_owned())).unwrap();
        save(app, 5, 1, 0);
        let ids = ["first", "second"].map(|name| {
            let id = login_fixture(&path, &format!("{name}@example.test"));
            follow(app, &id);
            id
        });
        let db = rusqlite::Connection::open(&path).unwrap();
        let first = now() + 2;
        for (offset, id) in ids.iter().enumerate() {
            db.execute(
                "UPDATE subscriptions SET plan_at=?1 WHERE account_id=?2",
                rusqlite::params![first + offset as u64 - 3600, id],
            )
            .unwrap();
        }
        let h = Harness::start(app);
        // 第一个请求一直占用名额，第二个必须靠自己的到点通知启动。
        let mut gates = Vec::new();
        for (offset, name) in ["first", "second"].into_iter().enumerate() {
            let due = first + offset as u64;
            let (email, gate) = h
                .started
                .recv_timeout(Duration::from_secs(4))
                .expect("空闲并发下漏掉了下一次计划时间");
            let started = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap();
            assert_eq!(email, format!("{name}@example.test"));
            assert_eq!(started.as_secs(), due, "应在到点后的 1 秒内开始");
            eprintln!(
                "{name} dispatch delay: {:?}",
                started - Duration::from_secs(due)
            );
            gates.push(gate);
        }
        for gate in gates {
            gate.send(Ok(None)).unwrap();
        }
        for _ in 0..2 {
            assert_eq!(h.done()["result"]["change"], "account");
        }
        assert!(h.started.try_recv().is_err());
    });
}

#[test]
fn deadline_rearms_the_only_account_from_its_committed_slot() {
    with_sandbox_runtime(|app| {
        let path = app.storage.with_gpt(|p| Ok(p.to_owned())).unwrap();
        let id = login_fixture(&path, "next-slot@example.test");
        follow(app, &id);
        let db = rusqlite::Connection::open(path).unwrap();
        // 上一轮晚到近一小时，保存成功后只差 2 秒就到原计划下一格。
        let next = now() + 2;
        db.execute("UPDATE subscriptions SET plan_at=?1", [next - 7200])
            .unwrap();
        let h = Harness::start(app);
        h.next().1.send(Ok(None)).unwrap();
        h.done();
        let (_, gate) = h
            .started
            .recv_timeout(Duration::from_secs(4))
            .expect("在途账号提交后没有恢复下一轮定时唤醒");
        assert_eq!(now(), next);
        gate.send(Ok(None)).unwrap();
        h.done();
        assert!(h.started.try_recv().is_err());
    });
}

#[test]
fn deadline_schedule_changed_in_flight_rechecks_after_releasing_the_ticket() {
    with_sandbox_runtime(|app| {
        let path = app.storage.with_gpt(|p| Ok(p.to_owned())).unwrap();
        let id = login_fixture(&path, "reschedule@example.test");
        follow(app, &id);
        let h = Harness::start(app);
        let (_, old) = h.next();
        let jobs = &app.gpt.subscriptions;
        let (reached, resume) = SelectionGate::install(jobs);
        test_request(
            app,
            json!({
                "action":"setSubscriptionSchedule","id":id,
                "schedule":{"mode":"custom","minutes":1}
            }),
        )
        .unwrap();
        reached.recv_timeout(Duration::from_secs(2)).unwrap();
        resume.send(()).unwrap();
        // SQL 挑选新计划时旧请求仍在去重表中，不得重复发起。
        assert!(h.started.recv_timeout(Duration::from_millis(150)).is_err());
        old.send(Ok(None)).unwrap();
        assert_eq!(h.done()["result"]["change"], "skipped");
        let (_, new) = h
            .started
            .recv_timeout(Duration::from_millis(1200))
            .expect("旧请求结束后丢失了新计划");
        new.send(Ok(None)).unwrap();
        assert_eq!(h.done()["result"]["change"], "account");
        assert!(h.started.try_recv().is_err());
    });
}

#[test]
fn deadline_idle_notifications_and_manual_refresh_do_not_rescan() {
    with_sandbox_runtime(|app| {
        let path = app.storage.with_gpt(|p| Ok(p.to_owned())).unwrap();
        let id = login_fixture(&path, "idle@example.test");
        follow(app, &id);
        let h = Harness::start(app);
        h.next().1.send(Ok(None)).unwrap();
        h.done();

        let jobs = &app.gpt.subscriptions;
        let (reached, resume) = SelectionGate::install(jobs);
        for _ in 0..32 {
            jobs.notify_both();
        }
        h.refresh(&id);
        h.next().1.send(Ok(None)).unwrap();
        h.done();
        assert!(matches!(
            reached.recv_timeout(Duration::from_millis(150)),
            Err(mpsc::RecvTimeoutError::Timeout)
        ));
        // 真正改变计划时，即使原先要等一小时，也必须立即重算一次。
        test_request(
            app,
            json!({
                "action":"setSubscriptionSchedule","id":id,
                "schedule":{"mode":"custom","minutes":1}
            }),
        )
        .unwrap();
        reached.recv_timeout(Duration::from_secs(2)).unwrap();
        resume.send(()).unwrap();
        let (_, gate) = h.started.recv_timeout(Duration::from_secs(2)).unwrap();
        gate.send(Ok(None)).unwrap();
        h.done();
        assert!(h.started.try_recv().is_err());
    });
}

#[test]
fn deadline_stale_result_without_schedule_change_does_not_spin() {
    with_sandbox_runtime(|app| {
        let path = app.storage.with_gpt(|p| Ok(p.to_owned())).unwrap();
        save(app, 5, 1, 0);
        let id = login_fixture(&path, "clock@example.test");
        let other = login_fixture(&path, "neighbor@example.test");
        follow(app, &id);
        follow(app, &other);
        // 系统时间回拨，不能覆盖较新的套餐，也不能因写入被拒而连续发起请求。
        let db = rusqlite::Connection::open(&path).unwrap();
        db.execute(
            "UPDATE accounts SET plan_at=?1 WHERE id=?2",
            rusqlite::params![now() + 3600, id],
        )
        .unwrap();
        db.execute(
            "UPDATE subscriptions SET plan_at=?1 WHERE account_id=?2",
            rusqlite::params![now() + 2 - 3600, other],
        )
        .unwrap();
        let h = Harness::start(app);
        let (name, gate) = h.next();
        assert_eq!(name, "clock@example.test");
        gate.send(Lookup {
            plan: Some("PLUS"),
            expiry: Ok(None),
        })
        .unwrap();
        assert_eq!(h.done()["result"]["change"], "skipped");
        let status = h.activity(&[id.clone(), other.clone()]);
        assert!(status["recheckAt"][&id].as_u64().unwrap() > now());
        assert!(status["recheckAt"][&other].is_null());
        // 另一个账号到点会触发真实选号，不得把冲突账号一起提前选中。
        let (name, gate) = h.started.recv_timeout(Duration::from_secs(4)).unwrap();
        assert_eq!(name, "neighbor@example.test");
        gate.send(Ok(None)).unwrap();
        assert_eq!(h.done()["result"]["change"], "account");
        assert!(h.started.recv_timeout(Duration::from_millis(200)).is_err());
    });
}

#[test]
fn deadline_schedule_edited_after_commit_outlives_the_old_result() {
    with_sandbox_runtime(|app| {
        let path = app.storage.with_gpt(|p| Ok(p.to_owned())).unwrap();
        let id = login_fixture(&path, "plan-window@example.test");
        follow(app, &id);
        let h = Harness::start(app);
        let (_, gate) = h.next();
        let jobs = &app.gpt.subscriptions;
        // 暂停在事务已提交、写入结果尚未通知查询任务的窗口内。
        let delay = jobs.rate.lock().unwrap();
        gate.send(Ok(None)).unwrap();
        let db = rusqlite::Connection::open(&path).unwrap();
        let start = Clock::now();
        loop {
            let confirmed: u64 = db
                .query_row(
                    "SELECT confirmed_at FROM subscriptions WHERE account_id=?1",
                    [&id],
                    |r| r.get(0),
                )
                .unwrap();
            if confirmed > 0 {
                break;
            }
            assert!(start.elapsed() < Duration::from_secs(2));
            std::thread::yield_now();
        }
        let (reached, resume) = SelectionGate::install(jobs);
        test_request(
            app,
            json!({
                "action":"setSubscriptionSchedule","id":id,
                "schedule":{"mode":"custom","minutes":1}
            }),
        )
        .unwrap();
        reached.recv_timeout(Duration::from_secs(2)).unwrap();
        resume.send(()).unwrap();
        assert!(h.started.recv_timeout(Duration::from_millis(180)).is_err());
        drop(delay);
        assert_eq!(h.done()["result"]["change"], "account");
        let (_, gate) = h
            .started
            .recv_timeout(Duration::from_millis(1200))
            .expect("提交后更改的计划没有唤醒");
        gate.send(Ok(None)).unwrap();
        assert_eq!(h.done()["result"]["change"], "account");
        assert!(h.started.try_recv().is_err());
    });
}

#[test]
fn deadline_manual_save_conflict_across_a_due_time_keeps_the_only_plan() {
    with_sandbox_runtime(|app| {
        let path = app.storage.with_gpt(|p| Ok(p.to_owned())).unwrap();
        let id = login_fixture(&path, "manual-gap@example.test");
        follow(app, &id);
        let db = rusqlite::Connection::open(&path).unwrap();
        let due = now() + 2;
        db.execute("UPDATE accounts SET plan_at=?1", [due + 900])
            .unwrap();
        db.execute("UPDATE subscriptions SET plan_at=?1", [due - 3600])
            .unwrap();

        let jobs = &app.gpt.subscriptions;
        let hold = jobs.writer.try_lock().unwrap();
        let h = Harness::start(app);
        h.refresh(&id);
        let (_, gate) = h.next();
        assert_eq!(h.activity(&[])["manual"]["running"], 1);
        gate.send(Lookup {
            plan: Some("PLUS"),
            expiry: Ok(None),
        })
        .unwrap();
        // 自动计划到点时手动查询已结束，结果尚未提交，不能重复查询。
        let wait = Duration::from_secs(due + 1)
            .saturating_sub(SystemTime::now().duration_since(UNIX_EPOCH).unwrap());
        assert!(h.started.recv_timeout(wait).is_err());
        assert_eq!(h.activity(&[])["saving"], 1);
        drop(hold);
        assert_eq!(h.done()["result"]["change"], "skipped");
        let status = h.activity(std::slice::from_ref(&id));
        assert!(status["recheckAt"][&id].as_u64().unwrap() > now());
        assert_eq!(
            subscriptions::scan(&path, now(), vec![], 2).unwrap().ids,
            [id]
        );
    });
}

fn dispatch_without_lookup(app: &Arc<AppRuntimeState>) -> Value {
    let (started, network) = mpsc::channel();
    let (completed, events) = mpsc::channel();
    let local = tokio::task::LocalSet::new();
    tauri::async_runtime::block_on(local.run_until(async {
        dispatch(app, &Probe { started, completed }, Lane::Automatic);
    }));
    tauri::async_runtime::block_on(local);
    assert!(network.try_recv().is_err());
    events.recv_timeout(Duration::from_secs(1)).unwrap()
}

#[test]
fn deadline_clock_rewind_between_selection_and_preparation_keeps_future_wake() {
    with_sandbox_runtime(|app| {
        let path = app.storage.with_gpt(|p| Ok(p.to_owned())).unwrap();
        let id = login_fixture(&path, "rewind@example.test");
        follow(app, &id);
        let due = now() + 600;
        let db = rusqlite::Connection::open(&path).unwrap();
        db.execute("UPDATE subscriptions SET plan_at=?1", [due - 3600])
            .unwrap();
        let jobs = &app.gpt.subscriptions;
        jobs.configure(app).unwrap();
        // 只模拟领取时的时间靠前，任务准备和重新选号都使用当前系统时间。
        assert_eq!(jobs.queue().automatic_step(due, 2), AutomaticStep::Scan);
        let batch = subscriptions::scan(&path, due, vec![], 2).unwrap();
        assert_eq!(batch.ids, [id.clone()]);
        assert_eq!(batch.next_at, None);
        jobs.queue().admit(id, due).unwrap();
        let event = dispatch_without_lookup(app);
        assert_eq!(event["result"]["change"], "skipped");
        assert_eq!(jobs.queue().automatic_step(now(), 2), AutomaticStep::Scan);
        let next = jobs.fill(app).unwrap();
        let mut queue = jobs.queue();
        queue.advance_scan(next);
        assert_eq!(
            queue.automatic_step(due - 1, 2),
            AutomaticStep::Wait(Some(due))
        );
        assert_eq!(queue.automatic_step(due, 2), AutomaticStep::Scan);
    });
}

#[test]
fn deadline_locked_reader_rearms_a_claim_even_without_other_tasks() {
    with_sandbox_runtime(|app| {
        let path = app.storage.with_gpt(|p| Ok(p.to_owned())).unwrap();
        let id = login_fixture(&path, "reader@example.test");
        follow(app, &id);
        let jobs = &app.gpt.subscriptions;
        jobs.configure(app).unwrap();
        assert_eq!(
            jobs.queue().automatic_step(now(), selection_window()),
            AutomaticStep::Scan
        );
        let next = jobs.fill(app).unwrap();
        jobs.queue().advance_scan(next);
        let db = rusqlite::Connection::open(&path).unwrap();
        db.execute_batch("BEGIN EXCLUSIVE").unwrap();
        let event = dispatch_without_lookup(app);
        db.execute_batch("ROLLBACK").unwrap();
        assert_eq!(event["id"], id);
        let t = now();
        let ready = subscriptions::scan(&path, t, vec![], 2).unwrap().ids.len();
        let step = jobs.queue().automatic_step(t + 2, selection_window());

        assert_eq!(event["issue"], "storage");
        assert_eq!(ready, 1);
        assert_eq!(step, AutomaticStep::Scan, "独立的读库错误不能丢失下次唤醒");
    });
}

#[test]
fn dispatch_slow_automatic_callback_cannot_block_manual_commit() {
    #[derive(Clone)]
    struct BlockingProbe {
        entered: mpsc::Sender<()>,
        release: Arc<Mutex<mpsc::Receiver<()>>>,
        completed: mpsc::Sender<Value>,
    }
    impl Driver for BlockingProbe {
        async fn lookup(&self, job: &Job) -> Lookup {
            if job.automatic() {
                let _ = self.entered.send(());
                let _ = self
                    .release
                    .lock()
                    .unwrap()
                    .recv_timeout(Duration::from_secs(5));
            }
            Ok(None).into()
        }
        fn emit(&self, event: Value) {
            if event["running"] == false {
                let _ = self.completed.send(event);
            }
        }
    }
    with_sandbox_runtime(|app| {
        let path = app.storage.with_gpt(|p| Ok(p.to_owned())).unwrap();
        save(app, 1, 1, 0);
        follow(app, &login_fixture(&path, "auto-block@example.test"));
        let id = login_fixture(&path, "manual-free@example.test");
        let (entered, started) = mpsc::channel();
        let (release, gate) = mpsc::channel();
        let (completed, done) = mpsc::channel();
        let job = launch(
            app.clone(),
            BlockingProbe {
                entered,
                release: Arc::new(Mutex::new(gate)),
                completed,
            },
        )
        .unwrap();
        let jobs = &app.gpt.subscriptions;
        jobs.notify_both();
        let active = started.recv_timeout(Duration::from_secs(3));
        let accepted = jobs.enqueue(app, id.clone());
        let manual = done.recv_timeout(Duration::from_millis(1500));
        let _ = release.send(());
        let _ = done.recv_timeout(Duration::from_secs(3));
        app.shutdown_flag.store(true, Ordering::Release);
        app.gpt.stop_subscriptions();
        job.join().unwrap();
        active.unwrap();
        accepted.unwrap();
        let event = manual.expect("自动回调阻塞了手动查询或保存");
        assert_eq!(event["id"], id);
        assert_eq!(event["result"]["change"], "account");
    });
}

#[test]
fn dispatch_manual_does_not_wait_for_automatic_selection() {
    with_sandbox_runtime(|app| {
        let path = app.storage.with_gpt(|p| Ok(p.to_owned())).unwrap();
        let id = login_fixture(&path, "manual-select@example.test");
        save(app, 1, 1, 0);
        let (reached, release) = SelectionGate::install(&app.gpt.subscriptions);
        let h = Harness::start(app);
        reached.recv_timeout(Duration::from_secs(3)).unwrap();
        let start = Clock::now();
        h.refresh(&id);
        let manual = h.started.recv_timeout(Duration::from_millis(1500));
        release.send(()).unwrap();
        let (email, gate) = manual.expect("自动取号阻塞了手动查询");
        eprintln!("manual during suspended selection: {:?}", start.elapsed());
        assert_eq!(email, "manual-select@example.test");
        gate.send(Ok(None)).unwrap();
        assert_eq!(h.done()["result"]["change"], "account");
    });
}

#[test]
fn dispatch_both_lanes_refill_while_writes_are_held() {
    with_sandbox_runtime(|app| {
        let path = app.storage.with_gpt(|p| Ok(p.to_owned())).unwrap();
        save(app, 1, 1, 0);
        for n in 0..2 {
            let id = login_fixture(&path, &format!("auto-writer-{n}@example.test"));
            follow(app, &id);
        }
        let manual = ["one", "two"]
            .map(|s| login_fixture(&path, &format!("manual-writer-{s}@example.test")));
        let writer = app.gpt.subscriptions.writer.try_lock().unwrap();
        let h = Harness::start(app);
        for id in &manual {
            h.refresh(id);
        }
        let (a, b) = (h.next(), h.next());
        let start = Clock::now();
        a.1.send(Ok(None)).unwrap();
        b.1.send(Ok(None)).unwrap();
        let mut gates = Vec::new();
        for _ in 0..2 {
            let Ok(next) = h.started.recv_timeout(Duration::from_millis(1500)) else {
                break;
            };
            gates.push(next.1);
        }
        let elapsed = start.elapsed();
        let held = h.activity(&[]);
        drop(writer);
        assert_eq!(gates.len(), 2, "两组的写入等待都不应占用查询名额");
        assert_eq!(held["saving"], 2);
        for lane in ["automatic", "manual"] {
            assert_eq!(held[lane], json!({"queued":0,"running":1}));
        }
        eprintln!("both refills with 2 uncommitted results: {elapsed:?}");
        for gate in gates {
            gate.send(Ok(None)).unwrap();
        }
        for _ in 0..4 {
            assert_eq!(h.done()["result"]["change"], "account");
        }
    });
}

#[test]
fn dispatch_storage_backpressure_is_per_lane_and_releases_on_finish() {
    let mut q = Queue::default();
    q.limits = Some(subscriptions::Limits {
        automatic: 1,
        manual: 1,
    });
    q.enqueue("a".to_owned()).unwrap();
    q.enqueue("b".to_owned()).unwrap();
    q.admit("due".to_owned(), 42).unwrap();
    assert_eq!(q.take(Lane::Manual, BATCH), ["a"]);
    assert!(q.begin("a"));
    q.seal("a", usize::MAX / 2);
    assert!(q.take(Lane::Manual, BATCH).is_empty());
    assert_eq!(q.take(Lane::Automatic, BATCH), ["due"]);
    assert!(q.finish("a"));
    assert_eq!(q.take(Lane::Manual, BATCH), ["b"]);
    assert_eq!(activity(&q)["saving"], 0);
}

#[test]
fn dispatch_sqlite_reserved_writer_allows_new_preparations() {
    with_sandbox_runtime(|app| {
        let path = app.storage.with_gpt(|p| Ok(p.to_owned())).unwrap();
        save(app, 1, 2, 0);
        let ids = ["a", "b", "c"].map(|s| login_fixture(&path, &format!("db-{s}@example.test")));
        let h = Harness::start(app);
        h.refresh(&ids[0]);
        h.refresh(&ids[1]);
        let (one, two) = (h.next(), h.next());
        // 用真实 SQLite 连接占住写入权。RESERVED 状态仍允许其它连接读取。
        let db = rusqlite::Connection::open(&path).unwrap();
        db.execute_batch("BEGIN IMMEDIATE").unwrap();
        one.1.send(Ok(None)).unwrap();
        let jobs = &app.gpt.subscriptions;
        let start = Clock::now();
        while jobs.writer.try_lock().is_ok() {
            assert!(start.elapsed() < Duration::from_secs(3));
            std::thread::yield_now();
        }
        let at = Clock::now();
        h.refresh(&ids[2]);
        let third = h.started.recv_timeout(Duration::from_millis(1200));
        let elapsed = at.elapsed();
        db.execute_batch("ROLLBACK").unwrap();
        let (email, gate) = third.expect("另一个结果等候 SQLite 写入时阻塞了独立读连接");
        eprintln!("new lookup with SQLite writer reserved: {elapsed:?}");
        assert_eq!(email, "db-c@example.test");
        two.1.send(Ok(None)).unwrap();
        gate.send(Ok(None)).unwrap();
        for _ in 0..3 {
            assert_eq!(h.done()["result"]["change"], "account");
        }
    });
}

#[test]
fn dispatch_recorded_proxy_block_does_not_require_another_exclusive_lock() {
    with_sandbox_runtime(|app| {
        let path = app.storage.with_gpt(|p| Ok(p.to_owned())).unwrap();
        let id = login_fixture(&path, "blocked@example.test");
        save(app, 1, 1, 0);
        let db = rusqlite::Connection::open(&path).unwrap();
        db.execute("UPDATE subscription_settings SET proxy='corrupt'", [])
            .unwrap();
        let h = Harness::start(app);
        h.refresh(&id);
        assert_eq!(h.done()["result"]["change"], "skipped");
        let revision = || {
            db.query_row(
                "SELECT revision FROM subscription_settings WHERE proxy_blocked=1",
                [],
                |r| r.get::<_, u64>(0),
            )
            .unwrap()
        };
        let before = revision();
        // 已经记录了代理异常，后续请求应只读返回，不能等待其他读者离开。
        let returned = app
            .storage
            .with_gpt_snapshot(|_| {
                h.refresh(&id);
                Ok(h.completed.recv_timeout(Duration::from_millis(1500)))
            })
            .unwrap();
        assert_eq!(
            returned.expect("重复等待目录写锁")["result"]["change"],
            "skipped"
        );
        assert_eq!(revision(), before);
        assert!(h.started.try_recv().is_err());
    });
}

#[test]
fn adaptive_sql_groups_ready_accounts_without_waiting_or_losing_slots() {
    for lane in [Lane::Automatic, Lane::Manual] {
        for (n, lengths) in [(1, vec![1]), (8, vec![8]), (20, vec![7, 7, 6])] {
            let mut q = Queue::default();
            q.limits = Some(subscriptions::Limits {
                automatic: 20,
                manual: 20,
            });
            let ids: Vec<_> = (0..n).map(|n| n.to_string()).collect();
            for id in &ids {
                match lane {
                    Lane::Automatic => q.admit(id.clone(), 1).unwrap(),
                    Lane::Manual => q.enqueue(id.clone()).unwrap(),
                }
            }
            let groups = q.take_groups(lane, 24);
            assert_eq!(groups.iter().map(Vec::len).collect::<Vec<_>>(), lengths);
            assert_eq!(groups.into_iter().flatten().collect::<Vec<_>>(), ids);
            assert_eq!(activity(&q)["preparing"], n);
        }
    }
}

#[test]
fn adaptive_sql_reader_preserves_missing_and_out_of_order_rows_without_holding_a_lock() {
    with_sandbox_runtime(|app| {
        let path = app.storage.with_gpt(|p| Ok(p.to_owned())).unwrap();
        let mut ids: Vec<_> = (0..7)
            .map(|n| login_fixture(&path, &format!("batch-read-{n}@example.test")))
            .collect();
        ids.reverse();
        ids.insert(2, "missing".to_owned());
        let db = rusqlite::Connection::open(&path).unwrap();
        db.busy_timeout(Duration::ZERO).unwrap();
        db.execute("UPDATE accounts SET expires_at=1 WHERE id=?1", [&ids[5]])
            .unwrap();
        let mut seen = Vec::new();
        worker::prepare_group(app, &ids, false, |row| {
            if seen.is_empty() {
                // 第一条交付时不能仍持有本组的 SQLite 游标或读锁。
                db.execute("UPDATE accounts SET note='updated' WHERE id=?1", [&ids[7]])
                    .unwrap();
            }
            seen.push(row.map(|item| item.unwrap().email().to_owned()));
            true
        })
        .unwrap();
        assert_eq!(seen.len(), ids.len());
        assert_eq!(seen[2], Err(subscriptions::MISSING.into()));
        assert_eq!(seen[5], Err(subscriptions::NO_AUTH.into()));
        for (i, n) in [(0, 6), (1, 5), (3, 4), (4, 3), (6, 1), (7, 0)] {
            assert_eq!(seen[i], Ok(format!("batch-read-{n}@example.test")));
        }
    });
}

#[test]
fn dispatch_groups_use_free_readers_without_a_fixed_account_cap() {
    let mut q = Queue::default();
    q.limits = Some(subscriptions::Limits {
        automatic: 96,
        manual: 5,
    });
    for n in 0..110 {
        q.admit(format!("auto-{n}"), 1).unwrap();
    }
    for n in 0..10 {
        q.enqueue(format!("manual-{n}")).unwrap();
    }
    let groups = q.take_groups(Lane::Automatic, 10);
    assert_eq!(groups.len(), 10);
    assert!(groups.iter().all(|group| group.len() == 8));
    assert_eq!(activity(&q)["preparing"], 80);
    assert!(q.take_groups(Lane::Automatic, 10).is_empty());
    let manual = q.take_groups(Lane::Manual, 10);
    assert_eq!(
        manual.into_iter().flatten().collect::<Vec<_>>(),
        ["manual-0", "manual-1", "manual-2", "manual-3", "manual-4"]
    );
    for group in &groups {
        q.read_complete(Lane::Automatic);
        for id in group {
            assert!(q.begin(id));
        }
    }
    let rest = q.take_groups(Lane::Automatic, 10);
    assert_eq!(rest.iter().map(Vec::len).sum::<usize>(), 16);
    assert_eq!(activity(&q)["automatic"], json!({"running":80,"queued":14}));
    assert_eq!(activity(&q)["manual"]["queued"], 5);
}

#[test]
fn dispatch_each_prepared_row_is_delivered_before_the_next_is_read() {
    with_sandbox_runtime(|app| {
        let path = app.storage.with_gpt(|p| Ok(p.to_owned())).unwrap();
        let ids =
            ["first", "second"].map(|tag| login_fixture(&path, &format!("{tag}@example.test")));
        let db = rusqlite::Connection::open(&path).unwrap();
        let mut n = 0;
        worker::prepare_group(app, &ids, false, |prepared| {
            if n == 0 {
                assert!(prepared.unwrap().is_some());
                db.execute("UPDATE accounts SET expires_at=1 WHERE id=?1", [&ids[1]])
                    .unwrap();
            } else {
                assert_eq!(prepared.err().as_deref(), Some(subscriptions::NO_AUTH));
            }
            n += 1;
            true
        })
        .unwrap();
        assert_eq!(n, 2);
    });
}

#[test]
fn dispatch_missing_accounts_do_not_discard_their_group() {
    with_sandbox_runtime(|app| {
        let path = app.storage.with_gpt(|p| Ok(p.to_owned())).unwrap();
        save(app, 1, 64, 0);
        // 预先排队，让有效编号与已移除的编号同批读取。
        let mut ids: Vec<_> = (0..34).map(|i| format!("missing-{i}")).collect();
        for i in [1, 33] {
            ids[i] = login_fixture(&path, &format!("present-{i}@example.test"));
        }
        for id in &ids {
            test_request(app, json!({"action":"refreshSubscription","id":id})).unwrap();
        }
        let h = Harness::start(app);
        for _ in 0..2 {
            h.next().1.send(Ok(None)).unwrap();
        }
        let mut completed = std::collections::HashSet::new();
        for _ in &ids {
            let event = h.done();
            let id = event["id"].as_str().unwrap();
            assert!(completed.insert(id.to_owned()));
            if id.starts_with("missing-") {
                assert_eq!(event["issue"], "missing");
            } else {
                assert_eq!(event["result"]["change"], "account");
            }
        }
        assert!(ids.iter().all(|id| completed.contains(id)));
        assert!(h.started.try_recv().is_err());
        let activity = h.activity(&[]);
        assert_eq!(activity["manual"], json!({"running":0,"queued":0}));
        assert_eq!(activity["preparing"], 0);
        assert_eq!(activity["saving"], 0);
    });
}

#[test]
fn dispatch_foreground_start_after_selection_keeps_the_due_ticket() {
    with_sandbox_runtime(|app| {
        let path = app.storage.with_gpt(|p| Ok(p.to_owned())).unwrap();
        let id = login_fixture(&path, "handoff@example.test");
        follow(app, &id);
        let jobs = &app.gpt.subscriptions;
        jobs.configure(app).unwrap();
        jobs.fill(app).unwrap();
        let group = jobs.queue().take_groups(Lane::Automatic, 1).pop().unwrap();
        assert_eq!(group, std::slice::from_ref(&id));

        let foreground = app.gpt.tasks.start(7).unwrap();
        let (started, network) = mpsc::channel();
        let (completed, events) = mpsc::channel();
        let local = tokio::task::LocalSet::new();
        let epoch = jobs.queue().schedule_epoch;
        tauri::async_runtime::block_on(local.run_until(worker::run_group(
            app.clone(),
            Probe { started, completed },
            group,
            Lane::Automatic,
            epoch,
        )));
        tauri::async_runtime::block_on(local);
        assert_eq!(
            activity(&jobs.queue())["automatic"],
            json!({"queued":1,"running":0})
        );
        assert_eq!(activity(&jobs.queue())["preparing"], 0);
        assert!(network.try_recv().is_err());
        assert!(events.try_recv().is_err());

        let h = Harness::start(app);
        drop(foreground);
        let (email, gate) = h.started.recv_timeout(Duration::from_millis(1500)).unwrap();
        assert_eq!(email, "handoff@example.test");
        gate.send(Ok(None)).unwrap();
        assert_eq!(h.done()["result"]["change"], "account");
        assert!(h.started.try_recv().is_err());
    });
}

#[test]
fn dispatch_foreground_drop_resumes_due_work_without_polling() {
    with_sandbox_runtime(|app| {
        let path = app.storage.with_gpt(|p| Ok(p.to_owned())).unwrap();
        let id = login_fixture(&path, "resume@example.test");
        follow(app, &id);
        let foreground = app.gpt.tasks.start(4).unwrap();
        let h = Harness::start(app);
        let start = Clock::now();
        while app.gpt.subscriptions.queue().limits.is_none() {
            assert!(start.elapsed() < Duration::from_secs(4));
            std::thread::yield_now();
        }
        assert!(h.started.recv_timeout(Duration::from_millis(70)).is_err());
        let at = Clock::now();
        drop(foreground);
        let (_, gate) = h
            .started
            .recv_timeout(Duration::from_millis(1500))
            .expect("前台任务结束后仍在等下一次轮询");
        eprintln!("after foreground: {:?}", at.elapsed());
        gate.send(Ok(None)).unwrap();
        assert_eq!(h.done()["result"]["change"], "account");
    });
}
