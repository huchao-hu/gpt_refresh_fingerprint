//! 真实的临时 SQLite 事务，只有查询响应使用模拟值。
use super::*;
use crate::gpt::{
    model::Kind,
    subscription::{Failure, Lookup},
    tests::login_fixture,
    Database,
};
use serde_json::json;

fn plan(db: &Connection, id: &str) -> Value {
    db.query_row(
        "SELECT plan,plan_at,plan_source,plan_error FROM accounts WHERE id=?",
        [id],
        |row| {
            Ok(json!([
                row.get::<_, String>(0)?,
                row.get::<_, u64>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?
            ]))
        },
    )
    .unwrap()
}

fn subscribe(path: &Path, id: &str, automatic: bool, result: Lookup, at: u64) -> Change {
    let job = read_job(path, id, automatic, at).unwrap().unwrap();
    finish(path, &job, result, at, &[]).unwrap()
}

fn only_plus(path: &Path) {
    let settings = serde_json::from_value(json!({
        "enabled": true, "plans":["PLUS"], "minutes":60, "concurrency":2, "manualConcurrency":2,
        "proxy":{"mode":"default"}, "version":0,
    }))
    .unwrap();
    save_settings(path, settings).unwrap();
}

#[test]
fn plan_sync_writes_only_changed_rows_and_distinguishes_a_new_zero_revision() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("writes.sqlite3");
    let id = login_fixture(&path, "writes@example.test");
    let mut db = Connection::open(&path).unwrap();
    init(&db).unwrap();
    let at = now() + 1;
    let result = Lookup {
        plan: Some("PRO"),
        expiry: Ok(Some(at + 7000)),
    };
    let first = read_job(&path, &id, false, at).unwrap().unwrap();
    ensure_row(&db, &id).unwrap();
    assert_eq!(finish(&path, &first, result, at, &[]), Err(STALE.into()));
    assert_eq!(plan(&db, &id)[0], "PLUS");
    assert_eq!(Stored::get(&db, &id).unwrap().unwrap().revision, 0);
    db.execute("DELETE FROM subscriptions", []).unwrap();
    let mut save = |result, at| {
        let job = read_job(&path, &id, false, at).unwrap().unwrap();
        let tx = db.transaction().unwrap();
        let config = Config::load(&tx).unwrap();
        let before = tx.total_changes();
        let change = refresh::apply(&tx, &config, &job, result, at).unwrap();
        let count = tx.total_changes() - before;
        tx.commit().unwrap();
        (change, count)
    };
    // 首次只插入一行、更新一次套餐。同秒同值无写入，换秒仍刷新两份确认时间。
    assert_eq!(save(result, at), (Change::Account, 2));
    assert_eq!(save(result, at), (Change::Account, 0));
    assert_eq!(save(result, at + 1), (Change::Account, 2));
    set_schedule_at(&path, &id, Schedule::Follow, at + 1).unwrap();
    let variant = Lookup {
        plan: Some("PRO 100"),
        ..result
    };
    assert_eq!(save(variant, at + 1), (Change::Account, 1));
    let partial = Lookup {
        plan: Some("TEAM"),
        expiry: Err(Failure::Connection),
    };
    // 订阅、套餐和分组版本各一次。失败不能清除最近一次确认的到期日。
    assert_eq!(save(partial, at + 2), (Change::Plan, 3));
    assert_eq!(save(partial, at + 2), (Change::Account, 0));
    let row = visible(&path, std::slice::from_ref(&id), &[]).unwrap();
    assert_eq!(row["items"][&id]["until"], at + 7000);
    assert_eq!(row["plans"][&id]["plan"], "TEAM");
}

