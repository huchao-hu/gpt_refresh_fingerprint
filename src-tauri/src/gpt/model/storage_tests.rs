//! 只使用临时目录、虚构邮箱与本地 SQLite。所有检索均走页面实际使用的接口。
use super::{Database, PageQuery, R};
use rusqlite::Connection;
use serde_json::{json, Value};
use std::{fs, path::Path};

fn save(path: &Path, data: Value) -> R<Value> {
    Database::save_form(path, serde_json::from_value(data).unwrap())
}

fn page(path: &Path, args: Value) -> Value {
    let req: PageQuery = serde_json::from_value(args).unwrap();
    json!(Database::page(path, req, false).unwrap())
}

fn seed(path: &Path, count: usize) {
    for i in 0..count {
        save(
            path,
            json!({"email":format!("local-{i}@example.test"),"note":format!("专业组 工作 {i}")}),
        )
        .unwrap();
    }
}

#[test]
fn report_page_rejects_mixed_or_unbounded_queries_and_keeps_missing_slots_empty() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("report.sqlite3");
    seed(&path, 3);
    let original = page(&path, json!({}));
    let a = &original["accounts"][2]["id"];
    let b = &original["accounts"][0]["id"];
    let filtered = page(&path, json!({"reportIds":[a,"missing",b]}));
    assert_eq!(filtered["matched"], 2);
    assert_eq!(filtered["total"], 3);
    assert_eq!(filtered["accounts"][0], original["accounts"][2]);
    assert_eq!(filtered["accounts"][1], original["accounts"][0]);
    let too_many: Vec<_> = (0..21).map(|i| i.to_string()).collect();
    for request in [
        json!({"reportIds":[]}),
        json!({"reportIds":[""]}),
        json!({"reportIds":["x".repeat(129)]}),
        json!({"reportIds":[a,a]}),
        json!({"reportIds":too_many}),
        json!({"reportIds":[a],"query":"other"}),
        json!({"reportIds":[a],"page":2}),
        json!({"reportIds":[a],"filter":"pending"}),
        json!({"reportIds":[a],"locate":b}),
    ] {
        let query: PageQuery = serde_json::from_value(request).unwrap();
        assert!(Database::page(&path, query, false).is_err());
    }
}

#[test]
fn report_page_observes_local_isolation_and_read_only_mode() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("report.sqlite3");
    seed(&path, 3);
    let original = page(&path, json!({}));
    let good = &original["accounts"][0];
    let bad = &original["accounts"][2];
    let store = super::Restrictions::default();
    store.isolate(bad["id"].as_str().unwrap());
    let query = serde_json::from_value(json!({
        "reportIds":[bad["id"],good["id"]], "query":"", "filter":null, "page":1
    }))
    .unwrap();
    let listed = json!(store.page(&path, query, true).unwrap());
    assert_eq!(listed["readOnly"], true);
    assert_eq!(listed["matched"], 2);
    assert_eq!(listed["damaged"], 1);
    assert_eq!(listed["accounts"][0]["damaged"], true);
    assert!(listed["accounts"][0].get("id").is_none());
    assert_eq!(&listed["accounts"][1], good);
}

#[cfg(windows)]
#[test]
fn copy_only_the_selected_saved_value_in_each_status() {
    use super::{CopySlot, Kind, OfficialRejection, Restrictions, Session};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("accounts.sqlite3");
    let saved = save(
        &path,
        json!({
            "email":"copy@example.test", "password":" 样例🔑 ", "mfa":" sample-key "
        }),
    )
    .unwrap();
    let id = saved["id"].as_str().unwrap();
    let slot = CopySlot::default();
    let restrictions = Restrictions::default();
    for status in ["pending", "available", "retired", "officialDisabled"] {
        Database::change(&path, Some(id), |db| {
            let a = db.get(id)?;
            match status {
                "available" => {
                    let mut s = Session::default();
                    s.access.push_str("sample");
                    s.chat_cookie.push_str("local");
                    a.authorize(&s)?;
                    a.checked(Kind::Login, Ok(true), a.revision);
                }
                "retired" => a.set_retired(true)?,
                "officialDisabled" => a.reject_official(OfficialRejection::Deleted, 73),
                _ => {}
            }
            Ok(())
        })
        .unwrap();
        let before = page(&path, json!({}));
        assert_eq!(before["accounts"][0]["status"], status);
        for (field, expected) in [("password", " 样例🔑 "), ("mfa", "sample-key")] {
            let ticket = slot
                .prepare(&path, &restrictions, id.into(), field.into())
                .unwrap();
            let mut copied = None;
            slot.finish(&restrictions, &ticket, true, |text| {
                copied = Some(text.to_owned());
                Ok(())
            })
            .unwrap();
            assert_eq!(copied.as_deref(), Some(expected));
            assert!(slot
                .finish(&restrictions, &ticket, true, |_| panic!("重复写入"))
                .is_err());
            if matches!(status, "retired" | "officialDisabled") {
                assert!(Database::reveal(&path, id, field).is_err());
            }
        }
        assert_eq!(page(&path, json!({})), before);
    }
}

