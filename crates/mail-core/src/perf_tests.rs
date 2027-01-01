//! Offline workload. Run with cargo test -p mail-core large_mailbox -- --ignored --nocapture
use super::*;
use crate::tests::call;
use serde_json::json;

pub(super) struct ImportFixture(pub(super) std::cell::RefCell<Option<Vec<u8>>>);

impl Files for ImportFixture {
    fn pick(&self) -> std::result::Result<Option<Vec<u8>>, String> {
        Ok(self.0.take())
    }
    fn save(&self, _: &str, _: &[u8]) -> std::result::Result<bool, String> {
        panic!("preview must not write files")
    }
}

pub(super) fn import_fixture(rows: usize) -> Vec<u8> {
    use std::io::Write;
    let mut data = Vec::with_capacity(MAX_PACKAGE as usize);
    let account = uuid::Uuid::from_u128(1);
    let package = json!({
        "formatVersion":1, "sourceId":id(), "packageId":id(), "exportedAt":1,
        "accounts":[{"sourceRowId":account.to_string(),"email":"test@qq.com","label":"",
            "service":"DUCK","serviceLogin":"","region":"","imapHost":"imap.qq.com","imapPort":993,
            "imapLogin":"test@qq.com","folder":"INBOX","tlsEnabled":true,"state":"ACTIVE","deletedAt":0}]
    });
    serde_json::to_writer(&mut data, &package).unwrap();
    data.pop();
    data.extend_from_slice(br#","aliases":["#);
    for i in 1..rows {
        if i != 1 {
            data.push(b',');
        }
        let source = uuid::Uuid::from_u128(i as u128 + 1);
        write!(&mut data, r#"{{"sourceRowId":"{source}","sourceAccountId":"{account}","email":"user{i}@duck.com","label":"","service":"DUCK","remoteId":"","state":"ACTIVE","deletedAt":0}}"#).unwrap();
    }
    data.extend_from_slice(b"]}");
    data
}

#[test]
#[ignore = "isolated 100k-row, 32 MiB import preview"]
fn large_import() {
    let dir = tempfile::tempdir().unwrap();
    let m = Mailbox::open(dir.path(), true, |_| {}).unwrap();
    let mut data = import_fixture(100_000);
    assert!(data.len() < MAX_PACKAGE as usize);
    data.resize(MAX_PACKAGE as usize, b' ');
    let fixture = ImportFixture(std::cell::RefCell::new(Some(data)));
    let start = Instant::now();
    let preview = m
        .handle(json!({"action":"importPreview"}), &fixture)
        .unwrap();
    assert_eq!(preview["added"], 100_000);
    assert_eq!(preview["rowCount"], 100_000);
    assert_eq!(preview["rows"].as_array().unwrap().len(), 50);
    let bytes = serde_json::to_vec(&preview).unwrap().len();
    println!(
        "import-preview ms={} bytes={} rows={}",
        start.elapsed().as_millis(),
        bytes,
        preview["rows"].as_array().unwrap().len()
    );
    let last = call(
        &m,
        json!({"action":"importPage","previewId":preview["previewId"],"filter":"NEW","offset":99950}),
    );
    assert_eq!(last[49]["email"], "user99999@duck.com");
    call(
        &m,
        json!({"action":"importCancel","previewId":preview["previewId"]}),
    );
    assert!(m.preview.lock().unwrap().current.is_none());
    assert_eq!(
        call(&m, json!({"action":"snapshot"}))["accounts"],
        json!([])
    );
}
#[test]
#[ignore = "isolated 100k-row preview against a populated mailbox"]
fn populated_import_preview() {
    let dir = tempfile::tempdir().unwrap();
    let m = Mailbox::open(dir.path(), true, |_| {}).unwrap();
    seed(&m.db().unwrap());
    let mut data = import_fixture(100_000);
    data.resize(MAX_PACKAGE as usize, b' ');
    let start = Instant::now();
    let input = import::prepare(&data).unwrap();
    let db = m.import_reader(&input).unwrap();
    let reading = Instant::now();
    let (summary, _rows) = import::preview_prepared(&db, &input).unwrap();
    assert!(db.is_autocommit());
    drop(db);
    println!(
        "populated preview ms={} independent_read_ms={}",
        start.elapsed().as_millis(),
        reading.elapsed().as_millis()
    );
    assert_eq!(summary["added"], 100_000);
    assert_eq!(summary["conflicts"], 0);
}

#[test]
#[ignore = "isolated concurrent 100k-row preview, commit and duplicate check"]
fn import_contention() {
    let dir = tempfile::tempdir().unwrap();
    let m = Mailbox::open(dir.path(), true, |_| {}).unwrap();
    seed(&m.db().unwrap());
    let monitor = |name: &str, action: &dyn Fn() -> Value| {
        let done = AtomicBool::new(false);
        std::thread::scope(|scope| {
            let sampler = scope.spawn(|| {
                let mut waits = Vec::new();
                while !done.load(Ordering::Relaxed) {
                    let now = Instant::now();
                    m.tick().unwrap();
                    let _ = call(
                        &m,
                        json!({"action":"unreadCounts","aliasIds":["box-00000001"]}),
                    );
                    waits.push(now.elapsed().as_secs_f64() * 1000.);
                    std::thread::sleep(Duration::from_millis(5));
                }
                waits
            });
            let now = Instant::now();
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(action));
            done.store(true, Ordering::Relaxed);
            let elapsed = now.elapsed().as_millis();
            let mut waits = sampler.join().unwrap();
            waits.sort_by(f64::total_cmp);
            println!(
                "{name} ms={elapsed} samples={} wait_p95_ms={:.2} wait_max_ms={:.2}",
                waits.len(),
                waits[waits.len() * 95 / 100],
                waits.last().unwrap()
            );
            result.unwrap()
        })
    };
    let bytes = import_fixture(100_000);
    let mut fixture = ImportFixture(std::cell::RefCell::new(Some(bytes)));
    let preview = monitor("new", &|| {
        m.handle(json!({"action":"importPreview"}), &fixture)
            .unwrap()
    });
    assert_eq!(preview["added"], 100_000);
    let saved = monitor("apply", &|| {
        call(
            &m,
            json!({"action":"importApply","requestId":id(),"previewId":preview["previewId"]}),
        )
    });
    assert_eq!(saved["added"], 100_000);
    let data = import_fixture(100_000);
    fixture = ImportFixture(std::cell::RefCell::new(Some(data)));
    let duplicates = monitor("duplicate", &|| {
        m.handle(json!({"action":"importPreview"}), &fixture)
            .unwrap()
    });
    assert_eq!(duplicates["duplicates"], 100_000);
    assert_eq!(duplicates["conflicts"], 0);
}

#[test]
#[ignore = "isolated 100k-row import overlapping a due schedule"]
fn import_with_due_schedule() {
    let (_dir, m, owner, _) = crate::tests::setup();
    let due = now() - 60_000;
    m.db().unwrap().execute(
        "INSERT INTO mail_schedule(account_id,cron_expr,zone_id,create_count,enabled,next_due_at,created_at,updated_at)
         VALUES(?1,'0 */5 * * * *','UTC',1,1,?2,1,1)",
        rusqlite::params![owner, due],
    ).unwrap();
    let fixture = ImportFixture(std::cell::RefCell::new(Some(import_fixture(100_000))));
    let preview = m
        .handle(json!({"action":"importPreview"}), &fixture)
        .unwrap();
    let request = json!({"action":"importApply","requestId":id(),"previewId":preview["previewId"]});
    let started = Instant::now();
    std::thread::scope(|scope| {
        let writer = scope.spawn(|| call(&m, request));
        // 只在提交已占用写锁时发起检查，以免把预览、解析时间算进重叠区间。
        while !m.import_reads.try_lock().is_ok_and(|r| r.is_some())
            || !matches!(m.db.try_lock(), Err(std::sync::TryLockError::WouldBlock))
        {
            assert!(!writer.is_finished() && started.elapsed() < Duration::from_secs(60));
            std::thread::sleep(Duration::from_millis(5));
        }
        let probe = Instant::now();
        m.tick().unwrap();
        let during = call(&m, json!({"action":"snapshot"}));
        assert_eq!(during["aliases"].as_array().unwrap().len(), 2);
        assert!(during["jobs"].as_array().unwrap().is_empty());
        let sampled = probe.elapsed();
        assert!(m.wait_for_tick(Duration::from_secs(90)));
        m.tick().unwrap();
        m.tick().unwrap();
        assert_eq!(writer.join().unwrap()["added"], 100_000);
        println!(
            "import-with-schedule ms={} concurrent-read={sampled:?}",
            started.elapsed().as_millis()
        );
    });
    assert!(m.import_reads.lock().unwrap().is_none());
    let db = m.db().unwrap();
    let result = db
        .query_row(
            "SELECT (SELECT count(*) FROM mail_address), (SELECT count(*) FROM mail_import_map),
                (SELECT count(*) FROM mail_job), last_due_at, last_result, next_due_at > last_due_at
         FROM mail_schedule WHERE account_id=?",
            [owner],
            |r| {
                Ok((
                    r.get::<_, i64>(0)?,
                    r.get::<_, i64>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, i64>(3)?,
                    r.get::<_, String>(4)?,
                    r.get::<_, bool>(5)?,
                ))
            },
        )
        .unwrap();
    assert_eq!(
        result,
        (100_002, 100_000, 1, due, "SKIPPED".to_owned(), true)
    );
}

#[test]
#[ignore = "isolated 100k-address legacy receipt"]
fn huge_receipt() {
    let (_d, m, owner, _) = crate::tests::setup();
    m.db().unwrap().execute(
        "WITH RECURSIVE n(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM n WHERE x<100000)
         INSERT INTO mail_job(id,account_id,kind,origin,request_id,state,created_at,updated_at,summary_json)
         SELECT 'big',?1,'RECEIVE','MANUAL','req','SUCCEEDED',1,1,
         json_object('added',100000,'counts',json_group_object(printf('12345678-abcd-4321-1234-%012d',x),1),
         'gpt_counts',json_group_object(printf('12345678-abcd-4321-1234-%012d',x),x%2)) FROM n",
        [owner],
    ).unwrap();
    let page = |offset| {
        call(
            &m,
            json!({"action":"jobDetail","jobId":"big","offset":offset}),
        )
    };
    measure("first-page", 1, || page(0));
    measure("last-page", 3, || page(99950));
    measure("selected", 3, || {
        call(
            &m,
            json!({"action":"jobDetail","jobId":"big","aliasId":"12345678-abcd-4321-1234-000000099999"}),
        )
    });
    let result = page(99950);
    assert_eq!(result["counts"].as_object().unwrap().len(), 50);
    assert_eq!(result["totalAddresses"], 100000);
    assert_eq!(
        result["gptCounts"]["12345678-abcd-4321-1234-000000099999"],
        1
    );
    call(&m, json!({"action":"releaseJobDetail","jobId":"big"}));
    assert_eq!(page(0)["totalAddresses"], 100000);
}

#[test]
#[ignore = "isolated oversize import rejection"]
fn import_limits() {
    assert!(import::prepare(&import_fixture(100_001)).is_err());
    assert!(import::prepare(&vec![b' '; MAX_PACKAGE as usize + 1]).is_err());
}

pub(super) fn seed(db: &Connection) {
    db.execute_batch(
        "BEGIN;
        CREATE TEMP TABLE numbers AS
          WITH RECURSIVE n(x) AS (SELECT 1 UNION ALL SELECT x+1 FROM n WHERE x<100000)
          SELECT x FROM n;
        CREATE TEMP TABLE addresses AS
          SELECT x,CASE WHEN x<=100 THEN x ELSE 31+(x-101)%70 END owner
          FROM numbers WHERE x<=10070;
        CREATE TEMP TABLE inbox AS
          SELECT x,owner,printf('box-%08d',x) id,
            CASE WHEN owner<=30 THEN 'NETEASE163' WHEN owner<=70 THEN 'DUCK' ELSE 'ICLOUD' END service,
            printf('test%05d@',x) || CASE WHEN owner<=30 THEN '163.com'
              WHEN owner>70 THEN 'icloud.com' WHEN x<=100 THEN 'qq.com' ELSE 'duck.com' END email
          FROM addresses;
        INSERT INTO mail_address(id,kind,email,email_key,label,created_at,updated_at,account_service)
          SELECT id,CASE WHEN x<=100 THEN 'ACCOUNT' ELSE 'ALIAS' END,email,email,'项目 '||x,x,x,
            CASE WHEN x<=100 THEN service ELSE '' END FROM inbox;
        INSERT INTO mail_account(id,service,imap_host,imap_port,imap_login,folder,tls_enabled,created_at,updated_at)
          SELECT id,service,CASE service WHEN 'NETEASE163' THEN 'imap.163.com'
            WHEN 'DUCK' THEN 'imap.qq.com' ELSE 'imap.mail.me.com' END,993,email,'INBOX',1,x,x
          FROM inbox WHERE x<=100;
        INSERT INTO mail_alias(id,account_id,service,created_at,updated_at)
          SELECT id,printf('box-%08d',owner),service,x,x FROM inbox WHERE x<=30 OR x>100;
        INSERT INTO mail_job(id,account_id,kind,origin,request_id,state,created_at,updated_at,summary_json)
          SELECT 'job-'||x,'box-00000031','CREATE_ALIAS','MANUAL','req-'||x,'SUCCEEDED',x,x,
            '{\"added\":100,\"summary\":\"完成\"}' FROM numbers WHERE x<=100;
        INSERT INTO mail_job_item(job_id,ordinal,state,result_key,created_at,updated_at)
          SELECT id,x,'SUCCEEDED',printf('row%d@duck.com',x),x,x FROM mail_job CROSS JOIN numbers WHERE x<=100;
        CREATE TEMP TABLE entry AS SELECT row_number() OVER (ORDER BY alias.id) slot,
          alias.id,alias.account_id FROM mail_alias alias;
        CREATE UNIQUE INDEX entry_slot ON entry(slot);
        COMMIT;",
    ).unwrap();
}

pub(super) fn messages(db: &Connection, concentrated: bool) {
    db.execute_batch("DELETE FROM mail_message;").unwrap();
    db.execute("INSERT INTO mail_message(id,account_id,alias_id,folder,uid_validity,uid,
        sender,subject,received_at,read_at,size_bytes,has_attachment,content_state,created_at,updated_at)
        SELECT printf('m-%06d',x),account_id,id,'INBOX',1,x,
        CASE WHEN x%5=0 THEN 'OpenAI' ELSE 'team' END,
        CASE WHEN x%2=0 THEN '项目纪要' ELSE '普通邮件' END,x/2,
        CASE WHEN x%3=0 THEN 1 ELSE 0 END,2048,0,'UNREADABLE',x,x
        FROM numbers JOIN entry ON slot=CASE WHEN ?1 AND x<=50000 THEN 1
            WHEN ?1 THEN 2+(x-50001)%9999 ELSE 1+(x-1)%10000 END",
        [concentrated]).unwrap();
}

