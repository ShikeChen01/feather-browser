//! Request parsing and access checks shared by the Windows and Unix loopback
//! control APIs (`--control-port`).
//!
//! Binding to `127.0.0.1` does not keep web pages out: any page open in any
//! browser on the machine can send requests to a loopback port. So the control
//! API also requires:
//!
//! - a loopback `Host` (stops DNS rebinding),
//! - no `Origin` and no cross-site `Sec-Fetch-Site` header (browsers add these
//!   to requests made by pages; `curl` and agent scripts do not), and
//! - `POST` for every route that changes something.

#![forbid(unsafe_code)]

use std::io::{BufRead, Read};

/// Longest request line plus headers accepted, in bytes.
const MAX_HEAD_BYTES: u64 = 64 * 1024;

/// The parts of an HTTP request the control API looks at.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct RequestHead {
    method: String,
    target: String,
    host: Option<String>,
    has_origin: bool,
    fetch_site: Option<String>,
}

/// Why a request was refused, as an HTTP status line and a message.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Refusal {
    pub status: &'static str,
    pub message: &'static str,
}

impl RequestHead {
    /// Reads the request line and headers. `None` if the client sent nothing usable.
    pub fn read(reader: &mut impl BufRead) -> Option<Self> {
        let mut limited = reader.take(MAX_HEAD_BYTES);
        let mut line = String::new();
        limited.read_line(&mut line).ok()?;
        let mut parts = line.split_whitespace();
        let mut head = Self {
            method: parts.next()?.to_owned(),
            target: parts.next()?.to_owned(),
            ..Self::default()
        };
        loop {
            line.clear();
            // A request cut off before the blank line is dropped, not half-trusted.
            if limited.read_line(&mut line).ok()? == 0 {
                return None;
            }
            let trimmed = line.trim();
            if trimmed.is_empty() {
                return Some(head);
            }
            let Some((name, value)) = trimmed.split_once(':') else {
                continue;
            };
            let value = value.trim();
            match name.trim().to_ascii_lowercase().as_str() {
                "host" => head.host = Some(value.to_ascii_lowercase()),
                "origin" => head.has_origin = true,
                "sec-fetch-site" => head.fetch_site = Some(value.to_ascii_lowercase()),
                _ => {}
            }
        }
    }

    /// Path and query string of the request target.
    pub fn path_and_query(&self) -> (&str, &str) {
        self.target
            .split_once('?')
            .unwrap_or((self.target.as_str(), ""))
    }

    /// Checks that this request came from a local client rather than a web page.
    pub fn check(&self) -> Result<(), Refusal> {
        if !self.host.as_deref().is_some_and(is_loopback_host) {
            return Err(Refusal {
                status: "403 Forbidden",
                message: "Host must be 127.0.0.1 or localhost",
            });
        }
        let from_page = self.has_origin || self.fetch_site.as_deref().is_some_and(|s| s != "none");
        if from_page {
            return Err(Refusal {
                status: "403 Forbidden",
                message: "requests from web pages are not allowed",
            });
        }
        let read_only = matches!(self.path_and_query().0, "/state" | "/memory");
        if !read_only && self.method != "POST" {
            return Err(Refusal {
                status: "405 Method Not Allowed",
                message: "this route changes the browser: use POST",
            });
        }
        Ok(())
    }
}

fn is_loopback_host(host: &str) -> bool {
    let name = match host.strip_prefix('[') {
        Some(rest) => return rest.split(']').next() == Some("::1"),
        None => host.split(':').next().unwrap_or(host),
    };
    name == "127.0.0.1" || name == "localhost"
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(raw: &str) -> Result<(), &'static str> {
        RequestHead::read(&mut raw.as_bytes())
            .expect("complete request")
            .check()
            .map_err(|r| r.status)
    }

    #[test]
    fn local_clients_are_allowed() {
        for host in [
            "127.0.0.1:9333",
            "localhost:9333",
            "LOCALHOST",
            "[::1]:9333",
        ] {
            assert_eq!(
                check(&format!("GET /state HTTP/1.1\r\nHost: {host}\r\n\r\n")),
                Ok(())
            );
        }
        assert_eq!(
            check("POST /quit HTTP/1.1\r\nHost: 127.0.0.1:9333\r\n\r\n"),
            Ok(())
        );
        // Typing the address into a browser is a person, not a page.
        let typed = "GET /state HTTP/1.1\r\nHost: 127.0.0.1:9333\r\nSec-Fetch-Site: none\r\n\r\n";
        assert_eq!(check(typed), Ok(()));
    }

    #[test]
    fn web_pages_are_refused() {
        let rebinding = "GET /state HTTP/1.1\r\nHost: evil.example:9333\r\n\r\n";
        let lookalike = "GET /state HTTP/1.1\r\nHost: 127.0.0.1.evil.example\r\n\r\n";
        let no_host = "GET /state HTTP/1.1\r\n\r\n";
        let form = "POST /quit HTTP/1.1\r\nHost: 127.0.0.1:9333\r\nOrigin: null\r\n\r\n";
        let image =
            "GET /state HTTP/1.1\r\nHost: 127.0.0.1:9333\r\nSec-Fetch-Site: same-site\r\n\r\n";
        for raw in [rebinding, lookalike, no_host, form, image] {
            assert_eq!(check(raw), Err("403 Forbidden"), "{raw}");
        }
    }

    #[test]
    fn changes_need_post() {
        for path in [
            "/quit",
            "/open?url=about:blank",
            "/select?index=1",
            "/close",
            "/unload_others",
        ] {
            let raw = format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1:9333\r\n\r\n");
            assert_eq!(check(&raw), Err("405 Method Not Allowed"), "{path}");
        }
    }

    #[test]
    fn truncated_requests_are_dropped() {
        assert_eq!(RequestHead::read(&mut "".as_bytes()), None);
        let cut = "POST /quit HTTP/1.1\r\nHost: 127.0.0.1";
        assert_eq!(RequestHead::read(&mut cut.as_bytes()), None);
    }
}
