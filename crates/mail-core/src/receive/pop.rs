//! QQ 短连接。命令只允许查询、读取与复位，返回错误不携带服务器原文或凭据。
use crate::{imap, wait::Window};
use sha2::{Digest, Sha256};
use std::{
    io::{self, BufRead, BufReader, Read, Write},
    time::Duration,
};
use zeroize::Zeroizing;

const HOST: &str = "pop.qq.com";
const INVALID: io::ErrorKind = io::ErrorKind::InvalidData;

pub(super) type Key = [u8; 32];
fn digest(data: &[u8]) -> Key {
    Sha256::digest(data).into()
}

// 跨协议比对整个原件（含 Message-ID、所有正文、附件及投递头）。QQ 的 POP3
// 可能追加行尾，仅忽略末尾换行，既不靠主题猜测，也不对二进制正文做有损转码。
pub(super) fn fingerprint(raw: &[u8]) -> Key {
    let end = raw
        .iter()
        .rposition(|b| !matches!(b, b'\n' | b'\r'))
        .map_or(0, |i| i + 1);
    digest(&raw[..end])
}

pub(super) struct Client<S>(BufReader<S>);

pub(super) fn connect(
    window: &Window,
    login: &str,
    token: &str,
) -> io::Result<Client<impl Read + Write>> {
    let timeout = Duration::from_secs(4);
    let socket = window
        .connect(HOST.into(), 995, timeout, timeout)
        .map_err(|_| io::ErrorKind::NotConnected)?;
    let tls = imap::secure_socket(socket, HOST).map_err(|_| io::ErrorKind::ConnectionAborted)?;
    Client::login(tls, login, token)
}

impl<S: Read + Write> Client<S> {
    pub(super) fn login(stream: S, login: &str, token: &str) -> io::Result<Self> {
        if login.chars().chain(token.chars()).any(char::is_control) {
            return Err(INVALID.into());
        }
        let mut client = Self(BufReader::new(stream));
        client.response()?;
        client.command(&format!("USER {login}"))?;
        client.command(&Zeroizing::new(format!("PASS {token}")))?;
        Ok(client)
    }

