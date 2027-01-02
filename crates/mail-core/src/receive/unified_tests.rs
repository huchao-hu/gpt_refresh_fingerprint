use super::*;
use crate::{
    jobs::{self, Reservation, Work},
    tests::{call, ready},
};
use std::sync::Mutex;

pub(super) fn account(m: &Arc<Mailbox>, service: &str, login: &str) -> String {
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

fn route(m: &Arc<Mailbox>, source: &str, target: &str) -> Value {
    let preview = call(
        m,
        json!({"action":"previewReceiveRoute","sourceId":source,"targetId":target}),
    );
    assert_eq!(preview["blocked"], "");
    let result = call(
        m,
        json!({"action":"applyReceiveRoute","sourceId":source,"targetId":target,"token":preview["token"],"requestId":id()}),
    );
    let start = std::time::Instant::now();
    loop {
        let state = call(
            m,
            json!({"action":"receiveRouteStatus","routeId":result["id"]}),
        );
        if state["state"] == "DONE" {
            return state;
        }
        assert!(
            state["state"] != "FAILED" && start.elapsed().as_secs() < 10,
            "{state}"
        );
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}
fn receive_raw(m: &Arc<Mailbox>, alias: &str, account: &str, uid: u32, to: &str) -> u32 {
    let job = reserve(
        m,
        Work::Receive {
            alias_id: alias.into(),
        },
    );
    assert_eq!(job.account, account);
    let (session, _) = imap::tests::open_at(uid + 1, &bench::transcript(uid, &[(to.into(), true)]));
    let mut report = Report::default();
    m.receive_with(&job, &mut report, |_, _, _, _| Ok(session))
        .unwrap();
    let result = report.added;
    m.finish(&job, report, Ok(())).unwrap();
    result
}
#[test]
fn same_registration_keeps_inboxes_cursors_and_transferred_aliases_separate() {
    let dir = tempfile::tempdir().unwrap();
    let m = Mailbox::open(dir.path(), true, |_| {}).unwrap();
    let cloud = account(&m, "ICLOUD", "real@icloud.com");
    let net = account(&m, storage::NETEASE, "registration@163.com");
    let child = alias(&m, &cloud, "private@icloud.com");
    let page = |key: &str| call(&m, json!({"action":"messages","aliasId":key}));
    let next = |key: &str| {
        cursor(&m.db().unwrap(), key, "INBOX")
            .unwrap()
            .unwrap()
            .next
    };
    assert_eq!(receive_raw(&m, &net, &net, 54, "registration@163.com"), 1);
    assert_eq!(page(&cloud)["total"], 0);
    assert_eq!((next(&cloud), next(&net)), (54, 55));
    assert_eq!(receive_raw(&m, &cloud, &cloud, 54, "real@icloud.com"), 1);
    assert_eq!(page(&net)["total"], 1);
    assert_eq!(page(&cloud)["total"], 1);
    assert_ne!(page(&net)["items"][0]["id"], page(&cloud)["items"][0]["id"]);
    route(&m, &cloud, &net);
    assert_eq!(
        receive_raw(
            &m,
            &child,
            &net,
            55,
            "private@icloud.com, registration@163.com"
        ),
        1
    );
    assert_eq!(page(&child)["total"], 1);
    assert_eq!(page(&net)["total"], 1);
    assert_eq!(page(&cloud)["total"], 1);
    assert_eq!((next(&cloud), next(&net)), (55, 56));
}

#[test]
fn cross_route_history_late_delivery_and_local_delete() {
    let dir = tempfile::tempdir().unwrap();
    let m = Mailbox::open(dir.path(), true, |_| {}).unwrap();
    let a = account(&m, "ICLOUD", "studio@icloud.com");
    let b = account(&m, storage::NETEASE, "target@163.com");
    let child = alias(&m, &a, "note@icloud.com");
    let to = "note@icloud.com, target@163.com";
    let page = |alias: &str| call(&m, json!({"action":"messages","aliasId":alias}));
    assert_eq!(receive_raw(&m, &b, &b, 54, to), 1);
    let job = call(&m, json!({"action":"snapshot"}))["jobs"][0]["id"].clone();
    let batch = || call(&m, json!({"action":"receiptAddresses","jobId":job}));
    assert_eq!(batch()["items"][0]["aliasId"], b);
    let item = page(&b)["items"][0]["id"].clone();
    let detail = |alias: &str| {
        call(
            &m,
            json!({"action":"detail","aliasId":alias,"messageId":item}),
        )
    };
    assert!(detail(&b)["body"]
        .as_str()
        .unwrap()
        .contains("Offline message"));
    let task = route(&m, &a, &b);
    assert_eq!(task["moved"], 1);
    assert_eq!(batch()["items"][0]["aliasId"], child);
    assert_eq!(page(&b)["total"], 0);
    assert_eq!(page(&child)["unread"], 0);
    assert_eq!(page(&child)["items"][0]["id"], item);
    assert!(m
        .handle(
            json!({"action":"deleteMessages","aliasId":b,"messageIds":[item]}),
            &crate::tests::NoFiles
        )
        .is_err());
    assert_eq!(receive_raw(&m, &a, &a, 54, to), 0);
    assert_eq!(batch()["available"], 1);
    assert_eq!(detail(&child)["deliveries"].as_array().unwrap().len(), 2);
    assert_eq!(page(&child)["total"], 1);
    assert_eq!(page(&child)["unread"], 0);
    assert_eq!(receive_raw(&m, &child, &b, 55, to), 1);
    assert_eq!(batch()["available"], 1);
    assert_eq!(page(&child)["total"], 2);
    assert_eq!(page(&child)["unread"], 1);
    assert_eq!(
        call(
            &m,
            json!({"action":"deleteMessages","aliasId":child,"messageIds":[item]})
        )["deleted"],
        1
    );
    assert_eq!(
        m.db()
            .unwrap()
            .query_row("SELECT count(*) FROM mail_content", [], |r| r
                .get::<_, i64>(0))
            .unwrap(),
        1
    );
    assert_eq!(batch()["available"], 0);
    assert_eq!(batch()["scope"], "exact");
    assert_eq!(page(&child)["total"], 1);
}

#[test]
fn receipt_scope_only_returns_the_selected_delivery_and_current_addresses() {
    let (dir, m, main, a) = crate::tests::setup();
    ready(&m, &main, "IMAP");
    let b = alias(&m, &main, "other@duck.com");
    let _empty = alias(&m, &main, "empty@duck.com");
    assert_eq!(receive_raw(&m, &main, &main, 54, "note@duck.com"), 1);
    let job = reserve(
        &m,
        Work::Receive {
            alias_id: main.clone(),
        },
    );
    let recipients = [
        "note@duck.com",
        "other@duck.com",
        "note@duck.com",
        "owner@qq.com",
        "other@duck.com",
        "note@duck.com",
    ]
    .map(|to| (to.to_owned(), true));
    let (session, _) = imap::tests::open_at(61, &bench::transcript(55, &recipients));
    let mut report = Report::default();
    m.receive_with(&job, &mut report, |_, _, _, _| Ok(session))
        .unwrap();
    assert_eq!(report.added, 6);
    m.finish(&job, report, Ok(())).unwrap();
    assert_eq!(receive_raw(&m, &main, &main, 61, "note@duck.com"), 1);
    let reader = Mailbox::open(dir.path(), false, |_| {}).unwrap();
    let req = json!({"action":"messages","aliasId":a,"jobId":job.id});
    let messages = call(&reader, req.clone());
    assert_eq!(messages["total"], 3);
    assert_eq!(messages["unread"], 3);
    assert_eq!(
        call(&m, json!({"action":"messages","aliasId":a}))["total"],
        5
    );
    let list = call(&reader, json!({"action":"receiptAddresses","jobId":job.id}));
    assert_eq!(list["available"], 6);
    assert_eq!(list["totalAddresses"], 3);
    let items = list["items"].as_array().unwrap();
    assert_eq!(items[2], json!({"aliasId":main,"count":1,"direct":true}));
    assert!(items.contains(&json!({"aliasId":a,"count":3,"direct":false})));
    assert!(items.contains(&json!({"aliasId":b,"count":2,"direct":false})));
    let by_label = call(
        &reader,
        json!({"action":"receiptAddresses","jobId":job.id,"query":"收件"}),
    );
    assert_eq!(by_label["totalAddresses"], 1);
    assert_eq!(by_label["available"], 6);
    assert_eq!(by_label["items"][0]["aliasId"], a);
    call(
        &m,
        json!({"action":"detail","aliasId":a,"messageId":messages["items"][0]["id"]}),
    );
    let reread = call(&reader, req);
    assert_eq!(reread["total"], 3);
    assert_eq!(reread["unread"], 2);
    assert_eq!(
        call(
            &m,
            json!({"action":"messages","aliasId":a,"jobId":job.id,"unreadOnly":true,"query":"Receipt"})
        )["total"],
        2
    );
    assert_eq!(
        call(
            &m,
            json!({"action":"messages","aliasId":a,"jobId":job.id,"query":"Receipt 61"})
        )["total"],
        0
    );
}

#[test]
fn receipt_scope_filters_by_alias_service_without_changing_the_receiving_account() {
    let dir = tempfile::tempdir().unwrap();
    let m = Mailbox::open(dir.path(), true, |_| {}).unwrap();
    let cloud = account(&m, "ICLOUD", "main@icloud.com");
    let net = account(&m, storage::NETEASE, "registration@163.com");
    let child = alias(&m, &cloud, "private@icloud.com");
    let duck = alias(&m, &net, "news@duck.com");
    route(&m, &cloud, &net);
    let job = reserve(
        &m,
        Work::Receive {
            alias_id: child.clone(),
        },
    );
    let recipients = [
        "registration@163.com",
        "private@icloud.com",
        "news@duck.com",
    ]
    .map(|to| (to.to_owned(), true));
    let (session, _) = imap::tests::open_at(57, &bench::transcript(54, &recipients));
    let mut report = Report::default();
    m.receive_with(&job, &mut report, |_, _, _, _| Ok(session))
        .unwrap();
    assert_eq!(report.added, 3);
    m.finish(&job, report, Ok(())).unwrap();
    for (service, id) in [
        ("ICLOUD", &child),
        ("DUCK", &duck),
        (storage::NETEASE, &net),
    ] {
        let result = call(
            &m,
            json!({"action":"receiptAddresses","jobId":job.id,
            "filters":{"service":service},"includeFirstPage":true}),
        );
        assert_eq!(result["accountId"], net);
        assert_eq!(result["batchAddresses"], 3);
        assert_eq!(result["totalAddresses"], 1);
        assert_eq!(result["firstPage"]["aliasId"], *id);
        assert_eq!(result["firstPage"]["total"], 1);
    }
}

#[test]
fn receipt_scope_search_respects_direct_login_conflicts_and_unicode() {
    let (_dir, m, other, _) = crate::tests::setup();
    let cloud = account(&m, "ICLOUD", "studio@icloud.com");
    assert_eq!(receive_raw(&m, &cloud, &cloud, 54, "studio@icloud.com"), 1);
    let request = call(&m, json!({"action":"snapshot"}))["jobs"][0]["id"].clone();
    let hits = |term: &str| {
        call(
            &m,
            json!({"action":"receiptAddresses","jobId":request,"query":term}),
        )["totalAddresses"]
            .clone()
    };
    assert_eq!(hits("STUDIO"), 1);
    assert_eq!(hits("registration@163.com"), 0);
    let set_login = |id: &str, login: &str| {
        m.db()
            .unwrap()
            .execute(
                "UPDATE mail_account SET imap_login=?2 WHERE id=?1",
                params![id, login],
            )
            .unwrap();
    };
    set_login(&other, "  STUDIO@ICLOUD.COM ");
    assert_eq!(hits("studio"), 0);
    set_login(&cloud, "École@icloud.com");
    assert_eq!(hits("ÉCOLE"), 1);
    set_login(&other, "　éCOLE@icloud.com ");
    assert_eq!(hits("école"), 0);
    set_login(&other, "owner@qq.com");
    m.db()
        .unwrap()
        .execute(
            "UPDATE mail_account SET imap_login_state='REVIEW' WHERE id=?",
            [&cloud],
        )
        .unwrap();
    assert_eq!(hits("école"), 0);
    assert_eq!(hits(""), 1);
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
        let addresses = |query: &str| {
            call(
                &m,
                json!({"action":"receiptAddresses","jobId":job.id,"query":query}),
            )
        };
        assert_eq!(
            addresses("")["items"],
            json!([
                {"aliasId":child,"count":102,"direct":false},
                {"aliasId":a,"count":21,"direct":true}
            ])
        );
        assert_eq!(addresses(&l.to_uppercase())["items"][0]["aliasId"], *a);
        assert_eq!(addresses(&addr("known"))["items"][0]["aliasId"], child);
        if *s == "ICLOUD" {
            assert_eq!(addresses("registration@163.com")["totalAddresses"], 0);
        }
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
fn receipt_scope_links_each_committed_message_to_its_own_job() {
    let (dir, m, main, _) = crate::tests::setup();
    ready(&m, &main, "IMAP");
    let mut ids = Vec::new();
    for uid in [54, 55] {
        let job = reserve(
            &m,
            Work::Receive {
                alias_id: main.clone(),
            },
        );
        let (session, _) = imap::tests::open_at(
            uid + 1,
            &bench::transcript(uid, &[("owner@qq.com".into(), true)]),
        );
        let mut report = Report::default();
        m.receive_with(&job, &mut report, |_, _, _, _| Ok(session))
            .unwrap();
        assert_eq!(report.added, 1);
        ids.push(job.id.clone());
        if uid == 54 {
            m.finish(&job, report, Ok(())).unwrap();
        }
        // 第二批在单封提交后中断，重新打开邮箱库时应保留定位能力。
    }
    drop(m);
    let m = Mailbox::open(dir.path(), true, |_| {}).unwrap();
    let data = call(&m, json!({"action":"snapshot"}));
    let interrupted = data["jobs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|job| job["id"] == ids[1])
        .unwrap();
    assert_eq!(interrupted["state"], "INTERRUPTED");
    assert_eq!(interrupted["added"], 1);
    let db = m.db().unwrap();
    let mut stmt = db
        .prepare(
            "SELECT m.receive_job_id FROM mail_message m
        JOIN mail_job j ON m.receive_job_id=j.id WHERE j.receipt_scope_version=1 ORDER BY uid",
        )
        .unwrap();
    let stored: Vec<String> = stmt
        .query_map([], |row| row.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    assert_eq!(stored, ids);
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
    assert_eq!(data["jobs"][0]["added"], 1);
    assert_eq!(
        call(&m, json!({"action":"receiptAddresses","jobId":job.id}))["available"],
        1
    );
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
            job_id: None,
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
    let first_job = job.id;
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
    for (key, added) in [(first_job, 1), (job.id, 2)] {
        assert_eq!(
            call(&m, json!({"action":"receiptAddresses","jobId":key}))["available"],
            added
        );
    }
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
    let first_job = job.id;
    assert_eq!(
        call(&m, json!({"action":"receiptAddresses","jobId":first_job}))["available"],
        1
    );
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
    m.finish(&job, report, Ok(())).unwrap();
    assert_eq!(
        call(&m, json!({"action":"receiptAddresses","jobId":first_job}))["available"],
        1
    );
    assert_eq!(
        call(&m, json!({"action":"receiptAddresses","jobId":job.id}))["available"],
        2
    );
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
            job_id: None,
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

#[test]
fn cross_protocol_pair_survives_trailing_crlf_and_damaged_first_copy() {
    let dir = tempfile::tempdir().unwrap();
    let m = Mailbox::open(dir.path(), true, |_| {}).unwrap();
    let a = account(&m, "ICLOUD", "cloud@icloud.com");
    let b = account(&m, "DUCK", "work@qq.com");
    let x = alias(&m, &a, "x@icloud.com");
    route(&m, &a, &b);
    let mut db = m.db().unwrap();
    let tx = db.transaction().unwrap();
    let save = |account: &str, source: Source, body: &str| {
        let mut raw=format!("Received: by {account}\r\nMessage-ID: <id@test>\r\nTo: x@icloud.com\r\nFrom: Sender <sender@example.test>\r\nDate: Thu, 24 Dec 2026 23:04:38 +0800\r\nSubject: Test\r\n\r\n{body}\r\n");
        if matches!(source, Source::Pop(_)) {
            raw.push_str("\r\n");
        }
        let mut meta = imap::mime::metadata(raw.as_bytes(), None, raw.len() as u32);
        meta.content_state = "COMPLETE".into();
        let mut original = Original::new();
        let qq = account == b;
        original.protect(raw.as_bytes(), qq).unwrap();
        Archive {
            job_id: None,
            account,
            alias: &x,
            folder: "INBOX",
            validity: 45,
            qq,
        }
        .store(&tx, source, &meta, original)
        .unwrap()
    };
    assert!(save(&a, Source::Imap(54), "Same").is_some());
    assert!(save(&b, Source::Pop([9; 32]), "Same").is_none());
    assert!(save(&b, Source::Imap(54), "Same").is_none());
    assert!(save(&b, Source::Imap(55), "Distinct").is_some());
    tx.commit().unwrap();
    let first: String = db
        .query_row(
            "SELECT id FROM mail_message WHERE account_id=?",
            [&a],
            |r| r.get(0),
        )
        .unwrap();
    db.execute(
        "UPDATE mail_content SET protected_mime=X'01' WHERE message_id=?",
        [&first],
    )
    .unwrap();
    db.execute(
        "UPDATE mail_account SET imap_login='changed@icloud.com' WHERE id=?",
        [&a],
    )
    .unwrap();
    drop(db);
    let detail = m.detail(&x, &first).unwrap();
    assert!(detail["body"].as_str().unwrap().contains("Same"));
    assert_eq!(detail["deliveries"][0]["address"], "cloud@icloud.com");
    assert_eq!(detail["deliveries"].as_array().unwrap().len(), 2);
    assert_eq!(
        call(&m, json!({"action":"messages","aliasId":x}))["total"],
        2
    );
}

#[test]
fn routed_wait_matches_only_current_child_and_legacy_copy_is_not_new() {
    let dir = tempfile::tempdir().unwrap();
    let m = Mailbox::open(dir.path(), true, |_| {}).unwrap();
    let a = account(&m, "ICLOUD", "cloud@icloud.com");
    let b = account(&m, storage::NETEASE, "target@163.com");
    let x = alias(&m, &a, "x@icloud.com");
    let y = alias(&m, &a, "y@icloud.com");
    let to = "x@icloud.com";
    assert_eq!(receive_raw(&m, &x, &a, 54, to), 1);
    m.db()
        .unwrap()
        .execute("UPDATE mail_message SET delivery_digest=NULL", [])
        .unwrap();
    route(&m, &a, &b);
    let wait = |key: &str| Work::Wait {
        alias_id: key.into(),
        started_at: now(),
    };
    let job = reserve(&m, wait(&x));
    assert_eq!(job.account, b);
    assert!(jobs::reserve(&m.db().unwrap(), wait(&y), &id(), 0).is_err());
    let batch = [
        (to.into(), true),
        ("y@icloud.com".into(), true),
        (to.into(), true),
    ];
    let (session, _) = imap::tests::open_at(57, &bench::transcript(54, &batch));
    let mut report = Report::default();
    m.receive_with(&job, &mut report, |_, _, _, _| Ok(session))
        .unwrap();
    assert_eq!(report.added, 2);
    assert_eq!(report.counts[&y], 1);
    assert_eq!(report.wait.as_ref().unwrap().matched, 1);
    assert_eq!(
        cursor(&m.db().unwrap(), &b, "INBOX").unwrap().unwrap().next,
        57
    );
    assert_eq!(
        cursor(&m.db().unwrap(), &a, "INBOX").unwrap().unwrap().next,
        55
    );
}

#[test]
fn historical_batches_resume_after_failure_and_reopen_without_cursor_changes() {
    use std::time::{Duration, Instant};
    let dir = tempfile::tempdir().unwrap();
    let m = Mailbox::open(dir.path(), true, |_| {}).unwrap();
    let a = account(&m, "ICLOUD", "cloud@icloud.com");
    let b = account(&m, storage::NETEASE, "target@163.com");
    let x = alias(&m, &a, "x@icloud.com");
    let job = reserve(
        &m,
        Work::Receive {
            alias_id: b.clone(),
        },
    );
    let batch = vec![("x@icloud.com".to_owned(), true); 51];
    let (session, _) = imap::tests::open_at(105, &bench::transcript(54, &batch));
    let mut report = Report::default();
    m.receive_with(&job, &mut report, |_, _, _, _| Ok(session))
        .unwrap();
    m.finish(&job, report, Ok(())).unwrap();
    m.db().unwrap().execute_batch("CREATE TRIGGER fail_last BEFORE UPDATE OF archive_alias_id ON mail_message
        WHEN OLD.id=(SELECT max(id) FROM mail_message) BEGIN SELECT RAISE(ABORT,'interrupted'); END;").unwrap();
    let preview = call(
        &m,
        json!({"action":"previewReceiveRoute","sourceId":a,"targetId":b}),
    );
    let task = call(
        &m,
        json!({"action":"applyReceiveRoute","sourceId":a,"targetId":b,"token":preview["token"],"requestId":id()}),
    );
    let wait_for = |m: &Arc<Mailbox>, expected: &str| {
        let start = Instant::now();
        loop {
            let r = call(
                m,
                json!({"action":"receiveRouteStatus","routeId":task["id"]}),
            );
            if r["state"] == expected {
                return r;
            }
            assert!(start.elapsed() < Duration::from_secs(10), "{r}");
            std::thread::sleep(Duration::from_millis(10));
        }
    };
    assert_eq!(wait_for(&m, "FAILED")["moved"], 50);
    assert_eq!(crate::routing::receiver(&m.db().unwrap(), &x).unwrap(), b);
    call(&m, json!({"action":"resumeRearchive","routeId":task["id"]}));
    assert_eq!(wait_for(&m, "FAILED")["checked"], 50);
    assert!(m.pause(Duration::from_secs(3)));
    // 模拟已经请求继续、最后一批提交之前退出。
    m.db()
        .unwrap()
        .execute_batch(
            "DROP TRIGGER fail_last;UPDATE mail_rearchive_task SET state='RUNNING',error=''",
        )
        .unwrap();
    drop(m);
    let reopened = Mailbox::open(dir.path(), true, |_| {}).unwrap();
    let done = wait_for(&reopened, "DONE");
    assert_eq!(done["moved"], 51);
    assert_eq!(done["checked"], 51);
    assert_eq!(
        call(&reopened, json!({"action":"messages","aliasId":x}))["total"],
        51
    );
    assert_eq!(
        cursor(&reopened.db().unwrap(), &b, "INBOX")
            .unwrap()
            .unwrap()
            .next,
        105
    );
}

#[test]
fn two_sources_share_target_and_only_prior_addresses_follow_late_delivery() {
    let dir = tempfile::tempdir().unwrap();
    let m = Mailbox::open(dir.path(), true, |_| {}).unwrap();
    let a = account(&m, "ICLOUD", "cloud@icloud.com");
    let b = account(&m, storage::NETEASE, "target@163.com");
    let c = account(&m, "DUCK", "work@qq.com");
    let x = alias(&m, &a, "x@icloud.com");
    let y = alias(&m, &c, "y@duck.com");
    let z = alias(&m, &b, "z@duck.com");
    route(&m, &a, &b);
    route(&m, &c, &b);
    route(&m, &b, &c);
    {
        let db = m.db().unwrap();
        for (child, expected) in [(&x, &b), (&y, &b), (&z, &c), (&a, &a), (&b, &b), (&c, &c)] {
            assert_eq!(crate::routing::receiver(&db, child).unwrap(), *expected);
        }
    }
    let later = alias(&m, &a, "later@icloud.com");
    route(&m, &c, &c);
    let db = m.db().unwrap();
    let book = |key: &str| AddressBook::load(&db, key, &settings(&db, key).unwrap()).unwrap();
    assert!(!book(&a).entries.contains_key("later@icloud.com"));
    assert!(book(&b).entries.contains_key("later@icloud.com"));
    assert!(book(&b).entries.contains_key("y@duck.com"));
    assert!(book(&a).entries.contains_key("x@icloud.com"));
    assert_eq!(crate::routing::receiver(&db, &later).unwrap(), b);
    assert_eq!(crate::routing::receiver(&db, &y).unwrap(), c);
}
