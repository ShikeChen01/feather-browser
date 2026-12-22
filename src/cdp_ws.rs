//! Minimal blocking WebSocket client for Chromium's browser-level DevTools
//! endpoint on loopback. Covers only what the Unix host needs: send one CDP
//! command and wait for its reply.

#![forbid(unsafe_code)]

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

const TIMEOUT: Duration = Duration::from_secs(3);
const MAX_MESSAGE_BYTES: u64 = 32 * 1024 * 1024;

/// An open page and whether a DevTools client is connected to it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageTarget {
    pub id: String,
    pub attached: bool,
}

pub struct CdpSocket {
    reader: BufReader<TcpStream>,
    next_id: u64,
}

impl CdpSocket {
    /// Connects to `ws_url` (`ws://127.0.0.1:<port>/devtools/browser/<id>`).
    pub fn connect(port: u16, ws_url: &str) -> Result<Self, String> {
        let path = ws_url
            .strip_prefix("ws://")
            .and_then(|rest| rest.find('/').map(|slash| &rest[slash..]))
            .ok_or_else(|| format!("unexpected DevTools URL '{ws_url}'"))?;
        let addr: SocketAddr = ([127, 0, 0, 1], port).into();
        let mut stream = TcpStream::connect_timeout(&addr, TIMEOUT).map_err(fail)?;
        stream.set_read_timeout(Some(TIMEOUT)).map_err(fail)?;
        stream.set_write_timeout(Some(TIMEOUT)).map_err(fail)?;
        // The key only guards against caching proxies, so a fixed one is fine on loopback.
        let request = format!(
            "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nUpgrade: websocket\r\n\
             Connection: Upgrade\r\nSec-WebSocket-Key: ZmVhdGhlci1icm93c2VyIQ==\r\n\
             Sec-WebSocket-Version: 13\r\n\r\n"
        );
        stream.write_all(request.as_bytes()).map_err(fail)?;

        let mut reader = BufReader::new(stream);
        let mut line = String::new();
        reader.read_line(&mut line).map_err(fail)?;
        if line.split_whitespace().nth(1) != Some("101") {
            return Err(format!("DevTools refused the connection: {}", line.trim()));
        }
        loop {
            line.clear();
            if reader.read_line(&mut line).map_err(fail)? == 0 {
                return Err("DevTools closed the connection".to_owned());
            }
            if line.trim().is_empty() {
                return Ok(Self { reader, next_id: 1 });
            }
        }
    }

    /// Sends a command and returns its `result`.
    pub fn call(&mut self, method: &str, params: &Value) -> Result<Value, String> {
        let id = self.next_id;
        self.next_id += 1;
        let text = json!({ "id": id, "method": method, "params": params }).to_string();
        self.send_frame(0x1, text.as_bytes())?;
        let deadline = Instant::now() + TIMEOUT;
        while Instant::now() < deadline {
            let message = self.read_message()?;
            let Ok(mut reply) = serde_json::from_slice::<Value>(&message) else {
                continue;
            };
            if reply.get("id").and_then(Value::as_u64) != Some(id) {
                continue;
            }
            if let Some(error) = reply.get("error") {
                return Err(format!("{method} failed: {error}"));
            }
            return Ok(reply["result"].take());
        }
        Err(format!("{method} timed out"))
    }

    /// Lists open pages. A page counts as attached unless Chromium says otherwise.
    pub fn pages(&mut self) -> Result<Vec<PageTarget>, String> {
        let reply = self.call("Target.getTargets", &json!({}))?;
        parse_pages(&reply).ok_or_else(|| "Target.getTargets returned no targets".to_owned())
    }

    fn send_frame(&mut self, opcode: u8, payload: &[u8]) -> Result<(), String> {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(1, |d| d.subsec_nanos());
        let frame = encode_frame(opcode, payload, nanos.to_be_bytes());
        self.reader.get_mut().write_all(&frame).map_err(fail)
    }

    /// Reads one whole text/binary message, answering pings along the way.
    fn read_message(&mut self) -> Result<Vec<u8>, String> {
        let mut message = Vec::new();
        loop {
            let (fin, opcode, payload) = read_frame(&mut self.reader)?;
            match opcode {
                0x0..=0x2 => {
                    message.extend_from_slice(&payload);
                    if message.len() as u64 > MAX_MESSAGE_BYTES {
                        return Err("DevTools message too large".to_owned());
                    }
                    if fin {
                        return Ok(message);
                    }
                }
                0x8 => return Err("DevTools closed the connection".to_owned()),
                0x9 => self.send_frame(0xA, &payload)?,
                _ => {}
            }
        }
    }
}

