//! Bounded HTTP/1.1 request parser, loopback Host-header DNS-rebinding defense,
//! and CDP HTTP discovery endpoints (`/json/version`, `/json`, `/json/list`,
//! `/json/new`, `/json/close/<id>`, `/json/protocol`).

use std::fmt;
use std::io::{self, BufRead, Write};
use std::sync::atomic::{AtomicBool, Ordering};

use crate::json::JsonValue;
use crate::protocol::{CdpBackend, TargetInfo, protocol_descriptor_json};
use crate::ws::{HandshakeError, validate_upgrade_headers};

/// Maximum total byte size of an HTTP request line plus headers (64 KiB).
pub const MAX_HEADER_BYTES: usize = 64 * 1024;

/// Maximum number of HTTP headers accepted per request.
pub const MAX_HEADERS: usize = 128;

/// A parsed HTTP/1.1 request head.
#[derive(Debug, Clone)]
pub struct HttpRequest {
    pub method: String,
    pub path: String,
    pub query: Option<String>,
    pub version: String,
    pub headers: Vec<(String, String)>,
}

impl HttpRequest {
    /// Returns the first header value matching `name` (ASCII case-insensitive).
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }

    /// Joins all header values matching `name` with `", "` (useful for multi-line
    /// `Connection` or `Upgrade` headers).
    pub fn header_joined(&self, name: &str) -> Option<String> {
        let mut out = String::new();
        for (k, v) in &self.headers {
            if k.eq_ignore_ascii_case(name) {
                if !out.is_empty() {
                    out.push_str(", ");
                }
                out.push_str(v);
            }
        }
        if out.is_empty() { None } else { Some(out) }
    }

    /// Counts how many headers match `name` (ASCII case-insensitive).
    pub fn header_count(&self, name: &str) -> usize {
        self.headers
            .iter()
            .filter(|(k, _)| k.eq_ignore_ascii_case(name))
            .count()
    }
}

/// Errors encountered while reading or parsing an HTTP/1.1 request head.
#[derive(Debug)]
pub enum HttpReadError {
    Io(io::Error),
    Closed,
    Shutdown,
    HeadersTooLarge,
    TooManyHeaders,
    MalformedRequest(&'static str),
    AllocationFailed,
}

impl fmt::Display for HttpReadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            HttpReadError::Io(e) => write!(f, "HTTP I/O error: {e}"),
            HttpReadError::Closed => write!(f, "connection closed before HTTP request"),
            HttpReadError::Shutdown => write!(f, "server shutting down"),
            HttpReadError::HeadersTooLarge => write!(f, "HTTP request headers exceed maximum size"),
            HttpReadError::TooManyHeaders => write!(f, "HTTP request contains too many headers"),
            HttpReadError::MalformedRequest(msg) => write!(f, "malformed HTTP request: {msg}"),
            HttpReadError::AllocationFailed => write!(f, "memory allocation failed"),
        }
    }
}

impl std::error::Error for HttpReadError {}

/// An outgoing HTTP/1.1 response.
#[derive(Debug, Clone)]
pub struct HttpResponse {
    pub status: u16,
    pub reason: &'static str,
    pub content_type: &'static str,
    pub body: Vec<u8>,
    pub extra_headers: Vec<(&'static str, String)>,
}

impl HttpResponse {
    /// Builds a JSON HTTP response with `Content-Type: application/json; charset=UTF-8`
    /// and `Cache-Control: no-cache`.
    pub fn json(status: u16, reason: &'static str, value: &JsonValue) -> Self {
        Self {
            status,
            reason,
            content_type: "application/json; charset=UTF-8",
            body: value.to_json_string().into_bytes(),
            extra_headers: Vec::new(),
        }
    }

    /// Builds a UTF-8 plain-text HTTP response with `Cache-Control: no-cache`.
    pub fn text(status: u16, reason: &'static str, body: impl Into<String>) -> Self {
        Self {
            status,
            reason,
            content_type: "text/plain; charset=UTF-8",
            body: body.into().into_bytes(),
            extra_headers: Vec::new(),
        }
    }

    pub fn with_header(mut self, name: &'static str, value: impl Into<String>) -> Self {
        self.extra_headers.push((name, value.into()));
        self
    }

