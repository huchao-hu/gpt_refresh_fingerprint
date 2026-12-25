use super::*;
use crate::{
    jobs::{self, Reservation, Work},
    tests::{call, ready},
};
use std::sync::Mutex;

fn account(m: &Arc<Mailbox>, service: &str, login: &str) -> String {
    let owner = if service == storage::NETEASE {
        m.add_163_with(
            login,
            String::new(),
            Zeroizing::new("fixture".into()),
            |_, _, _, _| Ok((45, 54)),
        )
        .unwrap()
    } else {
        let email = if service == "ICLOUD" {
            "registration@163.com"
        } else {
            login
        };
        let owner = call(
            m,
            json!({"action":"saveAccount","service":service,"email":email,"imapLogin":login}),
        );
        ready(m, owner["id"].as_str().unwrap(), "IMAP");
        owner
    };
    owner["id"].as_str().unwrap().to_owned()
}

fn alias(m: &Arc<Mailbox>, id: &str, email: &str) -> String {
    call(
        m,
        json!({"action":"saveAlias","accountId":id,"email":email}),
    )["id"]
        .as_str()
        .unwrap()
        .to_owned()
}

fn reserve(m: &Mailbox, work: Work) -> Job {
    let Reservation::Started(job) = jobs::reserve(&m.db().unwrap(), work, &id(), 0).unwrap() else {
        panic!("job joined unexpectedly")
    };
    job
}

#[test]
fn unified_backlog_counts_and_isolates_every_provider() {
    let dir = tempfile::tempdir().unwrap();
    let events = Arc::new(Mutex::new(Vec::new()));
    let out = Arc::clone(&events);
    let m = Mailbox::open(dir.path(), true, move |e| out.lock().unwrap().push(e)).unwrap();
    let accounts = [
        ("DUCK", "owner@qq.com"),
        (storage::NETEASE, "owner@163.com"),
        ("ICLOUD", "owner@icloud.com"),
    ]
    .map(|(s, l)| (account(&m, s, l), s, l));
    for (index, (a, s, l)) in accounts.iter().enumerate() {
        let domain = if *s == "ICLOUD" {
            "icloud.com"
        } else {
            "duck.com"
        };
        let addr = |tag: &str| format!("{tag}{index}@{domain}");
        let child = alias(&m, a, &addr("known"));
        let disabled = alias(&m, a, &addr("disabled"));
        let removed = alias(&m, a, &addr("removed"));
        {
            let db = m.db().unwrap();
            db.execute(
                "UPDATE mail_address SET state='DISABLED' WHERE id=?",
                [&disabled],
            )
            .unwrap();
            db.execute(
                "UPDATE mail_address SET deleted_at=1 WHERE id=?",
                [&removed],
            )
            .unwrap();
        }
        let messages = (0..125)
            .map(|i| match i {
                0..=17 => (l.to_string(), true),
                18..=20 => (format!("{l}, {}", addr("new")), true),
                21 => (format!("{l}, {}", addr("disabled")), false),
                22 => (format!("{l}, {}", addr("removed")), false),
                _ => (format!("{l}, {}", addr("known")), true),
            })
            .collect::<Vec<_>>();
        let job = reserve(
            &m,
            Work::Receive {
                alias_id: a.clone(),
            },
        );
        let joined = call(
            &m,
            json!({"action":"receive","aliasId":child,"requestId":id()}),
        );
        assert_eq!(joined["jobId"], job.id);
        assert_eq!(joined["joined"], true);
        let (session, cmd) = imap::tests::open_at(179, &bench::transcript(54, &messages));
        let mut report = Report::default();
        let started = std::time::Instant::now();
        m.receive_with(&job, &mut report, |_, login, _, folder| {
            assert_eq!((login, folder), (*l, "INBOX"));
            Ok(session)
        })
        .unwrap();
        let elapsed = started.elapsed();
        let sent = String::from_utf8(cmd.take()).unwrap();
        assert_eq!(sent.matches("UID SEARCH").count(), 1);
        assert_eq!(sent.matches("BODY.PEEK[]").count(), 123);
        assert_eq!((report.added, report.unmatched), (123, 0));
        assert_eq!((report.counts[a], report.counts[&child]), (21, 102));
        m.finish(&job, report, Ok(())).unwrap();
        let snapshot = call(&m, json!({"action":"snapshot"}));
        let receipt = &snapshot["jobs"][0]["progress"];
        for (key, value) in [
            ("checked", 125),
            ("added", 123),
            ("direct", 21),
            ("fallbackToDirect", 3),
            ("skippedDisabled", 1),
            ("skippedRemoved", 1),
            ("duplicates", 0),
        ] {
            assert_eq!(receipt[key], value, "{key} / {s} / {receipt}");
        }
        let emitted = events.lock().unwrap();
        let progress: Vec<_> = emitted
            .iter()
            .filter(|e| e["kind"] == "RECEIVE_PROGRESS" && e["jobId"] == job.id)
            .collect();
        assert!(!progress.is_empty());
        assert!(progress.len() as u128 <= 1 + elapsed.as_millis() / 250);
        let mut previous = 0;
        for event in &progress {
            assert_eq!(event["accountId"], *a);
            let checked = event["progress"]["checked"].as_u64().unwrap();
            assert_eq!(event["sequence"], checked);
            assert!(checked > previous && checked <= 125);
            previous = checked;
            assert!(!event.to_string().contains('@'));
        }
        println!(
            "{s} 125 messages, {} progress events in {} ms",
            progress.len(),
            elapsed.as_millis()
        );
        drop(emitted);
        let progress = |id: &str| cursor(&m.db().unwrap(), id, "INBOX").unwrap().unwrap().next;
        for (j, (other, _, _)) in accounts.iter().enumerate() {
            assert_eq!(progress(other), if j <= index { 179 } else { 54 });
        }
        let repeat = reserve(
            &m,
            Work::Receive {
                alias_id: child.clone(),
            },
        );
        let (empty, output) = imap::tests::open_at(179, "");
        let mut report = Report::default();
        m.receive_with(&repeat, &mut report, |_, _, _, _| Ok(empty))
            .unwrap();
        assert_eq!(report.added, 0);
        assert!(!String::from_utf8(output.take()).unwrap().contains("SEARCH"));
        m.finish(&repeat, report, Ok(())).unwrap();
    }
}

