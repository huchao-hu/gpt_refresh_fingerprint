//! 离线计时。AEGIS_TEST_VOLUME 可指定另一个盘上的已有目录，只在新建的临时子目录内写入。
use super::*;
use rusqlite::{Connection, OpenFlags};
use std::time::Instant;

const PROFILES: usize = 32;
const PROFILE_BYTES: usize = 256 * 1024;

/// 比较同一目录的完整清单与轻量预览。容量仅指预览持有的容器及路径，不含分配器和进程开销。
#[test]
#[ignore = "offline: measure preview on 4096 synthetic profile files"]
fn migration_preview_benchmark() {
    let f = fixture();
    let storage = f.open();
    let dir = storage
        .paths
        .profiles
        .join("account_profiles/demo/web_Codex/cache");
    fs::create_dir_all(&dir).unwrap();
    for i in 0..4096 {
        fs::write(dir.join(format!("entry-{i:05}.bin")), b"fixture").unwrap();
    }
    let full = || {
        let start = Instant::now();
        let items = enumerate(&storage.paths, &storage.stop).unwrap();
        let elapsed = start.elapsed();
        let retained = items.capacity() * std::mem::size_of::<Item>()
            + items.iter().map(|i| i.name.capacity()).sum::<usize>();
        let bytes = items.iter().map(|i| i.size).sum::<u64>();
        (items.len(), bytes, retained, elapsed)
    };
    let preview = || {
        let start = Instant::now();
        let stats = scan(&storage.paths, &storage.stop).unwrap();
        let elapsed = start.elapsed();
        let retained = stats.mail.capacity() * std::mem::size_of::<PathBuf>()
            + stats.mail.iter().map(|name| name.capacity()).sum::<usize>();
        (stats.count, stats.bytes, retained, elapsed)
    };
    for round in 0..5 {
        let (a, b) = if round % 2 == 0 {
            (full(), preview())
        } else {
            let b = preview();
            (full(), b)
        };
        assert_eq!((a.0, a.1), (b.0, b.1));
        println!(
            "preview_sample={round} items={} retained_bytes={}/{} time={:?}/{:?}",
            a.0, a.2, b.2, a.3, b.3
        );
    }
}

