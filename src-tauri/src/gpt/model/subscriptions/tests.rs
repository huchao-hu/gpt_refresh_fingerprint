use super::*;
use crate::gpt::{subscription::Failure, tests::login_fixture, Database};
use serde_json::json;

fn get_settings(path: &Path, excluded: &[String]) -> R<Value> {
    CountsCache::default().settings(path, excluded)
}

fn settings(enabled: bool, minutes: u64, plans: Value, proxy: Value, version: u64) -> Settings {
    serde_json::from_value(
        json!({"enabled":enabled,"minutes":minutes,"plans":plans,"proxy":proxy,"version":version,"concurrency":1,"manualConcurrency":3}),
    )
    .unwrap()
}

fn policy(enabled: bool, minutes: u64, plans: Value, version: u64) -> Settings {
    settings(enabled, minutes, plans, json!({"mode":"default"}), version)
}

fn item(path: &Path, id: &str) -> Value {
    visible(path, &[id.into()], &[]).unwrap()["items"][id].take()
}

#[test]
fn plan_options_match_source_masks_and_pro_variants() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("accounts.sqlite3");
    let db = open(&path, OpenMode::CreateIfMissing).unwrap().unwrap();
    init(&db).unwrap();
    db.execute(
        "INSERT INTO accounts(id,email,note_key) VALUES ('row','test@example.test','')",
        [],
    )
    .unwrap();
    let config = Config::load(&db).unwrap();
    assert_eq!(config.plans, Config::default().plans);
    assert_eq!(
        get_settings(&path, &[]).unwrap()["planOptions"],
        json!(PLANS)
    );
    let source = |name: &str| {
        db.execute("UPDATE accounts SET plan=?1", [name]).unwrap();
        let tier = db
            .query_row("SELECT tier FROM subscription_source", [], |r| {
                r.get::<_, u16>(0)
            })
            .unwrap();
        assert_eq!(tier, plan_tier(name));
        tier
    };
    for (i, name) in PLANS.iter().enumerate() {
        assert_eq!(source(name), 1u16 << i);
    }
    for plan in ["PRO 100", "PRO 200", "PRO 500"] {
        assert_eq!(source(plan), source("PRO"));
    }
    assert_eq!(source("OTHER"), source("UNKNOWN"));
    assert_eq!(source(""), source("UNKNOWN"));
}

#[test]
fn repeated_outages_keep_the_initial_retry_and_do_not_defer_healthy_connections() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("accounts.sqlite3");
    let db = open(&path, OpenMode::CreateIfMissing).unwrap().unwrap();
    init(&db).unwrap();
    let at = now();
    db.execute(
        "UPDATE subscription_settings SET proxy='synthetic',proxy_revision=1",
        [],
    )
    .unwrap();
    db.execute(
        "INSERT INTO subscriptions(account_id,period,tier,plan_at,authorized_until)
        VALUES ('long',360,4,0,?1+99999),('later',360,4,?1-21600+10,?1+99999),
               ('short',1,4,0,?1+99999),('off',0,4,0,?1+99999)",
        [at],
    )
    .unwrap();
    let fail = |time| backoff::Backoff::record(&db, Config::load(&db).unwrap(), time, &[]).unwrap();
    fail(at);
    assert_eq!(due(&path, at + 9, &[]).unwrap(), None);
    assert_eq!(due(&path, at + 10, &[]).unwrap().as_deref(), Some("later"));
    fail(at + 10);
    assert_eq!(due(&path, at + 59, &[]).unwrap(), None);
    assert_eq!(due(&path, at + 60, &[]).unwrap().as_deref(), Some("short"));
    fail(at + 60);
    assert_eq!(item(&path, "long")["nextAt"], at + 21600);
    assert_eq!(item(&path, "later")["nextAt"], at + 21600);
    assert!(item(&path, "off")["nextAt"].is_null());
    assert_eq!(item(&path, "short")["nextAt"], at + 120);
    db.execute("UPDATE subscription_settings SET proxy_revision=2", [])
        .unwrap();
    assert_eq!(due(&path, at + 61, &[]).unwrap().as_deref(), Some("short"));
}