#[test]
fn plan_sync_trigger_is_checked_once_per_write_batch_and_changes_atomically() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("trigger.sqlite3");
    let id = login_fixture(&path, "trigger@example.test");
    let db = Connection::open(&path).unwrap();
    let at = now();
    set_schedule_at(&path, &id, Schedule::Follow, at).unwrap();
    let version = || {
        db.query_row("PRAGMA schema_version", [], |row| row.get::<_, u64>(0))
            .unwrap()
    };
    let initial = version();
    let result = Lookup {
        plan: Some("PRO"),
        expiry: Ok(Some(at + 9000)),
    };
    subscribe(&path, &id, false, result, at);
    assert_eq!(version(), initial);
    db.execute_batch(
        "DROP TRIGGER subscriptions_changed;
        CREATE TRIGGER subscriptions_changed AFTER UPDATE ON accounts BEGIN SELECT 1; END;",
    )
    .unwrap();
    let changed = version();
    let job = read_job(&path, &id, false, at).unwrap().unwrap();
    assert_eq!(version(), changed);
    db.execute("UPDATE accounts SET plan_at=?1", [at + 1])
        .unwrap();
    assert_eq!(finish(&path, &job, result, at + 2, &[]), Err(STALE.into()));
    assert_eq!(version(), changed);
    assert_eq!(Stored::get(&db, &id).unwrap().unwrap().period, -1);
    let next = Lookup {
        plan: Some("TEAM"),
        expiry: Err(Failure::Connection),
    };
    subscribe(&path, &id, false, next, at + 2);
    let current = version();
    assert!(current > changed);
    subscribe(&path, &id, false, next, at + 3);
    assert_eq!(version(), current);
    let entry = Stored::get(&db, &id).unwrap().unwrap();
    assert_eq!(entry.tier, plan_tier("TEAM"));
    assert_eq!(
        entry.item(&Config::default(), &id, at + 3).until,
        Some(at + 9000)
    );
}

#[test]
fn plan_sync_initial_date_uses_current_tier_and_rechecks_expiry() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("first.sqlite3");
    let id = login_fixture(&path, "first@example.test");
    let db = Connection::open(&path).unwrap();
    let at = now();
    let first = read_job(&path, &id, false, at).unwrap().unwrap();
    db.execute("UPDATE accounts SET expires_at=?1", [at + 1])
        .unwrap();
    assert_eq!(finish(&path, &first, Ok(None), at, &[]), Err(STALE.into()));
    let expired = read_job(&path, &id, false, at).unwrap().unwrap();
    assert_eq!(
        finish(&path, &expired, Ok(None), at + 1, &[]),
        Err(STALE.into())
    );
    db.execute("UPDATE accounts SET expires_at=0", []).unwrap();
    let fresh = read_job(&path, &id, false, at).unwrap().unwrap();
    db.execute("UPDATE accounts SET plan='TEAM',plan_source='token'", [])
        .unwrap();
    finish(&path, &fresh, Ok(Some(at + 50)), at, &[]).unwrap();
    let entry = Stored::get(&db, &id).unwrap().unwrap();
    assert_eq!(entry.tier, plan_tier("TEAM"));
    assert_eq!(entry.authorized_until, 253_402_300_799);
    assert_eq!(plan(&db, &id)[2], "token");
}

