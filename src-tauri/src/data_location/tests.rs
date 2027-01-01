use super::*;
use tempfile::{tempdir, TempDir};

#[path = "benchmark.rs"]
mod benchmark;

struct Fixture {
    tmp: TempDir,
    home: Home,
}
fn write(p: impl AsRef<Path>, v: &str) {
    fs::create_dir_all(p.as_ref().parent().unwrap()).unwrap();
    fs::write(p, v).unwrap()
}
fn sandbox_home(root: &Path) -> Home {
    let base = root.join("user").join(".codex");
    Home {
        fixed: root.join("local/app/storage"),
        legacy: Paths {
            mail: root.join("local/app/mail"),
            profiles: base.clone(),
            settings: root.join("roaming/app"),
            logs: base,
        },
    }
}
fn fixture() -> Fixture {
    let tmp = tempdir().unwrap();
    let home = sandbox_home(tmp.path());
    let base = &home.legacy.profiles;
    for file in [
        ".active_fingerprint_account",
        ".active_fingerprint_meta.json",
        "account_profiles/demo/profile_meta.json",
        "account_profiles/_retired/r1/installation_id",
        "account_profiles/_prev_history/installation_id",
        "account_profiles/demo/web_Codex/nested/blob",
        "fingerprint_guard.log",
        "fingerprint_guard.log.old",
        "config.toml",
        "user.txt",
        "account_profiles/demo/notes.txt",
    ] {
        write(base.join(file), "fixture")
    }
    write(
        home.legacy.settings.join("close-behavior.json"),
        r#""minimize""#,
    );
    write(
        home.legacy.mail.join("mail.before-v10-user.sqlite3"),
        "opaque",
    );
    write(
        home.legacy
            .mail
            .join(format!("mail.before-v10-{}.sqlite3", "a".repeat(64))),
        "backup",
    );
    Fixture { tmp, home }
}
impl Fixture {
    fn pick(&self) -> PathBuf {
        self.tmp.path().join("archive")
    }
    fn init(&self) {
        fs::create_dir_all(self.pick()).unwrap();
    }
    fn open(&self) -> Storage {
        Storage::open(self.home.clone(), true).unwrap()
    }
}
fn preview(s: &Storage, pick: PathBuf, sub: bool) -> Preview {
    let path = s.home.target(&pick, sub, s.root.as_ref()).unwrap();
    Preview {
        directory_id: directory_id(&pick).unwrap(),
        pick,
        sub,
        path,
        scan: scan(&s.paths, &s.stop).unwrap(),
        uploads: None,
        id: mail_core::id(),
    }
}
fn run(s: &Storage, pv: Preview, f: impl FnMut(&str, u64, u64)) -> R<()> {
    let mail = crate::mail::Runtime::default();
    mail.drain(Duration::from_secs(1), &s.stop)?;
    let bg = if pv.uploads.is_some() {
        json!({"selected":"test","skins":[{"id":"test","size":4,"type":"image/webp"}]})
    } else {
        Value::Null
    };
    let job = Job {
        storage: s,
        mail: &mail,
        preview: pv,
        values: json!({"cg_privacy":"1"}),
        background: bg,
        watcher: false,
        account_transition: None,
    };
    job.perform(f)
}
fn stage(f: &Fixture) -> PathBuf {
    let s = f.open();
    f.init();
    run(&s, preview(&s, f.pick(), false), |_, _, _| {}).unwrap();
    f.pick()
}
fn finish_web(s: &Storage) {
    let mut r = s.home.record().unwrap();
    assert!(r.legacy_cleanup);
    r.legacy_cleanup = false;
    s.home.save(&r).unwrap();
    for f in [LEGACY_PREFS, LEGACY_BG] {
        fs::remove_file(s.paths.settings.join(f)).unwrap();
    }
}
#[test]
fn card_order_preferences_survive_migration_and_only_unseen_switches_are_forwarded() {
    let event = AccountTransition {
        id: "0123456789abcdef0123456789abcdef:7".into(),
        previous: "acct_previous".into(),
        current: "acct_current".into(),
    };
    let mut preferences = json!({
        "cg_accounts_order_v1": r#"{"ids":["acct_previous","acct_current"]}"#,
        "cg_retired_order_v1": r#"["archive_A","archive_B"]"#,
        "cg_mail_master_order_v1": r#"["mail_B","mail_A"]"#,
        "cg_gpt_dismissed_v1": r#"[["token:a1",1700000000]]"#,
    });
    prefs::check_values(&preferences).unwrap();
    assert!(prefs::check_values(&json!({"cg_accounts_order_v1": ["a"]})).is_err());
    assert!(prefs::check_values(&json!({"cg_unrecognized":"value"})).is_err());
    assert!(prefs::decode_transition(json!({"id":"incomplete"})).is_none());
    for rollback in [false, true] {
        let f = fixture();
        let s = f.open();
        f.init();
        let mail = crate::mail::Runtime::default();
        mail.drain(Duration::from_secs(1), &s.stop).unwrap();
        Job {
            storage: &s,
            mail: &mail,
            preview: preview(&s, f.pick(), false),
            values: preferences.clone(),
            background: Value::Null,
            watcher: true,
            account_transition: Some(event.clone()),
        }
        .perform(|_, _, _| {})
        .unwrap();
        drop(s);
        if rollback {
            fs::remove_file(f.pick().join("logs/fingerprint_guard.log.old")).unwrap();
        }
        let activated = f.open();
        if rollback {
            assert!(activated.root().is_none());
        } else {
            assert_eq!(activated.take_account_transition(), Some(event.clone()));
            assert_eq!(
                load::<Value>(&activated.paths.settings.join(PREFS)).unwrap(),
                preferences
            );
        }
        assert!(activated.take_account_transition().is_none());
        drop(activated);
        assert!(f.open().take_account_transition().is_none());
    }
    preferences["cg_accounts_order_v1"] = Value::String(
        json!({"ids":["acct_current","acct_previous"],"transition":event.id}).to_string(),
    );
    assert!(prefs::pending_transition(&preferences, &event).is_none());
}

#[test]
#[cfg(windows)]
fn gpt_copy_is_single_use_and_separate_from_reveal() {
    use crate::gpt::test_request as request;
    let f = fixture();
    let state = sandbox_runtime(&f, f.open());
    let a = request(
        &state,
        json!({"action":"save","form":{
            "email":"copy@example.test","password":"fixture-password","mfa":"fixture-key"
        }}),
    )
    .unwrap();
    let id = &a["id"];
    let prepare = |field: &str| {
        request(
            &state,
            json!({"action":"prepareCopy","id":id,"field":field}),
        )
    };
    let discard = |ticket: &Value| {
        request(
            &state,
            json!({"action":"finishCopy","ticket":ticket,"commit":false}),
        )
    };
    for field in ["session", "email", "token", ""] {
        assert!(prepare(field).is_err());
    }
    state.singleton_conflict.store(true, Ordering::SeqCst);
    assert!(prepare("mfa").is_err());
    state.singleton_conflict.store(false, Ordering::SeqCst);
    let ticket = prepare("password").unwrap();
    state.storage.moving.store(true, Ordering::SeqCst);
    let finish = json!({"action":"finishCopy","ticket":ticket,"commit":true});
    assert_eq!(request(&state, finish).unwrap_err(), BUSY);
    state.storage.moving.store(false, Ordering::SeqCst);
    assert!(discard(&ticket).is_err());
    for retired in [false, true] {
        if retired {
            request(&state, json!({"action":"retire","id":id,"retired":true})).unwrap();
            assert!(request(&state, json!({"action":"reveal","id":id,"field":"mfa"})).is_err());
        }
        let first = prepare("password").unwrap();
        let next = prepare("mfa").unwrap();
        assert!(first.is_string() && next.is_string());
        assert!(!first.to_string().contains("fixture"));
        assert!(!next.to_string().contains("fixture"));
        assert_ne!(first, next);
        assert!(discard(&first).is_err());
        assert_eq!(discard(&next).unwrap(), Value::Null);
        assert!(discard(&next).is_err());
    }
}

