//! 只用临时库和模拟结果，直接验证执行的 SQL 及事务边界。
use super::*;
use crate::gpt::{
    metrics::BatchMeter,
    subscription::{Failure, Lookup},
    tests::login_fixture,
};

fn accounts(path: &Path, n: usize) -> Vec<String> {
    (0..n)
        .map(|i| login_fixture(path, &format!("batch-{i}@example.test")))
        .collect()
}

fn lookup(at: u64) -> Lookup {
    Lookup {
        plan: Some("PRO"),
        expiry: Ok(Some(at + 1000)),
    }
}

#[test]
fn adaptive_sql_reads_one_statement_per_ready_group_even_when_a_record_is_blocked() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("reads.db");
    let ids = accounts(&path, 16);
    let db = Connection::open(&path).unwrap();
    for installed in [false, true] {
        if installed {
            init(&db).unwrap();
        }
        let meter = BatchMeter::begin();
        let reader = JobReader::snapshot(&path).unwrap();
        let before = meter.totals().sql;
        let mut index = 0;
        reader
            .read_each(
                &ids,
                false,
                |id| {
                    if id == ids[3] {
                        Err("blocked".into())
                    } else {
                        Ok(())
                    }
                },
                |result| {
                    if index == 3 {
                        assert_eq!(result.err().as_deref(), Some("blocked"));
                    } else {
                        assert_eq!(
                            result.unwrap().unwrap().email(),
                            format!("batch-{index}@example.test")
                        );
                    }
                    index += 1;
                    true
                },
            )
            .unwrap();
        assert_eq!(index, ids.len());
        assert_eq!(meter.totals().sql - before, 2);
    }
}

#[test]
fn adaptive_sql_limits_statements_for_new_existing_and_small_groups() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("groups.db");
    let ids = accounts(&path, 20);
    let db = Connection::open(&path).unwrap();
    init(&db).unwrap();
    let start = now() + 2;
    for (dt, n, writes, savepoints) in [
        (0, 20, 2, 1),
        (1, 20, 2, 1),
        (2, 8, 2, 1),
        (3, 3, 6, 3),
        (4, 1, 2, 0),
    ] {
        let at = start + dt;
        let jobs = ids[..n]
            .iter()
            .map(|id| read_job(&path, id, false, at).unwrap().unwrap())
            .collect::<Vec<_>>();
        let input = jobs.iter().map(|j| (j, lookup(at))).collect::<Vec<_>>();
        let meter = BatchMeter::begin();
        let results =
            finish_batch(&path, &input, at, &[], &CountsCache::default(), |_| Ok(())).unwrap();
        assert_eq!(results, vec![Ok(Change::Account); n]);
        let totals = meter.totals();
        assert_eq!(
            (totals.writes, totals.savepoints, totals.commits),
            (writes, savepoints, 1),
            "n={n} dt={dt}"
        );
        drop(meter);
        for id in &ids[..n] {
            assert_eq!(Stored::get(&db, id).unwrap().unwrap().revision, dt + 1);
        }
    }
}

#[test]
fn adaptive_sql_mixed_batch_ignores_old_authorizations_and_protects_manual_clocks() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("stale.db");
    let ids = accounts(&path, 18);
    let at = now() + 2;
    for id in &ids[..16] {
        set_schedule_at(&path, id, Schedule::Follow, at).unwrap();
    }
    let db = Connection::open(&path).unwrap();
    let jobs = ids
        .iter()
        .enumerate()
        .map(|(i, id)| {
            read_job(&path, id, i % 2 == 0 && i < 16, at)
                .unwrap()
                .unwrap()
        })
        .collect::<Vec<_>>();
    db.execute(
        "UPDATE accounts SET revision=revision+1 WHERE id=?1",
        [&ids[0]],
    )
    .unwrap();
    db.execute(
        "UPDATE subscriptions SET revision=revision+1 WHERE account_id=?1",
        [&ids[1]],
    )
    .unwrap();
    db.execute(
        "UPDATE accounts SET plan_at=plan_at+1 WHERE id=?1",
        [&ids[2]],
    )
    .unwrap();
    db.execute(
        "UPDATE accounts SET session='replaced' WHERE id=?1",
        [&ids[3]],
    )
    .unwrap();
    ensure_row(&db, &ids[16]).unwrap();
    let inputs = jobs
        .iter()
        .enumerate()
        .map(|(i, j)| {
            let v = match i {
                6 => Lookup {
                    plan: Some("PRO"),
                    expiry: Err(Failure::Connection),
                },
                7 => Ok(None).into(),
                _ => lookup(at),
            };
            (j, v)
        })
        .collect::<Vec<_>>();
    let results = finish_batch(&path, &inputs, at, &[], &CountsCache::default(), |id| {
        if id == ids[4] {
            Err("blocked".into())
        } else {
            Ok(())
        }
    })
    .unwrap();
    for (i, id) in ids.iter().enumerate() {
        let expected = match i {
            0..=3 | 16 => Err(STALE.into()),
            4 => Err("blocked".into()),
            7 | 17 => Ok(Change::Account),
            _ => Ok(Change::Plan),
        };
        assert_eq!(results[i], expected, "#{i}");
        let (plan,automatic,attempted,retry):(String,u64,u64,u64)=db.query_row(
            "SELECT plan,automatic_at,attempted_at,retry_from FROM accounts JOIN subscriptions ON accounts.id=account_id WHERE id=?",
            [id],|r| Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?))).unwrap();
        assert_eq!(
            plan,
            if expected.is_ok() && i != 7 {
                "PRO"
            } else {
                "PLUS"
            }
        );
        assert_eq!(
            automatic,
            if i % 2 == 0 && (8..16).contains(&i) {
                at
            } else {
                0
            }
        );
        assert_eq!(attempted, if expected.is_ok() { at } else { 0 });
        assert_eq!(retry, if i == 6 { at } else { 0 });
    }
}

