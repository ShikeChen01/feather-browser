//! Native Linux and macOS WebSocket (RFC 6455) backend.
//!
//! Plain `ws://` connections run directly over `std::net::TcpStream`; encrypted
//! `wss://` connections run over `libcurl`'s `CURLOPT_CONNECT_ONLY` transport so
//! TLS, the OS certificate store, and proxy tunnels come from the system without
//! extra Cargo dependencies.
//!
//! Blocking receives multiplex the socket FD and a non-blocking self-pipe with
//! `poll(2)`, so [`UnixWebSocket::abort`] unblocks `receive` immediately from
//! any thread while [`UnixWebSocket::send_text`]/[`UnixWebSocket::send_binary`]
//! run concurrently.

use std::collections::VecDeque;
use std::ffi::{c_int, c_void};
use std::fs::File;
use std::io::{self, Read};
use std::net::{Shutdown, TcpStream, ToSocketAddrs};
use std::os::fd::AsRawFd;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use crate::unix_http::{CurlConnectOnly, CurlIoError};
use crate::websocket::{MAX_MESSAGE, Message, WebSocketError};

const WS_GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";
const MAX_HANDSHAKE_HEADERS: usize = 64 * 1024;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);

// ----- POSIX FFI -----

#[cfg(target_os = "macos")]
type NfdsT = std::ffi::c_uint;
#[cfg(not(target_os = "macos"))]
type NfdsT = std::ffi::c_ulong;

const POLLIN: i16 = 0x0001;
const POLLOUT: i16 = 0x0004;
const POLLERR: i16 = 0x0008;
const POLLHUP: i16 = 0x0010;
const POLLNVAL: i16 = 0x0020;

const F_SETFD: c_int = 2;
const FD_CLOEXEC: c_int = 1;
const F_GETFL: c_int = 3;
const F_SETFL: c_int = 4;

#[cfg(target_os = "macos")]
const O_NONBLOCK: c_int = 0x0004;
#[cfg(not(target_os = "macos"))]
const O_NONBLOCK: c_int = 0o4000;

#[cfg(target_os = "macos")]
const ERRNO_ECONNABORTED: u32 = 53;
#[cfg(not(target_os = "macos"))]
const ERRNO_ECONNABORTED: u32 = 103;

#[cfg(target_os = "linux")]
const MSG_NOSIGNAL: c_int = 0x4000;

#[repr(C)]
#[derive(Clone, Copy)]
struct PollFd {
    fd: c_int,
    events: i16,
    revents: i16,
}

unsafe extern "C" {
    fn poll(fds: *mut PollFd, nfds: NfdsT, timeout: c_int) -> c_int;
    fn pipe(fds: *mut c_int) -> c_int;
    fn fcntl(fd: c_int, cmd: c_int, ...) -> c_int;
    fn read(fd: c_int, buf: *mut c_void, count: usize) -> isize;
    fn write(fd: c_int, buf: *const c_void, count: usize) -> isize;
    #[cfg(target_os = "linux")]
    fn send(fd: c_int, buf: *const c_void, len: usize, flags: c_int) -> isize;
    fn close(fd: c_int) -> c_int;
    #[cfg(target_os = "linux")]
    fn getrandom(buf: *mut c_void, buflen: usize, flags: std::ffi::c_uint) -> isize;
    #[cfg(target_os = "macos")]
    fn getentropy(buf: *mut c_void, buflen: usize) -> c_int;
}

// ----- OS CSPRNG -----

fn fill_random(buf: &mut [u8]) -> Result<(), u32> {
    #[cfg(target_os = "linux")]
    {
        let mut offset = 0;
        let mut fallback = false;
        while offset < buf.len() {
            let rem = buf.len() - offset;
            // SAFETY: `buf[offset..]` is writable for `rem` bytes.
            let n = unsafe { getrandom(buf.as_mut_ptr().add(offset).cast::<c_void>(), rem, 0) };
            if n > 0 {
                offset += n as usize;
            } else {
                let err = io::Error::last_os_error();
                if err.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                fallback = true;
                break;
            }
        }
        if !fallback {
            return Ok(());
        }
    }

    #[cfg(target_os = "macos")]
    {
        let mut ok = true;
        for chunk in buf.chunks_mut(256) {
            // SAFETY: `getentropy` accepts buffers up to 256 bytes; `chunk` is writable.
            if unsafe { getentropy(chunk.as_mut_ptr().cast::<c_void>(), chunk.len()) } != 0 {
                ok = false;
                break;
            }
        }
        if ok {
            return Ok(());
        }
    }

    let mut file = File::open("/dev/urandom").map_err(|e| e.raw_os_error().unwrap_or(1) as u32)?;
    file.read_exact(buf)
        .map_err(|e| e.raw_os_error().unwrap_or(1) as u32)
}

