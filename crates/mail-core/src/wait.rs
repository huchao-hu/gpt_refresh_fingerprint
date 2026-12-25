//! One click, one deadline. Neither a mode change nor a late connection gets a new minute.
use crate::now;
use mio::{net::TcpStream, Events, Interest, Poll, Token, Waker};
use serde::{Deserialize, Serialize};
use std::{
    cell::Cell,
    io::{self, Read, Write},
    net::SocketAddr,
    sync::{Arc, Condvar, Mutex},
    time::{Duration, Instant},
};

#[cfg(not(windows))]
use std::net::ToSocketAddrs;

const LIMIT_MS: i64 = 60_000;
const STEP_MS: u64 = 5_000;
const ARRIVAL_GRACE_MS: i64 = 5_000;
const QQ_LOOKBACK_MS: i64 = 60_000;

#[derive(Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum Mode {
    Connecting,
    Push,
    Poll,
}

#[derive(Serialize, Deserialize)]
pub struct Status {
    pub deadline: i64,
    pub mode: Mode,
    pub matched: u32,
}

#[derive(Clone, Copy)]
struct Deadline {
    wall: i64,
    end: Option<Instant>,
}

impl Deadline {
    fn left(self) -> Duration {
        // Count time spent suspended too, without allowing a backward clock step to extend a wait.
        let Some(end) = self.end else {
            return Duration::MAX;
        };
        end.saturating_duration_since(Instant::now())
            .min(Duration::from_millis(
                self.wall.saturating_sub(now()).max(0) as u64,
            ))
    }
}

#[derive(Default)]
struct State {
    closed: bool,
    // 主连接与 QQ 补收各占一个唤醒器，短连接重建不会覆盖 IDLE 的停止信号。
    interrupt: [Option<Waker>; 2],
}

#[derive(Default)]
struct Signal {
    state: Mutex<State>,
    wake: Condvar,
}

impl Signal {
    fn sleep_until(&self, deadline: Deadline, margin: Duration) -> bool {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        while !state.closed {
            let delay = deadline.left().saturating_sub(margin);
            if delay.is_zero() {
                return !deadline.left().is_zero();
            }
            state = self
                .wake
                .wait_timeout(state, delay)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
        false
    }
}

pub struct Window {
    alias: String,
    deadline: Deadline,
    signal: Arc<Signal>,
    slot: usize,
}

impl Window {
    pub fn new(alias: &str, started_at: i64) -> Self {
        let t = now();
        let wall = started_at.clamp(0, t) + LIMIT_MS;
        Self {
            alias: alias.to_owned(),
            deadline: Deadline {
                wall,
                end: Some(Instant::now() + Duration::from_millis((wall - t).max(0) as u64)),
            },
            signal: Arc::default(),
            slot: 0,
        }
    }

    // 普通收件复用可中断的 DNS、连接和读写。只保留单次操作超时，不受等待的 60 秒总时限影响。
    pub fn manual() -> Self {
        Self {
            alias: String::new(),
            deadline: Deadline {
                wall: i64::MAX,
                end: None,
            },
            signal: Arc::default(),
            slot: 0,
        }
    }

    pub fn companion(&self) -> Self {
        Self {
            alias: self.alias.clone(),
            deadline: self.deadline,
            signal: Arc::clone(&self.signal),
            slot: 1,
        }
    }

    pub fn closed(&self) -> bool {
        self.signal
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .closed
    }

    pub fn at_second(&self, second: u64) -> bool {
        self.signal
            .sleep_until(self.deadline, Duration::from_secs(60 - second))
    }

    pub fn matches_qq(&self, alias: &str, received: i64) -> bool {
        self.alias == alias
            && received >= self.deadline.wall - LIMIT_MS - QQ_LOOKBACK_MS
            && received < self.deadline.wall
            && received <= now() + ARRIVAL_GRACE_MS
    }

    pub fn status(&self) -> Status {
        Status {
            deadline: self.deadline.wall,
            mode: Mode::Connecting,
            matched: 0,
        }
    }

    pub fn remaining(&self) -> Duration {
        self.deadline.left()
    }

