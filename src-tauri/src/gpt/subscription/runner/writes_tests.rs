use super::*;
use std::time::Instant;

fn change_counter(path: &std::path::Path) -> u32 {
    use std::io::Read;
    let mut header = [0u8; 28];
    std::fs::File::open(path)
        .unwrap()
        .read_exact(&mut header)
        .unwrap();
    assert_eq!(header[18], 1, "测试库需要使用回滚日志");
    u32::from_be_bytes(header[24..28].try_into().unwrap())
}

#[test]
fn remaining_deduplicates_due_ids_across_hot_and_spilled_requests() {
    with_sandbox_runtime(|app| {
        let path = app.storage.with_gpt(|p| Ok(p.to_owned())).unwrap();
        save(app, 20, 5, 0);
        let ids = ["hot", "cold", "other", "later", "custom"]
            .map(|s| login_fixture(&path, &format!("{s}@example.test")));
        for id in &ids[..4] {
            follow(app, id);
        }
        test_request(app,json!({"action":"setSubscriptionSchedule","id":ids[4],"schedule":{"mode":"custom","minutes":360}})).unwrap();
        let db = rusqlite::Connection::open(&path).unwrap();
        db.execute(
            "UPDATE subscriptions SET plan_at=?1 WHERE account_id=?2",
            rusqlite::params![now(), &ids[3]],
        )
        .unwrap();
        let jobs = &app.gpt.subscriptions;
        jobs.configure(app).unwrap();
        let start = jobs.progress(app, 1).unwrap();
        assert_eq!(start["remaining"], 4);
        // 未开始调度，前后两条到期账号都已手动排队，不应再算一次。
        jobs.enqueue(app, ids[0].clone()).unwrap();
        for i in 0..600 {
            jobs.enqueue(app, format!("manual-{i}")).unwrap();
        }
        jobs.enqueue(app, ids[1].clone()).unwrap();
        let snapshot = jobs.progress(app, 1).unwrap();
        assert_eq!(snapshot["activity"]["outstanding"], 602);
        assert_eq!(snapshot["unclaimed"], 2);
        assert_eq!(snapshot["remaining"], 604);
        jobs.fill(app).unwrap();
        let joined = jobs.progress(app, 1).unwrap();
        assert_eq!(joined["unclaimed"], 0);
        assert_eq!(joined["remaining"], 604);
        assert!(test_request(
            app,
            json!({"action":"cancelSubscriptionRefresh","id":"manual-400"})
        )
        .unwrap()
        .as_bool()
        .unwrap());
        assert_eq!(jobs.progress(app, 1).unwrap()["remaining"], 603);
    });
}

#[test]
fn deadline_locked_writer_reuses_the_existing_result() {
    with_sandbox_runtime(|app| {
        let path = app.storage.with_gpt(|p| Ok(p.to_owned())).unwrap();
        let id = login_fixture(&path, "lock@example.test");
        follow(app, &id);
        let h = Harness::start(app);
        let (_, gate) = h.next();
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
        // 锁住写入超过连接的 2 秒忙等待。账号应当一直处于保存阶段，解锁后提交原结果。
        db.execute_batch("BEGIN IMMEDIATE").unwrap();
        gate.send(Ok(None)).unwrap();
        let premature = h.completed.recv_timeout(Duration::from_millis(2350));
        let active = h.activity(std::slice::from_ref(&id));
        db.execute_batch("ROLLBACK").unwrap();
        assert!(
            matches!(premature, Err(mpsc::RecvTimeoutError::Timeout)),
            "数据库暂忙时丢弃了查询结果"
        );
        assert_eq!(active["items"][&id]["phase"], "saving");
        assert_eq!(active["automatic"]["running"], 0);
        assert_eq!(h.done()["result"]["change"], "account");
        assert_eq!(revision(), before + 1);
        assert!(h.started.recv_timeout(Duration::from_millis(150)).is_err());
    });
}