// ----- Inline RFC 3174 SHA-1 (solely for WebSocket Sec-WebSocket-Accept) -----

fn sha1(data: &[u8]) -> [u8; 20] {
    let mut h: [u32; 5] = [
        0x6745_2301,
        0xEFCD_AB89,
        0x98BA_DCFE,
        0x1032_5476,
        0xC3D2_E1F0,
    ];
    let bit_len = (data.len() as u64).wrapping_mul(8);
    let mut msg = Vec::with_capacity(data.len() + 72);
    msg.extend_from_slice(data);
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());

    for block in msg.as_chunks::<64>().0 {
        let mut w = [0u32; 80];
        for (i, word) in block.as_chunks::<4>().0.iter().enumerate() {
            w[i] = u32::from_be_bytes(*word);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let [mut a, mut b, mut c, mut d, mut e] = h;
        for (i, &wi) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | (!b & d), 0x5A82_7999u32),
                20..=39 => (b ^ c ^ d, 0x6ED9_EBA1u32),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1B_BCDC),
                _ => (b ^ c ^ d, 0xCA62_C1D6u32),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(wi);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
    }

    let mut digest = [0u8; 20];
    for (i, word) in h.iter().enumerate() {
        digest[4 * i..4 * i + 4].copy_from_slice(&word.to_be_bytes());
    }
    digest
}

fn base64_encode(data: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for chunk in data.chunks(3) {
        let b0 = u32::from(chunk[0]);
        let b1 = u32::from(*chunk.get(1).unwrap_or(&0));
        let b2 = u32::from(*chunk.get(2).unwrap_or(&0));
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((n >> 6) & 63) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(n & 63) as usize] as char
        } else {
            '='
        });
    }
    out
}

fn compute_accept_key(client_key: &str) -> String {
    let mut input = Vec::with_capacity(client_key.len() + WS_GUID.len());
    input.extend_from_slice(client_key.as_bytes());
    input.extend_from_slice(WS_GUID.as_bytes());
    base64_encode(&sha1(&input))
}

// ----- URL parser -----

#[derive(Debug, PartialEq, Eq)]
struct ParsedWsUrl {
    secure: bool,
    host: String,
    port: u16,
    host_header: String,
    target: String,
    https_url: String,
}

fn parse_ws_url(url: &str) -> Result<ParsedWsUrl, WebSocketError> {
    if url.contains(['\r', '\n', '\0']) || url.bytes().any(|b| b < 0x20 || b == 0x7F) {
        return Err(WebSocketError::InvalidUrl);
    }
    let without_fragment = url.split('#').next().unwrap_or(url);
    let (secure, rest) = if let Some(r) = without_fragment.strip_prefix("wss://") {
        (true, r)
    } else if let Some(r) = without_fragment.strip_prefix("ws://") {
        (false, r)
    } else {
        return Err(WebSocketError::InvalidUrl);
    };
    if rest.is_empty() {
        return Err(WebSocketError::InvalidUrl);
    }

    let (authority, raw_target) = match rest.find(['/', '?']) {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, ""),
    };
    if authority.is_empty() || authority.bytes().any(|b| b.is_ascii_whitespace()) {
        return Err(WebSocketError::InvalidUrl);
    }

    let default_port: u16 = if secure { 443 } else { 80 };
    let (host, port, is_ipv6) = if let Some(after_open) = authority.strip_prefix('[') {
        let (ipv6, tail) = after_open
            .split_once(']')
            .ok_or(WebSocketError::InvalidUrl)?;
        if ipv6.is_empty() {
            return Err(WebSocketError::InvalidUrl);
        }
        let port = if tail.is_empty() {
            default_port
        } else {
            let p = tail.strip_prefix(':').ok_or(WebSocketError::InvalidUrl)?;
            p.parse::<u16>().map_err(|_| WebSocketError::InvalidUrl)?
        };
        (ipv6.to_string(), port, true)
    } else if let Some((h, p)) = authority.rsplit_once(':') {
        if h.is_empty() {
            return Err(WebSocketError::InvalidUrl);
        }
        let port = p.parse::<u16>().map_err(|_| WebSocketError::InvalidUrl)?;
        (h.to_string(), port, false)
    } else {
        (authority.to_string(), default_port, false)
    };

    let host_header = match (is_ipv6, port == default_port) {
        (true, true) => format!("[{host}]"),
        (true, false) => format!("[{host}]:{port}"),
        (false, true) => host.clone(),
        (false, false) => format!("{host}:{port}"),
    };

    let target = if raw_target.is_empty() {
        "/".to_string()
    } else if raw_target.starts_with('?') {
        format!("/{raw_target}")
    } else {
        raw_target.to_string()
    };

    let https_url = format!("{}://{rest}", if secure { "https" } else { "http" });

    Ok(ParsedWsUrl {
        secure,
        host,
        port,
        host_header,
        target,
        https_url,
    })
}