#[test]
#[cfg(windows)]
fn gpt_accounts_survive_restart_and_only_the_primary_can_write() {
    use crate::gpt::test_request as gpt;
    let f = fixture();
    let state = sandbox_runtime(&f, f.open());
    let req = json!({"action":"save","form":{"email":"a@example.test","password":"fake-pass","mfa":"fake-secret"}});
    let first = gpt(&state, req.clone()).unwrap();
    let id = first["id"].as_str().unwrap();
    let next = gpt(
        &state,
        json!({"action":"save","form":{"email":"B@example.test"}}),
    )
    .unwrap();
    assert_eq!(first["status"], "pending");
    assert_eq!(first["hasMfa"], true);
    assert!(gpt(&state, req.clone()).is_err());
    assert!(gpt(
        &state,
        json!({"action":"save","form":{"id":id,"email":"a@example.test","status":"available"}})
    )
    .is_err());
    let batch = json!({"action":"run","taskId":1,"kind":"trial","ids":[id,next["id"]],"proxy":""});
    let report = gpt(&state, batch).unwrap();
    assert!(report["rows"]
        .as_array()
        .unwrap()
        .iter()
        .all(|row| row["outcome"] == "skip"));
    assert!(gpt(
        &state,
        json!({"action":"run","taskId":1,"kind":"token","ids":[id],"proxy":"invalid"})
    )
    .is_err());
    state.singleton_conflict.store(true, Ordering::SeqCst);
    let view = gpt(&state, json!({"action":"list"})).unwrap();
    assert_eq!(view["readOnly"], true);
    assert!(!view.to_string().contains("fake-"));
    let reveal = json!({"action":"reveal","id":id,"field":"mfa"});
    assert!(gpt(&state, reveal.clone()).is_err());
    assert!(gpt(&state, json!({"action":"retire","id":id,"retired":true})).is_err());
    drop(state);
    stage(&f);
    let state = sandbox_runtime(&f, f.open());
    assert!(state.storage.root().is_some());
    assert_eq!(gpt(&state, reveal).unwrap(), "fake-secret");
    let after = gpt(&state, json!({"action":"list"})).unwrap();
    assert_eq!(after["accounts"], view["accounts"]);
    state.storage.moving.store(true, Ordering::SeqCst);
    assert!(gpt(
        &state,
        json!({"action":"save","form":{"email":"more@example.test"}})
    )
    .is_err());
}

#[test]
fn gpt_manual_retirement_changes_only_status_and_revision() {
    use crate::gpt::test_request as request;
    let f = fixture();
    let state = sandbox_runtime(&f, f.open());
    let saved = request(
        &state,
        json!({"action":"save","form":{"email":"narrow@example.test","note":"保留"}}),
    )
    .unwrap();
    let id = &saved["id"];
    let conn = rusqlite::Connection::open(state.storage.paths.settings.join(GPT_ACCOUNTS)).unwrap();
    conn.execute_batch(
        "CREATE TRIGGER protected_fields BEFORE UPDATE OF password,mfa,session,
        note,note_key,login_error,plan,token_value,trial_value,official_reason ON accounts
        BEGIN SELECT RAISE(ABORT,'unrelated column written'); END;",
    )
    .unwrap();
    let retire = json!({"action":"retire","id":id,"retired":true});
    let result = request(&state, retire.clone()).unwrap();
    assert_eq!(result["status"], "retired");
    assert_eq!(result["note"], "保留");
    assert!(request(&state, retire).is_err());
    assert!(request(&state, json!({"action":"retire","id":id,"retired":false})).is_err());
    assert_eq!(
        conn.query_row("SELECT revision FROM accounts", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        1
    );
    let listed = request(&state, json!({"action":"list","filter":"retired"})).unwrap();
    assert_eq!(listed["accounts"][0], result);
}

#[test]
fn gpt_isolation_survives_new_reports_and_clears_only_after_local_verification() {
    use crate::gpt::test_request as request;
    let f = fixture();
    let path = f.home.legacy.settings.join(GPT_ACCOUNTS);
    let state = sandbox_runtime(&f, f.open());
    let add = |email: &str| {
        request(&state, json!({"action":"save","form":{"email":email}})).unwrap()["id"].clone()
    };
    let first = add("damaged@example.test");
    let other = add("healthy@example.test");
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute_batch(
        "UPDATE accounts SET status='available',session='AAAA',token_value=1 WHERE seq=1",
    )
    .unwrap();
    let run = |id: &Value| {
        request(
            &state,
            json!({"action":"run","taskId":5,"ids":[id],"kind":"token","proxy":""}),
        )
        .unwrap()
    };
    let before = std::fs::read(&path).unwrap();
    assert_eq!(run(&first)["rows"][0]["reason"], "isolated");
    assert_eq!(run(&other)["rows"][0]["outcome"], "skip");
    let list = request(&state, json!({"action":"list"})).unwrap();
    assert_eq!(list["damaged"], 1);
    assert!(list["accounts"][1]["id"].is_null());
    assert_eq!(list["accounts"][1]["email"], "damaged@example.test");
    for query in ["", "damaged"] {
        assert_eq!(
            request(
                &state,
                json!({"action":"list","query":query,"filter":"available"})
            )
            .unwrap()["matched"],
            0
        );
    }
    assert!(request(&state,json!({"action":"save","form":{"id":first,"email":"damaged@example.test","note":"unwanted"}})).is_err());
    assert_eq!(
        request(&state, json!({"action":"list","recheck":true})).unwrap()["damaged"],
        1
    );
    assert_eq!(std::fs::read(&path).unwrap(), before);
    conn.execute_batch(
        "UPDATE accounts SET status='pending',session='',token_value=NULL WHERE seq=1",
    )
    .unwrap();
    assert_eq!(
        request(&state, json!({"action":"list"})).unwrap()["damaged"],
        1
    );
    let verified = request(&state, json!({"action":"list","recheck":true})).unwrap();
    assert_eq!(verified["damaged"], 0);
    assert_eq!(verified["accounts"][1]["id"], first);
}

#[test]
fn gpt_cancellation_is_scoped_to_one_task_even_if_dispatch_is_delayed() {
    use crate::gpt::test_request as request;
    let f = fixture();
    let state = sandbox_runtime(&f, f.open());
    let id = request(
        &state,
        json!({"action":"save","form":{"email":"local@example.test"}}),
    )
    .unwrap()["id"]
        .clone();
    let run = |n: u64| {
        request(
            &state,
            json!({"action":"run","taskId":n,"kind":"token","ids":[id],"proxy":""}),
        )
        .unwrap()
    };
    request(&state, json!({"action":"cancel","taskId":10})).unwrap();
    let skipped = run(10);
    assert_eq!(skipped["cancelled"], true);
    assert_eq!(skipped["rows"].as_array().unwrap().len(), 0);
    request(&state, json!({"action":"cancel","taskId":10})).unwrap();
    assert_eq!(run(11)["cancelled"], false);
    assert!(request(&state, json!({"action":"cancel"})).is_err());
}

#[test]
fn gpt_task_preflight_does_not_load_unselected_records() {
    use crate::gpt::test_request as request;
    let f = fixture();
    let path = f.home.legacy.settings.join(GPT_ACCOUNTS);
    let state = sandbox_runtime(&f, f.open());
    let add = |email: &str| {
        request(&state, json!({"action":"save","form":{"email":email}})).unwrap()["id"].clone()
    };
    let first = add("first@example.test");
    let other = add("other@example.test");
    let last = add("last@example.test");
    // 这条备注只能由 SQLite 存储，读取为 Rust 字符串时会报错，可侦测误读。
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute(
        "UPDATE accounts SET note=CAST(x'80' AS TEXT) WHERE id=?1",
        [other.as_str().unwrap()],
    )
    .unwrap();
    drop(conn);

    // 测试资料没有密码和会话，所有分支都在本地结束。
    let run = |kind: &str, ids: Value| {
        request(
            &state,
            json!({"action":"run","taskId":1,"kind":kind,"ids":ids,"proxy":""}),
        )
    };
    let single = run("token", json!([first])).unwrap();
    assert_eq!(single["rows"][0]["outcome"], "skip");
    let batch = run("trial", json!([last, first])).unwrap();
    let rows = batch["rows"].as_array().unwrap();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0]["id"], last);
    assert_eq!(rows[1]["id"], first);
    assert!(rows.iter().all(|row| row["outcome"] == "skip"));
    let login = run("login", json!([last])).unwrap();
    assert_eq!(login["rows"][0]["text"], "请先保存登录密码");
    let mixed = run("trial", json!([first, other, last])).unwrap();
    assert_eq!(mixed["rows"][0]["outcome"], "skip");
    assert_eq!(mixed["rows"][1]["id"], other);
    assert_eq!(mixed["rows"][1]["outcome"], "skip");
    assert_eq!(mixed["rows"][1]["reason"], "isolated");
    assert_eq!(mixed["rows"][1]["text"], "账号资料异常，已隔离");
    assert_eq!(mixed["rows"][2]["outcome"], "skip");
    assert!(!mixed.to_string().contains("example.test"));
    let refreshed = request(&state, json!({"action":"list"})).unwrap();
    assert_eq!(refreshed["accounts"][0]["id"], last);
    assert_eq!(refreshed["accounts"][1]["damaged"], true);
    assert!(refreshed["accounts"][1].get("id").is_none());
    assert_eq!(refreshed["accounts"][2]["id"], first);
    assert!(run("token", json!([first, "missing"])).is_err());
    assert!(run("token", json!([first, first])).is_err());
    assert!(run("login", json!([first, last])).is_err());
    assert!(run("trial", json!([])).is_err());
}

