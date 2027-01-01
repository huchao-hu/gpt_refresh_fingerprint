use super::*;
use crate::{
    id,
    jobs::{self, Report, Reservation, Work},
    now,
    tests::{ready, setup},
};
use std::io::Cursor;

struct Script(Cursor<Vec<u8>>, Vec<u8>);
impl Read for Script {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        self.0.read(bytes)
    }
}
impl Write for Script {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.1.write(bytes)
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
fn message(t: i64, recipient: &str) -> (String, String) {
    let stamp = chrono::DateTime::from_timestamp_millis(t)
        .unwrap()
        .to_rfc2822();
    let header=format!("Received: from relay.test by mail.qq.com; {stamp}\r\nTo: {recipient}\r\nSubject: ChatGPT\r\nMessage-ID: <same@example.org>\r\n\r\n");
    let raw = format!("{header}Body\r\n");
    (header, raw)
}
fn client(response: &str) -> pop::Client<Script> {
    let input = format!("+OK\r\n+OK\r\n+OK\r\n{response}");
    pop::Client::login(
        Script(Cursor::new(input.into_bytes()), Vec::new()),
        "test",
        "dummy",
    )
    .unwrap()
}
fn feed(t: i64) -> String {
    let (h, raw) = message(t, "note@duck.com");
    format!(
        "+OK 1 100\r\n+OK 1 q1\r\n+OK\r\n{h}.\r\n+OK 1 {}\r\n+OK\r\n{raw}\r\n.\r\n+OK\r\n",
        raw.len()
    )
}

fn fallback(watch: &Watch<'_>, _: &str) -> Option<Hit> {
    watch
        .probe(&mut client(&feed(now() - 48_000)), &mut HashSet::new())
        .unwrap()
}

// QQ 可能将发件时间写入 INTERNALDATE，而投递顺序以最上方的 Received 为准。
fn delivery(uid: u32, to: &str, internal: i64, received: i64) -> String {
    let local = |ms| {
        chrono::DateTime::from_timestamp_millis(ms)
            .unwrap()
            .with_timezone(&chrono::FixedOffset::east_opt(8 * 3600).unwrap())
    };
    let header = format!(
        "Received: from relay.test by mx1.qq.com; {}\r\nTo: {to}\r\nDate: {}\r\nSubject: GPT {uid}\r\n\r\n",
        local(received).to_rfc2822(), local(internal).to_rfc2822()
    );
    let raw = format!("{header}Content\r\n");
    let tag = 4 + (uid - 54) * 2;
    format!(
        "* 1 FETCH (UID {uid} RFC822.SIZE {} INTERNALDATE \"{}\" BODY[HEADER.FIELDS (TO DATE SUBJECT RECEIVED)]<0> {{{}}}\r\n{header})\r\na{tag} OK header\r\n\
         * 1 FETCH (UID {uid} BODY[]<0> {{{}}}\r\n{raw})\r\na{} OK body\r\n",
        raw.len(), local(internal).format("%d-%b-%Y %H:%M:%S %z"), header.len(), raw.len(), tag + 1
    )
}

#[test]
fn pending_creation_cannot_advance_past_uncertain_delivery() {
    let (_dir, m, owner, child) = setup();
    ready(&m, &owner, "IMAP");
    ready(&m, &owner, "SERVICE");
    let Reservation::Started(job) = jobs::reserve(
        &m.db().unwrap(),
        Work::Receive { alias_id: child },
        &id(),
        0,
    )
    .unwrap() else {
        panic!()
    };
    let Reservation::Started(create) = jobs::reserve(
        &m.db().unwrap(),
        Work::Create {
            account_id: owner.clone(),
            label: "定时创建".into(),
            count: 1,
        },
        &id(),
        now(),
    )
    .unwrap() else {
        panic!()
    };
    m.db()
        .unwrap()
        .execute(
            "UPDATE mail_job_item SET state='SENDING' WHERE job_id=?",
            [&create.id],
        )
        .unwrap();
    let replies = format!(
        "* SEARCH 54\r\na3 OK search\r\n{}",
        delivery(54, "first@duck.com, owner@qq.com", now(), now())
    );
    let (session, commands) = imap::tests::open_at(55, &replies);
    let error = m
        .receive_with(&job, &mut Report::default(), |_, _, _, _| Ok(session))
        .unwrap_err();
    assert!(error.to_string().contains("已保留收件进度"));
    assert!(!String::from_utf8(commands.take())
        .unwrap()
        .contains("BODY.PEEK[]"));
    assert_eq!(
        super::super::cursor(&m.db().unwrap(), &owner, "INBOX")
            .unwrap()
            .unwrap()
            .next,
        54
    );
}

#[test]
fn new_address_created_while_checking_mail_receives_its_first_message() {
    use crate::{provider::Created, tests::call};
    use serde_json::json;
    for (service, email) in [
        ("DUCK", "first@duck.com"),
        (crate::storage::NETEASE, "first@duck.com"),
        ("ICLOUD", "first@icloud.com"),
    ] {
        let (_dir, m, alias) = crate::receive::tests::wait_mailbox(service);
        let owner = call(&m, json!({"action":"snapshot"}))["accounts"][0]["id"]
            .as_str()
            .unwrap()
            .to_owned();
        ready(&m, &owner, "SERVICE");
        let Reservation::Started(receive) = jobs::reserve(
            &m.db().unwrap(),
            Work::Receive {
                alias_id: alias.clone(),
            },
            &id(),
            0,
        )
        .unwrap() else {
            panic!()
        };
        let t = now();
        let replies = format!(
            "* SEARCH 54\r\na3 OK search\r\n{}",
            delivery(54, email, t, t)
        );
        let (session, _) = imap::tests::open_at(55, &replies);
        let mut report = Report::default();
        m.receive_with(&receive, &mut report, |_, _, _, _| {
            // 收件已经读取地址索引，此时定时任务完成新地址的入库。
            let Reservation::Started(create) = jobs::reserve(
                &m.db().unwrap(),
                Work::Create {
                    account_id: owner.clone(),
                    label: "定时创建".into(),
                    count: 1,
                },
                &id(),
                t,
            )
            .unwrap() else {
                panic!()
            };
            let mut created = Report::default();
            let result = m.run_batch(&create, &mut created, |_| {
                Ok(Created {
                    email: email.into(),
                    remote: "first".into(),
                    state: "ACTIVE",
                })
            });
            assert!(result.is_ok());
            m.finish(&create, created, result).unwrap();
            Ok(session)
        })
        .unwrap();
        assert_eq!(report.added, 1, "{service}");
        let db = m.db().unwrap();
        assert!(db.prepare("SELECT 1 FROM mail_message m JOIN mail_address d ON m.alias_id=d.id WHERE m.uid=54 AND d.email=? AND m.account_id=?").unwrap().exists(params![email,owner]).unwrap());
    }
}

#[test]
fn direct_and_forwarded_recipients_do_not_end_each_others_wait() {
    use crate::tests::call;
    use serde_json::json;
    for (service, address) in [
        ("DUCK", "owner@qq.com"),
        (crate::storage::NETEASE, "owner@163.com"),
    ] {
        let (_dir, m, original) = crate::receive::tests::wait_mailbox(service);
        let snapshot = call(&m, json!({"action":"snapshot"}));
        let owner = snapshot["accounts"][0]["id"].as_str().unwrap();
        let child = if service == "DUCK" {
            original
        } else {
            call(
                &m,
                json!({"action":"saveAlias","accountId":owner,"email":"note@duck.com"}),
            )["id"]
                .as_str()
                .unwrap()
                .to_string()
        };
        let t = now() / 1000 * 1000;
        let Reservation::Started(job) = jobs::reserve(
            &m.db().unwrap(),
            Work::Wait {
                alias_id: owner.into(),
                started_at: t,
            },
            &id(),
            0,
        )
        .unwrap() else {
            panic!()
        };
        let replies = format!(
            "* SEARCH 54 55\r\na3 OK search\r\n{}{}",
            delivery(
                54,
                &format!("note@duck.com\r\nDelivered-To: {address}"),
                t,
                t
            ),
            delivery(55, address, t, t)
        );
        let (session, _) = imap::tests::open_at(56, &replies);
        let mut report = Report::default();
        m.receive_with(&job, &mut report, |_, _, _, _| Ok(session))
            .unwrap();
        assert_eq!(report.added, 2);
        assert_eq!(report.wait.unwrap().matched, 1);
        for (alias, subject) in [(owner, "GPT 55"), (child.as_str(), "GPT 54")] {
            let list =
                crate::receive::messages(&m.db().unwrap(), alias, None, "", true, true, (0, 10))
                    .unwrap();
            assert_eq!(list["total"], 1);
            assert_eq!(list["items"][0]["subject"], subject);
        }
    }
}

#[test]
fn pop_direct_watch_skips_forwarded_unknown_and_conflicting_recipients() {
    let (_dir, m, account, _child) = setup();
    ready(&m, &account, "IMAP");
    let t = now();
    let Reservation::Started(job) = jobs::reserve(
        &m.db().unwrap(),
        Work::Wait {
            alias_id: account.clone(),
            started_at: t,
        },
        &id(),
        0,
    )
    .unwrap() else {
        panic!()
    };
    let db = m.db().unwrap();
    let inbox = Inbox {
        cfg: super::super::settings(&db, &account).unwrap(),
        current: super::super::cursor(&db, &account, "INBOX")
            .unwrap()
            .unwrap(),
        aliases: Arc::new(
            AddressBook::load(
                &db,
                &account,
                &super::super::settings(&db, &account).unwrap(),
            )
            .unwrap(),
        ),
    };
    drop(db);
    let watch = Watch::new(&m, &job, job.wait().unwrap(), &inbox);
    for to in [
        "note@duck.com",
        "gone@duck.com",
        "note@duck.com, gone@duck.com",
    ] {
        let (header, _) = message(t, &format!("owner@qq.com\r\nX-Original-To: {to}"));
        let parsed = imap::mime::metadata(header.as_bytes(), None, 0);
        assert!(watch.target(&parsed).is_none());
    }
    let (header, raw) = message(t, "owner@qq.com");
    let direct = format!(
        "+OK 1 100\r\n+OK 1 q1\r\n+OK\r\n{header}.\r\n+OK 1 {}\r\n+OK\r\n{raw}.\r\n+OK\r\n",
        raw.len()
    );
    let hit = watch
        .probe(&mut client(&direct), &mut HashSet::new())
        .unwrap();
    assert_eq!(hit, Some((account, true)));
}

#[test]
fn qq_delivery_orders_by_receipt_and_keeps_original_date_in_detail() {
    let (_dir, m, alias) = crate::receive::tests::wait_mailbox("DUCK");
    let work = Work::Receive {
        alias_id: alias.clone(),
    };
    let Reservation::Started(job) = jobs::reserve(&m.db().unwrap(), work, &id(), 0).unwrap() else {
        panic!()
    };
    // 23:04:38 发出的邮件直到 23:11:59 才送达，晚于 23:07:16 发出的邮件。
    let sent = 1_798_124_678_000_i64;
    let replies = format!(
        "* SEARCH 54 55\r\na3 OK search\r\n{}{}",
        delivery(54, "note@duck.com", sent + 158_000, sent + 163_000),
        delivery(55, "note@duck.com", sent, sent + 441_000)
    );
    let (session, _) = imap::tests::open_at(56, &replies);
    m.receive_with(&job, &mut Report::default(), |_, _, _, _| Ok(session))
        .unwrap();
    let list = |gpt, offset| {
        crate::receive::messages(&m.db().unwrap(), &alias, None, "", false, gpt, (offset, 1))
            .unwrap()
    };
    for gpt in [false, true] {
        let first = list(gpt, 0);
        assert_eq!(first["total"], 2);
        assert_eq!(first["items"][0]["subject"], "GPT 55");
        assert_eq!(first["items"][0]["receivedAt"], sent + 441_000);
        assert_eq!(list(gpt, 1)["items"][0]["receivedAt"], sent + 163_000);
    }
    let first = list(false, 0);
    let key = first["items"][0]["id"].as_str().unwrap();
    let detail = m.detail(&alias, key).unwrap();
    assert!(detail["headers"]["date"]
        .as_str()
        .unwrap()
        .contains("23:04:38 +0800"));
    assert_eq!(list(false, 0)["items"][0]["id"], key);
}

#[test]
fn qq_delivery_summary_keeps_sent_date_without_downloading_oversize_body() {
    let (_dir, m, alias) = crate::receive::tests::wait_mailbox("DUCK");
    let work = Work::Receive {
        alias_id: alias.clone(),
    };
    let Reservation::Started(job) = jobs::reserve(&m.db().unwrap(), work, &id(), 0).unwrap() else {
        panic!()
    };
    let header = concat!(
        "Received: by mx.qq.com; Thu, 24 Dec 2026 23:11:59 +0800\r\n",
        "To: note@duck.com\r\nDate: Thu, 24 Dec 2026 23:04:38 +0800\r\n\r\n"
    );
    let replies = format!(
        "* SEARCH 54\r\na3 OK search\r\n* 1 FETCH (UID 54 RFC822.SIZE {} \
         BODY[HEADER.FIELDS (TO DATE RECEIVED)]<0> {{{}}}\r\n{header})\r\na4 OK header\r\n",
        imap::MAX_BYTES + 1,
        header.len()
    );
    let (session, sent) = imap::tests::open_at(55, &replies);
    m.receive_with(&job, &mut Report::default(), |_, _, _, _| Ok(session))
        .unwrap();
    assert!(!String::from_utf8(sent.take())
        .unwrap()
        .contains("BODY.PEEK[]"));
    let page =
        crate::receive::messages(&m.db().unwrap(), &alias, None, "", false, false, (0, 1)).unwrap();
    let item = &page["items"][0];
    assert_eq!(item["contentState"], "TOO_LARGE");
    assert_eq!(item["receivedAt"], 1_798_125_119_000_i64);
    let detail = m.detail(&alias, item["id"].as_str().unwrap()).unwrap();
    assert_eq!(detail["body"], "");
    assert_eq!(detail["headers"]["date"], "Thu, 24 Dec 2026 23:04:38 +0800");
}

#[test]
fn qq_delivery_wait_uses_receipt_even_when_internaldate_disagrees() {
    let (_dir, m, alias) = crate::receive::tests::wait_mailbox("DUCK");
    let start = now() / 1000 * 1000;
    let work = Work::Wait {
        alias_id: alias.clone(),
        started_at: start,
    };
    let Reservation::Started(job) = jobs::reserve(&m.db().unwrap(), work, &id(), 0).unwrap() else {
        panic!()
    };
    let replies = format!(
        "* SEARCH 54 55\r\na3 OK search\r\n{}{}",
        delivery(54, "note@duck.com", start, start - 61_000),
        delivery(55, "note@duck.com", start - 501_000, start - 60_000)
    );
    let (session, _) = imap::tests::open_at(56, &replies);
    let mut report = Report::default();
    m.receive_with(&job, &mut report, |_, _, _, _| Ok(session))
        .unwrap();
    assert_eq!(report.added, 2);
    assert_eq!(report.wait.unwrap().matched, 1);
    let list =
        crate::receive::messages(&m.db().unwrap(), &alias, None, "", true, false, (0, 10)).unwrap();
    assert_eq!(list["items"][0]["receivedAt"], start - 60_000);
    assert_eq!(list["items"][1]["receivedAt"], start - 61_000);
}

#[test]
fn qq_delivery_header_does_not_override_other_services() {
    for (service, to) in [
        ("ICLOUD", "note@icloud.com"),
        (crate::storage::NETEASE, "owner@163.com"),
    ] {
        let (_dir, m, alias) = crate::receive::tests::wait_mailbox(service);
        let work = Work::Receive {
            alias_id: alias.clone(),
        };
        let Reservation::Started(job) = jobs::reserve(&m.db().unwrap(), work, &id(), 0).unwrap()
        else {
            panic!()
        };
        let internal = 1_798_124_678_000_i64;
        let replies = format!(
            "* SEARCH 54\r\na3 OK search\r\n{}",
            delivery(54, to, internal, internal + 441_000)
        );
        let (session, _) = imap::tests::open_at(55, &replies);
        m.receive_with(&job, &mut Report::default(), |_, _, _, _| Ok(session))
            .unwrap();
        let list =
            crate::receive::messages(&m.db().unwrap(), &alias, None, "", false, false, (0, 10))
                .unwrap();
        assert_eq!(list["items"][0]["receivedAt"], internal, "{service}");
    }
}

#[test]
#[ignore = "real-time QQ supplementary checks with simulated network failures"]
fn qq_full_minute_supplement_has_five_checks_no_catch_up() {
    let started = std::time::Instant::now();
    let window = Window::new("target", now());
    let mut steps = Vec::new();
    assert!(schedule(&window, || {
        steps.push(started.elapsed().as_secs_f64());
        Err(io::ErrorKind::ConnectionReset.into())
    })
    .is_none());
    eprintln!("QQ supplemental checks at {steps:.3?}");
    assert_eq!(steps.len(), CHECKS.len());
    for (actual, second) in steps.into_iter().zip(CHECKS) {
        assert!((actual - second as f64).abs() < 1.);
    }
    assert!(window.remaining() <= Duration::from_millis(5100));
}

#[test]
fn qq_supplement_never_runs_for_icloud_163_or_other_folders() {
    use crate::receive::tests::wait_mailbox;
    for service in ["ICLOUD", crate::storage::NETEASE, "DUCK"] {
        let (_dir, m, alias) = wait_mailbox(service);
        if service == "DUCK" {
            let db = m.db().unwrap();
            db.execute_batch(
                "UPDATE mail_account SET folder='Archive';UPDATE mail_cursor SET folder='Archive'",
            )
            .unwrap();
        }
        let Reservation::Started(job) = jobs::reserve(
            &m.db().unwrap(),
            Work::Wait {
                alias_id: alias,
                started_at: now(),
            },
            &id(),
            0,
        )
        .unwrap() else {
            panic!()
        };
        let (session, _) = imap::tests::open_at(
            54,
            "* CAPABILITY IMAP4rev1 IDLE\r\na3 OK ready\r\n+ idling\r\n* BYE disconnected\r\n",
        );
        let called = std::sync::atomic::AtomicBool::new(false);
        let run = |_: &Watch<'_>, _: &str| {
            called.store(true, std::sync::atomic::Ordering::Relaxed);
            None
        };
        let result = m.receive_using(
            &job,
            &mut Report::default(),
            |_, _, _, _| Ok(session),
            Some(&run),
        );
        assert!(result.unwrap_err().to_string().contains("中断"));
        assert!(!called.load(std::sync::atomic::Ordering::Relaxed));
    }
}

