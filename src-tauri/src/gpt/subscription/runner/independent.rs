use super::*;

#[test]
fn subscriptions_auto_exceeds_the_old_preparation_limit() {
    with_sandbox_runtime(|app| {
        let path = app.storage.with_gpt(|p| Ok(p.to_owned())).unwrap();
        let total = BATCH + 5;
        save(app, 256, 5, 0);
        for i in 0..total {
            let id = login_fixture(&path, &format!("batch-{i}@example.test"));
            follow(app, &id);
        }
        let h = Harness::start(app);
        let gates: Vec<_> = (0..total).map(|_| h.next().1).collect();
        assert_eq!(
            h.activity(&[])["automatic"],
            json!({"running":total,"queued":0})
        );
        eprintln!(
            "{} simultaneous automatic queries with {} readers and saved 256",
            total,
            read_parallelism()
        );
        for gate in gates {
            gate.send(Ok(None)).unwrap();
        }
        for _ in 0..total {
            assert_eq!(h.done()["result"]["change"], "account");
        }
        assert!(h.started.try_recv().is_err());
    });
}

#[test]
fn subscriptions_cancelling_joined_manual_keeps_scheduled_query_and_only_one_owner() {
    let mut q = Queue::default();
    q.limits = Some(subscriptions::Limits {
        automatic: 1,
        manual: 1,
    });
    q.enqueue("due".into()).unwrap();
    q.admit("due".into(), 18).unwrap();
    q.enqueue("due".into()).unwrap();
    assert_eq!(activity(&q)["manual"]["queued"], 1);
    assert_eq!(activity(&q)["automatic"]["queued"], 0);
    assert!(q.cancel("due").unwrap());
    assert_eq!(activity(&q)["manual"]["queued"], 0);
    assert_eq!(activity(&q)["automatic"]["queued"], 1);
    assert_eq!(q.take(Lane::Automatic, BATCH), ["due"]);
    assert!(q.begin("due"));
    assert_eq!(q.seal("due", 0), Some(18));
    assert!(!q.finish("due"));
}

#[test]
fn subscriptions_lowering_during_preparation_returns_the_waiting_id() {
    let mut q = Queue::default();
    q.limits = Some(subscriptions::Limits {
        automatic: 2,
        manual: 2,
    });
    q.enqueue("a".into()).unwrap();
    q.enqueue("b".into()).unwrap();
    q.enqueue("c".into()).unwrap();
    assert_eq!(q.take(Lane::Manual, BATCH), ["a", "b"]);
    assert!(q.begin("a"));
    q.limits = Some(subscriptions::Limits {
        automatic: 1,
        manual: 1,
    });
    assert!(!q.begin("b"));
    assert_eq!(activity(&q)["manual"], json!({"running":1,"queued":2}));
    assert!(q.finish("a"));
    assert_eq!(q.take(Lane::Manual, BATCH), ["b"]);
}

#[test]
fn subscriptions_lowering_returns_multiple_manual_tasks_in_click_order() {
    let mut q = Queue::default();
    q.limits = Some(subscriptions::Limits {
        automatic: 1,
        manual: 4,
    });
    for id in ["a", "b", "c", "d", "e"] {
        q.enqueue(id.to_owned()).unwrap();
    }
    assert_eq!(q.take(Lane::Manual, BATCH), ["a", "b", "c", "d"]);
    assert!(q.begin("a"));
    q.invalidate();
    for id in ["c", "b", "d"] {
        assert!(!q.begin(id));
    }
    q.limits = Some(subscriptions::Limits {
        automatic: 1,
        manual: 2,
    });
    assert_eq!(q.take(Lane::Manual, BATCH), ["b"]);
    assert!(q.finish("a"));
    assert_eq!(q.take(Lane::Manual, BATCH), ["c"]);
    assert!(q.cancel("d").unwrap());
    assert_eq!(activity(&q)["manual"]["queued"], 1);
}

#[test]
fn subscriptions_manual_can_take_a_waiting_automatic_task() {
    with_sandbox_runtime(|app| {
        let path = app.storage.with_gpt(|p| Ok(p.to_owned())).unwrap();
        save(app, 1, 1, 0);
        let ids = ["a", "b"].map(|s| login_fixture(&path, &format!("promote-{s}@example.test")));
        for id in &ids {
            follow(app, id);
        }
        let h = Harness::start(app);
        let (first, auto) = h.next();
        let busy = h.activity(&ids);
        let waiting = ids
            .iter()
            .find(|id| busy["items"][id.as_str()]["phase"] == "queued")
            .unwrap();
        h.refresh(waiting);
        let (second, manual) = h.next();
        assert_ne!(first, second);
        let active = h.activity(&ids);
        for lane in ["automatic", "manual"] {
            assert_eq!(active[lane], json!({"running":1,"queued":0}));
        }
        manual.send(Ok(None)).unwrap();
        let done = h.done();
        assert_eq!(done["id"], waiting.as_str());
        assert_eq!(done["manual"], true);
        auto.send(Ok(None)).unwrap();
        h.done();
        let summary = app.gpt.subscriptions.progress(app, 1).unwrap();
        assert_eq!(summary["groups"][0]["automatic"], 2);
        assert!(h.started.try_recv().is_err());
    });
}