    pub fn matches(&self, alias: &str, internal_date: Option<i64>) -> bool {
        let arrival = internal_date.unwrap_or_else(now);
        self.alias == alias
            && arrival >= self.deadline.wall - LIMIT_MS - ARRIVAL_GRACE_MS
            && arrival < self.deadline.wall
    }

    // Round down to the next smaller multiple. At 38s remaining sleep to 35s,
    // at exactly 35s sleep to 30s. A slow operation never incurs catch-up calls.
    fn next_margin(left: Duration) -> Duration {
        let ms = left.saturating_sub(Duration::from_nanos(1)).as_millis() as u64;
        Duration::from_millis(ms / STEP_MS * STEP_MS)
    }

    pub fn next_check(&self) -> bool {
        self.signal
            .sleep_until(self.deadline, Self::next_margin(self.remaining()))
    }

    pub fn close(&self) {
        let mut state = self.signal.state.lock().unwrap_or_else(|e| e.into_inner());
        state.closed = true;
        for waker in state.interrupt.iter().flatten() {
            let _ = waker.wake();
        }
        self.signal.wake.notify_all();
    }

    fn resolve(&self, host: String, port: u16, limit: Instant) -> Result<Vec<SocketAddr>, String> {
        #[cfg(windows)]
        {
            resolve_windows(self, &host, port, limit)
        }
        #[cfg(not(windows))]
        {
            let left = self
                .remaining()
                .min(limit.saturating_duration_since(Instant::now()));
            if left.is_zero()
                || self
                    .signal
                    .state
                    .lock()
                    .map_err(|_| "无法解析邮箱地址")?
                    .closed
            {
                return Err("解析 IMAP 服务器地址超时。".into());
            }
            (host.as_str(), port)
                .to_socket_addrs()
                .map(|v| v.collect())
                .map_err(|_| "无法解析 IMAP 服务器地址，请检查网络设置。".into())
        }
    }