fn seed(f: &Fixture) {
    let paths = &f.home.legacy;
    // 使用真实建库流程和触发器，只写合成的地址与邮件元数据。
    drop(mail_core::Mailbox::open(&paths.mail, true, |_| {}).unwrap());
    let db = Connection::open_with_flags(paths.mail.join(DB), OpenFlags::SQLITE_OPEN_READ_WRITE)
        .unwrap();
    db.execute_batch(
        "PRAGMA foreign_keys=ON;
         PRAGMA journal_mode=WAL;
         BEGIN;
         INSERT INTO mail_address(id,kind,email,email_key,created_at,updated_at)
           VALUES('owner','ACCOUNT','main@example.test','main@example.test',1,1);
         INSERT INTO mail_account(id,service,imap_host,imap_port,imap_login,folder,tls_enabled,created_at,updated_at)
           VALUES('owner','ICLOUD','imap.example.test',993,'main@example.test','INBOX',1,1,1);
         CREATE TEMP TABLE n AS WITH RECURSIVE numbers(i) AS
           (SELECT 1 UNION ALL SELECT i+1 FROM numbers WHERE i<37500) SELECT i FROM numbers;
         INSERT INTO mail_address(id,kind,email,email_key,created_at,updated_at)
           SELECT 'addr'||i,'ALIAS','box'||i||'@example.test','box'||i||'@example.test',i,i
           FROM n WHERE i<=750;
         INSERT INTO mail_alias(id,account_id,service,created_at,updated_at)
           SELECT 'addr'||i,'owner','ICLOUD',i,i FROM n WHERE i<=750;
         INSERT INTO mail_message(id,account_id,alias_id,folder,uid_validity,uid,sender,subject,
                                  received_at,size_bytes,has_attachment,content_state,created_at,updated_at)
           SELECT 'm'||i,'owner','addr'||(1+(i-1)%750),'INBOX',45,i,'Team','message '||i,
                  i,200,0,'UNREADABLE',i,i FROM n;
         COMMIT;",
    )
    .unwrap();
    let payload = "x".repeat(PROFILE_BYTES);
    for i in 0..PROFILES {
        let profile = paths.profiles.join(format!("account_profiles/bench-{i}"));
        write(profile.join("profile_meta.json"), r#"{"fixture":true}"#);
        write(profile.join("web_Codex/data.bin"), &payload);
    }
}

#[test]
#[ignore = "offline: 750 aliases, 37500 message headers and 32 synthetic profiles"]
fn migration_full_flow_benchmark() {
    let f = fixture();
    seed(&f);
    let mut base = std::env::var_os("AEGIS_TEST_VOLUME")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| f.tmp.path().to_owned());
    if cfg!(windows) && base.as_os_str().len() == 2 && base.to_string_lossy().ends_with(':') {
        base.push(std::path::MAIN_SEPARATOR_STR);
    }
    assert!(base.is_absolute() && base.is_dir(), "请指定已有的绝对目录");
    let target = tempfile::Builder::new()
        .prefix("aegis-bench-")
        .tempdir_in(base)
        .unwrap();
    let before = Instant::now();
    let source = f.open();
    let old_open = before.elapsed();
    let started = Instant::now();
    let pv = preview(&source, target.path().to_owned(), false);
    let scanned = started.elapsed();
    let files = pv.scan.count;
    let bytes = pv.scan.bytes;
    let mut verifying = None;
    let mut switching = None;
    // run 走真实的排空、Job::perform、快照和文件校验，计时不包含造数。
    let job_start = Instant::now();
    run(&source, pv, |phase, _, _| match phase {
        "verifying" if verifying.is_none() => verifying = Some(job_start.elapsed()),
        "switching" => switching = Some(job_start.elapsed()),
        _ => {}
    })
    .unwrap();
    let job = job_start.elapsed();
    assert!(source.paths.mail.join(DB).is_file());
    drop(source);
    let restart = Instant::now();
    let active = Storage::open(f.home.clone(), true).unwrap();
    let reopen = restart.elapsed();
    let total = started.elapsed();
    assert!(active.session().success, "{}", active.session().notice);
    assert_eq!(active.root().as_deref(), Some(target.path()));
    assert!(active.home.record().unwrap().cleanup.is_none());
    assert!(!f.home.legacy.mail.join(DB).exists());
    assert!(f.home.legacy.profiles.join("user.txt").is_file());
    let db =
        Connection::open_with_flags(active.paths.mail.join(DB), OpenFlags::SQLITE_OPEN_READ_ONLY)
            .unwrap();
    let counts: (i64, i64) = db.query_row(
        "SELECT (SELECT count(*) FROM mail_alias WHERE id<>account_id), (SELECT count(*) FROM mail_message)",
        [], |r| Ok((r.get(0)?, r.get(1)?)),
    ).unwrap();
    assert_eq!(counts, (750, 37_500));
    for i in 0..PROFILES {
        let file = format!("account_profiles/bench-{i}/web_Codex/data.bin");
        assert_eq!(
            active.paths.profiles.join(&file).metadata().unwrap().len(),
            PROFILE_BYTES as u64
        );
        assert!(!f.home.legacy.profiles.join(file).exists());
    }
    let verify_at = verifying.unwrap();
    let switch_at = switching.unwrap();
    drop(db);
    finish_web(&active);
    drop(active);
    let after = Instant::now();
    let reopened = f.open();
    let new_open = after.elapsed();
    assert_eq!(reopened.root().as_deref(), Some(target.path()));
    assert!(!reopened.recovery);
    println!("old_open={old_open:?} new_open={new_open:?}");
    println!(
        "files={files} bytes={bytes} preview={scanned:?} prepare_copy={verify_at:?} verify={:?} switch={:?} job={job:?} restart_verify_cleanup={reopen:?} total={total:?}",
        switch_at - verify_at, job - switch_at
    );
}
