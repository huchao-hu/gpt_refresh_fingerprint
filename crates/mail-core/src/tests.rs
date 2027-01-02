use super::*;
use crate::jobs::{self, Reservation, Work};
use rusqlite::params;
use serde_json::json;

pub struct NoFiles;
mod icloud_direct;
mod identity;
mod migration;
mod privacy;
mod routing;

#[test]
fn receipt_scope_large_pages_follow_commits_and_release_their_projection() {
    let (dir, writer, owner, alias) = setup();
    {
        let db = writer.db().unwrap();
        db.execute("INSERT INTO mail_job(id,account_id,kind,origin,request_id,state,created_at,updated_at,receipt_scope_version)
            VALUES('many',?1,'RECEIVE','MANUAL','many','SUCCEEDED',1,1,1),
                  ('later',?1,'RECEIVE','MANUAL','later','SUCCEEDED',2,2,1)", [&owner]).unwrap();
        db.execute("WITH RECURSIVE seq(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM seq WHERE x<600)
            INSERT INTO mail_message(id,account_id,alias_id,folder,uid_validity,uid,sender,subject,
                received_at,read_at,size_bytes,has_attachment,content_state,created_at,updated_at,receive_job_id)
            SELECT 'm-'||x,?1,CASE WHEN x<=300 THEN ?2 ELSE ?1 END,'INBOX',1,x,'team','message',
                x,0,1,0,'UNREADABLE',x,x,'many' FROM seq",params![owner,alias]).unwrap();
    }
    let reader = Mailbox::open(dir.path(), false, |_| {}).unwrap();
    let load = |m: &Arc<Mailbox>, offset| {
        call(
            m,
            json!({"action":"receiptAddresses","jobId":"many",
        "offset":offset,"limit":1}),
        )
    };
    let cached = |m: &Arc<Mailbox>| {
        m.db()
            .unwrap()
            .prepare("SELECT 1 FROM sqlite_temp_schema WHERE name='batch_addresses'")
            .unwrap()
            .exists([])
            .unwrap()
    };
    let revision = |m: &Arc<Mailbox>| {
        m.db()
            .unwrap()
            .query_row("PRAGMA temp.schema_version", [], |r| r.get::<_, i64>(0))
            .unwrap()
    };
    for m in [&writer, &reader] {
        let first = load(m, 0);
        assert_eq!(first["available"], 600);
        assert_eq!(first["items"][0]["aliasId"], alias);
        assert!(cached(m));
        let before = revision(m);
        assert_eq!(load(m, 1)["items"][0]["aliasId"], owner);
        let filtered = call(
            m,
            json!({"action":"receiptAddresses","jobId":"many","query":"@qq.com","includeFirstPage":true}),
        );
        assert_eq!(filtered["totalAddresses"], 1);
        assert_eq!(filtered["firstPage"]["aliasId"], owner);
        assert_eq!(revision(m), before, "翻页和搜索不应重建临时表");
    }
    writer
        .db()
        .unwrap()
        .execute(
            "UPDATE mail_message SET archive_alias_id=?1 WHERE id='m-301'",
            [&alias],
        )
        .unwrap();
    for m in [&writer, &reader] {
        assert_eq!(load(m, 0)["items"][0]["count"], 301);
        assert_eq!(load(m, 1)["items"][0]["count"], 299);
    }
    writer
        .db()
        .unwrap()
        .execute_batch(
            "DELETE FROM mail_message WHERE id='m-5';
        UPDATE mail_message SET merged_into='m-2' WHERE id='m-1';",
        )
        .unwrap();
    for m in [&writer, &reader] {
        assert_eq!(load(m, 0)["available"], 598);
        assert_eq!(load(m, 0)["items"][0]["count"], 299);
        call(m, json!({"action":"releaseJobDetail","jobId":"later"}));
        assert!(cached(m));
        call(m, json!({"action":"releaseJobDetail","jobId":"many"}));
        assert!(!cached(m));
    }
}

#[test]
fn receipt_scope_filters_before_paging_and_keeps_batch_totals() {
    let (dir, m, account, alias) = setup();
    let db = m.db().unwrap();
    db.execute("INSERT INTO mail_job(id,account_id,kind,origin,request_id,state,created_at,updated_at,receipt_scope_version)
        VALUES('filtered',?1,'RECEIVE','MANUAL','filtered','SUCCEEDED',1,1,1)", [&account]).unwrap();
    db.execute_batch(
        "CREATE TEMP TABLE nums AS WITH RECURSIVE n(i) AS
        (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<262) SELECT i FROM n;
        INSERT INTO mail_address(id,kind,email,email_key,label,state,created_at,updated_at)
        SELECT printf('f%02d',i),'ALIAS',i||'@duck.com',i||'@duck.com','批量测试',
            CASE WHEN i=51 THEN 'DISABLED' ELSE 'ACTIVE' END,1,1 FROM nums WHERE i<=52;",
    )
    .unwrap();
    db.execute(
        "INSERT INTO mail_alias(id,account_id,service,created_at,updated_at)
        SELECT id,?,'DUCK',1,1 FROM mail_address WHERE label='批量测试'",
        [&account],
    )
    .unwrap();
    drop(db);
    let insert = |start: i64, end: i64| {
        m.db().unwrap().execute("INSERT INTO mail_message(id,account_id,alias_id,folder,uid_validity,uid,sender,subject,
            received_at,read_at,size_bytes,has_attachment,content_state,created_at,updated_at,receive_job_id)
            SELECT 'mail-'||i,?1,CASE WHEN i<=52 THEN printf('f%02d',i) ELSE ?1 END,
            'INBOX',1,i,'team','filtered',i,0,1,0,'UNREADABLE',i,i,'filtered' FROM nums WHERE i BETWEEN ?2 AND ?3",
            params![account,start,end]).unwrap();
    };
    let read = |filters: Value, query: &str, offset: u32| {
        call(
            &m,
            json!({"action":"receiptAddresses","jobId":"filtered","filters":filters,
            "offset":offset,"query":query,"includeFirstPage":true}),
        )
    };
    for (start, n) in [(1, 53), (54, 262)] {
        insert(start, n);
        let linked = json!({"linked":true,"ids":["f52",account,alias]});
        let hit = read(
            json!({"service":"DUCK","status":"ACTIVE","match":linked}),
            "批量",
            0,
        );
        assert_eq!(hit["accountId"], account);
        assert_eq!(hit["batchAddresses"], 53);
        assert_eq!(hit["available"], n);
        assert_eq!(hit["cached"], n > 256);
        assert_eq!(hit["totalAddresses"], 1);
        assert_eq!(hit["matchedMessages"], 1);
        assert_eq!(hit["firstPage"]["aliasId"], "f52");
        assert_eq!(hit["firstPage"]["items"][0]["id"], "mail-52");
        let partial = json!({"match":{"linked":false, "ids":[], "known":["f51"]}});
        assert_eq!(read(partial.clone(), "", 0)["scope"], "expired");
        assert_eq!(read(partial, "51@duck", 0)["totalAddresses"], 1);
        let other = read(
            json!({"match":{"linked":false,"ids":["f52",account]}}),
            "",
            50,
        );
        assert_eq!(other["totalAddresses"], 51);
        assert_eq!(other["firstPage"]["aliasId"], "f51");
        if n > 256 {
            let key = other["pageKey"].as_str().unwrap();
            let first = read(json!({"pageKey":key}), "", 0);
            assert_eq!(first["items"].as_array().unwrap().len(), 50);
            assert_eq!(first["items"][0]["aliasId"], "f01");
            assert_eq!(first["firstPage"]["aliasId"], "f01");
            assert_eq!(first["matchedMessages"], 51);
            assert_eq!(first["batchAddresses"], 53);
            assert_eq!(read(json!({"pageKey":key}), "", 50), other);
            assert_eq!(
                read(json!({"pageKey":"expired"}), "", 0)["scope"],
                "expired"
            );
        }
        // 匹配列表可能远大于本次归档。第二页不应再依赖整份列表。
        let ids = (0..500).map(|i| format!("outside-{i}")).collect::<Vec<_>>();
        let medium = read(json!({"match":{"linked":false,"ids":ids}}), "", 0);
        let page_key = medium["pageKey"].as_str().unwrap();
        let last = read(json!({"pageKey":page_key}), "", 50);
        assert_eq!(last["items"][2]["aliasId"], account);
        assert_eq!(last["available"], n);
        assert_eq!(last["items"].as_array().unwrap().len(), 3);
        let direct = read(json!({"service":"QQ"}), "", 0);
        assert_eq!(direct["matchedMessages"], n - 52);
        assert_eq!(direct["items"][0]["aliasId"], account);
        let disabled = read(json!({"status":"DISABLED"}), "", 0);
        assert_eq!(disabled["totalAddresses"], 1);
        assert_eq!(disabled["items"][0]["aliasId"], "f51");
        let empty = read(json!({"service":"ICLOUD"}), "", 0);
        assert_eq!(empty["matchedMessages"], 0);
        assert_eq!(empty["batchAddresses"], 53);
        assert!(empty["items"].as_array().unwrap().is_empty());
        assert!(empty.get("firstPage").is_none());
        let no_links = read(json!({"match":{"linked":true,"ids":[]}}), "", 0);
        assert_eq!(no_links["totalAddresses"], 0);
        assert_eq!(no_links["available"], n);
        assert_eq!(no_links["batchAddresses"], 53);
        assert_eq!(
            read(json!({"match":{"linked":false,"ids":[]}}), "", 50),
            read(json!({}), "", 50)
        );
        assert_eq!(read(json!({}), "", 50)["items"][2]["aliasId"], account);
    }
    let filter = json!({"service":"DUCK"});
    let reader = Mailbox::open(dir.path(), false, |_| {}).unwrap();
    let other_window = |filters: Value| {
        call(
            &reader,
            json!({
                "action":"receiptAddresses","jobId":"filtered","filters":filters,"offset":50
            }),
        )
    };
    let other_key = json!({"pageKey":other_window(filter.clone())["pageKey"]});
    let before = read(filter.clone(), "", 0);
    let key = json!({"pageKey":before["pageKey"]});
    assert_eq!(other_window(key.clone())["scope"], "expired");
    assert_eq!(
        other_window(other_key.clone())["items"][0]["aliasId"],
        "f51"
    );
    m.db()
        .unwrap()
        .execute("UPDATE mail_address SET deleted_at=2 WHERE id='f01'", [])
        .unwrap();
    assert_eq!(read(key.clone(), "", 50)["scope"], "expired");
    assert_eq!(other_window(other_key)["scope"], "expired");
    assert_eq!(other_window(filter.clone())["items"][0]["aliasId"], "f52");
    let after = read(filter, "", 50);
    assert_eq!(after["totalAddresses"], 51);
    assert_eq!(after["items"][0]["aliasId"], "f52");
    assert_eq!(read(key, "", 0)["scope"], "expired");
    call(&m, json!({"action":"releaseJobDetail","jobId":"filtered"}));
    assert_eq!(
        read(json!({"pageKey":after["pageKey"]}), "", 0)["scope"],
        "expired"
    );
    for invalid in [
        json!({"status":"removed"}),
        json!({"service":"UNKNOWN"}),
        json!({"owner":"other"}),
        json!({"pageKey":"old","status":"ACTIVE"}),
        json!({"match":{"linked":false,"ids":[], "known": (0..51).map(|i| i.to_string()).collect::<Vec<_>>()}}),
    ] {
        assert!(m
            .handle(
                json!({"action":"receiptAddresses","jobId":"filtered","filters":invalid}),
                &NoFiles
            )
            .is_err());
    }
}

#[test]
fn receipt_scope_pages_both_lists_and_rejects_unfinished_or_unrelated_jobs() {
    let (_dir, m, account, alias) = setup();
    let db = m.db().unwrap();
    db.execute(
        "INSERT INTO mail_job(id,account_id,kind,origin,request_id,state,created_at,updated_at,receipt_scope_version)
         VALUES('batch',?1,'RECEIVE','MANUAL','b','SUCCEEDED',1,1,1),
               ('busy',?1,'RECEIVE','MANUAL','r','RUNNING',2,2,1),
               ('other',?1,'CREATE_ALIAS','MANUAL','a','SUCCEEDED',3,3,0)",
        [&account],
    ).unwrap();
    // 同一创建时间的 50 个隐私地址，另外一个地址有 51 封，直收的创建时间最新。
    db.execute_batch("CREATE TEMP TABLE seq AS WITH RECURSIVE n(i) AS
        (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<102) SELECT i FROM n;
        INSERT INTO mail_address(id,kind,email,email_key,created_at,updated_at)
        SELECT printf('alias-%02d',i),'ALIAS',i||'@duck.com',i||'@duck.com',1,1 FROM seq WHERE i<=50;
        UPDATE mail_address SET created_at=2 WHERE label='收件';
        UPDATE mail_address SET created_at=3 WHERE kind='ACCOUNT';").unwrap();
    db.execute(
        "INSERT INTO mail_alias(id,account_id,service,created_at,updated_at)
        SELECT id,?,'DUCK',1,1 FROM mail_address WHERE id LIKE 'alias-%'",
        [&account],
    )
    .unwrap();
    db.execute("INSERT INTO mail_message(id,account_id,alias_id,folder,uid_validity,uid,sender,subject,
        received_at,read_at,size_bytes,has_attachment,content_state,created_at,updated_at,receive_job_id)
        SELECT printf('letter-%03d',i),?1,CASE WHEN i<=51 THEN ?2 WHEN i=102 THEN ?1 ELSE printf('alias-%02d',i-51) END,
        'INBOX',1,i,CASE WHEN i%2=0 THEN 'OpenAI' ELSE 'team' END,'Receipt',1,i%3,1,0,'UNREADABLE',i,i,'batch' FROM seq",
        params![account,alias]).unwrap();
    drop(db);
    let addresses = |offset, query: &str| {
        call(
            &m,
            json!({"action":"receiptAddresses","jobId":"batch","offset":offset,"limit":200,"query":query}),
        )
    };
    let first = addresses(0, "");
    assert_eq!(first["available"], 102);
    assert_eq!(first["totalAddresses"], 52);
    assert_eq!(first["items"].as_array().unwrap().len(), 50);
    assert_eq!(
        first["items"][0],
        json!({"aliasId":alias,"direct":false,"count":51})
    );
    assert_eq!(first["items"][49]["aliasId"], "alias-49");
    assert!(first.get("firstPage").is_none());
    let open = |offset, query: &str| {
        call(
            &m,
            json!({"action":"receiptAddresses","jobId":"batch",
        "offset":offset,"query":query,"includeFirstPage":true}),
        )
    };
    let opened = open(0, "");
    assert_eq!(opened["firstPage"]["aliasId"], alias);
    assert_eq!(opened["firstPage"]["total"], 51);
    assert_eq!(opened["firstPage"]["unread"], 17);
    assert_eq!(opened["firstPage"]["items"].as_array().unwrap().len(), 50);
    assert_eq!(open(50, "")["firstPage"]["items"][0]["id"], "letter-101");
    assert_eq!(open(0, "@qq.com")["firstPage"]["aliasId"], account);
    assert!(open(0, "nothing").get("firstPage").is_none());
    assert!(!m
        .db()
        .unwrap()
        .prepare("SELECT 1 FROM sqlite_temp_schema WHERE name='batch_addresses'")
        .unwrap()
        .exists([])
        .unwrap());
    // 某封摘要损坏时仍能查看地址、切换到其他地址，首屏预取不能扩大故障范围。
    m.db()
        .unwrap()
        .execute(
            "UPDATE mail_message SET subject=x'ff' WHERE id='letter-051'",
            [],
        )
        .unwrap();
    let broken = open(0, "");
    assert_eq!(broken["totalAddresses"], 52);
    assert_eq!(broken["firstPage"]["aliasId"], alias);
    assert!(broken["firstPage"]["error"].is_string());
    assert_eq!(open(50, "")["firstPage"]["items"][0]["id"], "letter-101");
    m.db()
        .unwrap()
        .execute(
            "UPDATE mail_message SET subject='Receipt' WHERE id='letter-051'",
            [],
        )
        .unwrap();
    assert_eq!(
        addresses(50, "")["items"],
        json!([
            {"aliasId":"alias-50","direct":false,"count":1},
            {"aliasId":account,"direct":true,"count":1}
        ])
    );
    assert_eq!(addresses(100, "")["totalAddresses"], 52);
    assert_eq!(
        addresses(0, " 50@DUCK.COM ")["items"][0]["aliasId"],
        "alias-50"
    );
    assert_eq!(addresses(0, "none")["available"], 102);
    assert_eq!(addresses(0, "none")["totalAddresses"], 0);
    let page = |offset| {
        call(
            &m,
            json!({"action":"messages","jobId":"batch","aliasId":alias,"limit":50,"offset":offset}),
        )
    };
    let first = page(0);
    assert_eq!(first["items"].as_array().unwrap().len(), 50);
    assert_eq!(first["items"][49]["id"], "letter-002");
    let second = page(50);
    assert_eq!(second["items"].as_array().unwrap().len(), 1);
    assert_eq!(second["items"][0]["id"], "letter-001");
    let hits = call(
        &m,
        json!({"action":"messages","jobId":"batch","aliasId":alias,
        "query":"receipt","gptOnly":true,"unreadOnly":true}),
    );
    assert_eq!(hits["total"], 8);
    assert_eq!(hits["unread"], 8);
    for id in ["busy", "other", "missing"] {
        assert!(m
            .handle(json!({"action":"receiptAddresses","jobId":id}), &NoFiles)
            .is_err());
    }
}

#[test]
fn local_delete_is_atomic_scoped_and_preserves_cursor_and_other_mail() {
    let (dir, m, account, alias) = setup();
    let other = call(
        &m,
        json!({"action":"saveAlias","accountId":account,"email":"second@duck.com"}),
    )["id"]
        .clone();
    {
        let db = m.db().unwrap();
        db.execute("INSERT INTO mail_cursor(account_id,folder,uid_validity,next_uid,initialized_at,created_at,updated_at) VALUES(?1,'INBOX',1,101,1,1,1)",[&account]).unwrap();
        for i in 1..=100 {
            let dest = if i == 100 {
                other.as_str().unwrap()
            } else {
                &alias
            };
            db.execute("INSERT INTO mail_message(id,account_id,alias_id,folder,uid_validity,uid,sender,subject,received_at,size_bytes,has_attachment,content_state,created_at,updated_at)
                VALUES(?1,?2,?3,'INBOX',1,?4,'sender','GPT',4,500,1,'COMPLETE',1,1)",params![format!("m{i}"),account,dest,i]).unwrap();
            db.execute("INSERT INTO mail_content(message_id,protected_mime,created_at,updated_at) VALUES(?1,X'1234',1,1)",[format!("m{i}")]).unwrap();
        }
    }
    let req = |ids: Value| json!({"action":"deleteMessages","aliasId":alias,"messageIds":ids});
    let reader = Mailbox::open(dir.path(), false, |_| {}).unwrap();
    assert!(reader.handle(req(json!(["m1"])), &NoFiles).is_err());
    for bad in [
        json!([]),
        json!(["m1", "m1"]),
        json!(["m1", "unknown"]),
        json!(["m1", "m100"]),
        json!(vec!["m1"; 101]),
    ] {
        assert!(m.handle(req(bad), &NoFiles).is_err());
    }
    let ids: Vec<_> = (1..=99).map(|i| format!("m{i}")).collect();
    let result = call(&m, req(json!(ids)));
    assert_eq!(result["deleted"], 99);
    assert!(m
        .handle(
            json!({"action":"detail","aliasId":alias,"messageId":"m1"}),
            &NoFiles
        )
        .is_err());
    assert_eq!(
        call(&m, json!({"action":"messages","aliasId":alias}))["total"],
        0
    );
    assert_eq!(
        call(&m, json!({"action":"messages","aliasId":other}))["unread"],
        1
    );
    let db = m.db().unwrap();
    assert_eq!(
        db.query_row("SELECT count(*) FROM mail_content", [], |r| r
            .get::<_, u32>(0))
            .unwrap(),
        1
    );
    assert_eq!(
        db.query_row("SELECT next_uid FROM mail_cursor", [], |r| r
            .get::<_, u32>(0))
            .unwrap(),
        101
    );
    assert_eq!(
        db.query_row("SELECT count(*) FROM mail_job", [], |r| r.get::<_, u32>(0))
            .unwrap(),
        0
    );
}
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
        "UPDATE mail_auth SET protected_value=?3,status='READY',
         icloud_login_at=CASE WHEN channel='SERVICE' AND EXISTS(
             SELECT 1 FROM mail_account WHERE id=?1 AND service='ICLOUD'
         ) THEN ?4 ELSE 0 END
         WHERE account_id=?1 AND channel=?2",
        params![a, channel, data, now()],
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
    assert_eq!(changes["results"][1]["state"], "FAILED");
    let preview = call(
        &m,
        json!({"action":"aliasRemovalPreview","items":[{"id":b,"revision":2}]}),
    );
    assert_eq!(
        call(
            &m,
            json!({"action":"removeAliases","items":preview["items"]})
        )["results"][0]["state"],
        "OK"
    );
    call(
        &m,
        json!({"action":"change","operation":"restore","items":[{"id":b,"revision":3}]}),
    );
    let info = snapshot(&m);
    let restored = info["aliases"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["id"] == b)
        .unwrap();
    assert_eq!(restored["label"], "updated");
    assert_eq!(restored["deletedAt"], 0);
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
    let (_dir, m, owner, _) = setup();
    let initial = snapshot(&m);
    let first = initial["aliases"][0]["id"].as_str().unwrap();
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
    let update = refresh(2, first);
    assert_eq!(update["newAliases"][0]["id"], third);
    assert_eq!(update["newAliases"][1]["id"], second);
    assert!(update.get("aliases").is_none());
    assert!(refresh(4, &third).get("newAliases").is_none());
    new_alias("older@duck.com", 1);
    assert_eq!(refresh(4, &third)["aliases"], snapshot(&m)["aliases"]);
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
    assert_eq!(info["aliases"].as_array().unwrap().len(), 4);
    assert_eq!(
        info["aliases"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|row| row["direct"] == true)
            .count(),
        2
    );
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
        storage::SCHEMA_VERSION as u32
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
fn v2_mailbox_requires_a_writer_then_upgrades_qq_indexes_once() {
    let mut db = Connection::open_in_memory().unwrap();
    db.execute_batch(include_str!("schema.sql")).unwrap();
    db.execute_batch(include_str!("migrate_v2.sql")).unwrap();
    assert!(storage::init(&mut db, true).is_err());
    assert_eq!(
        db.query_row("PRAGMA user_version", [], |r| r.get::<_, u32>(0))
            .unwrap(),
        2
    );
    storage::init(&mut db, false).unwrap();
    storage::init(&mut db, true).unwrap();
    storage::init(&mut db, false).unwrap();
    assert_eq!(
        db.query_row("PRAGMA user_version", [], |r| r.get::<_, u32>(0))
            .unwrap(),
        storage::SCHEMA_VERSION as u32
    );
    assert_eq!(
        db.query_row(
            "SELECT count(*) FROM sqlite_master WHERE type='index'
        AND name IN ('qq_pop_identity','qq_cross_protocol')",
            [],
            |r| r.get::<_, u32>(0)
        )
        .unwrap(),
        2
    );
    assert_eq!(
        db.query_row("PRAGMA integrity_check", [], |r| r.get::<_, String>(0))
            .unwrap(),
        "ok"
    );
}

#[test]
fn v3_summary_date_upgrade_requires_writer_and_runs_once() {
    let mut db = Connection::open_in_memory().unwrap();
    db.execute_batch(include_str!("schema.sql")).unwrap();
    db.execute_batch(include_str!("migrate_v2.sql")).unwrap();
    db.execute_batch(include_str!("migrate_v3.sql")).unwrap();
    assert!(storage::init(&mut db, true).is_err());
    storage::init(&mut db, false).unwrap();
    storage::init(&mut db, false).unwrap();
    storage::init(&mut db, true).unwrap();
    assert_eq!(
        db.query_row("PRAGMA user_version", [], |r| r.get::<_, u32>(0))
            .unwrap(),
        storage::SCHEMA_VERSION as u32
    );
    assert!(db.prepare("SELECT summary_date FROM mail_message").is_ok());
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

fn preview_fixture(m: &Mailbox, account: &Value, data: &Value) -> crate::Result<Value> {
    m.with_cloud(
        account.as_str().unwrap(),
        &id(),
        crate::api::CloudRequest::Pull,
        |target, key, _| m.cloud_preview(target, key, serde_json::to_vec(data).unwrap()),
    )
}

#[test]
fn icloud_pull_only_adds_confirmed_new_aliases_and_preserves_local_data() {
    let (_d, m, duck, _) = setup();
    let add = |email: &str| {
        call(
            &m,
            json!({"action":"saveAccount","service":"ICLOUD","email":email}),
        )["id"]
            .clone()
    };
    let owner = add("main@icloud.com");
    let other = add("second@icloud.com");
    for (account, email) in [(&owner, "mine@icloud.com"), (&other, "taken@icloud.com")] {
        call(
            &m,
            json!({"action":"saveAlias","accountId":account,"email":email,"label":"本地名称"}),
        );
    }
    let source = json!({"result":{"hmeEmails":[
        {"hme":"new@icloud.com","anonymousId":"rid-a","label":"旅行","isActive":true},
        {"hme":"off@icloud.com","anonymousId":"rid-b","isActive":false},
        {"hme":"MINE@icloud.com","label":"覆盖","isActive":false},
        {"hme":"taken@icloud.com"},{"hme":"invalid@duck.com"},
        {"hme":"NEW@icloud.com","anonymousId":"rid-a"}
    ]}});
    assert!(preview_fixture(&m, &json!(duck), &source).is_err());
    let before = snapshot(&m);
    let result = preview_fixture(&m, &owner, &source).unwrap();
    assert_eq!(snapshot(&m)["aliases"], before["aliases"]);
    assert!(result["lastPullAt"].as_i64().unwrap() > 0);
    assert_eq!(result["added"], 2);
    assert_eq!(result["duplicates"], 2);
    assert_eq!(result["conflicts"], 1);
    assert_eq!(result["invalid"], 1);
    assert!(!result.to_string().contains("rid-a"));
    let save = json!({"action":"syncApply","previewId":result["previewId"]});
    assert_eq!(call(&m, save.clone())["added"], 2);
    assert!(m.handle(save, &NoFiles).is_err());
    let state = snapshot(&m);
    let find = |email: &str| {
        state["aliases"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["email"] == email)
            .unwrap()
    };
    assert_eq!(find("mine@icloud.com")["label"], "本地名称");
    assert_eq!(find("mine@icloud.com")["state"], "ACTIVE");
    assert_eq!(find("off@icloud.com")["state"], "DISABLED");
    assert_eq!(find("new@icloud.com")["label"], "旅行");
    assert_eq!(find("taken@icloud.com")["accountId"], other);
    assert_eq!(preview_fixture(&m, &owner, &source).unwrap()["added"], 0);
    let collision = json!({"result":{"hmeEmails":[
        {"hme":"new-name@icloud.com","anonymousId":"rid-a"},
        {"hme":"new@icloud.com","anonymousId":"different"}
    ]}});
    let result = preview_fixture(&m, &owner, &collision).unwrap();
    assert_eq!(result["conflicts"], 2);
    assert_eq!(result["added"], 0);
    let ambiguous = json!({"result":{"hmeEmails":[
        {"hme":"a@icloud.com","anonymousId":"same"},
        {"hme":"b@icloud.com","anonymousId":"same"}
    ]}});
    assert!(preview_fixture(&m, &owner, &ambiguous).is_err());
    assert_eq!(snapshot(&m)["aliases"], state["aliases"]);
}

#[test]
fn icloud_wait_can_cancel_without_holding_database_or_preview_lock() {
    let (_d, m, _, _) = setup();
    let account = call(
        &m,
        json!({"action":"saveAccount","service":"ICLOUD","email":"icloud@example.test"}),
    )["id"]
        .clone();
    let request = id();
    let before = snapshot(&m);
    m.with_cloud(account.as_str().unwrap(), &request, crate::api::CloudRequest::Pull, |target,key,stopped| {
        assert!(m.db.try_lock().is_ok() && m.preview.try_lock().is_ok());
        for cmd in [
            json!({"action":"syncPreview","accountId":account,"requestId":id()}),
            json!({"action":"icloudLogin","accountId":account,"requestId":id(),"login":{"mode":"signIn","password":"test"}})
        ] {
            assert!(m.handle(cmd,&NoFiles).unwrap_err().to_string().contains("正在登录或拉取"));
        }
        call(&m,json!({"action":"cancelSync","requestId":id()}));
        assert!(!stopped());
        call(&m,json!({"action":"cancelSync","requestId":request}));
        assert!(stopped());
        assert!(m.cloud_preview(target,key,br#"{"result":{"hmeEmails":[]}}"#.to_vec()).is_err());
        Ok(json!({}))
    }).unwrap();
    assert!(m.preview.lock().unwrap().current.is_none());
    assert_eq!(snapshot(&m), before);
    assert_eq!(
        call(
            &m,
            json!({"action":"syncPreview","accountId":account,"requestId":id()})
        )["status"],
        "REAUTH"
    );
}

#[test]
fn icloud_existing_list_ignores_subscription_and_keeps_apple_relays_out_of_import() {
    let (_dir, m, _, _) = setup();
    let owner = call(
        &m,
        json!({"action":"saveAccount","service":"ICLOUD","email":"owner@icloud.com"}),
    )["id"]
        .clone();
    let mut rows: Vec<_> = (0..750)
        .map(|i| {
            json!({
                "emailAddress":format!("alias{i}@icloud.com"), "label":format!("标签{i}"),
                "id":format!("key{i}"), "active":true
            })
        })
        .collect();
    rows.push(json!({"emailAddress":"first@PrivateRelay.AppleID.com","id":"relay1"}));
    rows.push(json!({"emailAddress":"other@privaterelay.appleid.com","id":"relay2"}));
    let mut data = json!({"privateEmailList":rows,"inactivePrivateEmailList":[]});
    let preview = |v: &Value| preview_fixture(&m, &owner, v).unwrap();
    let before = snapshot(&m);
    for flag in [Some(false), Some(true), None] {
        if let Some(subscribed) = flag {
            data["subscribedToPrivateEmail"] = json!(subscribed);
        } else {
            data.as_object_mut()
                .unwrap()
                .remove("subscribedToPrivateEmail");
        }
        let v = preview(&data);
        assert_eq!(v["rowCount"], 752);
        assert_eq!(v["added"], 750);
        assert_eq!(v["appleRelay"], 2);
        assert_eq!(v["invalid"], 0);
        let page = |filter: &str, offset: usize| {
            call(
                &m,
                json!({"action":"importPage","previewId":v["previewId"],"filter":filter,"offset":offset}),
            )
        };
        let relay = page("APPLE_RELAY", 0);
        assert_eq!(relay.as_array().unwrap().len(), 2);
        assert_eq!(relay, page("", 750));
        assert_eq!(relay[0]["state"], "APPLE_RELAY");
        assert_eq!(page("NEW", 700).as_array().unwrap().len(), 50);
        assert_eq!(page("NEW", 750), json!([]));
        call(
            &m,
            json!({"action":"importCancel","previewId":v["previewId"]}),
        );
    }
    assert_eq!(snapshot(&m)["aliases"], before["aliases"]);
    data["subscribedToPrivateEmail"] = json!(false);
    let save = |v: &Value| call(&m, json!({"action":"syncApply","previewId":v["previewId"]}));
    let saved = save(&preview(&data));
    assert_eq!(saved["added"], 750);
    assert_eq!(saved["appleRelay"], 2);
    let repeated = save(&preview(&data));
    assert_eq!(repeated["duplicates"], 750);
    assert_eq!(repeated["added"], 0);
    let db = m.db().unwrap();
    let (total, relays): (i64, i64) = db
        .query_row(
            "SELECT count(*),sum(d.email LIKE '%@privaterelay.appleid.com') FROM mail_alias f
         JOIN mail_address d ON d.id=f.id WHERE f.account_id=?",
            [owner.as_str().unwrap()],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .unwrap();
    assert_eq!((total, relays), (751, 0));
}

#[test]
fn icloud_subscription_never_masks_a_failed_or_malformed_list() {
    for bad in [
        json!({"success":false,"subscribedToPrivateEmail":false,"privateEmailList":[{"email":"x@icloud.com"}],"inactivePrivateEmailList":[]}),
        json!({"subscribedToPrivateEmail":false,"privateEmailList":[]}),
        json!({"subscribedToPrivateEmail":false,"privateEmailList":"bad","inactivePrivateEmailList":[]}),
        json!({"subscribedToPrivateEmail":false}),
    ] {
        assert!(crate::icloud::parse(&serde_json::to_vec(&bad).unwrap()).is_err());
    }
    let (_dir, m, _, _) = setup();
    let id = call(
        &m,
        json!({"action":"saveAccount","service":"ICLOUD","email":"owner@icloud.com"}),
    )["id"]
        .clone();
    let preview = |v: Value| preview_fixture(&m, &id, &v).unwrap();
    let empty = preview(
        json!({"subscribedToPrivateEmail":false,"privateEmailList":[],"inactivePrivateEmailList":[]}),
    );
    assert_eq!(empty["rowCount"], 0);
    let data = preview(
        json!({"subscribedToPrivateEmail":false,"result":{"hmeEmails":[
            {"hme":"valid@icloud.com","isActive":false},{"hme":"bad@icloud.com.evil.com"},
            {"hme":"bad@privaterelay.appleid.com.example.com"},{"hme":"@privaterelay.appleid.com"},
            {"hme":"one@privaterelay.appleid.com","anonymousId":"key"},{"hme":"two@icloud.com","anonymousId":"key"}
        ]}}),
    );
    assert_eq!(data["rows"][0]["addressState"], "DISABLED");
    assert_eq!(data["added"], 2);
    assert_eq!(data["appleRelay"], 1);
    assert_eq!(data["invalid"], 3);
}

#[test]
fn icloud_pull_pages_cancel_and_stale_data_never_partially_apply() {
    let (_d, m, _, _) = setup();
    let owner = call(
        &m,
        json!({"action":"saveAccount","service":"ICLOUD","email":"owner@icloud.com"}),
    )["id"]
        .clone();
    let list: Vec<_> = (0..51)
        .map(|i| json!({"emailAddress":format!("alias{i}@icloud.com"),"id":format!("id{i}")}))
        .collect();
    let source =
        json!({"privateEmailList":list,"inactivePrivateEmailList":[{"email":"old@icloud.com"}]});
    let preview = || preview_fixture(&m, &owner, &source).unwrap();
    let p = preview();
    assert_eq!(p["rows"].as_array().unwrap().len(), 50);
    let page = call(
        &m,
        json!({"action":"importPage","previewId":p["previewId"],"filter":"NEW","offset":50}),
    );
    assert_eq!(page[1]["addressState"], "DISABLED");
    call(
        &m,
        json!({"action":"importCancel","previewId":p["previewId"]}),
    );
    let apply = |p: &Value| {
        m.handle(
            json!({"action":"syncApply","previewId":p["previewId"]}),
            &NoFiles,
        )
    };
    assert!(apply(&p).is_err());
    let p = preview();
    call(
        &m,
        json!({"action":"saveAlias","accountId":owner,"email":"alias50@icloud.com"}),
    );
    let before = snapshot(&m);
    assert!(apply(&p).is_err());
    assert_eq!(snapshot(&m), before);
    assert!(preview_fixture(&m, &owner, &json!({"success":false})).is_err());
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
fn manual_receive_falls_back_to_direct_and_resumes_after_disconnect() {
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
        response(4, 60, "note@duck.com, second@duck.com", true),
        response(6, 80, "second@duck.com", true)
    );
    let (session, sent) = imap::tests::open(&rest);
    m.receive_with(&job, &mut report, |_, _, _, _| Ok(session))
        .unwrap();
    let commands = String::from_utf8(sent.borrow().clone()).unwrap();
    assert!(commands.contains("UID SEARCH UID 55:80"));
    assert_eq!(commands.matches("BODY.PEEK[]").count(), 2);
    assert_eq!(progress().0, 81);
    assert!(progress().1 > 0);
    assert_eq!(report.counts[&c], 1);
    assert_eq!(report.counts[&b], 1);
    assert_eq!(report.unmatched, 0);
    assert_eq!(report.counts[&a], 1);
    assert_eq!(report.progress.unwrap().fallback_to_direct, 1);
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

#[test]
fn v4_upgrade_keeps_auth_and_direct_mail_then_deletes_only_the_selected_copy() {
    let dir = tempfile::tempdir().unwrap();
    let mut db = Connection::open(dir.path().join("mail.sqlite3")).unwrap();
    for sql in [
        include_str!("schema.sql"),
        include_str!("migrate_v2.sql"),
        include_str!("migrate_v3.sql"),
        include_str!("migrate_v4.sql"),
    ] {
        db.execute_batch(sql).unwrap();
    }
    let tx = db.transaction().unwrap();
    // 用 v4 原始字段构造旧库，避免依赖当前版本的插入路径。
    let direct = "fixture";
    tx.execute_batch(
        "INSERT INTO mail_address(id,kind,email,email_key,label,created_at,updated_at)
           VALUES('fixture','ACCOUNT','fixture@163.com','fixture@163.com','test',1,1);
         INSERT INTO mail_account(id,service,imap_host,imap_port,imap_login,folder,tls_enabled,created_at,updated_at)
           VALUES('fixture','NETEASE163','imap.163.com',993,'fixture@163.com','INBOX',1,1,1);
         INSERT INTO mail_alias(id,account_id,service,created_at,updated_at)
           VALUES('fixture','fixture','NETEASE163',1,1);
         INSERT INTO mail_auth(account_id,channel,created_at,updated_at) VALUES('fixture','SERVICE',1,1);",
    ).unwrap();
    tx.execute(
        "INSERT INTO mail_auth(account_id,channel,protected_value,status,created_at,updated_at)
        VALUES(?1,'IMAP',X'1234','READY',1,1)",
        [&direct],
    )
    .unwrap();
    tx.execute("INSERT INTO mail_message(id,account_id,alias_id,folder,uid_validity,uid,sender,subject,received_at,size_bytes,has_attachment,content_state,created_at,updated_at)
        VALUES('old',?1,?1,'INBOX',5,1,'mail','GPT',42,1024,1,'COMPLETE',1,1)",[&direct]).unwrap();
    tx.execute("INSERT INTO mail_content(message_id,protected_mime,created_at,updated_at) VALUES('old',X'0001',1,1)",[]).unwrap();
    tx.commit().unwrap();
    assert!(storage::init(&mut db, true).is_err());
    drop(db);
    let m = Mailbox::open(dir.path(), true, |_| {}).unwrap();
    assert_eq!(
        call(
            &m,
            json!({"action":"messages","aliasId":direct,"gptOnly":true})
        )["total"],
        1
    );
    let owner = call(
        &m,
        json!({"action":"saveAccount","service":"ICLOUD","email":"i@icloud.com"}),
    );
    let alias = call(
        &m,
        json!({"action":"saveAlias","accountId":owner["id"],"email":"apple@icloud.com"}),
    );
    m.db().unwrap().execute("INSERT INTO mail_message(id,account_id,alias_id,folder,uid_validity,uid,sender,subject,received_at,size_bytes,has_attachment,content_state,created_at,updated_at)
        VALUES('summary',?1,?2,'INBOX',5,2,'mail','GPT',42,1024,0,'TOO_LARGE',1,1)",params![owner["id"].as_str(),alias["id"].as_str()]).unwrap();
    for (a, message) in [(json!(direct), "old"), (alias["id"].clone(), "summary")] {
        assert_eq!(
            call(
                &m,
                json!({"action":"deleteMessages","aliasId":a,"messageIds":[message]})
            )["deleted"],
            1
        );
        assert_eq!(
            call(
                &m,
                json!({"action":"messages","aliasId":a,"unreadOnly":true})
            )["total"],
            0
        );
    }
    let db = m.db().unwrap();
    for table in ["mail_message", "mail_content", "mail_qq_seen"] {
        assert_eq!(
            db.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r
                .get::<_, u32>(0))
                .unwrap(),
            0
        );
    }
    assert_eq!(db.query_row("SELECT count(*) FROM mail_auth WHERE channel='IMAP' AND status='READY' AND protected_value=X'1234'",[],|r|r.get::<_,u32>(0)).unwrap(),1);
    assert!(!db
        .prepare("PRAGMA foreign_key_check")
        .unwrap()
        .exists([])
        .unwrap());
}

#[test]
fn icloud_upgrade_v5_preserves_session_region_and_imap() {
    let (dir, m, _, _) = setup();
    let a = call(
        &m,
        json!({"action":"saveAccount","service":"ICLOUD","email":"test@icloud.com"}),
    )["id"]
        .as_str()
        .unwrap()
        .to_owned();
    ready(&m, &a, "SERVICE");
    ready(&m, &a, "IMAP");
    drop(m);
    let mut db = Connection::open(dir.path().join("mail.sqlite3")).unwrap();
    routing::strip_routes(&db);
    db.execute_batch(
        "DROP TRIGGER qq_delivery_address;
        DROP TRIGGER icloud_delivery_address;
        DELETE FROM mail_alias WHERE id=account_id;
        ALTER TABLE mail_auth DROP COLUMN last_pull_at;
        ALTER TABLE mail_auth DROP COLUMN icloud_login_at;
        ALTER TABLE mail_auth DROP COLUMN icloud_renew_at;
        PRAGMA user_version=5;
        UPDATE mail_auth SET login_region='CN',verified_at=100 WHERE channel='SERVICE';",
    )
    .unwrap();
    let saved = |db: &Connection| {
        db.query_row(
        "SELECT protected_value FROM mail_auth WHERE account_id=? AND channel='SERVICE' AND verified_at=100",
        [&a], |r| r.get::<_,Vec<u8>>(0)).unwrap()
    };
    let protected = saved(&db);
    assert!(!protected.is_empty());
    assert!(storage::init(&mut db, true).is_err());
    drop(db);
    let m = Mailbox::open(dir.path(), true, |_| {}).unwrap();
    assert_eq!(saved(&m.db().unwrap()), protected);
    let data = snapshot(&m);
    let account = data["accounts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|item| item["id"] == a)
        .unwrap();
    assert_eq!(account["serviceStatus"], "READY");
    assert_eq!(account["imapStatus"], "READY");
    assert_eq!(account["region"], "CN");
    assert_eq!(account["lastPullAt"], 0);
}

#[test]
fn icloud_v7_upgrade_preserves_login_plan_and_750_aliases() {
    let (dir, m, duck, _) = setup();
    let cloud = call(
        &m,
        json!({"action":"saveAccount","service":"ICLOUD","email":"v7@icloud.com"}),
    )["id"]
        .clone();
    let account = cloud.as_str().unwrap();
    ready(&m, &duck, "SERVICE");
    ready(&m, account, "SERVICE");
    ready(&m, account, "IMAP");
    let rows: Vec<_> = (0..750)
        .map(|n| json!({"emailAddress":format!("v7-{n}@icloud.com"),"id":format!("id-{n}")}))
        .collect();
    let preview = preview_fixture(
        &m,
        &cloud,
        &json!({"privateEmailList":rows,"inactivePrivateEmailList":[]}),
    )
    .unwrap();
    let saved = call(
        &m,
        json!({"action":"syncApply","previewId":preview["previewId"]}),
    );
    assert_eq!(saved["added"], 750);
    call(
        &m,
        json!({"action":"saveSchedule","accountId":account,"cron":"0 0 9 * * *","zone":"Asia/Shanghai","enabled":true,"count":1,"revision":0}),
    );
    let expected = snapshot(&m);
    let card = expected["accounts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["id"] == cloud)
        .unwrap();
    assert!(card["lastPullAt"].as_i64().unwrap() > 0);
    assert_eq!(card["serviceStatus"], "READY");
    drop(m);
    let db = Connection::open(dir.path().join("mail.sqlite3")).unwrap();
    routing::strip_routes(&db);
    db.execute_batch(
        "DROP TRIGGER icloud_delivery_address;
         DELETE FROM mail_alias WHERE id=account_id AND service='ICLOUD';
         ALTER TABLE mail_auth DROP COLUMN icloud_login_at;
         ALTER TABLE mail_auth DROP COLUMN icloud_renew_at;
         PRAGMA user_version=7;",
    )
    .unwrap();
    drop(db);
    let m = Mailbox::open(dir.path(), true, |_| {}).unwrap();
    assert_eq!(snapshot(&m), expected);
    assert!(m
        .db()
        .unwrap()
        .prepare(
            "SELECT 1 FROM mail_auth WHERE account_id=? AND channel='SERVICE'
             AND icloud_login_at=0 AND icloud_renew_at=0 AND length(protected_value)>0"
        )
        .unwrap()
        .exists([account])
        .unwrap());
    drop(m);
    let reopened = Mailbox::open(dir.path(), true, |_| {}).unwrap();
    assert_eq!(snapshot(&reopened), expected);
}

#[test]
fn direct_icloud_sync_rejects_login_payloads_and_requires_saved_session() {
    let (_dir, m, duck, _) = setup();
    let owner = call(
        &m,
        json!({"action":"saveAccount","service":"ICLOUD","email":"test@icloud.com"}),
    )["id"]
        .clone();
    let before = snapshot(&m);
    let pull = json!({"action":"syncPreview","accountId":owner,"requestId":id()});
    assert_eq!(call(&m, pull.clone())["status"], "REAUTH");
    for cmd in [
        json!({"action":"syncPreview","accountId":duck,"requestId":id()}),
        json!({"action":"syncPreview","accountId":owner}),
        json!({"action":"syncPreview","accountId":owner,"requestId":id(),"china":true}),
        json!({"action":"icloudLogin","accountId":owner,"requestId":id(),"login":{"mode":"reuse"}}),
    ] {
        assert!(m.handle(cmd, &NoFiles).is_err());
    }
    let verify = json!({"mode":"verify","challengeId":"wrong","code":"123456"});
    for login in [
        json!({"mode":"reuse"}),
        json!({"mode":"signIn","password":"test"}),
        verify.clone(),
    ] {
        let mut old = pull.clone();
        old["login"] = login;
        assert!(m.handle(old, &NoFiles).is_err());
    }
    assert!(m
        .handle(
            json!({"action":"icloudLogin","accountId":owner,"requestId":id(),"login":verify}),
            &NoFiles
        )
        .unwrap_err()
        .to_string()
        .contains("验证已失效"));
    assert_eq!(snapshot(&m), before);
}