    pub fn connect(
        &self,
        host: String,
        port: u16,
        timeout: Duration,
        io_timeout: Duration,
    ) -> Result<Socket, String> {
        let limit = Instant::now() + timeout.min(self.remaining());
        for endpoint in self.resolve(host, port, limit)? {
            let left = limit.saturating_duration_since(Instant::now());
            if left.is_zero() || self.signal.state.lock().map_err(|_| "等待已结束")?.closed {
                break;
            }
            if let Ok(socket) =
                Socket::open(self, endpoint, left.min(Duration::from_secs(5)), io_timeout)
            {
                return Ok(socket);
            }
        }
        Err("连接 IMAP 服务器失败或超时，请检查网络设置。".into())
    }
}

#[cfg(windows)]
fn resolve_windows(
    window: &Window,
    host: &str,
    port: u16,
    limit: Instant,
) -> Result<Vec<SocketAddr>, String> {
    use std::{mem, ptr};
    use windows_sys::Win32::{
        Foundation::{CloseHandle, FALSE, HANDLE, TRUE, WAIT_OBJECT_0, WAIT_TIMEOUT},
        Networking::WinSock::{
            FreeAddrInfoExW, GetAddrInfoExCancel, GetAddrInfoExOverlappedResult, GetAddrInfoExW,
            WSAStartup, ADDRINFOEXW, AF_UNSPEC, IPPROTO_TCP, NS_ALL, SOCK_STREAM, WSADATA,
            WSA_IO_PENDING,
        },
        System::{
            Threading::{CreateEventW, WaitForSingleObject, INFINITE},
            IO::OVERLAPPED,
        },
    };

    struct Event(HANDLE);
    impl Drop for Event {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    let _ = CloseHandle(self.0);
                }
            }
        }
    }

    let left = window
        .remaining()
        .min(limit.saturating_duration_since(Instant::now()));
    if left.is_zero()
        || window
            .signal
            .state
            .lock()
            .map_err(|_| "无法解析邮箱地址")?
            .closed
    {
        return Err("解析 IMAP 服务器地址超时。".into());
    }

    let host: Vec<u16> = host.encode_utf16().chain(std::iter::once(0)).collect();
    let service: Vec<u16> = port
        .to_string()
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    // Keep one process-lifetime Winsock reference. Per-call cleanup could race
    // with Mio or native-tls sockets that are still using Winsock.
    static WINSOCK: std::sync::OnceLock<Result<(), i32>> = std::sync::OnceLock::new();
    if WINSOCK
        .get_or_init(|| {
            let mut data: WSADATA = unsafe { mem::zeroed() };
            let code = unsafe { WSAStartup(0x0202, &mut data) };
            if code == 0 {
                Ok(())
            } else {
                Err(code)
            }
        })
        .is_err()
    {
        return Err("无法初始化网络地址解析。".into());
    }
    let event = unsafe { CreateEventW(ptr::null(), TRUE, FALSE, ptr::null()) };
    if event.is_null() {
        return Err("无法创建地址解析等待句柄".into());
    }
    let _event = Event(event);
    let mut overlapped: OVERLAPPED = unsafe { mem::zeroed() };
    overlapped.hEvent = event;
    let hints = ADDRINFOEXW {
        ai_flags: 0,
        ai_family: AF_UNSPEC as i32,
        ai_socktype: SOCK_STREAM,
        ai_protocol: IPPROTO_TCP,
        ai_addrlen: 0,
        ai_canonname: ptr::null_mut(),
        ai_addr: ptr::null_mut(),
        ai_blob: ptr::null_mut(),
        ai_bloblen: 0,
        ai_provider: ptr::null_mut(),
        ai_next: ptr::null_mut(),
    };
    let mut result = ptr::null_mut();
    let mut name_handle: HANDLE = ptr::null_mut();
    let status = unsafe {
        GetAddrInfoExW(
            host.as_ptr(),
            service.as_ptr(),
            NS_ALL,
            ptr::null(),
            &hints,
            &mut result,
            ptr::null(),
            &overlapped,
            None,
            &mut name_handle,
        )
    };
    if status != 0 && status != WSA_IO_PENDING {
        return Err("无法解析 IMAP 服务器地址，请检查网络设置。".into());
    }
    if status == WSA_IO_PENDING {
        let mut cancelled = false;
        loop {
            let left = window
                .remaining()
                .min(limit.saturating_duration_since(Instant::now()));
            let closed = window
                .signal
                .state
                .lock()
                .map_err(|_| "无法等待地址解析")?
                .closed;
            if closed || left.is_zero() {
                cancelled = true;
                break;
            }
            let wait_ms = left.as_millis().clamp(1, 50) as u32;
            let wait = unsafe { WaitForSingleObject(event, wait_ms) };
            if wait == WAIT_OBJECT_0 {
                break;
            }
            if wait != WAIT_TIMEOUT {
                cancelled = true;
                break;
            }
        }
        if cancelled {
            if !name_handle.is_null() {
                unsafe {
                    let _ = GetAddrInfoExCancel(&name_handle);
                }
            }
            // Reap the provider completion before releasing the OVERLAPPED and
            // result storage. This keeps a cancelled DNS request from surviving
            // the wait window or touching freed stack data.
            unsafe {
                let _ = WaitForSingleObject(event, INFINITE);
            }
            if !result.is_null() {
                unsafe { FreeAddrInfoExW(result) };
            }
            return Err("解析 IMAP 服务器地址超时。".into());
        }
        let status = unsafe { GetAddrInfoExOverlappedResult(&overlapped) };
        if status != 0 {
            if !result.is_null() {
                unsafe { FreeAddrInfoExW(result) };
            }
            return Err("无法解析 IMAP 服务器地址，请检查网络设置。".into());
        }
    }

    let addresses = unsafe { collect_windows_addresses(result) };
    if !result.is_null() {
        unsafe { FreeAddrInfoExW(result) };
    }
    addresses
}