fn parse_pages(reply: &Value) -> Option<Vec<PageTarget>> {
    let infos = reply["targetInfos"].as_array()?;
    Some(
        infos
            .iter()
            .filter(|t| t["type"] == "page")
            .filter_map(|t| {
                Some(PageTarget {
                    id: t["targetId"].as_str()?.to_owned(),
                    attached: t["attached"].as_bool().unwrap_or(true),
                })
            })
            .collect(),
    )
}

fn fail(err: std::io::Error) -> String {
    format!("DevTools connection failed: {err}")
}

/// Encodes a final client frame. Clients must mask their payload (RFC 6455 5.3).
fn encode_frame(opcode: u8, payload: &[u8], mask: [u8; 4]) -> Vec<u8> {
    let mut frame = Vec::with_capacity(payload.len() + 14);
    frame.push(0x80 | opcode);
    match payload.len() {
        len @ 0..=125 => frame.push(0x80 | len as u8),
        len @ 126..=0xFFFF => {
            frame.push(0x80 | 126);
            frame.extend_from_slice(&(len as u16).to_be_bytes());
        }
        len => {
            frame.push(0x80 | 127);
            frame.extend_from_slice(&(len as u64).to_be_bytes());
        }
    }
    frame.extend_from_slice(&mask);
    frame.extend(payload.iter().zip(mask.iter().cycle()).map(|(b, m)| b ^ m));
    frame
}

/// Reads one server frame as `(fin, opcode, payload)`.
fn read_frame(reader: &mut impl Read) -> Result<(bool, u8, Vec<u8>), String> {
    let mut head = [0u8; 2];
    reader.read_exact(&mut head).map_err(fail)?;
    let len = match head[1] & 0x7F {
        126 => {
            let mut ext = [0u8; 2];
            reader.read_exact(&mut ext).map_err(fail)?;
            u64::from(u16::from_be_bytes(ext))
        }
        127 => {
            let mut ext = [0u8; 8];
            reader.read_exact(&mut ext).map_err(fail)?;
            u64::from_be_bytes(ext)
        }
        short => u64::from(short),
    };
    if head[1] & 0x80 != 0 || len > MAX_MESSAGE_BYTES {
        return Err("invalid DevTools frame".to_owned());
    }
    let mut payload = vec![0u8; len as usize];
    reader.read_exact(&mut payload).map_err(fail)?;
    Ok((head[0] & 0x80 != 0, head[0] & 0x0F, payload))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn client_frames_are_masked_with_the_right_length_encoding() {
        // RFC 6455 section 5.7: a masked "Hello".
        assert_eq!(
            encode_frame(0x1, b"Hello", [0x37, 0xfa, 0x21, 0x3d]),
            [
                0x81, 0x85, 0x37, 0xfa, 0x21, 0x3d, 0x7f, 0x9f, 0x4d, 0x51, 0x58
            ]
        );
        assert_eq!(encode_frame(0x1, &[0; 126], [0; 4])[1..4], [0xFE, 0, 126]);
        let long = encode_frame(0x1, &[0; 70_000], [0; 4]);
        assert_eq!(long[1], 0xFF);
        assert_eq!(long[2..10], 70_000u64.to_be_bytes());
    }

    #[test]
    fn pages_are_attached_unless_reported_otherwise() {
        let reply = json!({ "targetInfos": [
            { "targetId": "a", "type": "page", "attached": false },
            { "targetId": "b", "type": "page", "attached": true },
            { "targetId": "c", "type": "page" },
            { "targetId": "w", "type": "service_worker", "attached": false },
        ]});
        let pages = parse_pages(&reply).expect("target list");
        let seen: Vec<_> = pages.iter().map(|p| (p.id.as_str(), p.attached)).collect();
        assert_eq!(seen, [("a", false), ("b", true), ("c", true)]);
        assert_eq!(parse_pages(&json!({})), None);
    }

    #[test]
    fn server_frames_are_decoded() {
        let mut raw: &[u8] = &[0x81, 0x02, b'o', b'k'];
        assert_eq!(read_frame(&mut raw), Ok((true, 1, b"ok".to_vec())));
        let mut medium = vec![0x01, 126, 0x01, 0x00];
        medium.extend_from_slice(&[7; 256]);
        assert_eq!(
            read_frame(&mut medium.as_slice()),
            Ok((false, 1, vec![7; 256]))
        );
        let mut truncated: &[u8] = &[0x81, 0x05, b'o'];
        assert!(read_frame(&mut truncated).is_err());
        let mut huge: &[u8] = &[0x81, 127, 0xFF, 0, 0, 0, 0, 0, 0, 0];
        assert!(read_frame(&mut huge).is_err());
    }
}
