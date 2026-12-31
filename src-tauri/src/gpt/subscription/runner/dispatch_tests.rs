//! 只阻塞指定的阶段，验证同一调度器里其他工作仍能前进。所有查询使用 Probe。
use super::*;
use std::time::Instant as Clock;

pub(in super::super) struct SelectionGate {
    entered: mpsc::Sender<()>,
    resume: mpsc::Receiver<()>,
}

impl SelectionGate {
    pub(in super::super) fn pause(self) {
        let _ = self.entered.send(());
        let _ = self.resume.recv_timeout(Duration::from_secs(4));
    }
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
        let (entered, reached) = mpsc::channel();
        let (release, resume) = mpsc::channel();
        *app.gpt.subscriptions.pause_selection.lock().unwrap() =
            Some(SelectionGate { entered, resume });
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
        tauri::async_runtime::block_on(local.run_until(worker::run_group(
            app.clone(),
            Probe { started, completed },
            group,
            Lane::Automatic,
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