#[test]
fn plan_sync_counts_move_only_committed_followers_and_custom_members() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("groups.sqlite3");
    let ids = ["follow", "custom", "reject"]
        .map(|name| login_fixture(&path, &format!("{name}@example.test")));
    let db = Connection::open(&path).unwrap();
    let start = now();
    for (i, id) in ids.iter().enumerate() {
        let mode = if i == 1 {
            Schedule::Custom { minutes: 30 }
        } else {
            Schedule::Follow
        };
        set_schedule_at(&path, id, mode, start).unwrap();
    }
    // 超出同步计数阈值。读不到热缓存时，设置会先返回空统计。
    db.execute_batch(
        "WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<130)
        INSERT INTO subscriptions(account_id,period,tier,authorized_until)
        SELECT 'test-'||i,-1,4,253402300799 FROM n;
        CREATE TRIGGER reject_group BEFORE UPDATE OF plan ON accounts
        WHEN NEW.email='reject@example.test' BEGIN SELECT RAISE(ABORT,'reject'); END;",
    )
    .unwrap();
    let cache = CountsCache::default();
    let fresh = || CountsCache::default().complete(&path, &[], 0).unwrap();
    let cached = || cache.settings(&path, &[]).unwrap()["counts"].take();
    assert!(cached().is_null());
    assert_eq!(cache.complete(&path, &[], 0).unwrap(), fresh());
    let jobs = ids
        .each_ref()
        .map(|id| read_job(&path, id, false, start).unwrap().unwrap());
    let rows = jobs.each_ref().map(|job| {
        (
            job,
            Lookup {
                plan: Some("PRO 200"),
                expiry: Err(Failure::Connection),
            },
        )
    });
    let saved = finish_batch(&path, &rows, now(), &[], &cache, |_| Ok(())).unwrap();
    assert_eq!(&saved[..2], &[Ok(Change::Plan), Ok(Change::Plan)]);
    assert!(saved[2].is_err());
    assert_eq!(cached(), fresh());
    assert_eq!(
        cached(),
        json!([
            {"custom":false,"plan":"PLUS","total":131,"invalid":0},
            {"custom":false,"plan":"PRO","total":1,"invalid":0},
            {"custom":true,"plan":"PRO","total":1,"invalid":0}
        ])
    );
    // 外部写入或不同的排除项不能套用这次套餐差值。
    let sync = |name| {
        let job = read_job(&path, &ids[0], false, now()).unwrap().unwrap();
        let result = Lookup {
            plan: Some(name),
            expiry: Ok(Some(start + 6000)),
        };
        let saved = finish_batch(&path, &[(&job, result)], now(), &[], &cache, |_| Ok(())).unwrap();
        assert_eq!(saved[0], Ok(Change::Plan));
        assert!(cached().is_null());
        assert_eq!(cache.complete(&path, &[], 0).unwrap(), fresh());
    };
    db.execute("DELETE FROM subscriptions WHERE account_id='test-1'", [])
        .unwrap();
    sync("TEAM");
    cache.complete(&path, &ids[1..2], 0).unwrap();
    sync("PLUS");
}

#[test]
fn plan_sync_partial_confirmation_filters_followers_without_moving_manual_schedule() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("accounts.sqlite3");
    let id = login_fixture(&path, "follow@example.test");
    let db = Connection::open(&path).unwrap();
    let at = now();
    only_plus(&path);
    db.execute(
        "UPDATE accounts SET expires_at=?1,plan_error='old'",
        [at + 100_000],
    )
    .unwrap();
    set_schedule_at(&path, &id, Schedule::Follow, at).unwrap();
    let cache = CountsCache::default();
    let counts = || cache.settings(&path, &[]).unwrap()["counts"].take();
    assert_eq!(counts()[0]["plan"], "PLUS");
    let ids = std::slice::from_ref(&id);
    let row = || visible(&path, ids, &[]).unwrap()["items"][&id].take();
    subscribe(
        &path,
        &id,
        false,
        Lookup {
            plan: None,
            expiry: Ok(Some(at + 9000)),
        },
        at,
    );
    assert_eq!(row()["nextAt"], at);
    let change = subscribe(
        &path,
        &id,
        true,
        Lookup {
            plan: Some("PRO"),
            expiry: Err(Failure::Connection),
        },
        at + 1,
    );
    assert_eq!(change, Change::Plan);
    assert_eq!(plan(&db, &id), json!(["PRO", at + 1, "subscription", ""]));
    let partial = row();
    assert_eq!(partial["failure"], "network");
    assert_eq!(partial["until"], at + 9000);
    assert_eq!(partial["confirmedAt"], at);
    assert_eq!(partial["automaticAt"], 0);
    assert_eq!(partial["pause"], "plan");
    assert!(partial["nextAt"].is_null());
    assert_eq!(
        counts(),
        json!([{"plan":"PRO","total":1,"custom":false,"invalid":0}])
    );
    assert!(read_job(&path, &id, true, at + 3601).unwrap().is_none());
    let original = plan(&db, &id);
    subscribe(
        &path,
        &id,
        false,
        Lookup {
            plan: None,
            expiry: Ok(Some(at + 15000)),
        },
        at + 2,
    );
    assert_eq!(plan(&db, &id), original);
    assert_eq!(row()["until"], at + 15000);
    subscribe(
        &path,
        &id,
        false,
        Lookup {
            plan: Some("PLUS"),
            expiry: Ok(Some(at + 20000)),
        },
        at + 3,
    );
    assert_eq!(row()["nextAt"], at + 3601);
    assert_eq!(counts()[0]["plan"], "PLUS");
    assert_eq!(due(&path, at + 3601, &[]).unwrap(), Some(id));
}