#[cfg(windows)]
unsafe fn collect_windows_addresses(
    mut current: *mut windows_sys::Win32::Networking::WinSock::ADDRINFOEXW,
) -> Result<Vec<SocketAddr>, String> {
    use std::mem;
    use windows_sys::Win32::Networking::WinSock::{AF_INET, AF_INET6, SOCKADDR_IN, SOCKADDR_IN6};

    let mut addresses = Vec::new();
    while !current.is_null() {
        let info = &*current;
        if !info.ai_addr.is_null() {
            let address = if info.ai_family == AF_INET as i32
                && info.ai_addrlen >= mem::size_of::<SOCKADDR_IN>()
            {
                let address = &*(info.ai_addr as *const SOCKADDR_IN);
                let octets = address.sin_addr.S_un.S_un_b;
                let ip =
                    std::net::Ipv4Addr::new(octets.s_b1, octets.s_b2, octets.s_b3, octets.s_b4);
                SocketAddr::V4(std::net::SocketAddrV4::new(
                    ip,
                    u16::from_be(address.sin_port),
                ))
            } else if info.ai_family == AF_INET6 as i32
                && info.ai_addrlen >= mem::size_of::<SOCKADDR_IN6>()
            {
                let address = &*(info.ai_addr as *const SOCKADDR_IN6);
                let bytes = address.sin6_addr.u.Byte;
                let ip = std::net::Ipv6Addr::from(bytes);
                SocketAddr::V6(std::net::SocketAddrV6::new(
                    ip,
                    u16::from_be(address.sin6_port),
                    address.sin6_flowinfo,
                    address.Anonymous.sin6_scope_id,
                ))
            } else {
                return Err("无法解析 IMAP 服务器地址，请检查网络设置。".into());
            };
            addresses.push(address);
        }
        current = info.ai_next;
    }
    if addresses.is_empty() {
        return Err("无法解析 IMAP 服务器地址，请检查网络设置。".into());
    }
    Ok(addresses)
}

// On Windows shutting down a duplicate handle need not interrupt a pending
// recv. Wait on the socket and a stop event together, including during TLS and
// IDLE. No periodic socket probes or second long-lived worker are needed.
pub(crate) struct Socket {
    stream: TcpStream,
    poll: Poll,
    interest: Interest,
    events: Events,
    #[cfg(test)]
    polls: usize,
    deadline: Deadline,
    signal: Arc<Signal>,
    read_timeout: Cell<Duration>,
    write_timeout: Duration,
}

impl Socket {
    fn open(
        window: &Window,
        addr: SocketAddr,
        timeout: Duration,
        io_timeout: Duration,
    ) -> io::Result<Self> {
        let start = Instant::now();
        let poll = Poll::new()?;
        {
            let mut state = window
                .signal
                .state
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if state.closed {
                return Err(io::ErrorKind::ConnectionAborted.into());
            }
            state.interrupt[window.slot] = Some(Waker::new(poll.registry(), Token(1))?);
        }
        let mut stream = TcpStream::connect(addr)?;
        poll.registry()
            .register(&mut stream, Token(0), Interest::WRITABLE)?;
        let mut socket = Self {
            stream,
            poll,
            interest: Interest::WRITABLE,
            events: Events::with_capacity(4),
            #[cfg(test)]
            polls: 0,
            deadline: window.deadline,
            signal: Arc::clone(&window.signal),
            read_timeout: Cell::new(io_timeout),
            write_timeout: io_timeout,
        };
        socket.wait_connected(start, timeout)?;
        Ok(socket)
    }

    // On Windows peer_addr can already succeed during a pending connect.
    // Wait for the socket's completion event before allowing the TLS write.
    fn wait_connected(&mut self, start: Instant, timeout: Duration) -> io::Result<()> {
        loop {
            let left = self.time_left(start, timeout)?;
            match self.poll.poll(&mut self.events, Some(left)) {
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                result => result?,
            }
            // A stop event may arrive together with the connection event.
            self.time_left(start, timeout)?;
            let Some(event) = self.events.iter().find(|e| e.token() == Token(0)) else {
                continue;
            };
            if let Some(err) = self.stream.take_error()? {
                return Err(err);
            }
            if event.is_error() || event.is_write_closed() {
                return Err(io::ErrorKind::ConnectionAborted.into());
            }
            if !event.is_writable() {
                continue;
            }
            match self.stream.peer_addr() {
                Ok(_) => return Ok(()),
                Err(e) if e.kind() == io::ErrorKind::NotConnected => {}
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                Err(e) => return Err(e),
            }
            // Unlike read/write, peer_addr doesn't re-arm Mio on Windows.
            self.poll
                .registry()
                .reregister(&mut self.stream, Token(0), Interest::WRITABLE)?;
        }
    }