#[test]
fn optimized_pages_match_the_original_filters_for_every_provider() {
    let dir = tempfile::tempdir().unwrap();
    let m = Mailbox::open(dir.path(), true, |_| {}).unwrap();
    let db = m.db().unwrap();
    seed(&db);
    // Direct delivery, Duck and iCloud. Equal timestamps straddle page boundaries.
    db.execute_batch(
        "INSERT INTO mail_message(id,account_id,alias_id,folder,uid_validity,uid,
            sender,subject,received_at,read_at,size_bytes,has_attachment,content_state,created_at,updated_at)
         SELECT a.id||printf('-%04d',x),a.account_id,a.id,'INBOX',1,x,
            CASE WHEN x%3=0 THEN 'gPt' ELSE '团队' END,
            CASE WHEN x%4=0 THEN 'oPeNaI 100%_更新' ELSE '项目' END,x/3,
            CASE WHEN x%5=0 THEN 1 ELSE 0 END,1,0,'UNREADABLE',x,x
         FROM mail_alias a CROSS JOIN numbers WHERE x<=157
            AND a.id IN ('box-00000001','box-00000101','box-00000141')",
    ).unwrap();
    // Keep the reference query independent of the optimized count and pagination paths.
    let mut reference = db
        .prepare(
            "SELECT id,read_at FROM mail_message WHERE alias_id=?1 AND (NOT ?2 OR read_at=0)
         AND (?3='' OR instr(lower(sender),lower(?3))>0 OR instr(lower(subject),lower(?3))>0)
         AND (NOT ?4 OR gpt_related=1) ORDER BY received_at DESC,id DESC",
        )
        .unwrap();
    for alias in ["box-00000001", "box-00000101", "box-00000141"] {
        for (unread, gpt) in [(false, false), (true, false), (false, true), (true, true)] {
            for q in ["", "  项目  ", "GpT", "OPENAI", "%_", "无命中"] {
                let rows = reference
                    .query_map(rusqlite::params![alias, unread, q.trim(), gpt], |r| {
                        Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
                    })
                    .unwrap()
                    .collect::<rusqlite::Result<Vec<_>>>()
                    .unwrap();
                let unread_count = rows.iter().filter(|(_, t)| *t == 0).count();
                for offset in [0, 50, 150, 200] {
                    let page =
                        receive::messages(&db, alias, None, q, unread, gpt, (offset, 50)).unwrap();
                    let ids: Vec<_> = page["items"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|v| &v["id"])
                        .collect();
                    let expected: Vec<_> = rows
                        .iter()
                        .skip(offset as usize)
                        .take(50)
                        .map(|(id, _)| id.as_str())
                        .collect();
                    assert_eq!(page["total"], rows.len());
                    assert_eq!(page["unread"], unread_count);
                    assert_eq!(ids, expected, "{alias} {q} {unread} {gpt} {offset}");
                }
            }
        }
    }
}

