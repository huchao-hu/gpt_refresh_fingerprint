//! Offline replay with identical messages on versions with and without an iCloud direct address.
use super::*;
use crate::{
    jobs::{self, Reservation, Work},
    tests::{call, ready},
};
use std::{fmt::Write, time::Instant};

pub(super) fn transcript(start: u32, recipients: &[(String, bool)]) -> String {
    let ids = (start..start + recipients.len() as u32)
        .map(|n| n.to_string())
        .collect::<Vec<_>>()
        .join(" ");
    let mut wire = format!("* SEARCH {ids}\r\na3 OK search\r\n");
    let mut tag = 4;
    for (offset, (to, body)) in recipients.iter().enumerate() {
        let uid = start + offset as u32;
        let header =
            format!("To: {to}\r\nFrom: Demo <team@example.test>\r\nSubject: Receipt {uid}\r\n\r\n");
        let raw = format!("{header}Offline message {uid}\r\n");
        write!(wire, "* 1 FETCH (UID {uid} RFC822.SIZE {} BODY[HEADER.FIELDS (TO SUBJECT)]<0> {{{}}}\r\n{header})\r\na{tag} OK headers\r\n",raw.len(),header.len()).unwrap();
        tag += 1;
        if *body {
            write!(
                wire,
                "* 1 FETCH (BODY[]<0> {{{}}}\r\n{raw} UID {uid})\r\na{tag} OK body\r\n",
                raw.len()
            )
            .unwrap();
            tag += 1;
        }
    }
    wire
}

fn timed(name: &str, rounds: usize, mut run: impl FnMut(usize)) {
    let mut times = Vec::new();
    for i in 0..rounds {
        let now = Instant::now();
        run(i);
        times.push(now.elapsed().as_secs_f64() * 1000.);
    }
    times.sort_by(f64::total_cmp);
    println!(
        "{name} n={rounds} median_ms={:.3} p95_ms={:.3}",
        times[rounds / 2],
        times[(rounds * 95).div_ceil(100) - 1]
    );
}

#[test]
#[ignore = "offline: 750 iCloud aliases, 37,500 messages and incremental IMAP replay"]
fn unified_inbox_benchmark() {
    let dir = tempfile::tempdir().unwrap();
    let (m, a) = seed_unified(dir.path());
    replay_unified(m, a);
}

#[test]
#[ignore = "offline: compare the same 750 aliases and 37,500 messages before and after a SQLite backup"]
fn migration_inbox_benchmark() {
    use std::{sync::atomic::AtomicBool, time::Duration};
    let origin = tempfile::tempdir().unwrap();
    let target = tempfile::tempdir().unwrap();
    let path = target.path().join("mail.sqlite3");
    let (m, account) = seed_unified(origin.path());
    let cancel = AtomicBool::new(false);
    m.drain(Duration::ZERO, &cancel).unwrap();
    let mut bytes = 0;
    let now = Instant::now();
    crate::migration::snapshot(origin.path(), Some(&m), &path, &cancel, |done, _| {
        bytes = done
    })
    .unwrap();
    let elapsed = now.elapsed();
    assert_eq!(bytes, path.metadata().unwrap().len());
    drop(m);
    let start = Instant::now();
    crate::migration::verify(&path, true).unwrap();
    println!(
        "backup_bytes={bytes} backup_and_check={elapsed:?} restart_check={:?}",
        start.elapsed()
    );

    // 两次重开同一批数据。收件会写入游标及邮件，分别在源库和快照上回放一次。
    for (name, dir) in [("source", origin.path()), ("destination", target.path())] {
        let start = Instant::now();
        let mailbox = Mailbox::open(dir, true, |_| {}).unwrap();
        assert!(!mailbox.read_only());
        println!("{name} open={:?}", start.elapsed());
        replay_unified(mailbox, account.clone());
    }
}