#[test]
fn gpt_undecodable_session_is_local_and_no_skip_creates_a_write() {
    use crate::gpt::test_request as request;
    let f = fixture();
    let path = f.home.legacy.settings.join(GPT_ACCOUNTS);
    let state = sandbox_runtime(&f, f.open());
    let add = |email: &str| {
        request(&state, json!({"action":"save","form":{"email":email}})).unwrap()["id"].clone()
    };
    let first = add("before@example.test");
    let last = add("after@example.test");
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute("UPDATE accounts SET session='AQID' WHERE seq=1", [])
        .unwrap();
    conn.execute_batch(
        "CREATE TRIGGER prevent_writes BEFORE UPDATE ON accounts BEGIN SELECT RAISE(ABORT,'unexpected update'); END;",
    ).unwrap();
    let prior = fs::read(&path).unwrap();
    let result = request(
        &state,
        json!({"action":"run","taskId":1,"kind":"token","ids":[first,last],"proxy":""}),
    )
    .unwrap();
    assert_eq!(result["rows"][0]["outcome"], "skip");
    assert_eq!(result["rows"][0]["reason"], "isolated");
    assert_eq!(result["rows"][0]["text"], "账号资料异常，已隔离");
    assert_eq!(result["rows"][1]["outcome"], "skip");
    assert_eq!(fs::read(&path).unwrap(), prior);
    assert!(crate::gpt::verify_store(&path).is_err());
}

#[test]
fn gpt_damage_is_local_and_isolated_emails_remain_reserved() {
    use crate::gpt::test_request as request;
    let f = fixture();
    let path = f.home.legacy.settings.join(GPT_ACCOUNTS);
    let state = sandbox_runtime(&f, f.open());
    for n in 0..22 {
        request(
            &state,
            json!({"action":"save","form":{"email":format!("row-{n}@example.test")}}),
        )
        .unwrap();
    }
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute("UPDATE accounts SET status='bad' WHERE seq=1", [])
        .unwrap();
    conn.execute("UPDATE accounts SET mfa='!' WHERE seq=2", [])
        .unwrap();
    let first = request(&state, json!({"action":"list"})).unwrap();
    assert_eq!(first["total"], 22);
    assert_eq!(first["damaged"], 2);
    assert_eq!(first["accounts"].as_array().unwrap().len(), 20);
    let last = request(&state, json!({"action":"list","page":2})).unwrap();
    assert!(last["accounts"]
        .as_array()
        .unwrap()
        .iter()
        .all(|a| a["damaged"] == true && a.get("id").is_none()));
    assert!(
        request(
            &state,
            json!({"action":"contains","email":"Row-0@example.test"})
        )
        .unwrap()
            == true
    );
    assert!(request(
        &state,
        json!({"action":"save","form":{"email":"ROW-0@example.test"}})
    )
    .is_err());
    let normal = &first["accounts"][0];
    request(&state,json!({"action":"save","form":{"id":normal["id"],"email":normal["email"],"note":"仍能编辑"}})).unwrap();
    let result = request(
        &state,
        json!({"action":"list","query":"仍能","filter":"pending"}),
    )
    .unwrap();
    assert_eq!(result["matched"], 1);
    assert_eq!(result["accounts"][0]["note"], "仍能编辑");
    assert_eq!(
        conn.query_row("SELECT status FROM accounts WHERE seq=1", [], |r| r
            .get::<_, String>(0))
            .unwrap(),
        "bad"
    );
    assert!(crate::gpt::verify_store(&path).is_err());
}

#[test]
fn gpt_unknown_format_is_never_overwritten() {
    use crate::gpt::test_request as request;
    let f = fixture();
    let state = sandbox_runtime(&f, f.open());
    let file = f.home.legacy.settings.join(GPT_ACCOUNTS);
    for source in ["", "{", "unrelated", "SQLite format 3\0"] {
        write(&file, source);
        assert!(request(&state, json!({"action":"list"})).is_err());
        assert!(request(
            &state,
            json!({"action":"save","form":{"email":"safe@example.test"}})
        )
        .is_err());
        assert_eq!(fs::read(&file).unwrap(), source.as_bytes());
    }
    assert!(!file.with_file_name(GPT_MARKER).exists());
}

#[test]
fn gpt_journal_prevents_incomplete_transfer_and_lost_file_is_not_recreated() {
    use crate::gpt::test_request as request;
    let f = fixture();
    let state = sandbox_runtime(&f, f.open());
    let path = f.home.legacy.settings.join(GPT_ACCOUNTS);
    request(
        &state,
        json!({"action":"save","form":{"email":"demo@example.test"}}),
    )
    .unwrap();
    for suffix in ["-wal", "-shm", "-journal"] {
        let pending = path.with_file_name(format!("{GPT_ACCOUNTS}{suffix}"));
        write(&pending, "pending");
        assert!(visit_files(&f.home.legacy, &AtomicBool::new(false), |_| {}).is_err());
        fs::remove_file(pending).unwrap();
    }
    fs::remove_file(&path).unwrap();
    assert!(request(&state, json!({"action":"list"})).is_err());
    assert!(request(
        &state,
        json!({"action":"save","form":{"email":"second@example.test"}})
    )
    .is_err());
    assert!(!path.exists());
    assert!(crate::gpt::verify_store(&path).is_err());
}

#[test]
fn gpt_store_is_part_of_migration_and_recovery() {
    use crate::gpt::test_request as request;
    for damaged in ["", "corrupt", "missing", "marker"] {
        let f = fixture();
        let origin = f.home.legacy.settings.join(GPT_ACCOUNTS);
        let old = origin.with_file_name("gpt-accounts.v1.json");
        write(&old, "{broken");
        let state = sandbox_runtime(&f, f.open());
        assert_eq!(
            request(&state, json!({"action":"list"})).unwrap()["total"],
            0
        );
        let first = request(
            &state,
            json!({"action":"save","form":{"email":"test@example.test"}}),
        )
        .unwrap();
        request(&state,json!({"action":"save","form":{"email":first["email"],"id":first["id"],"note":"迁移前最后一次提交"}})).unwrap();
        drop(state);
        let bytes = fs::read(&origin).unwrap();
        let target = stage(&f).join("settings").join(GPT_ACCOUNTS);
        assert_eq!(fs::read(&target).unwrap(), bytes);
        assert!(target.with_file_name(GPT_MARKER).is_file());
        assert!(!target.with_file_name("gpt-accounts.v1.json").exists());
        match damaged {
            "corrupt" => write(&target, "{}"),
            "missing" => fs::remove_file(&target).unwrap(),
            "marker" => fs::remove_file(target.with_file_name(GPT_MARKER)).unwrap(),
            _ => {}
        }
        let active = f.open();
        assert_eq!(active.root().is_none(), !damaged.is_empty(), "{damaged}");
        assert_eq!(
            fs::read(active.paths.settings.join(GPT_ACCOUNTS)).unwrap(),
            bytes
        );
        let state = sandbox_runtime(&f, active);
        let list = request(&state, json!({"action":"list","page":1})).unwrap();
        assert_eq!(list["accounts"][0]["note"], "迁移前最后一次提交");
        assert_eq!(fs::read_to_string(&old).unwrap(), "{broken");
    }
}

#[cfg(windows)]
#[test]
fn gpt_logout_pending_survives_migration_and_read_only_open() {
    use crate::gpt::test_request as request;
    let f = fixture();
    let id = {
        let state = sandbox_runtime(&f, f.open());
        let storage = &state.storage;
        let guard = storage.begin_gpt_logout().unwrap();
        assert!(storage.session().gpt_logout);
        assert!(storage.begin_gpt_logout().is_err());
        // 退出保护期间仍可访问账号库，迁移与退出不能同时进入。
        let id = storage
            .with_gpt(|path| Ok(crate::gpt::seed_test_logout(path)))
            .unwrap();
        drop(guard);
        assert!(!storage.session().gpt_logout);
        storage.moving.store(true, Ordering::Release);
        assert!(storage.begin_gpt_logout().is_err());
        storage.moving.store(false, Ordering::Release);
        id
    };
    let moved = stage(&f).join("settings").join(GPT_ACCOUNTS);
    let bytes = fs::read(&moved).unwrap();
    {
        let state = sandbox_runtime(&f, f.open());
        state.singleton_conflict.store(true, Ordering::SeqCst);
        let page = request(&state, json!({"action":"list","filter":"available"})).unwrap();
        assert_eq!(page["readOnly"], true);
        assert_eq!(page["matched"], 0);
        assert_eq!(page["logoutCount"], 1);
        assert!(request(&state, json!({"action":"sessionFollowups","page":1})).is_err());
        assert!(request(
            &state,
            json!({"action":"retrySessionCleanup","id":id,"operation":"old"})
        )
        .is_err());
        assert_eq!(fs::read(&moved).unwrap(), bytes);
    }
    let state = sandbox_runtime(&f, f.open());
    let data = request(&state, json!({"action":"sessionFollowups","page":1})).unwrap();
    let row = &data["items"][0];
    assert_eq!(row["id"], id);
    assert_eq!(row["accepted"], true);
    let action = json!({"action":"retrySessionCleanup","id":id,"operation":row["operation"]});
    let saved = request(&state, action.clone()).unwrap();
    assert_eq!(saved["logoutCount"], 0);
    assert_eq!(request(&state, action).unwrap()["changed"], true);
    let page = request(&state, json!({"action":"list"})).unwrap();
    assert_eq!(page["accounts"][0]["hasSession"], false);
    assert_eq!(page["accounts"][0]["plan"], "PLUS");
    assert_eq!(page["logoutCount"], 0);
}

