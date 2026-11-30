//! RFC 6455 WebSocket handshake and framing codec.
//!
//! The SHA-1 for the RFC 6455 §4.2.2 `Sec-WebSocket-Accept` token comes from
//! Windows CNG (`feather-wincrypto`); only the Base64 encoding is done here.

use std::fmt;
use std::io::{self, Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};

/// RFC 6455 §1.3 WebSocket handshake GUID.
const WS_GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

/// Default maximum payload size for a single WebSocket frame (16 MiB).
pub const DEFAULT_MAX_FRAME_BYTES: usize = 16 * 1024 * 1024;

/// Default maximum payload size for a reassembled WebSocket message (16 MiB).
pub const DEFAULT_MAX_MESSAGE_BYTES: usize = 16 * 1024 * 1024;

/// Maximum payload length for control frames (Ping, Pong, Close) per RFC 6455 §5.5.
pub const MAX_CONTROL_PAYLOAD_BYTES: usize = 125;

/// Computes the 20-byte SHA-1 digest of `data` with Windows CNG.
///
/// Used only for RFC 6455 `Sec-WebSocket-Accept` handshake keys. If CNG fails
/// the result is all zero bytes, which yields an accept token no client
/// accepts, so the handshake fails closed.
pub fn sha1(data: &[u8]) -> [u8; 20] {
    feather_wincrypto::sha1(data).unwrap_or([0; 20])
}

/// Encodes `input` using standard RFC 4648 Base64 with `=` padding.
pub fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

    let mut out = String::with_capacity(input.len().div_ceil(3).saturating_mul(4));
    let mut chunks = input.chunks_exact(3);
    for chunk in &mut chunks {
        let n = (u32::from(chunk[0]) << 16) | (u32::from(chunk[1]) << 8) | u32::from(chunk[2]);
        out.push(TABLE[((n >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3F) as usize] as char);
        out.push(TABLE[((n >> 6) & 0x3F) as usize] as char);
        out.push(TABLE[(n & 0x3F) as usize] as char);
    }

    match chunks.remainder() {
        [b0] => {
            let n = u32::from(*b0) << 16;
            out.push(TABLE[((n >> 18) & 0x3F) as usize] as char);
            out.push(TABLE[((n >> 12) & 0x3F) as usize] as char);
            out.push('=');
            out.push('=');
        }
        [b0, b1] => {
            let n = (u32::from(*b0) << 16) | (u32::from(*b1) << 8);
            out.push(TABLE[((n >> 18) & 0x3F) as usize] as char);
            out.push(TABLE[((n >> 12) & 0x3F) as usize] as char);
            out.push(TABLE[((n >> 6) & 0x3F) as usize] as char);
            out.push('=');
        }
        _ => {}
    }

    out
}

/// Computes the RFC 6455 `Sec-WebSocket-Accept` value for a client `Sec-WebSocket-Key`.
pub fn compute_accept_key(client_key: &str) -> String {
    base64_encode(&sha1(&accept_input(client_key)))
}

/// The accept key, or `None` if Windows CNG could not compute the SHA-1.
fn try_compute_accept_key(client_key: &str) -> Option<String> {
    let digest = feather_wincrypto::sha1(&accept_input(client_key)).ok()?;
    Some(base64_encode(&digest))
}

fn accept_input(client_key: &str) -> Vec<u8> {
    let trimmed = client_key.trim();
    let mut combined = Vec::with_capacity(trimmed.len() + WS_GUID.len());
    combined.extend_from_slice(trimmed.as_bytes());
    combined.extend_from_slice(WS_GUID.as_bytes());
    combined
}

/// Validation errors for an HTTP WebSocket upgrade request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HandshakeError {
    MissingUpgrade,
    MissingConnectionUpgrade,
    UnsupportedVersion(Option<String>),
    MissingOrInvalidKey,
}

impl fmt::Display for HandshakeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            HandshakeError::MissingUpgrade => write!(f, "missing or invalid Upgrade: websocket header"),
            HandshakeError::MissingConnectionUpgrade => {
                write!(f, "missing Connection: Upgrade header")
            }
            HandshakeError::UnsupportedVersion(v) => {
                write!(f, "unsupported Sec-WebSocket-Version: {:?}", v)
            }
            HandshakeError::MissingOrInvalidKey => write!(f, "missing or invalid Sec-WebSocket-Key"),
        }
    }
}