#[cfg(windows)]
#[test]
fn missing_damaged_cancelled_or_isolated_copy_never_writes() {
    use super::{CopySlot, Restrictions};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("accounts.sqlite3");
    let saved = save(
        &path,
        json!({"email":"local@example.test","password":"test"}),
    )
    .unwrap();
    let id = saved["id"].as_str().unwrap();
    let slot = CopySlot::default();
    let restrictions = Restrictions::default();
    let prepare = |field: &str| slot.prepare(&path, &restrictions, id.into(), field.into());
    let finish =
        |ticket: &str, commit| slot.finish(&restrictions, ticket, commit, |_| panic!("意外写入"));
    assert!(prepare("mfa").is_err());
    let ticket = prepare("password").unwrap();
    finish(&ticket, false).unwrap();
    assert!(finish(&ticket, true).is_err());
    Connection::open(&path)
        .unwrap()
        .execute("UPDATE accounts SET mfa='AAAA'", [])
        .unwrap();
    assert!(finish(&prepare("mfa").unwrap(), true).is_err());
    let ticket = prepare("password").unwrap();
    restrictions.isolate(id);
    assert!(finish(&ticket, true).is_err());
    assert!(prepare("password").is_err());
}

#[test]
fn official_login_rejection_preserves_secrets_and_checked_values() {
    use super::{Kind, OfficialRejection};
    for reason in [OfficialRejection::Deleted, OfficialRejection::Deactivated] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("accounts.sqlite3");
        let saved = save(&path, json!({"email":"local@example.test","note":"原备注"})).unwrap();
        let id = saved["id"].as_str().unwrap();
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch(
            "UPDATE accounts SET password='AAAA',mfa='BBBB',login_at=11,plan='PLUS',plan_at=12,
                token_value=1,token_checked_at=13,trial_value=1,trial_checked_at=14;
             CREATE TRIGGER guard_preserved BEFORE UPDATE OF password,mfa,session,note,login_at,
                expires_at,renewable,refreshed_at,plan,plan_at,plan_source,plan_error,
                token_value,token_checked_at,trial_value,trial_checked_at ON accounts
             BEGIN SELECT RAISE(ABORT,'confirmed account data touched'); END;",
        )
        .unwrap();
        let previous = page(&path, json!({}))["accounts"][0].clone();
        let task = Database::begin_task(&path, id, Kind::Login, |_| Ok(()))
            .unwrap()
            .unwrap();
        task.pending
            .finish(&path, |a| {
                a.reject_official(reason, 73);
                Ok(())
            })
            .unwrap();
        let value = page(&path, json!({"filter":"officialDisabled"}));
        assert_eq!(value["matched"], 1);
        assert_eq!(value["damaged"], 0);
        let mut expected = previous;
        expected["status"] = json!("officialDisabled");
        expected["officialReason"] = json!(reason.code());
        expected["officialAt"] = json!(73);
        expected["loginAttemptedAt"] = json!(73);
        assert_eq!(value["accounts"][0], expected);
    }
}

#[test]
fn official_login_rejection_cannot_overwrite_a_changed_account_or_failed_commit() {
    use super::{Kind, OfficialRejection};
    for changed in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("accounts.sqlite3");
        let saved = save(&path, json!({"email":"local@example.test"})).unwrap();
        let id = saved["id"].as_str().unwrap();
        let task = Database::begin_task(&path, id, Kind::Login, |_| Ok(()))
            .unwrap()
            .unwrap();
        if changed {
            Database::change(&path, Some(id), |db| db.get(id)?.set_retired(true)).unwrap();
        } else {
            Connection::open(&path)
                .unwrap()
                .execute_batch(
                    "CREATE TRIGGER simulated_failure BEFORE UPDATE OF status ON accounts
                 BEGIN SELECT RAISE(ABORT,'simulated write failure'); END;",
                )
                .unwrap();
        }
        let before = page(&path, json!({}));
        assert!(task
            .pending
            .finish(&path, |a| {
                a.reject_official(OfficialRejection::Deleted, 73);
                Ok(())
            })
            .is_err());
        assert_eq!(page(&path, json!({})), before);
    }
}

