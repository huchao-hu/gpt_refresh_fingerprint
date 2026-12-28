use super::*;
use crate::{
    id, now,
    tests::{call, setup, NoFiles},
};
use std::{sync::Arc, time::Instant};

fn focus(m: &Arc<Mailbox>, key: &str) -> Value {
    call(m, json!({"action":"dashboardSummary","email":key}))
}

fn authorize(m: &Mailbox, owner: &str) {
    let db = m.db().unwrap();
    db.execute(
        "UPDATE mail_auth SET status='READY',protected_value=X'0102'
        WHERE account_id=? AND channel='IMAP'",
        [owner],
    )
    .unwrap();
    db.execute("INSERT INTO mail_cursor(account_id,folder,uid_validity,next_uid,initialized_at,created_at,updated_at)
        VALUES(?,'INBOX',1,10,1,1,1)", [owner]).unwrap();
}

#[test]
fn dashboard_returns_only_display_fields_and_honors_migration_and_configuration() {
    let (_dir, m, owner, _) = setup();
    let summary = || focus(&m, "note@duck.com");
    let blocked = || {
        !summary()["selected"]["blockedReason"]
            .as_str()
            .unwrap()
            .is_empty()
    };
    assert!(blocked());
    authorize(&m, &owner);
    assert!(!blocked());
    let data = summary();
    let fields = |value: &Value| {
        let mut keys: Vec<_> = value.as_object().unwrap().keys().cloned().collect();
        keys.sort();
        keys
    };
    assert_eq!(
        fields(&data),
        [
            "activeJob",
            "availability",
            "counts",
            "match",
            "readOnly",
            "selected",
            "trackedJob"
        ]
    );
    assert_eq!(
        fields(&data["selected"]),
        [
            "accountId",
            "blockedReason",
            "direct",
            "email",
            "id",
            "label",
            "manageId",
            "receiverEmail",
            "receiverId",
            "receiverRegisteredEmail",
            "receiverService",
            "service",
            "unread"
        ]
    );
    let page = call(&m, json!({"action":"dashboardAddresses","kind":"alias"}));
    assert_eq!(
        fields(&page),
        ["availability", "items", "readOnly", "total"]
    );
    assert_eq!(page["items"], json!([data["selected"]]));
    m.drain(
        std::time::Duration::from_secs(1),
        &std::sync::atomic::AtomicBool::new(false),
    )
    .unwrap();
    for action in ["dashboardSummary", "dashboardAddresses"] {
        assert!(m
            .handle(json!({"action":action}), &NoFiles)
            .unwrap_err()
            .to_string()
            .contains("迁移"));
    }
    m.resume();
    assert!(!blocked());
    for sql in [
        "UPDATE mail_account SET tls_enabled=0",
        "UPDATE mail_account SET tls_enabled=1; UPDATE mail_auth SET status='REAUTH' WHERE channel='IMAP'",
        "UPDATE mail_auth SET status='READY' WHERE channel='IMAP'; DELETE FROM mail_cursor"
    ] {
        m.db().unwrap().execute_batch(sql).unwrap();
        assert!(blocked());
    }
}

#[test]
fn dashboard_empty_readonly_busy_and_masked_never_start_a_job() {
    let dir = tempfile::tempdir().unwrap();
    let empty = Mailbox::open(dir.path(), true, |_| {}).unwrap();
    assert_eq!(focus(&empty, "")["availability"], "empty");
    let (dir, m, owner, alias) = setup();
    authorize(&m, &owner);
    {
        let _lock = m.db().unwrap();
        assert_eq!(focus(&m, "note@duck.com")["availability"], "busy");
        *m.import_reads.lock().unwrap() = Some(
            Connection::open_with_flags(
                dir.path().join("mail.sqlite3"),
                rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
            )
            .unwrap(),
        );
        assert_eq!(focus(&m, "note@duck.com")["selected"]["id"], alias);
        *m.import_reads.lock().unwrap() = None;
    }
    let reader = Mailbox::open(dir.path(), false, |_| {}).unwrap();
    let view = focus(&reader, " NOTE@duck.COM ");
    assert_eq!(view["readOnly"], true);
    assert_eq!(view["counts"], json!({"masters":1,"aliases":2}));
    assert!(view["selected"]["blockedReason"]
        .as_str()
        .unwrap()
        .contains("只读"));
    for action in ["dashboardSummary", "dashboardAddresses"] {
        let result = call(
            &reader,
            json!({"action":action,"masked":true,"aliasId":alias}),
        );
        assert!(!result.to_string().contains('@'));
        assert!(!result.to_string().contains(&alias));
        assert!(result["selected"].is_null());
    }
    for email in [
        "n••e@duck.com",
        "n…e@duck.com",
        "n*te@duck.com",
        "note@duck",
        "note@duck.com@wrong.com",
    ] {
        assert_eq!(focus(&m, email)["match"], "none");
    }
    assert!(m
        .handle(
            json!({"action":"dashboardSummary","aliasId":alias,"email":"note@duck.com"}),
            &NoFiles
        )
        .is_err());
    let db = m.db().unwrap();
    assert_eq!(
        db.query_row("SELECT count(*) FROM mail_job", [], |r| r.get::<_, u32>(0))
            .unwrap(),
        0
    );
    assert_eq!(
        db.query_row("SELECT next_uid FROM mail_cursor", [], |r| r
            .get::<_, u32>(0))
            .unwrap(),
        10
    );
}

#[test]
fn dashboard_matches_imap_projection_and_pages_only_matching_rows() {
    let (_dir, m, owner, alias) = setup();
    for (service, login) in [
        ("ICLOUD", "real@icloud.com"),
        (storage::NETEASE, "desk@163.com"),
    ] {
        call(
            &m,
            json!({"action":"addAccount","mode":"later","service":service,
                       "email":"desk@163.com","imapLogin":login}),
        );
    }
    let cloud = focus(&m, "real@icloud.com");
    assert_eq!(cloud["counts"], json!({"masters":3,"aliases":4}));
    assert_eq!(cloud["selected"]["receiverEmail"], "real@icloud.com");
    assert_eq!(cloud["selected"]["service"], "ICLOUD");
    assert_eq!(cloud["selected"]["direct"], true);
    assert_eq!(
        focus(&m, "desk@163.com")["selected"]["service"],
        storage::NETEASE
    );
    let list = |kind: &str, query: &str, offset: u32| {
        call(
            &m,
            json!({"action":"dashboardAddresses",
        "kind":kind,"offset":offset,"limit":1,"selectedId":owner,"query":query}),
        )
    };
    assert_eq!(list("main", "", 0)["total"], 3);
    assert_eq!(list("all", "", 0)["items"][0]["id"], owner);
    assert_ne!(list("all", "", 1)["items"][0]["id"], owner);
    assert_eq!(list("main", "desk@", 0)["total"], 1);
    assert_eq!(list("main", "Real@", 0)["items"][0], cloud["selected"]);
    assert_eq!(list("all", "QQ", 0)["total"], 1);
    assert_eq!(list("alias", "DUCK", 0)["items"][0]["id"], alias);
    assert_eq!(list("all", "收件", 0)["total"], 1);
    assert_eq!(list("all", "%", 0)["total"], 0);
    assert_eq!(list("all", "_", 0)["total"], 0);
    assert_eq!(list("all", "", 90)["total"], 4);
    assert_eq!(list("all", "", 90)["items"], json!([]));
    assert!(m
        .handle(json!({"action":"dashboardAddresses","limit":51}), &NoFiles)
        .is_err());
    m.db()
        .unwrap()
        .execute(
            "UPDATE mail_account SET imap_login_state='REVIEW' WHERE service='ICLOUD'",
            [],
        )
        .unwrap();
    assert_eq!(focus(&m, "real@icloud.com")["match"], "none");
    assert_eq!(list("main", "desk@", 0)["total"], 1);
    let pending = call(
        &m,
        json!({"action":"dashboardSummary","aliasId":cloud["selected"]["id"]}),
    );
    assert_eq!(pending["selected"]["email"], "");
    assert_eq!(
        pending["selected"]["receiverRegisteredEmail"],
        "desk@163.com"
    );
    assert!(!pending["selected"]["blockedReason"]
        .as_str()
        .unwrap()
        .is_empty());
}

#[test]
fn dashboard_projects_redistributed_unread_and_validates_the_actual_receiver_in_transaction() {
    let (_dir, m, owner, alias) = setup();
    let target = call(
        &m,
        json!({"action":"saveAccount","service":"ICLOUD","email":"cloud@icloud.com",
        "imapLogin":"real@icloud.com"}),
    )["id"]
        .as_str()
        .unwrap()
        .to_owned();
    authorize(&m, &target);
    {
        let db = m.db().unwrap();
        db.execute(
            "UPDATE mail_receive_route SET target_id=?2 WHERE source_id=?1",
            params![owner, target],
        )
        .unwrap();
        for uid in 1..=3 {
            db.execute("INSERT INTO mail_message(id,account_id,alias_id,archive_alias_id,folder,uid_validity,uid,
                 sender,subject,received_at,read_at,size_bytes,has_attachment,content_state,created_at,updated_at)
                 VALUES(?1,?2,?2,?3,'INBOX',1,?4,'secret sender','secret subject',1,?5,1,0,'UNREADABLE',1,1)",
                 params![format!("msg{uid}"),target,alias,uid,uid==3]).unwrap();
        }
        db.execute(
            "UPDATE mail_message SET merged_into='msg1' WHERE id='msg2'",
            [],
        )
        .unwrap();
    }
    let view = focus(&m, "note@duck.com");
    assert_eq!(view["selected"]["accountId"], owner);
    assert_eq!(view["selected"]["receiverId"], target);
    assert_eq!(view["selected"]["manageId"], target);
    assert_eq!(view["selected"]["receiverRegisteredEmail"], "");
    assert_eq!(view["selected"]["receiverEmail"], "real@icloud.com");
    assert_eq!(view["selected"]["blockedReason"], "");
    assert_eq!(view["selected"]["unread"], 1);
    assert!(!view.to_string().contains("secret"));
    assert_eq!(focus(&m, "real@icloud.com")["selected"]["unread"], 0);
    assert_eq!(focus(&m, "owner@qq.com")["selected"]["receiverId"], owner);
    for action in ["receive", "waitForMail"] {
        let result = m.handle(
            json!({"action":action, "expectedReceiverId":owner,
            "aliasId":alias,"requestId":id(),"startedAt":now()}),
            &NoFiles,
        );
        assert!(result.unwrap_err().to_string().contains("收件主邮箱已更改"));
        assert!(m.jobs.lock().unwrap().is_empty());
    }
    m.db()
        .unwrap()
        .execute(
            "UPDATE mail_address SET state='DISABLED' WHERE id=?",
            [&owner],
        )
        .unwrap();
    assert_eq!(focus(&m, "note@duck.com")["selected"]["manageId"], owner);
    assert!(focus(&m, "note@duck.com")["selected"]["blockedReason"]
        .as_str()
        .unwrap()
        .contains("原主邮箱"));
    m.db()
        .unwrap()
        .execute("UPDATE mail_address SET deleted_at=1 WHERE id=?", [&alias])
        .unwrap();
    assert_eq!(focus(&m, "note@duck.com")["match"], "none");
    let removed = call(&m, json!({"action":"dashboardSummary","aliasId":alias}));
    assert_eq!(removed["match"], "missing");
    assert!(removed["selected"].is_null());
    assert_eq!(removed["counts"]["aliases"], 2);
}

