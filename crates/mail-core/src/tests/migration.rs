use super::*;
use crate::migration::{snapshot, verify};

fn seed_v10(db: &Connection) {
    db.execute_batch("PRAGMA foreign_keys=OFF").unwrap();
    for script in [
        include_str!("../schema.sql"),
        include_str!("../migrate_v2.sql"),
        include_str!("../migrate_v3.sql"),
        include_str!("../migrate_v4.sql"),
        include_str!("../migrate_v5.sql"),
        include_str!("../migrate_v6.sql"),
        include_str!("../migrate_v7.sql"),
        include_str!("../migrate_v8.sql"),
        include_str!("../migrate_v9.sql"),
        include_str!("../migrate_v10.sql"),
    ] {
        db.execute_batch(script).unwrap();
    }
    db.execute_batch(
        "PRAGMA foreign_keys=ON;
         INSERT INTO mail_address(id,kind,email,email_key,created_at,updated_at)
          VALUES('a','ACCOUNT','a@163.com','a@163.com',1,1),('b','ALIAS','b@icloud.com','b@icloud.com',2,2);
         INSERT INTO mail_account(id,service,imap_host,imap_port,imap_login,folder,tls_enabled,created_at,updated_at)
          VALUES('a','ICLOUD','imap.mail.me.com',993,' A@163.com ','INBOX',1,1,1);
         INSERT INTO mail_alias(id,account_id,service,created_at,updated_at)
          VALUES('b','a','ICLOUD',2,2);
         INSERT INTO mail_auth(account_id,channel,status,protected_value,created_at,updated_at)
          VALUES('a','SERVICE','READY',X'1234',1,1),('a','IMAP','PENDING',X'',1,1);"
    ).unwrap();
}

fn version(db: &Connection) -> i64 {
    db.pragma_query_value(None, "user_version", |r| r.get(0))
        .unwrap()
}

#[test]
fn receipt_scope_upgrade_preserves_v11_mail_and_login_state() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("mail.sqlite3");
    let mut db = Connection::open(&path).unwrap();
    seed_v10(&db);
    db.execute_batch("PRAGMA foreign_keys=OFF").unwrap();
    db.execute_batch(include_str!("../migrate_v11.sql"))
        .unwrap();
    db.execute_batch(
        "DROP TABLE mail_address_v10;
         PRAGMA foreign_keys=ON;
         PRAGMA user_version=11;
         PRAGMA journal_mode=WAL;
         INSERT INTO mail_job(id,account_id,kind,origin,request_id,state,created_at,updated_at)
         VALUES('old','a','RECEIVE','MANUAL','r','SUCCEEDED',1,1);
         INSERT INTO mail_message(id,account_id,alias_id,folder,uid_validity,uid,sender,subject,
           received_at,read_at,size_bytes,has_attachment,content_state,created_at,updated_at)
         VALUES('old-message','a','b','INBOX',1,1,'test','old',1,42,10,0,'COMPLETE',1,1);",
    )
    .unwrap();
    verify(&path, false).unwrap();
    assert!(storage::init(&mut db, true).is_err());
    assert_eq!(version(&db), 11);
    // 模拟两次 ALTER 已执行、最后创建索引时失败，原库仍能以 v11 验证、重试。
    db.execute_batch("CREATE INDEX receipt_messages ON mail_message(id)")
        .unwrap();
    assert!(storage::init(&mut db, false).is_err());
    assert_eq!(version(&db), 11);
    storage::check_schema(&db, 11).unwrap();
    assert!(db
        .pragma_query_value(None, "foreign_keys", |r| r.get::<_, bool>(0))
        .unwrap());
    db.execute_batch("DROP INDEX receipt_messages").unwrap();
    storage::init(&mut db, false).unwrap();
    assert_eq!(version(&db), 12);
    storage::init(&mut db, true).unwrap();
    assert!(
        db.prepare(
            "SELECT 1 FROM pragma_index_info('receipt_messages') WHERE seqno=4 AND name='read_at'"
        )
        .unwrap()
        .exists([])
        .unwrap(),
        "新建的收件索引须包含未读统计字段"
    );
    assert_eq!(
        crate::receive::ReceiptPages::default()
            .query(&db, serde_json::from_value(json!({"jobId":"old"})).unwrap())
            .unwrap(),
        json!({"scope":"legacy"})
    );
    assert!(db
        .prepare(
            "SELECT 1 FROM mail_message m JOIN mail_job j ON j.account_id=m.account_id
         JOIN mail_account a ON a.id=m.account_id WHERE m.receive_job_id IS NULL
         AND m.read_at=42 AND j.receipt_scope_version=0 AND a.imap_login_state='NORMAL'"
        )
        .unwrap()
        .exists([])
        .unwrap());
    verify(&path, false).unwrap();
    // 已经建立的四列索引可以继续定位邮件，只缺少未读统计的覆盖列。
    db.execute_batch("DROP INDEX receipt_messages;
        CREATE INDEX receipt_messages ON mail_message(receive_job_id,display_alias_id,received_at DESC,id DESC)
        WHERE receive_job_id IS NOT NULL AND merged_into IS NULL;").unwrap();
    storage::init(&mut db, true).unwrap();
    db.execute_batch("DROP INDEX receipt_messages").unwrap();
    assert!(storage::init(&mut db, false).is_err());
    assert!(verify(&path, false).is_err());
}

