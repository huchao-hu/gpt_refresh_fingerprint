use super::*;
use crate::jobs::{self, Reservation, Work};
use rusqlite::params;
use serde_json::json;

pub struct NoFiles;
impl Files for NoFiles {
    fn pick(&self) -> std::result::Result<Option<Vec<u8>>, String> {
        Ok(None)
    }
    fn save(&self, _: &str, _: &[u8]) -> std::result::Result<bool, String> {
        panic!("unexpected write")
    }
}
pub fn call(m: &Arc<Mailbox>, data: Value) -> Value {
    m.handle(data, &NoFiles).unwrap()
}
fn snapshot(m: &Arc<Mailbox>) -> Value {
    call(m, json!({"action":"snapshot"}))
}
pub fn setup() -> (tempfile::TempDir, Arc<Mailbox>, String, String) {
    let dir = tempfile::tempdir().unwrap();
    let m = Mailbox::open(dir.path(), true, |_| {}).unwrap();
    let a = call(
        &m,
        json!({"action":"saveAccount","service":"DUCK","email":"owner@qq.com","label":"主邮箱"}),
    )["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let b = call(
        &m,
        json!({"action":"saveAlias","accountId":a,"email":"note@duck.com","label":"收件"}),
    )["id"]
        .as_str()
        .unwrap()
        .to_owned();
    (dir, m, a, b)
}
pub fn ready(m: &Mailbox, a: &str, channel: &str) {
    let data = if cfg!(windows) {
        vault::seal(b"fixture", &format!("{a}:{channel}")).unwrap()
    } else {
        vec![1]
    };
    let db = m.db().unwrap();
    db.execute(
        "UPDATE mail_auth SET protected_value=?3,status='READY' WHERE account_id=?1 AND channel=?2",
        params![a, channel, data],
    )
    .unwrap();
    if channel == "IMAP" {
        db.execute("INSERT INTO mail_cursor(account_id,folder,uid_validity,next_uid,initialized_at,created_at,updated_at) VALUES(?,'INBOX',45,54,1,1,1)",[a]).unwrap();
    }
}

#[test]
fn addresses_have_single_owner_and_revision_and_no_implicit_mail() {
    let (_dir, m, a, b) = setup();
    let add = json!({"action":"saveAlias","accountId":a,"email":"NOTE@Duck.com"});
    assert!(m.handle(add, &NoFiles).is_err());
    let wrong = json!({"action":"saveAlias","accountId":a,"email":"test@icloud.com"});
    assert!(m.handle(wrong, &NoFiles).is_err());
    let edit = json!({"action":"saveAlias","accountId":a,"email":"note@duck.com","id":b,"revision":1,"label":"updated"});
    call(&m, edit.clone());
    assert!(m.handle(edit, &NoFiles).is_err());
    let changes = call(
        &m,
        json!({"action":"change","operation":"remove","items":[{"id":a,"revision":1},{"id":b,"revision":2}]}),
    );
    assert_eq!(changes["results"][0]["state"], "FAILED");
    assert_eq!(changes["results"][1]["state"], "OK");
    call(
        &m,
        json!({"action":"change","operation":"restore","items":[{"id":b,"revision":3}]}),
    );
    let info = snapshot(&m);
    assert_eq!(info["aliases"][0]["label"], "updated");
    assert_eq!(info["aliases"][0]["deletedAt"], 0);
    assert_eq!(info["accounts"][0]["imapStatus"], "PENDING");
    assert_eq!(info["jobs"], json!([]));
    assert!(m
        .handle(
            json!({"action":"receive","aliasId":b,"requestId":id()}),
            &NoFiles
        )
        .is_err());
    assert_eq!(
        call(&m, json!({"action":"importPreview"}))["cancelled"],
        true
    );
    assert_eq!(
        call(&m, json!({"action":"messages","aliasId":b}))["total"],
        0
    );
}
#[test]
fn summary_returns_only_inserted_addresses_or_falls_back_for_out_of_order_rows() {
    let (_dir, m, owner, first) = setup();
    let refresh = |count: usize, first: &str| {
        call(
            &m,
            json!({
                "action":"snapshot","summaryOnly":true,"knownAliases":{"count":count,"first":first}
            }),
        )
    };
    let new_alias = |email: &str, time: i64| {
        let result = call(
            &m,
            json!({"action":"saveAlias","accountId":owner,"email":email}),
        );
        let id = result["id"].as_str().unwrap().to_owned();
        m.db()
            .unwrap()
            .execute(
                "UPDATE mail_address SET created_at=? WHERE id=?",
                params![time, id],
            )
            .unwrap();
        id
    };
    let t = now() + 10;
    let second = new_alias("second@duck.com", t);
    let third = new_alias("third@duck.com", t + 1);
    let update = refresh(1, &first);
    assert_eq!(update["newAliases"][0]["id"], third);
    assert_eq!(update["newAliases"][1]["id"], second);
    assert!(update.get("aliases").is_none());
    assert!(refresh(3, &third).get("newAliases").is_none());
    new_alias("older@duck.com", 1);
    assert_eq!(refresh(3, &third)["aliases"], snapshot(&m)["aliases"]);
}