#[test]
fn gpt_second_move_preserves_current_data_and_ignores_development_files() {
    use crate::gpt::test_request as request;
    let f = fixture();
    let state = sandbox_runtime(&f, f.open());
    let saved = request(
        &state,
        json!({"action":"save","form":{"email":"moved@example.test","note":"第一次"}}),
    )
    .unwrap();
    drop(state);
    let first = stage(&f);
    let storage = f.open();
    finish_web(&storage);
    assert!(!f.home.legacy.settings.join(GPT_ACCOUNTS).exists());
    assert!(!f.home.legacy.settings.join(GPT_MARKER).exists());
    let state = sandbox_runtime(&f, storage);
    let old = first.join("settings").join("gpt-accounts.v1.json");
    write(&old, "sample");
    request(
        &state,
        json!({"action":"save","form":{"email":saved["email"],"id":saved["id"],"note":"第二次"}}),
    )
    .unwrap();
    let next = f.tmp.path().join("二次迁移");
    fs::create_dir(&next).unwrap();
    run(
        &state.storage,
        preview(&state.storage, next.clone(), false),
        |_, _, _| {},
    )
    .unwrap();
    drop(state);
    let active = sandbox_runtime(&f, f.open());
    assert_eq!(active.storage.root(), Some(next.clone()));
    assert_eq!(
        request(&active, json!({"action":"list"})).unwrap()["accounts"][0]["note"],
        "第二次"
    );
    assert!(next.join("settings").join(GPT_MARKER).is_file());
    assert!(!next.join("settings").join("gpt-accounts.v1.json").exists());
    assert_eq!(fs::read_to_string(old).unwrap(), "sample");
}

#[test]
fn full_roundtrip_keeps_external_files_and_only_cleans_after_restart() {
    let f = fixture();
    let s = f.open();
    write(f.pick().join("private.txt"), "keep");
    assert!(s.home.target(&f.pick(), false, None).is_err());
    let mut pv = preview(&s, f.pick(), true);
    let dst = pv.path.clone();
    let temp = tempdir().unwrap();
    write(temp.path().join("images/test.webp"), "abcd");
    pv.uploads = Some(temp);
    let mut events = vec![];
    run(&s, pv, |phase, _, _| events.push(phase.to_owned())).unwrap();
    assert_eq!(events.last().unwrap(), "switching");
    let old = &s.paths.profiles;
    assert!(old.join("account_profiles/demo/profile_meta.json").exists());
    assert!(s.home.record().unwrap().active.is_none());
    assert!(Storage::open(f.home.clone(), false).is_err());
    drop(s);
    let new = f.open();
    assert!(!new.recovery && !new.watcher);
    assert_eq!(new.root().unwrap(), dst);
    assert!(new.home.record().unwrap().cleanup.is_none());
    for rel in [
        "account_profiles/demo/profile_meta.json",
        "account_profiles/_retired/r1/installation_id",
        "account_profiles/_prev_history/installation_id",
        "account_profiles/demo/web_Codex/nested/blob",
    ] {
        assert!(new.paths.profiles.join(rel).is_file());
        assert!(!f.home.legacy.profiles.join(rel).exists());
    }
    for rel in ["config.toml", "user.txt", "account_profiles/demo/notes.txt"] {
        assert!(f.home.legacy.profiles.join(rel).is_file());
    }
    assert!(f
        .home
        .legacy
        .mail
        .join("mail.before-v10-user.sqlite3")
        .is_file());
    assert!(new.paths.logs.join("fingerprint_guard.log.old").is_file());
    assert!(new.paths.settings.join("close-behavior.json").is_file());
    assert_eq!(
        fs::read(new.paths.settings.join("images/test.webp")).unwrap(),
        b"abcd"
    );
    assert!(f.pick().join("private.txt").is_file());
    assert!(!new.paths.mail.join(DB).exists());
    finish_web(&new);
    let third = f.tmp.path().join("中文 目录");
    fs::create_dir(&third).unwrap();
    run(&new, preview(&new, third.clone(), false), |_, _, _| {}).unwrap();
    assert!(dst.join(MARK).is_file());
    drop(new);
    let again = f.open();
    assert_eq!(again.root(), Some(third));
    assert!(again.paths.settings.join("images/test.webp").is_file());
    assert!(!dst.join(MARK).exists());
    assert!(!dst.exists(), "应移除应用创建且已清空的子目录");
    assert_eq!(
        again.cleanup_status().unwrap()["cleanupReport"]["state"],
        "done"
    );
    assert!(f.pick().join("private.txt").is_file());
    assert!(!again.home.record().unwrap().legacy_cleanup);
}
fn large_archive() -> Fixture {
    let f = fixture();
    let base = f
        .home
        .legacy
        .profiles
        .join("account_profiles/demo/web_Codex");
    for index in 0..128 {
        write(
            base.join(format!("浏览器/{index:03}.bin")),
            &format!("test-{index:03}"),
        );
    }
    f
}

#[test]
fn gpt_settings_open_while_a_previous_count_is_reading() {
    use crate::gpt::test_request;
    use std::{sync::mpsc, thread};
    with_sandbox_runtime(|app| {
        test_request(app, json!({"action":"list"})).unwrap();
        test_request(app, json!({"action":"subscriptionSettings"})).unwrap();
        let (send, receive) = mpsc::channel();
        thread::scope(|workers| {
            let result = app.storage.with_gpt_snapshot(|_| {
                workers.spawn(move || {
                    let settings = test_request(app, json!({"action":"subscriptionSettings"}));
                    let _ = send.send(settings);
                });
                Ok(receive.recv_timeout(Duration::from_secs(3)))
            });
            assert_eq!(result.unwrap().unwrap().unwrap()["minutes"], 60);
        });
    });
}

#[test]
fn gpt_snapshot_reads_can_overlap_but_creation_writes_and_moves_cannot() {
    let f = fixture();
    let storage = f.open();
    let files = &storage.paths.settings;
    storage
        .with_gpt_snapshot(|_| {
            assert!(storage.settings_lock.try_read().is_err());
            Ok(())
        })
        .unwrap();
    write(files.join(GPT_MARKER), "");
    write(files.join(GPT_ACCOUNTS), "fixture");
    storage
        .with_gpt_snapshot(|path| {
            assert_eq!(path, files.join(GPT_ACCOUNTS));
            assert!(storage.settings_lock.try_read().is_ok());
            assert!(storage.settings_lock.try_write().is_err());
            assert!(storage.gate.try_write().is_err());
            Ok(())
        })
        .unwrap();
    storage
        .with_gpt(|_| {
            assert!(storage.settings_lock.try_read().is_err());
            Ok(())
        })
        .unwrap();
    assert!(storage.gate.try_write().is_ok());
}

pub(crate) fn with_sandbox_runtime(test: impl FnOnce(&Arc<AppRuntimeState>)) {
    let f = fixture();
    let state = Arc::new(sandbox_runtime(&f, f.open()));
    test(&state);
}

fn sandbox_runtime(f: &Fixture, storage: Storage) -> AppRuntimeState {
    let root = f.tmp.path();
    let paths = crate::GuardPaths::custom(
        root.join("user/.codex"),
        root.join("test-web"),
        root.join("config.json"),
    )
    .with_data_root(storage.root());
    AppRuntimeState {
        storage,
        gpt: crate::gpt::Runtime::default(),
        mail: crate::mail::Runtime::default(),
        engine: Arc::new(crate::FingerprintGuardEngine::new(
            paths,
            crate::WindowsProcessController,
        )),
        watcher_enabled: Arc::new(AtomicBool::new(false)),
        shutdown_flag: Arc::new(AtomicBool::new(false)),
        mutex_holder: Mutex::new(None),
        singleton_conflict: AtomicBool::new(false),
        legacy_python_pid: Mutex::new(None),
    }
}

#[test]
fn interrupted_live_cleanup_retains_manifest_and_never_replays_legacy_cleanup() {
    let f = large_archive();
    stage(&f);
    {
        let state = sandbox_runtime(&f, f.open());
        let mut rec = f.home.record().unwrap();
        state.storage.access.exclusive().unwrap();
        let err = cleanup_running(
            &f.home,
            &mut rec,
            |_, _| state.storage.exiting.store(true, Ordering::SeqCst),
            Some(&state),
        );
        assert_eq!(err.unwrap_err(), STOP);
        assert!(f.home.record().unwrap().cleanup.is_some());
        state.storage.access.downgrade().unwrap();
    }
    let state = sandbox_runtime(&f, f.open());
    assert!(state.storage.cleaning.load(Ordering::Acquire));
    let mut rec = f.home.record().unwrap();
    state.storage.access.exclusive().unwrap();
    let kept = cleanup_running(
        &f.home,
        &mut rec,
        |done, _| {
            if done == 0 {
                finish_web(&state.storage);
                assert!(state.storage.enter().is_ok());
                assert!(state.storage.cleanup_activity.load(Ordering::Relaxed));
            }
        },
        Some(&state),
    )
    .unwrap();
    state.storage.access.downgrade().unwrap();
    assert_eq!(kept, 0);
    assert!(!state.storage.cleanup_activity.load(Ordering::Relaxed));
    let latest = f.home.record().unwrap();
    assert!(!latest.legacy_cleanup);
    assert!(latest.cleanup.is_none());
    assert_eq!(latest.active, state.storage.root);
    assert!(state
        .storage
        .paths
        .profiles
        .join("account_profiles/demo/web_Codex/浏览器/001.bin")
        .exists());
}

