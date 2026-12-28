use super::*;

fn direct<'a>(state: &'a Value, id: &str) -> &'a Value {
    let mut matches = state["aliases"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|row| row["accountId"] == id && row["direct"] == true);
    let row = matches.next().expect("缺少直收入口");
    assert_eq!(row["id"], id);
    assert!(matches.next().is_none());
    row
}

#[test]
fn v8_upgrade_preserves_sessions_history_and_blocked_addresses() {
    let mut db = Connection::open_in_memory().unwrap();
    for script in [
        include_str!("../schema.sql"),
        include_str!("../migrate_v2.sql"),
        include_str!("../migrate_v3.sql"),
        include_str!("../migrate_v4.sql"),
        include_str!("../migrate_v5.sql"),
        include_str!("../migrate_v6.sql"),
        include_str!("../migrate_v7.sql"),
        include_str!("../migrate_v8.sql"),
    ] {
        db.execute_batch(script).unwrap();
    }
    db.execute_batch(
        "INSERT INTO mail_address(id,kind,email,email_key,state,deleted_at,created_at,updated_at)
         VALUES ('active','ACCOUNT','card@example.org','card@example.org','ACTIVE',0,1,1),
                ('removed','ACCOUNT','old@icloud.com','old@icloud.com','ACTIVE',4,2,4),
                ('disabled','ACCOUNT','off@icloud.com','off@icloud.com','DISABLED',0,1,1),
                ('child','ALIAS','child@icloud.com','child@icloud.com','DISABLED',9,1,1);
         INSERT INTO mail_account(id,service,service_login,imap_host,imap_port,imap_login,folder,tls_enabled,created_at,updated_at)
         SELECT id,'ICLOUD','apple-'||id,'imap.mail.me.com',993,
                CASE id WHEN 'active' THEN 'Active@iCloud.com' WHEN 'removed' THEN 'short' ELSE 'CHILD@iCloud.com' END,
                'INBOX',1,1,1 FROM mail_address WHERE kind='ACCOUNT';
         INSERT INTO mail_alias(id,account_id,service,remote_id,created_at,updated_at)
         VALUES('child','active','ICLOUD','apple-id',1,1);
         INSERT INTO mail_cursor(account_id,folder,uid_validity,next_uid,initialized_at,created_at,updated_at)
         VALUES('active','INBOX',7,11,1,1,1);
         INSERT INTO mail_message(id,account_id,alias_id,folder,uid_validity,uid,sender,subject,received_at,size_bytes,has_attachment,content_state,created_at,updated_at)
         VALUES('message','active','child','INBOX',7,10,'s','test',1,4,0,'UNREADABLE',1,1);
         INSERT INTO mail_job(id,account_id,alias_id,kind,origin,request_id,state,created_at,updated_at,summary_json)
         VALUES('history','active','child','RECEIVE','MANUAL','req','SUCCEEDED',1,1,'{\"added\":1,\"counts\":{\"child\":1}}');"
    ).unwrap();
    db.execute(
        "INSERT INTO mail_auth(account_id,channel,status,protected_value,icloud_login_at,icloud_renew_at,last_pull_at,created_at,updated_at)
         VALUES('active','SERVICE','READY',X'0102',?1,55,44,1,1),('active','IMAP','READY',X'0304',0,0,0,1,1)",
        [now()],
    ).unwrap();
    assert!(storage::init(&mut db, true).is_err());
    assert_eq!(
        db.query_row("PRAGMA user_version", [], |r| r.get::<_, u32>(0))
            .unwrap(),
        8
    );
    // 在 v9 建触发器和补行之间注入失败，确认包括旧触发器在内的整次迁移可回滚重试。
    db.execute_batch(
        "CREATE TEMP TRIGGER stop_upgrade BEFORE INSERT ON mail_alias WHEN NEW.id='disabled'
         BEGIN SELECT RAISE(ABORT,'fixture: interrupted'); END;",
    )
    .unwrap();
    assert!(storage::init(&mut db, false).is_err());
    assert_eq!(
        db.query_row("PRAGMA user_version", [], |r| r.get::<_, u32>(0))
            .unwrap(),
        8
    );
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM mail_alias WHERE id=account_id",
            [],
            |r| r.get::<_, u32>(0)
        )
        .unwrap(),
        0
    );
    db.execute_batch("DROP TRIGGER stop_upgrade").unwrap();
    for read_only in [false, true, false] {
        storage::init(&mut db, read_only).unwrap();
        let data = storage::snapshot(&db, read_only, false, None).unwrap();
        assert_eq!(data["aliases"].as_array().unwrap().len(), 4);
        let active = direct(&data, "active");
        assert_eq!(active["email"], "active@icloud.com");
        assert!(active.get("directIssue").is_none());
        let card = &data["accounts"][0];
        assert_eq!(card["createdAt"], 1);
        assert_eq!(data["accounts"][2]["id"], "removed");
        assert_eq!(data["accounts"][2]["createdAt"], 2);
        assert_eq!(card["email"], "card@example.org");
        assert_eq!(card["appleLogin"], "apple-active");
        assert_eq!(card["imapLogin"], "Active@iCloud.com");
        assert_eq!(card["serviceStatus"], "READY");
        assert_eq!(card["imapStatus"], "READY");
        assert_eq!(card["lastPullAt"], 44);
        assert_eq!(data["jobs"][0]["id"], "history");
        assert_eq!(data["jobs"][0]["added"], 1);
        assert_eq!(
            storage::unread_counts(&db, &["child".into()]).unwrap()["child"],
            1
        );
        assert_eq!(direct(&data, "removed")["deletedAt"], 4);
        assert_eq!(direct(&data, "disabled")["state"], "DISABLED");
        for id in ["removed", "disabled"] {
            let row = direct(&data, id);
            assert_eq!(row["email"], "");
            assert!(row["directIssue"].as_str().unwrap().contains("IMAP"));
        }
        assert!(db.prepare("SELECT 1 FROM mail_auth a JOIN mail_cursor c USING(account_id) WHERE a.protected_value=X'0102' AND a.icloud_renew_at=55 AND c.next_uid=11").unwrap().exists([]).unwrap());
        assert!(!db
            .prepare("PRAGMA foreign_key_check")
            .unwrap()
            .exists([])
            .unwrap());
    }
}

