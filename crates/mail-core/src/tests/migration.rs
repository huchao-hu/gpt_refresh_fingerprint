use super::*;
use crate::migration::{snapshot, verify};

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