#[test]
fn qq_denial_stops_retries_and_keeps_imap_available() {
    let w = Window::new("test", now() - 2_000);
    let mut count = 0;
    assert!(schedule(&w, || {
        count += 1;
        Err(io::ErrorKind::PermissionDenied.into())
    })
    .is_none());
    assert_eq!(count, 1);
    assert!(!w.closed());
    w.close();
    assert!(schedule(&w, || panic!("cancelled")).is_none());
}

#[test]
fn qq_bounded_tail_handles_reordered_uidls_and_skips_other_or_historical_bodies() {
    let (_dir, m, account, alias) = setup();
    ready(&m, &account, "IMAP");
    let Reservation::Started(job) = jobs::reserve(
        &m.db().unwrap(),
        Work::Wait {
            alias_id: alias.clone(),
            started_at: now(),
        },
        &id(),
        0,
    )
    .unwrap() else {
        panic!()
    };
    let db = m.db().unwrap();
    let mut cursor = super::super::cursor(&db, &account, "INBOX")
        .unwrap()
        .unwrap();
    cursor.initialized = now() - 20_000;
    db.execute(
        "UPDATE mail_cursor SET initialized_at=?",
        [cursor.initialized],
    )
    .unwrap();
    let inbox = Inbox {
        cfg: super::super::settings(&db, &account).unwrap(),
        current: cursor,
        aliases: Arc::new({
            let mut book = AddressBook::default();
            book.entries
                .insert("note@duck.com".into(), super::super::Address::Active(alias));
            book.entries.insert(
                "other@duck.com".into(),
                super::super::Address::Active("other".into()),
            );
            book
        }),
    };
    drop(db);
    let watch = Watch::new(&m, &job, job.wait().unwrap(), &inbox);
    let t = now();
    let mut input = String::from("+OK 100000 930000\r\n");
    for n in (100001 - TAIL..=100000).rev() {
        let (h, _) = match n {
            100000 => message(t, "other@duck.com"),
            99999 => message(t - 30_000, "note@duck.com"),
            99998 => message(t, "note@duck.com, other@duck.com"),
            _ => message(t - 200_000, "note@duck.com"),
        };
        input += &format!("+OK {n} uid-{n}\r\n+OK\r\n{h}.\r\n");
    }
    let mut seen = HashSet::new();
    assert!(watch
        .probe(&mut client(&input), &mut seen)
        .unwrap()
        .is_none());
    assert_eq!(seen.len(), TAIL as usize);
    // 邮件总数没变，旧的最后一封移位，新信插入倒数第二个位置。
    let (h, raw) = message(t, "note@duck.com");
    let replies=format!("+OK 100000 930000\r\n+OK 100000 uid-99999\r\n+OK 99999 new\r\n+OK\r\n{h}.\r\n+OK 99999 {}\r\n+OK\r\n{raw}.\r\n+OK reset\r\n",raw.len());
    assert!(watch
        .probe(&mut client(&replies), &mut seen)
        .unwrap()
        .is_some());
    assert_eq!(
        m.db()
            .unwrap()
            .query_row("SELECT count(*) FROM mail_message", [], |r| r
                .get::<_, u32>(0))
            .unwrap(),
        1
    );
}