#[test]
fn long_intervals_retain_first_retry_after_a_second_days_outage() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("weekly.sqlite3");
    let db = open(&path, OpenMode::CreateIfMissing).unwrap().unwrap();
    init(&db).unwrap();
    let at = now();
    db.execute_batch(
        "UPDATE subscription_settings SET proxy='synthetic',proxy_revision=1,minutes=10080;
        INSERT INTO subscriptions(account_id,period,tier,plan_at,authorized_until)
        VALUES ('weekly',10080,4,0,253402300799),('follow',-1,4,0,253402300799)",
    )
    .unwrap();
    for time in [at, at + 86401] {
        backoff::Backoff::record(&db, Config::load(&db).unwrap(), time, &[]).unwrap();
    }
    let retry = at + 7 * 86400;
    for id in ["follow", "weekly"] {
        assert_eq!(item(&path, id)["nextAt"], retry);
    }
    assert_eq!(due(&path, retry - 1, &[]).unwrap(), None);
    assert!(due(&path, retry, &[]).unwrap().is_some());
}

#[test]
fn batched_selection_matches_global_order_and_exclusions() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ordered.sqlite3");
    let db = open(&path, OpenMode::CreateIfMissing).unwrap().unwrap();
    init(&db).unwrap();
    let at = 1_800_000_000_u64;
    db.execute(
        "WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<2700)
         INSERT INTO subscriptions(account_id,period,tier,plan_at,retry_from,authorized_until,failure)
         SELECT printf('id-%05d',i),CASE i%5 WHEN 0 THEN 0 WHEN 1 THEN 60 WHEN 2 THEN 1+i%131 ELSE -1 END,
         1<<(i%9),?1-9000+(i%37)*147,CASE WHEN i%11=0 THEN ?1-5 ELSE 0 END,
         ?1+(i%53)-20,CASE WHEN i%17=0 THEN 'authorization' ELSE '' END FROM n",
        [at]).unwrap();
    let excluded = (0..40)
        .map(|i| format!("id-{:05}", i * 31))
        .collect::<Vec<_>>();
    let skip = serde_json::to_string(&excluded).unwrap();
    for (enabled, plans) in [(false, 511), (true, 0), (true, 4), (true, 511)] {
        db.execute(
            "UPDATE subscription_settings SET enabled=?1,plans=?2",
            params![enabled, plans],
        )
        .unwrap();
        let reference = db
            .prepare(
                "SELECT account_id,base_at+(CASE WHEN period>0 THEN period ELSE 60 END)*60 AS due
             FROM subscriptions WHERE (period>0 OR (period=-1 AND ?1 AND tier & ?2 <>0))
             AND readable=1 AND authorized_until>?3 AND failure<>'authorization' AND due<=?3
             AND account_id NOT IN (SELECT value FROM json_each(?4))
             ORDER BY due,authorized_until,account_id",
            )
            .unwrap()
            .query_map(params![enabled, plans, at, skip], |r| r.get::<_, String>(0))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap();
        for slots in [0, 1, 9, 33, 192, 3000] {
            let got = select(&path, at, excluded.clone(), slots).unwrap();
            assert_eq!(
                got,
                &reference[..slots.min(reference.len())],
                "enabled={enabled}, plans={plans}, slots={slots}"
            );
        }
    }
}

#[test]
fn batched_selection_merges_deferred_groups_and_exceptions_once() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("deferred.sqlite3");
    let db = open(&path, OpenMode::CreateIfMissing).unwrap().unwrap();
    init(&db).unwrap();
    let at = 1_800_000_000_u64;
    db.execute(
        "UPDATE subscription_settings SET proxy='synthetic',proxy_revision=1",
        [],
    )
    .unwrap();
    db.execute(
        "INSERT INTO subscriptions(account_id,period,tier,plan_at,authorized_until) VALUES
        ('held',60,4,?1-4400,?1+7200),('except',60,4,?1-3800,?1+7200),
        ('next-a',60,4,?1-3590,?1+7400),('next-b',60,4,?1-3590,?1+7200),
        ('global',-1,4,?1-3590,?1+7500),('short',1,4,?1-90,?1+7200),
        ('manual',0,4,0,?1+7200)",
        [at],
    )
    .unwrap();
    backoff::Backoff::record(
        &db,
        Config::load(&db).unwrap(),
        at,
        &["except".into(), "next-a".into()],
    )
    .unwrap();
    assert_eq!(
        select(&path, at + 11, vec![], 32).unwrap(),
        ["except", "next-b", "next-a", "global"]
    );
    assert_eq!(
        select(&path, at + 61, vec!["except".into()], 32).unwrap(),
        ["short", "next-b", "next-a", "global"]
    );
    assert_eq!(
        select(&path, at + 61, vec![], 2).unwrap(),
        ["except", "short"]
    );
}