#[test]
fn receipt_pages_are_stable_bounded_and_keep_missing_gpt_distinct_from_zero() {
    let (dir, m, owner, _) = setup();
    let db = m.db().unwrap();
    let mut counts = serde_json::Map::new();
    for n in 0..103 {
        counts.insert(format!("alias-{n:03}"), json!(n + 1));
    }
    let report = json!({"added":5356,"counts":counts,"gpt_counts":{"alias-102":0,"alias-001":1,"alias-077":2}});
    db.execute(
        "INSERT INTO mail_job(id,account_id,kind,origin,request_id,state,created_at,updated_at,summary_json)
         VALUES('receipt',?1,'RECEIVE','MANUAL','req','SUCCEEDED',1,1,?2)",
        params![owner,report.to_string()],
    ).unwrap();
    drop(db);
    let secondary = Mailbox::open(dir.path(), false, |_| {}).unwrap();
    for mailbox in [&m, &secondary] {
        let mut seen = std::collections::BTreeMap::new();
        for offset in [0, 50, 100, 150] {
            let page = call(
                mailbox,
                json!({"action":"jobDetail","jobId":"receipt","offset":offset}),
            );
            assert_eq!(page["totalAddresses"], 103);
            let entries = page["counts"].as_object().unwrap();
            assert_eq!(entries.len(), 103_usize.saturating_sub(offset).min(50));
            assert!(page["gptCounts"]
                .as_object()
                .unwrap()
                .keys()
                .all(|k| entries.contains_key(k)));
            for (k, v) in entries {
                assert_eq!(v, &report["counts"][k]);
                assert_eq!(page["gptCounts"][k], report["gpt_counts"][k]);
                assert!(seen.insert(k.clone(), v.clone()).is_none());
            }
        }
        assert_eq!(seen.len(), 103);
        let indexed = || {
            mailbox
                .db()
                .unwrap()
                .query_row(
                    "SELECT EXISTS(SELECT 1 FROM sqlite_temp_schema WHERE name='receipt_counts')",
                    [],
                    |r| r.get::<_, bool>(0),
                )
                .unwrap()
        };
        assert!(indexed());
        call(mailbox, json!({"action":"releaseJobDetail","jobId":"old"}));
        assert!(indexed());
        call(
            mailbox,
            json!({"action":"releaseJobDetail","jobId":"receipt"}),
        );
        assert!(!indexed());
        assert_eq!(
            call(
                mailbox,
                json!({"action":"jobDetail","jobId":"receipt","offset":50})
            )["counts"]["alias-050"],
            51
        );
        for id in ["alias-001", "alias-102", "alias-000", "removed"] {
            let receipt = call(
                mailbox,
                json!({"action":"jobDetail","jobId":"receipt","aliasId":id}),
            );
            assert_eq!(receipt["count"], report["counts"][id].as_u64().unwrap_or(0));
            assert_eq!(receipt["gpt"], report["gpt_counts"][id]);
            assert_eq!(receipt["added"], 5356);
        }
    }
}