#[test]
fn qq_parallel_waiters_are_joined_per_account_and_deliver_independently() {
    use crate::tests::call;
    use serde_json::json;
    let dir = tempfile::tempdir().unwrap();
    let m = Mailbox::open(dir.path(), true, |_| {}).unwrap();
    let mut tasks = Vec::new();
    for n in 0..8 {
        let owner = call(
            &m,
            json!({"action":"saveAccount","service":"DUCK","email":format!("a{n}@qq.com")}),
        );
        let account = owner["id"].as_str().unwrap();
        let alias = call(
            &m,
            json!({"action":"saveAlias","accountId":account,"email":format!("a{n}@duck.com")}),
        );
        let alias_id = alias["id"].as_str().unwrap().to_owned();
        ready(&m, account, "IMAP");
        let Reservation::Started(job) = jobs::reserve(
            &m.db().unwrap(),
            Work::Wait {
                alias_id: alias_id.clone(),
                started_at: now(),
            },
            &id(),
            0,
        )
        .unwrap() else {
            panic!()
        };
        tasks.push((job, alias_id, n));
    }
    let barrier = std::sync::Barrier::new(tasks.len());
    std::thread::scope(|scope| {
        for (job, alias_id, n) in &tasks {
            let m = &m;
            let barrier = &barrier;
            scope.spawn(move||{
                    let mut report=Report::default();
                    let (session,_)=imap::tests::open_at(54,"* CAPABILITY IMAP4rev1\r\na3 OK caps\r\n");
                    let check=|watch:&Watch<'_>,_:&str|{
                        barrier.wait();
                        let joined=jobs::reserve(&m.db().unwrap(),Work::Receive{alias_id:alias_id.clone()},&id(),0).unwrap();
                        assert!(matches!(joined,Reservation::Joined(key) if key==job.id));
                        let (h,raw)=message(now(),&format!("a{n}@duck.com"));
                        let wire=format!("+OK 1 200\r\n+OK 1 same-uidl\r\n+OK\r\n{h}.\r\n+OK 1 {}\r\n+OK\r\n{raw}.\r\n+OK reset\r\n",raw.len());
                        watch.probe(&mut client(&wire),&mut HashSet::new()).unwrap()
                    };
                    m.receive_using(job,&mut report,|_,_,_,_|Ok(session),Some(&check)).unwrap();
                    assert_eq!(report.counts[alias_id],1);
                });
        }
    });
    let db = m.db().unwrap();
    assert_eq!(
        db.query_row(
            "SELECT count(distinct account_id) FROM mail_message WHERE uid<0",
            [],
            |r| r.get::<_, u32>(0)
        )
        .unwrap(),
        8
    );
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM mail_cursor WHERE next_uid=54",
            [],
            |r| r.get::<_, u32>(0)
        )
        .unwrap(),
        8
    );
}

