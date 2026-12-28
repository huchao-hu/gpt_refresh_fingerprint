use super::*;

const SHARED: &str = "desk@163.com";
const INBOX: &str = "real@icloud.com";

fn later(service: &str, login: &str) -> Value {
    json!({"action":"addAccount","service":service,"email":SHARED,"mode":"later","imapLogin":login})
}

fn account<'a>(snapshot: &'a Value, id: &Value) -> &'a Value {
    snapshot["accounts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| &a["id"] == id)
        .unwrap()
}

fn direct<'a>(snapshot: &'a Value, id: &Value) -> &'a Value {
    snapshot["aliases"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| &a["id"] == id)
        .unwrap()
}

fn edit(id: &Value, revision: i64, login: &str) -> Value {
    json!({"action":"saveAccount","service":"ICLOUD","id":id,"email":SHARED,
        "label":"改名","revision":revision,"imapLogin":login})
}

#[test]
fn same_card_distinct_services_both_orders_and_removed_reservations() {
    for first in [true, false] {
        let (_dir, m, _, _) = setup();
        let cloud = later("ICLOUD", INBOX);
        let net = later(storage::NETEASE, SHARED);
        let (left, right) = if first {
            (&cloud, &net)
        } else {
            (&net, &cloud)
        };
        call(&m, left.clone());
        call(&m, right.clone());
        let data = snapshot(&m);
        for (service, inbox) in [("ICLOUD", INBOX), (storage::NETEASE, SHARED)] {
            let rows: Vec<_> = data["accounts"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|a| a["service"] == service && a["email"] == SHARED)
                .collect();
            assert_eq!(rows.len(), 1);
            let id = &rows[0]["id"];
            assert_eq!(direct(&data, id)["email"], inbox);
            let mut again = later(service, inbox);
            again["email"] = json!("  DESK@163.COM  ");
            assert!(m.handle(again.clone(), &NoFiles).is_err());
            let result = call(
                &m,
                json!({"action":"change","operation":"remove","items":[{"id":id,"revision":1}]}),
            );
            assert_eq!(result["results"][0]["state"], "OK");
            assert!(m.handle(again, &NoFiles).is_err());
        }
        assert_eq!(snapshot(&m)["accounts"].as_array().unwrap().len(), 3);
    }
}

#[test]
fn legacy_save_does_not_reserve_an_implicit_login_over_163() {
    for cloud_first in [true, false] {
        let (_dir, m, _, _) = setup();
        let net = later(storage::NETEASE, SHARED);
        if !cloud_first {
            call(&m, net.clone());
        }
        let id = call(
            &m,
            json!({"action":"saveAccount","email":SHARED,"service":"ICLOUD"}),
        )["id"]
            .clone();
        if cloud_first {
            call(&m, net);
        }
        let data = snapshot(&m);
        assert_eq!(direct(&data, &id)["email"], "");
        assert_eq!(
            account(&data, &id)["imapLoginState"],
            if cloud_first { "REVIEW" } else { "UNSET" }
        );
    }
}

#[test]
fn deferred_icloud_does_not_claim_163_on_restart_or_rename() {
    for first in [true, false] {
        let (dir, m, _, _) = setup();
        let cloud = later("ICLOUD", "");
        let net = later(storage::NETEASE, SHARED);
        if !first {
            call(&m, net.clone());
        }
        let id = call(&m, cloud)["id"].clone();
        if first {
            call(&m, net);
        }
        call(&m, edit(&id, 1, ""));
        drop(m);
        let m = Mailbox::open(dir.path(), true, |_| {}).unwrap();
        let data = snapshot(&m);
        let a = account(&data, &id);
        assert_eq!(a["imapLoginState"], "UNSET");
        assert_eq!(a["imapLogin"], "");
        assert_eq!(direct(&data, &id)["email"], "");
        assert!(direct(&data, &id)["directIssue"].is_string());
        assert!(
            crate::receive::check_route_target(&m.db().unwrap(), id.as_str().unwrap()).is_err()
        );
        assert!(m.handle(edit(&id, 2, SHARED), &NoFiles).is_err());
        call(&m, edit(&id, 2, INBOX));
        let data = snapshot(&m);
        assert_eq!(account(&data, &id)["imapStatus"], "PENDING");
        assert_eq!(account(&data, &id)["initializedAt"], 0);
        assert_eq!(direct(&data, &id)["email"], INBOX);
    }
}