#[test]
fn scattered_periods_match_reference_order_under_expiry_filters_and_exclusions() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("accounts.sqlite3");
    let db = open(&path, OpenMode::CreateIfMissing).unwrap().unwrap();
    init(&db).unwrap();
    let at = now();
    db.execute(
        "WITH RECURSIVE s(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM s WHERE i<4600)
        INSERT INTO subscriptions(account_id,period,tier,plan_at,authorized_until,failure)
        SELECT printf('%04d',i),CASE WHEN i%9=0 THEN -1 ELSE 1+i%73 END,1 << (i%5),
               ?1-4200+i,?1+i,CASE WHEN i%7=0 THEN 'authorization' ELSE '' END FROM s",
        [at],
    )
    .unwrap();
    for plans in [0u16, 4, 511] {
        db.execute("UPDATE subscription_settings SET plans=?1", [plans])
            .unwrap();
        for offset in [0, 31, 500, 2200, 4500, 4601] {
            let mut excluded = Vec::new();
            for _ in 0..3 {
                let ts = at + offset;
                let expected = db.query_row(
                    "SELECT account_id FROM subscriptions
                    WHERE (period>0 OR (tier & ?1)<>0) AND authorized_until>?2
                       AND failure<>'authorization' AND account_id NOT IN (SELECT value FROM json_each(?3))
                       AND plan_at+(CASE WHEN period>0 THEN period ELSE 60 END)*60<=?2
                    ORDER BY plan_at+(CASE WHEN period>0 THEN period ELSE 60 END)*60,
                      authorized_until,account_id LIMIT 1",
                    params![plans, ts, serde_json::to_string(&excluded).unwrap()],
                    |r| r.get::<_, String>(0),
                ).optional().unwrap();
                assert_eq!(due(&path, ts, &excluded).unwrap(), expected);
                if let Some(id) = expected {
                    excluded.push(id);
                } else {
                    break;
                }
            }
        }
    }
}

#[test]
fn settings_do_not_create_accounts_or_silently_select_empty_plans() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("accounts.sqlite3");
    let defaults = get_settings(&path, &[]).unwrap();
    assert_eq!(defaults["minutes"], 60);
    assert_eq!(visible(&path, &[], &[]).unwrap()["minutes"], 60);
    assert_eq!(defaults["plans"].as_array().unwrap().len(), 9);
    assert!(!path.exists());
    for m in [0, MAX_SAFE_INTEGER + 1] {
        assert!(save_settings(&path, policy(true, m, json!([]), 0)).is_err());
        assert!(Schedule::Custom { minutes: m }.period().is_err());
    }
    assert!(!path.exists());
    save_settings(&path, policy(true, 1, json!([]), 0)).unwrap();
    let current = get_settings(&path, &[]).unwrap();
    assert_eq!(current["plans"], json!([]));
    assert_eq!(current["counts"], json!([]));
    assert!(save_settings(&path, policy(true, 1440, json!(["PRO"]), 0)).is_err());
    save_settings(&path, policy(false, 1440, json!(["PRO"]), 1)).unwrap();
    assert_eq!(get_settings(&path, &[]).unwrap()["minutes"], 1440);
    assert_eq!(due(&path, now(), &[]).unwrap(), None);
}

#[test]
#[cfg(windows)]
fn manual_date_only_result_preserves_auth_and_plan_and_only_confirmed_free_clears_date() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("accounts.sqlite3");
    let id = login_fixture(&path, "owner@example.test");
    let before = json!(Database::page(&path, Default::default(), true).unwrap());
    assert!(before.get("subscriptions").is_none());
    let at = now();
    let end = at - 1;
    let run = |result, at| {
        let job = prepare(&path, &id, false, at).unwrap().unwrap();
        assert!(job.session.is_some());
        finish(&path, &job, result, at, &[]).unwrap();
    };
    run(Ok(Some(end)), at);
    run(Err(Failure::Restricted), at + 1);
    let history = item(&path, &id);
    assert_eq!(history["until"], end);
    assert_eq!(history["confirmedAt"], at);
    assert_eq!(history["failure"], "restricted");
    assert_eq!(history["schedule"]["mode"], "off");
    assert!(history["nextAt"].is_null());
    assert_eq!(due(&path, at + 10, &[]).unwrap(), None);
    let after = json!(Database::page(&path, Default::default(), true).unwrap());
    assert_eq!(before["accounts"], after["accounts"]);
    assert_eq!(after["subscriptions"]["items"][&id], history);
    run(Ok(None), at + 2);
    assert!(item(&path, &id)["until"].is_null());
    assert_eq!(item(&path, &id)["failure"], "");
}