#[test]
fn qq_loopback_idle_pop_race_and_disconnects() {
    use std::{
        io::{BufRead, BufReader},
        net::TcpListener,
        sync::{mpsc, Mutex},
        thread,
        time::Instant,
    };
    for mode in ["pop", "imap", "race", "offline"] {
        let (_dir, m, account, alias) = setup();
        ready(&m, &account, "IMAP");
        let Reservation::Started(job) = jobs::reserve(
            &m.db().unwrap(),
            Work::Wait {
                alias_id: alias,
                started_at: now(),
            },
            &id(),
            0,
        )
        .unwrap() else {
            panic!()
        };
        let stamp = now() - 12_000;
        let timeout = Duration::from_secs(4);
        let (idle_tx, idle_rx) = mpsc::channel();
        let idle = Mutex::new(idle_rx);
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let imap_server = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            stream.set_read_timeout(Some(timeout)).unwrap();
            let mut stream = BufReader::new(stream);
            let (h, raw) = message(stamp, "note@duck.com");
            stream.get_mut().write_all(b"* OK test\r\n").unwrap();
            let mut first = true;
            let mut reached_idle = false;
            loop {
                let mut line = String::new();
                if !matches!(stream.read_line(&mut line),Ok(n) if n>0) {
                    break;
                }
                let tag = line.split_whitespace().next().unwrap();
                let reply = if line.contains(" LOGIN ") {
                    format!("{tag} OK logged in\r\n")
                } else if line.contains(" EXAMINE ") {
                    let next = if first { 54 } else { 55 };
                    first = false;
                    format!("* 4 EXISTS\r\n* OK [UIDVALIDITY 45] same\r\n* OK [UIDNEXT {next}] next\r\n{tag} OK examined\r\n")
                } else if line.contains(" CAPABILITY") {
                    format!("* CAPABILITY IMAP4rev1 IDLE\r\n{tag} OK caps\r\n")
                } else if line.contains(" IDLE") {
                    reached_idle = true;
                    stream.get_mut().write_all(b"+ listening\r\n").unwrap();
                    idle_tx.send(()).unwrap();
                    if mode == "offline" {
                        thread::sleep(Duration::from_millis(120));
                        break;
                    }
                    if mode == "pop" {
                        continue;
                    }
                    "* 5 EXISTS\r\n".to_owned()
                } else if line.trim() == "DONE" {
                    "a4 OK done\r\n".into()
                } else if line.contains(" UID SEARCH ") {
                    format!("* SEARCH 54\r\n{tag} OK search\r\n")
                } else if line.contains("HEADER.FIELDS") {
                    format!("* 1 FETCH (UID 54 RFC822.SIZE {} BODY[HEADER.FIELDS (TO)]<0> {{{}}}\r\n{h})\r\n{tag} OK header\r\n",raw.len(),h.len())
                } else if line.contains("BODY.PEEK[]") {
                    format!(
                        "* 1 FETCH (BODY[]<0> {{{}}}\r\n{raw} UID 54)\r\n{tag} OK body\r\n",
                        raw.len()
                    )
                } else {
                    panic!("unexpected IMAP command")
                };
                if stream.get_mut().write_all(reply.as_bytes()).is_err() {
                    break;
                }
            }
            assert!(reached_idle);
        });
        let socket = job
            .wait()
            .unwrap()
            .connect("127.0.0.1".into(), port, timeout, timeout)
            .unwrap();
        let session = imap::tests::loopback(socket);
        let mut report = Report::default();
        let start = Instant::now();
        let commands = Mutex::new(String::new());
        let runner = |watch: &Watch<'_>, _: &str| -> Option<Hit> {
            idle.lock().unwrap().recv_timeout(timeout).unwrap();
            if mode == "race" {
                return watch
                    .probe(&mut client(&feed(stamp)), &mut HashSet::new())
                    .unwrap();
            }
            if mode == "imap" {
                assert!(
                    watch
                        .probe(
                            &mut client("+OK 1 32\r\n+OK 1 test\r\n+OK\r\npartial"),
                            &mut HashSet::new()
                        )
                        .is_err()
                        || watch.stopped()
                );
                return None;
            }
            let server = TcpListener::bind("127.0.0.1:0").unwrap();
            let socket = watch
                .window
                .connect(
                    "127.0.0.1".into(),
                    server.local_addr().unwrap().port(),
                    timeout,
                    timeout,
                )
                .unwrap();
            let (mut peer, _) = server.accept().unwrap();
            peer.set_read_timeout(Some(timeout)).unwrap();
            if mode == "offline" {
                assert!(pop::Client::login(socket, "demo", "fixture").is_err());
                return None;
            }
            peer.write_all(format!("+OK\r\n+OK\r\n+OK\r\n{}", feed(stamp)).as_bytes())
                .unwrap();
            let mut pop = pop::Client::login(socket, "demo", "fixture").unwrap();
            let found = watch.probe(&mut pop, &mut HashSet::new()).unwrap();
            drop(pop);
            let _ = peer.read_to_string(&mut commands.lock().unwrap());
            found
        };
        let result = m.receive_using(&job, &mut report, |_, _, _, _| Ok(session), Some(&runner));
        imap_server.join().unwrap();
        assert!(
            start.elapsed() < Duration::from_secs(3),
            "socket still blocked {mode}"
        );
        if mode == "pop" {
            assert!(commands
                .lock()
                .unwrap()
                .ends_with("RETR 1\r\nRSET\r\nQUIT\r\n"));
        }
        assert_eq!(result.is_ok(), mode != "offline", "{mode}");
        let expected = u32::from(mode != "offline");
        assert_eq!(report.added, expected, "{mode}");
        assert_eq!(report.wait.unwrap().matched, expected);
        let db = m.db().unwrap();
        assert_eq!(
            db.query_row("SELECT count(*) FROM mail_content", [], |r| r
                .get::<_, u32>(0))
                .unwrap(),
            expected
        );
        assert!(db
            .query_row(
                "SELECT status='READY' FROM mail_auth WHERE channel='IMAP'",
                [],
                |r| r.get::<_, bool>(0)
            )
            .unwrap());
    }
}