#[test]
fn non_current_schema_is_rejected_without_reading_or_rewriting_records() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("accounts.sqlite3");
    seed(&path, 1);
    for version in [1, 2, 999] {
        Connection::open(&path)
            .unwrap()
            .pragma_update(None, "user_version", version)
            .unwrap();
        let bytes = fs::read(&path).unwrap();
        for read_only in [true, false] {
            assert!(Database::page(&path, PageQuery::default(), read_only).is_err());
        }
        assert!(Database::contains(&path, "local-0@example.test").is_err());
        assert!(Database::verify(&path).is_err());
        assert!(save(&path, json!({"email":"extra@example.test"})).is_err());
        assert_eq!(fs::read(&path).unwrap(), bytes);
    }
}

#[test]
fn official_reasons_are_never_inferred_from_login_error_text() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("accounts.sqlite3");
    seed(&path, 1);
    let db = Connection::open(&path).unwrap();
    db.execute_batch("UPDATE accounts SET status='officialDisabled',login_error='官方已删除账号'")
        .unwrap();
    let list = page(&path, json!({}));
    let account = &list["accounts"][0];
    assert!(account["officialReason"].is_null());
    assert_eq!(account["loginError"], "官方已删除账号");
    let id = account["id"].as_str().unwrap();
    drop(
        Database::begin_task(&path, id, super::Kind::Login, |_| Ok(()))
            .unwrap()
            .unwrap(),
    );
    assert!(page(&path, json!({}))["accounts"][0]["officialReason"].is_null());
}

#[test]
fn task_and_page_agree_on_all_failure_and_plan_text_columns() {
    use super::{Kind, SkipReason};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("test.sqlite3");
    seed(&path, 1);
    let conn = Connection::open(&path).unwrap();
    let id = page(&path, json!({}))["accounts"][0]["id"]
        .as_str()
        .unwrap()
        .to_string();
    for column in [
        "plan",
        "plan_source",
        "plan_error",
        "token_error",
        "login_error",
        "trial_error",
        "official_reason",
    ] {
        conn.execute_batch(&format!("UPDATE accounts SET {column}=CAST(x'ff' AS TEXT)"))
            .unwrap();
        assert_eq!(page(&path, json!({}))["damaged"], 1);
        assert_eq!(
            Database::selection(&path, std::slice::from_ref(&id), Kind::Token).unwrap(),
            [Some(SkipReason::Damaged)],
            "{column}"
        );
        assert!(matches!(
            Database::begin_task(&path, &id, Kind::Login, |_| Ok(())).unwrap(),
            Err(SkipReason::Damaged)
        ));
        conn.execute_batch(&format!("UPDATE accounts SET {column}=''"))
            .unwrap();
    }
}

#[test]
fn invalid_text_in_failure_metadata_is_local_to_the_affected_row() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("broken_issue.sqlite3");
    seed(&path, 3);
    let original = page(&path, json!({}));
    let conn = Connection::open(&path).unwrap();
    conn.execute_batch("UPDATE accounts SET trial_error=CAST(x'ff' AS TEXT) WHERE seq=2;
        UPDATE accounts SET status='officialDisabled',official_reason=CAST(x'ff' AS TEXT) WHERE seq=3;").unwrap();
    let list = page(&path, json!({}));
    assert_eq!(list["damaged"], 2);
    for row in [0, 1] {
        assert_eq!(list["accounts"][row]["damaged"], true);
        assert!(list["accounts"][row]["id"].is_null());
        let id = original["accounts"][row]["id"].as_str().unwrap();
        for kind in [super::Kind::Login, super::Kind::Token, super::Kind::Trial] {
            assert!(matches!(
                Database::begin_task(&path, id, kind, |_| Ok(())).unwrap(),
                Err(super::SkipReason::Damaged)
            ));
        }
        #[cfg(windows)]
        assert!(Database::repair_login(&path, id, "test".into(), "test".into()).is_err());
    }
    assert_eq!(list["accounts"][2]["email"], "local-0@example.test");
}

#[test]
fn unreadable_optional_times_never_hide_other_accounts_or_invent_dates() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("times.sqlite3");
    seed(&path, 2);
    let conn = Connection::open(&path).unwrap();
    conn.execute_batch(
        "UPDATE accounts SET status='officialDisabled', official_reason='account_deleted',
        official_at=-1, login_attempted_at=9223372036854775807 WHERE seq=2;",
    )
    .unwrap();
    let list = page(&path, json!({}));
    assert_eq!(list["accounts"][0]["officialReason"], "account_deleted");
    assert!(list["accounts"][0]["officialAt"].is_null());
    assert!(list["accounts"][0]["loginAttemptedAt"].is_null());
    assert_eq!(list["accounts"][1]["email"], "local-0@example.test");
}

#[test]
fn incomplete_page_projection_cannot_look_like_a_healthy_account() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("accounts.sqlite3");
    seed(&path, 1);
    let db = Connection::open(&path).unwrap();
    let sql: String = db
        .query_row(
            "SELECT sql FROM sqlite_schema WHERE name='account_list'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    db.execute_batch("DROP VIEW account_list").unwrap();
    db.execute_batch(&sql.replace("official_at,", "")).unwrap();
    assert!(Database::page(&path, PageQuery::default(), false).is_err());
}