    /// Writes the serialized HTTP/1.1 response to `writer` and flushes it.
    pub fn write_to<W: Write>(&self, writer: &mut W) -> io::Result<()> {
        let mut head = format!(
            "HTTP/1.1 {} {}\r\n\
             Content-Type: {}\r\n\
             Cache-Control: no-cache\r\n\
             Content-Length: {}\r\n\
             Connection: close\r\n",
            self.status,
            self.reason,
            self.content_type,
            self.body.len()
        );
        for (k, v) in &self.extra_headers {
            head.push_str(k);
            head.push_str(": ");
            head.push_str(v);
            head.push_str("\r\n");
        }
        head.push_str("\r\n");
        writer.write_all(head.as_bytes())?;
        if !self.body.is_empty() {
            writer.write_all(&self.body)?;
        }
        writer.flush()
    }
}

/// Routing decision produced for a validated HTTP request.
#[derive(Debug)]
pub enum HttpAction {
    Respond(HttpResponse),
    UpgradeBrowser { accept_key: String },
    UpgradePage { target_id: String, accept_key: String },
}

/// Target lifecycle side-effect triggered by a successful HTTP endpoint
/// (`PUT /json/new` or `/json/close/<id>`), consumed by the server to emit
/// `Target.*` events to subscribed browser WebSocket clients.
#[derive(Debug)]
pub(crate) enum HttpSideEffect {
    TargetCreated(TargetInfo),
    TargetClosed(String),
}

/// Returns `true` iff `host` is a strict loopback host (`localhost`, `127.0.0.1`,
/// or `[::1]`) with an optional valid non-zero TCP port.
///
/// Rejects arbitrary hostnames (e.g. `evil.com`, `localhost.evil.com`,
/// `127.0.0.1.evil.com`, `0.0.0.0`) to prevent DNS-rebinding attacks.
pub fn is_allowed_host(host: &str) -> bool {
    if host.is_empty() || host.len() > 255 {
        return false;
    }

    if let Some(rest) = host.strip_prefix('[') {
        let Some(end_bracket) = rest.find(']') else {
            return false;
        };
        let ip = &rest[..end_bracket];
        if ip != "::1" {
            return false;
        }
        let after = &rest[end_bracket + 1..];
        if after.is_empty() {
            return true;
        }
        let Some(port_str) = after.strip_prefix(':') else {
            return false;
        };
        return is_valid_port(port_str);
    }

    let (hostname, port_opt) = match host.split_once(':') {
        Some((h, p)) => (h, Some(p)),
        None => (host, None),
    };

    if let Some(port_str) = port_opt
        && !is_valid_port(port_str)
    {
        return false;
    }

    hostname.eq_ignore_ascii_case("localhost") || hostname == "127.0.0.1"
}

fn is_valid_port(s: &str) -> bool {
    if s.is_empty() || s.len() > 5 || !s.bytes().all(|b| b.is_ascii_digit()) {
        return false;
    }
    matches!(s.parse::<u16>(), Ok(p) if p > 0)
}

/// Returns `true` iff a request carrying `origin` (its `Origin` header, if
/// any) may use the server, following Chrome's `--remote-allow-origins`:
///
/// - no `Origin` header (CLI tools, Playwright, Node) is allowed;
/// - an `Origin` is allowed only if it is in `allowed_origins`, compared ASCII
///   case-insensitively and ignoring a trailing `/` in the configured entry,
///   or if `allowed_origins` contains `*`.
///
/// Web pages always send `Origin` on WebSocket handshakes and on cross-origin
/// `fetch`, so with the default empty list no page can drive the server.
pub fn is_allowed_origin(origin: Option<&str>, allowed_origins: &[String]) -> bool {
    let Some(origin) = origin else {
        return true;
    };
    let origin = origin.trim();
    allowed_origins.iter().any(|entry| {
        let entry = entry.trim();
        entry == "*" || {
            let entry = entry.strip_suffix('/').unwrap_or(entry);
            !entry.is_empty() && entry.eq_ignore_ascii_case(origin)
        }
    })
}

/// Reads an HTTP/1.1 request head from `reader`, consuming only bytes up to and
/// including the `\r\n\r\n` header terminator so any pipelined WebSocket frames
/// remain untouched in `reader`.
pub fn read_http_request<R: BufRead>(
    reader: &mut R,
    shutdown: Option<&AtomicBool>,
) -> Result<HttpRequest, HttpReadError> {
    let mut raw = Vec::new();

    loop {
        if let Some(flag) = shutdown
            && flag.load(Ordering::Acquire)
        {
            return Err(HttpReadError::Shutdown);
        }

        let buf = match reader.fill_buf() {
            Ok([]) => {
                if raw.is_empty() {
                    return Err(HttpReadError::Closed);
                }
                return Err(HttpReadError::MalformedRequest(
                    "unexpected EOF before end of HTTP headers",
                ));
            }
            Ok(b) => b,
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
                    return Err(HttpReadError::Shutdown);
                }
                continue;
            }
            Err(err) => return Err(HttpReadError::Io(err)),
        };

        let prev_len = raw.len();
        let remaining_budget = MAX_HEADER_BYTES.saturating_sub(prev_len);
        let probe_len = buf.len().min(remaining_budget.saturating_add(4));