#[test]
fn bulk_handoff_preserves_source_and_resumes_before_cleanup() {
    let f = large_archive();
    let dest = stage(&f);
    let file = Path::new("account_profiles/demo/web_Codex/浏览器/063.bin");
    let source = f.home.legacy.profiles.join(file);
    let active = f.open();
    assert_eq!(active.root(), Some(dest));
    assert!(active.cleaning.load(Ordering::Acquire));
    assert_eq!(active.cleanup_status().unwrap()["cleaning"], true);
    assert!(active.enter().is_ok());
    assert_eq!(
        fs::read(&source).unwrap(),
        fs::read(active.paths.profiles.join(file)).unwrap()
    );
    finish_web(&active);
    drop(active);
    // 模拟新实例启用后、清理前退出。重启后仍保留旧文件与原清单。
    let reopened = f.open();
    let mut record = reopened.home.record().unwrap();
    assert!(record.cleanup.as_ref().unwrap().background);
    assert!(!record.legacy_cleanup);
    assert!(reopened.cleaning.load(Ordering::Acquire));
    assert!(source.exists());
    assert_eq!(cleanup(&f.home, &mut record).unwrap(), 0);
    assert!(!source.exists());
    assert_eq!(
        fs::read(reopened.paths.profiles.join(file)).unwrap(),
        b"test-063"
    );
    assert!(reopened.home.record().unwrap().cleanup.is_none());
}

#[test]
fn live_cleanup_accepts_only_append_and_newer_badge_times_after_restart() {
    let f = large_archive();
    let first = stage(&f);
    let s = f.open();
    finish_web(&s);
    let mut rec = f.home.record().unwrap();
    assert_eq!(cleanup(&f.home, &mut rec).unwrap(), 0);
    let prefs = |time| json!({"cg_privacy":"1", "cg_plan_badges_v1":json!([["demo","PLUS",time]]).to_string()});
    store(&s.paths.settings.join(PREFS), &prefs(100)).unwrap();
    let second = f.tmp.path().join("next");
    fs::create_dir(&second).unwrap();
    let mail = crate::mail::Runtime::default();
    mail.drain(Duration::from_secs(1), &s.stop).unwrap();
    Job {
        storage: &s,
        mail: &mail,
        preview: preview(&s, second.clone(), false),
        values: prefs(100),
        background: Value::Null,
        watcher: false,
        account_transition: None,
    }
    .perform(|_, _, _| {})
    .unwrap();
    drop(s);
    let active = f.open();
    let log = active.paths.logs.join("fingerprint_guard.log");
    OpenOptions::new()
        .append(true)
        .open(&log)
        .unwrap()
        .write_all(b"-new")
        .unwrap();
    store(&active.paths.settings.join(PREFS), &prefs(200)).unwrap();
    drop(active);
    let state = sandbox_runtime(&f, f.open());
    let mut record = f.home.record().unwrap();
    assert!(record.cleanup.is_some());
    state.storage.access.exclusive().unwrap();
    assert_eq!(
        cleanup_running(&f.home, &mut record, |_, _| {}, Some(&state)).unwrap(),
        0
    );
    assert_eq!(record.cleanup_report()["state"], "done");
    assert!(first.is_dir());
    assert!(fs::read_dir(first).unwrap().next().is_none());
    assert_eq!(fs::read(log).unwrap(), b"fixture-new");
    assert_eq!(
        load::<Value>(&second.join("settings").join(PREFS)).unwrap(),
        prefs(200)
    );
}

#[test]
fn last_missing_target_cannot_reuse_a_previous_success_report() {
    let f = fixture();
    let first = stage(&f);
    let active = f.open();
    finish_web(&active);
    assert_eq!(
        active.cleanup_status().unwrap()["cleanupReport"]["state"],
        "done"
    );
    let next = f.tmp.path().join("second");
    fs::create_dir(&next).unwrap();
    run(&active, preview(&active, next.clone(), false), |_, _, _| {}).unwrap();
    drop(active);
    fs::remove_file(next.join("logs/fingerprint_guard.log.old")).unwrap();
    let reverted = f.open();
    assert_eq!(reverted.root(), Some(first.clone()));
    assert!(first.join("logs/fingerprint_guard.log.old").is_file());
    assert!(!reverted.session().success);
    assert!(reverted.cleanup_status().unwrap()["cleanupReport"].is_null());
}

#[test]
fn bulk_corruption_with_identical_length_reverts_before_activation() {
    let f = large_archive();
    let dest = stage(&f);
    let file = Path::new("account_profiles/demo/web_Codex/浏览器/095.bin");
    fs::write(dest.join("profiles").join(file), b"xxxx-095").unwrap();
    let active = f.open();
    assert!(active.root().is_none());
    assert!(!active.cleaning.load(Ordering::Acquire));
    assert!(active.home.record().unwrap().cleanup.is_none());
    assert_eq!(
        fs::read(active.paths.profiles.join(file)).unwrap(),
        b"test-095"
    );
}

#[test]
fn incomplete_archive_stops_cleanup_and_reopen_before_any_original_is_deleted() {
    let f = large_archive();
    stage(&f);
    let active = f.open();
    let file = Path::new("account_profiles/demo/web_Codex/浏览器/001.bin");
    fs::write(active.paths.profiles.join(file), b"new-data").unwrap();
    let mut rec = active.home.record().unwrap();
    assert!(cleanup(&f.home, &mut rec).is_err());
    assert!(f.home.record().unwrap().cleanup.is_some());
    assert!(f
        .home
        .legacy
        .profiles
        .join("account_profiles/demo/profile_meta.json")
        .is_file());
    assert!(f
        .home
        .legacy
        .profiles
        .join("account_profiles/demo/web_Codex/浏览器/000.bin")
        .is_file());
    assert_eq!(
        fs::read(f.home.legacy.profiles.join(file)).unwrap(),
        b"test-001"
    );
    assert_eq!(
        fs::read(active.paths.profiles.join(file)).unwrap(),
        b"new-data"
    );
    drop(active);
    let blocked = f.open();
    assert!(blocked.recovery);
    assert!(!blocked.cleaning.load(Ordering::Acquire));
    assert!(blocked.enter().is_err());
    fs::write(blocked.paths.profiles.join(file), b"test-001").unwrap();
    drop(blocked);
    let resumed = f.open();
    assert!(!resumed.recovery);
    assert!(resumed.cleaning.load(Ordering::Acquire));
    // 已经修复但时间戳不同的目标同样不会触发旧件误删。
    assert!(cleanup(&f.home, &mut rec).is_ok());
}

#[test]
fn consumed_web_directory_preserves_the_entire_original_profile() {
    let f = large_archive();
    stage(&f);
    let active = f.open();
    let profile = Path::new("account_profiles/demo");
    fs::rename(
        active.paths.profiles.join(profile).join("web_Codex"),
        f.tmp.path().join("moved"),
    )
    .unwrap();
    drop(active);
    let resumed = f.open();
    assert!(!resumed.recovery);
    let mut rec = f.home.record().unwrap();
    assert!(cleanup(&f.home, &mut rec).unwrap() >= 130);
    let retained = f.home.legacy.profiles.join(profile);
    assert!(retained.join("profile_meta.json").exists());
    assert!(retained.join("web_Codex/浏览器/000.bin").exists());
    assert!(retained.join("web_Codex/浏览器/127.bin").exists());
    assert!(f.home.record().unwrap().cleanup.is_none());
}

#[test]
fn failed_archive_sync_can_retry_without_losing_the_first_source_file() {
    let f = large_archive();
    stage(&f);
    let active = f.open();
    let mut rec = f.home.record().unwrap();
    let missing = active
        .paths
        .profiles
        .join("account_profiles/demo/web_Codex/浏览器/127.bin");
    let spare = f.tmp.path().join("aside");
    fs::rename(&missing, &spare).unwrap();
    assert!(cleanup(&f.home, &mut rec).is_err());
    assert!(f
        .home
        .legacy
        .profiles
        .join("account_profiles/demo/web_Codex/浏览器/000.bin")
        .is_file());
    assert!(f
        .home
        .record()
        .unwrap()
        .cleanup
        .unwrap()
        .archived
        .is_empty());
    fs::rename(spare, missing).unwrap();
    assert_eq!(cleanup(&f.home, &mut rec).unwrap(), 0);
}