#[test]
fn concurrent_main_cards_have_separate_connections_and_cursors() {
    let dir = tempfile::tempdir().unwrap();
    let m = Mailbox::open(dir.path(), true, |_| {}).unwrap();
    let jobs = [
        ("DUCK", "a@qq.com"),
        (storage::NETEASE, "b@163.com"),
        ("ICLOUD", "c@icloud.com"),
    ]
    .map(|(service, login)| {
        let a = account(&m, service, login);
        let job = reserve(&m, Work::Receive { alias_id: a });
        m.register(&job).unwrap();
        (job, login)
    });
    let barrier = std::sync::Barrier::new(jobs.len());
    std::thread::scope(|scope| {
        for (i, (job, login)) in jobs.iter().enumerate() {
            let m = &m;
            let barrier = &barrier;
            scope.spawn(move || {
                let mut report = Report::default();
                let item = ((*login).to_owned(), true);
                let (session, _) = imap::tests::open_at(55, &bench::transcript(54, &[item]));
                let result = m.receive_with(job, &mut report, |_, _, _, _| {
                    barrier.wait();
                    if i == 0 {
                        m.cancel(&job.id).unwrap();
                    }
                    Ok(session)
                });
                result.unwrap();
                assert_eq!(report.added, u32::from(i != 0));
                m.finish(job, report, Ok(())).unwrap();
            });
        }
    });
    for (i, (job, _)) in jobs.iter().enumerate() {
        assert_eq!(
            cursor(&m.db().unwrap(), &job.account, "INBOX")
                .unwrap()
                .unwrap()
                .next,
            if i == 0 { 54 } else { 55 }
        );
        let page = call(&m, json!({"action":"messages","aliasId":job.account}));
        assert_eq!(page["total"], u32::from(i != 0));
    }
}