        // Search for `\r\n\r\n` spanning the boundary between `raw` and `buf`.
        let mut combined_end: Option<usize> = None;
        let mut matched_consume = 0usize;
        for (idx, &byte) in buf[..probe_len].iter().enumerate() {
            let total_if_added = prev_len + idx + 1;
            if total_if_added > MAX_HEADER_BYTES {
                return Err(HttpReadError::HeadersTooLarge);
            }
            matched_consume = idx + 1;
            if byte == b'\n' && ends_with_crlf_crlf(&raw, &buf[..=idx]) {
                combined_end = Some(idx + 1);
                break;
            }
        }

        let take = combined_end.unwrap_or(matched_consume);
        raw.try_reserve(take)
            .map_err(|_| HttpReadError::AllocationFailed)?;
        raw.extend_from_slice(&buf[..take]);
        reader.consume(take);

        if combined_end.is_some() {
            break;
        }
        if raw.len() >= MAX_HEADER_BYTES {
            return Err(HttpReadError::HeadersTooLarge);
        }
    }

    parse_http_head(&raw)
}

fn ends_with_crlf_crlf(prefix: &[u8], suffix: &[u8]) -> bool {
    let total = prefix.len() + suffix.len();
    if total < 4 {
        return false;
    }
    let get = |pos: usize| -> u8 {
        if pos < prefix.len() {
            prefix[pos]
        } else {
            suffix[pos - prefix.len()]
        }
    };
    get(total - 4) == b'\r'
        && get(total - 3) == b'\n'
        && get(total - 2) == b'\r'
        && get(total - 1) == b'\n'
}

fn parse_http_head(raw: &[u8]) -> Result<HttpRequest, HttpReadError> {
    let text = std::str::from_utf8(raw)
        .map_err(|_| HttpReadError::MalformedRequest("HTTP headers must be valid UTF-8"))?;
    let trimmed = text
        .strip_suffix("\r\n\r\n")
        .ok_or(HttpReadError::MalformedRequest("missing header terminator"))?;

    let mut lines = trimmed.split("\r\n");
    let request_line = lines
        .next()
        .ok_or(HttpReadError::MalformedRequest("empty HTTP request"))?;

    let mut parts = request_line.split(' ');
    let method = parts
        .next()
        .filter(|s| !s.is_empty() && s.bytes().all(is_tchar))
        .ok_or(HttpReadError::MalformedRequest("invalid HTTP method"))?;
    let target = parts
        .next()
        .filter(|s| !s.is_empty())
        .ok_or(HttpReadError::MalformedRequest("missing request target"))?;
    let version = parts
        .next()
        .filter(|s| s.starts_with("HTTP/1."))
        .ok_or(HttpReadError::MalformedRequest("unsupported HTTP version"))?;
    if parts.next().is_some() {
        return Err(HttpReadError::MalformedRequest(
            "unexpected extra token in request line",
        ));
    }

    let (path, query) = match target.split_once('?') {
        Some((p, q)) => (p.to_owned(), Some(q.to_owned())),
        None => (target.to_owned(), None),
    };

    let mut headers = Vec::new();
    for line in lines {
        if headers.len() >= MAX_HEADERS {
            return Err(HttpReadError::TooManyHeaders);
        }
        let Some((name, val)) = line.split_once(':') else {
            return Err(HttpReadError::MalformedRequest("header missing ':'"));
        };
        if name.is_empty() || !name.bytes().all(is_tchar) {
            return Err(HttpReadError::MalformedRequest("invalid header name"));
        }
        let value = val.trim_matches(|c| c == ' ' || c == '\t');
        if value.bytes().any(|b| b == b'\r' || b == b'\n' || b == 0) {
            return Err(HttpReadError::MalformedRequest("invalid control byte in header"));
        }
        headers.push((name.to_owned(), value.to_owned()));
    }

    Ok(HttpRequest {
        method: method.to_owned(),
        path,
        query,
        version: version.to_owned(),
        headers,
    })
}

fn is_tchar(b: u8) -> bool {
    b.is_ascii_alphanumeric()
        || matches!(
            b,
            b'!' | b'#'
                | b'$'
                | b'%'
                | b'&'
                | b'\''
                | b'*'
                | b'+'
                | b'-'
                | b'.'
                | b'^'
                | b'_'
                | b'`'
                | b'|'
                | b'~'
        )
}

/// Routes a parsed HTTP request against CDP discovery endpoints and WebSocket
/// upgrade paths, enforcing loopback `Host` header validation first and then
/// refusing every request that carries an `Origin` header (no origins are
/// allow-listed; see [`route_request_with_origins`]).
pub fn route_request(
    req: &HttpRequest,
    port: u16,
    browser_id: &str,
    backend: &dyn CdpBackend,
) -> HttpAction {
    route_request_with_origins(req, port, browser_id, backend, &[])
}

