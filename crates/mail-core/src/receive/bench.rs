//! Offline replay with identical messages on versions with and without an iCloud direct address.
use super::*;
use crate::{
    jobs::{self, Reservation, Work},
    tests::{call, ready},
};
use std::{fmt::Write, time::Instant};

pub(super) fn transcript(start: u32, recipients: &[(String, bool)]) -> String {
    let ids = (start..start + recipients.len() as u32)
        .map(|n| n.to_string())
        .collect::<Vec<_>>()
        .join(" ");
    let mut wire = format!("* SEARCH {ids}\r\na3 OK search\r\n");
    let mut tag = 4;
    for (offset, (to, body)) in recipients.iter().enumerate() {
        let uid = start + offset as u32;
        let header =
            format!("To: {to}\r\nFrom: Demo <team@example.test>\r\nSubject: Receipt {uid}\r\n\r\n");
        let raw = format!("{header}Offline message {uid}\r\n");
        write!(wire, "* 1 FETCH (UID {uid} RFC822.SIZE {} BODY[HEADER.FIELDS (TO SUBJECT)]<0> {{{}}}\r\n{header})\r\na{tag} OK headers\r\n",raw.len(),header.len()).unwrap();
        tag += 1;
        if *body {
            write!(
                wire,
                "* 1 FETCH (BODY[]<0> {{{}}}\r\n{raw} UID {uid})\r\na{tag} OK body\r\n",
                raw.len()
            )
            .unwrap();
            tag += 1;
        }
    }
    wire
}

fn timed(name: &str, rounds: usize, mut run: impl FnMut(usize)) {
    let mut times = Vec::new();
    for i in 0..rounds {
        let now = Instant::now();
        run(i);
        times.push(now.elapsed().as_secs_f64() * 1000.);
    }
    times.sort_by(f64::total_cmp);
    println!(
        "{name} n={rounds} median_ms={:.3} p95_ms={:.3}",
        times[rounds / 2],
        times[(rounds * 95).div_ceil(100) - 1]
    );
}