impl std::error::Error for HandshakeError {}

fn header_contains_token(value: Option<&str>, expected: &str) -> bool {
    let Some(v) = value else {
        return false;
    };
    v.split(',')
        .any(|token| token.trim().eq_ignore_ascii_case(expected))
}

/// Validates RFC 6455 §4.2.1 upgrade headers and returns the `Sec-WebSocket-Accept` token.
pub fn validate_upgrade_headers(
    upgrade: Option<&str>,
    connection: Option<&str>,
    version: Option<&str>,
    key: Option<&str>,
) -> Result<String, HandshakeError> {
    if !header_contains_token(upgrade, "websocket") {
        return Err(HandshakeError::MissingUpgrade);
    }
    if !header_contains_token(connection, "upgrade") {
        return Err(HandshakeError::MissingConnectionUpgrade);
    }
    match version.map(str::trim) {
        Some("13") => {}
        other => {
            return Err(HandshakeError::UnsupportedVersion(
                other.map(str::to_owned),
            ));
        }
    }
    let Some(raw_key) = key.map(str::trim) else {
        return Err(HandshakeError::MissingOrInvalidKey);
    };
    if raw_key.is_empty()
        || raw_key.len() > 256
        || !raw_key.bytes().all(|b| (0x21..=0x7E).contains(&b))
    {
        return Err(HandshakeError::MissingOrInvalidKey);
    }
    // Should CNG ever fail, refuse the upgrade rather than send a bad token.
    try_compute_accept_key(raw_key).ok_or(HandshakeError::MissingOrInvalidKey)
}

/// Formats the HTTP/1.1 `101 Switching Protocols` response for a validated accept key.
pub fn format_handshake_response(accept_key: &str) -> String {
    format!(
        "HTTP/1.1 101 Switching Protocols\r\n\
         Upgrade: websocket\r\n\
         Connection: Upgrade\r\n\
         Sec-WebSocket-Accept: {accept_key}\r\n\
         \r\n"
    )
}

/// RFC 6455 frame opcodes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Opcode {
    Continuation = 0x0,
    Text = 0x1,
    Binary = 0x2,
    Close = 0x8,
    Ping = 0x9,
    Pong = 0xA,
}

impl Opcode {
    pub fn from_u8(raw: u8) -> Result<Self, WsError> {
        match raw {
            0x0 => Ok(Opcode::Continuation),
            0x1 => Ok(Opcode::Text),
            0x2 => Ok(Opcode::Binary),
            0x8 => Ok(Opcode::Close),
            0x9 => Ok(Opcode::Ping),
            0xA => Ok(Opcode::Pong),
            _ => Err(WsError::ProtocolError("unsupported WebSocket opcode")),
        }
    }

    pub fn is_control(self) -> bool {
        (self as u8) >= 0x8
    }
}

/// A decoded single RFC 6455 frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WsFrame {
    pub fin: bool,
    pub opcode: Opcode,
    pub payload: Vec<u8>,
}

/// Decoded payload of a WebSocket `Close` control frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CloseFrame {
    pub code: u16,
    pub reason: String,
}

/// A complete, reassembled WebSocket message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WsMessage {
    Text(String),
    Binary(Vec<u8>),
    Close(Option<CloseFrame>),
}