// ----- Self-pipe wakeup for instant abort() -----

struct WakePipe {
    read_fd: c_int,
    write_fd: c_int,
}

impl WakePipe {
    fn new() -> Result<Self, u32> {
        let mut fds = [-1 as c_int; 2];
        // SAFETY: `fds` points to 2 writable `c_int` slots.
        if unsafe { pipe(fds.as_mut_ptr()) } != 0 {
            return Err(io::Error::last_os_error().raw_os_error().unwrap_or(1) as u32);
        }
        for &fd in &fds {
            // SAFETY: `fd` is a valid pipe descriptor; `F_SETFD`/`F_GETFL`/`F_SETFL` match POSIX ABI.
            unsafe {
                let _ = fcntl(fd, F_SETFD, FD_CLOEXEC);
                let flags = fcntl(fd, F_GETFL);
                if flags >= 0 {
                    let _ = fcntl(fd, F_SETFL, flags | O_NONBLOCK);
                }
            }
        }
        Ok(Self {
            read_fd: fds[0],
            write_fd: fds[1],
        })
    }

    fn wake(&self) {
        let byte = [1u8; 1];
        // SAFETY: `write_fd` is a valid non-blocking pipe write end until `Drop`.
        unsafe {
            let _ = write(self.write_fd, byte.as_ptr().cast::<c_void>(), 1);
        }
    }
}

impl Drop for WakePipe {
    fn drop(&mut self) {
        // SAFETY: both descriptors were returned by `pipe` and are closed once here.
        unsafe {
            if self.read_fd >= 0 {
                let _ = close(self.read_fd);
            }
            if self.write_fd >= 0 {
                let _ = close(self.write_fd);
            }
        }
    }
}

// ----- Transport abstraction (ws:// TcpStream + wss:// libcurl CONNECT_ONLY) -----

enum Transport {
    Plain {
        stream: TcpStream,
        fd: c_int,
    },
    Tls {
        conn: Mutex<CurlConnectOnly>,
        fd: c_int,
    },
}

enum RawIoResult {
    Bytes(usize),
    Again,
    Err(u32),
}

impl Transport {
    fn sockfd(&self) -> c_int {
        match self {
            Transport::Plain { fd, .. } | Transport::Tls { fd, .. } => *fd,
        }
    }

    fn try_read(&self, buf: &mut [u8]) -> RawIoResult {
        match self {
            Transport::Plain { fd, .. } => {
                // SAFETY: `fd` is a live non-blocking socket owned by `self.stream`, and
                // `buf` is writable for `buf.len()` bytes.
                let n = unsafe { read(*fd, buf.as_mut_ptr().cast::<c_void>(), buf.len()) };
                if n >= 0 {
                    RawIoResult::Bytes(n as usize)
                } else {
                    let err = io::Error::last_os_error();
                    match err.kind() {
                        io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted => {
                            RawIoResult::Again
                        }
                        _ => RawIoResult::Err(err.raw_os_error().unwrap_or(1) as u32),
                    }
                }
            }
            Transport::Tls { conn, .. } => {
                let mut guard = conn.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                match guard.recv(buf) {
                    Ok(n) => RawIoResult::Bytes(n),
                    Err(CurlIoError::Again) => RawIoResult::Again,
                    Err(CurlIoError::Failed(code)) => RawIoResult::Err(code),
                }
            }
        }
    }