#[test]
fn adaptive_sql_same_second_reuses_one_check_for_the_unchanged_group() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("same.db");
    let ids = accounts(&path, 12);
    let at = now() + 2;
    let db = Connection::open(&path).unwrap();
    let input = || {
        ids.iter()
            .map(|id| read_job(&path, id, false, at).unwrap().unwrap())
            .collect::<Vec<_>>()
    };
    let save = |jobs: &[Job]| {
        let rows = jobs.iter().map(|j| (j, lookup(at))).collect::<Vec<_>>();
        finish_batch(&path, &rows, at, &[], &CountsCache::default(), |_| Ok(())).unwrap()
    };
    assert!(save(&input()).iter().all(Result::is_ok));
    let jobs = input();
    db.execute(
        "UPDATE accounts SET revision=revision+1 WHERE id=?",
        [&ids[3]],
    )
    .unwrap();
    let meter = BatchMeter::begin();
    let result = save(&jobs);
    let totals = meter.totals();
    assert_eq!(result[3], Err(STALE.into()));
    assert_eq!(result.iter().filter(|v| v.is_ok()).count(), 11);
    assert_eq!(
        (totals.writes, totals.savepoints, totals.commits),
        (1, 1, 1)
    );
    drop(meter);
    for id in ids {
        assert_eq!(Stored::get(&db, &id).unwrap().unwrap().revision, 1);
    }
}

#[test]
fn adaptive_sql_batch_fallback_for_large_values_keeps_one_outer_commit() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("limits.db");
    let ids = accounts(&path, 18);
    let db = Connection::open(&path).unwrap();
    init(&db).unwrap();
    // 大值仅用于模拟待核对的密文，在小组之间切分 SQL 时仍须保持输入顺序。
    db.execute(
        "UPDATE accounts SET session=?1 WHERE id=?2",
        params!["x".repeat(300 * 1024), &ids[8]],
    )
    .unwrap();
    let at = now() + 2;
    let jobs = ids
        .iter()
        .map(|id| read_job(&path, id, false, at).unwrap().unwrap())
        .collect::<Vec<_>>();
    let rows = jobs.iter().map(|j| (j, lookup(at))).collect::<Vec<_>>();
    let meter = BatchMeter::begin();
    let result = finish_batch(&path, &rows, at, &[], &CountsCache::default(), |_| Ok(())).unwrap();
    assert!(result.iter().all(Result::is_ok));
    let totals = meter.totals();
    assert_eq!((totals.writes, totals.commits), (6, 1));
}

