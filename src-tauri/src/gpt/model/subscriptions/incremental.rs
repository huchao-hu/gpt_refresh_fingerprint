//! 只用临时数据库和合成的订阅结果，不发出请求。
use super::*;
use crate::gpt::{subscription::Failure, tests::login_fixture};
use serde_json::json;

fn progress(
    path: &Path,
    version: u64,
    excluded: &[String],
    running: &[String],
    at: u64,
) -> R<Value> {
    let snapshot = read_progress(
        path,
        version,
        excluded,
        running,
        at,
        &Default::default(),
        |_| Ok(Some(Vec::new())),
    )?
    .ok_or("统计意外暂停")?;
    Ok(json!(snapshot.groups))
}

#[test]
fn long_intervals_and_separate_limits_round_trip_through_sqlite() {
    let (_dir, path, id, at) = fixture();
    let read = || CountsCache::default().settings(&path, &[]).unwrap();
    assert_eq!(read()["manualConcurrency"], 3);
    // A fresh connection on every read also catches narrowing when loading the saved config.
    let db = Connection::open(&path).unwrap();
    db.execute("UPDATE accounts SET expires_at=0", []).unwrap();
    drop(db);
    let save = |minutes, automatic, manual, version| {
        let form = json!({"enabled":true,"minutes":minutes,"plans":PLANS,"version":version,
            "concurrency":automatic,"manualConcurrency":manual,"proxy":{"mode":"default"}});
        save_settings(&path, serde_json::from_value(form).unwrap())
    };
    let mut version = 0;
    for (minutes, auto, manual) in [
        (1441, 5, 12),
        (2880, 12, 6),
        (10080, 256, 5),
        (65536, 12, 256),
        (4_294_967_296, 256, 12),
        (MAX_SAFE_INTEGER, MAX_SAFE_INTEGER, MAX_SAFE_INTEGER),
    ] {
        save(minutes, auto, manual, version).unwrap();
        version += 1;
        let config = read();
        assert_eq!(config["minutes"], minutes);
        assert_eq!(config["concurrency"], auto);
        assert_eq!(config["manualConcurrency"], manual);
        set_schedule_at(&path, &id, Schedule::Custom { minutes }, at).unwrap();
        assert_eq!(row(&path, &id)["schedule"]["minutes"], minutes);
        assert_eq!(read()["counts"][0]["total"], 1);
        let groups = progress(&path, version, &[], &[], at).unwrap();
        assert_eq!(groups[0]["minutes"], minutes);
        if minutes <= at / 60 {
            assert_eq!(due(&path, at, &[]).unwrap().as_ref(), Some(&id));
            let job = read_job(&path, &id, true, at).unwrap().unwrap();
            finish(&path, &job, Ok(None), at + 2, &[]).unwrap();
            assert_eq!(row(&path, &id)["nextAt"], at + minutes * 60);
            assert!(due(&path, at + minutes * 60 - 1, &[]).unwrap().is_none());
        } else {
            assert!(due(&path, at, &[]).unwrap().is_none());
            assert!(row(&path, &id)["nextAt"].is_null());
        }
    }
    let original = read();
    for (automatic, manual) in [(0, 1), (1, 0), (1, MAX_SAFE_INTEGER + 1)] {
        assert!(save(60, automatic, manual, version).is_err());
        assert_eq!(read(), original);
    }
}

fn fixture() -> (tempfile::TempDir, std::path::PathBuf, String, u64) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("schedule.sqlite3");
    let id = login_fixture(&path, "schedule@example.test");
    let at = now();
    let db = Connection::open(&path).unwrap();
    db.execute("UPDATE accounts SET expires_at=?1", [at + 100_000])
        .unwrap();
    set_schedule_at(&path, &id, Schedule::Follow, at).unwrap();
    (dir, path, id, at)
}