#[test]
fn sparse_backlog_crosses_empty_pages_and_honors_the_opening_upper_bound() {
    let (_dir, m, a, _) = crate::tests::setup();
    ready(&m, &a, "IMAP");
    let job = reserve(
        &m,
        Work::Receive {
            alias_id: a.clone(),
        },
    );
    // 三个空页后仅一封可见的信。服务器同时报告了一封本轮上界以后的新信。
    let start = 30054;
    let wire = bench::transcript(start, &[("owner@qq.com".into(), true)])
        .replace("SEARCH 30054", "SEARCH 30054 30055")
        .replace("a3 OK search", "a6 OK search")
        .replace("a4 OK headers", "a7 OK headers")
        .replace("a5 OK body", "a8 OK body");
    let wire=format!("* SEARCH\r\na3 OK search\r\n* SEARCH\r\na4 OK search\r\n* SEARCH\r\na5 OK search\r\n{wire}");
    let (session, cmd) = imap::tests::open_at(start + 1, &wire);
    let mut report = Report::default();
    m.receive_with(&job, &mut report, |_, _, _, _| Ok(session))
        .unwrap();
    let sent = String::from_utf8(cmd.take()).unwrap();
    assert_eq!(sent.matches("UID SEARCH UID").count(), 4);
    assert_eq!(sent.matches("BODY.PEEK[]").count(), 1);
    assert_eq!(report.progress.unwrap().checked, 1);
    assert_eq!(
        cursor(&m.db().unwrap(), &a, "INBOX").unwrap().unwrap().next,
        start + 1
    );
}

#[test]
fn waiting_for_child_archives_other_mail_without_stopping() {
    let (_dir, m, a, b) = crate::tests::setup();
    ready(&m, &a, "IMAP");
    let job = reserve(
        &m,
        Work::Wait {
            alias_id: b.clone(),
            started_at: now(),
        },
    );
    let items = [
        ("new@duck.com".to_owned(), true),
        ("note@duck.com".to_owned(), true),
        ("owner@qq.com".to_owned(), true),
    ];
    let (session, _) = imap::tests::open_at(57, &bench::transcript(54, &items));
    let mut report = Report::default();
    m.receive_with(&job, &mut report, |_, _, _, _| Ok(session))
        .unwrap();
    assert_eq!(report.wait.as_ref().unwrap().matched, 1);
    assert_eq!((report.counts[&a], report.counts[&b]), (1, 1));
    assert_eq!(
        cursor(&m.db().unwrap(), &a, "INBOX").unwrap().unwrap().next,
        56
    );
}

#[test]
fn legacy_icloud_conflict_blocks_download_even_after_normalization() {
    for state in ["ACTIVE", "DISABLED", "REMOVED"] {
        let dir = tempfile::tempdir().unwrap();
        let m = Mailbox::open(dir.path(), true, |_| {}).unwrap();
        let main = account(&m, "ICLOUD", "main@icloud.com");
        let conflict = alias(&m, &main, "child@icloud.com");
        let child = alias(&m, &main, "other@icloud.com");
        m.db().unwrap().execute("UPDATE mail_address SET state=CASE WHEN ?1='DISABLED' THEN 'DISABLED' ELSE 'ACTIVE' END, deleted_at=CASE WHEN ?1='REMOVED' THEN 1 ELSE 0 END WHERE id=?2",params![state,conflict]).unwrap();
        m.db()
            .unwrap()
            .execute(
                "UPDATE mail_account SET imap_login=' Child@iCloud.com ' WHERE id=?",
                [&main],
            )
            .unwrap();
        let job = reserve(&m, Work::Receive { alias_id: child });
        let (session, cmd) = imap::tests::open_at(
            55,
            &bench::transcript(54, &[("child@icloud.com".into(), false)]),
        );
        let err = m
            .receive_with(&job, &mut Report::default(), |_, _, _, _| Ok(session))
            .unwrap_err();
        assert!(
            err.to_string().contains(storage::CONFLICTING_LOGIN),
            "{err}"
        );
        assert!(!String::from_utf8(cmd.take())
            .unwrap()
            .contains("BODY.PEEK[]"));
        assert_eq!(
            cursor(&m.db().unwrap(), &main, "INBOX")
                .unwrap()
                .unwrap()
                .next,
            54
        );
    }
}