#[test]
fn page_reserves_only_the_visible_rows() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("accounts.sqlite3");
    seed(&path, 1);
    let conn = Connection::open(&path).unwrap();
    conn.execute_batch(
        "WITH RECURSIVE xs(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM xs WHERE x<20)
        INSERT INTO accounts(id,email,note_key) SELECT x,x||'@example.test','' FROM xs",
    )
    .unwrap();
    for (page, visible) in [(1, 20), (2, 1)] {
        let result = Database::page(
            &path,
            PageQuery {
                page,
                ..Default::default()
            },
            false,
        )
        .unwrap();
        assert_eq!(result.accounts.len(), visible);
        assert_eq!(result.accounts.capacity(), visible);
    }
}

#[test]
fn searched_pages_refresh_counts_after_edits_and_pending_restrictions() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("accounts.sqlite3");
    let store = super::Restrictions::default();
    page(&path, json!({}));
    let db = Connection::open(&path).unwrap();
    db.execute_batch(
        "WITH RECURSIVE rows(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM rows WHERE i<41)
         INSERT INTO accounts(id,email,note_key,note)
         SELECT i,i||'@example.test','office','Office' FROM rows",
    )
    .unwrap();
    let list = |number, filter: Option<&str>, recheck| {
        let req = serde_json::from_value(
            json!({"query":" Office ","filter":filter,"page":number,"recheck":recheck}),
        )
        .unwrap();
        json!(store.page(&path, req, false).unwrap())
    };
    assert_eq!(list(1, None, false)["matched"], 41);
    assert_eq!(list(2, None, false)["accounts"][0]["id"], "21");
    db.execute_batch("UPDATE accounts SET note_key='sample', note='Sample' WHERE id='41'")
        .unwrap();
    let tail = list(3, None, false);
    assert_eq!(tail["matched"], 40);
    assert_eq!(tail["page"], 2);
    assert_eq!(tail["accounts"][0]["id"], "20");
    assert_eq!(list(1, Some("pending"), false)["matched"], 40);
    db.execute_batch("UPDATE accounts SET status='retired' WHERE id='36'")
        .unwrap();
    assert_eq!(list(2, Some("pending"), false)["matched"], 39);
    store.isolate("37");
    assert_eq!(list(2, Some("pending"), false)["matched"], 38);
    assert_eq!(list(1, Some("pending"), true)["matched"], 39);
}

#[test]
fn stable_pages_and_one_row_refill() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("gpt-accounts.sqlite3");
    let mut previous = 0;
    for count in [0_usize, 1, 19, 20, 21, 41] {
        for i in previous..count {
            save(
                &path,
                json!({"email":format!("local-{i}@example.test"),"note":"工作"}),
            )
            .unwrap();
        }
        previous = count;
        let pages = count.div_ceil(20).max(1);
        let mut seen = vec![];
        for n in 1..=pages {
            let value = page(&path, json!({"query":" 工作 ","page":n}));
            assert_eq!(value["page"], n);
            assert_eq!(value["pages"], pages);
            assert_eq!(value["total"], count);
            assert_eq!(value["matched"], count);
            let rows = value["accounts"].as_array().unwrap();
            assert_eq!(rows.len(), (count - seen.len()).min(20));
            seen.extend(rows.iter().map(|r| r["email"].as_str().unwrap().to_owned()));
        }
        assert_eq!(
            seen,
            (0..count)
                .rev()
                .map(|i| format!("local-{i}@example.test"))
                .collect::<Vec<_>>()
        );
        assert_eq!(page(&path, json!({"page":9999}))["page"], pages);
    }
    let last = page(&path, json!({"page":3}))["accounts"][0].clone();
    let locate = json!({"locate":last["id"]});
    assert_eq!(page(&path, locate)["page"], 3);
    save(
        &path,
        json!({"id":last["id"],"email":last["email"],"note":"备用"}),
    )
    .unwrap();
    let result = page(&path, json!({"page":3,"query":"工作"}));
    assert_eq!(result["matched"], 40);
    assert_eq!(result["page"], 2);
    assert_eq!(result["accounts"].as_array().unwrap().len(), 20);
    assert_eq!(
        page(&path, json!({"page":3}))["accounts"][0]["id"],
        last["id"]
    );
    let first = page(&path, json!({}))["accounts"][0].clone();
    save(
        &path,
        json!({"id":first["id"],"email":first["email"],"note":"备用"}),
    )
    .unwrap();
    assert_eq!(
        page(&path, json!({"query":"工作"}))["accounts"][19]["email"],
        "local-20@example.test"
    );
}