#[test]
#[cfg(windows)]
fn no_commit_after_settings_mode_or_session_change() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("accounts.sqlite3");
    let id = login_fixture(&path, "owner@example.test");
    let at = now();
    let start = || prepare(&path, &id, false, at).unwrap().unwrap();
    let reject = |job| {
        let result = crate::gpt::subscription::Lookup {
            plan: Some("PRO"),
            expiry: Ok(Some(at + 900)),
        };
        assert!(finish(&path, &job, result, at, &[]).is_err());
        let db = Connection::open(&path).unwrap();
        let plan: String = db
            .query_row("SELECT plan FROM accounts WHERE id=?1", [&id], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(plan, "PLUS");
    };
    let job = start();
    set_schedule_at(&path, &id, Schedule::Follow, at).unwrap();
    reject(job);
    let job = prepare(&path, &id, true, at).unwrap().unwrap();
    save_settings(&path, policy(false, 120, json!([]), 0)).unwrap();
    reject(job);
    let job = start();
    Connection::open(&path)
        .unwrap()
        .execute("UPDATE accounts SET session='QUJD' WHERE id=?1", [&id])
        .unwrap();
    reject(job);
    assert!(item(&path, &id)["until"].is_null());
}

#[test]
#[cfg(windows)]
fn filters_only_followers_and_preserves_custom_even_at_same_interval() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("accounts.sqlite3");
    let follow = login_fixture(&path, "follow@example.test");
    let custom = login_fixture(&path, "custom@example.test");
    let ignored = login_fixture(&path, "not-selected@example.test");
    let at = now();
    let db = Connection::open(&path).unwrap();
    db.execute(
        "UPDATE accounts SET plan='PRO 100',expires_at=?1",
        [at + 100000],
    )
    .unwrap();
    set_schedule_at(&path, &follow, Schedule::Follow, at).unwrap();
    set_schedule_at(&path, &custom, Schedule::Custom { minutes: 60 }, at).unwrap();
    assert!(item(&path, &ignored).is_null());
    let next = |excluding: &[String]| due(&path, at, excluding).unwrap();
    assert_eq!(next(std::slice::from_ref(&custom)).as_ref(), Some(&follow));
    let config = get_settings(&path, std::slice::from_ref(&custom)).unwrap();
    let buckets = config["counts"].as_array().unwrap();
    assert_eq!(buckets.len(), 2);
    assert!(buckets
        .iter()
        .all(|r| r["plan"] == "PRO" && r["total"] == 1));
    assert!(buckets
        .iter()
        .any(|r| r["custom"] == true && r["invalid"] == 1));
    save_settings(&path, policy(true, 60, json!(["PLUS"]), 0)).unwrap();
    assert_eq!(next(&[]).as_ref(), Some(&custom));
    assert!(prepare(&path, &follow, true, at).unwrap().is_none());
    assert!(prepare(&path, &follow, false, at).unwrap().is_some());
    assert_eq!(item(&path, &follow)["pause"], "plan");
    assert!(item(&path, &follow)["nextAt"].is_null());
    db.execute("UPDATE accounts SET plan='PLUS' WHERE id=?1", [&follow])
        .unwrap();
    assert_eq!(next(std::slice::from_ref(&custom)).as_ref(), Some(&follow));
    save_settings(&path, policy(false, 90, json!([]), 1)).unwrap();
    assert_eq!(item(&path, &follow)["pause"], "global");
    assert_eq!(next(&[]).as_ref(), Some(&custom));
    let job = prepare(&path, &custom, true, at).unwrap().unwrap();
    finish(&path, &job, Err(Failure::Restricted), at, &[]).unwrap();
    assert_eq!(item(&path, &custom)["nextAt"], at + 3600);
    let ids = std::slice::from_ref(&custom);
    let paused = visible(&path, ids, ids).unwrap();
    assert_eq!(paused["items"][&custom]["pause"], "authorization");
    assert!(paused["items"][&custom]["nextAt"].is_null());
    assert_eq!(paused["items"][&custom]["schedule"]["minutes"], 60);
    assert_eq!(next(&[]), None);
    save_settings(&path, policy(true, 90, json!(["PLUS"]), 2)).unwrap();
    // 跟随账号的计划基点不变。间隔从 60 改成 90 分钟，新到期时间也随之延后 30 分钟。
    let later = at + 1800;
    assert_eq!(item(&path, &follow)["nextAt"], later);
    assert!(prepare(&path, &follow, true, later - 1).unwrap().is_none());
    let job = prepare(&path, &follow, true, later).unwrap().unwrap();
    finish(&path, &job, Err(Failure::Connection), later, &[]).unwrap();
    assert_eq!(item(&path, &follow)["nextAt"], later + 5400);
    assert_eq!(due(&path, at + 3600, &[]).unwrap().as_ref(), Some(&custom));
    set_schedule(&path, &custom, Schedule::Off).unwrap();
    assert_eq!(due(&path, later + 5399, &[]).unwrap(), None);
    assert_eq!(
        due(&path, later + 5400, &[]).unwrap().as_ref(),
        Some(&follow)
    );
    db.execute(
        "UPDATE accounts SET status='retired' WHERE id=?1",
        [&follow],
    )
    .unwrap();
    assert_eq!(due(&path, later + 5400, &[]).unwrap(), None);
    assert!(prepare(&path, &follow, false, at).is_err());
    db.execute("DELETE FROM accounts WHERE id=?1", [&follow])
        .unwrap();
    assert!(item(&path, &follow).is_null());
}