#[test]
#[cfg(windows)]
fn archive_checkpoint_does_not_authorize_removing_a_later_changed_file() {
    let f = large_archive();
    stage(&f);
    let active = f.open();
    let path = Path::new("account_profiles/demo/web_Codex/浏览器/102.bin");
    let src = f.home.legacy.profiles.join(path);
    let dst = active.paths.profiles.join(path);
    let old_time = dst.metadata().unwrap().modified().unwrap();
    let mut rec = active.home.record().unwrap();
    // 目标完成整组落盘，原件仍有写者。确认之后和重试之前发生同长度改写。
    let busy = File::options().write(true).open(&src).unwrap();
    assert!(cleanup(&f.home, &mut rec).is_err());
    drop(busy);
    let mut rec = active.home.record().unwrap();
    let archived = &rec.cleanup.as_ref().unwrap().archived;
    assert!(!archived.is_empty() && archived.iter().all(|v| *v));
    fs::write(&dst, b"edit-102").unwrap();
    File::options()
        .write(true)
        .open(&dst)
        .unwrap()
        .set_modified(old_time)
        .unwrap();
    assert_eq!(cleanup(&f.home, &mut rec).unwrap(), 1);
    assert_eq!(fs::read(src).unwrap(), b"test-102");
    assert_eq!(fs::read(dst).unwrap(), b"edit-102");
}

#[test]
#[cfg(windows)]
fn temporary_sharing_conflict_keeps_the_background_task_retryable() {
    use std::os::windows::fs::OpenOptionsExt;
    let f = large_archive();
    stage(&f);
    let s = f.open();
    let file = Path::new("account_profiles/demo/web_Codex/浏览器/102.bin");
    let original = f.home.legacy.profiles.join(file);
    let busy = OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(s.paths.profiles.join(file))
        .unwrap();
    let mut record = f.home.record().unwrap();
    assert!(cleanup(&f.home, &mut record).is_err());
    assert!(original.exists());
    assert!(f.home.record().unwrap().cleanup.is_some());
    drop(busy);
    assert_eq!(cleanup(&f.home, &mut record).unwrap(), 0);
    assert!(!original.exists());
    assert!(f.home.record().unwrap().cleanup.is_none());
}

#[test]
fn bulk_does_not_defer_critical_file_failures() {
    let f = large_archive();
    f.init();
    let storage = f.open();
    let pv = preview(&storage, f.pick(), false);
    flush::FAIL_FINAL_SYNC.with(|flag| flag.set(true));
    let error = run(&storage, pv, |phase, _, _| assert_ne!(phase, "switching")).unwrap_err();
    assert_eq!(error, "最后一次写盘确认失败");
    assert!(f.home.record().unwrap().pending.is_none());
    assert!(empty(&f.pick()).unwrap());
    assert!(f
        .home
        .legacy
        .profiles
        .join("account_profiles/demo/web_Codex/浏览器/000.bin")
        .exists());
}

#[test]
fn final_flush_failure_cannot_publish_even_after_all_writes_were_accepted() {
    let f = fixture();
    f.init();
    let storage = f.open();
    let pv = preview(&storage, f.pick(), false);
    let source = enumerate(&storage.paths, &storage.stop).unwrap();
    flush::FAIL_FINAL_SYNC.with(|flag| flag.set(true));
    let err = run(&storage, pv, |stage, _, _| {
        assert!(!matches!(stage, "switching" | "verifying"));
    })
    .unwrap_err();
    assert_eq!(err, "最后一次写盘确认失败");
    assert!(storage.home.record().unwrap().pending.is_none());
    assert!(empty(&f.pick()).unwrap());
    drop(storage);
    let reopened = f.open();
    assert_eq!(reopened.root(), None);
    assert_eq!(enumerate(&reopened.paths, &reopened.stop).unwrap(), source);
}

#[test]
fn backups_are_confirmed_before_database_snapshot_and_profiles_follow_it() {
    use rusqlite::Connection;
    let f = fixture();
    let dir = &f.home.legacy.mail;
    drop(mail_core::Mailbox::open(dir, true, |_| {}).unwrap());
    let db = Connection::open(dir.join(DB)).unwrap();
    db.execute_batch(
        "PRAGMA journal_mode=WAL; PRAGMA wal_autocheckpoint=0;
        CREATE TABLE copy_test(data TEXT);
        INSERT INTO copy_test VALUES ('已提交的内容');",
    )
    .unwrap();
    assert!(dir.join("mail.sqlite3-wal").metadata().unwrap().len() > 0);
    let backups = (0..8)
        .map(|i| format!("mail.before-v{}-{i:064x}.sqlite3", 10 + i % 3))
        .collect::<Vec<_>>();
    let unrelated = [
        "mail.before-v11-user.sqlite3".to_owned(),
        "mail.before-v12-user.sqlite3".to_owned(),
        format!("mail.before-v13-{}.sqlite3", "a".repeat(64)),
    ];
    for name in &unrelated {
        write(dir.join(name), name);
    }
    for name in &backups {
        write(dir.join(name), name);
    }
    stage(&f);
    drop(db);
    let active = f.open();
    assert!(active.session().success, "{}", active.session().notice);
    let new = &active.paths.mail;
    for name in &backups {
        assert_eq!(fs::read_to_string(new.join(name)).unwrap(), *name);
        assert!(!dir.join(name).exists());
    }
    for name in &unrelated {
        assert_eq!(fs::read_to_string(dir.join(name)).unwrap(), *name);
        assert!(!new.join(name).exists());
    }
    let moved =
        Connection::open_with_flags(new.join(DB), rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY)
            .unwrap();
    let value: String = moved
        .query_row("SELECT data FROM copy_test", [], |r| r.get(0))
        .unwrap();
    assert_eq!(value, "已提交的内容");
    assert_eq!(
        fs::read(
            active
                .paths
                .profiles
                .join("account_profiles/demo/web_Codex/nested/blob")
        )
        .unwrap(),
        b"fixture"
    );
}

#[test]
fn live_cleanup_with_open_mailbox_preserves_business_access() {
    let f = large_archive();
    drop(mail_core::Mailbox::open(&f.home.legacy.mail, true, |_| {}).unwrap());
    stage(&f);
    let state = sandbox_runtime(&f, f.open());
    let mut record = f.home.record().unwrap();
    let active = mail_core::Mailbox::open(&state.storage.paths.mail, true, |_| {}).unwrap();
    state.mail.set_test_mailbox(Arc::clone(&active));
    state.storage.access.exclusive().unwrap();
    // 在写连接正忙时清理应保留原件，释放后复用同一个连接重试。
    active
        .with_idle_writer(|| {
            assert!(cleanup_running(&f.home, &mut record, |_, _| {}, Some(&state)).is_err());
            assert!(f.home.legacy.mail.join(DB).exists());
            assert!(state.storage.enter().is_ok());
            Ok(())
        })
        .unwrap();
    let mut record = f.home.record().unwrap();
    assert!(record
        .cleanup
        .as_ref()
        .is_some_and(|t| !t.archived.is_empty()));
    let outcome = cleanup_running(&f.home, &mut record, |_, _| {}, Some(&state));
    state.storage.access.downgrade().unwrap();
    assert!(state.storage.enter().is_ok());
    assert!(!active.read_only());
    assert!(state.storage.paths.mail.join(DB).exists());
    assert_eq!(outcome, Ok(0));
    assert!(!f.home.legacy.mail.join(DB).exists());
    mail_core::migration::verify(&state.storage.paths.mail.join(DB), false).unwrap();
    assert!(f.home.record().unwrap().cleanup.is_none());
}

#[test]
fn source_recheck_rejects_missing_and_unexpected_paths_of_the_same_size() {
    let f = fixture();
    let pv = f.open();
    f.init();
    let source = pv
        .paths
        .profiles
        .join("account_profiles/demo/web_Codex/nested/blob");
    let mut renamed = false;
    let result = run(&pv, preview(&pv, f.pick(), false), |phase, _, _| {
        if !renamed && phase == "verifying" {
            fs::rename(&source, source.with_file_name("other")).unwrap();
            renamed = true;
        }
    });
    assert!(renamed);
    assert!(result.unwrap_err().contains("原目录内容发生变化"));
    assert!(source.with_file_name("other").exists());
    assert!(f.home.record().unwrap().pending.is_none());
    assert!(empty(&f.pick()).unwrap());
}

#[test]
fn snapshot_is_readable_from_new_location_before_removing_original() {
    let f = fixture();
    let src = f.home.legacy.mail.join(DB);
    let mailbox = mail_core::Mailbox::open(&f.home.legacy.mail, true, |_| {}).unwrap();
    drop(mailbox);
    stage(&f);
    assert!(src.is_file());
    let s = f.open();
    assert!(s.session().success, "{}", s.session().notice);
    assert!(!src.exists());
    mail_core::migration::verify(&s.paths.mail.join(DB), false).unwrap();
    fs::remove_file(s.paths.mail.join(DB)).unwrap();
    drop(s);
    assert!(f.open().recovery);
    assert!(!src.exists());
}
#[test]
fn rejected_snapshot_keeps_source_and_never_creates_empty_database() {
    let f = fixture();
    write(f.home.legacy.mail.join(DB), "corrupt");
    let s = f.open();
    f.init();
    assert!(run(&s, preview(&s, f.pick(), false), |_, _, _| {}).is_err());
    assert_eq!(fs::read(s.paths.mail.join(DB)).unwrap(), b"corrupt");
    assert!(empty(&f.pick()).unwrap());
    assert!(f.home.record().unwrap().pending.is_none());
}
#[test]
fn failure_during_verification_rolls_back_even_when_an_archive_disappears() {
    let f = fixture();
    let dst = stage(&f);
    fs::remove_file(dst.join("profiles/account_profiles/demo/profile_meta.json")).unwrap();
    let again = f.open();
    assert_eq!(again.root(), None);
    assert!(again
        .paths
        .profiles
        .join("account_profiles/demo/profile_meta.json")
        .is_file());
    assert!(!again.session().success);
}
#[test]
fn cancellation_and_changes_while_copying_leave_source_intact() {
    let f = fixture();
    let s = f.open();
    f.init();
    for phase in ["copying", "settings", "flushing", "verifying", "switching"] {
        let err = run(&s, preview(&s, f.pick(), false), |p, _, _| {
            if phase == p {
                s.stop.store(true, Ordering::SeqCst)
            }
        })
        .unwrap_err();
        assert_eq!(err, STOP);
        assert!(empty(&f.pick()).unwrap());
        assert!(s
            .paths
            .profiles
            .join(".active_fingerprint_account")
            .is_file());
        s.stop.store(false, Ordering::SeqCst);
    }
    let pv = preview(&s, f.pick(), false);
    write(f.pick().join("interloper"), "unrelated");
    assert!(run(&s, pv, |_, _, _| {}).is_err());
    assert!(f.pick().join("interloper").is_file());
}