#[test]
fn direct_uses_actual_login_and_validates_new_or_changed_addresses() {
    let (_dir, m, _, _) = setup();
    let create = |email: &str, login: &str| json!({"action":"saveAccount","service":"ICLOUD","email":email,"imapLogin":login});
    let owner = call(&m, create("card@icloud.com", "My@iCloud.com"))["id"].clone();
    let second = call(&m, create("second@example.test", "short"))["id"].clone();
    let data = snapshot(&m);
    assert_eq!(
        direct(&data, owner.as_str().unwrap())["email"],
        "my@icloud.com"
    );
    let short = direct(&data, second.as_str().unwrap());
    assert_eq!(short["email"], "");
    assert!(short["directIssue"].as_str().unwrap().contains("完整"));
    let child = call(
        &m,
        json!({"action":"saveAlias","accountId":owner,"email":"old@icloud.com","state":"DISABLED"}),
    );
    let edit = |login: &str| {
        json!({"action":"saveAccount","service":"ICLOUD","id":second,"revision":1,
        "email":"second@example.test","imapLogin":login,"label":"新标签"})
    };
    for request in [
        create("other@example.test", "MY@icloud.com"),
        create("my@icloud.com", "other@icloud.com"),
        create("other@example.test", "owner@qq.com"),
        edit("my@icloud.com"),
        edit("card@icloud.com"),
        edit("OLD@icloud.com"),
        json!({"action":"saveAlias","accountId":owner,"email":"my@icloud.com"}),
        json!({"action":"saveAlias","accountId":second,"email":"MY@icloud.com"}),
        json!({"action":"saveAccount","service":"DUCK","email":"other@qq.com","imapLogin":"MY@icloud.com"}),
    ] {
        assert!(m.handle(request.clone(), &NoFiles).is_err(), "{request}");
    }
    call(&m, edit("fresh@icloud.com"));
    let data = snapshot(&m);
    let fixed = direct(&data, second.as_str().unwrap());
    assert_eq!(fixed["email"], "fresh@icloud.com");
    assert_eq!(fixed["label"], "新标签");
    assert!(!fixed["directIssue"].is_string());
    let old = data["aliases"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == child["id"])
        .unwrap();
    assert_eq!(old["state"], "DISABLED");
    assert!(m
        .handle(
            json!({"action":"aliasRemovalPreview","items":[fixed]}),
            &NoFiles
        )
        .is_err());
}