    fn response(&mut self) -> io::Result<String> {
        let mut line = String::new();
        (&mut self.0).take(8192).read_line(&mut line)?;
        if !line.ends_with("\r\n") {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        match line.split_ascii_whitespace().next() {
            Some("+OK") => Ok(line),
            Some("-ERR") => Err(io::ErrorKind::PermissionDenied.into()),
            _ => Err(INVALID.into()),
        }
    }

    fn command(&mut self, command: &str) -> io::Result<String> {
        let stream = self.0.get_mut();
        // 避免把短指令和结束符拆成两条 TLS 记录。
        let line = Zeroizing::new(format!("{command}\r\n"));
        stream.write_all(line.as_bytes())?;
        stream.flush()?;
        self.response()
    }

    pub(super) fn count(&mut self) -> io::Result<u32> {
        self.command("STAT")?
            .split_ascii_whitespace()
            .nth(1)
            .and_then(|s| s.parse().ok())
            .ok_or(INVALID.into())
    }

    fn value(line: &str, number: u32) -> io::Result<&str> {
        let mut fields = line.split_ascii_whitespace().skip(1);
        if fields.next().and_then(|s| s.parse().ok()) != Some(number) {
            return Err(INVALID.into());
        }
        fields.next().ok_or(INVALID.into())
    }
    pub(super) fn uidl(&mut self, number: u32) -> io::Result<Key> {
        let line = self.command(&format!("UIDL {number}"))?;
        let id = Self::value(&line, number)?;
        if id.len() > 70 || !id.bytes().all(|b| b.is_ascii_graphic()) {
            return Err(INVALID.into());
        }
        Ok(digest(id.as_bytes()))
    }

    fn multiline(&mut self, limit: usize) -> io::Result<Zeroizing<Vec<u8>>> {
        let mut raw = Zeroizing::new(Vec::new());
        loop {
            let offset = raw.len();
            (&mut self.0)
                .take((limit - offset + 3) as u64)
                .read_until(b'\n', &mut raw)?;
            let line = &raw[offset..];
            if !line.ends_with(b"\r\n") {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            if line == b".\r\n" {
                raw.truncate(offset);
                return Ok(raw);
            }
            if line.starts_with(b"..") {
                raw.remove(offset);
            }
            if raw.len() > limit {
                return Err(INVALID.into());
            }
        }
    }

    pub(super) fn header(&mut self, number: u32) -> io::Result<Zeroizing<Vec<u8>>> {
        self.command(&format!("TOP {number} 0"))?;
        self.multiline(256 * 1024)
    }
    pub(super) fn message(&mut self, number: u32) -> io::Result<Option<Zeroizing<Vec<u8>>>> {
        let line = self.command(&format!("LIST {number}"))?;
        let size = Self::value(&line, number)?
            .parse::<usize>()
            .map_err(|_| INVALID)?;
        if size > imap::MAX_BYTES {
            return Ok(None);
        }
        self.command(&format!("RETR {number}"))?;
        let raw = self.multiline(imap::MAX_BYTES)?;
        self.command("RSET")?;
        if raw.len() < size {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        Ok(Some(raw))
    }

    pub(super) fn quit(&mut self) {
        let stream = self.0.get_mut();
        let _ = stream.write_all(b"QUIT\r\n").and_then(|_| stream.flush());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    struct Script(Cursor<Vec<u8>>, Vec<u8>);
    impl Read for Script {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.0.read(buf)
        }
    }
    impl Write for Script {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.1.write(buf)
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }
    fn start(replies: &str) -> Client<Script> {
        let input = format!("+OK hello\r\n+OK\r\n+OK\r\n{replies}");
        Client::login(
            Script(Cursor::new(input.into_bytes()), Vec::new()),
            "test",
            "dummy",
        )
        .unwrap()
    }

    #[test]
    fn pop_read_only_and_dot_transparency() {
        let mut c = start(concat!(
            "+OK 570000 900000\r\n+OK 570000 ID#123\r\n+OK\r\nTo: a@b.org\r\n\r\n.\r\n",
            "+OK 570000 24\r\n+OK\r\nTo: a@b.org\r\n\r\n..test123\r\n.\r\n+OK reset\r\n"
        ));
        assert_eq!(c.count().unwrap(), 570000);
        assert_eq!(c.uidl(570000).unwrap(), digest(b"ID#123"));
        assert_eq!(c.header(570000).unwrap().as_slice(), b"To: a@b.org\r\n\r\n");
        assert_eq!(
            c.message(570000).unwrap().unwrap().as_slice(),
            b"To: a@b.org\r\n\r\n.test123\r\n"
        );
        c.quit();
        let sent = String::from_utf8(c.0.into_inner().1).unwrap();
        assert_eq!(sent,"USER test\r\nPASS dummy\r\nSTAT\r\nUIDL 570000\r\nTOP 570000 0\r\nLIST 570000\r\nRETR 570000\r\nRSET\r\nQUIT\r\n");
    }
    #[test]
    fn pop_rejects_incomplete_replies_wrong_id_and_oversized_mail() {
        assert!(start("+OK 6 other\r\n").uidl(7).is_err());
        assert!(start("+OK 1 30\r\n+OK\r\ntruncated\r\n")
            .message(1)
            .is_err());
        assert!(start("+OK 1 30\r\n+OK\r\npartial\r\n.\r\n")
            .message(1)
            .is_err());
        assert!(start("+OK\r\nnot finished").header(1).is_err());
        assert!(start("-ERR secret text\r\n").count().is_err());
        let mut c = start("+OK 1 999999999\r\n");
        assert!(c.message(1).unwrap().is_none());
        assert!(!String::from_utf8(c.0.into_inner().1)
            .unwrap()
            .contains("RETR"));
    }
}