#[test]
fn plan_sync_free_and_custom_keep_success_and_account_history_separate() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("accounts.sqlite3");
    let id = login_fixture(&path, "custom@example.test");
    let db = Connection::open(&path).unwrap();
    let at = now();
    only_plus(&path);
    db.execute("UPDATE accounts SET expires_at=?1", [at + 100_000])
        .unwrap();
    let account =
        || json!(Database::page(&path, Default::default(), true).unwrap())["accounts"][0].take();
    let mut before = account();
    set_schedule_at(&path, &id, Schedule::Custom { minutes: 360 }, at).unwrap();
    subscribe(
        &path,
        &id,
        false,
        Lookup {
            plan: Some("PRO 100"),
            expiry: Ok(Some(at + 15000)),
        },
        at,
    );
    subscribe(
        &path,
        &id,
        true,
        Lookup {
            plan: Some("FREE"),
            expiry: Ok(None),
        },
        at + 1,
    );
    let mut after = account();
    assert_eq!(after["plan"], "FREE");
    for key in ["plan", "planAt", "planSource", "planError"] {
        before.as_object_mut().unwrap().remove(key);
        after.as_object_mut().unwrap().remove(key);
    }
    assert_eq!(before, after);
    let item = visible(&path, std::slice::from_ref(&id), &[]).unwrap()["items"][&id].take();
    assert_eq!(item["automaticAt"], at + 1);
    assert!(item["until"].is_null());
    assert_eq!(item["nextAt"], at + 21600);
    let progress = read_progress(&path, 1, &[], &[], at + 1, &Default::default(), |_| {
        Ok(Some(vec![]))
    })
    .unwrap()
    .unwrap();
    let groups = json!(progress.groups);
    for key in ["confirmed", "automatic", "noPaid"] {
        assert_eq!(groups[0][key], 1);
    }
}

#[test]
fn plan_sync_same_second_preserves_new_confirmation_in_both_orders() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("accounts.sqlite3");
    let id = login_fixture(&path, "race@example.test");
    let db = Connection::open(&path).unwrap();
    let at = now() + 1;
    let token = || {
        Database::begin_task(&path, &id, Kind::Token, |_| Ok(()))
            .unwrap()
            .unwrap()
            .pending
    };
    let confirm = |pending: model::PendingTask, name: &str| {
        pending
            .finish(&path, |a| {
                a.checked(Kind::Token, Ok(true), a.revision);
                a.record_plan(Ok((name, "token")));
                a.info.plan_at = at;
                Ok(())
            })
            .unwrap();
    };
    let result = Lookup {
        plan: Some("PRO"),
        expiry: Ok(Some(at + 3600)),
    };
    // 首次手动刷新还没有订阅行，不能只靠订阅表的版本号。
    let stale = read_job(&path, &id, false, at).unwrap().unwrap();
    confirm(token(), "TEAM");
    assert_eq!(finish(&path, &stale, result, at, &[]), Err(STALE.into()));
    assert_eq!(plan(&db, &id), json!(["TEAM", at, "token", ""]));
    let pending = token();
    subscribe(&path, &id, false, result, at);
    confirm(pending, "PLUS");
    assert_eq!(plan(&db, &id), json!(["PRO", at, "subscription", ""]));
    // 同一秒内再次刷新，来源和时间都不变时还要比较开始时的套餐名。
    let prior = token();
    subscribe(
        &path,
        &id,
        false,
        Lookup {
            plan: Some("TEAM"),
            ..result
        },
        at,
    );
    confirm(prior, "PLUS");
    assert_eq!(plan(&db, &id), json!(["TEAM", at, "subscription", ""]));
    // 真正在新确认后才开始的任务，即使同秒完成，也应能同步套餐。
    confirm(token(), "BUSINESS");
    assert_eq!(plan(&db, &id), json!(["BUSINESS", at, "token", ""]));
}