#[test]
#[cfg(windows)]
fn independent_proxy_is_protected_and_outage_defers_only_the_due_accounts() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("accounts.sqlite3");
    let first = login_fixture(&path, "first@example.test");
    let second = login_fixture(&path, "second@example.test");
    let other = login_fixture(&path, "other@example.test");
    let at = now();
    let db = Connection::open(&path).unwrap();
    db.execute("UPDATE accounts SET expires_at=?1", [at + 100000])
        .unwrap();
    for id in [&first, &other] {
        set_schedule_at(&path, id, Schedule::Follow, at).unwrap();
    }
    set_schedule_at(&path, &second, Schedule::Custom { minutes: 360 }, at).unwrap();
    let url = "http://test:secret@proxy.example.test:8080";
    let set = |proxy: Value, version| {
        save_settings(&path, settings(true, 60, json!(["PLUS"]), proxy, version))
    };
    for invalid in [
        "file:///example.test",
        "http:example.test",
        "https://example.test:0",
        "",
    ] {
        assert!(set(json!({"mode":"independent","url":invalid}), 0).is_err());
    }
    set(json!({"mode":"independent","url":url}), 0).unwrap();
    let config = get_settings(&path, &[]).unwrap();
    assert_eq!(config["proxySet"], true);
    assert!(!config.to_string().contains("secret"));
    assert!(!Config::load(&db).unwrap().proxy.contains("secret"));
    set(json!({"mode":"keep"}), 1).unwrap();
    let mut job = prepare(&path, &first, true, at).unwrap().unwrap();
    assert_eq!(job.proxy.as_deref().unwrap().as_str(), url);
    assert!(job.session.is_some());
    assert!(job.ready_to_save() >= std::mem::size_of::<Job>());
    assert!(job.session.is_none() && job.proxy.is_none());
    assert_eq!(
        finish(
            &path,
            &job,
            Err(Failure::Proxy),
            at,
            std::slice::from_ref(&other)
        )
        .unwrap(),
        Change::Page
    );
    assert_eq!(item(&path, &first)["nextAt"], at + 3600);
    assert_eq!(item(&path, &second)["nextAt"], at + 21600);
    assert_eq!(item(&path, &other)["attemptedAt"], 0);
    assert_eq!(due(&path, at + 59, &[]).unwrap(), Some(other));
    assert!(prepare(&path, &second, true, at + 1).unwrap().is_none());
    assert_eq!(
        prepare(&path, &first, false, at + 2)
            .unwrap()
            .unwrap()
            .proxy
            .as_deref()
            .unwrap()
            .as_str(),
        url
    );
    db.execute("UPDATE subscription_settings SET proxy='corrupted'", [])
        .unwrap();
    let cache = CountsCache::default();
    assert!(cache.read_settings(&path, &[]).unwrap().is_none());
    assert!(!Config::load(&db).unwrap().blocked);
    assert!(prepare(&path, &first, false, at + 3).is_err());
    assert_eq!(get_settings(&path, &[]).unwrap()["proxyBlocked"], true);
    assert_eq!(due(&path, at + 25000, &[]).unwrap(), None);
    assert!(item(&path, &second)["nextAt"].is_null());
    assert!(set(json!({"mode":"keep"}), 2).is_err());
    set(json!({"mode":"default"}), 2).unwrap();
    assert_eq!(get_settings(&path, &[]).unwrap()["proxySet"], false);
    assert!(prepare(&path, &first, false, at + 4)
        .unwrap()
        .unwrap()
        .proxy
        .is_none());
}