    fn try_write(&self, data: &[u8]) -> RawIoResult {
        match self {
            Transport::Plain { fd, .. } => {
                // SAFETY: `fd` is a live non-blocking socket owned by `self.stream`, and
                // `data` is readable for `data.len()` bytes. On Linux `MSG_NOSIGNAL`
                // prevents SIGPIPE; on macOS `std::net::TcpStream` sets `SO_NOSIGPIPE`.
                #[cfg(target_os = "linux")]
                let n = unsafe {
                    send(
                        *fd,
                        data.as_ptr().cast::<c_void>(),
                        data.len(),
                        MSG_NOSIGNAL,
                    )
                };
                #[cfg(not(target_os = "linux"))]
                let n = unsafe { write(*fd, data.as_ptr().cast::<c_void>(), data.len()) };
                if n >= 0 {
                    RawIoResult::Bytes(n as usize)
                } else {
                    let err = io::Error::last_os_error();
                    match err.kind() {
                        io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted => {
                            RawIoResult::Again
                        }
                        _ => RawIoResult::Err(err.raw_os_error().unwrap_or(1) as u32),
                    }
                }
            }
            Transport::Tls { conn, .. } => {
                let mut guard = conn.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                match guard.send(data) {
                    Ok(n) => RawIoResult::Bytes(n),
                    Err(CurlIoError::Again) => RawIoResult::Again,
                    Err(CurlIoError::Failed(code)) => RawIoResult::Err(code),
                }
            }
        }
    }

    fn shutdown_on_abort(&self) {
        if let Transport::Plain { stream, .. } = self {
            let _ = stream.shutdown(Shutdown::Both);
        }
    }
}

fn connect_tcp(host: &str, port: u16) -> Result<TcpStream, u32> {
    let addrs = (host, port)
        .to_socket_addrs()
        .map_err(|e| e.raw_os_error().unwrap_or(1) as u32)?;
    let mut last_err = 1u32;
    for addr in addrs {
        match TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT) {
            Ok(stream) => {
                let _ = stream.set_nodelay(true);
                stream
                    .set_nonblocking(true)
                    .map_err(|e| e.raw_os_error().unwrap_or(1) as u32)?;
                return Ok(stream);
            }
            Err(err) => {
                last_err = err.raw_os_error().unwrap_or(1) as u32;
            }
        }
    }
    Err(last_err)
}

fn poll_socket_or_wake(
    sock_fd: c_int,
    events: i16,
    wake_read_fd: c_int,
    timeout_ms: c_int,
    aborted: &AtomicBool,
) -> Result<(), u32> {
    loop {
        if aborted.load(Ordering::Acquire) {
            return Err(ERRNO_ECONNABORTED);
        }
        let mut fds = [
            PollFd {
                fd: sock_fd,
                events,
                revents: 0,
            },
            PollFd {
                fd: wake_read_fd,
                events: POLLIN,
                revents: 0,
            },
        ];
        // SAFETY: `fds` is a valid 2-element array of `PollFd` with live descriptors.
        let rc = unsafe { poll(fds.as_mut_ptr(), 2 as NfdsT, timeout_ms) };
        if aborted.load(Ordering::Acquire) {
            return Err(ERRNO_ECONNABORTED);
        }
        if rc > 0 {
            if fds[1].revents != 0 {
                return Err(ERRNO_ECONNABORTED);
            }
            if (fds[0].revents & POLLNVAL) != 0 {
                return Err(ERRNO_ECONNABORTED);
            }
            if (fds[0].revents & (events | POLLERR | POLLHUP)) != 0 {
                return Ok(());
            }
            continue;
        }
        if rc == 0 {
            return Err(110); // ETIMEDOUT
        }
        let err = io::Error::last_os_error();
        if err.kind() == io::ErrorKind::Interrupted {
            continue;
        }
        return Err(err.raw_os_error().unwrap_or(1) as u32);
    }
}

fn write_all_transport(
    transport: &Transport,
    wake: &WakePipe,
    aborted: &AtomicBool,
    mut data: &[u8],
    deadline: Option<Instant>,
) -> Result<(), u32> {
    while !data.is_empty() {
        if aborted.load(Ordering::Acquire) {
            return Err(ERRNO_ECONNABORTED);
        }
        match transport.try_write(data) {
            RawIoResult::Bytes(0) => return Err(32), // EPIPE
            RawIoResult::Bytes(n) => data = &data[n..],
            RawIoResult::Again => {
                let timeout_ms = match deadline {
                    Some(dl) => {
                        let rem = dl.saturating_duration_since(Instant::now());
                        if rem.is_zero() {
                            return Err(110);
                        }
                        rem.as_millis().min(i32::MAX as u128) as c_int
                    }
                    None => -1,
                };
                poll_socket_or_wake(
                    transport.sockfd(),
                    POLLOUT,
                    wake.read_fd,
                    timeout_ms,
                    aborted,
                )?;
            }
            RawIoResult::Err(code) => return Err(code),
        }
    }
    Ok(())
}