#[test]
fn dashboard_joins_real_job_keeps_original_target_and_reads_terminal_by_id() {
    let (_dir, m, owner, alias) = setup();
    authorize(&m, &owner);
    let work = jobs::Work::Wait {
        alias_id: alias.clone(),
        started_at: now(),
    };
    let jobs::Reservation::Started(job) = jobs::reserve(&m.db().unwrap(), work, &id(), 0).unwrap()
    else {
        panic!("missing wait")
    };
    m.register(&job).unwrap();
    m.publish_progress(
        &job,
        jobs::Progress {
            checked: 17,
            ..Default::default()
        },
    );
    let request = |action: &str, key: &str| {
        json!({"action":action,"aliasId":key,
        "expectedReceiverId":owner,"requestId":id(),"startedAt":now()})
    };
    for action in ["receive", "waitForMail"] {
        let row = call(&m, request(action, &alias));
        assert_eq!(row["joined"], true);
        assert_eq!(row["jobId"], job.id);
    }
    assert!(m.handle(request("waitForMail", &owner), &NoFiles).is_err());
    let switched = call(
        &m,
        json!({"action":"dashboardSummary","jobId":job.id,"aliasId":owner}),
    );
    assert_eq!(switched["activeJob"]["aliasId"], alias);
    assert_eq!(switched["trackedJob"], switched["activeJob"]);
    assert_eq!(switched["activeJob"]["progress"]["checked"], 17);
    assert!(switched["activeJob"]["wait"]["deadline"].as_i64().unwrap() > now());
    let stop = call(&m, json!({"action":"cancel","jobId":job.id}));
    assert_eq!(stop["stopping"], true);
    m.finish(&job, Default::default(), Ok(())).unwrap();
    let done = call(&m, json!({"action":"dashboardSummary","jobId":job.id}));
    assert!(done["activeJob"].is_null());
    assert_eq!(done["trackedJob"]["state"], "CANCELLED");
    assert_eq!(done["trackedJob"]["aliasId"], alias);
    let masked = call(
        &m,
        json!({"action":"dashboardSummary","jobId":job.id,"masked":true}),
    );
    assert_eq!(masked["trackedJob"]["state"], "CANCELLED");
    assert!(masked["trackedJob"]["summary"].is_null());
    assert!(!masked.to_string().contains(&alias));
    assert!(!masked.to_string().contains(&owner));
}