#[test]
fn small_and_large_indexes_pick_the_same_eligible_task() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("accounts.sqlite3");
    let db = open(&path, OpenMode::CreateIfMissing).unwrap().unwrap();
    init(&db).unwrap();
    let at = now();
    db.execute(
        "INSERT INTO subscriptions(account_id,period,tier,plan_at,authorized_until)
        VALUES ('first',-1,4,?1-7200,?1+900),('second',1,8,?1-120,?1+900)",
        [at],
    )
    .unwrap();
    db.execute(
        "WITH RECURSIVE seq(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM seq WHERE i<30)
        INSERT INTO subscriptions(account_id,period,tier,plan_at,authorized_until)
        SELECT printf('later-%d',i),-1,4,?1,?1+900 FROM seq",
        [at],
    )
    .unwrap();
    for expected in [32, 33, 32] {
        assert_eq!(
            db.query_row(
                "SELECT count(*) FROM subscriptions WHERE authorized_until>?1",
                [at],
                |r| r.get::<_, i32>(0)
            )
            .unwrap(),
            expected
        );
        assert_eq!(due(&path, at, &[]).unwrap().as_deref(), Some("first"));
        assert_eq!(
            due(&path, at, &["first".into()]).unwrap().as_deref(),
            Some("second")
        );
        assert_eq!(
            due(&path, at, &["first".into(), "second".into()]).unwrap(),
            None
        );
        db.execute("UPDATE subscription_settings SET plans=0", [])
            .unwrap();
        assert_eq!(due(&path, at, &[]).unwrap().as_deref(), Some("second"));
        db.execute("UPDATE subscription_settings SET plans=511", [])
            .unwrap();
        db.execute(
            "INSERT INTO subscriptions(account_id,period,tier,plan_at,authorized_until)
           VALUES ('extra',60,8,?1,?1+7200)
           ON CONFLICT(account_id) DO UPDATE SET authorized_until=?1-1",
            [at],
        )
        .unwrap();
    }
    db.execute("UPDATE subscriptions SET failure='authorization'", [])
        .unwrap();
    assert!(due(&path, at, &[]).unwrap().is_none());
}

#[test]
#[cfg(windows)]
fn only_network_changes_invalidate_an_independent_request() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("accounts.sqlite3");
    let id = login_fixture(&path, "custom@example.test");
    let at = now();
    set_schedule_at(&path, &id, Schedule::Custom { minutes: 60 }, at).unwrap();
    let independent = prepare(&path, &id, true, at).unwrap().unwrap();
    save_settings(&path, policy(false, 30, json!([]), 0)).unwrap();
    finish(&path, &independent, Ok(Some(at + 7200)), at, &[]).unwrap();
    assert_eq!(item(&path, &id)["until"], at + 7200);
    let pending = prepare(&path, &id, false, at).unwrap().unwrap();
    save_settings(
        &path,
        settings(
            false,
            30,
            json!([]),
            json!({"mode":"independent","url":"http://proxy.example.test:8080"}),
            1,
        ),
    )
    .unwrap();
    // 即使期间改回默认网络，也不能接受跨越了两次代理变更的旧请求。
    save_settings(&path, policy(false, 30, json!([]), 2)).unwrap();
    assert!(finish(&path, &pending, Ok(None), at, &[]).is_err());
    assert_eq!(item(&path, &id)["until"], at + 7200);
}