#[test]
fn subscriptions_both_lanes_use_actual_saved_concurrency_and_refill_immediately() {
    with_sandbox_runtime(|app| {
        let path = app.storage.with_gpt(|p| Ok(p.to_owned())).unwrap();
        save(app, 12, 6, 0);
        for index in 0..15 {
            let id = login_fixture(&path, &format!("auto-{index}@example.test"));
            if index % 2 == 0 {
                follow(app, &id);
            } else {
                test_request(
                    app,
                    json!({"action":"setSubscriptionSchedule","id":id,
                "schedule":{"mode":"custom","minutes":2880}}),
                )
                .unwrap();
            }
        }
        let manual: Vec<_> = (0..8)
            .map(|i| login_fixture(&path, &format!("hand-{i}@example.test")))
            .collect();
        let h = Harness::start(app);
        for id in &manual {
            h.refresh(id);
        }
        let mut auto_gates = Vec::new();
        let mut manual_gates = Vec::new();
        // 不放行任何网络响应，必须已经真实进入 12 + 6 次查询。
        for _ in 0..18 {
            let (email, release) = h.next();
            if email.starts_with("auto-") {
                auto_gates.push(release);
            } else {
                manual_gates.push(release);
            }
        }
        assert_eq!((auto_gates.len(), manual_gates.len()), (12, 6));
        let data = h.activity(&manual);
        assert_eq!(data["automatic"], json!({"running":12,"queued":3}));
        assert_eq!(data["manual"], json!({"running":6,"queued":2}));
        assert_eq!(data["items"][&manual[6]]["position"], 1);
        assert_eq!(data["items"][&manual[7]]["position"], 2);
        assert!(h.started.try_recv().is_err());
        let progress =
            test_request(app, json!({"action":"subscriptionProgress","version":1})).unwrap();
        assert_eq!(progress["activity"]["automatic"], data["automatic"]);
        assert_eq!(progress["activity"]["manual"], data["manual"]);
        assert_eq!(progress["capacity"]["saved"], 12);
        assert_eq!(progress["capacity"]["manualSaved"], 6);
        let start = std::time::Instant::now();
        auto_gates.pop().unwrap().send(Ok(None)).unwrap();
        let (email, gate) = h.next();
        let elapsed = start.elapsed();
        assert!(email.starts_with("auto-"));
        assert!(
            elapsed < Duration::from_millis(2500),
            "有多余等待 {elapsed:?}"
        );
        eprintln!("actual lookups 12 automatic + 6 manual; queues 3 + 2; refill {elapsed:?}");
        gate.send(Ok(None)).unwrap();
        for gate in auto_gates.into_iter().chain(manual_gates) {
            gate.send(Ok(None)).unwrap();
        }
        for _ in 0..4 {
            h.next().1.send(Ok(None)).unwrap();
        }
        let mut finished = std::collections::HashSet::new();
        for _ in 0..23 {
            let e = h.done();
            assert_eq!(e["result"]["change"], "account");
            assert!(finished.insert(e["id"].as_str().unwrap().to_owned()));
        }
        assert!(h.started.try_recv().is_err());
        let data = h.activity(&manual);
        for lane in ["automatic", "manual"] {
            assert_eq!(data[lane], json!({"queued":0,"running":0}));
        }
    });
}

#[test]
fn subscriptions_manual_in_flight_joins_due_plan_and_commits_once() {
    with_sandbox_runtime(|app| {
        let path = app.storage.with_gpt(|p| Ok(p.to_owned())).unwrap();
        let id = login_fixture(&path, "manual-first@example.test");
        follow(app, &id);
        let db = rusqlite::Connection::open(&path).unwrap();
        let revision = || {
            db.query_row(
                "SELECT revision FROM subscriptions WHERE account_id=?1",
                [&id],
                |r| r.get::<_, u64>(0),
            )
            .unwrap()
        };
        let before = revision();
        let foreground = app.gpt.tasks.start(1).unwrap();
        let h = Harness::start(app);
        h.refresh(&id);
        let (_, gate) = h.next();
        assert_eq!(h.activity(&[])["manual"]["running"], 1);
        drop(foreground);
        let jobs = &app.gpt.subscriptions;
        jobs.fill(app).unwrap();
        assert_eq!(jobs.queue().scheduled(), std::slice::from_ref(&id));
        assert_eq!(
            h.activity(&[])["automatic"],
            json!({"queued":0,"running":0})
        );
        gate.send(Ok(None)).unwrap();
        let event = h.done();
        assert_eq!(event["manual"], true);
        assert_eq!(event["result"]["change"], "account");
        assert_eq!(revision(), before + 1);
        assert!(worker::prepare(app, &id, true).unwrap().is_none());
        assert!(h.started.try_recv().is_err());
        let summary = jobs.progress(app, 0).unwrap();
        assert_eq!(summary["groups"][0]["automatic"], 1);
        assert_eq!(summary["groups"][0]["manualOnly"], 0);
    });
}