#[test]
fn dashboard_query_plans_use_address_job_and_unread_indexes() {
    let (_dir, m, _, _) = setup();
    let db = m.db().unwrap();
    let plan = |sql: &str| {
        let mut explain = db.prepare(&format!("EXPLAIN QUERY PLAN {sql}")).unwrap();
        let params = vec!["id"; explain.parameter_count()];
        let lines = explain
            .query_map(rusqlite::params_from_iter(params), |r| {
                r.get::<_, String>(3)
            })
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap();
        lines.join(" / ")
    };
    for (sql,index) in [
        (COUNTS,"address_filter"), (FIND_ADDRESS,"email_key=?"), (PROJECT,"current_route"),
        (ACTIVE_JOB,"one_active"), (TRACKED_JOB,"(id=?)"),
        ("SELECT display_alias_id,count(*) FROM mail_message WHERE read_at=0 AND merged_into IS NULL
          AND display_alias_id IN (?1,?2) GROUP BY display_alias_id","display_unread")
    ] {
        let text = plan(sql);
        println!("{text}");
        assert!(text.contains(index),"{text}");
        assert!(!text.contains("SCAN mail_message") && !text.contains("SCAN mail_job"),"{text}");
    }
}

fn compare(m: &Arc<Mailbox>, addresses: u32, messages: u32, concentrated: bool) {
    let large = addresses > 10000;
    let (email, target) = if large {
        ("test00001@163.com", "box-00000001")
    } else {
        ("100@duck.com", "alias100")
    };
    for request in [
        json!({"action":"snapshot"}),
        json!({"action":"dashboardSummary","email":email}),
        json!({"action":"dashboardAddresses","limit":50,"selectedId":target}),
        json!({"action":"dashboardAddresses","query":"项目","limit":50}),
    ] {
        let mut times = Vec::with_capacity(100);
        let mut bytes = 0;
        for i in 0..=100 {
            let start = Instant::now();
            let row = call(m, request.clone());
            bytes = serde_json::to_vec(&row).unwrap().len();
            let elapsed = start.elapsed().as_micros();
            if i != 0 {
                times.push(elapsed);
            }
            match request["action"].as_str().unwrap() {
                "snapshot" => {
                    assert_eq!(row["aliases"].as_array().unwrap().len(), addresses as usize)
                }
                "dashboardSummary" => {
                    assert_eq!(row["counts"]["aliases"], addresses);
                    if addresses == 0 {
                        assert_eq!(row["availability"], "empty");
                    } else {
                        assert_eq!(row["selected"]["id"], target);
                    }
                    if large {
                        assert_eq!(row["counts"]["masters"], 100);
                        assert_eq!(
                            row["selected"]["unread"],
                            if concentrated { 33334 } else { 7 }
                        );
                    }
                }
                _ => {
                    assert_eq!(
                        row["items"].as_array().unwrap().len(),
                        addresses.min(50) as usize
                    );
                    if addresses > 0 && request["selectedId"].is_string() {
                        assert_eq!(row["items"][0]["id"], target);
                    }
                }
            }
        }
        times.sort_unstable();
        println!("dashboard addresses={addresses} messages={messages} concentrated={concentrated} request={request} median_us={} p95_us={} bytes={bytes}",
            (times[49]+times[50])/2,times[94]);
    }
}

#[test]
#[ignore = "offline dashboard projection / IPC performance comparison"]
fn dashboard_performance() {
    let dir = tempfile::tempdir().unwrap();
    let large = Mailbox::open(dir.path(), true, |_| {}).unwrap();
    compare(&large, 0, 0, false);
    for (addresses, messages) in [(750, 37500), (1441, 37500), (1441, 100_000)] {
        let (_dir, m, owner, _) = setup();
        authorize(&m, &owner);
        {
            let mut db = m.db().unwrap();
            let tx = db.transaction().unwrap();
            tx.execute(
                "WITH RECURSIVE n(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM n WHERE x<?1)
                INSERT INTO mail_address(id,kind,email,email_key,label,created_at,updated_at)
                SELECT 'alias'||x,'ALIAS',x||'@duck.com',x||'@duck.com','项目'||x,x,x FROM n",
                [addresses - 2],
            )
            .unwrap();
            tx.execute(
                "INSERT INTO mail_alias(id,account_id,service,created_at,updated_at)
                SELECT id,?1,'DUCK',1,1 FROM mail_address WHERE id LIKE 'alias%'",
                [&owner],
            )
            .unwrap();
            tx.execute("WITH RECURSIVE n(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM n WHERE x<?1)
                INSERT INTO mail_message(id,account_id,alias_id,folder,uid_validity,uid,sender,subject,
                received_at,read_at,size_bytes,has_attachment,content_state,created_at,updated_at)
                SELECT 'msg'||x,?2,'alias'||(1+x%?3),'INBOX',1,x,'sender','title',x,x%3,512,0,'UNREADABLE',1,1 FROM n",
                params![messages,owner,addresses-2]).unwrap();
            tx.commit().unwrap();
        }
        compare(&m, addresses, messages, false);
    }
    crate::perf_tests::seed(&large.db().unwrap());
    for concentrated in [false, true] {
        crate::perf_tests::messages(&large.db().unwrap(), concentrated);
        compare(&large, 10070, 100000, concentrated);
    }
}