fn read_some_transport(
    transport: &Transport,
    wake: &WakePipe,
    aborted: &AtomicBool,
    buf: &mut [u8],
    deadline: Option<Instant>,
) -> Result<usize, u32> {
    loop {
        if aborted.load(Ordering::Acquire) {
            return Err(ERRNO_ECONNABORTED);
        }
        match transport.try_read(buf) {
            RawIoResult::Bytes(n) => return Ok(n),
            RawIoResult::Again => {
                let timeout_ms = match deadline {
                    Some(dl) => {
                        let rem = dl.saturating_duration_since(Instant::now());
                        if rem.is_zero() {
                            return Err(110);
                        }
                        rem.as_millis().min(i32::MAX as u128) as c_int
                    }
                    None => -1,
                };
                poll_socket_or_wake(
                    transport.sockfd(),
                    POLLIN,
                    wake.read_fd,
                    timeout_ms,
                    aborted,
                )?;
            }
            RawIoResult::Err(code) => return Err(code),
        }
    }
}

// ----- Buffered frame reader -----

struct ReadState {
    buf: VecDeque<u8>,
}

impl ReadState {
    fn new(initial: Vec<u8>) -> Self {
        Self {
            buf: VecDeque::from(initial),
        }
    }

    fn read_exact(
        &mut self,
        transport: &Transport,
        wake: &WakePipe,
        aborted: &AtomicBool,
        out: &mut [u8],
    ) -> Result<(), u32> {
        let mut filled = 0;
        while filled < out.len() {
            if !self.buf.is_empty() {
                let (a, b) = self.buf.as_slices();
                let need = out.len() - filled;
                let n1 = a.len().min(need);
                out[filled..filled + n1].copy_from_slice(&a[..n1]);
                filled += n1;
                let rem = out.len() - filled;
                let n2 = if rem > 0 {
                    let take = b.len().min(rem);
                    out[filled..filled + take].copy_from_slice(&b[..take]);
                    filled += take;
                    take
                } else {
                    0
                };
                self.buf.drain(..n1 + n2);
                continue;
            }

            let mut tmp = [0u8; 16 * 1024];
            let n = read_some_transport(transport, wake, aborted, &mut tmp, None)?;
            if n == 0 {
                return Err(104); // ECONNRESET / unexpected EOF
            }
            let need = out.len() - filled;
            let direct = n.min(need);
            out[filled..filled + direct].copy_from_slice(&tmp[..direct]);
            filled += direct;
            if direct < n {
                self.buf.extend(&tmp[direct..n]);
            }
        }
        Ok(())
    }
}

// ----- Public Unix WebSocket implementation -----

pub(crate) struct UnixWebSocket {
    transport: Transport,
    wake: WakePipe,
    read_state: Mutex<ReadState>,
    write_lock: Mutex<()>,
    aborted: AtomicBool,
    close_sent: AtomicBool,
    protocol: String,
}

// SAFETY: `Transport`, `WakePipe`, `Mutex<ReadState>`, `Mutex<()>`, and atomics
// synchronize all socket operations safely across threads.
unsafe impl Send for UnixWebSocket {}
// SAFETY: `receive` serializes behind `read_state`, sends serialize behind `write_lock`,
// `Tls` serializes libcurl calls behind `conn`, and `abort` uses atomics + a non-blocking pipe.
unsafe impl Sync for UnixWebSocket {}