/// Errors produced while reading or validating WebSocket frames/messages.
#[derive(Debug)]
pub enum WsError {
    Io(io::Error),
    Closed,
    Shutdown,
    ProtocolError(&'static str),
    UnmaskedClientFrame,
    FrameTooLarge { len: u64, max: usize },
    MessageTooLarge { len: usize, max: usize },
    InvalidUtf8,
    AllocationFailed,
}

impl WsError {
    /// Returns the appropriate RFC 6455 close status code for protocol-level errors.
    pub fn close_code(&self) -> Option<u16> {
        match self {
            WsError::ProtocolError(_) | WsError::UnmaskedClientFrame => Some(1002),
            WsError::InvalidUtf8 => Some(1007),
            WsError::FrameTooLarge { .. } | WsError::MessageTooLarge { .. } => Some(1009),
            _ => None,
        }
    }
}

impl fmt::Display for WsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WsError::Io(e) => write!(f, "WebSocket I/O error: {e}"),
            WsError::Closed => write!(f, "WebSocket peer closed connection"),
            WsError::Shutdown => write!(f, "WebSocket server shutting down"),
            WsError::ProtocolError(msg) => write!(f, "WebSocket protocol error: {msg}"),
            WsError::UnmaskedClientFrame => {
                write!(f, "WebSocket protocol error: client frame must be masked")
            }
            WsError::FrameTooLarge { len, max } => {
                write!(f, "WebSocket frame too large ({len} bytes, max {max})")
            }
            WsError::MessageTooLarge { len, max } => {
                write!(f, "WebSocket message too large ({len} bytes, max {max})")
            }
            WsError::InvalidUtf8 => write!(f, "invalid UTF-8 in WebSocket text/close payload"),
            WsError::AllocationFailed => write!(f, "memory allocation failed for WebSocket frame"),
        }
    }
}

impl std::error::Error for WsError {}

impl From<io::Error> for WsError {
    fn from(err: io::Error) -> Self {
        WsError::Io(err)
    }
}

fn read_exact_interruptible<R: Read>(
    reader: &mut R,
    buf: &mut [u8],
    shutdown: Option<&AtomicBool>,
    allow_clean_eof: bool,
) -> Result<(), WsError> {
    let mut read_so_far = 0usize;
    while read_so_far < buf.len() {
        if let Some(flag) = shutdown
            && flag.load(Ordering::Acquire)
        {
            return Err(WsError::Shutdown);
        }
        match reader.read(&mut buf[read_so_far..]) {
            Ok(0) => {
                if read_so_far == 0 && allow_clean_eof {
                    return Err(WsError::Closed);
                }
                return Err(WsError::Io(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "unexpected EOF in WebSocket frame",
                )));
            }
            Ok(n) => {
                read_so_far += n;
            }
            Err(err) if err.kind() == io::ErrorKind::Interrupted => continue,
            Err(err)
                if matches!(
                    err.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) && shutdown.is_some() =>
            {
                if let Some(flag) = shutdown
                    && flag.load(Ordering::Acquire)
                {
                    return Err(WsError::Shutdown);
                }
                continue;
            }
            Err(err) => return Err(WsError::Io(err)),
        }
    }
    Ok(())
}

/// Reads and validates a single RFC 6455 frame from `reader`.
pub fn read_frame<R: Read>(
    reader: &mut R,
    require_masked: bool,
    max_frame_bytes: usize,
    shutdown: Option<&AtomicBool>,
) -> Result<WsFrame, WsError> {
    let mut header = [0u8; 2];
    read_exact_interruptible(reader, &mut header, shutdown, true)?;

    let b0 = header[0];
    let b1 = header[1];

    let fin = (b0 & 0x80) != 0;
    let rsv = b0 & 0x70;
    if rsv != 0 {
        return Err(WsError::ProtocolError("non-zero RSV bits without extension"));
    }
    let opcode = Opcode::from_u8(b0 & 0x0F)?;
    let masked = (b1 & 0x80) != 0;
    if require_masked && !masked {
        return Err(WsError::UnmaskedClientFrame);
    }
    let len7 = b1 & 0x7F;

    if opcode.is_control() {
        if !fin {
            return Err(WsError::ProtocolError("control frame must not be fragmented"));
        }
        if usize::from(len7) > MAX_CONTROL_PAYLOAD_BYTES {
            return Err(WsError::ProtocolError(
                "control frame payload exceeds 125 bytes",
            ));
        }
    }

    let payload_len: u64 = match len7 {
        0..=125 => u64::from(len7),
        126 => {
            let mut ext = [0u8; 2];
            read_exact_interruptible(reader, &mut ext, shutdown, false)?;
            u64::from(u16::from_be_bytes(ext))
        }
        127 => {
            let mut ext = [0u8; 8];
            read_exact_interruptible(reader, &mut ext, shutdown, false)?;
            let raw = u64::from_be_bytes(ext);
            if (raw & (1u64 << 63)) != 0 {
                return Err(WsError::ProtocolError(
                    "64-bit payload length has most-significant bit set",
                ));
            }
            raw
        }
        _ => unreachable!(),
    };

    if payload_len > max_frame_bytes as u64 {
        return Err(WsError::FrameTooLarge {
            len: payload_len,
            max: max_frame_bytes,
        });
    }
    let payload_len_usize = usize::try_from(payload_len).map_err(|_| WsError::FrameTooLarge {
        len: payload_len,
        max: max_frame_bytes,
    })?;

    let mask_key = if masked {
        let mut key = [0u8; 4];
        read_exact_interruptible(reader, &mut key, shutdown, false)?;
        Some(key)
    } else {
        None
    };

    let mut payload = Vec::new();
    if payload_len_usize > 0 {
        payload
            .try_reserve_exact(payload_len_usize)
            .map_err(|_| WsError::AllocationFailed)?;
        payload.resize(payload_len_usize, 0);
        read_exact_interruptible(reader, &mut payload, shutdown, false)?;
        if let Some(key) = mask_key {
            for (i, byte) in payload.iter_mut().enumerate() {
                *byte ^= key[i & 3];
            }
        }
    }

    Ok(WsFrame {
        fin,
        opcode,
        payload,
    })
}