#[test]
#[ignore = "offline: 750 iCloud aliases, 37,500 messages and incremental IMAP replay"]
fn unified_inbox_benchmark() {
    let dir = tempfile::tempdir().unwrap();
    let m = Mailbox::open(dir.path(), true, |_| {}).unwrap();
    let a = call(
        &m,
        json!({"action":"saveAccount","service":"ICLOUD","email":"main@icloud.com"}),
    )["id"]
        .as_str()
        .unwrap()
        .to_owned();
    ready(&m, &a, "IMAP");
    {
        let mut db = m.db().unwrap();
        let tx = db.transaction().unwrap();
        tx.execute_batch("CREATE TEMP TABLE n AS WITH RECURSIVE x(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM x WHERE i<37500) SELECT i FROM x;
            INSERT INTO mail_address(id,kind,email,email_key,label,created_at,updated_at)
            SELECT 'addr'||i,'ALIAS','box'||i||'@icloud.com','box'||i||'@icloud.com','label'||i,i,i FROM n WHERE i<=750;").unwrap();
        tx.execute("INSERT INTO mail_alias(id,account_id,service,created_at,updated_at) SELECT 'addr'||i,?,'ICLOUD',i,i FROM n WHERE i<=750",[&a]).unwrap();
        tx.execute("INSERT INTO mail_message(id,account_id,alias_id,folder,uid_validity,uid,sender,subject,received_at,size_bytes,has_attachment,content_state,created_at,updated_at)
            SELECT 'm'||i,?,'addr'||(1+(i-1)%750),'INBOX',45,i,'Team','message '||i,i,200,0,'UNREADABLE',i,i FROM n",[&a]).unwrap();
        tx.execute("UPDATE mail_cursor SET next_uid=37501", [])
            .unwrap();
        tx.commit().unwrap();
    }
    timed("snapshot750", 21, |_| {
        std::hint::black_box(serde_json::to_vec(&call(&m, json!({"action":"snapshot"}))).unwrap());
    });
    timed("switch50", 100, |i| {
        let ids = (1 + i % 15 * 50..=50 + i % 15 * 50)
            .map(|n| format!("addr{n}"))
            .collect::<Vec<_>>();
        let page = call(
            &m,
            json!({"action":"messages","aliasId":ids[i%50],"limit":50}),
        );
        assert_eq!(page["total"], 50);
        let unread = call(&m, json!({"action":"unreadCounts","aliasIds":ids}));
        std::hint::black_box(serde_json::to_vec(&(page, unread)).unwrap());
    });
    let mut start = 37501;
    for (name, size, n) in [("empty", 0, 21), ("sync125", 125, 7), ("sync1000", 1000, 3)] {
        let recipients = (0..size)
            .map(|i| (format!("box{}@icloud.com", 1 + i % 750), true))
            .collect::<Vec<_>>();
        timed(name, n, |_| {
            let Reservation::Started(job) = jobs::reserve(
                &m.db().unwrap(),
                Work::Receive {
                    alias_id: "addr1".into(),
                },
                &id(),
                0,
            )
            .unwrap() else {
                panic!()
            };
            let (session, output) =
                imap::tests::open_at(start + size, &transcript(start, &recipients));
            let mut report = Report::default();
            m.receive_with(&job, &mut report, |_, _, _, _| Ok(session))
                .unwrap();
            assert_eq!(report.added, size);
            assert_eq!(
                String::from_utf8(output.take())
                    .unwrap()
                    .matches("UID SEARCH")
                    .count(),
                usize::from(size > 0)
            );
            m.finish(&job, report, Ok(())).unwrap();
            start += size;
        });
    }
    // 比较同样 125 封原始投递。v8 只保存可识别的 102 封，v9 还要保护并写入 21 封直收。
    let direct = {
        let db = m.db().unwrap();
        db.execute(
            "UPDATE mail_address SET state='DISABLED' WHERE id='addr749'",
            [],
        )
        .unwrap();
        db.execute(
            "UPDATE mail_address SET deleted_at=1 WHERE id='addr750'",
            [],
        )
        .unwrap();
        db.query_row(
            "SELECT EXISTS(SELECT 1 FROM mail_alias WHERE id=account_id AND account_id=?)",
            [&a],
            |r| r.get::<_, bool>(0),
        )
        .unwrap()
    };
    let mixed = (0..125)
        .map(|i| match i {
            0..=17 => ("main@icloud.com".into(), direct),
            18..=20 => ("unknown@icloud.com, main@icloud.com".into(), direct),
            21..=22 => (format!("box{}@icloud.com, main@icloud.com", i + 728), false),
            _ => (format!("box{}@icloud.com, main@icloud.com", i), true),
        })
        .collect::<Vec<_>>();
    let expected = if direct { 123 } else { 102 };
    println!("mixed125 archived={expected} per round");
    timed("mixed125", 7, |_| {
        let Reservation::Started(job) = jobs::reserve(
            &m.db().unwrap(),
            Work::Receive {
                alias_id: if direct { a.clone() } else { "addr1".into() },
            },
            &id(),
            0,
        )
        .unwrap() else {
            panic!()
        };
        let (session, output) = imap::tests::open_at(start + 125, &transcript(start, &mixed));
        let mut report = Report::default();
        m.receive_with(&job, &mut report, |_, _, _, _| Ok(session))
            .unwrap();
        assert_eq!(report.added, expected);
        assert_eq!(
            report.counts.get(&a).copied().unwrap_or_default(),
            expected - 102
        );
        assert_eq!(
            String::from_utf8(output.take())
                .unwrap()
                .matches("UID SEARCH")
                .count(),
            1
        );
        m.finish(&job, report, Ok(())).unwrap();
        start += 125;
    });
    let key: String = m.db().unwrap().query_row("SELECT id FROM mail_message WHERE alias_id='addr1' AND content_state='COMPLETE' ORDER BY uid DESC LIMIT 1",[],|r|r.get(0)).unwrap();
    timed("detail", 51, |_| {
        let data = call(
            &m,
            json!({"action":"detail","aliasId":"addr1","messageId":key}),
        );
        assert!(data["body"].as_str().unwrap().contains("Offline message"));
    });
}