fn legacy(m: &Arc<Mailbox>) -> Value {
    let id = call(m, later("ICLOUD", SHARED))["id"].clone();
    m.db()
        .unwrap()
        .execute(
            "UPDATE mail_account SET imap_login_state='LEGACY' WHERE id=?",
            [id.as_str().unwrap()],
        )
        .unwrap();
    id
}

#[test]
fn old_default_login_retains_original_and_apple_session_without_claiming_delivery() {
    let (dir, m, _, _) = setup();
    let cloud = legacy(&m);
    ready(&m, cloud.as_str().unwrap(), "SERVICE");
    let before = snapshot(&m);
    let net = call(&m, later(storage::NETEASE, SHARED))["id"].clone();
    let data = snapshot(&m);
    assert_ne!(before["addressVersion"], data["addressVersion"]);
    assert_eq!(direct(&data, &net)["email"], SHARED);
    let row = account(&data, &cloud);
    assert_eq!(row["previousImapLogin"], SHARED);
    assert_eq!(row["imapLogin"], "");
    assert_eq!(row["imapLoginState"], "REVIEW");
    assert_eq!(row["serviceStatus"], "READY");
    assert_eq!(direct(&data, &cloud)["email"], "");
    assert!(m.handle(edit(&cloud, 2, SHARED), &NoFiles).is_err());
    call(&m, edit(&cloud, 2, ""));
    drop(m);
    let m = Mailbox::open(dir.path(), true, |_| {}).unwrap();
    let data = snapshot(&m);
    assert_eq!(account(&data, &cloud)["previousImapLogin"], SHARED);
    assert!(crate::receive::check_route_target(&m.db().unwrap(), cloud.as_str().unwrap()).is_err());
    call(&m, edit(&cloud, 3, INBOX));
    let data = snapshot(&m);
    assert_eq!(account(&data, &cloud)["imapLogin"], INBOX);
    assert_eq!(account(&data, &cloud)["serviceStatus"], "READY");
    assert_eq!(direct(&data, &net)["email"], SHARED);
}

#[test]
fn real_login_or_any_evidence_of_previous_use_blocks_automatic_review() {
    for sql in [
        "UPDATE mail_account SET imap_login_state='NORMAL' WHERE id=?",
        "UPDATE mail_auth SET status='REAUTH' WHERE channel='IMAP' AND account_id=?",
        "UPDATE mail_auth SET verified_at=1 WHERE channel='IMAP' AND account_id=?",
        "UPDATE mail_auth SET protected_value=X'01' WHERE channel='IMAP' AND account_id=?",
        "INSERT INTO mail_cursor(account_id,folder,uid_validity,next_uid,initialized_at,created_at,updated_at) VALUES(?,'OldFolder',1,20,1,1,1)",
        "INSERT INTO mail_message(id,account_id,alias_id,folder,uid_validity,uid,sender,subject,received_at,size_bytes,has_attachment,content_state,created_at,updated_at)
        VALUES('x',?1,?1,'INBOX',1,10,'a','b',5,10,0,'UNREADABLE',1,1)",
        "INSERT INTO mail_job(id,account_id,kind,origin,request_id,state,created_at,updated_at) VALUES('job',?,'RECEIVE','MANUAL','test','SUCCEEDED',1,1)",
    ] {
        let (_dir,m,_,_)=setup();
        let cloud=legacy(&m);
        m.db().unwrap().execute(sql,[cloud.as_str().unwrap()]).unwrap();
        let before=snapshot(&m);
        assert!(m.handle(later(storage::NETEASE,SHARED),&NoFiles).is_err(),"{sql}");
        assert_eq!(snapshot(&m),before);
    }
}

#[test]
fn concurrent_duplicates_and_ordinary_alias_collisions_stay_blocked() {
    let (_dir, m, _, _) = setup();
    let results = std::thread::scope(|scope| {
        let submit = || m.handle(later("ICLOUD", INBOX), &NoFiles).is_ok();
        let other = scope.spawn(submit);
        usize::from(submit()) + usize::from(other.join().unwrap())
    });
    assert_eq!(results, 1);
    assert!(m
        .handle(
            json!({"action":"saveAccount","service":"DUCK","email":"note@duck.com"}),
            &NoFiles
        )
        .is_err());
    assert!(m.handle(json!({"action":"saveAccount","service":"ICLOUD","email":SHARED,"imapLogin":"another@icloud.com"}),&NoFiles).is_err());
}