#[test]
fn cancellation_cannot_leak_between_requests_or_interrupt_switching() {
    let f = fixture();
    let storage = f.open();
    storage.moving.store(true, Ordering::SeqCst);
    {
        let mut ss = storage.session();
        ss.request = Some("current".into());
        ss.progress = json!({"cancellable": true});
    }
    assert!(commands::cancel_request(&storage, "previous").is_err());
    assert!(!storage.stop.load(Ordering::SeqCst));
    commands::cancel_request(&storage, "current").unwrap();
    assert!(storage.stop.load(Ordering::SeqCst));
    assert!(!storage.measure_stop.load(Ordering::SeqCst));
    storage.stop.store(false, Ordering::SeqCst);
    storage.session().progress["cancellable"] = Value::Bool(false);
    assert!(commands::cancel_request(&storage, "current").is_err());
    assert!(!storage.stop.load(Ordering::SeqCst));
}

#[test]
fn preview_counts_all_files_but_only_keeps_mail_names() {
    let f = fixture();
    let storage = f.open();
    f.init();
    for n in 0..128 {
        write(
            storage
                .paths
                .profiles
                .join(format!("account_profiles/demo/web_Codex/{n}")),
            "data",
        );
    }
    let pv = preview(&storage, f.pick(), false);
    let expected = enumerate(&storage.paths, &storage.stop).unwrap();
    let bytes: u64 = expected.iter().map(|item| item.size).sum();
    assert_eq!(pv.scan.count, expected.len());
    assert_eq!(pv.scan.bytes, bytes);
    assert_eq!(pv.scan.mail.len(), 1);
    assert_eq!(
        budget(bytes, pv.scan.count, 500, &storage.paths).unwrap(),
        bytes + expected.len() as u64 * 4096 + 500 + 2 * 1024 * 1024
    );
    assert_eq!(
        scan(&storage.paths, &AtomicBool::new(true))
            .err()
            .as_deref(),
        Some(STOP)
    );

    fs::remove_file(storage.paths.mail.join(&pv.scan.mail[0])).unwrap();
    let error = run(&storage, pv, |_, _, _| panic!("邮箱备份丢失不能启动复制")).unwrap_err();
    assert!(error.contains("原邮箱库或备份已变化"));
    assert!(empty(&f.pick()).unwrap());
    assert!(storage.home.record().unwrap().pending.is_none());
}

#[test]
fn migration_budget_counts_uploaded_images_once_and_both_metadata_files() {
    let tmp = tempdir().unwrap();
    let meta = json!({"skins":[{"id":"abc","size":8192}]});
    assert!(prefs::background_bytes(&meta, None).is_err());
    let path = tmp.path().join("images/abc.webp");
    write(&path, "incomplete");
    assert!(prefs::background_bytes(&meta, Some(&tmp)).is_err());
    write(&path, &"x".repeat(8192));
    assert_eq!(
        prefs::background_bytes(&meta, Some(&tmp)).unwrap(),
        8192 + 2 * serde_json::to_vec(&meta).unwrap().len() as u64
    );
    assert_eq!(prefs::background_bytes(&Value::Null, None).unwrap(), 8);
}

#[test]
fn staged_preferences_require_all_four_files_and_never_overwrite() {
    let values = json!({"cg_privacy":"1"});
    for fail in [false, true] {
        let tmp = tempdir().unwrap();
        let paths = Paths::unified(tmp.path());
        fs::create_dir(&paths.settings).unwrap();
        let stop = AtomicBool::new(false);
        let mut count = 0;
        let result = prefs::import(&paths, &values, &Value::Null, None, &stop, &mut |file| {
            count += 1;
            if fail && count == 3 {
                return Err("测试写入失败".into());
            }
            file.sync_all().map_err(io)
        });
        if fail {
            assert_eq!(result.unwrap_err(), "测试写入失败");
            assert!(!paths.settings.join(LEGACY_BG).exists());
            continue;
        }
        result.unwrap();
        assert_eq!(count, 4);
        for (a, b) in [(PREFS, LEGACY_PREFS), (BACKGROUND, LEGACY_BG)] {
            assert_eq!(
                fs::read(paths.settings.join(a)).unwrap(),
                fs::read(paths.settings.join(b)).unwrap()
            );
        }
        assert!(
            prefs::import(&paths, &json!({}), &Value::Null, None, &stop, &mut |_| Ok(
                ()
            ))
            .is_err()
        );
        assert_eq!(load::<Value>(&paths.settings.join(PREFS)).unwrap(), values);
    }
}

#[test]
fn fast_migration_retains_each_phase_and_checks_files_before_cleanup() {
    let f = fixture();
    let storage = f.open();
    f.init();
    let pv = preview(&storage, f.pick(), false);
    let id = pv.id.clone();
    let mut stages = vec![];
    run(&storage, pv, |phase, _, _| {
        if stages.last().map(String::as_str) != Some(phase) {
            stages.push(phase.to_owned());
        }
    })
    .unwrap();
    assert_eq!(
        stages,
        ["copying", "settings", "flushing", "verifying", "switching"]
    );
    drop(storage);
    let mut rec = f.home.record().unwrap();
    let op = rec.pending.as_ref().unwrap();
    assert!(op.ready);
    assert_eq!(op.to.id, id);
    let mut counts = vec![];
    f.home
        .activate(&mut rec, |done, total| counts.push((done, total)))
        .unwrap();
    assert!(rec.cleanup.is_some());
    assert_eq!(counts[0].0, 0);
    let total = counts[0].1;
    assert!(total > 0);
    assert_eq!(counts.last(), Some(&(total, total)));
    counts.clear();
    assert_eq!(
        cleanup_progress(&f.home, &mut rec, |d, t| counts.push((d, t))).unwrap(),
        0
    );
    assert_eq!(counts[0].0, 0);
    let total = counts[0].1;
    assert!(total > 0);
    assert_eq!(counts.last(), Some(&(total, total)));
    assert!(rec.cleanup.is_none());
    assert!(rec.pending.is_none());
}

#[test]
fn source_change_and_target_failure_never_remove_the_last_good_copy() {
    let f = fixture();
    let dst = stage(&f);
    fs::remove_file(f.home.legacy.logs.join("fingerprint_guard.log")).unwrap();
    fs::remove_file(dst.join("settings/preferences.json")).unwrap();
    assert!(Storage::open(f.home.clone(), true).is_err());
    assert!(dst.join("logs/fingerprint_guard.log").is_file());
}
#[test]
fn original_changes_after_copy_are_kept_and_do_not_block_future_moves() {
    let f = fixture();
    stage(&f);
    let p = f.home.legacy.logs.join("fingerprint_guard.log");
    write(&p, "later");
    let s = f.open();
    assert!(s.root.is_some());
    assert!(s.session().notice.contains("变更"));
    assert!(s.home.record().unwrap().cleanup.is_none());
    assert_eq!(fs::read(&p).unwrap(), b"later");
    drop(s);
    let status = f.open().cleanup_status().unwrap();
    assert_eq!(status["cleanupReport"]["state"], "retained");
    assert_eq!(status["cleanupReport"]["count"], 1);
    assert_eq!(status["cleanupReport"]["bytes"], 5);
    assert_eq!(status["cleanupReport"]["profiles"], 0);
}