#[test]
fn empty_manual_scan_does_not_read_the_alias_index_or_request_mail() {
    let (_dir, m, main, _) = crate::tests::setup();
    ready(&m, &main, "IMAP");
    let job = reserve(
        &m,
        Work::Receive {
            alias_id: main.clone(),
        },
    );
    // 隔离故障注入。如果空收件仍准备地址查询，会因缺少索引字段失败。
    m.db()
        .unwrap()
        .execute_batch("CREATE TEMP TABLE mail_alias(no_index INTEGER)")
        .unwrap();
    let (session, cmd) = imap::tests::open_at(54, "");
    let mut report = Report::default();
    m.receive_with(&job, &mut report, |_, _, _, _| Ok(session))
        .unwrap();
    assert_eq!(report.progress.unwrap().checked, 0);
    let sent = String::from_utf8(cmd.take()).unwrap();
    assert!(!sent.contains("UID SEARCH") && !sent.contains("UID FETCH"));
    assert_eq!(
        cursor(&m.db().unwrap(), &main, "INBOX")
            .unwrap()
            .unwrap()
            .next,
        54
    );
}

#[test]
fn manual_receive_interrupts_blocking_socket_without_a_minute_limit() {
    use std::{
        io::Read,
        net::TcpListener,
        time::{Duration, Instant},
    };
    let (_dir, m, main, _) = crate::tests::setup();
    ready(&m, &main, "IMAP");
    let job = reserve(&m, Work::Receive { alias_id: main });
    m.register(&job).unwrap();
    let window = job.manual_connection().unwrap();
    assert!(job.wait().is_none());
    assert_eq!(window.remaining(), Duration::MAX);
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let mut socket = window
        .connect(
            "127.0.0.1".into(),
            server.local_addr().unwrap().port(),
            Duration::from_secs(3),
            Duration::from_secs(8),
        )
        .unwrap();
    let _peer = server.accept().unwrap();
    let start = Instant::now();
    std::thread::scope(|scope| {
        scope.spawn(|| {
            std::thread::sleep(Duration::from_millis(50));
            m.cancel(&job.id).unwrap();
        });
        assert_eq!(
            socket.read(&mut [0]).unwrap_err().kind(),
            std::io::ErrorKind::ConnectionAborted
        );
    });
    assert!(start.elapsed() < Duration::from_secs(2));
}

#[test]
fn manual_cancel_wins_over_connection_failure_and_releases_reservation() {
    let (_dir, m, main, _) = crate::tests::setup();
    ready(&m, &main, "IMAP");
    let job = reserve(
        &m,
        Work::Receive {
            alias_id: main.clone(),
        },
    );
    m.register(&job).unwrap();
    let mut report = Report::default();
    let outcome = m.receive_with(
        &job,
        &mut report,
        |_, _, _, _| -> std::result::Result<imap::Session, String> {
            m.cancel(&job.id).unwrap();
            Err("连接已被中断".into())
        },
    );
    m.finish(&job, report, outcome).unwrap();
    let data = call(&m, json!({"action":"snapshot"}));
    assert_eq!(data["jobs"][0]["state"], "CANCELLED");
    assert_eq!(
        cursor(&m.db().unwrap(), &main, "INBOX")
            .unwrap()
            .unwrap()
            .next,
        54
    );
    let retry = reserve(&m, Work::Receive { alias_id: main });
    assert_ne!(retry.id, job.id);
}

#[test]
fn summary_write_failure_recovers_without_leaving_a_phantom_running_job() {
    let (_dir, m, main, _) = crate::tests::setup();
    ready(&m, &main, "IMAP");
    let job = reserve(
        &m,
        Work::Receive {
            alias_id: main.clone(),
        },
    );
    m.register(&job).unwrap();
    let (session, _) =
        imap::tests::open_at(55, &bench::transcript(54, &[("owner@qq.com".into(), true)]));
    let mut report = Report::default();
    m.receive_with(&job, &mut report, |_, _, _, _| Ok(session))
        .unwrap();
    m.db().unwrap().execute_batch("CREATE TEMP TRIGGER fail_summary BEFORE UPDATE OF state ON mail_job WHEN NEW.state='SUCCEEDED' BEGIN SELECT RAISE(ABORT,'full'); END;").unwrap();
    m.finish(&job, report, Ok(())).unwrap();
    let data = call(&m, json!({"action":"snapshot"}));
    assert_eq!(data["jobs"][0]["state"], "INTERRUPTED");
    assert!(data["jobs"][0]["progress"].is_null());
    assert_eq!(
        cursor(&m.db().unwrap(), &main, "INBOX")
            .unwrap()
            .unwrap()
            .next,
        55
    );
    let retry = reserve(&m, Work::Receive { alias_id: main });
    assert_ne!(retry.id, job.id);
}