fn measure(name: &str, rounds: usize, mut action: impl FnMut() -> Value) {
    let mut times = Vec::with_capacity(rounds);
    let mut bytes = 0;
    for _ in 0..rounds {
        let start = Instant::now();
        let result = action();
        bytes = serde_json::to_vec(&result).unwrap().len();
        times.push(start.elapsed().as_secs_f64() * 1000.);
    }
    times.sort_by(f64::total_cmp);
    println!(
        "{name} n={rounds} median_ms={:.3} p95_ms={:.3} bytes={bytes}",
        times[rounds / 2],
        times[(rounds * 95).div_ceil(100) - 1]
    );
}

#[test]
#[ignore = "isolated v11 upgrade and batch queries against 100k messages"]
fn large_receipt_scope() {
    let dir = tempfile::tempdir().unwrap();
    {
        let mailbox = Mailbox::open(dir.path(), true, |_| {}).unwrap();
        let db = mailbox.db().unwrap();
        seed(&db);
        db.execute_batch(
            "DROP INDEX receipt_messages;
            ALTER TABLE mail_message DROP COLUMN receive_job_id;
            ALTER TABLE mail_job DROP COLUMN receipt_scope_version;
            PRAGMA user_version=11;",
        )
        .unwrap();
        messages(&db, true);
    }
    let start = Instant::now();
    let m = Mailbox::open(dir.path(), true, |_| {}).unwrap();
    println!(
        "v11 backup + upgrade + open: {:.1} ms",
        start.elapsed().as_secs_f64() * 1000.
    );
    {
        let db = m.db().unwrap();
        db.execute_batch("INSERT INTO mail_job(id,account_id,kind,origin,request_id,state,created_at,updated_at,receipt_scope_version)
            VALUES('small','box-00000001','RECEIVE','MANUAL','s','SUCCEEDED',1,1,1),
                  ('paged','box-00000001','RECEIVE','MANUAL','p','SUCCEEDED',2,2,1);
            UPDATE mail_message SET receive_job_id='small' WHERE id BETWEEN 'm-000001' AND 'm-000003';
            UPDATE mail_message SET receive_job_id='paged' WHERE id BETWEEN 'm-000004' AND 'm-000054';
            ANALYZE;").unwrap();
        let plan: String = db
            .query_row(
                "EXPLAIN QUERY PLAN SELECT id FROM mail_message INDEXED BY receipt_messages
            WHERE receive_job_id='small' AND display_alias_id='box-00000001' AND merged_into IS NULL
            ORDER BY received_at DESC,id DESC LIMIT 50",
                [],
                |row| row.get(3),
            )
            .unwrap();
        assert!(
            plan.contains("SEARCH") && plan.contains("receipt_messages"),
            "{plan}"
        );
        println!("{plan}");
    }
    let page = |job: &str, offset| {
        call(
            &m,
            json!({"action":"messages","aliasId":"box-00000001",
        "jobId":job,"offset":offset,"limit":50}),
        )
    };
    let open = |job: &str| {
        call(
            &m,
            json!({"action":"receiptAddresses","jobId":job,"includeFirstPage":true}),
        )
    };
    let start = Instant::now();
    let result = open("small");
    println!(
        "first batch + list: {:.3} ms",
        start.elapsed().as_secs_f64() * 1000.
    );
    assert_eq!(result["available"], 3);
    assert_eq!(result["firstPage"]["total"], 3);
    assert_eq!(page("paged", 50)["items"].as_array().unwrap().len(), 1);
    measure("batch + 3 summaries", 30, || open("small"));
    measure("second page (1 of 51)", 30, || page("paged", 50));

    // 历史邮件总量不变，对照单地址大批量、跨地址代收和大量主邮箱下的直收搜索。
    m.db().unwrap().execute_batch(
        "BEGIN;
         INSERT INTO mail_job(id,account_id,kind,origin,request_id,state,created_at,updated_at,receipt_scope_version)
         VALUES('deep','box-00000001','RECEIVE','MANUAL','d','SUCCEEDED',3,3,1),
               ('wide','box-00000071','RECEIVE','MANUAL','w','SUCCEEDED',4,4,1),
               ('cloud','box-00000071','RECEIVE','MANUAL','c','SUCCEEDED',5,5,1);
         UPDATE mail_message SET receive_job_id='deep' WHERE id BETWEEN 'm-000055' AND 'm-050000';
         UPDATE mail_message SET receive_job_id='cloud' WHERE alias_id='box-00000071';
         UPDATE mail_message SET receive_job_id='wide',archive_alias_id=alias_id,
             account_id='box-00000071',alias_id='box-00000071' WHERE alias_id<>account_id;
         INSERT INTO mail_address(id,kind,email,email_key,created_at,updated_at,account_service)
             SELECT 'extra-'||id,'ACCOUNT',id||'@icloud.com',id||'@icloud.com',1,1,'ICLOUD'
             FROM mail_address WHERE kind='ALIAS' ORDER BY id LIMIT 5000;
         INSERT INTO mail_account(id,service,imap_host,imap_port,imap_login,folder,tls_enabled,created_at,updated_at)
             SELECT id,'ICLOUD','imap.mail.me.com',993,email,'INBOX',1,1,1 FROM mail_address WHERE id LIKE 'extra-%';
         COMMIT; ANALYZE;",
    ).unwrap();
    let batch = |job: &str, offset, query: &str| {
        call(
            &m,
            json!({
                "action":"receiptAddresses","jobId":job,"offset":offset,"query":query
            }),
        )
    };
    let release = || call(&m, json!({"action":"releaseJobDetail","jobId":"wide"}));
    let temp_bytes = || {
        let db = m.db().unwrap();
        let read = |sql| db.query_row(sql, [], |r| r.get::<_, u64>(0)).unwrap();
        (read("PRAGMA temp.page_count") - read("PRAGMA temp.freelist_count"))
            * read("PRAGMA temp.page_size")
    };
    let initial = temp_bytes();
    measure("9,900 addresses: reopen + 5 summaries", 15, || {
        release();
        open("wide")
    });
    println!(
        "temp projection: {} bytes",
        temp_bytes().saturating_sub(initial)
    );
    assert_eq!(batch("wide", 0, "")["totalAddresses"], 9900);
    assert_eq!(batch("wide", 0, "")["items"].as_array().unwrap().len(), 50);
    assert_eq!(batch("cloud", 0, "test00071")["totalAddresses"], 1);
    assert_eq!(page("deep", 0)["total"], 49946);
    measure("50k messages: first page", 30, || page("deep", 0));
    measure("50k messages: page 901", 30, || page("deep", 45000));
    measure("9,900 addresses: first page", 30, || batch("wide", 0, ""));
    measure("9,900 addresses: page 191", 30, || batch("wide", 9500, ""));
    measure("9,900 addresses: alias search", 30, || {
        batch("wide", 0, "test01000")
    });
    measure("5,100 accounts: iCloud search", 30, || {
        batch("cloud", 0, "test00071")
    });
    release();
    println!(
        "temp after release: {} bytes",
        temp_bytes().saturating_sub(initial)
    );
}

#[test]
#[ignore = "isolated 100-account, 10k-address, 100k-message workload"]
fn large_mailbox() {
    let dir = tempfile::tempdir().unwrap();
    let m = Mailbox::open(dir.path(), true, |_| {}).unwrap();
    seed(&m.db().unwrap());
    for concentrated in [false, true] {
        messages(&m.db().unwrap(), concentrated);
        println!("concentrated={concentrated}");
        let snapshot = || call(&m, json!({"action":"snapshot"}));
        let data = snapshot();
        assert_eq!(data["accounts"].as_array().unwrap().len(), 100);
        assert_eq!(data["aliases"].as_array().unwrap().len(), 10070);
        assert_eq!(data["jobs"].as_array().unwrap().len(), 100);
        assert!(data["jobs"][0].get("items").is_none());
        let ids = data["aliases"]
            .as_array()
            .unwrap()
            .iter()
            .take(50)
            .map(|row| row["id"].clone())
            .collect::<Vec<_>>();
        let known = json!({"count":10070,"first":ids[0]});
        drop(data);
        measure("snapshot", 5, snapshot);
        measure("task-refresh", 30, || {
            call(
                &m,
                json!({"action":"snapshot","summaryOnly":true,"knownAliases":known}),
            )
        });
        measure("alias-added", 30, || {
            let delta = call(
                &m,
                json!({"action":"snapshot","summaryOnly":true,"knownAliases":{"count":10069,"first":ids[1]}}),
            );
            assert!(delta.get("aliases").is_none());
            assert_eq!(delta["newAliases"][0]["id"], ids[0]);
            delta
        });
        measure("page-unread", 30, || {
            call(&m, json!({"action":"unreadCounts","aliasIds":ids}))
        });
        let list = |unread: bool, gpt: bool, query: &str| {
            call(
                &m,
                json!({
                    "action":"messages","aliasId":"box-00000001","limit":50,
                    "unreadOnly":unread,"gptOnly":gpt,"query":query
                }),
            )
        };
        assert_eq!(
            list(false, false, "")["total"],
            if concentrated { 50000 } else { 10 }
        );
        let subset = list(true, true, "项目");
        assert_eq!(subset["total"], if concentrated { 3334 } else { 0 });
        if concentrated {
            assert_eq!(subset["items"][0]["id"], "m-050000");
            assert_eq!(list(true, false, "")["total"], 33334);
            assert_eq!(list(false, true, "")["total"], 10000);
            let last = call(
                &m,
                json!({"action":"messages","aliasId":"box-00000001","offset":49950,"limit":50}),
            );
            assert_eq!(last["unread"], 33334);
            for (index, row) in last["items"].as_array().unwrap().iter().enumerate() {
                assert_eq!(row["id"], format!("m-{:06}", 50 - index));
            }
            for (index, sql) in [
                ("display_time","SELECT id FROM mail_message WHERE display_alias_id=? AND merged_into IS NULL ORDER BY received_at DESC,id DESC LIMIT 50"),
                ("display_time","SELECT id,uid,has_attachment,merged_into IS NULL FROM mail_message WHERE display_alias_id=? ORDER BY received_at DESC,id DESC"),
                ("display_unread","SELECT count(*) FROM mail_message WHERE display_alias_id=? AND merged_into IS NULL AND read_at=0"),
                ("display_gpt","SELECT id FROM mail_message INDEXED BY display_gpt WHERE display_alias_id=? AND merged_into IS NULL AND gpt_related=1 AND read_at=0 ORDER BY received_at DESC,id DESC LIMIT 50")
            ] {
                let plan:String=m.db().unwrap().query_row(&format!("EXPLAIN QUERY PLAN {sql}"),["box-00000001"],|r|r.get(3)).unwrap();
                println!("query plan={plan}");
                assert!(plan.contains(index));
            }
        }
        measure("inbox", 30, || list(false, false, ""));
        measure("unread", 30, || list(true, false, ""));
        measure("combined", 30, || list(true, true, "项目"));
    }
    measure("idle-tick", 1000, || {
        m.tick().unwrap();
        Value::Null
    });
}