#[test]
fn batch_check_limit_migrates_lazily_and_is_independent_from_refresh() {
    let (_dir, path, _, _) = fixture();
    let db = Connection::open(&path).unwrap();
    db.execute_batch("ALTER TABLE subscription_settings DROP COLUMN batch_check_concurrency")
        .unwrap();
    drop(db);
    assert_eq!(check_concurrency(&path).unwrap(), 3);
    let save = |check: Option<u64>, version| {
        let mut form = json!({"enabled":true,"minutes":60,"plans":PLANS,"version":version,
            "concurrency":1,"manualConcurrency":5,"proxy":{"mode":"default"}});
        if let Some(check) = check {
            form["batchCheckConcurrency"] = json!(check);
        }
        save_settings(&path, serde_json::from_value(form).unwrap())
    };
    assert!(save(Some(0), 0).is_err());
    assert!(save(Some(MAX_SAFE_INTEGER + 1), 0).is_err());
    save(Some(MAX_SAFE_INTEGER), 0).unwrap();
    assert_eq!(check_concurrency(&path).unwrap() as u64, MAX_SAFE_INTEGER);
    assert_eq!(
        limits(&path).unwrap(),
        Limits {
            automatic: 1,
            manual: 5
        }
    );
    save(None, 1).unwrap();
    assert_eq!(check_concurrency(&path).unwrap() as u64, MAX_SAFE_INTEGER);
    assert_eq!(
        CountsCache::default().settings(&path, &[]).unwrap()["batchCheckConcurrency"],
        MAX_SAFE_INTEGER
    );
}

fn available_ids(path: &Path, at: u64, running: &[String], available: usize) -> Vec<String> {
    let slots = limits(path)
        .unwrap()
        .automatic
        .min(available)
        .saturating_sub(running.len());
    select(path, at, running.to_vec(), slots).unwrap()
}

fn change_limit(path: &Path, value: Value, version: u64) -> R<Value> {
    let form = json!({"enabled":true,"minutes":60,"plans":PLANS,"version":version,
        "concurrency":value,"manualConcurrency":3,"proxy":{"mode":"default"}});
    save_settings(path, serde_json::from_value(form).map_err(|_| "invalid")?)
}

#[test]
fn increment_limit_change_drains_without_rescheduling_or_rewriting() {
    let (_dir, path, id, at) = fixture();
    let db = Connection::open(&path).unwrap();
    db.execute(
        "INSERT INTO subscriptions(account_id,period,tier,authorized_until,plan_at)
         VALUES ('aa',60,4,?1+9999,?1-3601),('bb',-1,4,?1+9999,?1-3601),
                ('cc',60,1,?1+9999,?1-3601),('dd',-1,1,?1+9999,?1-3601),
                ('ee',-1,1,?1+9999,?1-3601)",
        [at],
    )
    .unwrap();
    let read = || CountsCache::default().settings(&path, &[]).unwrap();
    let original = row(&path, &id);
    assert_eq!(read()["concurrency"], 1);
    for value in [
        json!(0),
        json!(-1),
        json!(1.5),
        json!("2"),
        json!(MAX_SAFE_INTEGER + 1),
        Value::Null,
    ] {
        assert!(change_limit(&path, value, 0).is_err());
    }
    assert_eq!(read()["version"], 0);
    change_limit(&path, json!(4), 0).unwrap();
    let next = |running: &[String], available| available_ids(&path, at, running, available);
    let four = next(&[], 4);
    assert_eq!(four, ["aa", "bb", "cc", "dd"]);
    assert_eq!(next(&[], 1), ["aa"]);
    assert!(change_limit(&path, json!(1), 0).is_err());
    assert_eq!(read()["concurrency"], 4);
    let job = prepare(&path, &id, true, at).unwrap().unwrap();
    change_limit(&path, json!(2), 1).unwrap();
    assert_eq!(read()["concurrency"], 2);
    for n in 2..=4 {
        assert!(next(&four[..n], 4).is_empty());
    }
    assert_eq!(next(&four[..1], 4), ["bb"]);
    assert_eq!(row(&path, &id), original);
    finish(&path, &job, Ok(None), at + 1, &[]).unwrap();
    assert_eq!(row(&path, &id)["nextAt"], at + 3600);
}