#[test]
fn qq_pop_after_late_registration_pairs_once_without_moving_or_reviving_direct_mail() {
    for delete in [false, true] {
        let (_dir, m, a, _) = crate::tests::setup();
        ready(&m, &a, "IMAP");
        let to = "new@duck.com, owner@qq.com";
        let raw=format!("To: {to}\r\nFrom: Demo <team@example.test>\r\nSubject: Receipt 54\r\n\r\nOffline message 54\r\n");
        let job = reserve(
            &m,
            Work::Receive {
                alias_id: a.clone(),
            },
        );
        let (session, _) = imap::tests::open_at(55, &bench::transcript(54, &[(to.into(), true)]));
        let mut report = Report::default();
        m.receive_with(&job, &mut report, |_, _, _, _| Ok(session))
            .unwrap();
        m.finish(&job, report, Ok(())).unwrap();
        let id = call(&m, json!({"action":"messages","aliasId":a}))["items"][0]["id"].clone();
        if delete {
            call(
                &m,
                json!({"action":"deleteMessages","aliasId":a,"messageIds":[id]}),
            );
        } else {
            call(&m, json!({"action":"detail","aliasId":a,"messageId":id}));
        }
        let b = alias(&m, &a, "new@duck.com");
        let mut db = m.db().unwrap();
        let tx = db.transaction().unwrap();
        let archive = Archive {
            account: &a,
            alias: &b,
            folder: "INBOX",
            validity: 45,
            qq: true,
        };
        let mut meta = imap::mime::metadata(raw.as_bytes(), None, raw.len() as u32);
        meta.content_state = "COMPLETE".into();
        let store = |src| {
            let mut original = Original::new();
            original.protect(raw.as_bytes(), true).unwrap();
            archive.store(&tx, src, &meta, original).unwrap()
        };
        assert!(store(Source::Pop([7; 32])).is_none(), "deleted={delete}");
        assert_eq!(tx.query_row("SELECT count(*) FROM mail_message WHERE alias_id=? AND read_at>0 AND qq_uidl IS NOT NULL",[&a],|r|r.get::<_,u32>(0)).unwrap(),u32::from(!delete));
        assert!(store(Source::Pop([8; 32])).is_some());
        assert!(store(Source::Imap(55)).is_none());
        assert_eq!(
            tx.query_row(
                "SELECT count(*) FROM mail_message WHERE alias_id=?",
                [&b],
                |r| r.get::<_, u32>(0)
            )
            .unwrap(),
            1
        );
    }
}

#[test]
fn icloud_direct_uses_imap_login_and_ignores_registration_address() {
    let dir = tempfile::tempdir().unwrap();
    let m = Mailbox::open(dir.path(), true, |_| {}).unwrap();
    let a = account(&m, "ICLOUD", "direct@icloud.com");
    m.db()
        .unwrap()
        .execute(
            "UPDATE mail_account SET service_login=' Apple@icloud.com ',imap_login=' direct@icloud.com ' WHERE id=?",
            [&a],
        )
        .unwrap();
    let child = alias(&m, &a, "known@icloud.com");
    let job = reserve(
        &m,
        Work::Receive {
            alias_id: child.clone(),
        },
    );
    let items = [
        ("registration@163.com".to_owned(), false),
        ("apple@icloud.com".to_owned(), false),
        ("known@icloud.com, direct@icloud.com".to_owned(), true),
        ("direct@icloud.com".to_owned(), true),
    ];
    let (session, _) = imap::tests::open_at(58, &bench::transcript(54, &items));
    let mut report = Report::default();
    m.receive_with(&job, &mut report, |_, login, _, _| {
        assert_eq!(login, "direct@icloud.com");
        Ok(session)
    })
    .unwrap();
    assert_eq!(report.unmatched, 2);
    assert_eq!((report.counts[&a], report.counts[&child]), (1, 1));
}

