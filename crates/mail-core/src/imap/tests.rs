use super::*;
use std::{cell::RefCell, io::Cursor, rc::Rc};

// Exercise the real IMAP parser with deterministic transcripts and no sockets.
#[derive(Default)]
pub(crate) struct Script {
    input: Cursor<Vec<u8>>,
    output: Rc<RefCell<Vec<u8>>>,
}

impl Read for Script {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.input.read(buf)
    }
}

impl Transport for Script {
    fn timeout(&self, _: Duration) -> io::Result<()> {
        Ok(())
    }
}

impl Write for Script {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.output.borrow_mut().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

const READY: &str = "* OK IMAP4rev1 ready\r\na1 OK logged in\r\n";
const MAILBOX: &str = "* 4 EXISTS\r\n* OK [UIDVALIDITY 45] stable\r\n\
    * OK [UIDNEXT 81] predicted\r\na2 OK [READ-ONLY] mailbox\r\n";
const HEADER: &str = "To: Test <test@example.org>\r\nSubject: Hello\r\n\r\n";

fn script(input: &str) -> Script {
    Script {
        input: Cursor::new(input.as_bytes().to_vec()),
        ..Default::default()
    }
}

#[test]
fn tls_failure_is_reported_before_login_without_exposing_server_data() {
    let stream = script("not TLS, private server text\r\n");
    let output = stream.output.clone();
    let err = login_socket(
        stream,
        "localhost",
        "fixture",
        "test-only-secret",
        "INBOX",
        &|_| panic!("login must not start"),
        None,
    )
    .err()
    .unwrap();
    assert!(err.contains("TLS") && err.contains("尚未登录"), "{err}");
    assert!(!err.contains("private") && !err.contains("secret"));
    assert_eq!(output.borrow().first(), Some(&0x16)); // TLS handshake record
}

#[test]
fn wait_stop_interrupts_pending_tls_handshake() {
    use std::{net::TcpListener, sync::Arc};
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let window = Arc::new(crate::wait::Window::new("fixture", crate::now()));
    let socket = window
        .connect(
            "127.0.0.1".into(),
            listener.local_addr().unwrap().port(),
            CONNECT_TIMEOUT,
            IO_TIMEOUT,
        )
        .unwrap();
    let (mut peer, _) = listener.accept().unwrap();
    peer.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
    let worker = std::thread::spawn(move || secure_socket(socket, "localhost").is_err());
    let mut first = [0; 1];
    peer.read_exact(&mut first).unwrap();
    assert_eq!(first[0], 0x16);
    // Keep the peer open and silent. Only the stop signal should wake the client.
    let start = Instant::now();
    window.close();
    assert!(worker.join().unwrap());
    assert!(start.elapsed() < Duration::from_secs(2));
}

#[test]
#[ignore = "network: TLS only, no IMAP commands or credentials"]
fn wait_provider_tls_handshakes_without_login() {
    let mut failures = Vec::new();
    for (service, host, port) in [
        ("DUCK", crate::storage::host("DUCK").unwrap(), 993),
        ("QQ POP3", "pop.qq.com", 995),
        ("ICLOUD", crate::storage::host("ICLOUD").unwrap(), 993),
        (crate::storage::NETEASE, crate::storage::NETEASE_HOST, 993),
    ] {
        let window = crate::wait::Window::new("fixture", crate::now());
        let start = Instant::now();
        let result = window
            .connect(host.into(), port, CONNECT_TIMEOUT, IO_TIMEOUT)
            .and_then(|socket| secure_socket(socket, host));
        match result {
            Ok(_) => eprintln!("{service} TLS OK in {:?}", start.elapsed()),
            Err(err) => failures.push((service, err)),
        }
    }
    assert!(failures.is_empty(), "{failures:?}");
}

#[test]
fn netease_identifies_client_before_read_only_examine_and_redacts_refusals() {
    let input = format!(
        "{READY}* ID (\"name\" \"IMAPServer\")\r\na2 OK ID done\r\n{}",
        MAILBOX.replace("a2 OK", "a3 OK")
    );
    let stream = script(&input);
    let output = stream.output.clone();
    let steps = RefCell::new(Vec::new());
    let session = Session::open(
        stream,
        "local@163.com",
        "test-only",
        "INBOX",
        true,
        &|step| {
            steps.borrow_mut().push(step);
            Ok(())
        },
        None,
    )
    .unwrap();
    assert_eq!(*steps.borrow(), ["AUTH", "INBOX"]);
    assert_eq!(session.range(), (45, 81));
    let wire = String::from_utf8(output.borrow().clone()).unwrap();
    let mut lines = wire.lines();
    assert!(lines.next().unwrap().starts_with("a1 LOGIN "));
    let id = lines.next().unwrap();
    assert!(id.starts_with("a2 ID (\"name\" \"Codex Aegis\" \"version\" "));
    assert!(!id.contains("test-only") && !id.contains("local@"));
    assert_eq!(lines.next(), Some("a3 EXAMINE \"INBOX\""));
    assert!(lines.next().is_none());
    for refusal in [
        "a2 NO unsafe login local@163.com\r\n",
        "* ID NIL\r\na2 OK id\r\na3 NO SELECT Unsafe Login test-only\r\n",
    ] {
        let error = Session::open(
            script(&format!("{READY}{refusal}")),
            "local@163.com",
            "test-only",
            "INBOX",
            true,
            &|_| Ok(()),
            None,
        )
        .err()
        .unwrap();
        assert_eq!(error, CLIENT_REJECTED);
    }
}

pub(crate) fn open(replies: &str) -> (Session<Script>, Rc<RefCell<Vec<u8>>>) {
    open_at(81, replies)
}

const NETEASE_READY: &str = "* ID (\"name\" \"IMAPServer\")\r\na2 OK ID completed\r\n";

pub(crate) fn open_163(replies: &str) -> (Session<Script>, Rc<RefCell<Vec<u8>>>) {
    let stream = script(&format!("{READY}{NETEASE_READY}{replies}"));
    let output = stream.output.clone();
    let session = Session::open(
        stream,
        "test@163.com",
        "fixture",
        "INBOX",
        true,
        &|_| Ok(()),
        None,
    )
    .unwrap();
    (session, output)
}

#[test]
fn netease_missing_uidnext_starts_after_the_examined_tail_without_reading_mail() {
    let (session, output) = open_163(concat!(
        "* FLAGS (\\Answered \\Flagged \\Deleted \\Seen \\Draft)\r\n",
        "* OK [PERMANENTFLAGS (\\Answered \\Flagged \\Deleted \\Seen \\Draft \\*)] Flags permitted\r\n",
        "* 312 EXISTS\r\n* 0 RECENT\r\n* OK [UNSEEN 18] First unseen\r\n",
        "* OK [UIDVALIDITY 1] UIDs valid\r\n",
        "a3 OK [READ-ONLY] EXAMINE completed\r\n",
        "* 312 FETCH (UID 1521371011)\r\na4 OK FETCH completed\r\n",
    ));
    assert_eq!(session.range(), (1, 1_521_371_012));
    let sent = String::from_utf8(output.take()).unwrap();
    assert!(sent.ends_with("a3 EXAMINE \"INBOX\"\r\na4 FETCH 312 (UID)\r\n"));
    assert!(!sent.contains("BODY") && !sent.contains("SEARCH"));
}

#[test]
fn netease_only_an_explicit_zero_exists_is_an_empty_inbox() {
    let (session, output) = open_163("* 0 EXISTS\r\n* OK [UIDVALIDITY 1] valid\r\na3 OK done\r\n");
    assert_eq!(session.range(), (1, 1));
    assert!(!String::from_utf8(output.take()).unwrap().contains("FETCH"));
    for (folder, response, reason) in [
        ("INBOX", "* OK [UIDVALIDITY 1] valid\r\n", "起点"),
        ("INBOX", "* 0 EXISTS\r\n", "UIDVALIDITY"),
        (
            "INBOX",
            "* 0 EXISTS\r\n* OK [UIDVALIDITY 0] bad\r\n",
            "UIDVALIDITY",
        ),
        (
            "INBOX",
            "* 0 EXISTS\r\n* OK [UIDVALIDITY 1] valid\r\n* OK [UIDNEXT 0] bad\r\n",
            "UIDNEXT",
        ),
        (
            "INBOX",
            "* 0 EXISTS\r\n* OK [UIDVALIDITY 1] valid\r\n* OK [UIDNEXT invalid] bad\r\n",
            "UIDNEXT",
        ),
        (
            "INBOX",
            "* 3 EXISTS\r\n* 0 EXISTS\r\n* OK [UIDVALIDITY 1] valid\r\n",
            "起点",
        ),
        (
            "Other",
            "* 0 EXISTS\r\n* OK [UIDVALIDITY 1] valid\r\n",
            "UIDNEXT",
        ),
    ] {
        let stream = script(&format!("{READY}{NETEASE_READY}{response}a3 OK done\r\n"));
        let output = stream.output.clone();
        let error = Session::open(stream, "fixture", "test", folder, true, &|_| Ok(()), None)
            .err()
            .unwrap();
        assert!(error.contains(reason), "{response:?}: {error}");
        assert!(!String::from_utf8(output.take()).unwrap().contains("FETCH"));
    }
}

#[test]
fn netease_tail_must_be_a_unique_usable_uid_for_the_requested_sequence() {
    for reply in [
        "",
        "a4 NO private server message\r\n",
        "a4 OK empty\r\n",
        "* 2 FETCH (UID 6)\r\na4 OK unrelated\r\n",
        "* 3 FETCH (UID 0)\r\na4 OK invalid\r\n",
        "* 3 FETCH (UID 4294967295)\r\na4 OK overflow\r\n",
        "* 3 FETCH (UID 9)\r\n* 3 FETCH (UID 11)\r\na4 OK ambiguous\r\n",
        "* 3 FETCH (UID 9)\r\n* BYE private\r\na4 OK done\r\n",
        "* 3 FETCH (UID 9)\r\n* OK [UIDVALIDITY 2] reset\r\na4 OK done\r\n",
    ] {
        let stream = script(&format!("{READY}{NETEASE_READY}* 3 EXISTS\r\n* OK [UIDVALIDITY 1] valid\r\na3 OK examined\r\n{reply}"));
        let error = Session::open(stream, "fixture", "test", "INBOX", true, &|_| Ok(()), None)
            .err()
            .unwrap();
        assert!(
            error.contains("起点") && !error.contains("private"),
            "{reply:?}: {error}"
        );
    }
}

#[test]
fn netease_arrival_during_tail_probe_wakes_idle_without_skipping_the_arrival() {
    let (mut session, output) = open_163(concat!(
        "* 3 EXISTS\r\n* OK [UIDVALIDITY 1] valid\r\na3 OK examined\r\n",
        "* 4 EXISTS\r\n* 2 FETCH (FLAGS (\\Seen))\r\n* 3 FETCH (UID 55)\r\na4 OK done\r\n",
        "* 4 EXISTS\r\n* OK [UIDVALIDITY 1] valid\r\na5 OK examined\r\n",
        "* 4 FETCH (UID 76)\r\na6 OK done\r\n",
        "* SEARCH 55 76 77 76\r\na7 OK done\r\n",
        "* 4 EXISTS\r\n* OK [UIDVALIDITY 1] valid\r\na8 OK examined\r\na9 NO busy\r\n",
    ));
    assert_eq!(session.range(), (1, 56));
    assert_eq!(
        session.idle_once(Duration::from_secs(1)).unwrap(),
        IdleOutcome::MailboxChanged
    );
    session.refresh("INBOX").unwrap();
    assert_eq!(session.range(), (1, 77));
    assert_eq!(session.uids(56, u32::MAX).unwrap(), [76]);
    assert!(session.refresh("INBOX").is_err());
    assert_eq!(session.range(), (1, 77));
    let wire = String::from_utf8(output.take()).unwrap();
    assert!(!wire.contains("IDLE") && !wire.contains("FETCH *"));
    assert!(wire.contains("a7 UID SEARCH UID 56:76\r\n"));
}

#[test]
fn netease_cancellation_between_examine_and_fetch_stops_before_the_tail_probe() {
    let stream = script(&format!(
        "{READY}{NETEASE_READY}* 1 EXISTS\r\n* OK [UIDVALIDITY 1] valid\r\na3 OK examined\r\n"
    ));
    let output = stream.output.clone();
    let inbox = std::cell::Cell::new(false);
    let error = Session::open(
        stream,
        "fixture",
        "test",
        "INBOX",
        true,
        &|step| {
            if step == "INBOX" && inbox.replace(true) {
                return Err("cancelled".into());
            }
            Ok(())
        },
        None,
    )
    .err()
    .unwrap();
    assert_eq!(error, "cancelled");
    assert!(!String::from_utf8(output.take()).unwrap().contains("FETCH"));
}

#[test]
fn netease_search_requires_data_before_advancing_across_gaps() {
    for response in [
        "a5 OK no data\r\n",
        "* SEARCH 99\r\n",
        "a5 BAD invalid\r\n",
        "* BYE closed\r\na5 OK bye\r\n",
    ] {
        let (mut session, _) = open_163(&format!(
            "* 2 EXISTS\r\n* OK [UIDVALIDITY 1] valid\r\na3 OK examined\r\n* 2 FETCH (UID 99)\r\na4 OK done\r\n{response}"
        ));
        assert_eq!(session.uids(88, 99).unwrap_err(), SEARCH_ERROR);
    }
}

#[test]
fn netease_sparse_first_delivery_with_explicit_uidnext_needs_one_search() {
    let (mut session, out) = open_163(concat!(
        "* 0 EXISTS\r\n* OK [UIDVALIDITY 1] valid\r\na3 OK empty\r\n",
        "+ waiting\r\n* 1 EXISTS\r\na4 OK done\r\n",
        "* 1 EXISTS\r\n* OK [UIDVALIDITY 1] valid\r\n* OK [UIDNEXT 1521371012] next\r\na5 OK examined\r\n",
        "* SEARCH 1521371011\r\na6 OK search\r\n",
    ));
    let (_, start) = session.range();
    assert_eq!(start, 1);
    assert_eq!(
        session.idle_once(Duration::from_secs(1)).unwrap(),
        IdleOutcome::MailboxChanged
    );
    session.refresh("INBOX").unwrap();
    let end = session.page_end(start, || false).unwrap().unwrap();
    assert_eq!(end, 1_521_371_012);
    assert_eq!(session.uids(start, end - 1).unwrap(), [end - 1]);
    // 显式返回的 UIDNEXT 倒退时仍需按原有规则确认新起点。
    assert_eq!(session.bounds().resume(Some((1, end + 1))), (1, end));
    let commands = String::from_utf8(out.take()).unwrap();
    assert_eq!(commands.matches("UID SEARCH").count(), 1);
    assert!(!commands.contains("FETCH"));
}

#[test]
fn netease_sparse_pages_probe_sequence_boundaries_and_cap_the_uid_snapshot() {
    let (mut session, out) = open_163(concat!(
        "* 20001 EXISTS\r\n* OK [UIDVALIDITY 1] valid\r\na3 OK examined\r\n",
        "* 20001 FETCH (UID 4294967294)\r\na4 OK tail\r\n",
        "* 10000 FETCH (UID 1000000000)\r\na5 OK boundary\r\n",
        "* 10000 FETCH (UID 1000000000)\r\na6 OK boundary\r\n",
        "* 20000 FETCH (UID 3000000000)\r\na7 OK boundary\r\n",
        "* 10000 FETCH (UID 1000000000)\r\na8 OK boundary\r\n",
        "* 20000 FETCH (UID 3000000000)\r\na9 OK boundary\r\n",
    ));
    assert_eq!(session.page_end(1, || true).unwrap(), None);
    let first = session.page_end(1, || false).unwrap().unwrap();
    assert_eq!(first, 1_000_000_001);
    let second = session.page_end(first, || false).unwrap().unwrap();
    assert_eq!(second, 3_000_000_001);
    assert_eq!(session.page_end(second, || false).unwrap(), Some(u32::MAX));
    let wire = String::from_utf8(out.take()).unwrap();
    assert_eq!(wire.matches("FETCH 10000 (UID)").count(), 3);
    assert_eq!(wire.matches("FETCH 20000 (UID)").count(), 2);
    assert!(!wire.contains("BODY"));
    assert!(session.page_end(1, || false).is_err());
}

#[test]
fn netease_full_search_page_handles_split_results_and_duplicate_exists() {
    let mut replies = String::from(
        "* 10000 EXISTS\r\n* OK [UIDVALIDITY 1] valid\r\na3 OK examined\r\n\
         * 10000 EXISTS\r\n* 10000 FETCH (UID 2000000000)\r\na4 OK tail\r\n",
    );
    for start in [1, 5001] {
        replies.push_str("* SEARCH");
        for index in start..start + 5000 {
            replies.push_str(&format!(" {}", index * 200_000));
        }
        replies.push_str("\r\n");
    }
    replies.push_str(
        "* 10000 EXISTS\r\na5 OK search\r\n+ waiting\r\n* 10001 EXISTS\r\na6 OK done\r\n",
    );
    let (mut session, out) = open_163(&replies);
    assert_eq!(session.page_end(1, || false).unwrap(), Some(2_000_000_001));
    let ids = session.uids(1, u32::MAX).unwrap();
    assert_eq!(ids.len(), 10_000);
    assert_eq!(ids.last(), Some(&2_000_000_000));
    assert_eq!(
        session.idle_once(Duration::from_secs(1)).unwrap(),
        IdleOutcome::MailboxChanged
    );
    assert!(String::from_utf8(out.take())
        .unwrap()
        .contains("a6 IDLE\r\nDONE\r\n"));
}

#[cfg(windows)]
pub(crate) fn loopback(socket: crate::wait::Socket) -> Session<crate::wait::Socket> {
    let mut session =
        Session::open(socket, "fixture", "test", "INBOX", false, &|_| Ok(()), None).unwrap();
    session.logout = false;
    session
}

pub(crate) fn open_at(next_uid: u32, replies: &str) -> (Session<Script>, Rc<RefCell<Vec<u8>>>) {
    let mailbox = MAILBOX.replace("UIDNEXT 81", &format!("UIDNEXT {next_uid}"));
    let stream = script(&format!("{READY}{mailbox}{replies}"));
    let output = stream.output.clone();
    let session = Session::open(
        stream,
        "test",
        "placeholder",
        "INBOX",
        false,
        &|_| Ok(()),
        None,
    )
    .unwrap();
    (session, output)
}

fn header_response(size: usize) -> String {
    format!(
        "* 1 FETCH (FLAGS (\\Seen))\r\n\
         * 2 FETCH (UID 54 RFC822.SIZE {size} INTERNALDATE \" 1-Jan-2025 08:00:00 +0800\" \
         BODY[HEADER.FIELDS (TO SUBJECT)]<0> {{{}}}\r\n{HEADER})\r\na3 OK headers\r\n",
        HEADER.len()
    )
}

#[test]
fn wait_idle_only_wakes_on_mail_and_refreshes_read_only_bounds() {
    let (mut session, out) = open(concat!(
        "* CAPABILITY IMAP4rev1 IDLE\r\na3 OK capabilities\r\n",
        "+ idling\r\n* OK Still here\r\n* 1 EXPUNGE\r\n* 5 EXISTS\r\na4 OK idle done\r\n",
        "* 5 EXISTS\r\n* OK [UIDVALIDITY 45] stable\r\n* OK [UIDNEXT 82] next\r\na5 OK examined\r\n"
    ));
    assert!(session.supports_idle().unwrap());
    assert_eq!(
        session.idle_once(Duration::from_secs(42)).unwrap(),
        IdleOutcome::MailboxChanged
    );
    session.refresh("INBOX").unwrap();
    assert_eq!(session.range(), (45, 82));
    let sent = String::from_utf8(out.take()).unwrap();
    assert!(sent.ends_with("a4 IDLE\r\nDONE\r\na5 EXAMINE \"INBOX\"\r\n"));
    assert!(!sent.contains("NOOP"));
}

// Run the actual event loop and protocol parser over a local test server.
// No TLS credentials or provider connections are used.
#[cfg(windows)]
impl Transport for crate::wait::Socket {
    fn timeout(&self, duration: Duration) -> io::Result<()> {
        self.set_timeout(duration);
        Ok(())
    }
}

#[cfg(windows)]
#[test]
fn wait_delivers_once_for_duck_icloud_and_direct_163() {
    use crate::{
        id,
        jobs::{self, Reservation, Work},
        now,
        receive::tests::wait_mailbox,
        storage,
    };
    for (service, recipient, missing_uidnext) in [
        ("DUCK", "To: note@duck.com\r\n", false),
        ("ICLOUD", "To: note@icloud.com\r\n", false),
        (storage::NETEASE, "", false), // A blind copy still belongs to the direct mailbox.
        (storage::NETEASE, "", true),
    ] {
        for push in [true, false] {
            let (_dir, m, alias) = wait_mailbox(service);
            let work = Work::Wait {
                alias_id: alias.clone(),
                started_at: now() - if push { 0 } else { 54_000 },
            };
            let Reservation::Started(job) =
                jobs::reserve(&m.db().unwrap(), work, &id(), 0).unwrap()
            else {
                panic!("wait not started")
            };
            let netease = service == storage::NETEASE;
            let mut replies = READY.to_owned();
            if netease {
                replies.push_str("a2 OK ID done\r\n");
            }
            let mut n = if netease { 3 } else { 2 };
            let mut tag = || {
                let t = format!("a{n}");
                n += 1;
                t
            };
            let mailbox = |next: u32, tag: &mut dyn FnMut() -> String| {
                if missing_uidnext {
                    let seq = next - 50;
                    format!("* {seq} EXISTS\r\n* OK [UIDVALIDITY 45] valid\r\n{} OK examined\r\n* {seq} FETCH (UID {})\r\n{} OK tail\r\n", tag(), next - 1, tag())
                } else {
                    MAILBOX
                        .replace("UIDNEXT 81", &format!("UIDNEXT {next}"))
                        .replace("a2 OK", &format!("{} OK", tag()))
                }
            };
            replies += &mailbox(54, &mut tag);
            let capability = if push { " IDLE" } else { "" };
            replies += &format!(
                "* CAPABILITY IMAP4rev1{capability}\r\n{} OK caps\r\n",
                tag()
            );
            if push {
                replies += &format!("+ idling\r\n* 5 EXISTS\r\n{} OK done\r\n", tag());
            }
            replies += &mailbox(55, &mut tag);
            replies += &format!("* SEARCH 54\r\n{} OK search\r\n", tag());
            let h = format!("{recipient}Subject: receipt\r\n\r\n");
            let raw = format!("{h}Body\r\n");
            replies += &format!("* 1 FETCH (UID 54 RFC822.SIZE {} BODY[HEADER.FIELDS (TO SUBJECT)]<0> {{{}}}\r\n{h})\r\n{} OK header\r\n",raw.len(),h.len(),tag());
            replies += &format!(
                "* 1 FETCH (BODY[]<0> {{{}}}\r\n{raw} UID 54)\r\n{} OK body\r\n",
                raw.len(),
                tag()
            );
            let stream = script(&replies);
            let output = stream.output.clone();
            let mut report = jobs::Report::default();
            m.receive_with(&job, &mut report, |host, login, token, folder| {
                assert_eq!(host, storage::host(service).unwrap());
                assert_eq!(folder, "INBOX");
                Session::open(stream, login, token, folder, netease, &|_| Ok(()), None)
            })
            .unwrap();
            let sent = String::from_utf8(output.take()).unwrap();
            assert_eq!(sent.contains(" ID ("), netease);
            assert_eq!(sent.contains(" IDLE\r\nDONE\r\n"), push);
            assert_eq!(sent.matches(" LOGIN ").count(), 1);
            assert_eq!(sent.matches(" EXAMINE ").count(), 2);
            assert_eq!(report.counts[&alias], 1);
            m.finish(&job, report, Ok(())).unwrap();
            let history = jobs::history(&m.db().unwrap()).unwrap();
            assert_eq!(history[0]["state"], "SUCCEEDED");
            assert_eq!(history[0]["wait"]["matched"], 1);
            assert_eq!(
                history[0]["wait"]["mode"],
                if push { "PUSH" } else { "POLL" }
            );
        }
    }
}

#[cfg(windows)]
#[test]
#[ignore = "real-time 60s IMAP push and fallback on loopback"]
fn wait_full_minute_without_mail() {
    std::thread::scope(|scope| {
        for service in ["DUCK", "ICLOUD", crate::storage::NETEASE] {
            for push in [true, false] {
                scope.spawn(move || check_full_minute(service, push));
            }
        }
    });
}

#[cfg(windows)]
fn check_full_minute(service: &'static str, push: bool) {
    use crate::{
        id,
        jobs::{self, Reservation, Work},
        now,
        receive::tests::wait_mailbox,
    };
    use std::{
        io::{BufRead, BufReader},
        net::TcpListener,
        thread,
    };
    let (_d, m, alias) = wait_mailbox(service);
    let netease = service == crate::storage::NETEASE;
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let started = now();
    let start = Instant::now();
    let server = thread::spawn(move || {
        let (tcp, _) = listener.accept().unwrap();
        tcp.set_read_timeout(Some(Duration::from_secs(65))).unwrap();
        let mut wire = BufReader::new(tcp);
        wire.get_mut().write_all(b"* OK fixture ready\r\n").unwrap();
        let mut checks = Vec::new();
        let mut listens = 0;
        loop {
            let mut line = String::new();
            if wire.read_line(&mut line).unwrap() == 0 {
                break;
            }
            let (tag, cmd) = line.split_once(' ').unwrap();
            let response = if cmd.starts_with("LOGIN ") {
                format!("{tag} OK logged in\r\n")
            } else if netease && cmd.starts_with("ID (") {
                format!("{tag} OK ID done\r\n")
            } else if cmd.starts_with("EXAMINE ") {
                checks.push(start.elapsed().as_secs_f64());
                format!("* 4 EXISTS\r\n* OK [UIDVALIDITY 45] same\r\n* OK [UIDNEXT 54] next\r\n{tag} OK examined\r\n")
            } else if cmd.starts_with("CAPABILITY") {
                format!(
                    "* CAPABILITY IMAP4rev1{}\r\n{tag} OK caps\r\n",
                    if push { " IDLE" } else { "" }
                )
            } else {
                assert!(push && cmd.trim() == "IDLE");
                listens += 1;
                "+ listening\r\n".to_owned()
            };
            wire.get_mut().write_all(response.as_bytes()).unwrap();
        }
        (checks, listens)
    });
    let work = Work::Wait {
        alias_id: alias,
        started_at: started,
    };
    let Reservation::Started(job) = jobs::reserve(&m.db().unwrap(), work, &id(), 0).unwrap() else {
        panic!()
    };
    let wait = job.wait().unwrap();
    let socket = wait
        .connect("127.0.0.1".into(), port, CONNECT_TIMEOUT, IO_TIMEOUT)
        .unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let mut session = Session::open(
        socket,
        "fixture",
        "test",
        "INBOX",
        netease,
        &|_| Ok(()),
        Some(Box::new(move || {
            tx.send(()).unwrap();
            Ok(())
        })),
    )
    .unwrap();
    session.logout = false;
    let mut report = jobs::Report::default();
    let result = m.receive_with(&job, &mut report, |_, _, _, _| Ok(session));
    m.finish(&job, report, result).unwrap();
    let elapsed = start.elapsed().as_secs_f64();
    let (checks, listens) = server.join().unwrap();
    eprintln!("{service} push={push} elapsed={elapsed:.3} IDLE={listens} EXAMINE={checks:.3?}");
    assert!((59.9..61.0).contains(&elapsed));
    assert_eq!(rx.try_recv().is_ok(), push);
    assert_eq!(listens, usize::from(push));
    assert_eq!(checks.len(), if push { 1 } else { 12 });
    for (i, check) in checks.iter().enumerate() {
        assert!((check - 5.0 * i as f64).abs() < 1.);
    }
    assert_eq!(
        jobs::history(&m.db().unwrap()).unwrap()[0]["state"],
        "TIMED_OUT"
    );
}

#[test]
fn wait_refused_idle_keeps_connection_in_command_mode() {
    for status in ["BAD", "NO"] {
        let (mut session, out) = open(&format!(
            "a3 {status} not allowed\r\n{}",
            MAILBOX.replace("a2 OK", "a4 OK")
        ));
        assert_eq!(
            session.idle_once(Duration::from_secs(22)).unwrap(),
            IdleOutcome::Refused
        );
        session.refresh("INBOX").unwrap();
        let sent = String::from_utf8(out.take()).unwrap();
        assert!(sent.ends_with("a3 IDLE\r\na4 EXAMINE \"INBOX\"\r\n"));
        assert_eq!(sent.matches(" LOGIN ").count(), 1);
    }
    let (mut session, _) = open("* CAPABILITY IMAP4rev1\r\na3 OK capabilities\r\n");
    assert!(!session.supports_idle().unwrap());
    let (mut session, _) = open("+ idling\r\n* BYE server is closing\r\n");
    assert!(session.idle_once(Duration::from_secs(20)).is_err());
}

#[test]
fn read_only_uid_snapshot_limits_and_sorts_sparse_results() {
    let (mut session, output) = open("* SEARCH 79 54 1 80 79 90\r\na3 OK search\r\n");
    assert_eq!(session.range(), (45, 81));
    assert!(session.uids(81, 99).unwrap().is_empty());
    assert!(session.uids(45, 44).unwrap().is_empty());
    assert_eq!(session.uids(51, u32::MAX).unwrap(), [54, 79, 80]);
    let commands = String::from_utf8(output.borrow().clone()).unwrap();
    assert!(commands.contains("a2 EXAMINE \"INBOX\"\r\na3 UID SEARCH UID 51:80\r\n"));
    assert!(!commands.contains("SELECT"));
}

#[test]
fn uid_and_peek_leave_flags_alone_and_use_server_delivery_time() {
    let raw = format!("{HEADER}message text\r\n");
    let replies = format!(
        "{}* 2 FETCH (BODY[]<0> {{{}}}\r\n{raw} UID 54)\r\na4 OK body\r\n",
        header_response(raw.len()),
        raw.len()
    );
    let (mut session, output) = open(&replies);
    let mut received = false;
    let mail = session
        .fetch_matching(
            54,
            |mail| mail.recipients == ["test@example.org"],
            |bytes| {
                assert_eq!(bytes, raw.as_bytes());
                received = true;
                Ok(())
            },
        )
        .unwrap()
        .unwrap();
    assert_eq!(mail.received_at, 1_735_689_600_000);
    assert_eq!(mail.size, raw.len() as u64);
    assert_eq!(mail.subject, "Hello");
    assert_eq!(mail.content_state, "COMPLETE");
    assert!(received);
    let commands = String::from_utf8(output.borrow().clone()).unwrap();
    assert!(commands.contains("UID FETCH 54 (UID RFC822.SIZE INTERNALDATE BODY.PEEK[HEADER.FIELDS"));
    assert!(commands.contains("UID FETCH 54 (UID BODY.PEEK[]<0.26214401>)"));
    assert!(!commands.contains("STORE"));
}

#[test]
#[ignore = "isolated 25 MiB IMAP responses"]
fn large_body_boundary_preserves_bytes_and_rejects_underreported_overflow() {
    for size in [MAX_BYTES - 1, MAX_BYTES, MAX_BYTES + 1] {
        let mut wire = format!(
            "{READY}{MAILBOX}{}* 2 FETCH (BODY[]<0> {{{size}}}\r\n{HEADER}",
            header_response(size.min(MAX_BYTES))
        )
        .into_bytes();
        wire.resize(wire.len() + size - HEADER.len(), b'x');
        wire.extend_from_slice(b" UID 54)\r\na4 OK body\r\n");
        let stream = Script {
            input: Cursor::new(wire),
            ..Default::default()
        };
        let mut session = Session::open(
            stream,
            "test",
            "placeholder",
            "INBOX",
            false,
            &|_| Ok(()),
            None,
        )
        .unwrap();
        let mut consumed = false;
        let mail = session
            .fetch_matching(
                54,
                |_| true,
                |body| {
                    assert!(size <= MAX_BYTES);
                    assert_eq!(body.len(), size);
                    assert!(body.starts_with(HEADER.as_bytes()));
                    assert!(body[HEADER.len()..].iter().all(|b| *b == b'x'));
                    consumed = true;
                    Ok(())
                },
            )
            .unwrap()
            .unwrap();
        assert_eq!(mail.size, size as u64);
        assert_eq!(consumed, size <= MAX_BYTES);
        assert_eq!(
            mail.content_state,
            if consumed { "COMPLETE" } else { "TOO_LARGE" }
        );
    }
}

#[test]
fn failing_body_protection_does_not_report_a_complete_fetch() {
    let raw = format!("{HEADER}Test\r\n");
    let (mut session, _) = open(&format!(
        "{}* 2 FETCH (UID 54 BODY[]<0> {{{}}}\r\n{raw})\r\na4 OK body\r\n",
        header_response(raw.len()),
        raw.len()
    ));
    let result = session.fetch_matching(54, |_| true, |_| Err("protection error".into()));
    assert_eq!(result.err().as_deref(), Some("protection error"));
}

#[test]
fn oversized_or_unmatched_messages_never_request_a_body() {
    for (size, matched) in [(MAX_BYTES + 1, true), (200, false)] {
        let (mut session, output) = open(&header_response(size));
        let mail = session
            .fetch_matching(54, |_| matched, |_| panic!("unexpected body"))
            .unwrap()
            .unwrap();
        assert_eq!(mail.recipients, ["test@example.org"]);
        if matched {
            assert_eq!(mail.content_state, "TOO_LARGE");
        }
        assert!(!String::from_utf8(output.borrow().clone())
            .unwrap()
            .contains("BODY.PEEK[]"));
    }
}

#[test]
fn missing_fetch_only_advances_if_expunge_is_confirmed() {
    for (search, vanished) in [("* SEARCH", true), ("* SEARCH 54", false)] {
        let (mut session, _) = open(&format!("a3 OK no fetch\r\n{search}\r\na4 OK checked\r\n"));
        let result = session.fetch_matching(54, |_| true, |_| panic!("unexpected body"));
        if vanished {
            assert!(result.unwrap().is_none());
        } else {
            assert!(result.is_err());
        }
    }
    let (mut session, _) = open(&format!(
        "{}* 2 FETCH (UID 54 BODY[] {{55}}\r\ncut",
        header_response(55)
    ));
    assert!(session
        .fetch_matching(54, |_| true, |_| panic!("incomplete"))
        .is_err());
}

#[test]
fn incomplete_body_cannot_be_archived_as_a_successful_fetch() {
    let replies = format!(
        "{}* 2 FETCH (UID 54 BODY[]<0> {{{}}}\r\n{HEADER})\r\na4 OK body\r\n",
        header_response(HEADER.len() + 1),
        HEADER.len()
    );
    let (mut session, _) = open(&replies);
    assert!(session
        .fetch_matching(54, |_| true, |_| panic!("incomplete"))
        .is_err());
}

#[test]
fn auth_error_is_redacted_and_distinct_from_disconnect_or_missing_uidnext() {
    let login = |response: &str| {
        Session::open(
            script(response),
            "test",
            "placeholder",
            "INBOX",
            false,
            &|_| Ok(()),
            None,
        )
        .err()
        .unwrap()
    };
    assert_eq!(
        login("* OK ready\r\na1 NO rejected test placeholder\r\n"),
        AUTH_ERROR
    );
    assert_ne!(login("* OK ready\r\n"), AUTH_ERROR);
    assert_ne!(
        login("* OK ready\r\na1 NO [UNAVAILABLE] wait\r\n"),
        AUTH_ERROR
    );
    assert_eq!(
        login("* OK ready\r\na1 NO [AUTHENTICATIONFAILED] denied\r\n"),
        AUTH_ERROR
    );
    assert_eq!(
        login(&format!(
            "{READY}* OK [UIDVALIDITY 45] valid\r\na2 OK done\r\n"
        )),
        UID_ERROR
    );
    assert_eq!(
        mailbox_name("~peter/mail/台北/日本語&"),
        "~peter/mail/&U,BTFw-/&ZeVnLIqe-&-"
    );
}

#[test]
fn only_structured_delivery_addresses_match_even_with_forwarding_and_groups() {
    let headers = concat!(
        "From: =?UTF-8?B?5byg5LiJ?= <sender@example.org>\r\n",
        "Date: Wed, 01 Jan 2025 08:00:00 +0800\r\n",
        "To: \"fake@example.org\" <one@example.org>,\r\n",
        " Other <two@example.org>\r\n",
        "To: Members: three@example.org, four@example.org;\r\n",
        "CC: FIVE@example.org\r\nBcc: six@example.org\r\n",
        "delivered-to: One@example.org\r\nDelivered-To: seven@example.org\r\n",
        "Original-Recipient: rfc822; eight@example.org\r\n",
        "X-Original-To: Nine <nine@example.org>\r\nX-Forwarded-To: ten@example.org\r\n",
        "X-Envelope-To: eleven@example.org\r\nEnvelope-To: twelve@example.org\r\n",
        "Resent-To: thirteen@example.org\r\n",
        "Received: from example.net by example.org for <fourteen@example.org>; Wed, 01 Jan 2025 08:00:00 +0800\r\n",
        "Subject: subject@example.org =?UTF-8?B?5Lit5paH?=\r\n",
        "Reply-To: reply@example.org\r\n\r\n",
        "To: body@example.org\r\nDelivered-To: another@example.org\r\n"
    );
    let mail = mime::metadata(headers.as_bytes(), None, 123);
    assert_eq!(mail.received_at, 1_735_689_600_000);
    assert_eq!(mail.sender, "张三 <sender@example.org>");
    assert_eq!(mail.subject, "subject@example.org 中文");
    let mut expected =
        "one two three four five six seven eight nine ten eleven twelve thirteen fourteen"
            .split_whitespace()
            .map(|local| format!("{local}@example.org"))
            .collect::<Vec<_>>();
    expected.sort_unstable();
    assert_eq!(mail.recipients, expected);
}

#[test]
fn qq_arrival_uses_only_first_qq_relay_and_never_date_or_forwarder() {
    let qq = "Received: from sender.example.org by mx1.qq.com with SMTP; Fri, 25 Dec 2026 09:01:02 +0800\r\n";
    let expected = chrono::DateTime::parse_from_rfc2822("Fri, 25 Dec 2026 09:01:02 +0800")
        .unwrap()
        .timestamp_millis();
    let meta = |header: &str| {
        mime::metadata(
            format!("{header}Date: Fri, 25 Dec 2026 10:00:00 +0800\r\n\r\n").as_bytes(),
            Some(1),
            1,
        )
    };
    assert_eq!(meta(qq).qq_received, Some(expected));
    assert_eq!(meta("").qq_received, None);
    assert_eq!(
        meta(&format!(
            "Received: by notqq.com; Fri, 25 Dec 2026 09:01:02 +0800\r\n{qq}"
        ))
        .qq_received,
        None
    );
    assert_eq!(
        meta(&qq.replace("mx1.qq.com", "mx.qq.com.example.org")).qq_received,
        None
    );
}

#[test]
fn inline_image_with_generic_type_keeps_original_bytes_and_svg_is_download_only() {
    let raw=concat!(
        "MIME-Version: 1.0\r\nContent-Type: multipart/related; boundary=parts\r\n\r\n",
        "--parts\r\nContent-Type: text/html\r\n\r\n<img src=\"cid:cover\">\r\n",
        "--parts\r\nContent-Type: application/octet-stream\r\nContent-ID: <cover>\r\n",
        "Content-Transfer-Encoding: base64\r\n\r\niVBORw0KGgo=\r\n",
        "--parts\r\nContent-Type: image/svg+xml; name=\"download.svg\"\r\n\r\n<svg></svg>\r\n--parts--\r\n"
    ).as_bytes();
    let d = detail(raw).unwrap();
    assert_eq!(d["images"].as_array().unwrap().len(), 1);
    assert_eq!(d["images"][0]["cid"], "cover");
    assert_eq!(d["attachments"][0]["name"], "附件-1.png");
    assert_eq!(d["attachments"][1]["name"], "download.svg");
    assert_eq!(attachment(raw, "1").unwrap().1.as_ref(), b"<svg></svg>");
}

#[test]
fn mime_preserves_html_cid_location_names_and_original_image() {
    let raw = concat!(
        "From: Test <from@example.org>\r\nTo: Team <note@duck.com>\r\nCc: copy@example.org\r\n",
        "Reply-To: reply@example.org\r\nDate: Fri, 25 Dec 2026 09:00:00 +0800\r\n",
        "MIME-Version: 1.0\r\nContent-Type: multipart/related; boundary=msg\r\n\r\n",
        "--msg\r\nContent-Type: text/html; charset=utf-8\r\n\r\n",
        "<table><tr><td>中文<img src=\"cid:p1\"></td></tr></table>\r\n",
        "--msg\r\nContent-Type: image/png; name=\"logo.png\"\r\n",
        "Content-Disposition: inline\r\nContent-ID: <p1>\r\nContent-Location: logo.png\r\n",
        "Content-Transfer-Encoding: base64\r\n\r\niVBORw0KGgo=\r\n--msg--\r\n"
    )
    .as_bytes();
    let d = detail(raw).unwrap();
    assert!(d["html"].as_str().unwrap().contains("中文<img"));
    assert_eq!(d["headers"]["to"], "Team <note@duck.com>");
    assert_eq!(d["headers"]["cc"], "copy@example.org");
    assert_eq!(d["headers"]["replyTo"], "reply@example.org");
    assert!(d["headers"]["date"].as_str().unwrap().contains("+0800"));
    assert_eq!(d["images"][0]["cid"], "p1");
    assert_eq!(d["images"][0]["location"], "logo.png");
    assert_eq!(d["images"][0]["src"], "data:image/png;base64,iVBORw0KGgo=");
    assert_eq!(d["attachments"][0]["name"], "logo.png");
    assert_eq!(
        attachment(raw, "0").unwrap().1.as_ref(),
        b"\x89PNG\r\n\x1a\n"
    );
}

#[test]
fn mime_prefers_plain_text_and_keeps_original_attachment_bytes() {
    let raw = concat!(
        "From: sender@example.org\r\nMIME-Version: 1.0\r\n",
        "Content-Type: multipart/mixed; boundary=mix\r\n\r\n",
        "--mix\r\nContent-Type: multipart/alternative; boundary=alt\r\n\r\n",
        "--alt\r\nContent-Type: text/plain; charset=GBK\r\n",
        "Content-Transfer-Encoding: quoted-printable\r\n\r\n=D6=D0=CE=C4\r\n",
        "--alt\r\nContent-Type: text/html\r\n\r\n<p>duplicate</p>\r\n--alt--\r\n",
        "--mix\r\nContent-Type: application/octet-stream\r\n",
        "Content-Disposition: attachment; filename*=utf-8''%E4%B8%AD.bin\r\n",
        "Content-Transfer-Encoding: base64\r\n\r\nAP+A\r\n",
        "--mix\r\nContent-Type: text/plain; charset=gbk\r\n",
        "Content-Disposition: attachment; filename=\"../original.txt\"\r\n",
        "Content-Transfer-Encoding: quoted-printable\r\n\r\n=D6=D0=CE=C4\r\n--mix--\r\n"
    )
    .as_bytes();
    let details = detail(raw).unwrap();
    assert_eq!(details["body"], "中文");
    assert_eq!(details["html"], "<p>duplicate</p>");
    assert_eq!(
        details["attachments"],
        serde_json::json!([
            {"id":"0","name":"中.bin","size":3},{"id":"1","name":"original.txt","size":4}
        ])
    );
    assert_eq!(
        attachment(raw, "0").unwrap(),
        ("中.bin".into(), vec![0, 255, 128].into())
    );
    assert_eq!(
        attachment(raw, "1").unwrap().1.as_ref(),
        [0xd6, 0xd0, 0xce, 0xc4]
    );
    for id in ["2", "-1", "00", "../1", ""] {
        assert!(attachment(raw, id).is_err());
    }
}

#[test]
fn raw_binary_and_nested_mail_retain_their_original_bytes() {
    let nested = "Subject: attached\r\n\r\nbody";
    let raw = format!("MIME-Version: 1.0\r\nContent-Type: multipart/mixed; boundary=m\r\n\r\n\
        --m\r\nContent-Type: text/plain\r\n\r\nbody\r\n\
        --m\r\nContent-Type: application/octet-stream\r\nContent-Disposition: attachment; filename=x.bin\r\n\r\nabc\r\n\
        --m\r\nContent-Type: message/rfc822\r\nContent-Disposition: attachment; filename=x.eml\r\n\r\n{nested}\r\n--m--\r\n");
    let data = raw.as_bytes();
    assert_eq!(
        detail(data).unwrap()["attachments"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert!(matches!(
        attachment(data, "0").unwrap().1,
        std::borrow::Cow::Borrowed(b"abc")
    ));
    assert_eq!(attachment(data, "1").unwrap().1.as_ref(), nested.as_bytes());
}

#[test]
fn html_only_mail_yields_text_without_scripts_or_remote_assets() {
    let body = detail(b"Content-Type: text/html\r\n\r\n<html><head><style>hidden</style></head>\
        <body><script>secret()</script><p>Hello &amp; world</p><img src=\"https://example.org/x\"></body></html>").unwrap();
    assert_eq!(body["body"].as_str().unwrap().trim(), "Hello & world");
    assert!(detail(b"").is_err());
    assert!(
        detail(b"To: test@example.org\r\nContent-Transfer-Encoding: base64\r\n\r\n%%%").is_err()
    );
}

#[test]
fn empty_plain_alternative_falls_back_to_visible_html() {
    let raw = b"Content-Type: multipart/alternative; boundary=ab\r\n\r\n\
        --ab\r\nContent-Type: text/plain\r\n\r\n\r\n\
        --ab\r\nContent-Type: text/html\r\n\r\n<p>Visible</p>\r\n--ab--\r\n";
    assert_eq!(
        detail(raw).unwrap()["body"].as_str().unwrap().trim(),
        "Visible"
    );
}

#[test]
fn malformed_mime_is_metadata_only_not_an_invented_attachment() {
    let raw =
        "To: test@example.org\r\nContent-Type: multipart/mixed; boundary=ab\r\n\r\nmissing parts";
    let replies = format!(
        "{}* 2 FETCH (UID 54 BODY[]<0> {{{}}}\r\n{raw})\r\na4 OK body\r\n",
        header_response(raw.len()),
        raw.len()
    );
    let (mut session, _) = open(&replies);
    let mail = session
        .fetch_matching(54, |_| true, |_| panic!("invalid MIME"))
        .unwrap()
        .unwrap();
    assert_eq!(mail.content_state, "UNREADABLE");
    assert!(!mail.has_attachment);
    assert!(detail(raw.as_bytes()).is_err());
}