#[test]
fn local_actions_project_only_the_requested_secret_and_keep_presence_flags() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("local.sqlite3");
    let id = save(
        &path,
        json!({"email":"display@example.test","password":"test-password","mfa":"test-secret"}),
    )
    .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let db = Connection::open(&path).unwrap();
    for field in ["", "password", "mfa"] {
        let (a, has_password, has_mfa) = Database::local_action(&db, &id, field, false).unwrap();
        assert!(has_password && has_mfa);
        assert_eq!(!a.password.is_empty(), field == "password");
        assert_eq!(!a.mfa.is_empty(), field == "mfa");
    }
    assert_eq!(Database::reveal(&path, &id, "mfa").unwrap(), "test-secret");
    assert_eq!(
        Database::reveal(&path, &id, "password").unwrap(),
        "test-password"
    );
    let retired = Database::retire(&path, &id, true).unwrap();
    assert_eq!(retired, page(&path, json!({}))["accounts"][0]);
    assert_eq!(retired["hasPassword"], true);
    assert_eq!(retired["hasMfa"], true);
    assert!(Database::reveal(&path, &id, "password").is_err());
    let id = save(
        &path,
        json!({"email":"corrupt@example.test","password":"test"}),
    )
    .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    db.execute_batch("UPDATE accounts SET session='AAAA' WHERE seq=2")
        .unwrap();
    assert!(Database::reveal(&path, &id, "password").is_err());
    assert!(Database::retire(&path, &id, true).is_err());
}

#[test]
fn search_keeps_exact_counts_and_order_at_the_single_page_boundary() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("boundary.sqlite3");
    let _ = page(&path, json!({}));
    let db = Connection::open(&path).unwrap();
    db.execute_batch(
        "WITH RECURSIVE x(n) AS (VALUES(1) UNION ALL SELECT n+1 FROM x WHERE n<96)
        INSERT INTO accounts(id,email,note_key,status) SELECT n,n||'@example.test','',
        CASE WHEN n%2=0 THEN 'retired' ELSE 'pending' END FROM x;",
    )
    .unwrap();
    for count in [0usize, 1, 19, 20, 21, 40, 41] {
        db.execute(
            "UPDATE accounts SET note_key=CASE WHEN seq<=? THEN 'case %_' ELSE '' END",
            [count * 2],
        )
        .unwrap();
        for (filter, n) in [(json!(null), count * 2), (json!("retired"), count)] {
            for requested in [0, 1, 2, 1000] {
                let data = page(
                    &path,
                    json!({"query":"  CasE %_ ","filter":filter,"page":requested}),
                );
                let pages = n.div_ceil(20).max(1);
                let actual = (requested as usize).clamp(1, pages);
                assert_eq!(data["page"], actual);
                assert_eq!(data["matched"], n);
                assert_eq!(data["pages"], pages);
                let expected = (1..=n)
                    .rev()
                    .skip((actual - 1) * 20)
                    .take(20)
                    .map(|i| {
                        if filter.is_null() {
                            i.to_string()
                        } else {
                            (i * 2).to_string()
                        }
                    })
                    .collect::<Vec<_>>();
                assert_eq!(
                    data["accounts"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|a| a["id"].as_str().unwrap())
                        .collect::<Vec<_>>(),
                    expected
                );
            }
        }
    }
}

#[test]
fn literal_search_status_and_global_uniqueness() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("gpt-accounts.sqlite3");
    let saved = save(
        &path,
        json!({"email":"Case@Example.test","note":"Öko %_\\ 中文"}),
    )
    .unwrap();
    let id = saved["id"].as_str().unwrap();
    Database::change(&path, Some(id), |db| db.get(id)?.set_retired(true)).unwrap();
    seed(&path, 21);
    for term in [" CASE@examp ", " öKO ", "%", "_", "\\", "%_\\ 中文"] {
        let response = page(&path, json!({"query":term}));
        assert_eq!(response["matched"], 1, "{term}");
        assert_eq!(response["accounts"][0]["id"], id);
    }
    assert_eq!(
        page(&path, json!({"filter":"pending","query":"%"}))["matched"],
        0
    );
    assert_eq!(page(&path, json!({"filter":"retired"}))["matched"], 1);
    assert!(Database::contains(&path, " CASE@example.TEST ").unwrap());
    assert!(!Database::contains(&path, "other@example.test").unwrap());
    assert!(save(&path, json!({"email":"CASE@example.test"})).is_err());
    assert!(serde_json::from_value::<PageQuery>(json!({"filter":"unknown"})).is_err());
    assert!(serde_json::from_value::<PageQuery>(json!({"limit":100})).is_err());
}