#[test]
fn ready_results_arriving_while_opening_the_transaction_join_the_same_commit() {
    with_sandbox_runtime(|app| {
        let path = app.storage.with_gpt(|p| Ok(p.to_owned())).unwrap();
        save(app, 4, 4, 0);
        let ids: Vec<_> = (0..8)
            .map(|i| login_fixture(&path, &format!("late-{i}@example.test")))
            .collect();
        for id in &ids[..4] {
            follow(app, id);
        }
        let jobs = &app.gpt.subscriptions;
        let paused = jobs.writer.try_lock().unwrap();
        let h = Harness::start(app);
        for id in &ids[4..] {
            h.refresh(id);
        }
        let mut gates: Vec<_> = (0..ids.len()).map(|_| h.next().1).collect();
        let db = rusqlite::Connection::open(&path).unwrap();
        let before = change_counter(&path);
        db.execute_batch("BEGIN IMMEDIATE").unwrap();
        let wait_for_queue = |n| {
            let until = Instant::now() + Duration::from_secs(3);
            while jobs.outbox.waiting() != n {
                assert!(Instant::now() < until, "未观察到预期的待写入数量 {n}");
                std::thread::yield_now();
            }
        };
        // 让首条结果先被取走，再用数据库锁控制其余结果的到达时机。
        gates.pop().unwrap().send(Ok(None)).unwrap();
        wait_for_queue(1);
        drop(paused);
        wait_for_queue(0);
        for gate in gates {
            gate.send(Ok(None)).unwrap();
        }
        wait_for_queue(ids.len() - 1);
        assert!(h.completed.try_recv().is_err());
        assert_eq!(h.activity(&[])["saving"], ids.len());
        db.execute_batch("ROLLBACK").unwrap();
        let mut done = std::collections::HashSet::new();
        for _ in &ids {
            let event = h.done();
            assert_eq!(event["result"]["change"], "account");
            assert!(done.insert(event["id"].as_str().unwrap().to_owned()));
        }
        assert!(ids.iter().all(|id| done.contains(id)));
        assert!(h.started.try_recv().is_err());
        assert_eq!(h.activity(&[])["saving"], 0);
        assert_eq!(change_counter(&path).wrapping_sub(before), 1);
    });
}

#[test]
fn ready_results_share_a_commit_across_two_sql_groups() {
    verify_ready_commits(67, 1);
}

#[test]
fn ready_results_flush_a_partial_tail_after_a_full_batch() {
    verify_ready_commits(129, 2);
}

fn verify_ready_commits(count: usize, commits: u32) {
    with_sandbox_runtime(|app| {
        let path = app.storage.with_gpt(|p| Ok(p.to_owned())).unwrap();
        save(app, 1, count, 0);
        let ids: Vec<_> = (0..count)
            .map(|i| login_fixture(&path, &format!("tail-{i}@example.test")))
            .collect();
        let jobs = &app.gpt.subscriptions;
        let writer = jobs.writer.try_lock().unwrap();
        for id in &ids {
            jobs.enqueue(app, id.clone()).unwrap();
        }
        let h = Harness::start(app);
        for _ in &ids {
            h.next().1.send(Ok(None)).unwrap();
        }
        let until = Instant::now() + Duration::from_secs(5);
        while jobs.outbox.waiting() != count {
            assert!(Instant::now() < until);
            std::thread::yield_now();
        }
        let before = change_counter(&path);
        drop(writer);
        let mut done = std::collections::HashSet::new();
        for _ in &ids {
            let event = h.done();
            assert_eq!(event["result"]["change"], "account");
            assert!(done.insert(event["id"].as_str().unwrap().to_owned()));
        }
        assert!(ids.iter().all(|id| done.contains(id)));
        assert!(h.started.try_recv().is_err());
        assert_eq!(change_counter(&path).wrapping_sub(before), commits);
        assert_eq!(jobs.outbox.waiting(), 0);
        assert_eq!(jobs.progress(app, 1).unwrap()["remaining"], 0);
    });
}

#[test]
fn ready_results_commit_together_and_skip_stale_revision() {
    with_sandbox_runtime(|app| {
        let path = app.storage.with_gpt(|p| Ok(p.to_owned())).unwrap();
        save(app, 4, 8, 0);
        let ids: Vec<_> = (0..8)
            .map(|i| login_fixture(&path, &format!("batch-{i}@example.test")))
            .collect();
        for id in &ids[..4] {
            follow(app, id);
        }
        let writer = app.gpt.subscriptions.writer.try_lock().unwrap();
        let h = Harness::start(app);
        for id in &ids[4..] {
            h.refresh(id);
        }
        let gates: Vec<_> = (0..ids.len()).map(|_| h.next().1).collect();
        let db = rusqlite::Connection::open(&path).unwrap();
        db.execute(
            "UPDATE accounts SET revision=revision+1 WHERE id=?1",
            [&ids[5]],
        )
        .unwrap();
        let before = change_counter(&path);
        for gate in gates {
            gate.send(Ok(None)).unwrap();
        }
        let start = Instant::now();
        while app.gpt.subscriptions.outbox.waiting() != 8 {
            assert!(start.elapsed() < Duration::from_secs(4));
            std::thread::yield_now();
        }
        assert_eq!(h.activity(&[])["saving"], 8);
        assert!(h.completed.try_recv().is_err());
        drop(writer);
        let mut finished = std::collections::HashSet::new();
        for _ in &ids {
            let event = h.done();
            let id = event["id"].as_str().unwrap();
            assert!(finished.insert(id.to_owned()));
            assert_eq!(
                event["result"]["change"],
                if id == ids[5] { "skipped" } else { "account" }
            );
        }
        assert_eq!(h.activity(&[])["saving"], 0);
        assert_eq!(
            db.query_row(
                "SELECT count(*) FROM subscriptions WHERE confirmed_at>0",
                [],
                |r| r.get::<_, u64>(0)
            )
            .unwrap(),
            7
        );
        assert_eq!(
            change_counter(&path).wrapping_sub(before),
            1,
            "已就绪的结果应合用一次事务"
        );
    });
}