#[test]
fn old_duplicate_logins_allow_label_edits_and_can_be_repaired() {
    let (_dir, m, _, _) = setup();
    let add = |email: &str| {
        call(
            &m,
            json!({"action":"saveAccount","service":"ICLOUD","email":email}),
        )["id"]
            .clone()
    };
    let first = add("first@example.org");
    let second = add("second@example.org");
    // 模拟旧库中两个主卡共用一个实际登录邮箱，其中一个还带有旧资料包的空白。
    m.db().unwrap().execute(
        "UPDATE mail_account SET imap_login=CASE id WHEN ?1 THEN ' Login@163.com ' ELSE 'login@163.com' END WHERE service='ICLOUD'",
        [first.as_str().unwrap()],
    ).unwrap();
    let data = snapshot(&m);
    for id in [&first, &second] {
        let id = id.as_str().unwrap();
        let row = direct(&data, id);
        assert_eq!(row["email"], "");
        assert_eq!(row["directIssue"], storage::CONFLICTING_LOGIN);
        assert_eq!(
            storage::icloud_direct_key(&m.db().unwrap(), id, "login@163.com")
                .unwrap_err()
                .to_string(),
            storage::CONFLICTING_LOGIN
        );
    }
    {
        let mut db = m.db().unwrap();
        let tx = db.transaction().unwrap();
        let account =
            serde_json::from_value(json!({"service":storage::NETEASE,"email":"login@163.com"}))
                .unwrap();
        assert!(storage::NewAccount::later(&tx, &account).is_err());
    }
    let update = |revision: i64, login: &str| {
        call(
            &m,
            json!({"action":"saveAccount",
        "service":"ICLOUD","id":first,"email":"first@example.org","revision":revision,
        "imapLogin":login,"label":"已核对"}),
        )
    };
    ready(&m, first.as_str().unwrap(), "IMAP");
    update(1, "Login@163.com");
    let data = snapshot(&m);
    let card = data["accounts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["id"] == first)
        .unwrap();
    assert_eq!(card["imapStatus"], "READY");
    assert_eq!(card["cursorState"], "READY");
    assert_eq!(card["imapLogin"], "Login@163.com");
    assert_eq!(direct(&data, first.as_str().unwrap())["label"], "已核对");
    assert_eq!(direct(&data, first.as_str().unwrap())["email"], "");
    update(2, "fixed@icloud.com");
    let data = snapshot(&m);
    assert_eq!(
        direct(&data, first.as_str().unwrap())["email"],
        "fixed@icloud.com"
    );
    assert_eq!(
        direct(&data, second.as_str().unwrap())["email"],
        "login@163.com"
    );
}

#[test]
fn pull_rechecks_direct_and_primary_addresses_before_applying() {
    let (_dir, m, _, _) = setup();
    let add = |email: &str, login: &str| {
        call(
            &m,
            json!({"action":"saveAccount","service":"ICLOUD","email":email,"imapLogin":login}),
        )["id"]
            .clone()
    };
    let owner = add("card@icloud.com", "My@iCloud.com");
    let other = add("other@example.org", "used@icloud.com");
    let removed = call(
        &m,
        json!({"action":"change","operation":"remove","items":[{"id":other,"revision":1}]}),
    );
    assert_eq!(removed["results"][0]["state"], "OK");
    let data = json!({"result":{"hmeEmails":[{"hme":"card@icloud.com"},{"hme":"MY@icloud.com"},
        {"hme":"USED@icloud.com"},{"hme":"new@icloud.com"}]}});
    let plan = preview_fixture(&m, &owner, &data).unwrap();
    assert_eq!(plan["conflicts"], 3);
    assert_eq!(plan["added"], 1);
    assert_eq!(plan["duplicates"], 0);
    add("later@example.org", "new@icloud.com");
    assert!(m
        .handle(
            json!({"action":"syncApply","previewId":plan["previewId"]}),
            &NoFiles
        )
        .is_err());
    let plan = preview_fixture(&m, &owner, &data).unwrap();
    assert_eq!(plan["conflicts"], 4);
    assert_eq!(plan["added"], 0);
    assert_ne!(
        direct(&snapshot(&m), other.as_str().unwrap())["deletedAt"],
        0
    );
}