#[test]
fn unlisted_managed_file_prevents_a_false_cleanup_success() {
    let f = fixture();
    let first = stage(&f);
    let s = f.open();
    finish_web(&s);
    let next = f.tmp.path().join("new");
    fs::create_dir(&next).unwrap();
    run(&s, preview(&s, next, false), |_, _, _| {}).unwrap();
    drop(s);
    let late = first.join("mail/mail.sqlite3-wal");
    write(&late, "late");
    let active = f.open();
    assert!(!active.session().success);
    let status = active.cleanup_status().unwrap();
    assert_eq!(status["cleanupReport"]["state"], "retained");
    assert_eq!(status["cleanupReport"]["count"], 0);
    assert_eq!(status["cleanup"], false);
    assert_eq!(fs::read(late).unwrap(), b"late");
    assert!(first.join(MARK).is_file());
}
#[test]
fn missing_drive_or_wrong_marker_must_not_recreate_or_revert() {
    let f = fixture();
    let dst = stage(&f);
    drop(f.open());
    let new = f.tmp.path().join("new-drive");
    fs::rename(&dst, &new).unwrap();
    assert!(f.open().recovery);
    assert!(!dst.exists());
    write(
        dst.join(MARK),
        r#"{"id":"other","version":1,"mail":false,"profiles":false}"#,
    );
    assert!(f.open().recovery);
    assert!(!dst.join("mail").exists());
}
#[test]
fn partial_transfer_without_switch_recovers_current_location() {
    let f = fixture();
    let dst = stage(&f);
    let mut rec = f.home.record().unwrap();
    rec.pending.as_mut().unwrap().ready = false;
    f.home.save(&rec).unwrap();
    let s = f.open();
    assert!(s.root.is_none() && s.home.record().unwrap().pending.is_none());
    assert!(s.paths.settings.join("close-behavior.json").exists());
    assert!(!dst.join(MARK).exists());
}
#[test]
fn location_guards_and_two_windows() {
    let f = fixture();
    let s = f.open();
    f.init();
    let second = Storage::open(f.home.clone(), false).unwrap();
    assert!(s.access.exclusive().is_err());
    drop(second);
    s.access.exclusive().unwrap();
    assert!(Storage::open(f.home.clone(), false).is_err());
    s.access.downgrade().unwrap();
    assert!(s.home.target(&s.paths.profiles, true, None).is_err());
    let active = Location {
        root: f.pick(),
        id: mail_core::id(),
        owned: false,
    };
    assert!(s.home.target(&f.pick(), false, Some(&active)).is_err());
    assert!(s.home.target(&f.pick(), true, Some(&active)).is_err());
    assert!(!safe_id("../elsewhere"));
    assert!(s
        .paths
        .file(&Item {
            kind: 1,
            name: Path::new("../user.txt").into(),
            size: 0,
            modified: 0
        })
        .is_err());
}

#[test]
fn partial_publish_with_missing_source_never_discards_the_remaining_copy() {
    let f = fixture();
    let dst = stage(&f);
    let mut rec = f.home.record().unwrap();
    rec.pending.as_mut().unwrap().ready = false;
    f.home.save(&rec).unwrap();
    fs::remove_file(f.home.legacy.logs.join("fingerprint_guard.log")).unwrap();
    assert!(Storage::open(f.home.clone(), true).is_err());
    assert!(dst.join("logs/fingerprint_guard.log").is_file());
    assert!(f.home.record().unwrap().pending.is_some());
}

#[test]
fn retry_cleanup_rechecks_destination_and_preserves_unmatched_backups() {
    let f = fixture();
    let dst = stage(&f);
    let mut rec = f.home.record().unwrap();
    f.home.activate(&mut rec, |_, _| {}).unwrap();
    let backup = format!("mail.before-v10-{}.sqlite3", "a".repeat(64));
    fs::remove_file(dst.join("mail").join(&backup)).unwrap();
    assert_eq!(cleanup(&f.home, &mut rec).unwrap(), 1);
    assert!(f.home.legacy.mail.join(&backup).exists());
    assert!(f.home.record().unwrap().cleanup.is_none());
    assert_eq!(cleanup(&f.home, &mut rec).unwrap(), 0);
    assert!(f.home.legacy.mail.join(backup).exists());
}

#[test]
fn mailbox_created_after_first_move_is_required_from_then_on() {
    let f = fixture();
    stage(&f);
    let s = f.open();
    let root = s.root.as_ref().unwrap();
    assert!(!s.home.check(root).unwrap().mail);
    drop(mail_core::Mailbox::open(&s.paths.mail, true, |_| {}).unwrap());
    s.mail_ready().unwrap();
    assert!(s.home.check(root).unwrap().mail);
    fs::remove_file(s.paths.mail.join(DB)).unwrap();
    assert!(s.check_location().is_err());
    drop(s);
    assert!(f.open().recovery);
}

#[test]
fn explicitly_removed_profiles_are_reinitialized_only_in_the_primary_window() {
    let f = fixture();
    let dst = stage(&f);
    finish_web(&f.open());
    let file = dst.join(MARK);
    let mut marker: Marker = load(&file).unwrap();
    marker.profiles = false;
    store(&file, &marker).unwrap();
    let prefs = dst.join("settings/preferences.json");
    fs::remove_file(&prefs).unwrap();
    drop(Storage::open(f.home.clone(), false).unwrap());
    assert!(!prefs.exists());
    drop(f.open());
    assert!(load::<Marker>(&file).unwrap().profiles);
    assert_eq!(load::<Value>(&prefs).unwrap(), json!({}));
    fs::remove_file(&prefs).unwrap();
    assert!(f.open().recovery);
}

#[test]
fn invalid_location_record_can_only_offer_explicit_recovery() {
    let f = fixture();
    let dst = stage(&f);
    finish_web(&f.open());
    let record = f.home.fixed.join("location.json");
    write(&record, r#"{"version":1}"#);
    assert!(f.home.record().is_err());
    let s = f.open();
    assert!(s.recovery && s.repair_record && s.busy());
    assert_eq!(s.root().unwrap(), dst);
    assert!(s.enter().is_err());
    drop(s);
    write(&record, r#"{"version":2}"#);
    assert!(Storage::open(f.home.clone(), true).is_err());
    fs::remove_file(&record).unwrap();
    assert!(f.open().recovery);
    assert!(!record.exists());
}

#[test]
fn legacy_settings_do_not_own_unrelated_files_of_the_same_name() {
    let f = fixture();
    let foreign = "account_profiles/foreign/web_Codex/image";
    write(f.home.legacy.profiles.join(foreign), "keep");
    for name in [PREFS, BACKGROUND, "images/external.webp"] {
        write(f.home.legacy.settings.join(name), "external");
    }
    stage(&f);
    let s = f.open();
    assert!(s.session().success);
    for name in [PREFS, BACKGROUND, "images/external.webp"] {
        assert_eq!(
            fs::read(f.home.legacy.settings.join(name)).unwrap(),
            b"external"
        );
    }
    assert!(!s.paths.settings.join("images/external.webp").exists());
    assert!(!s.paths.profiles.join(foreign).exists());
    assert!(f.home.legacy.profiles.join(foreign).is_file());
}

#[test]
fn switching_requires_the_original_directory_and_no_new_files() {
    let f = fixture();
    f.init();
    let s = f.open();
    let pv = preview(&s, f.pick(), false);
    fs::rename(f.pick(), f.tmp.path().join("before")).unwrap();
    f.init();
    assert!(run(&s, pv, |_, _, _| {}).is_err());
    assert!(empty(&f.pick()).unwrap());
    let pv = preview(&s, f.pick(), false);
    let foreign = f.pick().join("added-later");
    assert!(run(&s, pv, |phase, _, _| {
        if phase == "verifying" {
            write(&foreign, "keep");
        }
    })
    .is_err());
    assert_eq!(fs::read(foreign).unwrap(), b"keep");
    assert!(f.home.record().unwrap().pending.is_none());
}

#[test]
fn second_process_only_activates_after_release() {
    // 只启动当前隔离测试程序。子进程只能根据本次测试创建的临时目录核对数据。
    const CHILD: &str = "AEGIS_LOCATION_TEST_CHILD";
    if let Some(token) = std::env::var_os(CHILD) {
        let root = std::env::current_dir().unwrap();
        assert_eq!(
            fs::read_to_string(root.join("sandbox-token")).unwrap(),
            token.to_str().unwrap()
        );
        let home = sandbox_home(&root);
        let opened = Storage::open(home, true);
        if root.join("expect-locked").exists() {
            assert!(opened.is_err());
        } else {
            let storage = opened.unwrap();
            assert!(!storage.recovery && storage.session().success);
            assert!(storage.paths.mail.join(DB).is_file());
        }
        return;
    }
    let f = fixture();
    let token = mail_core::id();
    write(f.tmp.path().join("sandbox-token"), &token);
    let lock = f.tmp.path().join("expect-locked");
    write(&lock, "locked");
    drop(mail_core::Mailbox::open(&f.home.legacy.mail, true, |_| {}).unwrap());
    let s = f.open();
    f.init();
    s.access.exclusive().unwrap();
    run(&s, preview(&s, f.pick(), false), |_, _, _| {}).unwrap();
    let child = || {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .current_dir(f.tmp.path())
            .args([
                "--exact",
                "data_location::tests::second_process_only_activates_after_release",
                "--nocapture",
            ])
            .env(CHILD, &token)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
    };
    child();
    assert!(f.home.legacy.mail.join(DB).is_file());
    drop(s);
    fs::remove_file(lock).unwrap();
    child();
    assert_eq!(f.home.record().unwrap().active.unwrap().root, f.pick());
    assert!(!f.home.legacy.mail.join(DB).exists());
}