#[test]
fn initialization_and_missing_or_unrecognized_store_are_distinct() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("gpt-accounts.sqlite3");
    let old = dir.path().join("gpt-accounts.v1.json");
    fs::write(&old, b"{broken").unwrap();
    let result = Database::page(&path, PageQuery::default(), true).unwrap();
    assert_eq!(json!(result)["readOnly"], true);
    assert!(!path.exists());
    assert_eq!(page(&path, json!({}))["total"], 0);
    assert_eq!(fs::read(&old).unwrap(), b"{broken");
    assert!(path.is_file());
    seed(&path, 1);
    Connection::open(&path)
        .unwrap()
        .pragma_update(None, "user_version", 999)
        .unwrap();
    let original = fs::read(&path).unwrap();
    assert!(save(&path, json!({"email":"other@example.test"})).is_err());
    assert_eq!(fs::read(&path).unwrap(), original);
    fs::remove_file(&path).unwrap();
    assert!(Database::page(&path, PageQuery::default(), false).is_err());
    assert!(save(&path, json!({"email":"other@example.test"})).is_err());
    assert!(!path.exists());
}

#[test]
fn store_file_checks_revalidate_the_marker_and_all_sidecars_on_each_open() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("gpt-accounts.sqlite3");
    seed(&path, 1);
    let marker = path.with_file_name(crate::data_location::GPT_MARKER);
    let original = fs::read(&path).unwrap();

    for suffix in ["-journal", "-wal", "-shm"] {
        let sidecar = dir.path().join(format!("gpt-accounts.sqlite3{suffix}"));
        fs::write(&sidecar, b"test").unwrap();
        assert!(Database::check_transfer(&path).is_err());
        if suffix != "-journal" {
            assert!(Database::page(&path, PageQuery::default(), false).is_err());
        }
        fs::remove_file(sidecar).unwrap();
        Database::check_transfer(&path).unwrap();
    }
    fs::remove_file(&marker).unwrap();
    fs::create_dir(&marker).unwrap();
    assert!(Database::page(&path, PageQuery::default(), false).is_err());
    fs::remove_dir(&marker).unwrap();
    Database::page(&path, PageQuery::default(), true).unwrap();
    assert!(!marker.exists());
    assert_eq!(page(&path, json!({}))["total"], 1);
    assert!(marker.is_file());
    assert_eq!(fs::read(&path).unwrap(), original);
}

#[test]
fn interrupted_or_failed_update_keeps_original_record() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("gpt-accounts.sqlite3");
    let saved=save(&path,json!({"email":"one@example.test","note":"原始","payment":"其他","method":"邮箱注册","sms":"否"})).unwrap();
    let id = saved["id"].as_str().unwrap();
    let fail = Database::change(&path, Some(id), |db| -> R<()> {
        db.get(id)?.info.note = "未提交".into();
        Err("中断".into())
    });
    assert!(fail.is_err());
    assert_eq!(page(&path, json!({}))["accounts"][0], saved);
    let conn = Connection::open(&path).unwrap();
    conn.execute_batch("CREATE TRIGGER simulated_full AFTER UPDATE ON accounts BEGIN SELECT RAISE(ABORT, 'simulated disk failure'); END;").unwrap();
    assert!(Database::change(&path, Some(id), |db| {
        db.get(id)?.info.note.clear();
        Ok(())
    })
    .is_err());
    assert_eq!(page(&path, json!({}))["accounts"][0], saved);
    // 触发器仍在。相同的摘要不应产生一次 UPDATE。
    Database::change(&path, Some(id), |db| Ok(db.get(id)?.view())).unwrap();
    conn.execute_batch("DROP TRIGGER simulated_full;").unwrap();
    Database::change(&path, Some(id), |db| {
        db.get(id)?.info.note.clear();
        Ok(())
    })
    .unwrap();
    let mut cleared = saved;
    cleared["note"] = json!("");
    assert_eq!(page(&path, json!({}))["accounts"][0], cleared);
}

