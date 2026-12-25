//! Read-only IMAP. Do not pass server responses or library errors up to the UI:
//! either can include credentials, addresses or message contents.
use std::io::{self, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::{Duration, Instant};

use ::imap::{
    extensions::idle::{SetReadTimeout, WaitOutcome},
    types::UnsolicitedResponse,
};
use base64::{engine::general_purpose::STANDARD_NO_PAD, Engine};
use native_tls::{Protocol, TlsConnector, TlsStream};

pub(crate) mod mime;
pub use mime::{attachment, detail};
#[cfg(test)]
pub(crate) mod tests;

pub const AUTH_ERROR: &str =
    "IMAP 登录失败，请检查邮箱账号、授权码或应用专用密码及 IMAP 服务设置。";
const READ_ERROR: &str = "读取 IMAP 邮件失败，请检查网络后重试。";
const CLIENT_REJECTED: &str =
    "网易 163 限制了本次客户端连接，请登录网页邮箱检查安全提醒和 IMAP 服务设置后再试。";
const UID_ERROR: &str = "邮箱未返回有效的 UIDVALIDITY 和 UIDNEXT，无法安全地增量同步。";
pub(crate) const MAX_BYTES: usize = 25 * 1024 * 1024;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const IO_TIMEOUT: Duration = Duration::from_secs(15);

pub struct Fetched {
    pub recipients: Vec<String>,
    pub duck_relay: bool,
    pub subject: String,
    pub sender: String,
    pub received_at: i64,
    pub internal_date: Option<i64>,
    pub qq_received: Option<i64>,
    pub sent_date: Option<mail_parser::DateTime>,
    pub size: u64,
    pub has_attachment: bool,
    pub content_state: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IdleOutcome {
    MailboxChanged,
    TimedOut,
    Refused,
}

pub struct Session<S: Read + Write = TlsStream<TcpStream>> {
    client: ::imap::Session<Bounded<S>>,
    validity: u32,
    next_uid: u32,
    logout: bool,
}

pub fn connect(host: &str, login: &str, password: &str, folder: &str) -> Result<Session, String> {
    connect_reporting(host, login, password, folder, &|_| Ok(()))
}

pub(crate) type Progress<'a> = dyn Fn(&'static str) -> Result<(), String> + 'a;
type OnIdle = Box<dyn FnOnce() -> io::Result<()> + Send>;

pub fn connect_reporting(
    host: &str,
    login: &str,
    password: &str,
    folder: &str,
    progress: &Progress<'_>,
) -> Result<Session, String> {
    let socket = tcp(host, CONNECT_TIMEOUT)?;
    socket
        .set_read_timeout(Some(IO_TIMEOUT))
        .and_then(|_| socket.set_write_timeout(Some(IO_TIMEOUT)))
        .map_err(|_| "设置 IMAP 连接超时失败。")?;
    login_socket(socket, host, login, password, folder, progress, None)
}

pub(crate) fn connect_wait(
    host: &str,
    login: &str,
    password: &str,
    folder: &str,
    wait: &crate::wait::Window,
    on_idle: OnIdle,
) -> Result<Session<TlsStream<crate::wait::Socket>>, String> {
    let socket = wait.connect(host.to_owned(), 993, CONNECT_TIMEOUT, IO_TIMEOUT)?;
    let mut session = login_socket(
        socket,
        host,
        login,
        password,
        folder,
        &|_| {
            if wait.remaining().is_zero() {
                Err("等待已结束".into())
            } else {
                Ok(())
            }
        },
        Some(on_idle),
    )?;
    // The waiting socket is guarded by the job. Don't block for a LOGOUT reply
    // after the target was committed or when the deadline interrupts a read.
    session.logout = false;
    Ok(session)
}

fn tcp(host: &str, timeout: Duration) -> Result<TcpStream, String> {
    let start = Instant::now();
    let endpoints = (host, 993)
        .to_socket_addrs()
        .map_err(|_| "无法解析 IMAP 服务器地址，请检查网络设置。")?;
    endpoints
        .take_while(|_| start.elapsed() < timeout)
        .find_map(|addr| {
            let left = timeout.saturating_sub(start.elapsed());
            TcpStream::connect_timeout(&addr, left.min(Duration::from_secs(5))).ok()
        })
        .ok_or_else(|| "连接 IMAP 服务器失败或超时，请检查网络设置。".into())
}

pub(crate) fn secure_socket<S: Read + Write>(
    socket: S,
    host: &str,
) -> Result<TlsStream<S>, String> {
    TlsConnector::builder()
        .min_protocol_version(Some(Protocol::Tlsv12))
        .build()
        .map_err(|_| "初始化 IMAP 安全连接失败。")?
        .connect(host, socket)
        .map_err(|_| "IMAP 安全连接失败（TLS 握手未完成），尚未登录邮箱。请稍后重试。".into())
}

fn login_socket<S: Read + Write>(
    socket: S,
    host: &str,
    login: &str,
    password: &str,
    folder: &str,
    progress: &Progress<'_>,
    on_idle: Option<OnIdle>,
) -> Result<Session<TlsStream<S>>, String> {
    let tls = secure_socket(socket, host)?;
    Session::open(
        tls,
        login,
        password,
        folder,
        host == crate::storage::NETEASE_HOST,
        progress,
        on_idle,
    )
}

impl<S: Read + Write> Session<S> {
    fn open(
        stream: S,
        login: &str,
        password: &str,
        folder: &str,
        netease: bool,
        progress: &Progress<'_>,
        on_idle: Option<OnIdle>,
    ) -> Result<Self, String> {
        if [login, password, folder]
            .iter()
            .any(|v| v.is_empty() || v.contains(char::is_control))
        {
            return Err("请检查 IMAP 账号、授权码和文件夹名称。".into());
        }
        let mut client = ::imap::Client::new(Bounded(stream.take(64 * 1024), on_idle));
        let hello = client.read_greeting().map_err(|_| READ_ERROR)?;
        if !hello
            .get(..4)
            .is_some_and(|s| s.eq_ignore_ascii_case(b"* OK"))
            || !matches!(hello.get(4), Some(b' ' | b'\r' | b'\n'))
        {
            return Err("IMAP 服务器当前不接受连接。".into());
        }
        progress("AUTH")?;
        let mut client = client
            .login(login, password)
            .map_err(|(error, _)| match error {
                ::imap::Error::No(no)
                    if netease && no.information.to_ascii_lowercase().contains("unsafe login") =>
                {
                    CLIENT_REJECTED
                }
                ::imap::Error::No(no) if temporary_failure(&no.information) => {
                    "IMAP 服务暂不可用，请稍后重试。"
                }
                ::imap::Error::No(_) => AUTH_ERROR,
                _ => "IMAP 登录时连接中断或超时，请稍后重试。",
            })?;
        if netease {
            // RFC 2971. Report only this client's own identity, never the mailbox or device ID.
            client
                .run_command_and_check_ok(concat!(
                    "ID (\"name\" \"Codex Aegis\" \"version\" \"",
                    env!("CARGO_PKG_VERSION"),
                    "\" \"vendor\" \"Codex Aegis\")"
                ))
                .map_err(|e| match e {
                    ::imap::Error::No(_) | ::imap::Error::Bad(_) => CLIENT_REJECTED,
                    _ => READ_ERROR,
                })?;
        }
        progress("INBOX")?;
        let mailbox = client.examine(mailbox_name(folder)).map_err(|e| match e {
            ::imap::Error::No(_) if netease => CLIENT_REJECTED,
            _ => "无法以只读方式打开邮箱文件夹，请检查文件夹名称和访问权限。",
        })?;
        Ok(Self {
            client,
            logout: true,
            validity: mailbox.uid_validity.filter(|v| *v > 0).ok_or(UID_ERROR)?,
            next_uid: mailbox.uid_next.filter(|v| *v > 0).ok_or(UID_ERROR)?,
        })
    }

    pub fn range(&self) -> (u32, u32) {
        (self.validity, self.next_uid)
    }

    pub fn refresh(&mut self, folder: &str) -> Result<(), String> {
        let mailbox = self
            .client
            .examine(mailbox_name(folder))
            .map_err(|_| READ_ERROR)?;
        self.validity = mailbox.uid_validity.filter(|v| *v > 0).ok_or(UID_ERROR)?;
        self.next_uid = mailbox.uid_next.filter(|v| *v > 0).ok_or(UID_ERROR)?;
        Ok(())
    }

    pub fn supports_idle(&mut self) -> Result<bool, String> {
        match self.client.capabilities() {
            Ok(caps) => Ok(caps.has_str("IDLE") || caps.has_str("IMAP4rev2")),
            Err(::imap::Error::Bad(_) | ::imap::Error::No(_)) => Ok(false),
            Err(_) => Err(READ_ERROR.into()),
        }
    }

    /// Only an explicit refusal falls back to scheduled checks. A disconnect
    /// or a malformed response must not be mistaken for lack of support.
    pub fn idle_once(&mut self, left: Duration) -> Result<IdleOutcome, String>
    where
        S: Transport,
    {
        const DISCONNECTED: &str = "等待时连接中断，请检查网络后重试。";
        // A delivery may already have arrived during SEARCH/FETCH/CAPABILITY.
        let mut changed = false;
        for update in self.client.take_all_unsolicited() {
            match update {
                UnsolicitedResponse::Exists(_) => changed = true,
                UnsolicitedResponse::Bye { .. } => return Err(DISCONNECTED.into()),
                _ => {}
            }
        }
        if changed {
            return Ok(IdleOutcome::MailboxChanged);
        }
        let mut idle = self.client.idle();
        let mut bye = false;
        let outcome = idle.keepalive(false).timeout(left).wait_while(|update| {
            bye = matches!(update, UnsolicitedResponse::Bye { .. });
            !bye && !matches!(update, UnsolicitedResponse::Exists(_))
        });
        match outcome {
            Ok(WaitOutcome::MailboxChanged) if !bye => Ok(IdleOutcome::MailboxChanged),
            Ok(WaitOutcome::TimedOut) => Ok(IdleOutcome::TimedOut),
            Err(::imap::Error::Bad(_) | ::imap::Error::No(_)) => {
                // imap 3.0.0-alpha.15's borrowed Handle always sends DONE on
                // Drop, even if the tagged NO/BAD already ended the command.
                // It owns no allocations. Keep the session in command mode.
                std::mem::forget(idle);
                Ok(IdleOutcome::Refused)
            }
            _ => {
                // The transport failed or was interrupted. Discard the session
                // without a second blocking round trip for DONE.
                std::mem::forget(idle);
                Err(DISCONNECTED.into())
            }
        }
    }

    pub fn uids(&mut self, from: u32, through: u32) -> Result<Vec<u32>, String> {
        // Never send a reversed interval or '*': IMAP would include older mail.
        let range = from.max(1)..=through.min(self.next_uid - 1);
        if range.is_empty() {
            return Ok(Vec::new());
        }
        let mut result: Vec<_> = self
            .client
            .uid_search(format!("UID {}:{}", range.start(), range.end()))
            .map_err(|_| "查询 IMAP 邮件 UID 失败，请稍后重试。")?
            .into_iter()
            .filter(|uid| range.contains(uid))
            .collect();
        result.sort_unstable();
        Ok(result)
    }

    /// Only the caller decides which headers match active aliases. For unmatched
    /// mail, return metadata alone. None is reserved for a confirmed expunge.
    pub fn fetch_matching(
        &mut self,
        uid: u32,
        wants_body: impl FnOnce(&Fetched) -> bool,
        consume: impl FnOnce(&[u8]) -> Result<(), String>,
    ) -> Result<Option<Fetched>, String> {
        if uid == 0 || uid >= self.next_uid {
            return Err("邮件 UID 超出本次同步范围。".into());
        }
        let query = format!(
            "(UID RFC822.SIZE INTERNALDATE BODY.PEEK[HEADER.FIELDS (FROM SUBJECT DATE {})]<0.{MAX_BYTES}>)",
            mime::RECIPIENT_FIELDS
        );
        let meta = self
            .client
            .uid_fetch(uid.to_string(), query)
            .map_err(|_| READ_ERROR)?;
        // Unsolicited FETCH responses (usually flags) may precede the one we need.
        let Some(row) = meta
            .iter()
            .find(|r| r.uid == Some(uid) && r.header().is_some())
        else {
            return self.confirm_vanished(uid);
        };
        let size = row.size.ok_or(READ_ERROR)?;
        let date = row.internal_date().map(|v| v.timestamp_millis());
        let mut mail = mime::metadata(row.header().ok_or(READ_ERROR)?, date, size);
        drop(meta);
        if !wants_body(&mail) || size as usize > MAX_BYTES {
            return Ok(Some(mail));
        }

        // Fetch one extra byte to detect a lying or approximate RFC822.SIZE.
        let data = self
            .client
            .uid_fetch(
                uid.to_string(),
                format!("(UID BODY.PEEK[]<0.{}>)", MAX_BYTES + 1),
            )
            .map_err(|_| READ_ERROR)?;
        let Some(raw) = data
            .iter()
            .filter(|r| r.uid == Some(uid))
            .find_map(|r| r.body())
        else {
            return self.confirm_vanished(uid);
        };
        if raw.len() > MAX_BYTES {
            mail.size = raw.len() as u64;
            mail.content_state = "TOO_LARGE".into();
        } else if raw.len() < size as usize {
            return Err("IMAP 邮件数据不完整，请稍后重试。".into());
        } else if let Ok(message) = mime::parse(raw) {
            mail.has_attachment = message.attachment_count() > 0;
            // Protect the original while the response is still borrowed, after
            // dropping decoded parts and before acquiring a database lock.
            drop(message);
            mail.size = raw.len() as u64;
            mail.content_state = "COMPLETE".into();
            consume(raw)?;
        }
        Ok(Some(mail))
    }

    fn confirm_vanished(&mut self, uid: u32) -> Result<Option<Fetched>, String> {
        if self.uids(uid, uid)?.is_empty() {
            Ok(None)
        } else {
            Err("IMAP 服务器未完整返回邮件，请稍后重试。".into())
        }
    }
}

// Some servers return a tagged NO for temporary failures during LOGIN. Keep
// those separate so a service outage does not invalidate a working credential.
fn temporary_failure(information: &str) -> bool {
    let code = information
        .split_ascii_whitespace()
        .next()
        .unwrap_or_default();
    ["[UNAVAILABLE]", "[SERVERBUG]", "[INUSE]", "[LIMIT]"]
        .iter()
        .any(|temporary| code.eq_ignore_ascii_case(temporary))
}

impl<S: Read + Write> Drop for Session<S> {
    fn drop(&mut self) {
        if self.logout {
            let _ = self.client.logout();
        }
    }
}

pub(crate) trait Transport: Read + Write {
    fn timeout(&self, duration: Duration) -> io::Result<()>;
}

impl Transport for TlsStream<TcpStream> {
    fn timeout(&self, duration: Duration) -> io::Result<()> {
        self.get_ref().set_read_timeout(Some(duration))
    }
}

impl Transport for TlsStream<crate::wait::Socket> {
    fn timeout(&self, duration: Duration) -> io::Result<()> {
        self.get_ref().set_timeout(duration);
        Ok(())
    }
}

impl<S: Transport> SetReadTimeout for Bounded<S> {
    fn set_read_timeout(&mut self, timeout: Option<Duration>) -> ::imap::Result<()> {
        self.0.get_ref().timeout(timeout.unwrap_or(IO_TIMEOUT))?;
        // The client sets the IDLE timeout only after the server's '+'.
        // Advertising the capability alone does not mean it was accepted.
        if timeout.is_some() {
            if let Some(ready) = self.1.take() {
                ready()?;
            }
        }
        Ok(())
    }
}

// The IMAP client buffers each entire response. Bound it even if the server
// ignores partial FETCH limits, with a little room for IMAP framing and flags.
struct Bounded<S>(io::Take<S>, Option<OnIdle>);

impl<S: Read> Read for Bounded<S> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.0.read(buf)
    }
}

impl<S: Write> Write for Bounded<S> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.set_limit((MAX_BYTES + 64 * 1024) as u64);
        self.0.get_mut().write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.0.get_mut().flush()
    }
}

// IMAP4rev1 modified UTF-7 (RFC 3501 §5.1.3). Only folder names are encoded.
fn mailbox_name(folder: &str) -> String {
    let mut encoded = String::new();
    let mut chars = folder.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '&' => encoded.push_str("&-"),
            ' '..='~' => encoded.push(ch),
            _ => {
                let mut run = String::from(ch);
                while let Some(next) = chars.next_if(|c| !c.is_ascii()) {
                    run.push(next);
                }
                let bytes: Vec<_> = run.encode_utf16().flat_map(u16::to_be_bytes).collect();
                encoded.push('&');
                encoded.push_str(&STANDARD_NO_PAD.encode(bytes).replace('/', ","));
                encoded.push('-');
            }
        }
    }
    encoded
}