#[test]
fn cold_v10_relocation_preserves_version_until_first_writer_upgrade() {
    let dir = tempfile::tempdir().unwrap();
    let src = dir.path().join("mail.sqlite3");
    let db = Connection::open(&src).unwrap();
    seed_v10(&db);
    verify(&src, false).unwrap();
    let target = tempfile::tempdir().unwrap();
    let dst = target.path().join("mail.sqlite3");
    let _guard = snapshot(dir.path(), None, &dst, &AtomicBool::new(false), |_, _| {}).unwrap();
    verify(&dst, true).unwrap();
    assert_eq!(version(&db), 10);
    let mut moved = Connection::open(&dst).unwrap();
    assert!(storage::init(&mut moved, true).is_err());
    assert_eq!(version(&moved), 10);
    moved
        .execute_batch(
            "PRAGMA journal_mode=WAL; PRAGMA wal_autocheckpoint=0;
        UPDATE mail_address SET label='pending WAL' WHERE id='b'",
        )
        .unwrap();
    storage::init(&mut moved, false).unwrap();
    storage::init(&mut moved, false).unwrap();
    assert_eq!(version(&moved), storage::SCHEMA_VERSION);
    verify(&dst, false).unwrap();
    assert!(moved
        .prepare(
            "SELECT 1 FROM mail_address d JOIN mail_account a ON d.id=a.id
         JOIN mail_auth u ON u.account_id=a.id
         WHERE d.id='a' AND d.account_service=a.service AND a.imap_login=' A@163.com '
           AND a.imap_login_state='LEGACY' AND u.channel='SERVICE' AND u.protected_value=X'1234'"
        )
        .unwrap()
        .exists([])
        .unwrap());
    assert!(moved
        .prepare("SELECT 1 FROM mail_route_members WHERE target_id='a' AND id='b'")
        .unwrap()
        .exists([])
        .unwrap());
    let backups: Vec<_> = std::fs::read_dir(target.path())
        .unwrap()
        .flatten()
        .filter(|f| {
            f.file_name()
                .to_string_lossy()
                .starts_with("mail.before-v12-")
        })
        .collect();
    assert_eq!(backups.len(), 1);
    let backup =
        Connection::open_with_flags(backups[0].path(), OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    assert_eq!(version(&backup), 10);
    assert!(backup
        .prepare("SELECT 1 FROM mail_address WHERE id='b' AND label='pending WAL'")
        .unwrap()
        .exists([])
        .unwrap());
    moved.pragma_update(None, "user_version", 10).unwrap();
    assert!(
        verify(&dst, false).is_err(),
        "不能仅凭版本号接受不匹配的表结构"
    );
}

#[test]
fn address_rebuild_rolls_back_and_reenables_foreign_keys_on_failure() {
    let mut db = Connection::open_in_memory().unwrap();
    seed_v10(&db);
    db.execute_batch(
        "INSERT INTO mail_address(id,kind,email,email_key,created_at,updated_at)
         VALUES('orphan','ACCOUNT','old@163.com','old@163.com',1,1)",
    )
    .unwrap();
    assert!(storage::init(&mut db, false).is_err());
    assert_eq!(version(&db), 10);
    assert!(db
        .pragma_query_value(None, "foreign_keys", |r| r.get::<_, bool>(0))
        .unwrap());
    assert!(!db
        .pragma_query_value(None, "legacy_alter_table", |r| r.get::<_, bool>(0))
        .unwrap());
    assert!(db
        .prepare("SELECT account_service FROM mail_address")
        .is_err());
    assert_eq!(
        db.execute("DELETE FROM mail_address WHERE id='orphan'", [])
            .unwrap(),
        1
    );
    storage::init(&mut db, false).unwrap();
    assert_eq!(version(&db), storage::SCHEMA_VERSION);
}

#[test]
fn incomplete_v11_cannot_be_reopened_or_accepted_for_relocation() {
    let (dir, m, _, _) = setup();
    m.db()
        .unwrap()
        .execute_batch("DROP TRIGGER address_kind_insert")
        .unwrap();
    drop(m);
    assert!(verify(&dir.path().join("mail.sqlite3"), false).is_err());
    assert!(Mailbox::open(dir.path(), true, |_| {}).is_err());
}

#[test]
fn v10_upgrade_stops_on_corrupt_backup_or_insufficient_pages() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("mail.sqlite3");
    let mut db = Connection::open(&file).unwrap();
    seed_v10(&db);
    assert!(storage::init(&mut db, true).is_err());
    crate::routing::backup(&db, 10).unwrap();
    let backup = std::fs::read_dir(dir.path())
        .unwrap()
        .flatten()
        .find(|e| {
            e.file_name()
                .to_string_lossy()
                .starts_with("mail.before-v12-")
        })
        .unwrap()
        .path();
    std::fs::write(backup, b"corrupt").unwrap();
    assert!(storage::init(&mut db, false).is_err());
    assert_eq!(version(&db), 10);
    assert_eq!(
        db.query_row("SELECT count(*) FROM mail_address", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        2
    );

    // 仅限制临时库可用页数，模拟重建地址表时的 SQLITE_FULL，不填满真实磁盘。
    let mut db = Connection::open_in_memory().unwrap();
    seed_v10(&db);
    db.execute_batch("VACUUM; PRAGMA max_page_count=1").unwrap();
    assert!(storage::init(&mut db, false).is_err());
    assert_eq!(version(&db), 10);
    assert!(db
        .pragma_query_value(None, "foreign_keys", |r| r.get::<_, bool>(0))
        .unwrap());
    db.execute_batch("PRAGMA max_page_count=10000").unwrap();
    storage::init(&mut db, false).unwrap();
    assert_eq!(version(&db), storage::SCHEMA_VERSION);
}

#[test]
fn database_enforces_account_identity_and_global_alias_reservations() {
    let mut db = Connection::open_in_memory().unwrap();
    seed_v10(&db);
    storage::init(&mut db, false).unwrap();
    let insert = |id: &str, kind: &str, email: &str, service: &str| {
        db.execute("INSERT INTO mail_address(id,kind,email,email_key,created_at,updated_at,account_service)
           VALUES(?1,?2,?3,?3,1,1,?4)", params![id,kind,email,service])
    };
    assert!(insert("net", "ACCOUNT", "a@163.com", storage::NETEASE).is_ok());
    let plan: String = db.query_row(
        "EXPLAIN QUERY PLAN SELECT id FROM mail_address WHERE email_key=? AND account_service=?",
        ["a@163.com", storage::NETEASE], |r| r.get(3)
    ).unwrap();
    assert!(
        plan.contains("SEARCH") && plan.contains("email_key=? AND account_service=?"),
        "{plan}"
    );
    assert!(insert("net2", "ACCOUNT", "a@163.com", storage::NETEASE).is_err());
    assert!(insert("duplicate", "ALIAS", "a@163.com", "").is_err());
    assert!(insert("collision", "ACCOUNT", "b@icloud.com", "ICLOUD").is_err());
    assert!(insert("empty", "ACCOUNT", "unused@icloud.com", "").is_err());
    assert!(db
        .execute(
            "UPDATE mail_address SET email_key='a@163.com' WHERE id='b'",
            []
        )
        .is_err());
    assert!(db
        .execute(
            "UPDATE mail_address SET account_service='DUCK' WHERE id='a'",
            []
        )
        .is_err());
    assert!(db.execute(
        "INSERT INTO mail_account(id,service,imap_host,imap_port,imap_login,folder,tls_enabled,created_at,updated_at)
         VALUES('net','ICLOUD','imap.mail.me.com',993,'other@icloud.com','INBOX',1,1,1)", []
    ).is_err());
}

#[cfg(windows)]
#[test]
fn protected_multipart_and_cursor_survive_reopen_in_a_different_directory() {
    let (dir, mailbox, owner, alias) = setup();
    ready(&mailbox, &owner, "IMAP");
    let raw = concat!(
        "From: test@example.test\r\nTo: note@duck.com\r\n",
        "MIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=m\r\n\r\n",
        "--m\r\nContent-Type: text/plain\r\n\r\nbody\r\n",
        "--m\r\nContent-Type: application/octet-stream\r\n",
        "Content-Disposition: attachment; filename=fixture.bin\r\n",
        "Content-Transfer-Encoding: base64\r\n\r\nAQID\r\n--m--\r\n"
    )
    .as_bytes();
    let sealed = vault::seal(raw, "test-msg").unwrap();
    {
        let db = mailbox.db().unwrap();
        db.execute(
            "INSERT INTO mail_message(id,account_id,alias_id,folder,uid_validity,uid,sender,subject,
             received_at,read_at,size_bytes,has_attachment,content_state,created_at,updated_at)
             VALUES('test-msg',?1,?2,'INBOX',45,53,'sender','fixture',4,5,?3,1,'COMPLETE',1,1)",
            params![owner, alias, raw.len()],
        ).unwrap();
        db.execute(
            "INSERT INTO mail_content(message_id,protected_mime,created_at,updated_at)
                    VALUES('test-msg',?,1,1)",
            [&sealed],
        )
        .unwrap();
    }
    let cancel = AtomicBool::new(false);
    mailbox.drain(Duration::ZERO, &cancel).unwrap();
    let target = tempfile::tempdir().unwrap();
    snapshot(
        dir.path(),
        Some(&mailbox),
        &target.path().join("mail.sqlite3"),
        &cancel,
        |_, _| {},
    )
    .unwrap();
    drop(mailbox);
    let new = Mailbox::open(target.path(), true, |_| {}).unwrap();
    let db = new.db().unwrap();
    let copied: Vec<u8> = db
        .query_row(
            "SELECT c.protected_mime FROM mail_content c JOIN mail_message m ON c.message_id=m.id
         JOIN mail_cursor p ON p.account_id=m.account_id AND p.folder=m.folder
         WHERE m.id='test-msg' AND m.alias_id=? AND m.read_at=5 AND m.has_attachment=1
           AND m.uid_validity=p.uid_validity AND p.next_uid=54",
            [&alias],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(copied, sealed);
    assert_eq!(vault::open(&copied, "test-msg").unwrap().as_slice(), raw);
}

#[test]
fn draining_rejects_new_work_without_cancelling_existing_tasks() {
    let (_dir, m, _, _) = setup();
    let cancel = AtomicBool::new(false);
    let active = m.enter().unwrap();
    let running = Arc::new(jobs::Control::default());
    m.jobs.lock().unwrap().insert(id(), running.clone());
    assert!(m.drain(Duration::ZERO, &cancel).is_err());
    assert!(!running.stopped());
    assert!(m.tick().is_err());
    assert!(m.handle(json!({"action":"snapshot"}), &NoFiles).is_err());
    // 已经进入的命令必须仍可把任务移交给工作线程。
    let child = m.enter().unwrap();
    drop(active);
    assert!(m.drain(Duration::ZERO, &cancel).is_err());
    drop(child);
    m.drain(Duration::ZERO, &cancel).unwrap();
    m.resume();
    assert!(m.tick().is_ok());
    cancel.store(true, Ordering::SeqCst);
    assert!(m.drain(Duration::from_secs(5), &cancel).is_err());
    m.resume();
    assert_eq!(super::snapshot(&m)["readOnly"], false);
}

#[test]
fn backup_includes_committed_wal_and_verification_never_recovers_live_jobs() {
    let (dir, m, owner, alias) = setup();
    ready(&m, &owner, "IMAP");
    let target = tempfile::tempdir().unwrap();
    let file = target.path().join("mail.sqlite3");
    let cancel = AtomicBool::new(false);
    assert!(snapshot(dir.path(), Some(&m), &file, &cancel, |_, _| {}).is_err());
    {
        let db = m.db().unwrap();
        db.execute_batch("PRAGMA journal_mode=WAL; PRAGMA wal_autocheckpoint=0;")
            .unwrap();
        db.execute(
            "UPDATE mail_address SET label='仅在 WAL 中' WHERE id=?",
            [&alias],
        )
        .unwrap();
        jobs::reserve(
            &db,
            Work::Receive {
                alias_id: alias.clone(),
            },
            &id(),
            0,
        )
        .unwrap();
    }
    assert!(
        dir.path()
            .join("mail.sqlite3-wal")
            .metadata()
            .unwrap()
            .len()
            > 32
    );
    m.drain(Duration::ZERO, &cancel).unwrap();
    let mut reported = (0, 0);
    snapshot(dir.path(), Some(&m), &file, &cancel, |done, total| {
        assert!(done >= reported.0 && done <= total);
        reported = (done, total);
    })
    .unwrap();
    assert_eq!(reported.0, file.metadata().unwrap().len());
    assert_eq!(reported.1, reported.0);
    assert_eq!(
        dir.path()
            .join("mail.sqlite3-wal")
            .metadata()
            .unwrap()
            .len(),
        0
    );
    verify(&file, false).unwrap();
    verify(&file, true).unwrap();
    let db = Connection::open_with_flags(&file, OpenFlags::SQLITE_OPEN_READ_ONLY).unwrap();
    assert_eq!(
        db.query_row("SELECT label FROM mail_address WHERE id=?", [alias], |r| {
            r.get::<_, String>(0)
        })
        .unwrap(),
        "仅在 WAL 中"
    );
    assert_eq!(
        db.query_row("SELECT state FROM mail_job", [], |r| r.get::<_, String>(0))
            .unwrap(),
        "RUNNING"
    );
}

#[test]
fn unopened_source_is_locked_until_released_and_never_created() {
    let (dir, m, _, _) = setup();
    let target = tempfile::tempdir().unwrap();
    let file = target.path().join("mail.sqlite3");
    let cancel = AtomicBool::new(false);
    let backup = || snapshot(dir.path(), None, &file, &cancel, |_, _| {});
    assert!(backup().is_err());
    assert!(!file.exists());
    drop(m);
    // 保留空闲 SQLite 连接，模拟重启时冷库仍有未归并 WAL。
    let other = Connection::open(dir.path().join("mail.sqlite3")).unwrap();
    other
        .execute_batch("PRAGMA journal_mode=WAL; UPDATE mail_address SET label='冷库'")
        .unwrap();
    let guard = backup().unwrap().unwrap();
    assert_eq!(
        dir.path()
            .join("mail.sqlite3-wal")
            .metadata()
            .unwrap()
            .len(),
        0
    );
    assert!(Mailbox::open(dir.path(), true, |_| {}).unwrap().read_only());
    drop(guard);
    assert!(!Mailbox::open(dir.path(), true, |_| {}).unwrap().read_only());
    let missing = tempfile::tempdir().unwrap();
    assert!(snapshot(missing.path(), None, &file, &cancel, |_, _| {}).is_err());
    assert!(!missing.path().join("mail.sqlite3").exists());
}

#[test]
fn old_reader_prevents_cleanup_until_wal_is_checkpointed() {
    let (dir, m, _, _) = setup();
    let target = tempfile::tempdir().unwrap();
    let file = target.path().join("mail.sqlite3");
    let cancel = AtomicBool::new(false);
    m.db()
        .unwrap()
        .execute_batch("PRAGMA journal_mode=WAL; PRAGMA busy_timeout=0;")
        .unwrap();
    let reader = Connection::open_with_flags(
        dir.path().join("mail.sqlite3"),
        OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    reader
        .execute_batch("BEGIN; SELECT * FROM mail_address;")
        .unwrap();
    m.db()
        .unwrap()
        .execute_batch("UPDATE mail_address SET label='新内容'")
        .unwrap();
    m.drain(Duration::ZERO, &cancel).unwrap();
    let backup = || snapshot(dir.path(), Some(&m), &file, &cancel, |_, _| {});
    assert!(backup().is_err());
    assert!(!file.exists());
    drop(reader);
    backup().unwrap();
    assert_eq!(
        dir.path()
            .join("mail.sqlite3-wal")
            .metadata()
            .unwrap()
            .len(),
        0
    );
}

#[test]
fn cancelled_snapshot_discards_only_its_own_partial_file() {
    let (dir, m, _, _) = setup();
    let target = tempfile::tempdir().unwrap();
    let file = target.path().join("mail.sqlite3");
    let cancel = AtomicBool::new(false);
    m.db()
        .unwrap()
        .execute_batch("CREATE TABLE padding AS SELECT zeroblob(3145728) AS payload")
        .unwrap();
    m.drain(Duration::ZERO, &cancel).unwrap();
    assert!(
        snapshot(dir.path(), Some(&m), &file, &cancel, |done, total| {
            if done > 0 && done < total {
                cancel.store(true, Ordering::SeqCst);
            }
        })
        .is_err()
    );
    assert!(cancel.load(Ordering::SeqCst));
    assert!(!file.exists());
    cancel.store(false, Ordering::SeqCst);
    std::fs::write(&file, b"keep").unwrap();
    assert!(snapshot(dir.path(), Some(&m), &file, &cancel, |_, _| {}).is_err());
    assert_eq!(std::fs::read(file).unwrap(), b"keep");
    m.resume();
    assert!(m.tick().is_ok());
}

#[test]
fn verify_rejects_missing_corrupt_wrong_schema_and_orphaned_data() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("mail.sqlite3");
    assert!(verify(&file, true).is_err());
    assert!(!file.exists());
    std::fs::write(&file, b"corrupt").unwrap();
    assert!(verify(&file, false).is_err());
    let file = dir.path().join("fake.sqlite3");
    Connection::open(&file)
        .unwrap()
        .execute_batch("PRAGMA user_version=10")
        .unwrap();
    assert!(verify(&file, true).is_err());
    let (dir, m, _, _) = setup();
    m.db()
        .unwrap()
        .execute_batch("PRAGMA foreign_keys=OFF; DELETE FROM mail_account;")
        .unwrap();
    assert!(verify(&dir.path().join("mail.sqlite3"), false).is_err());
}

#[test]
fn structurally_valid_sqlite_with_missing_mail_table_is_not_a_valid_mailbox() {
    let (dir, m, _, _) = setup();
    m.db()
        .unwrap()
        .execute_batch("DROP TABLE mail_auth")
        .unwrap();
    assert!(verify(&dir.path().join("mail.sqlite3"), true).is_err());
    let (dir, m, _, _) = setup();
    m.db()
        .unwrap()
        .execute_batch("UPDATE mail_receive_route SET active=0")
        .unwrap();
    assert!(verify(&dir.path().join("mail.sqlite3"), false).is_err());
}

#[test]
fn read_only_or_mismatched_mailboxes_cannot_supply_a_snapshot() {
    let (dir, m, _, _) = setup();
    let other = Mailbox::open(dir.path(), true, |_| {}).unwrap();
    let (unrelated, _, _, _) = setup();
    let dest = tempfile::tempdir().unwrap();
    let file = dest.path().join("mail.sqlite3");
    let cancel = AtomicBool::new(false);
    m.drain(Duration::ZERO, &cancel).unwrap();
    other.drain(Duration::ZERO, &cancel).unwrap();
    assert!(snapshot(dir.path(), Some(&other), &file, &cancel, |_, _| {}).is_err());
    assert!(snapshot(unrelated.path(), Some(&m), &file, &cancel, |_, _| {}).is_err());
    assert!(!file.exists());
}