#[test]
fn increment_time_writes_reuse_only_unchanged_cache_keys() {
    use super::super::{count_key, CountScope};
    let (_dir, path, id, at) = fixture();
    let db = Connection::open(&path).unwrap();
    let keys = || {
        (
            count_key(&db, CountScope::Members, &["[]"]).unwrap(),
            count_key(&db, CountScope::Search, &["available", "test"]).unwrap(),
        )
    };
    let original = keys();
    let job = read_job(&path, &id, true, at).unwrap().unwrap();
    finish(&path, &job, Ok(Some(at + 9000)), at, &[]).unwrap();
    let job = read_job(&path, &id, false, at + 1).unwrap().unwrap();
    finish(&path, &job, Err(Failure::Connection), at + 1, &[]).unwrap();
    assert_eq!(keys(), original);
    let external = Connection::open(&path).unwrap();
    external
        .execute("UPDATE accounts SET note_key='new'", [])
        .unwrap();
    let note = keys();
    assert_eq!(note.0, original.0);
    assert_ne!(note.1, original.1);
    external
        .execute("UPDATE subscriptions SET failure='authorization'", [])
        .unwrap();
    assert_ne!(keys().0, note.0);
    assert_eq!(keys().1, note.1);
    external
        .execute("DROP TRIGGER subscription_member_changed", [])
        .unwrap();
    assert!(count_key(&db, CountScope::Members, &["[]"]).is_none());
    assert!(progress(&path, 0, &[], &[], at).is_err());
    assert_eq!(
        db.query_row("SELECT count(*) FROM accounts", [], |r| r.get::<_, u32>(0))
            .unwrap(),
        1
    );
}

#[test]
fn increment_write_failure_retains_due_and_unconfirmed() {
    let (_dir, path, id, at) = fixture();
    let db = Connection::open(&path).unwrap();
    db.execute_batch(
        "CREATE TRIGGER fail_result BEFORE UPDATE OF automatic_at ON subscriptions
        BEGIN SELECT RAISE(ABORT,'simulated failure'); END;",
    )
    .unwrap();
    let job = prepare(&path, &id, true, at).unwrap().unwrap();
    assert!(storage_error(
        &finish(&path, &job, Ok(None), at, &[]).unwrap_err()
    ));
    let result = progress(&path, 0, &[], &[], at + 1).unwrap();
    assert_eq!(result[0]["automatic"], 0);
    assert_eq!(result[0]["queued"], 1);
    assert_eq!(result[0]["confirmed"], 0);
    db.execute("DROP TRIGGER fail_result", []).unwrap();
    verify_write(&path).unwrap();
    assert_eq!(due(&path, at + 2, &[]).unwrap(), Some(id));
}

fn row(path: &Path, id: &str) -> Value {
    visible(path, &[id.into()], &[]).unwrap()["items"][id].take()
}

#[test]
fn increment_fixed_slots_preserve_manual_results_and_delay_failures() {
    let (_dir, path, id, at) = fixture();
    let manual = prepare(&path, &id, false, at - 120).unwrap().unwrap();
    finish(&path, &manual, Ok(Some(at + 86_400)), at - 120, &[]).unwrap();
    let first = row(&path, &id);
    assert_eq!(first["nextAt"], at);
    assert_eq!(first["automaticAt"], 0);
    assert_eq!(first["confirmedAt"], at - 120);
    assert!(prepare(&path, &id, true, at - 1).unwrap().is_none());
    let automatic = prepare(&path, &id, true, at).unwrap().unwrap();
    finish(&path, &automatic, Err(Failure::Connection), at + 1200, &[]).unwrap();
    let error = row(&path, &id);
    assert_eq!(error["confirmedAt"], at - 120);
    assert_eq!(error["until"], at + 86_400);
    assert_eq!(error["nextAt"], at + 4800);
    assert_eq!(due(&path, at + 4799, &[]).unwrap(), None);
    assert_eq!(due(&path, at + 4800, &[]).unwrap().as_ref(), Some(&id));
    let retry = prepare(&path, &id, true, at + 4800).unwrap().unwrap();
    finish(&path, &retry, Ok(None), at + 4800, &[]).unwrap();
    let recovered = row(&path, &id);
    assert_eq!(recovered["automaticAt"], at + 4800);
    assert_eq!(recovered["nextAt"], at + 7200);
    assert!(recovered["until"].is_null());
    assert_eq!(recovered["retrying"], false);
    for (due_at, end, next) in [
        (7200, 8400, 10800),
        (10800, 14400, 18000),
        (18000, 26400, 28800),
    ] {
        let job = prepare(&path, &id, true, at + due_at).unwrap().unwrap();
        finish(&path, &job, Ok(None), at + end, &[]).unwrap();
        assert_eq!(row(&path, &id)["nextAt"], at + next);
        assert!(due(&path, at + end, &[]).unwrap().is_none());
    }
}