#[test]
fn counts_only_adjust_once_for_active_selected_exceptions() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("accounts.sqlite3");
    let db = open(&path, OpenMode::CreateIfMissing).unwrap().unwrap();
    init(&db).unwrap();
    db.execute(
        "INSERT INTO subscriptions(account_id,period,tier,authorized_until,failure)
        VALUES ('available',-1,4,?1+3600,''),('expired',-1,4,?1-3600,''),
               ('awaiting',-1,4,?1+3600,'authorization'),('off',0,4,?1+3600,''),
               ('custom',60,4,?1+3600,''),('custom2',30,4,?1+3600,'')",
        [now()],
    )
    .unwrap();
    let ids = [
        "available",
        "expired",
        "awaiting",
        "off",
        "custom",
        "custom",
        "missing",
    ]
    .map(String::from);
    let cache = CountsCache::default();
    let initial = cache.settings(&path, &[]).unwrap();
    let result = cache.settings(&path, &ids).unwrap();
    assert_ne!(result["counts"], initial["counts"]);
    assert_eq!(
        cache.settings(&path, &[]).unwrap()["counts"],
        initial["counts"]
    );
    let rows = result["counts"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert!(rows
        .iter()
        .any(|v| v["custom"] == false && v["total"] == 3 && v["invalid"] == 3));
    assert!(rows
        .iter()
        .any(|v| v["custom"] == true && v["total"] == 2 && v["invalid"] == 1));
}

#[test]
fn malformed_tier_or_period_never_breaks_settings_or_creates_an_extra_plan() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("accounts.sqlite3");
    let db = open(&path, OpenMode::CreateIfMissing).unwrap().unwrap();
    init(&db).unwrap();
    db.execute_batch("PRAGMA ignore_check_constraints=ON")
        .unwrap();
    db.execute(
        "INSERT INTO subscriptions(account_id,period,tier,authorized_until)
         VALUES ('ok',-1,4,?1),('negative',-1,-1,?1),('overflow',-1,65536,?1),
                ('multibit',30,12,?1),('bad-period',-2,4,?1)",
        [now() + 3600],
    )
    .unwrap();
    let cfg = get_settings(&path, &["overflow".into(), "bad-period".into()]).unwrap();
    assert_eq!(
        cfg["counts"],
        json!([{"plan":"PLUS","custom":false,"total":1,"invalid":0}])
    );
    assert_eq!(due(&path, now(), &[]).unwrap().as_deref(), Some("ok"));
    assert_eq!(item(&path, "overflow")["pause"], "damaged");
}

#[cfg(windows)]
#[test]
fn one_invalid_subscription_keeps_nineteen_neighbors_readable_and_schedulable() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("accounts.sqlite3");
    let ids = (0..20)
        .map(|i| login_fixture(&path, &format!("test{i}@example.test")))
        .collect::<Vec<_>>();
    let db = Connection::open(&path).unwrap();
    init(&db).unwrap();
    db.execute(
        "INSERT INTO subscriptions(account_id,tier,authorized_until,period)
        SELECT account_id,tier,authorized_until,-1 FROM subscription_source",
        [],
    )
    .unwrap();
    let broken = &ids[0];
    for field in [
        "revision",
        "confirmed_at",
        "attempted_at",
        "valid_until",
        "tier",
        "authorized_until",
    ] {
        assert!(db
            .execute(
                &format!("UPDATE subscriptions SET {field}=-1 WHERE account_id=?1"),
                [broken]
            )
            .is_err());
    }
    db.execute_batch("PRAGMA ignore_check_constraints=ON")
        .unwrap();
    db.execute(
        "UPDATE subscriptions SET confirmed_at=-1 WHERE account_id=?1",
        [broken],
    )
    .unwrap();
    let page = json!(Database::page(&path, Default::default(), false).unwrap());
    assert_eq!(page["subscriptions"]["unavailable"], false);
    assert_eq!(page["subscriptions"]["items"][broken]["pause"], "damaged");
    assert_eq!(page["accounts"].as_array().unwrap().len(), 20);
    assert!(prepare(&path, broken, false, now()).is_err());
    assert!(set_schedule(&path, broken, Schedule::Off).is_err());
    let mut pending = Vec::new();
    for _ in 0..19 {
        let id = due(&path, now(), &pending).unwrap().unwrap();
        assert_ne!(&id, broken);
        assert!(prepare(&path, &id, true, now()).unwrap().is_some());
        assert!(page["subscriptions"]["items"][&id]["pause"].is_null());
        pending.push(id);
    }
    assert!(due(&path, now(), &pending).unwrap().is_none());
    db.execute(
        "UPDATE subscriptions SET confirmed_at=0,attempted_at=-1 WHERE account_id=?1",
        [broken],
    )
    .unwrap();
    assert_eq!(item(&path, broken)["pause"], "damaged");
    assert!(due(&path, now(), &pending).unwrap().is_none());
    db.execute_batch("DROP TABLE subscriptions").unwrap();
    let page = json!(Database::page(&path, Default::default(), false).unwrap());
    assert_eq!(page["accounts"].as_array().unwrap().len(), 20);
    assert_eq!(page["subscriptions"]["issue"], INCOMPLETE);
    assert!(init(&db).is_err());
}