impl UnixWebSocket {
    pub(crate) fn connect(
        url: &str,
        protocols: &[String],
        origin: &str,
        user_agent: &str,
    ) -> Result<Self, WebSocketError> {
        let parsed = parse_ws_url(url)?;
        let wake = WakePipe::new().map_err(|code| WebSocketError::Handshake { status: 0, code })?;

        let transport = if parsed.secure {
            let conn = CurlConnectOnly::connect(&parsed.https_url, user_agent)
                .map_err(|code| WebSocketError::Handshake { status: 0, code })?;
            let fd = conn.sockfd();
            Transport::Tls {
                conn: Mutex::new(conn),
                fd,
            }
        } else {
            let stream = connect_tcp(&parsed.host, parsed.port)
                .map_err(|code| WebSocketError::Handshake { status: 0, code })?;
            let fd = stream.as_raw_fd();
            Transport::Plain { stream, fd }
        };

        let mut key_bytes = [0u8; 16];
        fill_random(&mut key_bytes)
            .map_err(|code| WebSocketError::Handshake { status: 0, code })?;
        let sec_key = base64_encode(&key_bytes);
        let expected_accept = compute_accept_key(&sec_key);

        let offered: Vec<&str> = protocols
            .iter()
            .map(String::as_str)
            .filter(|p| !p.is_empty() && !p.contains(['\r', '\n', ',']))
            .collect();

        let mut req = format!(
            "GET {} HTTP/1.1\r\nHost: {}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {}\r\nSec-WebSocket-Version: 13\r\n",
            parsed.target, parsed.host_header, sec_key
        );
        if !user_agent.is_empty() && !user_agent.contains(['\r', '\n']) {
            req.push_str(&format!("User-Agent: {user_agent}\r\n"));
        }
        if !origin.is_empty() && !origin.contains(['\r', '\n']) {
            req.push_str(&format!("Origin: {origin}\r\n"));
        }
        if !offered.is_empty() {
            req.push_str(&format!(
                "Sec-WebSocket-Protocol: {}\r\n",
                offered.join(", ")
            ));
        }
        req.push_str("\r\n");

        let aborted = AtomicBool::new(false);
        let deadline = Instant::now() + HANDSHAKE_TIMEOUT;
        write_all_transport(&transport, &wake, &aborted, req.as_bytes(), Some(deadline))
            .map_err(|code| WebSocketError::Handshake { status: 0, code })?;

        let mut raw = Vec::new();
        let mut tmp = [0u8; 4096];
        let header_end = loop {
            if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                break pos + 4;
            }
            if raw.len() >= MAX_HANDSHAKE_HEADERS {
                return Err(WebSocketError::Handshake { status: 0, code: 0 });
            }
            let n = read_some_transport(&transport, &wake, &aborted, &mut tmp, Some(deadline))
                .map_err(|code| WebSocketError::Handshake { status: 0, code })?;
            if n == 0 {
                return Err(WebSocketError::Handshake { status: 0, code: 0 });
            }
            raw.extend_from_slice(&tmp[..n]);
        };

        let head = String::from_utf8_lossy(&raw[..header_end]);
        let leftover = raw[header_end..].to_vec();

        let mut lines = head.split("\r\n");
        let status_line = lines.next().unwrap_or("");
        let status: u32 = status_line
            .split_whitespace()
            .nth(1)
            .and_then(|s| s.parse().ok())
            .unwrap_or(0);
        if status != 101 {
            return Err(WebSocketError::Handshake { status, code: 0 });
        }

        let mut upgrade_ok = false;
        let mut connection_ok = false;
        let mut accept_ok = false;
        let mut chosen_protocol = String::new();

        for line in lines {
            let Some((name, value)) = line.split_once(':') else {
                continue;
            };
            let name = name.trim();
            let value = value.trim();
            if name.eq_ignore_ascii_case("upgrade") {
                if value.eq_ignore_ascii_case("websocket") {
                    upgrade_ok = true;
                }
            } else if name.eq_ignore_ascii_case("connection") {
                if value
                    .split(',')
                    .any(|tok| tok.trim().eq_ignore_ascii_case("upgrade"))
                {
                    connection_ok = true;
                }
            } else if name.eq_ignore_ascii_case("sec-websocket-accept") {
                if value == expected_accept {
                    accept_ok = true;
                }
            } else if name.eq_ignore_ascii_case("sec-websocket-protocol")
                && chosen_protocol.is_empty()
            {
                chosen_protocol = value.to_string();
            }
        }

        if !upgrade_ok || !connection_ok || !accept_ok {
            return Err(WebSocketError::Handshake { status, code: 0 });
        }