#[test]
fn increment_overlap_and_stale_results_commit_exactly_once() {
    let (_dir, path, id, at) = fixture();
    let mut early = prepare(&path, &id, false, at - 60).unwrap().unwrap();
    early.join_automatic(at);
    finish(&path, &early, Ok(None), at + 60, &[]).unwrap();
    assert_eq!(row(&path, &id)["nextAt"], at + 3600);
    assert!(finish(&path, &early, Ok(Some(at + 99)), at + 61, &[]).is_err());
    let job = prepare(&path, &id, true, at + 3600).unwrap().unwrap();
    let db = Connection::open(&path).unwrap();
    db.execute("UPDATE subscription_settings SET minutes=120", [])
        .unwrap();
    assert!(finish(&path, &job, Ok(None), at + 3601, &[]).is_err());
    db.execute("UPDATE subscription_settings SET minutes=60", [])
        .unwrap();
    set_schedule(&path, &id, Schedule::Off).unwrap();
    assert!(finish(&path, &job, Ok(None), at + 3602, &[]).is_err());
    assert_eq!(row(&path, &id)["automaticAt"], at + 60);
    assert_eq!(progress(&path, 0, &[], &[], at + 3602).unwrap(), json!([]));
}

#[test]
fn increment_rolling_progress_distinguishes_expiry_manual_free_and_waiting() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("window.sqlite3");
    let db = open(&path, OpenMode::CreateIfMissing).unwrap().unwrap();
    init(&db).unwrap();
    let at = now();
    db.execute(
        "INSERT INTO subscriptions(account_id,period,tier,authorized_until,plan_at,confirmed_at,
           automatic_at,valid_until,failure,retry_from) VALUES
         ('manual',-1,4,?1+80000,?1-4000,?1,0,?1+1,'',0),
         ('free',60,1,?1+80000,?1-3600,?1-3599,?1-3599,NULL,'network',?1),
         ('expired',60,4,?1+80000,?1-3600,?1-3600,?1-3600,NULL,'',0),
         ('future',-1,4,?1+80000,?1,?1+1,?1+1,NULL,'',0),
         ('excluded',60,1,?1+80000,0,0,0,NULL,'',0),
         ('paused',60,1,?1+80000,0,0,0,NULL,'authorization',0),
         ('running',60,1,?1+80000,0,0,0,NULL,'',0),
         ('custom',360,8,?1+80000,?1-9000,?1-9000,?1-9000,?1+10,'',0)",
        [at],
    )
    .unwrap();
    let observe = |t| progress(&path, 0, &["excluded".into()], &["running".into()], t).unwrap();
    let values = observe(at);
    assert_eq!(
        values[0],
        json!({"minutes":60,"total":5,"confirmed":2,"automatic":1,"manualOnly":1,"noPaid":1,
            "queued":2,"waiting":1,"oldestAt":at-400})
    );
    assert_eq!(values[1]["minutes"], 360);
    assert_eq!(values[1]["confirmed"], 1);
    assert_eq!(observe(at + 1)[0]["automatic"], 1);
    assert_eq!(observe(at + 1)[0]["waiting"], 1);
    assert_eq!(observe(at - 1)[0]["confirmed"], 2);
    db.execute("UPDATE subscription_settings SET enabled=0, plans=0", [])
        .unwrap();
    assert_eq!(observe(at)[0]["total"], 3);
    assert_eq!(observe(at)[1]["total"], 1);
    assert!(progress(&path, 1, &[], &[], at).is_err());
}

#[test]
fn increment_four_mock_workers_drain_to_two_no_interruption() {
    use std::sync::mpsc;
    use std::time::Duration;
    let (_dir, path, _, at) = fixture();
    for i in 1..6 {
        let id = login_fixture(&path, &format!("mock-{i}@example.test"));
        set_schedule(&path, &id, Schedule::Custom { minutes: 60 }).unwrap();
    }
    let db = Connection::open(&path).unwrap();
    db.execute("UPDATE subscriptions SET plan_at=?1", [at - 3600])
        .unwrap();
    change_limit(&path, json!(4), 0).unwrap();
    let next = |running: &[String]| available_ids(&path, at, running, 4);
    let ids = next(&[]);
    assert_eq!(ids.len(), 4);
    let path = &path;
    std::thread::scope(|scope| {
        let (started, ready) = mpsc::channel();
        let mut handles = Vec::new();
        for id in &ids {
            let started = started.clone();
            let (release, wait) = mpsc::channel();
            let worker = scope.spawn(move || {
                let job = read_job(path, id, true, at).unwrap().unwrap();
                started.send(()).unwrap();
                wait.recv_timeout(Duration::from_secs(10)).unwrap();
                finish(path, &job, Ok(None), at + 1, &[]).unwrap()
            });
            handles.push((release, worker));
        }
        for _ in 0..4 {
            ready.recv_timeout(Duration::from_secs(10)).unwrap();
        }
        change_limit(path, json!(2), 1).unwrap();
        assert!(next(&ids).is_empty());
        for (i, (release, worker)) in handles.into_iter().enumerate() {
            release.send(()).unwrap();
            assert_eq!(worker.join().unwrap(), Change::Account);
            let incoming = next(&ids[i + 1..]);
            assert_eq!(incoming.len(), 2usize.saturating_sub(3 - i));
            assert!(incoming.iter().all(|id| !ids.contains(id)));
        }
    });
    let progress = progress(path, 2, &[], &[], at + 1).unwrap();
    assert_eq!(progress[0]["automatic"], 4);
    assert_eq!(progress[0]["queued"], 2);
}