/// Reads a complete WebSocket message, reassembling fragmented data frames and
/// invoking `on_ping` immediately for any `Ping` frames (including ones
/// interleaved inside fragmented messages per RFC 6455 §5.4).
pub fn read_message<R, F>(
    reader: &mut R,
    require_masked: bool,
    max_frame_bytes: usize,
    max_message_bytes: usize,
    shutdown: Option<&AtomicBool>,
    mut on_ping: F,
) -> Result<WsMessage, WsError>
where
    R: Read,
    F: FnMut(&[u8]) -> io::Result<()>,
{
    let mut fragments: Option<(Opcode, Vec<u8>)> = None;

    loop {
        let frame = read_frame(reader, require_masked, max_frame_bytes, shutdown)?;
        match frame.opcode {
            Opcode::Ping => {
                on_ping(&frame.payload)?;
            }
            Opcode::Pong => {}
            Opcode::Close => {
                let close = parse_close_payload(&frame.payload)?;
                return Ok(WsMessage::Close(close));
            }
            Opcode::Text | Opcode::Binary => {
                if fragments.is_some() {
                    return Err(WsError::ProtocolError(
                        "received new data frame before previous fragmented message finished",
                    ));
                }
                if frame.payload.len() > max_message_bytes {
                    return Err(WsError::MessageTooLarge {
                        len: frame.payload.len(),
                        max: max_message_bytes,
                    });
                }
                if frame.fin {
                    return finalize_data_message(frame.opcode, frame.payload);
                }
                fragments = Some((frame.opcode, frame.payload));
            }
            Opcode::Continuation => {
                let Some((kind, buf)) = fragments.as_mut() else {
                    return Err(WsError::ProtocolError(
                        "received continuation frame without an active fragmented message",
                    ));
                };
                let new_len = buf.len().saturating_add(frame.payload.len());
                if new_len > max_message_bytes {
                    return Err(WsError::MessageTooLarge {
                        len: new_len,
                        max: max_message_bytes,
                    });
                }
                buf.try_reserve(frame.payload.len())
                    .map_err(|_| WsError::AllocationFailed)?;
                buf.extend_from_slice(&frame.payload);
                if frame.fin {
                    let kind = *kind;
                    let completed = std::mem::take(buf);
                    return finalize_data_message(kind, completed);
                }
            }
        }
    }
}

fn finalize_data_message(opcode: Opcode, payload: Vec<u8>) -> Result<WsMessage, WsError> {
    match opcode {
        Opcode::Text => {
            let text = String::from_utf8(payload).map_err(|_| WsError::InvalidUtf8)?;
            Ok(WsMessage::Text(text))
        }
        Opcode::Binary => Ok(WsMessage::Binary(payload)),
        _ => Err(WsError::ProtocolError("invalid data message opcode")),
    }
}

fn parse_close_payload(payload: &[u8]) -> Result<Option<CloseFrame>, WsError> {
    match payload.len() {
        0 => Ok(None),
        1 => Err(WsError::ProtocolError("close frame payload length cannot be 1")),
        _ => {
            let code = u16::from_be_bytes([payload[0], payload[1]]);
            if !is_valid_wire_close_code(code) {
                return Err(WsError::ProtocolError("invalid WebSocket close status code"));
            }
            let reason = std::str::from_utf8(&payload[2..])
                .map_err(|_| WsError::InvalidUtf8)?
                .to_owned();
            Ok(Some(CloseFrame { code, reason }))
        }
    }
}