    fn time_left(&self, start: Instant, timeout: Duration) -> io::Result<Duration> {
        if self
            .signal
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .closed
        {
            return Err(io::ErrorKind::ConnectionAborted.into());
        }
        let left = self
            .deadline
            .left()
            .min(timeout.saturating_sub(start.elapsed()));
        if left.is_zero() {
            return Err(io::ErrorKind::TimedOut.into());
        }
        Ok(left)
    }

    pub fn set_timeout(&self, duration: Duration) {
        self.read_timeout.set(duration);
    }
    fn perform<T>(
        &mut self,
        timeout: Duration,
        interest: Interest,
        mut op: impl FnMut(&mut TcpStream) -> io::Result<T>,
    ) -> io::Result<T> {
        let start = Instant::now();
        loop {
            let left = self.time_left(start, timeout)?;
            match op(&mut self.stream) {
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                result => return result,
            }
            // On Windows a WouldBlock re-arms all registered events. Subscribing
            // to writable while waiting for input would spin on a quiet socket.
            if self.interest != interest {
                self.poll
                    .registry()
                    .reregister(&mut self.stream, Token(0), interest)?;
                self.interest = interest;
            }
            #[cfg(test)]
            {
                self.polls += 1;
            }
            match self.poll.poll(&mut self.events, Some(left)) {
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                result => result?,
            }
        }
    }
}
impl Read for Socket {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.perform(self.read_timeout.get(), Interest::READABLE, |s| s.read(buf))
    }
}
impl Write for Socket {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.perform(self.write_timeout, Interest::WRITABLE, |s| s.write(buf))
    }
    fn flush(&mut self) -> io::Result<()> {
        self.stream.flush()
    }
}

impl Drop for Window {
    fn drop(&mut self) {
        self.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{io::Read, net::TcpListener};

    #[test]
    fn wait_connect_observes_writable_before_first_write() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let window = Window::new("A", now());
        let timeout = Duration::from_secs(2);
        let mut socket =
            Socket::open(&window, listener.local_addr().unwrap(), timeout, timeout).unwrap();
        // Even a fast loopback connect must pass the same readiness barrier as TLS.
        assert!(socket
            .events
            .iter()
            .any(|e| e.token() == Token(0) && e.is_writable()));
        socket.write_all(b"hello").unwrap();
        let (mut peer, _) = listener.accept().unwrap();
        peer.set_read_timeout(Some(timeout)).unwrap();
        let mut bytes = [0; 5];
        peer.read_exact(&mut bytes).unwrap();
        assert_eq!(&bytes, b"hello");
    }