#[test]
fn empty_automatic_list_skips_a_large_waiting_index() {
    let (_dir, path, id, at) = fixture();
    set_schedule(&path, &id, Schedule::Off).unwrap();
    let mut pages = 0;
    let read = read_progress(&path, 0, &[], &[], at, &Default::default(), |after| {
        pages += 1;
        Ok(Some(if after.is_empty() {
            vec!["manual".to_owned()]
        } else {
            vec![]
        }))
    })
    .unwrap()
    .unwrap();
    assert!(read.groups.is_empty());
    assert_eq!(pages, 1, "没有自动名单时不需要继续枚举排队编号");
}

#[test]
fn batch_rollback_distinguishes_one_rejected_row_from_a_transaction_failure() {
    verify_batch_rollback(false);
    verify_batch_rollback(true);
}

fn verify_batch_rollback(existing: bool) {
    let (_dir, path, a, at) = fixture();
    let b = login_fixture(&path, "reject@example.test");
    let c = login_fixture(&path, "tail@example.test");
    let db = Connection::open(&path).unwrap();
    let operation = if existing {
        set_schedule_at(&path, &b, Schedule::Follow, at).unwrap();
        "UPDATE"
    } else {
        "INSERT"
    };
    let jobs = [&a, &b, &c].map(|id| read_job(&path, id, false, at).unwrap().unwrap());
    let rows = [
        (&jobs[0], Ok(None).into()),
        (&jobs[1], Ok(Some(at + 30)).into()),
        (&jobs[2], Ok(None).into()),
    ];
    let run = || finish_batch(&path, &rows, at, &[], &CountsCache::default(), |_| Ok(()));
    let count = || {
        db.query_row(
            "SELECT count(*) FROM subscriptions WHERE confirmed_at>0",
            [],
            |r| r.get::<_, u64>(0),
        )
        .unwrap()
    };
    db.execute_batch(&format!("CREATE TRIGGER reject_batch BEFORE {operation} ON subscriptions WHEN NEW.valid_until IS NOT NULL
        BEGIN SELECT RAISE(ROLLBACK,'batch'); END;")).unwrap();
    assert!(run().is_err());
    assert_eq!(count(), 0);
    db.execute_batch(&format!(
        "DROP TRIGGER reject_batch;
        CREATE TRIGGER reject_row BEFORE {operation} ON subscriptions WHEN NEW.valid_until IS NOT NULL
        BEGIN SELECT RAISE(ABORT,'row'); END;",
    ))
    .unwrap();
    let result = run().unwrap();
    assert_eq!(result[0], Ok(Change::Account));
    assert!(result[1].is_err());
    assert_eq!(result[2], Ok(Change::Account));
    assert_eq!(count(), 2);
    // 失败的新行不得残留，已有计划不能被移除或推进。
    assert_eq!(
        Stored::get(&db, &b).unwrap().map(|e| e.period),
        existing.then_some(-1)
    );
}

#[test]
fn increment_transaction_rollback_and_stale_row_isolation() {
    let (_dir, path, a, at) = fixture();
    let b = login_fixture(&path, "second@example.test");
    set_schedule(&path, &b, Schedule::Follow).unwrap();
    let mut db = Connection::open(&path).unwrap();
    db.execute("UPDATE subscriptions SET plan_at=?1", [at - 3600])
        .unwrap();
    let first = read_job(&path, &a, true, at).unwrap().unwrap();
    let second = read_job(&path, &b, true, at).unwrap().unwrap();
    let transaction = db.transaction().unwrap();
    let config = Config::load(&transaction).unwrap();
    refresh::apply(&transaction, &config, &first, Ok(None).into(), at).unwrap();
    refresh::apply(&transaction, &config, &second, Ok(None).into(), at).unwrap();
    transaction.rollback().unwrap();
    assert_eq!(progress(&path, 0, &[], &[], at).unwrap()[0]["automatic"], 0);

    let manual = read_job(&path, &b, false, at).unwrap().unwrap();
    finish(&path, &manual, Ok(Some(at + 60)), at, &[]).unwrap();
    let transaction = db.transaction().unwrap();
    refresh::apply(&transaction, &config, &first, Ok(None).into(), at).unwrap();
    assert_eq!(
        refresh::apply(&transaction, &config, &second, Ok(None).into(), at),
        Err(STALE.into())
    );
    commit_local(transaction).unwrap();
    let group = progress(&path, 0, &[], &[], at).unwrap();
    assert_eq!(group[0]["confirmed"], 2);
    assert_eq!(group[0]["automatic"], 1);
    assert_eq!(group[0]["manualOnly"], 1);
    assert_eq!(row(&path, &b)["until"], at + 60);
}

#[test]
fn increment_expiry_hides_unreachable_plan_without_blocking_current_confirmation() {
    let (_dir, path, id, at) = fixture();
    let db = Connection::open(&path).unwrap();
    db.execute("UPDATE accounts SET expires_at=?1", [at + 3600])
        .unwrap();
    let job = read_job(&path, &id, true, at).unwrap().unwrap();
    finish(&path, &job, Ok(None), at + 10, &[]).unwrap();
    let view = row(&path, &id);
    assert_eq!(view["pause"], "expiry");
    assert!(view["nextAt"].is_null());
    assert_eq!(view["confirmedAt"], at + 10);
    assert!(read_job(&path, &id, false, at + 60).unwrap().is_some());
    assert!(due(&path, at + 3600, &[]).unwrap().is_none());
    db.execute("UPDATE accounts SET expires_at=?1", [at + 7200])
        .unwrap();
    assert_eq!(row(&path, &id)["nextAt"], at + 3600);
    assert_eq!(due(&path, at + 3600, &[]).unwrap(), Some(id));
}

#[test]
fn increment_manual_recovery_does_not_consume_delayed_slot() {
    let (_dir, path, id, at) = fixture();
    let auto = read_job(&path, &id, true, at).unwrap().unwrap();
    finish(&path, &auto, Err(Failure::Connection), at + 1200, &[]).unwrap();
    let manual = read_job(&path, &id, false, at + 1800).unwrap().unwrap();
    finish(&path, &manual, Ok(None), at + 1800, &[]).unwrap();
    let summary = progress(&path, 0, &[], &[], at + 1800).unwrap();
    assert_eq!(summary[0]["confirmed"], 1);
    assert_eq!(summary[0]["manualOnly"], 1);
    assert_eq!(summary[0]["automatic"], 0);
    assert_eq!(summary[0]["waiting"], 1);
    assert_eq!(row(&path, &id)["nextAt"], at + 4800);
    assert!(due(&path, at + 4799, &[]).unwrap().is_none());
    assert_eq!(due(&path, at + 4800, &[]).unwrap(), Some(id));
}

#[test]
fn increment_independent_confirmation_after_deferral_keeps_the_automatic_schedule() {
    let (_dir, path, id, at) = fixture();
    let db = Connection::open(&path).unwrap();
    // 只设置模拟的故障时间窗。页面读取期间不打开网络连接。
    db.execute(
        "UPDATE subscription_settings SET proxy='synthetic',proxy_revision=1",
        [],
    )
    .unwrap();
    backoff::Backoff::record(&db, Config::load(&db).unwrap(), at + 60, &[]).unwrap();
    let paused = row(&path, &id);
    assert_eq!(paused["deferred"], true);
    assert_eq!(paused["nextAt"], at + 3660);
    db.execute(
        "UPDATE subscriptions SET confirmed_at=?1,attempted_at=?1,valid_until=?2",
        params![at + 90, at + 8600],
    )
    .unwrap();
    let confirmed = row(&path, &id);
    assert_ne!(confirmed["deferred"], true);
    assert_eq!(confirmed["nextAt"], at + 3660);
    let aggregate = progress(&path, 0, &[], &[], at + 100).unwrap();
    assert_eq!(aggregate[0]["manualOnly"], 1);
    assert_eq!(aggregate[0]["waiting"], 1);
    assert_eq!(aggregate[0]["automatic"], 0);
}
