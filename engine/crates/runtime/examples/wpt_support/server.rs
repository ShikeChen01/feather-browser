//! The runner's stand-in for `wptserve`: an in-process
//! [`Transport`](feather_fetch::Transport) for the test hosts
//! (`web-platform.test`, its `www*` subdomains and `not-web-platform.test`,
//! ports 8000/8001/8443/8444). It serves the checkout's files with their
//! `.headers` files, `.sub.` substitutions and the `pipe=` options
//! `header`, `status` and `sub`; generates the `.any.html` /
//! `.window.html` pages of `.js` tests; and answers the Python handlers
//! the fetch, XHR, EventSource and CORS tests use most, ported to Rust.
//! Anything else that would need Python is a 500.
//!
//! [`Sockets`] does the same for WebSockets: the `echo`, `remote-close`,
//! handshake and protocol handlers, in process.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use feather_fetch::Transport;
use feather_net::{Error, Request, Response};
use feather_runtime::{Socket, SocketConnector, SocketEvent, SocketEvents};

pub const HOST: &str = "web-platform.test";

/// A parsed request.
pub struct Req<'a> {
    pub method: &'a str,
    pub scheme: String,
    /// `host:port`.
    pub authority: String,
    pub path: String,
    pub query: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Req<'_> {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
    }

    pub fn get(&self, name: &str) -> Option<String> {
        query_pairs(&self.query).into_iter().find(|(k, _)| k == name).map(|(_, v)| v)
    }

    fn has(&self, name: &str) -> bool {
        self.get(name).is_some()
    }

    fn url(&self) -> String {
        if self.query.is_empty() {
            format!("{}://{}{}", self.scheme, self.authority, self.path)
        } else {
            format!("{}://{}{}?{}", self.scheme, self.authority, self.path, self.query)
        }
    }

    fn dir(&self) -> String {
        match self.path.rfind('/') {
            Some(i) => self.path[..=i].to_string(),
            None => "/".into(),
        }
    }
}

/// `application/x-www-form-urlencoded` pairs.
pub fn query_pairs(query: &str) -> Vec<(String, String)> {
    query
        .split('&')
        .filter(|p| !p.is_empty())
        .map(|p| {
            let (k, v) = p.split_once('=').unwrap_or((p, ""));
            (form_decode(k), form_decode(v))
        })
        .collect()
}

fn form_decode(s: &str) -> String {
    let bytes = percent_decode_bytes(&s.replace('+', " "));
    String::from_utf8_lossy(&bytes).into_owned()
}

pub fn percent_decode_bytes(s: &str) -> Vec<u8> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && let (Some(x), Some(y)) = (hex(b.get(i + 1)), hex(b.get(i + 2)))
        {
            out.push(x * 16 + y);
            i += 3;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    out
}