fn is_valid_wire_close_code(code: u16) -> bool {
    matches!(
        code,
        1000..=1003 | 1007..=1011 | 1012..=1014 | 3000..=4999
    )
}

/// Writes a single RFC 6455 frame. Server frames must pass `mask = None`; client
/// frames pass `mask = Some(mask_key)`.
pub fn write_frame<W: Write>(
    writer: &mut W,
    opcode: Opcode,
    fin: bool,
    payload: &[u8],
    mask: Option<[u8; 4]>,
) -> io::Result<()> {
    let mut header = [0u8; 14];
    let mut hlen = 2usize;

    header[0] = (if fin { 0x80 } else { 0 }) | (opcode as u8);
    let mask_bit = if mask.is_some() { 0x80 } else { 0 };
    let len = payload.len();

    if len <= 125 {
        header[1] = mask_bit | (len as u8);
    } else if len <= usize::from(u16::MAX) {
        header[1] = mask_bit | 126;
        header[2..4].copy_from_slice(&(len as u16).to_be_bytes());
        hlen = 4;
    } else {
        header[1] = mask_bit | 127;
        header[2..10].copy_from_slice(&(len as u64).to_be_bytes());
        hlen = 10;
    }

    if let Some(key) = mask {
        header[hlen..hlen + 4].copy_from_slice(&key);
        hlen += 4;
        writer.write_all(&header[..hlen])?;

        let mut chunk_buf = [0u8; 4096];
        let mut offset = 0usize;
        while offset < payload.len() {
            let take = (payload.len() - offset).min(chunk_buf.len());
            for i in 0..take {
                chunk_buf[i] = payload[offset + i] ^ key[(offset + i) & 3];
            }
            writer.write_all(&chunk_buf[..take])?;
            offset += take;
        }
    } else {
        writer.write_all(&header[..hlen])?;
        if !payload.is_empty() {
            writer.write_all(payload)?;
        }
    }

    writer.flush()
}

/// Writes an unmasked server-to-client UTF-8 text frame.
pub fn write_text_frame<W: Write>(writer: &mut W, text: &str) -> io::Result<()> {
    write_frame(writer, Opcode::Text, true, text.as_bytes(), None)
}

/// Writes an unmasked server-to-client binary frame.
pub fn write_binary_frame<W: Write>(writer: &mut W, data: &[u8]) -> io::Result<()> {
    write_frame(writer, Opcode::Binary, true, data, None)
}

/// Writes an unmasked server-to-client `Pong` frame echoing up to 125 bytes.
pub fn write_pong_frame<W: Write>(writer: &mut W, payload: &[u8]) -> io::Result<()> {
    let bounded = &payload[..payload.len().min(MAX_CONTROL_PAYLOAD_BYTES)];
    write_frame(writer, Opcode::Pong, true, bounded, None)
}