#[test]
fn stop_at_first_commit_releases_database_and_keeps_next_uid_after_restart() {
    let dir = tempfile::tempdir().unwrap();
    let weak = Arc::new(std::sync::OnceLock::<std::sync::Weak<Mailbox>>::new());
    let handle = weak.clone();
    let m = Mailbox::open(dir.path(), true, move |event| {
        if event["kind"] == "RECEIVE_PROGRESS" {
            let m = handle.get().unwrap().upgrade().unwrap();
            let snapshot = call(&m, json!({"action":"snapshot","summaryOnly":true}));
            assert_eq!(snapshot["jobs"][0]["progress"]["checked"], 1);
            // 进度通知中也能读库和停止，不能在持锁期间发出。
            m.cancel(event["jobId"].as_str().unwrap()).unwrap();
        }
    })
    .unwrap();
    weak.set(Arc::downgrade(&m)).unwrap();
    let main = account(&m, "ICLOUD", "login@icloud.com");
    let child = alias(&m, &main, "known@icloud.com");
    let job = reserve(
        &m,
        Work::Receive {
            alias_id: main.clone(),
        },
    );
    m.register(&job).unwrap();
    let wait = call(
        &m,
        json!({"action":"waitForMail","aliasId":child,"requestId":id(),"startedAt":now()}),
    );
    assert_eq!(wait["joined"], true);
    assert_eq!(wait["jobId"], job.id);
    let mail = [
        ("known@icloud.com".into(), true),
        ("login@icloud.com".into(), true),
    ];
    let (session, cmd) = imap::tests::open_at(56, &bench::transcript(54, &mail));
    let mut report = Report::default();
    m.receive_with(&job, &mut report, |_, _, _, _| Ok(session))
        .unwrap();
    assert_eq!(report.added, 1);
    assert!(job.cancelled());
    assert_eq!(
        String::from_utf8(cmd.take())
            .unwrap()
            .matches("BODY.PEEK[]")
            .count(),
        1
    );
    m.finish(&job, report, Ok(())).unwrap();
    drop(m);
    let m = Mailbox::open(dir.path(), true, |_| {}).unwrap();
    let snapshot = call(&m, json!({"action":"snapshot"}));
    assert_eq!(snapshot["jobs"][0]["state"], "CANCELLED");
    assert_eq!(snapshot["jobs"][0]["progress"]["added"], 1);
    let job = reserve(
        &m,
        Work::Receive {
            alias_id: main.clone(),
        },
    );
    let mut report = Report::default();
    let (session, cmd) = imap::tests::open_at(57, &bench::transcript(55, &mail));
    m.receive_with(&job, &mut report, |_, _, _, _| Ok(session))
        .unwrap();
    assert!(String::from_utf8(cmd.take())
        .unwrap()
        .contains("UID SEARCH UID 55:56"));
    assert_eq!(report.added, 2);
    // 模拟已保存邮件、尚未写完任务摘要时进程退出。
    drop(m);
    let m = Mailbox::open(dir.path(), true, |_| {}).unwrap();
    let snapshot = call(&m, json!({"action":"snapshot"}));
    assert!(snapshot["jobs"]
        .as_array()
        .unwrap()
        .iter()
        .any(|j| j["state"] == "INTERRUPTED" && j["progress"].is_null()));
    assert_eq!(
        cursor(&m.db().unwrap(), &main, "INBOX")
            .unwrap()
            .unwrap()
            .next,
        57
    );
    assert_eq!(
        call(&m, json!({"action":"messages","aliasId":child}))["total"],
        2
    );
    assert_eq!(
        call(&m, json!({"action":"messages","aliasId":main}))["total"],
        1
    );
}