/// [`route_request`] with an `Origin` allow-list (see [`is_allowed_origin`]).
pub fn route_request_with_origins(
    req: &HttpRequest,
    port: u16,
    browser_id: &str,
    backend: &dyn CdpBackend,
    allowed_origins: &[String],
) -> HttpAction {
    route_request_with_side_effects(req, port, browser_id, backend, allowed_origins).0
}

pub(crate) fn route_request_with_side_effects(
    req: &HttpRequest,
    port: u16,
    browser_id: &str,
    backend: &dyn CdpBackend,
    allowed_origins: &[String],
) -> (HttpAction, Option<HttpSideEffect>) {
    // 1. Strict DNS-rebinding defense: require exactly one loopback Host header.
    let host_count = req.header_count("Host");
    if host_count != 1 {
        return (
            HttpAction::Respond(HttpResponse::text(
                400,
                "Bad Request",
                "Missing or duplicate Host header.",
            )),
            None,
        );
    }
    let Some(host) = req.header("Host") else {
        return (
            HttpAction::Respond(HttpResponse::text(
                400,
                "Bad Request",
                "Missing Host header.",
            )),
            None,
        );
    };
    if !is_allowed_host(host) {
        return (
            HttpAction::Respond(HttpResponse::text(
                403,
                "Forbidden",
                "Host header is specified and is not an IP address or localhost.",
            )),
            None,
        );
    }

    // 2. Cross-site defence (Chrome's `--remote-allow-origins`): a request
    //    from a web page carries `Origin`; refuse it unless allow-listed, on
    //    the WebSocket upgrades and the HTTP endpoints alike.
    if req.header_count("Origin") > 1 {
        return (
            HttpAction::Respond(HttpResponse::text(
                400,
                "Bad Request",
                "Duplicate Origin header.",
            )),
            None,
        );
    }
    let origin = req.header("Origin");
    if !is_allowed_origin(origin, allowed_origins) {
        return (
            HttpAction::Respond(HttpResponse::text(
                403,
                "Forbidden",
                format!(
                    "Rejected an incoming request from the {} origin. Add it to the server's allowed origins to permit it.",
                    origin.unwrap_or_default()
                ),
            )),
            None,
        );
    }

    // 3. WebSocket upgrade endpoints:
    let browser_ws_path = format!("/devtools/browser/{browser_id}");
    if req.path == browser_ws_path {
        if req.method != "GET" {
            return (
                HttpAction::Respond(HttpResponse::text(
                    405,
                    "Method Not Allowed",
                    "Method Not Allowed",
                )),
                None,
            );
        }
        return (
            match validate_ws_upgrade(req) {
                Ok(accept_key) => HttpAction::UpgradeBrowser { accept_key },
                Err(resp) => HttpAction::Respond(resp),
            },
            None,
        );
    }

    if let Some(target_id) = req.path.strip_prefix("/devtools/page/") {
        if req.method != "GET" {
            return (
                HttpAction::Respond(HttpResponse::text(
                    405,
                    "Method Not Allowed",
                    "Method Not Allowed",
                )),
                None,
            );
        }
        if target_id.is_empty() || target_id.contains('/') {
            return (
                HttpAction::Respond(HttpResponse::text(404, "Not Found", "No such target")),
                None,
            );
        }
        let exists_and_exposed = backend
            .list_targets()
            .into_iter()
            .any(|t| t.is_exposed() && t.target_id == target_id);
        if !exists_and_exposed {
            return (
                HttpAction::Respond(HttpResponse::text(404, "Not Found", "No such target")),
                None,
            );
        }
        return (
            match validate_ws_upgrade(req) {
                Ok(accept_key) => HttpAction::UpgradePage {
                    target_id: target_id.to_owned(),
                    accept_key,
                },
                Err(resp) => HttpAction::Respond(resp),
            },
            None,
        );
    }

    // 4. CDP HTTP discovery endpoints (strip a single trailing '/' when
    //    `path.len() > 1` so clients like Playwright requesting
    //    `GET /json/version/` match cleanly while `/json/close/<id>` still
    //    extracts `<id>`):
    let normalized_path = if req.path.len() > 1 {
        req.path.strip_suffix('/').unwrap_or(req.path.as_str())
    } else {
        req.path.as_str()
    };
    match normalized_path {
        "/json/version" => {
            if req.method != "GET" {
                return (
                    HttpAction::Respond(HttpResponse::text(
                        405,
                        "Method Not Allowed",
                        "Method Not Allowed",
                    )),
                    None,
                );
            }
            let ws_url = format!("ws://127.0.0.1:{port}/devtools/browser/{browser_id}");
            let body = backend.browser_version().to_http_version_json(&ws_url);
            (HttpAction::Respond(HttpResponse::json(200, "OK", &body)), None)
        }
        "/json" | "/json/list" => {
            if req.method != "GET" {
                return (
                    HttpAction::Respond(HttpResponse::text(
                        405,
                        "Method Not Allowed",
                        "Method Not Allowed",
                    )),
                    None,
                );
            }
            let targets: Vec<JsonValue> = backend
                .list_targets()
                .into_iter()
                .filter(|t| t.is_exposed())
                .map(|t| t.to_http_target_json(port))
                .collect();
            (
                HttpAction::Respond(HttpResponse::json(200, "OK", &JsonValue::Array(targets))),
                None,
            )
        }
        "/json/new" => {
            // Opening a target changes state, so as in Chrome only PUT is
            // accepted: a cross-site page can make a GET without `Origin`
            // (`<img src>`), but not a PUT.
            if req.method != "PUT" {
                return (
                    HttpAction::Respond(
                        HttpResponse::text(
                            405,
                            "Method Not Allowed",
                            format!(
                                "Using unsafe HTTP verb {} to invoke /json/new. This action supports only PUT verb.",
                                req.method
                            ),
                        )
                        .with_header("Allow", "PUT"),
                    ),
                    None,
                );
            }
            let url = match req.query.as_deref() {
                None | Some("") => "about:blank".to_owned(),
                Some(q) => decode_new_target_url(q),
            };
            match backend.create_target(&url) {
                Ok(target) => {
                    if !target.is_exposed() {
                        return (
                            HttpAction::Respond(HttpResponse::text(
                                403,
                                "Forbidden",
                                "Internal targets cannot be exposed over CDP",
                            )),
                            None,
                        );
                    }
                    let resp = HttpResponse::json(200, "OK", &target.to_http_target_json(port));
                    (
                        HttpAction::Respond(resp),
                        Some(HttpSideEffect::TargetCreated(target)),
                    )
                }
                Err(err) => (
                    HttpAction::Respond(HttpResponse::json(
                        500,
                        "Internal Server Error",
                        &err.to_json(),
                    )),
                    None,
                ),
            }
        }
        "/json/protocol" => {
            if req.method != "GET" {
                return (
                    HttpAction::Respond(HttpResponse::text(
                        405,
                        "Method Not Allowed",
                        "Method Not Allowed",
                    )),
                    None,
                );
            }
            (
                HttpAction::Respond(HttpResponse::json(200, "OK", &protocol_descriptor_json())),
                None,
            )
        }
        path => {
            if let Some(target_id) = path.strip_prefix("/json/close/") {
                if !matches!(req.method.as_str(), "GET" | "PUT" | "DELETE") {
                    return (
                        HttpAction::Respond(HttpResponse::text(
                            405,
                            "Method Not Allowed",
                            "Method Not Allowed",
                        )),
                        None,
                    );
                }
                if target_id.is_empty() || target_id.contains('/') {
                    return (
                        HttpAction::Respond(HttpResponse::text(
                            404,
                            "Not Found",
                            format!("No such target id: {target_id}"),
                        )),
                        None,
                    );
                }
                // Refuse to close internal browser UI targets.
                let is_hidden_internal = backend
                    .list_targets()
                    .into_iter()
                    .any(|t| t.target_id == target_id && !t.is_exposed());
                if is_hidden_internal {
                    return (
                        HttpAction::Respond(HttpResponse::text(
                            404,
                            "Not Found",
                            format!("No such target id: {target_id}"),
                        )),
                        None,
                    );
                }
                return match backend.close_target(target_id) {
                    Ok(true) => (
                        HttpAction::Respond(HttpResponse::text(200, "OK", "Target is closing")),
                        Some(HttpSideEffect::TargetClosed(target_id.to_owned())),
                    ),
                    Ok(false) => (
                        HttpAction::Respond(HttpResponse::text(
                            404,
                            "Not Found",
                            format!("No such target id: {target_id}"),
                        )),
                        None,
                    ),
                    Err(err) => (
                        HttpAction::Respond(HttpResponse::text(
                            500,
                            "Internal Server Error",
                            err.message,
                        )),
                        None,
                    ),
                };
            }
            (
                HttpAction::Respond(HttpResponse::text(404, "Not Found", "Not Found")),
                None,
            )
        }
    }
}