        Ok(Self {
            transport,
            wake,
            read_state: Mutex::new(ReadState::new(leftover)),
            write_lock: Mutex::new(()),
            aborted,
            close_sent: AtomicBool::new(false),
            protocol: chosen_protocol,
        })
    }

    pub(crate) fn protocol(&self) -> &str {
        &self.protocol
    }

    pub(crate) fn send_text(&self, text: &str) -> bool {
        self.send_frame(0x1, text.as_bytes())
    }

    pub(crate) fn send_binary(&self, bytes: &[u8]) -> bool {
        self.send_frame(0x2, bytes)
    }

    pub(crate) fn close(&self, code: u16, reason: &str) -> bool {
        let reason = if reason.len() > 123 { "" } else { reason };
        let mut payload = Vec::with_capacity(2 + reason.len());
        if code != 0 {
            payload.extend_from_slice(&code.to_be_bytes());
            payload.extend_from_slice(reason.as_bytes());
        }
        self.close_sent.store(true, Ordering::Release);
        self.send_frame(0x8, &payload)
    }

    pub(crate) fn abort(&self) {
        if !self.aborted.swap(true, Ordering::AcqRel) {
            self.wake.wake();
            self.transport.shutdown_on_abort();
        }
    }

    pub(crate) fn receive(&self) -> Result<Message, WebSocketError> {
        let mut reader = self
            .read_state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let mut frag_opcode: Option<u8> = None;
        let mut frag_payload: Vec<u8> = Vec::new();

        loop {
            if self.aborted.load(Ordering::Acquire) {
                return Err(WebSocketError::Connection {
                    code: ERRNO_ECONNABORTED,
                });
            }

            let mut head = [0u8; 2];
            reader
                .read_exact(&self.transport, &self.wake, &self.aborted, &mut head)
                .map_err(|code| WebSocketError::Connection { code })?;

            let fin = (head[0] & 0x80) != 0;
            let rsv = head[0] & 0x70;
            let opcode = head[0] & 0x0F;
            let masked = (head[1] & 0x80) != 0;
            let len7 = head[1] & 0x7F;

            if rsv != 0 || masked {
                return Err(WebSocketError::BadMessage);
            }

            let payload_len: u64 = match len7 {
                0..=125 => u64::from(len7),
                126 => {
                    let mut b = [0u8; 2];
                    reader
                        .read_exact(&self.transport, &self.wake, &self.aborted, &mut b)
                        .map_err(|code| WebSocketError::Connection { code })?;
                    u64::from(u16::from_be_bytes(b))
                }
                _ => {
                    let mut b = [0u8; 8];
                    reader
                        .read_exact(&self.transport, &self.wake, &self.aborted, &mut b)
                        .map_err(|code| WebSocketError::Connection { code })?;
                    let v = u64::from_be_bytes(b);
                    if (v & (1u64 << 63)) != 0 {
                        return Err(WebSocketError::BadMessage);
                    }
                    v
                }
            };

            let is_control = (opcode & 0x08) != 0;
            if is_control && (!fin || payload_len > 125) {
                return Err(WebSocketError::BadMessage);
            }

            let Ok(payload_len_usize) = usize::try_from(payload_len) else {
                return Err(WebSocketError::BadMessage);
            };

            if !is_control
                && (payload_len_usize > MAX_MESSAGE
                    || frag_payload.len() > MAX_MESSAGE - payload_len_usize)
            {
                return Err(WebSocketError::BadMessage);
            }

            let mut frame_data = Vec::new();
            if frame_data.try_reserve_exact(payload_len_usize).is_err() {
                return Err(WebSocketError::BadMessage);
            }
            frame_data.resize(payload_len_usize, 0);
            if payload_len_usize > 0 {
                reader
                    .read_exact(&self.transport, &self.wake, &self.aborted, &mut frame_data)
                    .map_err(|code| WebSocketError::Connection { code })?;
            }

            match opcode {
                // Ping: reply with Pong carrying identical payload and keep reading.
                0x9 => {
                    let _ = self.send_frame(0xA, &frame_data);
                }
                // Pong: ignore and keep reading.
                0xA => {}
                // Close frame.
                0x8 => {
                    let (code, reason) = match frame_data.len() {
                        0 => (1005u16, String::new()),
                        1 => return Err(WebSocketError::BadMessage),
                        _ => {
                            let code = u16::from_be_bytes([frame_data[0], frame_data[1]]);
                            let reason = String::from_utf8_lossy(&frame_data[2..]).into_owned();
                            (code, reason)
                        }
                    };
                    if !self.close_sent.swap(true, Ordering::AcqRel) {
                        let _ = self.send_frame(0x8, &frame_data);
                    }
                    return Ok(Message::Close { code, reason });
                }
                // Text or Binary start frame.
                0x1 | 0x2 => {
                    if frag_opcode.is_some() {
                        return Err(WebSocketError::BadMessage);
                    }
                    if fin {
                        return finish_data_message(opcode, frame_data);
                    }
                    frag_opcode = Some(opcode);
                    frag_payload = frame_data;
                }
                // Continuation frame.
                0x0 => {
                    let Some(op) = frag_opcode else {
                        return Err(WebSocketError::BadMessage);
                    };
                    if frag_payload.try_reserve(frame_data.len()).is_err() {
                        return Err(WebSocketError::BadMessage);
                    }
                    frag_payload.extend_from_slice(&frame_data);
                    if fin {
                        let completed = std::mem::take(&mut frag_payload);
                        return finish_data_message(op, completed);
                    }
                }
                _ => return Err(WebSocketError::BadMessage),
            }
        }
    }

    fn send_frame(&self, opcode: u8, payload: &[u8]) -> bool {
        if self.aborted.load(Ordering::Acquire) {
            return false;
        }
        let _write_guard = self
            .write_lock
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if self.aborted.load(Ordering::Acquire) {
            return false;
        }

        let mut mask = [0u8; 4];
        if fill_random(&mut mask).is_err() {
            return false;
        }

        let mut header = [0u8; 14];
        header[0] = 0x80 | (opcode & 0x0F);
        let header_len = if payload.len() < 126 {
            header[1] = 0x80 | (payload.len() as u8);
            header[2..6].copy_from_slice(&mask);
            6
        } else if payload.len() <= 0xFFFF {
            header[1] = 0x80 | 126;
            header[2..4].copy_from_slice(&(payload.len() as u16).to_be_bytes());
            header[4..8].copy_from_slice(&mask);
            8
        } else {
            header[1] = 0x80 | 127;
            header[2..10].copy_from_slice(&(payload.len() as u64).to_be_bytes());
            header[10..14].copy_from_slice(&mask);
            14
        };

        if write_all_transport(
            &self.transport,
            &self.wake,
            &self.aborted,
            &header[..header_len],
            None,
        )
        .is_err()
        {
            return false;
        }

        let mut masked_buf = [0u8; 16 * 1024];
        let mut offset = 0usize;
        while offset < payload.len() {
            let chunk_len = (payload.len() - offset).min(masked_buf.len());
            for i in 0..chunk_len {
                masked_buf[i] = payload[offset + i] ^ mask[(offset + i) & 3];
            }
            if write_all_transport(
                &self.transport,
                &self.wake,
                &self.aborted,
                &masked_buf[..chunk_len],
                None,
            )
            .is_err()
            {
                return false;
            }
            offset += chunk_len;
        }
        true
    }
}