#[test]
fn plan_sync_queued_result_uses_observation_time_and_cannot_replace_a_newer_token() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("accounts.sqlite3");
    let id = login_fixture(&path, "delayed@example.test");
    let db = Connection::open(&path).unwrap();
    let start = now();
    let result = Lookup {
        plan: Some("PRO"),
        expiry: Ok(Some(start + 5500)),
    };
    let mut job = read_job(&path, &id, false, start).unwrap().unwrap();
    job.ready_to_save();
    let observed = now();
    // 模拟写队列延迟。套餐确认时间应在网络响应与入队时确定。
    finish(&path, &job, result, observed + 45, &[]).unwrap();
    let stamp = plan(&db, &id)[1].as_u64().unwrap();
    assert!((start..=observed).contains(&stamp));
    let mut delayed = read_job(&path, &id, false, start).unwrap().unwrap();
    delayed.ready_to_save();
    let later = now() + 1;
    // 套餐没变，只更新来源和时间，原有的套餐触发器不会改变订阅版本。
    db.execute(
        "UPDATE accounts SET plan_at=?1,plan_source='token' WHERE id=?2",
        params![later, id],
    )
    .unwrap();
    let late = Lookup {
        plan: Some("PLUS"),
        expiry: Ok(Some(later + 7000)),
    };
    assert_eq!(
        finish(&path, &delayed, late, later + 10, &[]),
        Err(STALE.into())
    );
    assert_eq!(plan(&db, &id), json!(["PRO", later, "token", ""]));
    let view = visible(&path, std::slice::from_ref(&id), &[]).unwrap();
    assert_eq!(view["items"][&id]["until"], start + 5500);
}

#[test]
fn plan_sync_rolls_back_both_fields_only_for_the_failed_account() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("accounts.sqlite3");
    let ids = ["first", "broken", "last"]
        .map(|name| login_fixture(&path, &format!("{name}@example.test")));
    let db = Connection::open(&path).unwrap();
    db.execute_batch(
        "CREATE TRIGGER reject_plan BEFORE UPDATE OF plan ON accounts
        WHEN NEW.email='broken@example.test' BEGIN SELECT RAISE(ABORT,'test failure'); END;",
    )
    .unwrap();
    let at = now();
    let jobs = ids
        .each_ref()
        .map(|id| read_job(&path, id, false, at).unwrap().unwrap());
    let rows = jobs.each_ref().map(|job| {
        (
            job,
            Lookup {
                plan: Some("PRO"),
                expiry: Ok(Some(at + 50)),
            },
        )
    });
    let results = finish_batch(&path, &rows, at, &[], &CountsCache::default(), |_| Ok(())).unwrap();
    let visible = visible(&path, &ids, &[]).unwrap();
    for (i, id) in ids.iter().enumerate() {
        assert_eq!(results[i].is_ok(), i != 1);
        assert_eq!(plan(&db, id)[0], if i == 1 { "PLUS" } else { "PRO" });
        assert_eq!(
            visible["items"][id]["until"],
            if i == 1 { Value::Null } else { json!(at + 50) }
        );
    }
}