#[test]
fn qq_pop_wakes_wait_without_advancing_imap_then_manual_merges() {
    let (_dir, m, account, alias) = setup();
    ready(&m, &account, "IMAP");
    let Reservation::Started(job) = jobs::reserve(
        &m.db().unwrap(),
        Work::Wait {
            alias_id: alias.clone(),
            started_at: now(),
        },
        &id(),
        0,
    )
    .unwrap() else {
        panic!()
    };
    let mut report = Report::default();
    let (session, _) = imap::tests::open_at(54, "* CAPABILITY IMAP4rev1\r\na3 OK capability\r\n");
    m.receive_using(&job, &mut report, |_, _, _, _| Ok(session), Some(&fallback))
        .unwrap();
    assert_eq!(report.added, 1);
    assert_eq!(report.wait.as_ref().unwrap().matched, 1);
    assert_eq!(report.gpt_counts[&alias], 1);
    assert_eq!(
        m.db()
            .unwrap()
            .query_row("SELECT next_uid FROM mail_cursor", [], |r| r
                .get::<_, u32>(0))
            .unwrap(),
        54
    );
    let key: String = m
        .db()
        .unwrap()
        .query_row("SELECT id FROM mail_message", [], |r| r.get(0))
        .unwrap();
    let raw = m.raw(&alias, &key).unwrap();
    assert!(m.detail(&alias, &key).unwrap()["body"]
        .as_str()
        .unwrap()
        .contains("Body"));
    m.finish(&job, report, Ok(())).unwrap();
    let original = job.id;
    let Reservation::Started(job) = jobs::reserve(
        &m.db().unwrap(),
        Work::Receive { alias_id: alias },
        &id(),
        0,
    )
    .unwrap() else {
        panic!()
    };
    let raw = std::str::from_utf8(&raw)
        .unwrap()
        .strip_suffix("\r\n")
        .unwrap();
    let header = &raw[..raw.find("\r\n\r\n").unwrap() + 4];
    let replies=format!("* SEARCH 54\r\na3 OK search\r\n* 1 FETCH (UID 54 RFC822.SIZE {} BODY[HEADER.FIELDS (TO)]<0> {{{}}}\r\n{header})\r\na4 OK header\r\n* 1 FETCH (BODY[]<0> {{{}}}\r\n{raw} UID 54)\r\na5 OK body\r\n",raw.len(),header.len(),raw.len());
    let (session, _) = imap::tests::open_at(55, &replies);
    let mut report = Report::default();
    m.receive_with(&job, &mut report, |_, _, _, _| Ok(session))
        .unwrap();
    assert_eq!(report.added, 0);
    assert_eq!(
        m.db()
            .unwrap()
            .query_row(
                "SELECT count(*) FROM mail_message WHERE uid=54 AND read_at>0 AND id=? AND receive_job_id=?",
                [key, original],
                |r| r.get::<_, u32>(0)
            )
            .unwrap(),
        1
    );
    assert_eq!(
        m.db()
            .unwrap()
            .query_row("SELECT next_uid FROM mail_cursor", [], |r| r
                .get::<_, u32>(0))
            .unwrap(),
        55
    );
}