#[test]
#[cfg(windows)]
fn proxy_failure_preserves_inflight_success_and_other_accounts_attempts() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("accounts.sqlite3");
    let a = login_fixture(&path, "first@example.test");
    let b = login_fixture(&path, "pending@example.test");
    let c = login_fixture(&path, "waiting@example.test");
    let later = login_fixture(&path, "later@example.test");
    let at = now();
    let db = Connection::open(&path).unwrap();
    db.execute("UPDATE accounts SET expires_at=?1", [at + 100000])
        .unwrap();
    for id in [&a, &b, &c, &later] {
        set_schedule_at(&path, id, Schedule::Follow, at).unwrap();
    }
    db.execute(
        "UPDATE subscriptions SET plan_at=?1 WHERE account_id=?2",
        params![at - 3590, later],
    )
    .unwrap();
    save_settings(
        &path,
        settings(
            true,
            60,
            json!(PLANS),
            json!({"mode":"independent","url":"http://proxy.example.test:8080"}),
            0,
        ),
    )
    .unwrap();
    let job_a = prepare(&path, &a, true, at).unwrap().unwrap();
    let job_b = prepare(&path, &b, true, at).unwrap().unwrap();
    finish(&path, &job_a, Err(Failure::Proxy), at, &[]).unwrap();
    finish(&path, &job_b, Ok(Some(at + 86400)), at + 1, &[]).unwrap();
    assert_eq!(item(&path, &b)["until"], at + 86400);
    let waiting = item(&path, &c);
    assert_eq!(waiting["attemptedAt"], 0);
    assert_eq!(waiting["failure"], "");
    assert_eq!(waiting["deferred"], true);
    assert_eq!(waiting["nextAt"], at + 3600);
    assert_eq!(item(&path, &later)["nextAt"], at + 10);
    assert_eq!(due(&path, at + 9, &[]).unwrap(), None);
    assert_eq!(due(&path, at + 10, &[]).unwrap(), Some(later));
    assert_eq!(due(&path, at + 3600, &[]).unwrap().as_ref(), Some(&c));
    save_settings(&path, policy(true, 60, json!(PLANS), 1)).unwrap();
    assert_eq!(due(&path, at + 2, &[]).unwrap(), Some(c));
}

#[test]
fn expired_prefix_does_not_hide_an_eligible_task() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("accounts.sqlite3");
    let db = open(&path, OpenMode::CreateIfMissing).unwrap().unwrap();
    init(&db).unwrap();
    let at = now();
    db.execute(
        "WITH RECURSIVE s(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM s WHERE i<500)
        INSERT INTO subscriptions(account_id,period,tier,plan_at,authorized_until)
        SELECT printf('row-%03d',i),CASE WHEN i%2=0 THEN 60 ELSE -1 END,4,i,
          CASE WHEN i<=450 THEN ?1-5 ELSE ?1+100 END FROM s",
        [at],
    )
    .unwrap();
    assert_eq!(due(&path, at, &[]).unwrap().as_deref(), Some("row-451"));
    assert_eq!(
        due(&path, at, &["row-451".into()]).unwrap().as_deref(),
        Some("row-452")
    );
    db.execute("UPDATE subscriptions SET plan_at=0", [])
        .unwrap();
    assert_eq!(due(&path, at, &[]).unwrap().as_deref(), Some("row-451"));
}
