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
    assert!(f.pick().join("private.txt").is_file());
    assert!(!again.home.record().unwrap().legacy_cleanup);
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
    for phase in ["copying", "settings", "verifying", "switching"] {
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
    assert_eq!(stages, ["copying", "settings", "verifying", "switching"]);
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
    };
    assert!(s.home.target(&f.pick(), false, Some(&active)).is_err());
    assert!(s.home.target(&f.pick(), true, Some(&active)).is_err());
    assert!(!safe_id("../elsewhere"));
    assert!(s
        .paths
        .file(&Item {
            kind: 1,
            name: PathBuf::from("../user.txt"),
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