#[test]
fn subscriptions_manual_fifo_cancel_recheck_and_no_replay() {
    with_sandbox_runtime(|app| {
        let path = app.storage.with_gpt(|p| Ok(p.to_owned())).unwrap();
        save(app, 1, 2, 0);
        let ids: Vec<_> = (0..6)
            .map(|i| login_fixture(&path, &format!("user-{i}@example.test")))
            .collect();
        let h = Harness::start(app);
        for id in &ids[0..4] {
            h.refresh(id);
        }
        let (first, a) = h.next();
        let (second, b) = h.next();
        assert!(first.starts_with("user-0") || second.starts_with("user-0"));
        assert!(first.starts_with("user-1") || second.starts_with("user-1"));
        h.refresh(&ids[3]);
        let status = || h.activity(&ids);
        assert_eq!(status()["manual"], json!({"queued":2,"running":2}));
        let cancel = |id: &str| {
            test_request(app, json!({"action":"cancelSubscriptionRefresh","id":id})).unwrap()
        };
        assert_eq!(cancel(&ids[0]), false);
        assert_eq!(cancel(&ids[2]), true);
        assert_eq!(cancel(&ids[2]), false);
        let one = status();
        assert_eq!(one["manual"]["queued"], 1);
        assert_eq!(one["automatic"]["queued"], 0);
        assert_eq!(one["items"][&ids[3]]["position"], 1);
        a.send(Ok(None)).unwrap();
        let (email, d) = h.next();
        assert_eq!(email, "user-3@example.test");
        assert_eq!(status()["manual"]["queued"], 0);
        h.done();
        h.refresh(&ids[4]);
        h.refresh(&ids[5]);
        app.storage
            .with_gpt(|path| {
                let db = rusqlite::Connection::open(path).unwrap();
                db.execute("DELETE FROM accounts WHERE id=?1", [&ids[4]])
                    .unwrap();
                Ok(())
            })
            .unwrap();
        test_request(app, json!({"action":"retire","id":ids[5],"retired":true})).unwrap();
        b.send(Ok(None)).unwrap();
        d.send(Ok(None)).unwrap();
        let mut issues = vec![];
        for _ in 0..4 {
            let e = h.done();
            if let Some(reason) = e["issue"].as_str() {
                issues.push(reason.to_owned());
            }
        }
        issues.sort();
        assert_eq!(issues, ["authorization", "missing"]);
        assert!(h.started.try_recv().is_err());
        assert_eq!(status()["manual"], json!({"queued":0,"running":0}));
        assert!(status()["items"].as_object().unwrap().is_empty());
        // 无持久化排队记录。只读可见状态也不会重新提交请求。
        assert_eq!(
            test_request(app, json!({"action":"subscriptionRows","ids":[ids[2]]})).unwrap()
                ["items"],
            json!({})
        );
    });
}

#[test]
fn subscriptions_manual_shutdown_drops_the_queue_without_replaying_it() {
    with_sandbox_runtime(|app| {
        let path = app.storage.with_gpt(|p| Ok(p.to_owned())).unwrap();
        save(app, 1, 1, 0);
        let ids =
            ["left", "right"].map(|s| login_fixture(&path, &format!("stop-{s}@example.test")));
        let mut h = Harness::start(app);
        for id in &ids {
            h.refresh(id);
        }
        let (_, gate) = h.next();
        assert_eq!(h.activity(&ids)["manual"], json!({"queued":1,"running":1}));
        h.shutdown();
        assert!(gate.is_closed());
        assert!(h.started.try_recv().is_err());
        assert!(h.completed.try_recv().is_err());
        app.shutdown_flag.store(false, Ordering::Release);
        let fresh = Harness::start(app);
        assert_eq!(
            fresh.activity(&ids)["manual"],
            json!({"queued":0,"running":0})
        );
        let panel = test_request(app, json!({"action":"subscriptionRows","ids":ids})).unwrap();
        assert_eq!(panel["items"], json!({}));
    });
}

#[test]
fn subscriptions_manual_limit_drains_and_resumes_on_saved_change() {
    with_sandbox_runtime(|app| {
        let path = app.storage.with_gpt(|p| Ok(p.to_owned())).unwrap();
        save(app, 1, 2, 0);
        let ids: Vec<_> = (0..5)
            .map(|i| login_fixture(&path, &format!("adjust-{i}@example.test")))
            .collect();
        let h = Harness::start(app);
        for id in &ids {
            h.refresh(id);
        }
        let (_, a) = h.next();
        let (_, b) = h.next();
        save(app, 1, 1, 1);
        a.send(Ok(None)).unwrap();
        h.done();
        assert_eq!(h.activity(&[])["manual"], json!({"queued":3,"running":1}));
        assert!(h.started.try_recv().is_err());
        save(app, 1, 4, 2);
        let gates: Vec<_> = (0..3).map(|_| h.next().1).collect();
        assert_eq!(h.activity(&[])["manual"], json!({"queued":0,"running":4}));
        b.send(Ok(None)).unwrap();
        for g in gates {
            g.send(Ok(None)).unwrap();
        }
        for _ in 0..4 {
            h.done();
        }
    });
}