fn finish_data_message(opcode: u8, payload: Vec<u8>) -> Result<Message, WebSocketError> {
    if opcode == 0x1 {
        String::from_utf8(payload)
            .map(Message::Text)
            .map_err(|_| WebSocketError::BadMessage)
    } else {
        Ok(Message::Binary(payload))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfc6455_accept_key_vector_matches() {
        assert_eq!(
            compute_accept_key("dGhlIHNhbXBsZSBub25jZQ=="),
            "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
        );
    }

    #[test]
    fn parse_ws_url_handles_ws_wss_ipv6_and_ports() {
        let ws = parse_ws_url("ws://127.0.0.1:9000/chat?room=1#frag").unwrap();
        assert!(!ws.secure);
        assert_eq!(ws.host, "127.0.0.1");
        assert_eq!(ws.port, 9000);
        assert_eq!(ws.host_header, "127.0.0.1:9000");
        assert_eq!(ws.target, "/chat?room=1");

        let wss = parse_ws_url("wss://example.com").unwrap();
        assert!(wss.secure);
        assert_eq!(wss.port, 443);
        assert_eq!(wss.host_header, "example.com");
        assert_eq!(wss.target, "/");

        let ipv6 = parse_ws_url("ws://[::1]:8080/ws").unwrap();
        assert_eq!(ipv6.host, "::1");
        assert_eq!(ipv6.port, 8080);
        assert_eq!(ipv6.host_header, "[::1]:8080");

        for bad in ["http://a", "https://a", "ws://", "ws://a\r\nb", "ws://[::1"] {
            assert_eq!(
                parse_ws_url(bad),
                Err(WebSocketError::InvalidUrl),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn os_csprng_produces_random_bytes() {
        let mut a = [0u8; 32];
        let mut b = [0u8; 32];
        fill_random(&mut a).unwrap();
        fill_random(&mut b).unwrap();
        assert_ne!(a, b);
    }
}