#[test]
fn counts_are_transactional_and_match_data_after_state_changes() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("gpt-accounts.sqlite3");
    seed(&path, 61);
    let conn = Connection::open(&path).unwrap();
    let check = || {
        let mismatches:i64=conn.query_row(
            "SELECT count(*) FROM account_counts c WHERE n <> (SELECT count(*) FROM accounts a WHERE a.state=c.state)",
            [],|row|row.get(0)).unwrap();
        assert_eq!(mismatches, 0);
    };
    check();
    let key = page(&path, json!({}))["accounts"][0]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    Database::change(&path, Some(&key), |db| db.get(&key)?.set_retired(true)).unwrap();
    check();
    conn.execute("UPDATE accounts SET status='bad' WHERE seq=3", [])
        .unwrap();
    check();
    assert_eq!(page(&path, json!({"filter":"retired"}))["matched"], 1);
    assert_eq!(page(&path, json!({"filter":"pending"}))["matched"], 59);
    let result = page(&path, json!({"page":4}));
    assert_eq!(result["damaged"], 1);
    assert_eq!(result["accounts"][0]["email"], "local-0@example.test");
    conn.execute_batch("BEGIN; DELETE FROM accounts WHERE seq<42; ROLLBACK;")
        .unwrap();
    check();
    assert_eq!(page(&path, json!({}))["total"], 61);
    conn.execute("DELETE FROM accounts WHERE seq=3", [])
        .unwrap();
    check();
    assert_eq!(
        page(&path, json!({"page":3}))["accounts"][0]["email"],
        "local-20@example.test"
    );
    assert_eq!(
        page(&path, json!({"page":3}))["accounts"][19]["email"],
        "local-0@example.test"
    );
    Database::verify(&path).unwrap();
    conn.execute("UPDATE account_counts SET n=n+1 WHERE state='pending'", [])
        .unwrap();
    assert!(Database::verify(&path).is_err());
}

#[test]
fn display_projection_has_no_encrypted_columns_or_raw_payload() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("gpt-accounts.sqlite3");
    seed(&path, 1);
    let conn = Connection::open(&path).unwrap();
    let query = conn.prepare("SELECT * FROM account_list").unwrap();
    let names = query.column_names();
    for field in [
        "email",
        "note",
        "has_password",
        "has_mfa",
        "has_session",
        "state",
        "token_value",
        "trial_value",
    ] {
        assert!(names.contains(&field), "{field}");
    }
    for field in ["password", "mfa", "session", "revision", "info", "note_key"] {
        assert!(!names.contains(&field), "{field}");
    }
}

#[test]
fn editing_visible_fields_never_assigns_protected_columns() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("gpt-accounts.sqlite3");
    let saved = save(
        &path,
        json!({"email":"one@example.test","method":"邮箱注册","note":"编辑前"}),
    )
    .unwrap();
    let id = &saved["id"];
    let conn = Connection::open(&path).unwrap();
    conn.execute_batch("CREATE TRIGGER guard_private BEFORE UPDATE OF password,mfa,session,revision,token_value,trial_value,status,plan ON accounts
       BEGIN SELECT RAISE(ABORT,'protected column'); END;").unwrap();
    let edit = |form: Value| Database::save_form(&path, serde_json::from_value(form).unwrap());
    let result=edit(json!({"email":"One@Example.test","id":id,"method":"邮箱注册","sms":"否","payment":"其他","note":" 编辑后 "})).unwrap();
    assert_eq!(result["note"], "编辑后");
    assert_eq!(result["method"], "邮箱注册");
    assert_eq!(result["sms"], "否");
    assert_eq!(result["payment"], "其他");
    assert!(edit(json!({"email":"other@example.test","id":id,"note":"不允许"})).is_err());
    assert!(edit(json!({"email":"one@example.test","id":id,"note":"长".repeat(2001)})).is_err());
    assert!(edit(json!({"email":"one@example.test","id":"missing"})).is_err());
    assert_eq!(page(&path, json!({}))["accounts"][0], result);
}

#[test]
fn omitted_fields_survive_but_an_empty_string_clears_them() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("gpt-accounts.sqlite3");
    let saved=save(&path,json!({"email":"notes@example.test","method":"邮箱注册","note":"一次","payment":"其他","sms":"否"})).unwrap();
    let mut expected = saved.clone();
    expected["note"] = json!("二次");
    let note = save(
        &path,
        json!({"email":saved["email"],"id":saved["id"],"note":" 二次 "}),
    )
    .unwrap();
    assert_eq!(note, expected);
    expected["sms"] = json!("");
    save(
        &path,
        json!({"email":saved["email"],"id":saved["id"],"sms":""}),
    )
    .unwrap();
    assert_eq!(page(&path, json!({}))["accounts"][0], expected);
}

#[test]
fn full_disk_rolls_back_profile_and_search_index() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("gpt-accounts.sqlite3");
    let saved = save(
        &path,
        json!({"email":"disk@example.test","note":"保留原值"}),
    )
    .unwrap();
    let mut db = Connection::open(&path).unwrap();
    let pages: u32 = db.query_row("PRAGMA page_count", [], |r| r.get(0)).unwrap();
    db.pragma_update(None, "max_page_count", pages).unwrap();
    let data = serde_json::from_value(
        json!({"id":saved["id"],"email":saved["email"],"note":"长".repeat(2000)}),
    )
    .unwrap();
    let err = Database::save_details(&mut db, data).unwrap_err();
    assert!(err.contains("空间"), "{err}");
    drop(db);
    assert_eq!(page(&path, json!({"query":"原值"}))["accounts"][0], saved);
    assert_eq!(page(&path, json!({"query":"长"}))["matched"], 0);
    Database::verify(&path).unwrap();
}