fn seed_unified(path: &std::path::Path) -> (Arc<Mailbox>, String) {
    let m = Mailbox::open(path, true, |_| {}).unwrap();
    let a = call(
        &m,
        json!({"action":"saveAccount","service":"ICLOUD","email":"main@icloud.com"}),
    )["id"]
        .as_str()
        .unwrap()
        .to_owned();
    ready(&m, &a, "IMAP");
    {
        let mut db = m.db().unwrap();
        let tx = db.transaction().unwrap();
        tx.execute_batch("CREATE TEMP TABLE n AS WITH RECURSIVE x(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM x WHERE i<37500) SELECT i FROM x;
            INSERT INTO mail_address(id,kind,email,email_key,label,created_at,updated_at)
            SELECT 'addr'||i,'ALIAS','box'||i||'@icloud.com','box'||i||'@icloud.com','label'||i,i,i FROM n WHERE i<=750;").unwrap();
        tx.execute("INSERT INTO mail_alias(id,account_id,service,created_at,updated_at) SELECT 'addr'||i,?,'ICLOUD',i,i FROM n WHERE i<=750",[&a]).unwrap();
        tx.execute("INSERT INTO mail_message(id,account_id,alias_id,folder,uid_validity,uid,sender,subject,received_at,size_bytes,has_attachment,content_state,created_at,updated_at)
            SELECT 'm'||i,?,'addr'||(1+(i-1)%750),'INBOX',45,i,'Team','message '||i,i,200,0,'UNREADABLE',i,i FROM n",[&a]).unwrap();
        tx.execute("UPDATE mail_cursor SET next_uid=37501", [])
            .unwrap();
        tx.commit().unwrap();
    }
    (m, a)
}

fn replay_unified(m: Arc<Mailbox>, a: String) {
    timed("snapshot750", 21, |_| {
        std::hint::black_box(serde_json::to_vec(&call(&m, json!({"action":"snapshot"}))).unwrap());
    });
    timed("switch50", 100, |i| {
        let ids = (1 + i % 15 * 50..=50 + i % 15 * 50)
            .map(|n| format!("addr{n}"))
            .collect::<Vec<_>>();
        let page = call(
            &m,
            json!({"action":"messages","aliasId":ids[i%50],"limit":50}),
        );
        assert_eq!(page["total"], 50);
        let unread = call(&m, json!({"action":"unreadCounts","aliasIds":ids}));
        std::hint::black_box(serde_json::to_vec(&(page, unread)).unwrap());
    });
    let mut start = 37501;
    for (name, size, n) in [("empty", 0, 21), ("sync125", 125, 7), ("sync1000", 1000, 3)] {
        let recipients = (0..size)
            .map(|i| (format!("box{}@icloud.com", 1 + i % 750), true))
            .collect::<Vec<_>>();
        timed(name, n, |_| {
            let Reservation::Started(job) = jobs::reserve(
                &m.db().unwrap(),
                Work::Receive {
                    alias_id: "addr1".into(),
                },
                &id(),
                0,
            )
            .unwrap() else {
                panic!()
            };
            let (session, output) =
                imap::tests::open_at(start + size, &transcript(start, &recipients));
            let mut report = Report::default();
            m.receive_with(&job, &mut report, |_, _, _, _| Ok(session))
                .unwrap();
            assert_eq!(report.added, size);
            assert_eq!(
                String::from_utf8(output.take())
                    .unwrap()
                    .matches("UID SEARCH")
                    .count(),
                usize::from(size > 0)
            );
            m.finish(&job, report, Ok(())).unwrap();
            start += size;
        });
    }
    // 比较同样 125 封原始投递。v8 只保存可识别的 102 封，v9 还要保护并写入 21 封直收。
    let direct = {
        let db = m.db().unwrap();
        db.execute(
            "UPDATE mail_address SET state='DISABLED' WHERE id='addr749'",
            [],
        )
        .unwrap();
        db.execute(
            "UPDATE mail_address SET deleted_at=1 WHERE id='addr750'",
            [],
        )
        .unwrap();
        db.query_row(
            "SELECT EXISTS(SELECT 1 FROM mail_alias WHERE id=account_id AND account_id=?)",
            [&a],
            |r| r.get::<_, bool>(0),
        )
        .unwrap()
    };
    let mixed = (0..125)
        .map(|i| match i {
            0..=17 => ("main@icloud.com".into(), direct),
            18..=20 => ("unknown@icloud.com, main@icloud.com".into(), direct),
            21..=22 => (format!("box{}@icloud.com, main@icloud.com", i + 728), false),
            _ => (format!("box{}@icloud.com, main@icloud.com", i), true),
        })
        .collect::<Vec<_>>();
    let expected = if direct { 123 } else { 102 };
    println!("mixed125 archived={expected} per round");
    timed("mixed125", 7, |_| {
        let Reservation::Started(job) = jobs::reserve(
            &m.db().unwrap(),
            Work::Receive {
                alias_id: if direct { a.clone() } else { "addr1".into() },
            },
            &id(),
            0,
        )
        .unwrap() else {
            panic!()
        };
        let (session, output) = imap::tests::open_at(start + 125, &transcript(start, &mixed));
        let mut report = Report::default();
        m.receive_with(&job, &mut report, |_, _, _, _| Ok(session))
            .unwrap();
        assert_eq!(report.added, expected);
        assert_eq!(
            report.counts.get(&a).copied().unwrap_or_default(),
            expected - 102
        );
        assert_eq!(
            String::from_utf8(output.take())
                .unwrap()
                .matches("UID SEARCH")
                .count(),
            1
        );
        m.finish(&job, report, Ok(())).unwrap();
        start += 125;
    });
    let key: String = m.db().unwrap().query_row("SELECT id FROM mail_message WHERE alias_id='addr1' AND content_state='COMPLETE' ORDER BY uid DESC LIMIT 1",[],|r|r.get(0)).unwrap();
    timed("detail", 51, |_| {
        let data = call(
            &m,
            json!({"action":"detail","aliasId":"addr1","messageId":key}),
        );
        assert!(data["body"].as_str().unwrap().contains("Offline message"));
    });
}

fn seed_direct_history(m: &Mailbox, source: &str, target: &str) {
    let mut db = m.db().unwrap();
    let tx = db.transaction().unwrap();
    tx.execute_batch("WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<750)
        INSERT INTO mail_address(id,kind,email,email_key,label,created_at,updated_at)
        SELECT 'addr'||i,'ALIAS','box'||i||'@icloud.com','box'||i||'@icloud.com','label'||i,i,i FROM n").unwrap();
    tx.execute("INSERT INTO mail_alias(id,account_id,service,created_at,updated_at) SELECT id,?,'ICLOUD',created_at,updated_at FROM mail_address WHERE kind='ALIAS'", [source]).unwrap();
    {
        let mut insert=tx.prepare("INSERT INTO mail_message(id,account_id,alias_id,folder,uid_validity,uid,sender,subject,received_at,size_bytes,has_attachment,content_state,created_at,updated_at)
            VALUES(?1,?2,?3,'INBOX',45,?4,?5,?6,?4,?7,0,?8,?4,?4)").unwrap();
        let mut content=tx.prepare("INSERT INTO mail_content(message_id,protected_mime,created_at,updated_at) VALUES(?,?,1,1)").unwrap();
        for i in 0..37500 {
            let n = 1 + i % 750;
            let to = match i % 100 {
                0 => "work@163.com".to_owned(),
                1 => format!("box{n}@icloud.com, box{}@icloud.com", 1 + n % 750),
                _ => format!("box{n}@icloud.com"),
            };
            let raw=format!("To: {to}\r\nFrom: Demo <team@example.test>\r\nSubject: Test {i}\r\nMessage-ID: <{i}@example.test>\r\nDate: Sun, 20 Dec 2026 01:00:01 +0000\r\n\r\nDemo {i}\r\n");
            let meta = imap::mime::metadata(raw.as_bytes(), None, raw.len() as u32);
            let missing = i % 100 == 2;
            let mut save = |key: String, account: &str, alias: &str| {
                insert
                    .execute(params![
                        key,
                        account,
                        alias,
                        54 + i,
                        meta.sender,
                        meta.subject,
                        raw.len(),
                        if missing { "UNREADABLE" } else { "COMPLETE" }
                    ])
                    .unwrap();
                if !missing {
                    content
                        .execute(params![key, vault::seal(raw.as_bytes(), &key).unwrap()])
                        .unwrap();
                }
            };
            save(format!("m{i:05}"), target, target);
            if i % 100 == 3 {
                save(format!("old{i:05}"), source, &format!("addr{n}"));
            }
        }
    }
    tx.execute("UPDATE mail_cursor SET next_uid=37554", [])
        .unwrap();
    tx.commit().unwrap();
}

#[test]
#[ignore = "offline: protected 37,500 direct messages routed to 750 iCloud addresses"]
fn route_history_benchmark() {
    use std::time::Duration;
    let dir = tempfile::tempdir().unwrap();
    let m = Mailbox::open(dir.path(), true, |_| {}).unwrap();
    let a = unified_tests::account(&m, "ICLOUD", "source@icloud.com");
    let b = unified_tests::account(&m, storage::NETEASE, "work@163.com");
    seed_direct_history(&m, &a, &b);
    let preview = || {
        call(
            &m,
            json!({"action":"previewReceiveRoute","sourceId":a,"targetId":b}),
        )
    };
    timed("preview750", 21, |_| assert_eq!(preview()["count"], 750));
    let token = preview()["token"].clone();
    let start = Instant::now();
    let task = call(
        &m,
        json!({"action":"applyReceiveRoute","sourceId":a,"targetId":b,"requestId":id(),"token":token}),
    );
    assert_eq!(
        crate::routing::receiver(&m.db().unwrap(), "addr1").unwrap(),
        b
    );
    println!("active_ms={:.3}", start.elapsed().as_secs_f64() * 1000.);
    let status = || {
        call(
            &m,
            json!({"action":"receiveRouteStatus","routeId":task["id"]}),
        )
    };
    while status()["checked"] == 0 {
        assert!(start.elapsed() < Duration::from_secs(30), "{}", status());
        std::thread::sleep(Duration::from_millis(4));
    }
    println!(
        "first_batch_ms={:.3}",
        start.elapsed().as_secs_f64() * 1000.
    );
    timed("open_during_archive", 100, |i| {
        let page = call(
            &m,
            json!({"action":"messages","aliasId":format!("addr{}",1+i%750),"limit":50}),
        );
        std::hint::black_box(serde_json::to_vec(&page).unwrap());
    });
    let result = loop {
        let t = status();
        if t["state"] == "DONE" {
            break t;
        }
        assert!(
            t["state"] != "FAILED" && start.elapsed() < Duration::from_secs(240),
            "{t}"
        );
        std::thread::sleep(Duration::from_millis(30));
    };
    println!(
        "total_ms={:.3} checked={} moved={} merged={} kept={}",
        start.elapsed().as_secs_f64() * 1000.,
        result["checked"],
        result["moved"],
        result["merged"],
        result["kept"]
    );
    assert_eq!(result["checked"], 37500);
    assert_eq!(result["moved"], 36375);
    assert_eq!(result["merged"], 375);
    assert_eq!(result["ambiguous"], 375);
    assert_eq!(result["missing"], 375);
    assert_eq!(
        call(&m, json!({"action":"messages","aliasId":b}))["total"],
        1125
    );
    for account in [&a, &b] {
        assert_eq!(
            cursor(&m.db().unwrap(), account, "INBOX")
                .unwrap()
                .unwrap()
                .next,
            37554
        );
    }
    let items = (1..=500)
        .map(|i| json!({"id":format!("addr{i}"),"revision":1}))
        .collect::<Vec<_>>();
    timed("removal_preview500", 7, |_| {
        let v = call(&m, json!({"action":"aliasRemovalPreview","items":items}));
        assert_eq!(v["items"].as_array().unwrap().len(), 500);
    });
}