    #[test]
    fn wait_connect_rejects_a_refused_connection_before_tls() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        drop(listener);
        let window = Window::new("A", now());
        let timeout = Duration::from_secs(5);
        let error = Socket::open(&window, addr, timeout, timeout)
            .err()
            .expect("refused TCP connection must not reach TLS");
        assert!(
            matches!(
                error.kind(),
                io::ErrorKind::ConnectionRefused
                    | io::ErrorKind::ConnectionAborted
                    | io::ErrorKind::ConnectionReset
            ),
            "{error}"
        );
    }

    #[test]
    fn qq_receipt_and_companion_obey_one_window() {
        let start = now();
        let parent = Window::new("A", start);
        let other = parent.companion();
        assert_eq!(parent.status().deadline, other.status().deadline);
        assert!(parent.matches_qq("A", start - 48_000));
        assert!(!parent.matches_qq("A", start - 60_001));
        assert!(!parent.matches_qq("B", start));
        assert!(!parent.matches_qq("A", start + 60_000));
        assert!(!parent.matches("A", Some(start - 6_000)));
        parent.close();
        assert!(other.closed());
        assert!(parent.companion().closed());
        assert!(!other.at_second(1));
    }

    #[test]
    fn wait_arrival_grace_is_inclusive_and_grid_never_extends() {
        let start = now();
        let window = Window::new("A", start);
        assert!(window.matches("A", Some(start - 5000)));
        assert!(window.matches("A", None));
        assert!(!window.matches("A", Some(start - 5001)));
        assert!(!window.matches("B", Some(start)));
        assert!(!window.matches("A", Some(start + 60_000)));
        for (left, expected) in [(60, 55), (38, 35), (35, 30), (5, 0), (1, 0), (0, 0)] {
            assert_eq!(
                Window::next_margin(Duration::from_secs(left)).as_secs(),
                expected
            );
        }
        assert!(!Window::new("A", start - 60_000).next_check());
    }

    #[test]
    fn cancellation_wakes_idle_and_reconnected_pop_socket_together() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let wait = Window::new("A", now());
        let pop = wait.companion();
        let connect = |w: &Window| {
            let socket = w
                .connect(
                    "127.0.0.1".into(),
                    port,
                    Duration::from_secs(2),
                    Duration::from_secs(8),
                )
                .unwrap();
            let (peer, _) = listener.accept().unwrap();
            (socket, peer)
        };
        let (mut main, _main_peer) = connect(&wait);
        drop(connect(&pop));
        let (mut second, _second_peer) = connect(&pop);
        let start = Instant::now();
        std::thread::scope(|scope| {
            for stream in [&mut main, &mut second] {
                scope.spawn(move || {
                    assert_eq!(
                        stream.read(&mut [0]).unwrap_err().kind(),
                        io::ErrorKind::ConnectionAborted
                    );
                    assert!(stream.polls < 16);
                });
            }
            std::thread::sleep(Duration::from_millis(50));
            wait.close();
        });
        assert!(start.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn wait_stop_and_expiry_break_a_blocking_socket() {
        for cancel in [true, false] {
            let server = TcpListener::bind("127.0.0.1:0").unwrap();
            let address = server.local_addr().unwrap();
            let w = Arc::new(Window::new("A", now() - if cancel { 0 } else { 59_500 }));
            let mut s = w
                .connect(
                    "127.0.0.1".into(),
                    address.port(),
                    Duration::from_secs(2),
                    Duration::from_secs(4),
                )
                .unwrap();
            let _peer = server.accept().unwrap();

            if cancel {
                let w = Arc::clone(&w);
                std::thread::spawn(move || {
                    std::thread::sleep(Duration::from_millis(60));
                    w.close()
                });
            }
            let start = Instant::now();
            assert_eq!(
                s.read(&mut [0]).unwrap_err().kind(),
                if cancel {
                    io::ErrorKind::ConnectionAborted
                } else {
                    io::ErrorKind::TimedOut
                }
            );
            assert!(start.elapsed() < Duration::from_secs(2));
            assert!(s.polls < 16, "idle socket spun {} times", s.polls);
            assert!(cancel || w.remaining().is_zero());
        }
    }

    #[cfg(windows)]
    #[test]
    fn windows_dns_resolver_returns_numeric_endpoint_without_worker_thread() {
        let window = Window::new("A", now());
        let endpoints = window
            .resolve(
                "127.0.0.1".into(),
                993,
                Instant::now() + Duration::from_secs(2),
            )
            .unwrap();
        assert!(endpoints
            .iter()
            .any(|endpoint| endpoint.ip().is_loopback() && endpoint.port() == 993));
    }

    #[cfg(windows)]
    #[test]
    fn windows_dns_resolver_resolves_a_hostname() {
        let window = Window::new("A", now());
        let endpoints = window
            .resolve(
                "localhost".into(),
                993,
                Instant::now() + Duration::from_secs(2),
            )
            .unwrap();
        assert!(!endpoints.is_empty());
        assert!(endpoints.iter().all(|endpoint| endpoint.port() == 993));
    }
}