#[test]
fn local_detail_is_scoped_to_one_healthy_record() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("gpt-accounts.sqlite3");
    assert!(Database::one(&path, "missing").is_err());
    assert!(!path.exists());
    let ok = save(&path, json!({"email":"one@example.test"})).unwrap();
    let broken = save(&path, json!({"email":"two@example.test"})).unwrap();
    let conn = Connection::open(&path).unwrap();
    conn.execute("UPDATE accounts SET status='unknown' WHERE seq=2", [])
        .unwrap();
    assert_eq!(
        Database::one(&path, ok["id"].as_str().unwrap())
            .unwrap()
            .view(),
        ok
    );
    assert!(Database::one(&path, broken["id"].as_str().unwrap()).is_err());
    assert!(Database::one(&path, "missing").is_err());
}

#[test]
fn unreadable_payment_alone_blocks_old_selections_and_login_repairs() {
    use super::{Kind, SkipReason};
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("accounts.sqlite3");
    seed(&path, 3);
    let id = page(&path, json!({}))["accounts"][1]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let conn = Connection::open(&path).unwrap();
    conn.execute_batch("UPDATE accounts SET payment=CAST(x'80' AS TEXT) WHERE seq=2;")
        .unwrap();
    let data = page(&path, json!({}));
    assert_eq!(data["damaged"], 1);
    assert!(data["accounts"][1]["payment"].is_null());
    assert_eq!(data["accounts"][1]["email"], "local-1@example.test");
    assert!(data["accounts"][1].get("id").is_none());
    assert!(data["accounts"][0]["id"].is_string() && data["accounts"][2]["id"].is_string());
    for kind in [Kind::Login, Kind::Token, Kind::Trial] {
        assert_eq!(
            Database::selection(&path, std::slice::from_ref(&id), kind).unwrap(),
            [Some(SkipReason::Damaged)]
        );
        assert!(matches!(
            Database::begin_task(&path, &id, kind, |_| Ok(())).unwrap(),
            Err(SkipReason::Damaged)
        ));
    }
    #[cfg(windows)]
    {
        conn.execute_batch("UPDATE accounts SET status='retired' WHERE seq=2;")
            .unwrap();
        let previous = fs::read(&path).unwrap();
        assert!(Database::repair_login(&path, &id, "test".into(), "test".into()).is_err());
        assert_eq!(fs::read(&path).unwrap(), previous);
    }
}

#[test]
fn isolated_rows_only_expose_verified_summary_fields() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("accounts.sqlite3");
    seed(&path, 3);
    let conn = Connection::open(&path).unwrap();
    conn.execute_batch(
        "UPDATE accounts SET status='broken', method='邮箱注册', sms='', payment=CAST(x'80' AS TEXT),
            plan='PLUS',plan_at=41,token_checked_at=42,token_value=1,trial_checked_at=43,trial_value=0,
            password='private!',mfa='private!',session='private!',login_error='private-error'
            WHERE seq=2;",
    ).unwrap();
    let data = page(&path, json!({}));
    let row = &data["accounts"][1];
    assert_eq!(row["email"], "local-1@example.test");
    assert_eq!(row["note"], "专业组 工作 1");
    assert_eq!(row["method"], "邮箱注册");
    assert_eq!(row["sms"], "");
    assert!(row["payment"].is_null());
    assert_eq!(row["plan"], "PLUS");
    assert_eq!(row["planAt"], 41);
    assert_eq!(row["token"], json!({"checkedAt":42,"value":true}));
    assert_eq!(row["trial"], json!({"checkedAt":43,"value":false}));
    assert_eq!(row["damaged"], true);
    assert_eq!(data["damaged"], 1);
    assert!(data["accounts"][0]["id"].is_string() && data["accounts"][2]["id"].is_string());
    for field in [
        "id",
        "status",
        "password",
        "mfa",
        "session",
        "hasPassword",
        "hasMfa",
        "hasSession",
        "revision",
    ] {
        assert!(row.get(field).is_none(), "{field}");
    }
    assert!(!row.to_string().contains("private"));
    conn.execute_batch(
        "UPDATE accounts SET email='broken', note=CAST(x'80' AS TEXT),
        plan='not-a-plan', plan_at=-1, token_value=3 WHERE seq=2;",
    )
    .unwrap();
    let next = page(&path, json!({}));
    let item = &next["accounts"][1];
    for field in ["email", "note", "plan", "planAt", "token"] {
        assert!(item[field].is_null(), "{field}");
    }
    assert_eq!(item["trial"], row["trial"]);
    assert_eq!(item["method"], row["method"]);
}