#[test]
fn adaptive_sql_automatic_only_verifies_both_versions_before_publishing() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("automatic.db");
    let ids = accounts(&path, 24);
    let db = Connection::open(&path).unwrap();
    let at = now() + 2;
    for id in &ids {
        set_schedule_at(&path, id, Schedule::Follow, at).unwrap();
    }
    let jobs = ids
        .iter()
        .map(|id| read_job(&path, id, true, at).unwrap().unwrap())
        .collect::<Vec<_>>();
    let rows = jobs.iter().map(|j| (j, lookup(at))).collect::<Vec<_>>();
    // 在当前批次所有账号都得到了套餐的情况下，分别覆盖授权、套餐与订阅版本冲突。
    db.execute(
        "UPDATE accounts SET revision=revision+1 WHERE id=?",
        [&ids[1]],
    )
    .unwrap();
    db.execute(
        "UPDATE accounts SET plan_source='other' WHERE id=?",
        [&ids[2]],
    )
    .unwrap();
    db.execute(
        "UPDATE subscriptions SET revision=revision+1 WHERE account_id=?",
        [&ids[10]],
    )
    .unwrap();
    // 第一组仅账号版本过期，第二组仅订阅版本过期，第三组两张表都能一次命中。
    let mut result = Vec::new();
    for (i, input) in rows.chunks(8).enumerate() {
        let meter = BatchMeter::begin();
        result.extend(
            finish_batch(&path, input, at, &[], &CountsCache::default(), |_| Ok(())).unwrap(),
        );
        let totals = meter.totals();
        assert_eq!(totals.commits, 1);
        if i == 2 {
            assert_eq!((totals.writes, totals.savepoints), (2, 1));
        }
    }
    for (i, id) in ids.iter().enumerate() {
        let stale = matches!(i, 1 | 2 | 10);
        assert_eq!(
            result[i],
            if stale {
                Err(STALE.into())
            } else {
                Ok(Change::Plan)
            }
        );
        let (plan, confirmed): (String, u64) = db
            .query_row(
                "SELECT plan,confirmed_at FROM accounts
             JOIN subscriptions ON accounts.id=account_id WHERE id=?",
                [id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(plan, if stale { "PLUS" } else { "PRO" });
        assert_eq!(confirmed, if stale { 0 } else { at });
    }
}

#[test]
fn adaptive_sql_isolates_out_of_range_values_before_binding_the_group() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("values.db");
    let ids = accounts(&path, 10);
    let at = now() + 2;
    let jobs = ids
        .iter()
        .map(|id| read_job(&path, id, false, at).unwrap().unwrap())
        .collect::<Vec<_>>();
    let mut rows = jobs.iter().map(|j| (j, lookup(at))).collect::<Vec<_>>();
    rows[1].1.expiry = Ok(Some(u64::MAX));
    let result = finish_batch(&path, &rows, at, &[], &CountsCache::default(), |_| Ok(())).unwrap();
    assert!(result[1].is_err());
    assert_eq!(result.iter().filter(|v| v.is_ok()).count(), 9);
}

#[test]
fn adaptive_sql_failure_rolls_back_both_tables_without_losing_other_results() {
    verify_rollback(10, 2);
}

#[test]
fn ready_results_rollback_in_second_sql_group_covers_the_first_group() {
    verify_rollback(WRITE_GROUP + 8, WRITE_GROUP + 2);
}

fn verify_rollback(count: usize, rejected: usize) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("rollback.db");
    let ids = accounts(&path, count);
    let at = now() + 2;
    let db = Connection::open(&path).unwrap();
    init(&db).unwrap();
    let jobs = ids
        .iter()
        .map(|id| read_job(&path, id, false, at).unwrap().unwrap())
        .collect::<Vec<_>>();
    let rows = jobs.iter().map(|j| (j, lookup(at))).collect::<Vec<_>>();
    for action in ["ROLLBACK", "ABORT"] {
        db.execute_batch(&format!(
            "DROP TRIGGER IF EXISTS reject_change;
         CREATE TRIGGER reject_change BEFORE UPDATE OF plan ON accounts
         WHEN NEW.email='batch-{rejected}@example.test' BEGIN SELECT RAISE({action},'test'); END;"
        ))
        .unwrap();
        let meter = BatchMeter::begin();
        let result = finish_batch(&path, &rows, at, &[], &CountsCache::default(), |_| Ok(()));
        let commits = meter.totals().commits;
        drop(meter);
        if action == "ROLLBACK" {
            assert!(result.is_err());
            assert_eq!(commits, 0);
        } else {
            let saved = result.unwrap();
            assert_eq!(commits, 1);
            assert!(saved[rejected].is_err());
            assert_eq!(saved.iter().filter(|r| r.is_ok()).count(), count - 1);
        }
        for (i, id) in ids.iter().enumerate() {
            let changed = action == "ABORT" && i != rejected;
            assert_eq!(Stored::get(&db, id).unwrap().is_some(), changed);
            let plan: String = db
                .query_row("SELECT plan FROM accounts WHERE id=?", [id], |r| r.get(0))
                .unwrap();
            assert_eq!(plan, if changed { "PRO" } else { "PLUS" });
        }
    }
}