#[test]
fn failed_cursor_write_rolls_back_original_and_resume_includes_new_arrivals() {
    let (_dir, m, a, b) = crate::tests::setup();
    ready(&m, &a, "IMAP");
    m.db().unwrap().execute_batch("CREATE TEMP TRIGGER fail_cursor BEFORE UPDATE OF next_uid ON mail_cursor WHEN NEW.next_uid=56 BEGIN SELECT RAISE(ABORT,'full'); END;").unwrap();
    let job = reserve(
        &m,
        Work::Receive {
            alias_id: a.clone(),
        },
    );
    let items = [
        ("owner@qq.com".into(), true),
        ("note@duck.com".into(), true),
    ];
    let (session, _) = imap::tests::open_at(56, &bench::transcript(54, &items));
    let mut report = Report::default();
    let result = m.receive_with(&job, &mut report, |_, _, _, _| Ok(session));
    assert!(result.is_err());
    assert_eq!(report.progress.unwrap().checked, 1);
    m.finish(&job, report, result).unwrap();
    let data = call(&m, json!({"action":"snapshot"}));
    assert_eq!(data["jobs"][0]["state"], "PARTIAL");
    assert_eq!(
        cursor(&m.db().unwrap(), &a, "INBOX").unwrap().unwrap().next,
        55
    );
    let counts = || {
        m.db()
            .unwrap()
            .query_row(
                "SELECT (SELECT count(*) FROM mail_message),(SELECT count(*) FROM mail_content)",
                [],
                |r| Ok((r.get::<_, u32>(0)?, r.get::<_, u32>(1)?)),
            )
            .unwrap()
    };
    assert_eq!(counts(), (1, 1));
    m.db()
        .unwrap()
        .execute_batch("DROP TRIGGER fail_cursor")
        .unwrap();
    let job = reserve(
        &m,
        Work::Receive {
            alias_id: b.clone(),
        },
    );
    let (session, cmd) = imap::tests::open_at(
        57,
        &bench::transcript(55, &[items[1].clone(), items[0].clone()]),
    );
    let mut report = Report::default();
    m.receive_with(&job, &mut report, |_, _, _, _| Ok(session))
        .unwrap();
    assert!(String::from_utf8(cmd.take())
        .unwrap()
        .contains("UID SEARCH UID 55:56"));
    assert_eq!((report.counts[&a], report.counts[&b]), (1, 1));
    assert_eq!(counts(), (3, 3));
}

#[test]
fn pop_first_removed_child_is_never_fetched_or_restored_as_qq_direct() {
    let (_dir, m, a, b) = crate::tests::setup();
    ready(&m, &a, "IMAP");
    let raw = b"To: note@duck.com, owner@qq.com\r\nSubject: Test\r\n\r\nBody\r\n";
    let mut meta = imap::mime::metadata(raw, None, raw.len() as u32);
    meta.content_state = "COMPLETE".into();
    {
        let mut db = m.db().unwrap();
        let tx = db.transaction().unwrap();
        let mut original = Original::new();
        original.protect(raw, true).unwrap();
        let archive = Archive {
            account: &a,
            alias: &b,
            folder: "INBOX",
            validity: 45,
            qq: true,
        };
        assert!(archive
            .store(&tx, Source::Pop([7; 32]), &meta, original)
            .unwrap()
            .is_some());
        tx.commit().unwrap();
    }
    let preview = call(
        &m,
        json!({"action":"aliasRemovalPreview","items":[{"id":b,"revision":1}]}),
    );
    call(
        &m,
        json!({"action":"removeAliases","items":preview["items"]}),
    );
    let job = reserve(
        &m,
        Work::Receive {
            alias_id: a.clone(),
        },
    );
    let wire = bench::transcript(54, &[("note@duck.com, owner@qq.com".into(), false)]);
    let (session, cmd) = imap::tests::open_at(55, &wire);
    let mut report = Report::default();
    m.receive_with(&job, &mut report, |_, _, _, _| Ok(session))
        .unwrap();
    assert_eq!(report.progress.unwrap().skipped_removed, 1);
    assert!(!String::from_utf8(cmd.take())
        .unwrap()
        .contains("BODY.PEEK[]"));
    assert_eq!(
        call(&m, json!({"action":"messages","aliasId":a}))["total"],
        0
    );
}