fn hex(b: Option<&u8>) -> Option<u8> {
    match b? {
        b @ b'0'..=b'9' => Some(b - b'0'),
        b @ b'a'..=b'f' => Some(b - b'a' + 10),
        b @ b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

fn url_encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else if b == b' ' {
            out.push('+');
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// What a handler answers.
pub struct Answer {
    pub status: u16,
    pub text: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Answer {
    fn new(status: u16, headers: &[(&str, &str)], body: impl Into<Vec<u8>>) -> Answer {
        Answer {
            status,
            text: feather_fetch::reason_phrase(status).to_string(),
            headers: headers.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
            body: body.into(),
        }
    }

    fn header(mut self, name: &str, value: &str) -> Answer {
        self.headers.push((name.into(), value.into()));
        self
    }

    fn set_header(&mut self, name: &str, value: &str) {
        self.headers.retain(|(k, _)| !k.eq_ignore_ascii_case(name));
        self.headers.push((name.into(), value.into()));
    }
}

fn not_found() -> Answer {
    Answer::new(404, &[("Content-Type", "text/plain")], "404 Not Found")
}

/// The pieces of the runner the server needs.
pub struct Config {
    pub root: PathBuf,
    /// Replacement bodies for paths (`/resources/testharnessreport.js`).
    pub replace: Vec<(&'static str, &'static str)>,
    pub cache: Arc<Mutex<HashMap<String, Arc<Vec<u8>>>>>,
}

/// One test's server: the shared files, its own stash.
pub struct Server {
    config: Arc<Config>,
    stash: Mutex<HashMap<String, HashMap<String, String>>>,
}

impl Server {
    pub fn new(config: Arc<Config>) -> Server {
        Server { config, stash: Mutex::new(HashMap::new()) }
    }

    fn stash_take(&self, key: &str) -> Option<HashMap<String, String>> {
        self.stash.lock().ok()?.remove(key)
    }

    fn stash_put(&self, key: &str, value: HashMap<String, String>) {
        if let Ok(mut s) = self.stash.lock()
            && s.len() < 10_000
        {
            s.insert(key.to_string(), value);
        }
    }

    /// Answers a request for `url` directly (the runner's page load).
    pub fn get(&self, url: &str) -> Option<Answer> {
        let request = Request::new("GET", url);
        let req = parse(&request)?;
        Some(self.answer(&req))
    }

    fn answer(&self, req: &Req<'_>) -> Answer {
        let path = String::from_utf8_lossy(&percent_decode_bytes(&req.path)).into_owned();
        if let Some((_, body)) = self.config.replace.iter().find(|(p, _)| *p == path) {
            return Answer::new(200, &[("Content-Type", "text/javascript")], body.as_bytes());
        }
        if path.split('/').any(|p| p == "..") {
            return not_found();
        }
        if path.ends_with(".py") {
            return self.handler(req, &path);
        }
        let rel = path.trim_start_matches('/');
        let file = self.config.root.join(rel);
        let mut answer = if file.is_file() {
            match self.read(rel, &file) {
                Some(bytes) => Answer::new(200, &[("Content-Type", content_type(rel))], bytes),
                None => not_found(),
            }
        } else if let Some(page) = generated_page(&self.config.root, rel) {
            Answer::new(200, &[("Content-Type", "text/html; charset=utf-8")], page)
        } else {
            return not_found();
        };
        // The `.headers` files: the directory's, then the file's (`.sub.headers`
        // with substitutions).
        let dir_headers = file.parent().map(|d| d.join("__dir__.headers"));
        let own = [".headers", ".sub.headers"].map(|s| Some(PathBuf::from(format!("{}{s}", file.display()))));
        for h in std::iter::once(dir_headers).chain(own).flatten() {
            if let Ok(text) = std::fs::read_to_string(&h) {
                let text = if h.to_string_lossy().contains(".sub.") { substitute(&text, req) } else { text };
                for line in text.lines() {
                    if let Some((k, v)) = line.split_once(':') {
                        let (k, v) = (k.trim(), v.trim());
                        if k.eq_ignore_ascii_case("content-type") {
                            answer.set_header(k, v);
                        } else if !k.is_empty() {
                            answer.headers.push((k.to_string(), v.to_string()));
                        }
                    }
                }
            }
        }
        let mut sub = rel.contains(".sub.");
        if let Some(pipe) = req.get("pipe") {
            for step in split_unescaped(&pipe, '|') {
                let step = step.trim();
                let (name, args) = match step.find('(') {
                    Some(i) if step.ends_with(')') => (&step[..i], split_unescaped(&step[i + 1..step.len() - 1], ',')),
                    _ => (step, Vec::new()),
                };
                match name {
                    "sub" => sub = true,
                    "status" => {
                        if let Some(code) = args.first().and_then(|c| c.trim().parse().ok()) {
                            answer.status = code;
                            answer.text = feather_fetch::reason_phrase(code).into();
                        }
                    }
                    "header" if args.len() >= 2 => {
                        let append = args.get(2).is_some_and(|a| a.trim().eq_ignore_ascii_case("true"));
                        if append {
                            answer.headers.push((args[0].clone(), args[1].clone()));
                        } else {
                            answer.set_header(&args[0], &args[1]);
                        }
                    }
                    "slice" => {
                        let n = answer.body.len() as i64;
                        let at = |i: usize, d: i64| -> usize {
                            let v = args.get(i).and_then(|a| a.trim().parse::<i64>().ok()).unwrap_or(d);
                            (if v < 0 { n + v } else { v }).clamp(0, n) as usize
                        };
                        let (a, b) = (at(0, 0), at(1, n));
                        answer.body = if a < b { answer.body[a..b].to_vec() } else { Vec::new() };
                    }
                    _ => {}
                }
            }
        }
        if sub {
            let text = String::from_utf8_lossy(&answer.body).into_owned();
            answer.body = substitute(&text, req).into_bytes();
        }
        answer
    }

    fn read(&self, rel: &str, file: &Path) -> Option<Vec<u8>> {
        let shared = rel.starts_with("resources/") || rel.starts_with("common/");
        if shared
            && let Ok(cache) = self.config.cache.lock()
            && let Some(b) = cache.get(rel)
        {
            return Some(b.as_ref().clone());
        }
        let bytes = std::fs::read(file).ok()?;
        if shared && let Ok(mut cache) = self.config.cache.lock() {
            cache.insert(rel.to_string(), Arc::new(bytes.clone()));
        }
        Some(bytes)
    }

    /// The Python handlers, by path (then by file name).
    fn handler(&self, req: &Req<'_>, path: &str) -> Answer {
        let name = path.rsplit('/').next().unwrap_or(path);
        let in_dir = |d: &str| path.starts_with(d);
        let cors_star: &[(&str, &str)] = &[("Access-Control-Allow-Origin", "*")];
        let origin = req.header("Origin").map(str::to_string);
        let echo_origin = || origin.clone().unwrap_or_else(|| "*".into());
        let first = |k: &str, d: &str| req.get(k).unwrap_or_else(|| d.to_string());
        let request_info = |mut a: Answer| {
            a.headers.push(("X-Request-Method".into(), req.method.into()));
            a.headers.push(("X-Request-Content-Length".into(), req.header("Content-Length").unwrap_or("NO").into()));
            a.headers.push(("X-Request-Content-Type".into(), req.header("Content-Type").unwrap_or("NO").into()));
            a
        };
        match name {
            "redirect.py" if in_dir("/xhr/") => {
                let code: u16 = first("code", "302").parse().unwrap_or(302);
                if let Some(ms) = req.get("delay") {
                    sleep_ms(&ms);
                }
                if req.has("followed") {
                    return Answer::new(200, &[("Content:Type", "text/plain")], "MAGIC HAPPENED");
                }
                let mut location = req.get("location").unwrap_or_else(|| format!("{}?followed", req.path));
                if location.starts_with("redirect.py") {
                    location.push_str(&format!("&code={code}"));
                }
                let mut a = Answer::new(code, &[("Location", &location)], "TEST");
                a.text = "WEBSRT MARKETING".into();
                a
            }
            "redirect.py" => self.redirect(req),
            "inspect-headers.py" if in_dir("/xhr/") => {
                let mut a = Answer::new(200, &[], Vec::new());
                if req.has("cors") {
                    for (k, v) in [
                        ("Access-Control-Allow-Origin", "*"),
                        ("Access-Control-Allow-Credentials", "true"),
                        ("Access-Control-Allow-Methods", "GET, POST, PUT, FOO"),
                        ("Access-Control-Allow-Headers", "x-test, x-foo"),
                        ("Access-Control-Expose-Headers", "x-request-method, x-request-content-type, x-request-query, x-request-content-length"),
                    ] {
                        a = a.header(k, v);
                    }
                }
                a = a.header("content-type", "text/plain");
                let filter_value = first("filter_value", "");
                let filter_name = first("filter_name", "").to_ascii_lowercase();
                let mut out = String::new();
                for (k, v) in &req.headers {
                    if !filter_value.is_empty() {
                        if *v == filter_value {
                            out.push_str(&format!("{k},"));
                        }
                    } else if k.to_ascii_lowercase() == filter_name {
                        out.push_str(&format!("{k}: {v}\n"));
                    }
                }
                a.body = out.into_bytes();
                a
            }
            "inspect-headers.py" => {
                let mut a = Answer::new(200, &[], Vec::new());
                let checked: Vec<String> = req.get("headers").map(|h| h.split('|').map(str::to_string).collect()).unwrap_or_default();
                for h in &checked {
                    if let Some(v) = req.header(h) {
                        a.headers.push((format!("x-request-{h}"), v.to_string()));
                    }
                }
                if req.has("cors") {
                    a = a.header("Access-Control-Allow-Origin", &echo_origin());
                    a = a.header("Access-Control-Allow-Credentials", "true");
                    a = a.header("Access-Control-Allow-Methods", "GET, POST, HEAD");
                    let exposed: Vec<String> = checked.iter().map(|h| format!("x-request-{h}")).collect();
                    a = a.header("Access-Control-Expose-Headers", &exposed.join(", "));
                    let allow = req.get("allow_headers").unwrap_or_else(|| req.headers.iter().map(|(k, _)| k.to_ascii_lowercase()).collect::<Vec<_>>().join(", "));
                    a = a.header("Access-Control-Allow-Headers", &allow);
                }
                a.header("content-type", "text/plain")
            }
            "preflight.py" => self.preflight(req),
            "status.py" => {
                let code: u16 = first("code", "200").parse().unwrap_or(200);
                let mut a = Answer::new(code, &[("Content-Type", &first("type", "")), ("X-Request-Method", req.method)], first("content", ""));
                a.text = first("text", "OMG");
                a
            }
            "method.py" => {
                let mut a = Answer::new(200, &[], req.body.clone());
                if req.has("cors") {
                    for (k, v) in [
                        ("Access-Control-Allow-Origin", "*"),
                        ("Access-Control-Allow-Credentials", "true"),
                        ("Access-Control-Allow-Methods", "GET, POST, PUT, FOO"),
                        ("Access-Control-Allow-Headers", "x-test, x-foo"),
                        ("Access-Control-Expose-Headers", "x-request-method"),
                    ] {
                        a = a.header(k, v);
                    }
                }
                a = a.header("x-request-method", req.method);
                for h in ["Content-Type", "Content-Length", "Content-Encoding", "Content-Language", "Content-Location"] {
                    a = a.header(&format!("x-request-{}", h.to_ascii_lowercase()), req.header(h).unwrap_or("NO"));
                }
                a
            }
            "echo-content.py" => request_info(Answer::new(200, &[("Content-Type", "text/plain")], req.body.clone())),
            "content.py" => {
                let ctype = match req.get("response_charset_label") {
                    Some(l) => format!("text/plain;charset={l}"),
                    None => "text/plain".into(),
                };
                let content = req.get("content").map(String::into_bytes).unwrap_or_else(|| req.body.clone());
                let a = Answer::new(200, &[("Content-type", &ctype)], content);
                let q = if req.query.is_empty() { "NO".to_string() } else { req.query.clone() };
                request_info(a).header("X-Request-Query", &q)
            }
            "delay.py" => {
                sleep_ms(&first("ms", "500"));
                Answer::new(200, &[("Access-Control-Allow-Origin", "*"), ("Access-Control-Allow-Methods", "YO"), ("Content-type", "text/plain")], "TEST_DELAY")
            }
            "corsenabled.py" => {
                let mut a = Answer::new(200, &[
                    ("Access-Control-Allow-Origin", "*"),
                    ("Access-Control-Allow-Credentials", "true"),
                    ("Access-Control-Allow-Methods", "GET, POST, PUT, FOO"),
                    ("Access-Control-Allow-Headers", "x-test, x-foo"),
                    ("Access-Control-Expose-Headers", "x-request-method, x-request-content-type, x-request-query, x-request-content-length, x-request-data"),
                ], "Test");
                if req.has("safelist_content_type") {
                    a = a.header("Access-Control-Allow-Headers", "content-type");
                }
                let q = if req.query.is_empty() { "NO".to_string() } else { req.query.clone() };
                let data = String::from_utf8_lossy(&req.body).into_owned();
                request_info(a).header("X-Request-Query", &q).header("X-Request-Data", &data)
            }
            "headers.py" if in_dir("/xhr/") => Answer::new(200, &[
                ("Content-Type", "text/plain"),
                ("X-Custom-Header", "test"),
                ("Set-Cookie", "test"),
                ("Set-Cookie2", "test"),
                ("X-Custom-Header-Empty", ""),
                ("X-Custom-Header-Comma", "1"),
                ("X-Custom-Header-Comma", "2"),
                ("X-Custom-Header-Bytes", "\u{e2}\u{80}\u{a6}"),
            ], "TEST"),
            "access-control-basic-allow.py" => Answer::new(200, &[
                ("Content-Type", "text/plain"),
                ("Access-Control-Allow-Credentials", "true"),
                ("Access-Control-Allow-Origin", req.header("origin").unwrap_or("")),
            ], "PASS: Cross-domain access allowed."),
            "access-control-basic-allow-star.py" => Answer::new(200, &[("Content-Type", "text/plain"), ("Access-Control-Allow-Origin", "*")], "PASS: Cross-domain access allowed."),
            "requri.py" => {
                if req.has("full") {
                    Answer::new(200, &[], req.url())
                } else {
                    let p = if req.query.is_empty() { req.path.clone() } else { format!("{}?{}", req.path, req.query) };
                    Answer::new(200, &[], p)
                }
            }
            "clean-stash.py" => {
                let token = first("token", "");
                let had = self.stash_take(&token).is_some();
                Answer::new(200, &[], if had { "1" } else { "0" })
            }
            "stash-put.py" => {
                if req.method == "OPTIONS" {
                    return Answer::new(200, &[("Access-Control-Allow-Origin", "*"), ("Access-Control-Allow-Methods", "*"), ("Access-Control-Allow-Headers", "*")], "done");
                }
                let key = format!("{}|{}", req.dir(), first("key", ""));
                let mut v = HashMap::new();
                v.insert("value".to_string(), first("value", ""));
                self.stash_put(&key, v);
                Answer::new(200, cors_star, "done")
            }
            "stash-take.py" => {
                let key = format!("{}|{}", req.dir(), first("key", ""));
                let value = self.stash_take(&key).and_then(|m| m.get("value").cloned());
                let body = match value {
                    Some(v) => json_string(&v),
                    None => "null".into(),
                };
                Answer::new(200, &[("Access-Control-Allow-Origin", "*"), ("Content-Type", "application/json")], body)
            }
            "trickle.py" => {
                let count: usize = first("count", "50").parse().unwrap_or(50).min(10_000);
                sleep_ms(&first("ms", "500"));
                let mut a = Answer::new(200, &[], "TEST_TRICKLE\n".repeat(count));
                if !req.has("notype") {
                    a = a.header("Content-type", "text/plain");
                }
                a
            }
            "cache.py" => {
                if req.header("If-None-Match") == Some("\"123abc\"") {
                    return Answer::new(304, &[("X-HTTP-STATUS", "304")], Vec::new());
                }
                Answer::new(200, &[("ETag", "\"123abc\""), ("Content-Type", "text/plain")], "lorem ipsum dolor sit amet")
            }
            "js.py" if in_dir("/fetch/nosniff/") => {
                let ty = req.get("type");
                let mut content = String::from("// nothing to see here
");
                if first("outcome", "f") == "f" {
                    content.push_str(&format!("log('FAIL: {}')", ty.as_deref().unwrap_or("Content-Type missing")));
                } else {
                    content.push_str("p()");
                }
                let mut a = Answer::new(200, &[("x-content-type-options", "nosniff")], content);
                if let Some(ty) = ty {
                    a = a.header("content-type", &ty);
                }
                a
            }
            "sniffable-resource.py" => {
                let body = first("body", "");
                Answer::new(200, &[("content-length", &body.len().to_string()), ("content-type", &first("type", ""))], body)
            }
            "script-with-header.py" => {
                let body = if req.get("content").as_deref() == Some("empty") { "" } else { "console.log('Script loaded')" };
                Answer::new(200, &[("Content-type", &first("mime", ""))], body)
            }
            "script.py" if in_dir("/fetch/cross-origin-resource-policy/") => {
                let mut a = Answer::new(200, &[("Cross-Origin-Resource-Policy", &first("corp", ""))], Vec::new());
                if let Some(o) = &origin {
                    a = a.header("Access-Control-Allow-Origin", o);
                }
                a
            }
            "hello.py" => {
                let mut a = Answer::new(200, &[("Cross-Origin-Resource-Policy", &first("corp", ""))], "hello");
                if let Some(o) = &origin {
                    a = a.header("Access-Control-Allow-Origin", o);
                }
                a
            }
            "echo-as-json.py" => {
                let fields: Vec<String> = req.headers.iter().map(|(k, v)| format!("{}:{}", json_string(&k.to_ascii_lowercase()), json_string(v))).collect();
                let mut a = Answer::new(200, &[("Content-Type", "application/json")], format!("{{{}}}", fields.join(",")));
                if let Some(o) = &origin {
                    a = a.header("Access-Control-Allow-Origin", o).header("Access-Control-Allow-Credentials", "true");
                }
                a
            }
            "dump-authorization-header.py" => {
                let a = Answer::new(200, &[("Content-Type", "text/html"), ("Access-Control-Allow-Origin", &echo_origin()), ("Access-Control-Allow-Credentials", "true")], req.header("Authorization").unwrap_or("none"));
                a.header("Cache-Control", "no-cache")
            }
            "message.py" if in_dir("/eventsource/") => {
                let mime = first("mime", "text/event-stream");
                let message = first("message", "data: data");
                let newline = if req.get("newline").as_deref() == Some("none") { "" } else { "\n\n" };
                sleep_ms(&first("sleep", "0"));
                Answer::new(200, &[("Content-Type", &mime)], format!("{message}{newline}\n"))
            }
            "echo-content-escaped.py" => {
                let mut out = String::new();
                for &b in &req.body {
                    if (0x20..0x7f).contains(&b) && b != b'\\' {
                        out.push(b as char);
                    } else {
                        out.push_str(&format!("\\x{b:02x}"));
                    }
                }
                request_info(Answer::new(200, &[("Content-Type", "text/plain")], out))
            }
            "resource.py" if in_dir("/subresource-integrity/") => {
                let mut a = Answer::new(200, &[], first("body", ""));
                for (q, h) in [("digest", "unencoded-digest"), ("signature", "signature"), ("signatureInput", "signature-input")] {
                    if let Some(v) = req.get(q).filter(|v| !v.is_empty()) {
                        a = a.header(h, &v);
                    }
                }
                if req.get("cors").is_some_and(|c| !c.is_empty()) {
                    a = a.header("access-control-allow-origin", "*");
                }
                a = a.header("content-type", &first("type", "text/plain"));
                a = a.header("accept-signature", req.header("accept-signature").unwrap_or(""));
                a = a.header("access-control-expose-headers", "accept-signature");
                a.status = first("status", "200").parse().unwrap_or(200);
                a.text = feather_fetch::reason_phrase(a.status).into();
                a
            }
            _ => Answer::new(500, &[("Content-Type", "text/plain")], format!("{path}: this handler needs the real wptserve")),
        }
    }

    fn redirect(&self, req: &Req<'_>) -> Answer {
        let mut headers = vec![("Content-Type".to_string(), "text/plain".to_string()), ("Cache-Control".into(), "no-cache".into()), ("Pragma".into(), "no-cache".into())];
        match req.header("Origin") {
            Some(o) => {
                headers.push(("Access-Control-Allow-Origin".into(), o.into()));
                headers.push(("Access-Control-Allow-Credentials".into(), "true".into()));
            }
            None => headers.push(("Access-Control-Allow-Origin".into(), "*".into())),
        }
        let token = req.get("token");
        let mut data = token.as_deref().and_then(|t| self.stash_take(t)).unwrap_or_default();
        let count: u32 = data.get("count").and_then(|c| c.parse().ok()).unwrap_or(0);
        let answer = |status: u16, headers: Vec<(String, String)>, body: &str| Answer {
            status,
            text: feather_fetch::reason_phrase(status).into(),
            headers,
            body: body.as_bytes().to_vec(),
        };
        if req.method == "OPTIONS" {
            if let Some(h) = req.get("allow_headers") {
                headers.push(("Access-Control-Allow-Headers".into(), h));
            }
            data.insert("preflight".into(), "1".into());
            if !req.has("redirect_preflight") {
                if let Some(t) = &token {
                    self.stash_put(t, data);
                }
                return answer(200, headers, "");
            }
        }
        let status: u16 = req.get("redirect_status").and_then(|s| s.parse().ok()).unwrap_or(302);
        let count = count + 1;
        data.insert("count".into(), count.to_string());
        if let Some(mut url) = req.get("location") {
            if !req.has("simple") {
                let scheme = url.split_once(':').map(|(s, _)| s.to_ascii_lowercase());
                let relative = scheme.as_deref().is_none_or(|s| s.contains('/') || s.contains('?'));
                if relative || matches!(scheme.as_deref(), Some("http" | "https")) {
                    url.push(if url.contains('?') { '&' } else { '?' });
                    let params: Vec<String> = query_pairs(&req.query)
                        .into_iter()
                        .fold(Vec::<(String, String)>::new(), |mut acc, (k, v)| {
                            if !acc.iter().any(|(a, _)| *a == k) {
                                acc.push((k, v));
                            }
                            acc
                        })
                        .into_iter()
                        .map(|(k, v)| format!("{}={}", url_encode(&k), url_encode(&v)))
                        .collect();
                    url.push_str(&params.join("&"));
                    url.push_str(&format!("&count={count}"));
                }
            }
            headers.push(("Location".into(), url));
        }
        if let Some(p) = req.get("redirect_referrerpolicy") {
            headers.push(("Referrer-Policy".into(), p));
        }
        if let Some(d) = req.get("delay") {
            sleep_ms(&d);
        }
        if let Some(t) = &token {
            self.stash_put(t, data);
            if let Some(max) = req.get("max_count").and_then(|m| m.parse::<u32>().ok())
                && count > max
            {
                return answer(200, headers, &(count - 1).to_string());
            }
        }
        answer(status, headers, "")
    }

    fn preflight(&self, req: &Req<'_>) -> Answer {
        let mut a = Answer::new(200, &[("Content-Type", "text/plain")], Vec::new());
        let token = req.get("token");
        let mut data = token.as_deref().and_then(|t| self.stash_take(t)).unwrap_or_default();
        let get = |d: &HashMap<String, String>, k: &str| d.get(k).cloned().unwrap_or_default();
        let fail_next = get(&data, "fail_next") == "1";
        let put = |s: &Server, d: HashMap<String, String>| {
            if let Some(t) = &token {
                s.stash_put(t, d);
            }
        };
        if req.method != "OPTIONS" && fail_next {
            data.insert("fail_next".into(), "0".into());
        } else if let Some(o) = req.get("origin") {
            for o in o.split(", ") {
                a = a.header("Access-Control-Allow-Origin", o);
            }
        } else {
            a = a.header("Access-Control-Allow-Origin", "*");
        }
        if req.has("clear-stash") {
            a.body = if get(&data, "preflight") == "1" { b"1".to_vec() } else { b"0".to_vec() };
            return a;
        }
        if req.has("options-count") {
            let n = get(&data, "options_count");
            a.body = if n.is_empty() { b"0".to_vec() } else { n.into_bytes() };
            put(self, data);
            return a;
        }
        if req.has("fail-next") {
            data.insert("fail_next".into(), "1".into());
            put(self, data);
            a.body = b"1".to_vec();
            return a;
        }
        if req.has("credentials") {
            a = a.header("Access-Control-Allow-Credentials", "true");
        }
        if req.method == "OPTIONS" {
            if req.header("Access-Control-Request-Method").is_none() {
                a.status = 400;
                a.body = b"ERROR: No access-control-request-method in preflight!".to_vec();
                return a;
            }
            if req.header("Accept") != Some("*/*") {
                a.status = 400;
                a.body = b"ERROR: Invalid access in preflight!".to_vec();
                return a;
            }
            if req.has("control_request_headers") {
                match req.header("Access-Control-Request-Headers") {
                    Some(h) => data.insert("control_request_headers".into(), h.into()),
                    None => data.insert("control_request_headers".into(), "\u{0}none".into()),
                };
            }
            for (q, h) in [("max_age", "Access-Control-Max-Age"), ("allow_headers", "Access-Control-Allow-Headers"), ("allow_methods", "Access-Control-Allow-Methods")] {
                if let Some(v) = req.get(q) {
                    a = a.header(h, &v);
                }
            }
            a.status = req.get("preflight_status").and_then(|s| s.parse().ok()).unwrap_or(200);
            a.text = feather_fetch::reason_phrase(a.status).into();
            data.insert("preflight".into(), "1".into());
            data.insert("preflight_referrer".into(), req.header("Referer").unwrap_or("").into());
            data.insert("preflight_user_agent".into(), req.header("User-Agent").unwrap_or("").into());
            let n: u32 = get(&data, "options_count").parse().unwrap_or(0);
            data.insert("options_count".into(), (n + 1).to_string());
            put(self, data);
            return a;
        }
        if req.has("checkUserAgentHeaderInPreflight") && req.header("User-Agent").unwrap_or("") != get(&data, "preflight_user_agent") {
            a.status = 400;
            a.body = b"ERROR: No user-agent header in preflight".to_vec();
            return a;
        }
        a = a.header("Access-Control-Expose-Headers", "x-did-preflight, x-control-request-headers, x-referrer, x-preflight-referrer, x-origin");
        let did = get(&data, "preflight");
        a = a.header("x-did-preflight", if did.is_empty() { "0" } else { &did });
        let control = get(&data, "control_request_headers");
        if control != "\u{0}none" {
            a = a.header("x-control-request-headers", &control);
        }
        a = a.header("x-preflight-referrer", &get(&data, "preflight_referrer"));
        a = a.header("x-referrer", req.header("Referer").unwrap_or(""));
        a = a.header("x-origin", req.header("Origin").unwrap_or(""));
        put(self, data);
        a
    }
}

fn sleep_ms(ms: &str) {
    if let Ok(ms) = ms.trim().parse::<f64>()
        && ms > 0.0
    {
        std::thread::sleep(Duration::from_millis(ms.min(3000.0) as u64));
    }
}

fn json_string(s: &str) -> String {
    let mut out = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

fn split_unescaped(s: &str, sep: char) -> Vec<String> {
    let mut out = vec![String::new()];
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == sep {
            out.push(String::new());
            continue;
        }
        // A backslash escapes the next character.
        let c = if c == '\\' { chars.next() } else { Some(c) };
        if let (Some(c), Some(l)) = (c, out.last_mut()) {
            l.push(c);
        }
    }
    out.into_iter().map(|p| p.trim_matches(|c| c == '"' || c == '\'').to_string()).collect()
}

fn content_type(path: &str) -> &'static str {
    let ext = path.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    match ext.as_str() {
        "html" | "htm" => "text/html",
        "xhtml" | "xht" => "application/xhtml+xml",
        "js" | "mjs" => "text/javascript",
        "css" => "text/css",
        "json" => "application/json",
        "txt" => "text/plain",
        "xml" => "application/xml",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "gif" => "image/gif",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "ico" => "image/x-icon",
        "wav" => "audio/wav",
        "mp3" => "audio/mpeg",
        "ogg" | "oga" => "audio/ogg",
        "mp4" => "video/mp4",
        "webm" => "video/webm",
        "pdf" => "application/pdf",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "wasm" => "application/wasm",
        _ => "application/octet-stream",
    }
}

/// The values of `// META: key=value` lines.
pub fn meta(text: &str, key: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        let Some(rest) = line.strip_prefix("// META:") else {
            if !line.is_empty() && !line.starts_with("//") {
                break;
            }
            continue;
        };
        if let Some((k, v)) = rest.trim().split_once('=')
            && k.trim() == key
        {
            out.push(v.trim().to_string());
        }
    }
    out
}

/// The page of a `.any.js` / `.window.js` test, for `x.any.html` /
/// `x.window.html`.
pub fn generated_page(root: &Path, rel: &str) -> Option<String> {
    let js = if let Some(base) = rel.strip_suffix(".any.html") {
        format!("{base}.any.js")
    } else if let Some(base) = rel.strip_suffix(".window.html") {
        format!("{base}.window.js")
    } else {
        return None;
    };
    let text = std::fs::read_to_string(root.join(&js)).ok()?;
    let mut page = String::from("<!doctype html>\n<meta charset=utf-8>\n");
    if let Some(title) = meta(&text, "title").first() {
        page.push_str(&format!("<title>{title}</title>\n"));
    }
    page.push_str("<script src=/resources/testharness.js></script>\n<script src=/resources/testharnessreport.js></script>\n");
    for script in meta(&text, "script") {
        page.push_str(&format!("<script src=\"{script}\"></script>\n"));
    }
    let file = js.rsplit('/').next().unwrap_or(&js);
    page.push_str(&format!("<div id=log></div>\n<script src=\"{file}\"></script>\n"));
    Some(page)
}

fn domain(sub: &str) -> String {
    let sub = match sub {
        "天気の良い日" => "xn--n8j6ds53lwwkrqhv28a",
        "élève" => "xn--lve-6lad",
        s => s,
    };
    if sub.is_empty() { HOST.to_string() } else { format!("{sub}.{HOST}") }
}

fn alt_domain(sub: &str) -> String {
    if sub.is_empty() { "not-web-platform.test".to_string() } else { format!("{}.not-web-platform.test", domain(sub).trim_end_matches(&format!(".{HOST}"))) }
}

/// The `{{...}}` substitutions of `.sub.` files and `pipe=sub`.
pub fn substitute(text: &str, req: &Req<'_>) -> String {
    let mut vars: HashMap<String, String> = HashMap::new();
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find("{{") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        let Some(end) = after.find("}}") else {
            out.push_str(&rest[start..]);
            return out;
        };
        let expr = after[..end].trim();
        let value = eval_sub(expr, req, &mut vars);
        match value {
            Some(v) => out.push_str(&v),
            None => {
                out.push_str("{{");
                out.push_str(&after[..end]);
                out.push_str("}}");
            }
        }
        rest = &after[end + 2..];
    }
    out.push_str(rest);
    out
}

fn eval_sub(expr: &str, req: &Req<'_>, vars: &mut HashMap<String, String>) -> Option<String> {
    if let Some(def) = expr.strip_prefix('$') {
        if let Some((name, value)) = def.split_once(':') {
            let v = eval_sub(value.trim(), req, vars)?;
            vars.insert(name.trim().to_string(), v.clone());
            return Some(v);
        }
        return vars.get(def.trim()).cloned();
    }
    if expr == "uuid()" {
        return Some(uuid());
    }
    if expr == "host" {
        return Some(HOST.into());
    }
    if expr == "domains[]" || expr == "hosts[][]" {
        return Some(HOST.into());
    }
    let (name, keys) = match expr.find('[') {
        Some(i) => (&expr[..i], &expr[i..]),
        None => (expr, ""),
    };
    let keys: Vec<&str> = keys.split(']').filter_map(|k| k.strip_prefix('[')).collect();
    let key = |i: usize| keys.get(i).copied().unwrap_or("").trim_matches(|c| c == '"' || c == '\'');
    let (host, port) = req.authority.split_once(':').unwrap_or((req.authority.as_str(), "80"));
    match name {
        "domains" => Some(domain(key(0))),
        "hosts" => Some(if key(0) == "alt" { alt_domain(key(1)) } else { domain(key(1)) }),
        "ports" => {
            let list: &[&str] = match key(0) {
                "http" => &["8000", "8001"],
                "https" => &["8443", "8444"],
                "ws" => &["8666"],
                "wss" => &["8667"],
                "h2" => &["9000"],
                _ => &["8000"],
            };
            let i: usize = key(1).parse().unwrap_or(0);
            list.get(i).map(|s| s.to_string())
        }
        "location" => Some(match key(0) {
            "host" => req.authority.clone(),
            "hostname" => host.into(),
            "port" => port.into(),
            "scheme" => req.scheme.clone(),
            "path" | "pathname" => req.path.clone(),
            "query" => if req.query.is_empty() { String::new() } else { format!("?{}", req.query) },
            "server" => format!("{}://{}", req.scheme, req.authority),
            "href" => req.url(),
            _ => return None,
        }),
        "GET" => Some(req.get(key(0)).unwrap_or_default()),
        "headers" => Some(req.header(key(0)).unwrap_or("").to_string()),
        _ => None,
    }
}

fn uuid() -> String {
    let mut b = [0u8; 16];
    if feather_wincrypto::random_bytes(&mut b).is_err() {
        let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos());
        b.copy_from_slice(&t.to_le_bytes());
    }
    b[6] = (b[6] & 0x0F) | 0x40;
    b[8] = (b[8] & 0x3F) | 0x80;
    let h: Vec<String> = b.iter().map(|x| format!("{x:02x}")).collect();
    format!("{}-{}-{}-{}-{}", h[0..4].concat(), h[4..6].concat(), h[6..8].concat(), h[8..10].concat(), h[10..16].concat())
}

/// Whether `host` is one of the test hosts.
fn test_host(host: &str) -> bool {
    let host = host.to_ascii_lowercase();
    host == HOST || host.ends_with(".web-platform.test") || host == "not-web-platform.test" || host.ends_with(".not-web-platform.test")
}

fn parse<'a>(request: &'a Request<'_>) -> Option<Req<'a>> {
    let url = request.url;
    let (scheme, rest) = url.split_once("://")?;
    let (authority, path_query) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    let path_query = path_query.split('#').next().unwrap_or("");
    let (path, query) = path_query.split_once('?').unwrap_or((path_query, ""));
    let (host, port) = match authority.rsplit_once(':') {
        Some((h, p)) => (h, p.to_string()),
        None => (authority, if scheme == "https" { "443".into() } else { "80".into() }),
    };
    if !test_host(host) || !matches!(port.as_str(), "8000" | "8001" | "8443" | "8444") {
        return None;
    }
    Some(Req {
        method: request.method,
        scheme: scheme.to_ascii_lowercase(),
        authority: format!("{}:{port}", host.to_ascii_lowercase()),
        path: path.to_string(),
        query: query.to_string(),
        headers: request.headers.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect(),
        body: request.body.unwrap_or(&[]).to_vec(),
    })
}

impl Transport for Server {
    fn send(&self, request: &Request<'_>) -> Result<Response, Error> {
        let Some(req) = parse(request) else {
            return Err(Error::Connect { code: 12007 });
        };
        let mut a = self.answer(&req);
        if req.method == "HEAD" {
            a.body.clear();
        }
        Ok(Response {
            url: request.url.to_string(),
            status: a.status,
            status_text: a.text,
            headers: a.headers,
            body: a.body,
        })
    }
}

// ----- WebSockets -----

/// The WebSocket handlers (`/echo`, `/remote-close`, ...), in process.
pub struct Sockets;

struct Emulated {
    events: SocketEvents,
    handler: String,
    closed: bool,
}

impl Socket for Emulated {
    fn send_text(&mut self, text: &str) {
        if self.closed {
            return;
        }
        match self.handler.as_str() {
            "echo" => {
                self.events.push(SocketEvent::Text(text.to_string()));
                if text == "Goodbye" {
                    self.closed = true;
                    self.events.push(SocketEvent::Close { code: 1000, reason: String::new(), clean: true });
                }
            }
            "echo_exit" | "echo_close_data" if text == "Goodbye" => {
                self.closed = true;
                self.events.push(SocketEvent::Close { code: 1000, reason: String::new(), clean: true });
            }
            _ => {}
        }
    }

    fn send_binary(&mut self, bytes: &[u8]) {
        if !self.closed && self.handler == "echo" {
            self.events.push(SocketEvent::Binary(bytes.to_vec()));
        }
    }

    fn close(&mut self, code: u16, reason: &str) {
        if self.closed {
            return;
        }
        self.closed = true;
        // The server echoes the client's close frame; no code: 1005.
        let code = if code == 0 { 1005 } else { code };
        self.events.push(SocketEvent::Close { code, reason: reason.to_string(), clean: true });
    }
}

impl SocketConnector for Sockets {
    fn connect(&self, url: &str, protocols: &[String], origin: &str, events: SocketEvents) -> Result<Box<dyn Socket>, String> {
        let rest = url.split_once("://").map_or("", |(_, r)| r);
        let (authority, path_query) = match rest.find('/') {
            Some(i) => (&rest[..i], &rest[i..]),
            None => (rest, "/"),
        };
        let host = authority.split(':').next().unwrap_or("");
        let port = authority.split(':').nth(1).unwrap_or("");
        if !test_host(host) || !matches!(port, "8666" | "8667") {
            return Err("cannot connect".into());
        }
        let (path, query) = path_query.split_once('?').unwrap_or((path_query, ""));
        let handler = path.trim_start_matches('/').trim_end_matches("_wsh.py").to_string();
        let fail = |events: &SocketEvents| {
            events.push(SocketEvent::Error("handshake failed".into()));
            events.push(SocketEvent::Close { code: 1006, reason: String::new(), clean: false });
        };
        let mut protocol = String::new();
        match handler.as_str() {
            "echo" | "echo_raw" => {
                if protocols.iter().any(|p| p == "echo") {
                    protocol = "echo".into();
                }
            }
            "handshake_protocol" => protocol = "foobar".into(),
            "protocol_array" | "protocol" => protocol = protocols.first().cloned().unwrap_or_default(),
            "echo_exit" | "echo_close_data" | "remote-close" | "simple_handshake" | "handshake_no_protocol" | "handshake_no_extensions" | "empty-message" | "origin" | "echo-query" | "echo-query_v13" => {}
            _ => {
                fail(&events);
                return Ok(Box::new(Emulated { events, handler, closed: true }));
            }
        }
        // A protocol the client did not offer fails the connection.
        if !protocol.is_empty() && !protocols.contains(&protocol) {
            fail(&events);
            return Ok(Box::new(Emulated { events, handler, closed: true }));
        }
        events.push(SocketEvent::Open { protocol: protocol.clone(), extensions: String::new() });
        let mut closed = false;
        match handler.as_str() {
            "protocol_array" | "protocol" => events.push(SocketEvent::Text(protocol)),
            "origin" => events.push(SocketEvent::Text(origin.to_string())),
            "echo-query" | "echo-query_v13" => events.push(SocketEvent::Text(query.to_string())),
            "empty-message" => events.push(SocketEvent::Text(String::new())),
            "handshake_protocol" | "simple_handshake" | "handshake_no_protocol" | "handshake_no_extensions" => {
                closed = true;
                events.push(SocketEvent::Close { code: 1000, reason: String::new(), clean: true });
            }
            "remote-close" => {
                closed = true;
                let pairs = query_pairs(query);
                let get = |k: &str| pairs.iter().find(|(a, _)| a == k).map(|(_, v)| v.clone());
                if get("abrupt").is_some() {
                    events.push(SocketEvent::Close { code: 1006, reason: String::new(), clean: false });
                } else {
                    let code = get("code").and_then(|c| c.parse().ok()).unwrap_or(1005);
                    let reason = if code == 1005 { String::new() } else { get("reason").unwrap_or_default() };
                    events.push(SocketEvent::Close { code, reason, clean: true });
                }
            }
            _ => {}
        }
        Ok(Box::new(Emulated { events, handler, closed }))
    }
}