#[test]
fn summary_queries_are_bounded_read_only_and_keep_an_older_running_job() {
    let (dir, m, owner, alias) = setup();
    let db = m.db().unwrap();
    db.execute("WITH RECURSIVE n(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM n WHERE x<102)
        INSERT INTO mail_job(id,account_id,kind,origin,request_id,state,created_at,updated_at,summary_json)
        SELECT 'job-'||x,?1,'RECEIVE','MANUAL','request-'||x,CASE x WHEN 1 THEN 'RUNNING' ELSE 'SUCCEEDED' END,
        x,x,?2 FROM n",params![owner,json!({"added":5,"counts":{(alias.clone()):2}}).to_string()]).unwrap();
    drop(db);
    let other = Mailbox::open(dir.path(), true, |_| panic!()).unwrap();
    let summary = call(&other, json!({"action":"snapshot","summaryOnly":true}));
    assert!(summary.get("aliases").is_none());
    let jobs = summary["jobs"].as_array().unwrap();
    assert_eq!(jobs.len(), 101);
    assert_eq!(jobs[100]["id"], "job-1");
    assert!(jobs
        .iter()
        .all(|j| j.get("items").is_none() && j.get("counts").is_none()));
    assert_eq!(
        call(
            &other,
            json!({"action":"jobDetail","jobId":"job-102","aliasId":alias})
        ),
        json!({"count":2,"gpt":null,"added":5})
    );
    assert_eq!(
        call(
            &other,
            json!({"action":"unreadCounts","aliasIds":[alias,"unknown"]})
        ),
        json!({})
    );
    assert!(other
        .handle(
            json!({"action":"unreadCounts","aliasIds":vec![alias;51]}),
            &NoFiles
        )
        .is_err());
}

#[test]
fn secondary_cannot_write_or_start_jobs_and_update_pause_is_reversible() {
    let (dir, m, _, _) = setup();
    let other = Mailbox::open(dir.path(), true, |_| panic!()).unwrap();
    assert!(other.read_only());
    assert_eq!(snapshot(&other)["accounts"][0]["email"], "owner@qq.com");
    assert!(other
        .handle(
            json!({"action":"saveAccount","email":"b@qq.com","service":"DUCK"}),
            &NoFiles
        )
        .is_err());
    other.tick().unwrap();
    let active = m.enter().unwrap();
    assert!(!m.pause(Duration::ZERO));
    drop(active);
    assert!(m.pause(Duration::ZERO));
    assert!(m.handle(json!({"action":"snapshot"}), &NoFiles).is_err());
    m.resume();
    assert_eq!(snapshot(&m)["readOnly"], false);
    drop(m);
    assert!(!Mailbox::open(dir.path(), true, |_| {}).unwrap().read_only());
}
#[test]
fn upgrades_v1_without_losing_addresses_and_filters_legacy_mail_before_paging() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("mail.sqlite3");
    let db = Connection::open(&path).unwrap();
    db.execute_batch(include_str!("schema.sql")).unwrap();
    for (service, owner, alias, host) in [
        ("DUCK", "main@qq.com", "a@duck.com", "imap.qq.com"),
        (
            "ICLOUD",
            "main@icloud.com",
            "b@icloud.com",
            "imap.mail.me.com",
        ),
    ] {
        db.execute("INSERT INTO mail_address(id,kind,email,email_key,created_at,updated_at) VALUES(?1,'ACCOUNT',?1,?1,1,1),(?2,'ALIAS',?2,?2,1,1)",params![owner,alias]).unwrap();
        db.execute("INSERT INTO mail_account(id,service,imap_host,imap_port,imap_login,folder,tls_enabled,created_at,updated_at)
            VALUES(?1,?2,?3,993,?1,'INBOX',1,1,1)",params![owner,service,host]).unwrap();
        db.execute("INSERT INTO mail_alias(id,account_id,service,created_at,updated_at) VALUES(?1,?2,?3,1,1)",params![alias,owner,service]).unwrap();
        db.execute(
            "INSERT INTO mail_auth(account_id,channel,protected_value,status,created_at,updated_at)
            VALUES(?1,'IMAP',X'1234','READY',1,1)",
            [owner],
        )
        .unwrap();
        db.execute("INSERT INTO mail_cursor(account_id,folder,uid_validity,next_uid,initialized_at,created_at,updated_at)
            VALUES(?1,'INBOX',1,100,1,1,1)",[owner]).unwrap();
        for (uid, sender, subject, read) in [
            (1, "alerts@example.test", "ChatGPT plan", 0),
            (2, "oPeNaI <notice@example.test>", "Plan renewed", 5),
            (3, "team@example.test", "gPt 更新", 0),
            (4, "news@example.test", "plan", 0),
        ] {
            db.execute("INSERT INTO mail_message(id,account_id,alias_id,folder,uid_validity,uid,sender,subject,received_at,read_at,size_bytes,has_attachment,content_state,created_at,updated_at)
                VALUES(?1,?2,?3,'INBOX',1,?4,?5,?6,?4,?7,1,0,'TOO_LARGE',1,1)",params![id(),owner,alias,uid,sender,subject,read]).unwrap();
        }
    }
    drop(db);
    assert!(Mailbox::open(dir.path(), false, |_| {}).is_err());
    let m = Mailbox::open(dir.path(), true, |_| {}).unwrap();
    let info = snapshot(&m);
    assert_eq!(info["accounts"].as_array().unwrap().len(), 2);
    assert_eq!(info["aliases"].as_array().unwrap().len(), 2);
    assert_eq!(info["jobs"], json!([]));
    let secondary = Mailbox::open(dir.path(), false, |_| {}).unwrap();
    for alias in ["a@duck.com", "b@icloud.com"] {
        let page = call(
            &secondary,
            json!({"action":"messages","aliasId":alias,"gptOnly":true,"limit":1,"offset":1}),
        );
        assert_eq!(page["total"], 3);
        assert_eq!(page["unread"], 2);
        assert_eq!(page["items"][0]["subject"], "Plan renewed");
        assert_eq!(page["items"][0]["gptRelated"], true);
        let result = call(
            &m,
            json!({"action":"messages","aliasId":alias,"query":"PLAN","unreadOnly":true,"gptOnly":true}),
        );
        assert_eq!(result["total"], 1);
        assert_eq!(result["items"][0]["subject"], "ChatGPT plan");
        assert_eq!(
            call(&m, json!({"action":"messages","aliasId":alias}))["total"],
            4
        );
    }
    let db = m.db().unwrap();
    assert_eq!(
        db.query_row("PRAGMA user_version", [], |r| r.get::<_, u32>(0))
            .unwrap(),
        2
    );
    assert!(db
        .query_row("PRAGMA foreign_keys", [], |r| r.get::<_, bool>(0))
        .unwrap());
    assert!(!db
        .prepare("PRAGMA foreign_key_check")
        .unwrap()
        .exists([])
        .unwrap());
    assert_eq!(db.query_row("SELECT count(*) FROM mail_auth JOIN mail_cursor USING(account_id) WHERE protected_value=X'1234' AND next_uid=100",[],|r|r.get::<_,i64>(0)).unwrap(),2);
}

#[test]
fn invalid_legacy_references_roll_back_schema_migration() {
    let mut db = Connection::open_in_memory().unwrap();
    db.execute_batch(include_str!("schema.sql")).unwrap();
    db.execute_batch("PRAGMA foreign_keys=OFF; INSERT INTO mail_auth(account_id,channel,created_at,updated_at) VALUES('missing','IMAP',1,1)").unwrap();
    assert!(storage::init(&mut db, false).is_err());
    assert_eq!(
        db.query_row("PRAGMA user_version", [], |r| r.get::<_, u32>(0))
            .unwrap(),
        1
    );
    assert!(db
        .query_row("PRAGMA foreign_keys", [], |r| r.get::<_, bool>(0))
        .unwrap());
    assert!(db.prepare("SELECT gpt_related FROM mail_message").is_err());
}

#[test]
fn unsupported_schema_is_never_reinitialized() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("mail.sqlite3");
    Connection::open(&path)
        .unwrap()
        .execute_batch("PRAGMA user_version=42")
        .unwrap();
    assert!(Mailbox::open(dir.path(), true, |_| {}).is_err());
    assert_eq!(
        Connection::open(&path)
            .unwrap()
            .query_row("PRAGMA user_version", [], |r| r.get::<_, i64>(0))
            .unwrap(),
        42
    );
}
#[test]
fn join_by_owner_ignore_duplicate_request_and_recover_without_replay() {
    let (dir, m, a, b) = setup();
    let c = call(
        &m,
        json!({"action":"saveAlias","email":"other@duck.com","accountId":a}),
    )["id"]
        .as_str()
        .unwrap()
        .to_owned();
    ready(&m, &a, "IMAP");
    ready(&m, &a, "SERVICE");
    let first = {
        let db = m.db().unwrap();
        let Reservation::Started(job) =
            jobs::reserve(&db, Work::Receive { alias_id: b }, "r1", 0).unwrap()
        else {
            panic!()
        };
        let Reservation::Started(batch) = jobs::reserve(
            &db,
            Work::Create {
                account_id: a.clone(),
                label: "".into(),
                count: 2,
            },
            "c1",
            0,
        )
        .unwrap() else {
            panic!()
        };
        db.execute(
            "UPDATE mail_job_item SET state='SENDING' WHERE job_id=? AND ordinal=1",
            [&batch.id],
        )
        .unwrap();
        job.id
    };
    let reply = call(&m, json!({"action":"receive","aliasId":c,"requestId":"r2"}));
    assert_eq!(reply["joined"], true);
    assert_eq!(reply["jobId"], first);
    drop(m);
    let reopened = Mailbox::open(dir.path(), true, |_| panic!()).unwrap();
    let info = snapshot(&reopened);
    let jobs = info["jobs"].as_array().unwrap();
    assert_eq!(jobs.len(), 2);
    let batch = jobs.iter().find(|j| j["kind"] == "CREATE_ALIAS").unwrap();
    assert_eq!(batch["state"], "UNKNOWN");
    assert!(batch.get("items").is_none());
    let detail = call(&reopened, json!({"action":"jobDetail","jobId":batch["id"]}));
    assert_eq!(detail["items"][0]["state"], "UNKNOWN");
    assert_eq!(detail["items"][1]["state"], "NOT_SENT");
    assert!(jobs.iter().any(|j| j["state"] == "INTERRUPTED"));
    assert_eq!(
        call(
            &reopened,
            json!({"action":"create","accountId":a,"requestId":"c1","label":"","count":2})
        )["jobId"],
        batch["id"]
    );
}
#[test]
fn no_cross_provider_remote_requests() {
    let (_d, m, _, _) = setup();
    let a = call(
        &m,
        json!({"action":"saveAccount","email":"main@icloud.com","service":"ICLOUD"}),
    )["id"]
        .clone();
    call(
        &m,
        json!({"action":"saveAlias","email":"one@icloud.com","accountId":a}),
    );
    for request in [
        json!({"action":"create","accountId":a,"label":"","count":1,"requestId":id()}),
        json!({"action":"authorize","accountId":a,"channel":"SERVICE","secret":"input"}),
        json!({"action":"syncPreview"}),
        json!({"action":"saveSchedule","accountId":a,"count":1,"enabled":true,"cron":"0 0 9 * * *","zone":"UTC","revision":0}),
    ] {
        assert!(m.handle(request, &NoFiles).is_err())
    }
    assert_eq!(snapshot(&m)["jobs"], json!([]));
}
#[cfg(windows)]
#[test]
fn duck_authorization_is_separate_and_does_not_create() {
    let (_d, m, a, _) = setup();
    call(
        &m,
        json!({"action":"authorize","channel":"SERVICE","accountId":a,"secret":"test-only-input"}),
    );
    let info = snapshot(&m);
    assert!(!info.to_string().contains("test-only-input"));
    assert_eq!(info["accounts"][0]["imapStatus"], "PENDING");
    assert_eq!(info["accounts"][0]["serviceStatus"], "READY");
    assert_eq!(info["jobs"], json!([]));
    let db = m.db().unwrap();
    assert_eq!(
        provider::secret(&db, &a, "SERVICE").unwrap().as_str(),
        "test-only-input"
    );
    assert!(provider::secret(&db, &a, "IMAP").is_err());
}
#[test]
fn wait_is_not_resumed_or_mislabelled_as_single_receive_after_restart() {
    let (dir, m, account, alias) = setup();
    ready(&m, &account, "IMAP");
    let work = Work::Wait {
        alias_id: alias,
        started_at: now(),
    };
    let Reservation::Started(job) = jobs::reserve(&m.db().unwrap(), work, &id(), 0).unwrap() else {
        panic!()
    };
    m.wait_mode(&job, wait::Mode::Push).unwrap();
    assert_eq!(snapshot(&m)["jobs"][0]["wait"]["mode"], "PUSH");
    drop(job);
    drop(m);
    let reopened = Mailbox::open(dir.path(), true, |_| panic!("unexpected restart")).unwrap();
    let data = snapshot(&reopened);
    assert_eq!(data["jobs"][0]["state"], "INTERRUPTED");
    assert_eq!(data["jobs"][0]["wait"]["mode"], "PUSH");
    assert!(reopened.jobs.lock().unwrap().is_empty());
}

#[test]
fn wait_queued_behind_writer_can_stop_or_expire_before_connecting() {
    let (_d, m, account, alias) = setup();
    ready(&m, &account, "IMAP");
    for expired in [false, true] {
        let request = id();
        let key = format!("wait-{request}");
        let cmd = json!({"action":"waitForMail","aliasId":alias,"requestId":request,
            "startedAt":now()-if expired {60_001} else {0}});
        let db = m.db().unwrap();
        let submit = std::thread::spawn({
            let m = m.clone();
            let cmd = cmd.clone();
            move || call(&m, cmd)
        });
        let start = Instant::now();
        while !m.jobs.lock().unwrap().contains_key(&key) {
            assert!(start.elapsed() < Duration::from_secs(5));
            std::thread::sleep(Duration::from_millis(5));
        }
        if !expired {
            assert_eq!(
                call(&m, json!({"action":"cancel","jobId":key}))["stopping"],
                true
            );
        }
        drop(db);
        assert_eq!(submit.join().unwrap()["jobId"], key);
        loop {
            let data = snapshot(&m);
            let job = data["jobs"]
                .as_array()
                .unwrap()
                .iter()
                .find(|job| job["id"] == key)
                .unwrap();
            if job["state"] != "RUNNING" {
                assert_eq!(
                    job["state"],
                    if expired { "TIMED_OUT" } else { "CANCELLED" }
                );
                assert_eq!(job["wait"]["mode"], "CONNECTING");
                assert_eq!(job["added"], 0);
                break;
            }
            assert!(start.elapsed() < Duration::from_secs(5));
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(call(&m, cmd), json!({"jobId":key,"joined":true}));
        assert_eq!(
            m.db()
                .unwrap()
                .query_row("SELECT last_checked_at FROM mail_cursor", [], |r| r
                    .get::<_, i64>(0))
                .unwrap(),
            0
        );
    }
    assert!(m.jobs.lock().unwrap().is_empty());
}

#[cfg(windows)]
#[test]
fn wait_fallback_preserves_grid_and_uses_processing_time_when_internaldate_is_missing() {
    let (_d, m, account, alias) = setup();
    ready(&m, &account, "IMAP");
    let started = now() - 54_000;
    let work = Work::Wait {
        alias_id: alias.clone(),
        started_at: started,
    };
    let Reservation::Started(job) = jobs::reserve(&m.db().unwrap(), work, &id(), 0).unwrap() else {
        panic!()
    };
    let h =
        "To: note@duck.com\r\nDate: Wed, 01 Jan 2025 08:00:00 +0800\r\nSubject: receipt\r\n\r\n";
    let raw = format!("{h}Message\r\n");
    let replies=format!(
        "* CAPABILITY IMAP4rev1 IDLE\r\na3 OK capabilities\r\na4 NO disabled\r\n\
        * 5 EXISTS\r\n* OK [UIDVALIDITY 45] stable\r\n* OK [UIDNEXT 55] next\r\na5 OK examined\r\n\
        * SEARCH 54\r\na6 OK search\r\n* 1 FETCH (UID 54 RFC822.SIZE {} BODY[HEADER.FIELDS (TO SUBJECT)]<0> {{{}}}\r\n{h})\r\na7 OK header\r\n\
        * 1 FETCH (BODY[]<0> {{{}}}\r\n{raw} UID 54)\r\na8 OK body\r\n",raw.len(),h.len(),raw.len());
    let (session, out) = imap::tests::open_at(54, &replies);
    let mut report = jobs::Report::default();
    m.receive_with(&job, &mut report, |_, _, _, _| Ok(session))
        .unwrap();
    let sent = String::from_utf8(out.take()).unwrap();
    assert_eq!(sent.matches(" LOGIN ").count(), 1);
    assert_eq!(sent.matches(" EXAMINE ").count(), 2);
    assert!(!sent.contains("DONE"));
    assert!(now() >= started + 54_995);
    m.finish(&job, report, Ok(())).unwrap();
    let state = snapshot(&m);
    assert_eq!(
        state["jobs"][0]["wait"],
        json!({"mode":"POLL","deadline":started+60_000,"matched":1})
    );
    let list = call(&m, json!({"action":"messages","aliasId":alias}));
    assert_eq!(list["items"][0]["receivedAt"], 1_735_689_600_000_i64);
}

#[cfg(windows)]
#[test]
fn wait_timeout_does_not_poll_at_sixty_or_treat_disconnect_as_a_refusal() {
    for timeout in [false, true] {
        let (_d, m, account, alias) = setup();
        ready(&m, &account, "IMAP");
        let work = Work::Wait {
            alias_id: alias,
            started_at: now() - if timeout { 59_500 } else { 0 },
        };
        let Reservation::Started(job) = jobs::reserve(&m.db().unwrap(), work, &id(), 0).unwrap()
        else {
            panic!()
        };
        let replies = if timeout {
            "* CAPABILITY IMAP4rev1\r\na3 OK caps\r\n"
        } else {
            "* CAPABILITY IMAP4rev1 IDLE\r\na3 OK caps\r\n+ idling\r\n* BYE offline\r\n"
        };
        let (session, out) = imap::tests::open_at(54, replies);
        let mut report = jobs::Report::default();
        let result = m.receive_with(&job, &mut report, |_, _, _, _| Ok(session));
        assert_eq!(result.is_ok(), timeout);
        m.finish(&job, report, result).unwrap();
        assert_eq!(
            String::from_utf8(out.take())
                .unwrap()
                .matches(" EXAMINE ")
                .count(),
            1
        );
        let state = snapshot(&m);
        assert_eq!(
            state["jobs"][0]["state"],
            if timeout { "TIMED_OUT" } else { "FAILED" }
        );
        assert_eq!(state["accounts"][0]["imapStatus"], "READY");
    }
}

#[cfg(windows)]
#[test]
fn wait_archives_backlog_and_siblings_but_stops_at_first_new_target_uid() {
    let (_dir, m, account, alias) = setup();
    let other = call(
        &m,
        json!({"action":"saveAlias","email":"second@duck.com","accountId":account}),
    )["id"]
        .clone();
    ready(&m, &account, "IMAP");
    let started = now() / 1000 * 1000;
    let work = Work::Wait {
        alias_id: alias.clone(),
        started_at: started,
    };
    let Reservation::Started(job) = jobs::reserve(&m.db().unwrap(), work, &id(), 0).unwrap() else {
        panic!()
    };
    assert_eq!(
        snapshot(&m)["jobs"][0]["wait"]["deadline"],
        started + 60_000
    );
    let duplicate = call(
        &m,
        json!({"action":"receive","aliasId":other,"requestId":id()}),
    );
    assert_eq!(duplicate["jobId"], job.id);
    assert_eq!(duplicate["joined"], true);
    let header = |n, uid, to: &str, age| {
        let date = chrono::DateTime::from_timestamp_millis(started - age)
            .unwrap()
            .format("%d-%b-%Y %H:%M:%S +0000")
            .to_string();
        let h = format!("To: {to}@duck.com\r\nSubject: Notification {uid}\r\n\r\n");
        let raw = format!("{h}Content\r\n");
        format!("* 2 FETCH (UID {uid} RFC822.SIZE {} INTERNALDATE \"{date}\" BODY[HEADER.FIELDS (TO SUBJECT)]<0> {{{}}}\r\n{h})\r\na{n} OK headers\r\n* 2 FETCH (BODY[]<0> {{{}}}\r\n{raw} UID {uid})\r\na{} OK body\r\n",raw.len(),h.len(),raw.len(),n+1)
    };
    let replies=format!(
        "* SEARCH 54 55\r\na3 OK search\r\n{}{}* CAPABILITY IMAP4rev1 IDLE\r\na8 OK capabilities\r\n+ idling\r\n* 6 EXISTS\r\na9 OK idle done\r\n* 6 EXISTS\r\n* OK [UIDVALIDITY 45] same\r\n* OK [UIDNEXT 58] next\r\na10 OK examined\r\n* SEARCH 56 57\r\na11 OK search\r\n{}",
        header(4,54,"note",6000),header(6,55,"second",0),header(12,56,"note",5000)
    );
    let (session, out) = imap::tests::open_at(56, &replies);
    let mut report = jobs::Report::default();
    m.receive_with(&job, &mut report, |_, _, _, _| Ok(session))
        .unwrap();
    assert_eq!(report.added, 3);
    assert_eq!(report.counts[&alias], 2);
    assert_eq!(report.gpt_counts[&alias], 0);
    assert_eq!(report.wait.as_ref().unwrap().matched, 1);
    assert!(String::from_utf8(out.take())
        .unwrap()
        .contains("UID SEARCH UID 56:57"));
    m.finish(&job, report, Ok(())).unwrap();
    let state = snapshot(&m);
    assert_eq!(state["jobs"][0]["state"], "SUCCEEDED");
    assert_eq!(state["jobs"][0]["wait"]["matched"], 1);
    assert_eq!(
        m.db()
            .unwrap()
            .query_row("SELECT next_uid FROM mail_cursor", [], |r| r
                .get::<_, u32>(0))
            .unwrap(),
        57
    );
}

#[cfg(windows)]
#[test]
fn manual_receive_ends_without_waiting_and_picks_up_later_arrivals_on_the_next_click() {
    let (_dir, m, account, alias) = setup();
    ready(&m, &account, "IMAP");
    let receive = |next: u32, replies: &str| {
        let work = Work::Receive {
            alias_id: alias.clone(),
        };
        let Reservation::Started(job) = jobs::reserve(&m.db().unwrap(), work, &id(), 0).unwrap()
        else {
            panic!("expected one new check")
        };
        let mut report = jobs::Report::default();
        let (session, sent) = imap::tests::open_at(next, replies);
        m.receive_with(&job, &mut report, |_, _, _, _| Ok(session))
            .unwrap();
        m.finish(&job, report, Ok(())).unwrap();
        let commands = String::from_utf8(sent.take()).unwrap();
        assert_eq!(commands.matches(" EXAMINE ").count(), 1);
        assert!(commands.contains(" LOGOUT"));
        assert!(!commands.contains(" IDLE") && !commands.contains(" NOOP"));
        commands
    };
    let total = || call(&m, json!({"action":"messages","aliasId":alias}))["total"].clone();
    assert!(!receive(54, "").contains("UID SEARCH"));
    assert_eq!(total(), 0);
    let header = "To: note@duck.com\r\nSubject: Late arrival\r\n\r\n";
    let raw = format!("{header}Body\r\n");
    let replies = format!(
        "* SEARCH 54\r\na3 OK search\r\n\
        * 1 FETCH (UID 54 RFC822.SIZE {} BODY[HEADER.FIELDS (TO SUBJECT)]<0> {{{}}}\r\n{header})\r\na4 OK headers\r\n\
        * 1 FETCH (BODY[]<0> {{{}}}\r\n{raw} UID 54)\r\na5 OK body\r\n",
        raw.len(), header.len(), raw.len()
    );
    assert!(receive(55, &replies).contains("UID SEARCH UID 54:54"));
    assert_eq!(total(), 1);
    assert!(!receive(55, "").contains("UID SEARCH"));
    assert_eq!(total(), 1);
}

#[cfg(windows)]
#[test]
fn manual_receive_persists_only_unambiguous_mail_and_resumes_after_disconnect() {
    let (_d, m, a, b) = setup();
    let c = call(
        &m,
        json!({"action":"saveAlias","email":"second@duck.com","accountId":a}),
    )["id"]
        .as_str()
        .unwrap()
        .to_owned();
    ready(&m, &a, "IMAP");
    let Reservation::Started(job) = jobs::reserve(
        &m.db().unwrap(),
        Work::Receive {
            alias_id: b.clone(),
        },
        "r",
        0,
    )
    .unwrap() else {
        panic!()
    };
    let mut report = jobs::Report::default();
    let response = |n: u32, uid: u32, to: &str, matched: bool| {
        let h = format!("To: {to}\r\nFrom: Lab <test@example.test>\r\nSubject: Note {uid}\r\n\r\n");
        let raw = format!("{h}Sample {uid}\r\n");
        let mut reply=format!("* 2 FETCH (UID {uid} RFC822.SIZE {} INTERNALDATE \" 1-Jan-2025 08:00:00 +0800\" BODY[HEADER.FIELDS (TO SUBJECT)]<0> {{{}}}\r\n{h})\r\na{n} OK headers\r\n",raw.len(),h.len());
        if matched {
            reply += &format!(
                "* 2 FETCH (BODY[]<0> {{{}}}\r\n{raw} UID {uid})\r\na{} OK body\r\n",
                raw.len(),
                n + 1
            )
        }
        reply
    };
    let first = format!(
        "* SEARCH 54 60\r\na3 OK search\r\n{}",
        response(4, 54, "note@duck.com", true)
    );
    let (session, _) = imap::tests::open(&first);
    let result = m.receive_with(&job, &mut report, |_, _, _, _| Ok(session));
    assert!(result.is_err());
    let progress = || {
        m.db()
            .unwrap()
            .query_row(
                "SELECT next_uid,last_checked_at FROM mail_cursor",
                [],
                |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)),
            )
            .unwrap()
    };
    assert_eq!(progress(), (55, 0));
    let rest = format!(
        "* SEARCH 54 60 80 81\r\na3 OK search\r\n{}{}",
        response(4, 60, "note@duck.com, second@duck.com", false),
        response(5, 80, "second@duck.com", true)
    );
    let (session, sent) = imap::tests::open(&rest);
    m.receive_with(&job, &mut report, |_, _, _, _| Ok(session))
        .unwrap();
    let commands = String::from_utf8(sent.borrow().clone()).unwrap();
    assert!(commands.contains("UID SEARCH UID 55:80"));
    assert_eq!(commands.matches("BODY.PEEK[]").count(), 1);
    assert_eq!(progress().0, 81);
    assert!(progress().1 > 0);
    assert_eq!(report.counts[&c], 1);
    assert_eq!(report.counts[&b], 1);
    assert_eq!(report.unmatched, 1);
    m.finish(&job, report, Ok(())).unwrap();
    let results = call(
        &m,
        json!({"action":"messages","aliasId":b,"query":"NoTe","unreadOnly":true}),
    );
    assert_eq!(results["total"], 1);
    let key = &results["items"][0]["id"];
    assert!(m
        .handle(
            json!({"action":"detail","aliasId":c,"messageId":key}),
            &NoFiles
        )
        .is_err());
    let read = call(&m, json!({"action":"detail","aliasId":b,"messageId":key}));
    assert!(read["body"].as_str().unwrap().contains("Sample 54"));
    assert_eq!(
        call(
            &m,
            json!({"action":"messages","aliasId":b,"unreadOnly":true})
        )["total"],
        0
    );
    assert_eq!(
        call(
            &m,
            json!({"action":"messages","aliasId":c,"unreadOnly":true})
        )["total"],
        1
    );
    assert_eq!(
        call(&m, json!({"action":"messages","aliasId":c,"query":"%"}))["total"],
        0
    );
}
