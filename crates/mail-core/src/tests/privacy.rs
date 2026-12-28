use super::*;

#[test]
fn existing_qq_upgrades_once_without_changing_disabled_alias_cursor_or_read_state() {
    let (dir, m, owner, child) = setup();
    ready(&m, &owner, "IMAP");
    let db = m.db().unwrap();
    routing::strip_routes(&db);
    db.execute_batch("DROP TRIGGER qq_delivery_address;
        DROP TRIGGER icloud_delivery_address;
        ALTER TABLE mail_auth DROP COLUMN icloud_login_at;
        ALTER TABLE mail_auth DROP COLUMN icloud_renew_at;
        DELETE FROM mail_alias WHERE id=account_id;
        UPDATE mail_address SET state='DISABLED',revision=9,deleted_at=14 WHERE kind='ALIAS';
        INSERT INTO mail_message(id,account_id,alias_id,folder,uid_validity,uid,sender,subject,received_at,read_at,size_bytes,has_attachment,content_state,created_at,updated_at)
            SELECT 'history',account_id,id,'INBOX',45,53,'sender','GPT',8,11,1,0,'UNREADABLE',9,9 FROM mail_alias;
        PRAGMA user_version=6;").unwrap();
    drop(db);
    drop(m);
    assert!(Mailbox::open(dir.path(), false, |_| {}).is_err());
    for _ in 0..2 {
        let m = Mailbox::open(dir.path(), true, |_| {}).unwrap();
        let state = snapshot(&m);
        assert_eq!(state["aliases"].as_array().unwrap().len(), 2);
        assert_eq!(state["aliases"][0]["id"], owner);
        assert_eq!(state["aliases"][0]["direct"], true);
        assert_eq!(state["aliases"][1]["id"], child);
        assert_eq!(state["aliases"][1]["deletedAt"], 14);
        assert_eq!(state["aliases"][1]["revision"], 9);
        let db = m.db().unwrap();
        assert!(db
            .prepare(
                "SELECT 1 FROM mail_message m JOIN mail_cursor c ON c.account_id=m.account_id
            WHERE m.alias_id=? AND m.read_at=11 AND c.next_uid=54 AND c.uid_validity=45"
            )
            .unwrap()
            .exists([&child])
            .unwrap());
        assert!(!db
            .prepare("PRAGMA foreign_key_check")
            .unwrap()
            .exists([])
            .unwrap());
    }
}

#[test]
fn removal_racing_with_receive_or_database_error_rolls_back_content_and_dedup() {
    let (dir, m, owner, child) = setup();
    ready(&m, &owner, "IMAP");
    let reader = Mailbox::open(dir.path(), false, |_| {}).unwrap();
    m.db().unwrap().execute_batch("INSERT INTO mail_message(id,account_id,alias_id,folder,uid_validity,uid,sender,subject,received_at,size_bytes,has_attachment,content_state,created_at,updated_at,qq_key)
        SELECT 'test',account_id,id,'INBOX',45,53,'sender','mail',1,2,1,'COMPLETE',1,1,zeroblob(32) FROM mail_alias WHERE id<>account_id;
        INSERT INTO mail_content(message_id,protected_mime,created_at,updated_at) VALUES('test',X'1234',1,1);").unwrap();
    let preview = json!({"action":"aliasRemovalPreview","items":[{"id":child,"revision":1}]});
    let remove = json!({"action":"removeAliases","items":call(&m,preview.clone())["items"]});
    assert!(reader.handle(remove.clone(), &NoFiles).is_err());
    let Reservation::Started(job) = jobs::reserve(
        &m.db().unwrap(),
        Work::Receive { alias_id: owner },
        &id(),
        0,
    )
    .unwrap() else {
        panic!()
    };
    assert!(m.handle(preview, &NoFiles).is_err());
    assert_eq!(call(&m, remove.clone())["results"][0]["state"], "FAILED");
    m.finish(&job, jobs::Report::default(), Ok(())).unwrap();
    m.db().unwrap().execute_batch("CREATE TRIGGER fail_remove BEFORE UPDATE OF deleted_at ON mail_address BEGIN SELECT RAISE(ABORT,'abort');END;").unwrap();
    assert_eq!(call(&m, remove.clone())["results"][0]["state"], "FAILED");
    let db = m.db().unwrap();
    assert!(db.prepare("SELECT 1 FROM mail_content c JOIN mail_message m ON m.id=c.message_id WHERE m.alias_id=?").unwrap().exists([&child]).unwrap());
    assert!(!db
        .prepare("SELECT 1 FROM mail_qq_seen")
        .unwrap()
        .exists([])
        .unwrap());
    db.execute_batch("DROP TRIGGER fail_remove").unwrap();
    drop(db);
    assert_eq!(call(&m, remove)["results"][0]["state"], "OK");
}

#[test]
fn icloud_page_removal_is_scoped_and_later_pull_cannot_revive_addresses() {
    let (_dir, m, _, _) = setup();
    let owner = call(
        &m,
        json!({"action":"saveAccount","service":"ICLOUD","email":"owner@icloud.com"}),
    )["id"]
        .clone();
    let rows:Vec<_>=(0..750).map(|i|json!({"emailAddress":format!("list{i}@icloud.com"),"id":format!("id-{i}"),"active":i%2==0})).collect();
    let data = json!({"privateEmailList":rows,"inactivePrivateEmailList":[]});
    let sync = || {
        let plan = preview_fixture(&m, &owner, &data).unwrap();
        call(
            &m,
            json!({"action":"syncApply","previewId":plan["previewId"]}),
        )
    };
    assert_eq!(sync()["added"], 750);
    m.db().unwrap().execute_batch("BEGIN;
        WITH RECURSIVE numbers(n) AS (SELECT 1 UNION ALL SELECT n+1 FROM numbers WHERE n<50)
        INSERT INTO mail_message(id,account_id,alias_id,folder,uid_validity,uid,sender,subject,received_at,size_bytes,has_attachment,content_state,created_at,updated_at)
        SELECT a.id||n,a.account_id,a.id,'INBOX',1,row_number() OVER (), 's','OpenAI',n,2,n%2,'COMPLETE',1,1
        FROM mail_alias a CROSS JOIN numbers WHERE a.service='ICLOUD' AND a.id<>a.account_id;
        INSERT INTO mail_content(message_id,protected_mime,created_at,updated_at) SELECT id,X'1234',1,1 FROM mail_message;
        COMMIT;").unwrap();
    let state = snapshot(&m);
    let selected: Vec<_> = state["aliases"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|a| a["accountId"] == owner && a["direct"] == false)
        .take(50)
        .collect();
    let preview = call(&m, json!({"action":"aliasRemovalPreview","items":selected}));
    assert!(preview["items"]
        .as_array()
        .unwrap()
        .iter()
        .all(|a| a["messages"] == 50 && a["withAttachments"] == 25));
    let reply = call(
        &m,
        json!({"action":"removeAliases","items":preview["items"]}),
    );
    assert_eq!(
        reply["results"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|v| v["state"] == "OK")
            .count(),
        50
    );
    let repeated = sync();
    assert_eq!(repeated["duplicates"], 750);
    assert_eq!(repeated["added"], 0);
    let state = snapshot(&m);
    assert_eq!(
        state["aliases"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|a| a["deletedAt"] != 0)
            .count(),
        50
    );
    let db = m.db().unwrap();
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM mail_message m JOIN mail_content c ON m.id=c.message_id",
            [],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        35000
    );
    assert!(!db
        .prepare("PRAGMA foreign_key_check")
        .unwrap()
        .exists([])
        .unwrap());
    drop(db);
    let restored = call(
        &m,
        json!({"action":"change","operation":"restore","items":[{"id":selected[0]["id"],"revision":2}]}),
    );
    assert_eq!(restored["results"][0]["state"], "OK");
    assert_eq!(
        call(&m, json!({"action":"messages","aliasId":selected[0]["id"]}))["total"],
        0
    );
    let after = snapshot(&m);
    let first = after["aliases"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["id"] == selected[0]["id"])
        .unwrap();
    assert_eq!(first["state"], selected[0]["state"]);
}

#[test]
fn direct_addresses_coexist_with_duck_and_can_never_be_purged() {
    let (_dir, m, qq, _) = setup();
    let netease = {
        let mut db = m.db().unwrap();
        let tx = db.transaction().unwrap();
        let account = serde_json::from_value(
            json!({"service":storage::NETEASE,"email":"owner@163.com","label":"网易"}),
        )
        .unwrap();
        let key = storage::NewAccount::later(&tx, &account).unwrap();
        tx.commit().unwrap();
        key
    };
    let child = call(
        &m,
        json!({"action":"saveAlias","accountId":netease,"email":"forward@duck.com"}),
    );
    let state = snapshot(&m);
    let aliases = state["aliases"].as_array().unwrap();
    assert_eq!(aliases.len(), 4);
    assert_eq!(
        aliases.iter().find(|a| a["id"] == child["id"]).unwrap()["service"],
        "DUCK"
    );
    for id in [&qq, &netease] {
        let direct = aliases.iter().find(|a| a["id"] == *id).unwrap();
        assert_eq!(direct["direct"], true);
        assert_eq!(direct["accountId"], *id);
        let items = json!([{"id":id,"revision":1,"messages":0,"withAttachments":0,"stamp":"fake"}]);
        assert!(m
            .handle(
                json!({"action":"aliasRemovalPreview","items":items}),
                &NoFiles
            )
            .is_err());
        assert_eq!(
            call(&m, json!({"action":"removeAliases","items":items}))["results"][0]["state"],
            "FAILED"
        );
        assert!(jobs::ready(&m.db().unwrap(), id, "SERVICE").is_err());
        ready(&m, id, "SERVICE");
        call(
            &m,
            json!({"action":"saveSchedule","accountId":id,"enabled":true,"cron":"0 0 9 * * *","zone":"UTC","count":1,"revision":0}),
        );
    }
}

#[test]
fn removal_verifies_exact_mail_set_and_purges_only_confirmed_aliases() {
    let (_dir, m, owner, a) = setup();
    let b = call(
        &m,
        json!({"action":"saveAlias","accountId":owner,"email":"second@duck.com"}),
    )["id"]
        .clone();
    {
        let db = m.db().unwrap();
        for i in 1..=125 {
            let alias = if i == 125 { &owner } else { &a };
            db.execute("INSERT INTO mail_message(id,account_id,alias_id,folder,uid_validity,uid,sender,subject,received_at,size_bytes,has_attachment,content_state,created_at,updated_at,qq_key)
                VALUES(?1,?2,?3,'INBOX',1,?4,'s','test',4,500,1,'COMPLETE',1,1,zeroblob(32))",params![format!("m{i}"),owner,alias,i]).unwrap();
            db.execute("INSERT INTO mail_content(message_id,protected_mime,created_at,updated_at) VALUES(?1,X'1234',1,1)",[format!("m{i}")]).unwrap();
        }
    }
    let preview = || {
        call(
            &m,
            json!({"action":"aliasRemovalPreview","items":[{"id":a,"revision":1},{"id":b,"revision":1}]}),
        )
    };
    let remove = |p: &Value| call(&m, json!({"action":"removeAliases","items":p["items"]}));
    let p = preview();
    assert_eq!(p["items"][0]["messages"], 124);
    assert_eq!(p["items"][0]["withAttachments"], 124);
    m.db()
        .unwrap()
        .execute("UPDATE mail_message SET uid=9000 WHERE id='m1'", [])
        .unwrap();
    let partial = remove(&p);
    assert_eq!(partial["results"][0]["state"], "FAILED");
    assert_eq!(partial["results"][1]["state"], "OK");
    let current = call(
        &m,
        json!({"action":"aliasRemovalPreview","items":[{"id":a,"revision":1}]}),
    );
    assert_eq!(current["items"][0]["messages"], 124);
    assert_eq!(remove(&current)["results"][0]["state"], "OK");
    assert_eq!(
        call(
            &m,
            json!({"action":"change","operation":"restore","items":[{"id":a,"revision":2}]})
        )["results"][0]["state"],
        "OK"
    );
    assert_eq!(
        call(&m, json!({"action":"messages","aliasId":a}))["total"],
        0
    );
    assert_eq!(
        call(&m, json!({"action":"messages","aliasId":owner}))["total"],
        1
    );
    let db = m.db().unwrap();
    assert_eq!(
        db.query_row("SELECT count(*) FROM mail_content", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        1
    );
    assert_eq!(
        db.query_row("SELECT count(*) FROM mail_qq_seen", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        124
    );
}