fn validate_ws_upgrade(req: &HttpRequest) -> Result<String, HttpResponse> {
    if req.version != "HTTP/1.1" {
        return Err(HttpResponse::text(
            400,
            "Bad Request",
            "WebSocket upgrade requires HTTP/1.1",
        ));
    }
    let upgrade = req.header_joined("Upgrade");
    let connection = req.header_joined("Connection");
    let version = req.header("Sec-WebSocket-Version");
    let key = req.header("Sec-WebSocket-Key");

    match validate_upgrade_headers(
        upgrade.as_deref(),
        connection.as_deref(),
        version,
        key,
    ) {
        Ok(accept) => Ok(accept),
        Err(HandshakeError::UnsupportedVersion(_)) => Err(HttpResponse::text(
            426,
            "Upgrade Required",
            "Sec-WebSocket-Version 13 required",
        )
        .with_header("Sec-WebSocket-Version", "13")),
        Err(err) => Err(HttpResponse::text(400, "Bad Request", err.to_string())),
    }
}

fn decode_new_target_url(query: &str) -> String {
    // Clients like `cdp-probe.mjs` pass raw URLs (`/json/new?http://127.0.0.1/?x=1`),
    // while others pass percent-encoded URLs (`/json/new?https%3A%2F%2Fexample.com`).
    if query.contains(':') {
        return query.to_owned();
    }
    let bytes = query.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            decoded.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        decoded.push(bytes[i]);
        i += 1;
    }
    String::from_utf8(decoded).unwrap_or_else(|_| query.to_owned())
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::protocol::{MockBackend, TargetInfo};
    use std::io::BufReader;

    #[test]
    fn host_header_dns_rebinding_protection() {
        for allowed in [
            "127.0.0.1",
            "127.0.0.1:9222",
            "localhost",
            "LOCALHOST:9222",
            "LocalHost:1",
            "[::1]",
            "[::1]:9222",
        ] {
            assert!(is_allowed_host(allowed), "expected allowed: {allowed}");
        }

        for rejected in [
            "",
            "evil.com",
            "evil.com:9222",
            "127.0.0.1.evil.com",
            "127.0.0.1.evil.com:9222",
            "localhost.evil.com:9222",
            "0.0.0.0:9222",
            "127.0.0.2:9222",
            "[::2]:9222",
            "[::1]:0",
            "127.0.0.1:0",
            "127.0.0.1:99999",
            "127.0.0.1:abc",
            "127.0.0.1:9222@evil.com",
            "127.0.0.1:9222/path",
            "localhost:",
        ] {
            assert!(!is_allowed_host(rejected), "expected rejected: {rejected}");
        }
    }

    #[test]
    fn http_parser_preserves_pipelined_ws_bytes() {
        let raw = b"GET /devtools/browser/abc HTTP/1.1\r\n\
Host: 127.0.0.1:9222\r\n\
Upgrade: websocket\r\n\
Connection: Upgrade\r\n\
Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\
Sec-WebSocket-Version: 13\r\n\
\r\n\
\x81\x80\x01\x02\x03\x04";

        let mut reader = BufReader::new(&raw[..]);
        let req = read_http_request(&mut reader, None).unwrap();
        assert_eq!(req.method, "GET");
        assert_eq!(req.path, "/devtools/browser/abc");
        assert_eq!(req.header("Host"), Some("127.0.0.1:9222"));

        // Exact 6 WebSocket bytes must remain unconsumed in the BufReader.
        let mut rest = Vec::new();
        std::io::Read::read_to_end(&mut reader, &mut rest).unwrap();
        assert_eq!(rest, b"\x81\x80\x01\x02\x03\x04");
    }

    #[test]
    fn route_rejects_evil_host_and_hides_internal_targets() {
        let backend = MockBackend::with_targets(vec![
            TargetInfo::page("p1", "Home", "https://example.com"),
            TargetInfo::internal_ui("ui-toolbar", "Feather UI", "feather://toolbar"),
        ]);

        let evil_req = HttpRequest {
            method: "GET".to_owned(),
            path: "/json/list".to_owned(),
            query: None,
            version: "HTTP/1.1".to_owned(),
            headers: vec![("Host".to_owned(), "attacker.example:9222".to_owned())],
        };
        match route_request(&evil_req, 9222, "b1", &backend) {
            HttpAction::Respond(resp) => assert_eq!(resp.status, 403),
            other => panic!("expected 403, got {other:?}"),
        }

        let good_req = HttpRequest {
            method: "GET".to_owned(),
            path: "/json/list".to_owned(),
            query: None,
            version: "HTTP/1.1".to_owned(),
            headers: vec![("Host".to_owned(), "127.0.0.1:9222".to_owned())],
        };
        match route_request(&good_req, 9222, "b1", &backend) {
            HttpAction::Respond(resp) => {
                assert_eq!(resp.status, 200);
                let json = JsonValue::parse(std::str::from_utf8(&resp.body).unwrap()).unwrap();
                let arr = json.as_array().unwrap();
                assert_eq!(arr.len(), 1);
                assert_eq!(arr[0].get("id").and_then(JsonValue::as_str), Some("p1"));
            }
            other => panic!("expected 200 list, got {other:?}"),
        }

        // Direct WS connection to internal UI target must be 404.
        let ui_ws_req = HttpRequest {
            method: "GET".to_owned(),
            path: "/devtools/page/ui-toolbar".to_owned(),
            query: None,
            version: "HTTP/1.1".to_owned(),
            headers: vec![
                ("Host".to_owned(), "127.0.0.1:9222".to_owned()),
                ("Upgrade".to_owned(), "websocket".to_owned()),
                ("Connection".to_owned(), "Upgrade".to_owned()),
                ("Sec-WebSocket-Version".to_owned(), "13".to_owned()),
                (
                    "Sec-WebSocket-Key".to_owned(),
                    "dGhlIHNhbXBsZSBub25jZQ==".to_owned(),
                ),
            ],
        };
        match route_request(&ui_ws_req, 9222, "b1", &backend) {
            HttpAction::Respond(resp) => assert_eq!(resp.status, 404),
            other => panic!("expected 404 for internal UI target, got {other:?}"),
        }
    }

    fn request(method: &str, path: &str, headers: &[(&str, &str)]) -> HttpRequest {
        let (path, query) = match path.split_once('?') {
            Some((p, q)) => (p.to_owned(), Some(q.to_owned())),
            None => (path.to_owned(), None),
        };
        HttpRequest {
            method: method.to_owned(),
            path,
            query,
            version: "HTTP/1.1".to_owned(),
            headers: headers
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect(),
        }
    }

    fn status(action: HttpAction) -> u16 {
        match action {
            HttpAction::Respond(resp) => resp.status,
            HttpAction::UpgradeBrowser { .. } | HttpAction::UpgradePage { .. } => 101,
        }
    }

    #[test]
    fn origin_allow_list_semantics() {
        let none: Vec<String> = Vec::new();
        assert!(is_allowed_origin(None, &none));
        assert!(!is_allowed_origin(Some("https://evil.example"), &none));
        assert!(!is_allowed_origin(Some("null"), &none));
        assert!(!is_allowed_origin(Some(""), &none));

        let list = vec!["http://localhost:3000/".to_owned(), String::new()];
        assert!(is_allowed_origin(Some("http://localhost:3000"), &list));
        assert!(is_allowed_origin(Some("HTTP://LocalHost:3000"), &list));
        assert!(!is_allowed_origin(Some("http://localhost:3001"), &list));
        assert!(!is_allowed_origin(Some("http://localhost:3000.evil.example"), &list));
        assert!(!is_allowed_origin(Some(""), &list), "empty entries match nothing");

        let all = vec!["*".to_owned()];
        assert!(is_allowed_origin(Some("https://anything.example"), &all));
    }

    #[test]
    fn route_refuses_foreign_origin_and_get_json_new() {
        let backend = MockBackend::with_targets(vec![TargetInfo::page("p1", "Home", "https://example.com")]);
        let host = ("Host", "127.0.0.1:9222");
        let evil = ("Origin", "https://evil.example");
        let ws = [
            ("Upgrade", "websocket"),
            ("Connection", "Upgrade"),
            ("Sec-WebSocket-Version", "13"),
            ("Sec-WebSocket-Key", "dGhlIHNhbXBsZSBub25jZQ=="),
        ];
        let mut ws_evil = vec![host, evil];
        ws_evil.extend(ws);
        let mut ws_plain = vec![host];
        ws_plain.extend(ws);

        for path in ["/devtools/page/p1", "/devtools/browser/b1"] {
            let req = request("GET", path, &ws_evil);
            assert_eq!(status(route_request(&req, 9222, "b1", &backend)), 403, "{path}");
            let req = request("GET", path, &ws_plain);
            assert_eq!(status(route_request(&req, 9222, "b1", &backend)), 101, "{path}");
        }
        let req = request("GET", "/json/list", &[host, evil]);
        assert_eq!(status(route_request(&req, 9222, "b1", &backend)), 403);

        let allowed = vec!["https://evil.example".to_owned()];
        let req = request("GET", "/devtools/page/p1", &ws_evil);
        assert_eq!(
            status(route_request_with_origins(&req, 9222, "b1", &backend, &allowed)),
            101
        );

        let req = request("GET", "/json/new?https://example.org", &[host]);
        assert_eq!(status(route_request(&req, 9222, "b1", &backend)), 405);
        assert_eq!(backend.list_targets().len(), 1, "GET must not open a target");
        let req = request("PUT", "/json/new?https://example.org", &[host]);
        assert_eq!(status(route_request(&req, 9222, "b1", &backend)), 200);
        assert_eq!(backend.list_targets().len(), 2);
    }

    #[test]
    fn route_tolerates_trailing_slash_on_json_endpoints() {
        let backend = MockBackend::with_targets(vec![
            TargetInfo::page("p1", "Home", "https://example.com"),
            TargetInfo::internal_ui("ui-toolbar", "Feather UI", "feather://toolbar"),
        ]);
        let host = ("Host", "127.0.0.1:9222");

        // GET /json/version/ (sent by Playwright connectOverCDP)
        let req = request("GET", "/json/version/", &[host]);
        match route_request(&req, 9222, "b1", &backend) {
            HttpAction::Respond(resp) => {
                assert_eq!(resp.status, 200);
                let json = JsonValue::parse(std::str::from_utf8(&resp.body).unwrap()).unwrap();
                assert_eq!(
                    json.get("Protocol-Version").and_then(JsonValue::as_str),
                    Some("1.3")
                );
                assert_eq!(
                    json.get("webSocketDebuggerUrl").and_then(JsonValue::as_str),
                    Some("ws://127.0.0.1:9222/devtools/browser/b1")
                );
            }
            other => panic!("expected 200 version, got {other:?}"),
        }

        // GET /json/ and GET /json/list/ return exposed targets only
        for path in ["/json/", "/json/list/"] {
            let req = request("GET", path, &[host]);
            match route_request(&req, 9222, "b1", &backend) {
                HttpAction::Respond(resp) => {
                    assert_eq!(resp.status, 200, "{path}");
                    let json = JsonValue::parse(std::str::from_utf8(&resp.body).unwrap()).unwrap();
                    let arr = json.as_array().unwrap();
                    assert_eq!(arr.len(), 1);
                    assert_eq!(arr[0].get("id").and_then(JsonValue::as_str), Some("p1"));
                }
                other => panic!("expected 200 list for {path}, got {other:?}"),
            }
        }

        // GET /json/protocol/ advertises Browser.setDownloadBehavior
        let req = request("GET", "/json/protocol/", &[host]);
        match route_request(&req, 9222, "b1", &backend) {
            HttpAction::Respond(resp) => {
                assert_eq!(resp.status, 200);
                let json = JsonValue::parse(std::str::from_utf8(&resp.body).unwrap()).unwrap();
                let domains = json.get("domains").and_then(JsonValue::as_array).unwrap();
                let browser = domains
                    .iter()
                    .find(|d| d.get("domain").and_then(JsonValue::as_str) == Some("Browser"))
                    .unwrap();
                let cmds = browser.get("commands").and_then(JsonValue::as_array).unwrap();
                assert!(
                    cmds.iter().any(|c| {
                        c.get("name").and_then(JsonValue::as_str) == Some("setDownloadBehavior")
                    }),
                    "expected Browser.setDownloadBehavior in /json/protocol/"
                );
            }
            other => panic!("expected 200 protocol, got {other:?}"),
        }

        // /json/new/ still enforces PUT and opens a target
        let req = request("GET", "/json/new/?https://example.org", &[host]);
        assert_eq!(status(route_request(&req, 9222, "b1", &backend)), 405);
        let req = request("PUT", "/json/new/?https://example.org", &[host]);
        let created_id = match route_request(&req, 9222, "b1", &backend) {
            HttpAction::Respond(resp) => {
                assert_eq!(resp.status, 200);
                let json = JsonValue::parse(std::str::from_utf8(&resp.body).unwrap()).unwrap();
                json.get("id").and_then(JsonValue::as_str).unwrap().to_owned()
            }
            other => panic!("expected 200 /json/new/, got {other:?}"),
        };

        // /json/close/<id> still extracts <id> without breaking, while bare /json/close/ is 404
        assert_eq!(
            status(route_request(
                &request("GET", "/json/close/", &[host]),
                9222,
                "b1",
                &backend,
            )),
            404
        );
        assert_eq!(
            status(route_request(
                &request("GET", &format!("/json/close/{created_id}"), &[host]),
                9222,
                "b1",
                &backend,
            )),
            200
        );

        // Double trailing slash is not matched and security guards still apply
        assert_eq!(
            status(route_request(
                &request("GET", "/json/version//", &[host]),
                9222,
                "b1",
                &backend,
            )),
            404
        );
        assert_eq!(
            status(route_request(
                &request("GET", "/json/version/", &[("Host", "evil.example:9222")]),
                9222,
                "b1",
                &backend,
            )),
            403
        );
        assert_eq!(
            status(route_request(
                &request(
                    "GET",
                    "/json/version/",
                    &[host, ("Origin", "https://evil.example")],
                ),
                9222,
                "b1",
                &backend,
            )),
            403
        );
    }
}