/// Writes an unmasked server-to-client `Close` frame with optional status code and reason.
pub fn write_close_frame<W: Write>(writer: &mut W, close: Option<(u16, &str)>) -> io::Result<()> {
    let mut payload = [0u8; MAX_CONTROL_PAYLOAD_BYTES];
    let len = if let Some((code, reason)) = close {
        payload[0..2].copy_from_slice(&code.to_be_bytes());
        let max_reason = MAX_CONTROL_PAYLOAD_BYTES - 2;
        let mut cut = reason.len().min(max_reason);
        while cut > 0 && !reason.is_char_boundary(cut) {
            cut -= 1;
        }
        payload[2..2 + cut].copy_from_slice(&reason.as_bytes()[..cut]);
        2 + cut
    } else {
        0
    };
    write_frame(writer, Opcode::Close, true, &payload[..len], None)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    #[test]
    fn sha1_standard_and_rfc6455_vectors() {
        assert_eq!(hex(&sha1(b"")), "da39a3ee5e6b4b0d3255bfef95601890afd80709");
        assert_eq!(
            hex(&sha1(b"abc")),
            "a9993e364706816aba3e25717850c26c9cd0d89d"
        );
        // FIPS 180-4 two-block example (computed by Windows CNG).
        assert_eq!(
            hex(&sha1(
                b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"
            )),
            "84983e441c3bd26ebaae4aa1f95129e5e54670f1"
        );
        // Exact RFC 6455 §1.3 test vector:
        assert_eq!(
            compute_accept_key("dGhlIHNhbXBsZSBub25jZQ=="),
            "s3pPLMBiTxaQ9kYGzzhZRbK+xOo="
        );
        assert_eq!(
            try_compute_accept_key("dGhlIHNhbXBsZSBub25jZQ==").as_deref(),
            Some("s3pPLMBiTxaQ9kYGzzhZRbK+xOo=")
        );
    }

    #[test]
    fn base64_vectors() {
        assert_eq!(base64_encode(b""), "");
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_encode(b"foo"), "Zm9v");
        assert_eq!(base64_encode(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn handshake_validation() {
        let accept = validate_upgrade_headers(
            Some("websocket"),
            Some("keep-alive, Upgrade"),
            Some("13"),
            Some("dGhlIHNhbXBsZSBub25jZQ=="),
        )
        .unwrap();
        assert_eq!(accept, "s3pPLMBiTxaQ9kYGzzhZRbK+xOo=");

        assert_eq!(
            validate_upgrade_headers(Some("h2c"), Some("Upgrade"), Some("13"), Some("abc")),
            Err(HandshakeError::MissingUpgrade)
        );
        assert_eq!(
            validate_upgrade_headers(Some("websocket"), Some("close"), Some("13"), Some("abc")),
            Err(HandshakeError::MissingConnectionUpgrade)
        );
        assert_eq!(
            validate_upgrade_headers(Some("websocket"), Some("Upgrade"), Some("8"), Some("abc")),
            Err(HandshakeError::UnsupportedVersion(Some("8".to_owned())))
        );
        assert_eq!(
            validate_upgrade_headers(
                Some("websocket"),
                Some("Upgrade"),
                Some("13"),
                Some("bad\r\nkey")
            ),
            Err(HandshakeError::MissingOrInvalidKey)
        );
    }

    #[test]
    fn frame_codec_small_16bit_and_64bit_lengths() {
        let mask = [0x37, 0xFA, 0x21, 0x3D];

        // 7-bit length (5 bytes)
        let mut wire = Vec::new();
        write_frame(&mut wire, Opcode::Text, true, b"Hello", Some(mask)).unwrap();
        let frame = read_frame(&mut Cursor::new(&wire), true, DEFAULT_MAX_FRAME_BYTES, None).unwrap();
        assert!(frame.fin);
        assert_eq!(frame.opcode, Opcode::Text);
        assert_eq!(frame.payload, b"Hello");

        // 16-bit length (300 bytes)
        let payload_16 = vec![b'x'; 300];
        wire.clear();
        write_frame(&mut wire, Opcode::Binary, true, &payload_16, Some(mask)).unwrap();
        assert_eq!(wire[1] & 0x7F, 126);
        let frame = read_frame(&mut Cursor::new(&wire), true, DEFAULT_MAX_FRAME_BYTES, None).unwrap();
        assert_eq!(frame.payload, payload_16);

        // 64-bit length (70_000 bytes > u16::MAX)
        let payload_64 = vec![0xAB; 70_000];
        wire.clear();
        write_frame(&mut wire, Opcode::Binary, true, &payload_64, Some(mask)).unwrap();
        assert_eq!(wire[1] & 0x7F, 127);
        let frame = read_frame(&mut Cursor::new(&wire), true, DEFAULT_MAX_FRAME_BYTES, None).unwrap();
        assert_eq!(frame.payload, payload_64);
    }

    #[test]
    fn fragmented_message_with_interleaved_ping_and_pong() {
        let mask = [0x11, 0x22, 0x33, 0x44];
        let mut wire = Vec::new();
        write_frame(&mut wire, Opcode::Text, false, b"hel", Some(mask)).unwrap();
        write_frame(&mut wire, Opcode::Ping, true, b"ping-body", Some(mask)).unwrap();
        write_frame(&mut wire, Opcode::Pong, true, b"ignored", Some(mask)).unwrap();
        write_frame(&mut wire, Opcode::Continuation, false, b"lo ", Some(mask)).unwrap();
        write_frame(&mut wire, Opcode::Continuation, true, b"world", Some(mask)).unwrap();

        let mut pings = Vec::new();
        let msg = read_message(
            &mut Cursor::new(&wire),
            true,
            DEFAULT_MAX_FRAME_BYTES,
            DEFAULT_MAX_MESSAGE_BYTES,
            None,
            |p| {
                pings.push(p.to_vec());
                Ok(())
            },
        )
        .unwrap();

        assert_eq!(pings, vec![b"ping-body".to_vec()]);
        assert_eq!(msg, WsMessage::Text("hello world".to_owned()));
    }

    #[test]
    fn close_frame_parsing_and_rejection_of_hostile_frames() {
        let mask = [0xAA, 0xBB, 0xCC, 0xDD];

        // Normal Close (1000, "bye")
        let mut close_payload = 1000u16.to_be_bytes().to_vec();
        close_payload.extend_from_slice(b"bye");
        let mut wire = Vec::new();
        write_frame(&mut wire, Opcode::Close, true, &close_payload, Some(mask)).unwrap();
        let msg = read_message(
            &mut Cursor::new(&wire),
            true,
            DEFAULT_MAX_FRAME_BYTES,
            DEFAULT_MAX_MESSAGE_BYTES,
            None,
            |_| Ok(()),
        )
        .unwrap();
        assert_eq!(
            msg,
            WsMessage::Close(Some(CloseFrame {
                code: 1000,
                reason: "bye".to_owned()
            }))
        );

        // Unmasked client frame rejected
        let mut unmasked = Vec::new();
        write_frame(&mut unmasked, Opcode::Text, true, b"hi", None).unwrap();
        let err = read_frame(
            &mut Cursor::new(&unmasked),
            true,
            DEFAULT_MAX_FRAME_BYTES,
            None,
        )
        .unwrap_err();
        assert!(matches!(err, WsError::UnmaskedClientFrame));
        assert_eq!(err.close_code(), Some(1002));

        // Oversize 64-bit header rejected BEFORE allocating (e.g. 1 GiB claim, 0 payload bytes)
        let mut giant = vec![0x82, 0x80 | 127];
        giant.extend_from_slice(&(1u64 << 30).to_be_bytes());
        giant.extend_from_slice(&mask);
        let err = read_frame(&mut Cursor::new(&giant), true, 1024, None).unwrap_err();
        assert!(matches!(
            err,
            WsError::FrameTooLarge {
                len: 1_073_741_824,
                max: 1024
            }
        ));
        assert_eq!(err.close_code(), Some(1009));

        // Fragmented control frame rejected
        let mut frag_ping = Vec::new();
        write_frame(&mut frag_ping, Opcode::Ping, false, b"x", Some(mask)).unwrap();
        assert!(matches!(
            read_frame(&mut Cursor::new(&frag_ping), true, 1024, None),
            Err(WsError::ProtocolError(_))
        ));

        // Invalid UTF-8 text frame rejected with 1007
        let mut bad_utf8 = Vec::new();
        write_frame(&mut bad_utf8, Opcode::Text, true, &[0xFF, 0xFE], Some(mask)).unwrap();
        let err = read_message(
            &mut Cursor::new(&bad_utf8),
            true,
            1024,
            1024,
            None,
            |_| Ok(()),
        )
        .unwrap_err();
        assert!(matches!(err, WsError::InvalidUtf8));
        assert_eq!(err.close_code(), Some(1007));

        // Multi-frame reassembly exceeding max_message_bytes rejected with 1009
        let mut too_big_frags = Vec::new();
        write_frame(&mut too_big_frags, Opcode::Text, false, &[b'a'; 600], Some(mask)).unwrap();
        write_frame(&mut too_big_frags, Opcode::Continuation, true, &[b'b'; 600], Some(mask)).unwrap();
        let err = read_message(
            &mut Cursor::new(&too_big_frags),
            true,
            1024,
            1000,
            None,
            |_| Ok(()),
        )
        .unwrap_err();
        assert!(matches!(err, WsError::MessageTooLarge { len: 1200, max: 1000 }));
        assert_eq!(err.close_code(), Some(1009));
    }
}
