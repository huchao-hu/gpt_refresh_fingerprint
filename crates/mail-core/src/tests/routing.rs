use super::*;
// 旧版升级用例从当前库构造旧快照，恢复历史地址表和当时的全局唯一约束。
pub(super) fn strip_routes(db: &Connection) {
    db.execute_batch(
        "PRAGMA foreign_keys=OFF;
        DROP INDEX receipt_messages;
        ALTER TABLE mail_message DROP COLUMN receive_job_id;
        ALTER TABLE mail_job DROP COLUMN receipt_scope_version;
        DROP TRIGGER account_identity_update;
        DROP TRIGGER account_service_insert;
        ALTER TABLE mail_account DROP COLUMN imap_login_state;
        PRAGMA legacy_alter_table=ON;
        ALTER TABLE mail_address RENAME TO mail_address_v11;
        PRAGMA legacy_alter_table=OFF;
        DROP INDEX address_filter;",
    )
    .unwrap();
    let (address, _) = include_str!("../schema.sql")
        .split_once("CREATE TABLE mail_account(")
        .unwrap();
    db.execute_batch(address).unwrap();
    db.execute_batch("INSERT INTO mail_address
        SELECT id,kind,email,email_key,label,state,deleted_at,revision,created_at,updated_at FROM mail_address_v11;
        DROP TABLE mail_address_v11;
        PRAGMA foreign_keys=ON;
        DROP TRIGGER first_receive_route;DROP TRIGGER register_route;
        DROP VIEW mail_route_members;
        DROP TABLE mail_rearchive_task;DROP TABLE mail_receive_route;DROP TABLE mail_route_epoch;
        DROP INDEX display_time;DROP INDEX display_unread;DROP INDEX display_gpt;DROP INDEX merged_copies;
        DROP INDEX archive_identity;DROP INDEX archive_direct;
        ALTER TABLE mail_message DROP COLUMN display_alias_id;
        ALTER TABLE mail_message DROP COLUMN archive_alias_id;
        ALTER TABLE mail_message DROP COLUMN merged_into;
        ALTER TABLE mail_message DROP COLUMN ingest_route_id;
        ALTER TABLE mail_message DROP COLUMN delivery_digest;
        ALTER TABLE mail_message DROP COLUMN receipt_login;
        ALTER TABLE mail_qq_seen DROP COLUMN archive_alias_id;
        ALTER TABLE mail_alias DROP COLUMN first_route_id;
        CREATE INDEX alias_time ON mail_message(alias_id,received_at DESC,id DESC);
        CREATE INDEX alias_unread ON mail_message(alias_id) WHERE read_at=0;
        CREATE INDEX gpt_time ON mail_message(alias_id,received_at DESC,id DESC) WHERE gpt_related=1;
        PRAGMA user_version=9;").unwrap();
}
#[test]
fn repeated_failed_upgrade_keeps_one_verified_backup() {
    let (dir, m, owner, _) = setup();
    {
        let db = m.db().unwrap();
        strip_routes(&db);
        db.execute("DELETE FROM mail_alias WHERE id=?", [&owner])
            .unwrap();
    }
    drop(m);
    for _ in 0..3 {
        assert!(Mailbox::open(dir.path(), true, |_| {}).is_err());
    }
    let backups = std::fs::read_dir(dir.path())
        .unwrap()
        .flatten()
        .filter(|e| {
            e.file_name()
                .to_string_lossy()
                .starts_with("mail.before-v12-")
        })
        .collect::<Vec<_>>();
    assert_eq!(backups.len(), 1);
    let backup = Connection::open_with_flags(
        backups[0].path(),
        rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
    )
    .unwrap();
    assert_eq!(
        backup
            .query_row("PRAGMA user_version", [], |r| r.get::<_, u32>(0))
            .unwrap(),
        9
    );
    assert_eq!(
        backup
            .query_row(
                "SELECT count(*) FROM mail_alias WHERE account_id=?",
                [&owner],
                |r| r.get::<_, u32>(0)
            )
            .unwrap(),
        1
    );
}

fn add(m: &Arc<Mailbox>, email: &str) -> String {
    let account = call(
        m,
        json!({"action":"saveAccount","service":"ICLOUD","email":email,"imapLogin":email}),
    )["id"]
        .as_str()
        .unwrap()
        .to_owned();
    ready(m, &account, "IMAP");
    account
}
fn preview(m: &Arc<Mailbox>, a: &str, b: &str) -> Value {
    call(
        m,
        json!({"action":"previewReceiveRoute","sourceId":a,"targetId":b}),
    )
}
fn change(a: &str, b: &str, preview: &Value) -> Value {
    json!({"action":"applyReceiveRoute","sourceId":a,"targetId":b,"token":preview["token"],"requestId":id()})
}

fn group(m: &Arc<Mailbox>, service: &str, name: &str) -> (String, String) {
    let (domain, alias_domain) = match service {
        "DUCK" => ("qq.com", "duck.com"),
        storage::NETEASE => ("163.com", "duck.com"),
        "ICLOUD" => ("icloud.com", "icloud.com"),
        _ => unreachable!(),
    };
    let email = format!("{name}@{domain}");
    let owner = call(
        m,
        json!({"action":"addAccount","service":service,"email":email,"imapLogin":email,"mode":"later"}),
    )["id"]
        .as_str()
        .unwrap()
        .to_owned();
    ready(m, &owner, "IMAP");
    let alias = call(
        m,
        json!({"action":"saveAlias","accountId":owner,"email":format!("{name}-child@{alias_domain}")}),
    )["id"]
        .as_str()
        .unwrap()
        .to_owned();
    (owner, alias)
}

#[test]
fn each_provider_can_reroute_one_of_two_same_service_groups_independently() {
    for (service, other) in [
        ("ICLOUD", storage::NETEASE),
        (storage::NETEASE, "DUCK"),
        ("DUCK", "ICLOUD"),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let m = Mailbox::open(dir.path(), true, |_| {}).unwrap();
        let (a, x) = group(&m, service, "first");
        let (b, y) = group(&m, service, "second");
        let (c, z) = group(&m, other, "third");
        let transfer = |source: &str, target: &str, previous: &str, before: i64, after: i64| {
            let p = preview(&m, source, target);
            assert_eq!(p["blocked"], "", "{p}");
            assert_eq!(p["previousId"], previous);
            assert_eq!(p["count"], 1);
            assert_eq!(p["previousCount"], before);
            assert_eq!(p["targetCount"], after);
            call(&m, change(source, target, &p));
        };
        let check = |rx: &str, ry: &str, rz: &str| {
            let state = snapshot(&m);
            let aliases = state["aliases"].as_array().unwrap();
            let db = m.db().unwrap();
            for (owner, child, target) in [(&a, &x, rx), (&b, &y, ry), (&c, &z, rz)] {
                assert_eq!(crate::routing::receiver(&db, owner).unwrap(), *owner);
                assert_eq!(crate::routing::receiver(&db, child).unwrap(), target);
                let alias = aliases.iter().find(|row| row["id"] == *child).unwrap();
                assert_eq!(alias["accountId"], *owner);
            }
        };
        // C 同时代收两组后，将自己管理的组交给 A。已代收的组不能跟着迁走。
        transfer(&a, &c, &a, 2, 2);
        transfer(&b, &c, &b, 2, 3);
        check(&c, &c, &c);
        transfer(&c, &a, &c, 4, 1);
        check(&c, &c, &a);
        // A 改由同类型的 B 代收，B 自己的组仍在 C，随后只把 A 的组转回。
        transfer(&a, &b, &c, 3, 1);
        check(&b, &c, &a);
        transfer(&a, &a, &b, 2, 2);
        check(&a, &c, &a);
        assert!(m.pause(Duration::from_secs(5)));
    }
}

#[test]
fn returning_to_the_same_receiver_keeps_old_tasks_separate_after_restart() {
    let (dir, m, qq, child) = setup();
    let (cloud, _) = group(&m, "ICLOUD", "cloud");
    let (net, _) = group(&m, storage::NETEASE, "net");
    // 模拟整理线程仍被占用，确保前两条记录在下一次更改时还处于排队状态。
    m.rearchiving.store(true, Ordering::SeqCst);
    let first_request = change(&qq, &net, &preview(&m, &qq, &net));
    let first = call(&m, first_request.clone());
    let second = call(&m, change(&qq, &cloud, &preview(&m, &qq, &cloud)));
    let last = call(&m, change(&qq, &net, &preview(&m, &qq, &net)));
    assert_ne!(first["id"], last["id"]);
    drop(m);

    let m = Mailbox::open(dir.path(), true, |_| {}).unwrap();
    m.drain(Duration::from_secs(5), &AtomicBool::new(false))
        .unwrap();
    m.resume();
    for old in [&first, &second] {
        let status = call(
            &m,
            json!({"action":"receiveRouteStatus","routeId":old["id"]}),
        );
        assert_eq!(status["state"], "SUPERSEDED");
        assert_eq!(status["targetId"], old["targetId"]);
        assert_eq!(status["currentTargetId"], net);
        assert!(m
            .handle(
                json!({"action":"resumeRearchive","routeId":old["id"]}),
                &NoFiles
            )
            .is_err());
    }
    // 迟到的相同请求只能返回旧结果，不能覆盖后来生效的同一目标。
    assert_eq!(call(&m, first_request)["state"], "SUPERSEDED");
    let state = snapshot(&m);
    let source = state["accounts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["id"] == qq)
        .unwrap();
    assert_eq!(source["routeId"], last["id"]);
    assert_eq!(
        crate::routing::receiver(&m.db().unwrap(), &child).unwrap(),
        net
    );
    let done = call(
        &m,
        json!({"action":"receiveRouteStatus","routeId":last["id"]}),
    );
    assert_eq!(done["state"], "DONE");
    assert_eq!(done["checked"], 0);
}

#[test]
fn group_routing_keeps_owner_and_rolls_back_stale_previews() {
    let (_dir, m, a, child) = setup();
    let b = add(&m, "target@icloud.com");
    ready(&m, &a, "IMAP");
    let info = preview(&m, &a, &b);
    assert_eq!(info["count"], 1);
    assert_eq!(info["blocked"], "");
    let stale = change(&a, &b, &info);
    call(
        &m,
        json!({"action":"saveAlias","accountId":a,"email":"more@duck.com"}),
    );
    assert!(m.handle(stale, &NoFiles).is_err());
    let req = change(&a, &b, &preview(&m, &a, &b));
    let prior = call(&m, req.clone());
    assert_eq!(prior["targetId"], b);
    assert_eq!(prior["id"], call(&m, req)["id"]);
    let state = snapshot(&m);
    assert_eq!(state["accounts"][0]["receiveAccountId"], b);
    assert_eq!(
        state["aliases"]
            .as_array()
            .unwrap()
            .iter()
            .find(|x| x["id"] == child)
            .unwrap()["accountId"],
        a
    );
    let newer = call(
        &m,
        json!({"action":"saveAlias","accountId":a,"email":"new@duck.com"}),
    )["id"]
        .as_str()
        .unwrap()
        .to_owned();
    let back = preview(&m, &a, &a);
    assert_eq!(back["count"], 3);
    for alias in [&child, &newer] {
        let Reservation::Started(job) = jobs::reserve(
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
        assert_eq!(job.account, b);
        assert!(m.handle(change(&a, &a, &back), &NoFiles).is_err());
        m.finish(&job, Default::default(), Ok(())).unwrap();
    }
    call(&m, change(&a, &a, &preview(&m, &a, &a)));
    let state = snapshot(&m);
    assert_eq!(state["accounts"][0]["receiveAccountId"], a);
    assert_eq!(state["accounts"][0]["previousReceiverIds"], json!([b]));
}

#[test]
fn routed_removal_checks_receiver_jobs_and_summary_invalidates_same_count() {
    let (_dir, m, a, child) = setup();
    let b = add(&m, "target@icloud.com");
    call(&m, change(&a, &b, &preview(&m, &a, &b)));
    let s = snapshot(&m);
    let stale = json!({"count":s["aliases"].as_array().unwrap().len(),"first":s["aliases"][0]["id"],"revision":s["addressVersion"]});
    let preview = json!({"action":"aliasRemovalPreview","items":[{"id":child,"revision":1}]});
    let remove = json!({"action":"removeAliases","items":call(&m,preview.clone())["items"]});
    let Reservation::Started(job) = jobs::reserve(
        &m.db().unwrap(),
        Work::Receive {
            alias_id: child.clone(),
        },
        &id(),
        0,
    )
    .unwrap() else {
        panic!()
    };
    assert_eq!(job.account, b);
    assert!(m.handle(preview, &NoFiles).is_err());
    assert_eq!(call(&m, remove.clone())["results"][0]["state"], "FAILED");
    m.finish(&job, jobs::Report::default(), Ok(())).unwrap();
    assert_eq!(call(&m, remove)["results"][0]["state"], "OK");
    let state = call(
        &m,
        json!({"action":"snapshot","summaryOnly":true,"knownAliases":stale}),
    );
    assert_eq!(state["aliases"], snapshot(&m)["aliases"]);
    assert_ne!(state["addressVersion"], s["addressVersion"]);
}

#[test]
fn empty_route_can_return_without_imap_or_history_scan() {
    let (_dir, m, a, child) = setup();
    let b = add(&m, "target@icloud.com");
    call(&m, change(&a, &b, &preview(&m, &a, &b)));
    let removed = call(
        &m,
        json!({"action":"aliasRemovalPreview","items":[{"id":child,"revision":1}]}),
    );
    call(
        &m,
        json!({"action":"removeAliases","items":removed["items"]}),
    );
    let p = preview(&m, &a, &a);
    assert_eq!(p["count"], 0);
    assert_eq!(p["blocked"], "");
    let r = call(&m, change(&a, &a, &p));
    assert_eq!(r["state"], "DONE");
    assert_eq!(r["checked"], 0);
    assert_eq!(snapshot(&m)["accounts"][0]["receiveAccountId"], a);
}
