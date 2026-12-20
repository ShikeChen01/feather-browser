//! The network for script: `fetch()`, `XMLHttpRequest`, `WebSocket`,
//! `EventSource`, and the byte and text helpers their JavaScript halves
//! (`net.js`) use (`TextEncoder` / `TextDecoder` through
//! `feather-encoding`, `data:` URLs, SRI, CSP `connect-src`).
//!
//! Requests go through the embedder's [`feather_fetch::Fetcher`] (its
//! cookie jar, HTTP cache, CORS and redirect handling), each on a worker
//! thread of its own so the page never waits for the network; at most
//! [`MAX_PARALLEL`] at a time, the rest queued. A finished request is
//! handed back to script in a networking task. A sync `XMLHttpRequest`
//! fetches on the script thread.
//!
//! The JavaScript half is compiled only when a page first touches one of
//! these interfaces (the prelude puts lazy accessors on the window), so a
//! page that never does pays nothing for it.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use feather_fetch::{
    CacheMode, CancelToken, CredentialsMode, FetchRequest, FetchResponse, Fetcher, Origin,
    RedirectMode, RequestMode,
};
use feather_js::{Args, Cx, JsResult, NativeSpec, ObjRef, Value};
use feather_security::csp::ResourceKind;
use feather_url::Url;
use feather_webcore::TaskSource;

use crate::binding::{host, host_opt};
use crate::host::{HostState, IdMap, Task};
use crate::{ConsoleLevel, Socket, SocketConnector, SocketEvent, SocketEvents};

/// Requests on the network at once; more wait their turn.
pub(crate) const MAX_PARALLEL: usize = 6;
/// Open sockets per page.
const MAX_SOCKETS: usize = 64;
/// Buffer size per incremental streaming read from `feather-fetch`.
const STREAM_CHUNK_BYTES: usize = 16 * 1024;

type Outcome = Result<FetchResponse, String>;

/// Response metadata sent ahead of the body chunks for a streaming `fetch()`.
struct StreamHead {
    url: String,
    status: u16,
    status_text: String,
    headers: Vec<(String, String)>,
    internal_headers: Vec<(String, String)>,
    url_list: Vec<String>,
    opaque: bool,
    cors: bool,
    opaque_redirect: bool,
}

/// Network events produced on worker threads and delivered on the script thread.
enum NetEvent {
    Whole(Outcome),
    Headers(StreamHead),
    Chunk(Vec<u8>),
    End,
    Error(String),
}

/// A request or socket whose news script waits for.
struct Pending {
    callback: Value,
    integrity: String,
}

/// What the runtime keeps of the network.
#[derive(Default)]
pub(crate) struct NetState {
    pub fetcher: Option<Fetcher>,
    pub sockets_connector: Option<Arc<dyn SocketConnector>>,
    /// Events the worker threads produced, for the next turn.
    events: Arc<Mutex<Vec<(u32, NetEvent)>>>,
    /// Events moved into the event loop, waiting for their task.
    ready: IdMap<u32, VecDeque<NetEvent>>,
    pending: IdMap<u32, Pending>,
    cancels: IdMap<u32, CancelToken>,
    next_id: u32,
    /// Threads on the network now.
    running: Arc<AtomicUsize>,
    waiting: VecDeque<(u32, FetchRequest, CancelToken, bool)>,
    sockets: IdMap<u32, Box<dyn Socket>>,
    socket_events: Arc<Mutex<Vec<(u32, SocketEvent)>>>,
    socket_queue: VecDeque<(u32, SocketEvent)>,
}

impl NetState {
    pub(crate) fn trace(&self, mark: &mut dyn FnMut(Value)) {
        for p in self.pending.values() {
            mark(p.callback);
        }
    }

    /// Requests on the network or answers not yet given to script.
    pub(crate) fn busy(&self) -> bool {
        !self.pending.is_empty()
    }

    fn next_id(&mut self) -> u32 {
        self.next_id = self.next_id.wrapping_add(1).max(1);
        self.next_id
    }

    fn finish_now(&self, id: u32, outcome: Outcome) {
        if let Ok(mut d) = self.events.lock() {
            d.push((id, NetEvent::Whole(outcome)));
        }
    }

    fn launch(&mut self, id: u32, request: FetchRequest, cancel: CancelToken, streaming: bool) {
        let Some(fetcher) = self.fetcher.clone() else {
            self.finish_now(id, Err("no network".into()));
            return;
        };
        if self.running.load(Ordering::Acquire) >= MAX_PARALLEL {
            self.waiting.push_back((id, request, cancel, streaming));
            return;
        }
        self.running.fetch_add(1, Ordering::AcqRel);
        let events = Arc::clone(&self.events);
        let running = Arc::clone(&self.running);
        let spawned = std::thread::Builder::new()
            .name("feather-fetch".into())
            .stack_size(1 << 20)
            .spawn(move || {
                let push = |ev: NetEvent| {
                    if let Ok(mut q) = events.lock() {
                        q.push((id, ev));
                    }
                };
                if streaming {
                    match fetcher.fetch_stream(&request, Some(&cancel)) {
                        Err(e) => push(NetEvent::Error(e.to_string())),
                        Ok(mut resp) => {
                            let filtered = resp.opaque() || resp.opaque_redirect();
                            let head = StreamHead {
                                url: resp.url().to_string(),
                                status: resp.status(),
                                status_text: resp.status_text().to_string(),
                                headers: resp.headers().to_vec(),
                                internal_headers: resp.internal_headers().to_vec(),
                                url_list: resp.url_list().to_vec(),
                                opaque: resp.opaque(),
                                cors: resp.cors(),
                                opaque_redirect: resp.opaque_redirect(),
                            };
                            push(NetEvent::Headers(head));
                            if filtered {
                                push(NetEvent::End);
                            } else {
                                let mut buf = vec![0u8; STREAM_CHUNK_BYTES];
                                loop {
                                    if cancel.is_canceled() {
                                        push(NetEvent::Error("fetch was canceled".into()));
                                        break;
                                    }
                                    match resp.read_chunk(&mut buf) {
                                        Ok(0) => {
                                            push(NetEvent::End);
                                            break;
                                        }
                                        Ok(n) => {
                                            push(NetEvent::Chunk(buf[..n].to_vec()));
                                        }
                                        Err(e) => {
                                            push(NetEvent::Error(e.to_string()));
                                            break;
                                        }
                                    }
                                }
                            }
                        }
                    }
                } else {
                    let outcome = fetcher
                        .fetch_cancellable(&request, &cancel)
                        .map_err(|e| e.to_string());
                    push(NetEvent::Whole(outcome));
                }
                running.fetch_sub(1, Ordering::AcqRel);
            });
        if spawned.is_err() {
            self.running.fetch_sub(1, Ordering::AcqRel);
            self.finish_now(id, Err("cannot start a network thread".into()));
        }
    }

    /// Moves finished answers and socket news into the event loop and
    /// starts queued requests.
    pub(crate) fn poll(&mut self, event_loop: &feather_webcore::EventLoop<Task>) {
        let finished: Vec<(u32, NetEvent)> = match self.events.lock() {
            Ok(mut d) => std::mem::take(&mut *d),
            Err(_) => Vec::new(),
        };
        for (id, ev) in finished {
            if self.pending.contains_key(&id) {
                self.ready.entry(id).or_default().push_back(ev);
                event_loop.post_task(TaskSource::Networking, Task::Net(id));
            }
        }
        while self.running.load(Ordering::Acquire) < MAX_PARALLEL {
            let Some((id, request, cancel, streaming)) = self.waiting.pop_front() else {
                break;
            };
            if self.pending.contains_key(&id) && !cancel.is_canceled() {
                self.launch(id, request, cancel, streaming);
            }
        }
        let events: Vec<(u32, SocketEvent)> = match self.socket_events.lock() {
            Ok(mut e) => std::mem::take(&mut *e),
            Err(_) => Vec::new(),
        };
        for (id, event) in events {
            if self.pending.contains_key(&id) {
                self.socket_queue.push_back((id, event));
                event_loop.post_task(TaskSource::Networking, Task::Socket);
            }
        }
    }

    /// Whether worker threads are out on the network (the embedder should
    /// come back soon).
    pub(crate) fn in_flight(&self) -> bool {
        self.running.load(Ordering::Acquire) > 0
            || !self.waiting.is_empty()
            || !self.sockets.is_empty()
            // Answers in, not yet polled.
            || self.events.lock().is_ok_and(|d| !d.is_empty())
            || self.socket_events.lock().is_ok_and(|e| !e.is_empty())
    }
}

// ----- requests from script -----

fn get_str(cx: &mut Cx<'_>, o: ObjRef, name: &str) -> JsResult<String> {
    let v = cx.get_named(o, name)?;
    if v.is_undefined() || v.is_null() {
        return Ok(String::new());
    }
    cx.to_rust_string(v)
}

/// The bytes of a `BufferSource` (or of a string, as UTF-8).
pub(crate) fn bytes_of(cx: &mut Cx<'_>, v: Value) -> JsResult<Vec<u8>> {
    if v.is_undefined() || v.is_null() {
        return Ok(Vec::new());
    }
    if let Some(bytes) = cx.buffer_bytes(v) {
        return Ok(bytes);
    }
    Ok(cx.to_rust_string(v)?.into_bytes())
}

/// A new `Uint8Array` holding `bytes`.
pub(crate) fn make_bytes(cx: &mut Cx<'_>, bytes: Vec<u8>) -> JsResult<Value> {
    Ok(Value::object(cx.new_uint8_array_from(bytes)?))
}

/// The document of the running realm: its URL and origin.
fn document_url(h: &HostState) -> Url {
    match h.realm.doc {
        Some(d) => h.document_url(d).clone(),
        None => h.url.clone(),
    }
}

fn request_from(cx: &mut Cx<'_>, desc: ObjRef) -> JsResult<(FetchRequest, String)> {
    let method = get_str(cx, desc, "method")?;
    let url = get_str(cx, desc, "url")?;
    let mut request = FetchRequest::new(if method.is_empty() { "GET".to_string() } else { method }, url);
    let headers = cx.get_named(desc, "headers")?;
    if headers.is_object() {
        for pair in cx.list_from_array_like(headers)? {
            if let Some(p) = pair.as_object() {
                let name = cx.get_named(p, "0")?;
                let value = cx.get_named(p, "1")?;
                let name = cx.to_rust_string(name)?;
                let value = cx.to_rust_string(value)?;
                request.headers.push((name, value));
            }
        }
    }
    let body = cx.get_named(desc, "body")?;
    if !body.is_undefined() && !body.is_null() {
        request.body = Some(bytes_of(cx, body)?);
    }
    request.mode = match get_str(cx, desc, "mode")?.as_str() {
        "navigate" => RequestMode::Navigate,
        "same-origin" => RequestMode::SameOrigin,
        "no-cors" => RequestMode::NoCors,
        _ => RequestMode::Cors,
    };
    request.credentials = match get_str(cx, desc, "credentials")?.as_str() {
        "omit" => CredentialsMode::Omit,
        "include" => CredentialsMode::Include,
        _ => CredentialsMode::SameOrigin,
    };
    request.cache_mode = match get_str(cx, desc, "cache")?.as_str() {
        "no-store" => CacheMode::NoStore,
        "reload" => CacheMode::Reload,
        "no-cache" => CacheMode::NoCache,
        "force-cache" | "only-if-cached" => CacheMode::ForceCache,
        _ => CacheMode::Default,
    };
    request.redirect = match get_str(cx, desc, "redirect")?.as_str() {
        "error" => RedirectMode::Error,
        "manual" => RedirectMode::Manual,
        _ => RedirectMode::Follow,
    };
    let referrer = get_str(cx, desc, "referrer")?;
    let policy = get_str(cx, desc, "referrerPolicy")?;
    let integrity = get_str(cx, desc, "integrity")?;
    let h = host!(cx);
    let page = document_url(h);
    request.origin = Some(Origin::from_url(&page));
    request.referrer = match referrer.as_str() {
        "" | "no-referrer" => None,
        "client" | "about:client" => Some(page.href().to_string()),
        other => Some(other.to_string()),
    };
    let policy = if policy.is_empty() { h.referrer_policy.clone() } else { policy };
    if let Some(p) = feather_fetch::ReferrerPolicy::parse_token(&policy) {
        request.referrer_policy = p;
    }
    Ok((request, integrity))
}

/// `data:` URLs (Fetch §4.2, the data: URL processor).
pub(crate) fn data_url(url: &str) -> Option<FetchResponse> {
    let parsed = Url::parse(url, None).ok()?;
    if parsed.scheme() != "data" {
        return None;
    }
    let href = parsed.href_without_fragment();
    let input = href.strip_prefix("data:")?;
    let (mime, body) = input.split_once(',')?;
    let mut mime = mime.trim_matches(|c: char| c.is_ascii_whitespace()).to_string();
    let bytes = percent_decode(body.as_bytes());
    let mut base64 = false;
    if let Some(stripped) = strip_base64(&mime) {
        mime = stripped;
        base64 = true;
    }
    let bytes = if base64 {
        let text: String = String::from_utf8_lossy(&bytes).chars().filter(|c| !c.is_ascii_whitespace()).collect();
        forgiving_base64(&text)?
    } else {
        bytes
    };
    if mime.starts_with(';') {
        mime = format!("text/plain{mime}");
    }
    let mime = normalize_mime(&mime).unwrap_or_else(|| "text/plain;charset=US-ASCII".to_string());
    Some(FetchResponse {
        url: href.to_string(),
        status: 200,
        status_text: "OK".into(),
        headers: vec![("Content-Type".into(), mime)],
        body: bytes,
        from_cache: false,
        revalidated: false,
        opaque: false,
        cors: false,
        url_list: vec![href.to_string()],
        opaque_redirect: false,
        internal_headers: Vec::new(),
    })
}

fn strip_base64(mime: &str) -> Option<String> {
    let (rest, last) = mime.rsplit_once(';')?;
    if last.trim_matches(' ').eq_ignore_ascii_case("base64") {
        Some(rest.to_string())
    } else {
        None
    }
}

/// A MIME type essence with its parameters, lower-cased (a small parse;
/// `None` when there is no `type/subtype`).
fn normalize_mime(text: &str) -> Option<String> {
    let mut parts = text.split(';');
    let essence = parts.next()?.trim().to_ascii_lowercase();
    let (ty, sub) = essence.split_once('/')?;
    if ty.is_empty() || sub.is_empty() || !essence.bytes().all(|b| b.is_ascii_graphic()) {
        return None;
    }
    let mut out = essence.clone();
    for p in parts {
        let p = p.trim();
        if let Some((k, v)) = p.split_once('=')
            && !k.is_empty()
        {
            out.push(';');
            out.push_str(&k.to_ascii_lowercase());
            out.push('=');
            out.push_str(v);
        }
    }
    Some(out)
}

pub(crate) fn percent_decode(bytes: &[u8]) -> Vec<u8> {
    let hex = |b: u8| match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    };
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && let (Some(a), Some(b)) = (bytes.get(i + 1).and_then(|&b| hex(b)), bytes.get(i + 2).and_then(|&b| hex(b)))
        {
            out.push(a * 16 + b);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    out
}

/// Infra's forgiving-base64 decode.
pub(crate) fn forgiving_base64(text: &str) -> Option<Vec<u8>> {
    let mut s: Vec<u8> = text.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
    if s.len().is_multiple_of(4) {
        if s.ends_with(b"==") {
            s.truncate(s.len() - 2);
        } else if s.ends_with(b"=") {
            s.truncate(s.len() - 1);
        }
    }
    if s.len() % 4 == 1 {
        return None;
    }
    let value = |b: u8| match b {
        b'A'..=b'Z' => Some(b - b'A'),
        b'a'..=b'z' => Some(b - b'a' + 26),
        b'0'..=b'9' => Some(b - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    };
    let mut out = Vec::with_capacity(s.len() * 3 / 4);
    let mut buffer: u32 = 0;
    let mut bits = 0;
    for &b in &s {
        buffer = (buffer << 6) | u32::from(value(b)?);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buffer >> bits) as u8);
        }
    }
    Some(out)
}

/// CSP `connect-src` (and the other fetch directives) for `url`; a
/// violation is reported. Returns whether the request may go.
pub(crate) fn csp_allows(cx: &mut Cx<'_>, kind: ResourceKind, url: &str) -> bool {
    let Some(h) = host_opt(cx) else {
        return true;
    };
    crate::csp::scan_meta(h);
    if h.csp.is_empty() {
        return true;
    }
    let page = document_url(h);
    let Ok(target) = Url::parse(url, Some(&page)) else {
        return true;
    };
    let decision = h.csp.check_request(kind, &target, &page, None, None);
    let allowed = decision.allowed;
    crate::csp::report(cx, &decision.violations, None);
    allowed
}

fn corp_blocks_fields(page: &Url, url: &str, opaque: bool, policy: Option<&str>) -> bool {
    if !opaque {
        return false;
    }
    let Some(policy) = policy else {
        return false;
    };
    let Ok(target) = Url::parse(url, None) else {
        return false;
    };
    match policy.trim() {
        "same-origin" => target.origin() != page.origin(),
        "same-site" => {
            let site = |u: &Url| {
                let host = u.host().to_ascii_lowercase();
                (
                    u.scheme().to_string(),
                    feather_fetch::psl::registrable_domain(&host)
                        .map_or(host.clone(), str::to_string),
                )
            };
            site(&target) != site(page)
        }
        _ => false,
    }
}

/// Whether a `Cross-Origin-Resource-Policy` header blocks a no-cors
/// response for a page at `page` (Fetch §3.6).
pub(crate) fn corp_blocks(page: &Url, r: &FetchResponse) -> bool {
    corp_blocks_fields(
        page,
        &r.url,
        r.opaque,
        r.internal_header("cross-origin-resource-policy"),
    )
}

fn corp_blocks_head(page: &Url, head: &StreamHead) -> bool {
    let policy = head
        .headers
        .iter()
        .chain(head.internal_headers.iter())
        .find(|(k, _)| k.eq_ignore_ascii_case("cross-origin-resource-policy"))
        .map(|(_, v)| v.as_str());
    corp_blocks_fields(page, &head.url, head.opaque, policy)
}

fn headers_event_value(cx: &mut Cx<'_>, head: StreamHead) -> JsResult<Value> {
    let o = cx.new_object();
    let mark = cx.roots_mark();
    cx.root(Value::object(o));
    let set = |cx: &mut Cx<'_>, name: &str, v: Value| -> JsResult<()> {
        let key = cx.key(name);
        cx.create_data_property_or_throw(o, key, v).map(|_| ())
    };
    let v = cx.string("headers");
    set(cx, "kind", v)?;
    let kind = if head.opaque_redirect {
        "opaqueredirect"
    } else if head.opaque {
        "opaque"
    } else if head.cors {
        "cors"
    } else {
        "basic"
    };
    let filtered = head.opaque || head.opaque_redirect;
    let v = cx.string(kind);
    set(cx, "type", v)?;
    set(cx, "status", Value::number(if filtered { 0.0 } else { f64::from(head.status) }))?;
    let v = cx.string(if filtered { "" } else { &head.status_text });
    set(cx, "statusText", v)?;
    let v = cx.string(if filtered { "" } else { &head.url });
    set(cx, "url", v)?;
    let list: Vec<Value> = if filtered {
        Vec::new()
    } else {
        head.url_list.iter().map(|u| cx.string(u)).collect()
    };
    let arr = cx.array_from(&list);
    set(cx, "urlList", Value::object(arr))?;
    let mut pairs = Vec::new();
    if !filtered {
        for (name, value) in &head.headers {
            let n = cx.string(&name.to_ascii_lowercase());
            let v = cx.string(value);
            let p = cx.array_from(&[n, v]);
            cx.root(Value::object(p));
            pairs.push(Value::object(p));
        }
    }
    let arr = cx.array_from(&pairs);
    set(cx, "headers", Value::object(arr))?;
    cx.reset_roots(mark);
    Ok(Value::object(o))
}

fn chunk_event_value(cx: &mut Cx<'_>, bytes: Vec<u8>) -> JsResult<Value> {
    let o = cx.new_object();
    let mark = cx.roots_mark();
    cx.root(Value::object(o));
    let kind = cx.string("chunk");
    let key = cx.key("kind");
    cx.create_data_property_or_throw(o, key, kind)?;
    let data = make_bytes(cx, bytes)?;
    let key = cx.key("data");
    cx.create_data_property_or_throw(o, key, data)?;
    cx.reset_roots(mark);
    Ok(Value::object(o))
}

fn end_event_value(cx: &mut Cx<'_>) -> JsResult<Value> {
    let o = cx.new_object();
    let mark = cx.roots_mark();
    cx.root(Value::object(o));
    let kind = cx.string("end");
    let key = cx.key("kind");
    cx.create_data_property_or_throw(o, key, kind)?;
    cx.reset_roots(mark);
    Ok(Value::object(o))
}

fn error_event_value(cx: &mut Cx<'_>, why: &str) -> JsResult<Value> {
    let o = cx.new_object();
    let mark = cx.roots_mark();
    cx.root(Value::object(o));
    let kind = cx.string("error");
    let key = cx.key("kind");
    cx.create_data_property_or_throw(o, key, kind)?;
    let err = cx.string(why);
    let key = cx.key("error");
    cx.create_data_property_or_throw(o, key, err)?;
    cx.reset_roots(mark);
    Ok(Value::object(o))
}

fn outcome_value(cx: &mut Cx<'_>, outcome: Outcome, integrity: &str) -> JsResult<Value> {
    let page = host_opt(cx).map(|h| document_url(h));
    let outcome = match outcome {
        Ok(r) if page.as_ref().is_some_and(|p| corp_blocks(p, &r)) => Err("blocked by Cross-Origin-Resource-Policy".to_string()),
        o => o,
    };
    let o = cx.new_object();
    let mark = cx.roots_mark();
    cx.root(Value::object(o));
    let set = |cx: &mut Cx<'_>, name: &str, v: Value| -> JsResult<()> {
        let key = cx.key(name);
        cx.create_data_property_or_throw(o, key, v).map(|_| ())
    };
    match outcome {
        Err(why) => {
            let v = cx.string(&why);
            set(cx, "error", v)?;
        }
        Ok(r) if !integrity.is_empty() && (r.opaque || !feather_security::sri::IntegrityMetadata::parse(integrity).verify(&r.body)) => {
            let v = cx.string("integrity check failed");
            set(cx, "error", v)?;
        }
        Ok(r) => {
            let kind = if r.opaque_redirect {
                "opaqueredirect"
            } else if r.opaque {
                "opaque"
            } else if r.cors {
                "cors"
            } else {
                "basic"
            };
            let filtered = r.opaque || r.opaque_redirect;
            let v = cx.string(kind);
            set(cx, "type", v)?;
            set(cx, "status", Value::number(if filtered { 0.0 } else { f64::from(r.status) }))?;
            let v = cx.string(if filtered { "" } else { &r.status_text });
            set(cx, "statusText", v)?;
            let v = cx.string(if filtered { "" } else { &r.url });
            set(cx, "url", v)?;
            let list: Vec<Value> = if filtered {
                Vec::new()
            } else {
                r.url_list.iter().map(|u| cx.string(u)).collect()
            };
            let arr = cx.array_from(&list);
            set(cx, "urlList", Value::object(arr))?;
            let mut pairs = Vec::new();
            if !filtered {
                for (name, value) in &r.headers {
                    let n = cx.string(&name.to_ascii_lowercase());
                    let v = cx.string(value);
                    let p = cx.array_from(&[n, v]);
                    cx.root(Value::object(p));
                    pairs.push(Value::object(p));
                }
            }
            let arr = cx.array_from(&pairs);
            set(cx, "headers", Value::object(arr))?;
            let body = if filtered { Vec::new() } else { r.body };
            let b = make_bytes(cx, body)?;
            set(cx, "body", b)?;
        }
    }
    cx.reset_roots(mark);
    Ok(Value::object(o))
}

fn n_fetch(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let Some(desc) = args.get(cx, 0).as_object() else {
        return Err(cx.type_error("bad request"));
    };
    let callback = args.get(cx, 1);
    let (request, integrity) = request_from(cx, desc)?;
    let stream_flag = cx.get_named(desc, "stream")?.as_boolean() == Some(true);
    let connect = get_str(cx, desc, "csp")?;
    let allowed = connect == "none" || csp_allows(cx, ResourceKind::Connect, &request.url);
    let h = host!(cx);
    let id = h.net.next_id();
    let streaming = stream_flag && integrity.is_empty();
    h.net.pending.insert(id, Pending { callback, integrity });
    if !allowed {
        h.net.finish_now(id, Err("refused by the Content Security Policy".into()));
    } else if request.url.starts_with("data:") {
        let outcome = if request.method == "GET" {
            data_url(&request.url).ok_or_else(|| "bad data: URL".to_string())
        } else {
            Err("data: URLs take GET only".into())
        };
        h.net.finish_now(id, outcome);
    } else {
        let cancel = CancelToken::new();
        h.net.cancels.insert(id, cancel.clone());
        h.net.launch(id, request, cancel, streaming);
    }
    Ok(Value::number(f64::from(id)))
}

fn n_fetch_sync(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let Some(desc) = args.get(cx, 0).as_object() else {
        return Err(cx.type_error("bad request"));
    };
    let (request, integrity) = request_from(cx, desc)?;
    if !csp_allows(cx, ResourceKind::Connect, &request.url) {
        return outcome_value(cx, Err("refused by the Content Security Policy".into()), "");
    }
    let outcome = if request.url.starts_with("data:") {
        data_url(&request.url).ok_or_else(|| "bad data: URL".to_string())
    } else {
        match host!(cx).net.fetcher.clone() {
            Some(f) => f.fetch(&request).map_err(|e| e.to_string()),
            None => Err("no network".into()),
        }
    };
    outcome_value(cx, outcome, &integrity)
}

fn n_abort(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let id = cx.to_number(args.get(cx, 0))? as u32;
    let h = host!(cx);
    if let Some(cancel) = h.net.cancels.remove(&id) {
        cancel.cancel();
    }
    h.net.pending.remove(&id);
    h.net.ready.remove(&id);
    h.net.waiting.retain(|(wid, _, _, _)| *wid != id);
    if let Some(mut s) = h.net.sockets.remove(&id) {
        s.close(1000, "");
    }
    Ok(Value::UNDEFINED)
}

/// Runs the callback of request `id` with its next network event.
pub(crate) fn deliver(cx: &mut Cx<'_>, id: u32) -> JsResult<()> {
    let (event, callback, integrity) = {
        let Some(h) = host_opt(cx) else {
            return Ok(());
        };
        let Some(event) = h.net.ready.get_mut(&id).and_then(VecDeque::pop_front) else {
            return Ok(());
        };
        if h.net.ready.get(&id).is_some_and(VecDeque::is_empty) {
            h.net.ready.remove(&id);
        }
        let terminal = matches!(event, NetEvent::Whole(_) | NetEvent::End | NetEvent::Error(_));
        let Some(pending) = (if terminal {
            h.net.cancels.remove(&id);
            h.net.pending.remove(&id)
        } else {
            h.net.pending.get(&id).map(|p| Pending {
                callback: p.callback,
                integrity: p.integrity.clone(),
            })
        }) else {
            return Ok(());
        };
        (event, pending.callback, pending.integrity)
    };
    let mark = cx.roots_mark();
    cx.root(callback);
    let value = match event {
        NetEvent::Whole(outcome) => outcome_value(cx, outcome, &integrity)?,
        NetEvent::Headers(head) => {
            let blocked = host_opt(cx).is_some_and(|h| corp_blocks_head(&document_url(h), &head));
            if blocked {
                if let Some(h) = host_opt(cx) {
                    if let Some(tok) = h.net.cancels.remove(&id) {
                        tok.cancel();
                    }
                    h.net.pending.remove(&id);
                    h.net.ready.remove(&id);
                }
                error_event_value(cx, "blocked by Cross-Origin-Resource-Policy")?
            } else {
                headers_event_value(cx, head)?
            }
        }
        NetEvent::Chunk(bytes) => chunk_event_value(cx, bytes)?,
        NetEvent::End => end_event_value(cx)?,
        NetEvent::Error(why) => error_event_value(cx, &why)?,
    };
    cx.root(value);
    let result = cx.call(callback, Value::UNDEFINED, &[value]);
    cx.reset_roots(mark);
    result.map(|_| ())
}

// ----- sockets -----

fn n_ws_open(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let url = crate::util::arg_string(cx, &args, 0)?;
    let protocols_value = args.get(cx, 1);
    let mut protocols = Vec::new();
    if protocols_value.is_object() {
        for p in cx.list_from_array_like(protocols_value)? {
            protocols.push(cx.to_rust_string(p)?);
        }
    }
    let callback = args.get(cx, 2);
    let allowed = csp_allows(cx, ResourceKind::Connect, &url);
    let h = host!(cx);
    let id = h.net.next_id();
    h.net.pending.insert(id, Pending { callback, integrity: String::new() });
    let events = SocketEvents { id, queue: Arc::clone(&h.net.socket_events) };
    if !allowed {
        events.push(SocketEvent::Error("refused by the Content Security Policy".into()));
        events.push(SocketEvent::Close { code: 1006, reason: String::new(), clean: false });
        return Ok(Value::number(f64::from(id)));
    }
    if h.net.sockets.len() >= MAX_SOCKETS {
        events.push(SocketEvent::Error("too many sockets".into()));
        events.push(SocketEvent::Close { code: 1006, reason: String::new(), clean: false });
        return Ok(Value::number(f64::from(id)));
    }
    let origin = Origin::from_url(&document_url(h)).serialize();
    match h.net.sockets_connector.clone() {
        Some(connector) => match connector.connect(&url, &protocols, &origin, events.clone()) {
            Ok(socket) => {
                h.net.sockets.insert(id, socket);
            }
            Err(why) => {
                events.push(SocketEvent::Error(why));
                events.push(SocketEvent::Close { code: 1006, reason: String::new(), clean: false });
            }
        },
        None => {
            events.push(SocketEvent::Error("no network".into()));
            events.push(SocketEvent::Close { code: 1006, reason: String::new(), clean: false });
        }
    }
    Ok(Value::number(f64::from(id)))
}

fn n_ws_send(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let id = cx.to_number(args.get(cx, 0))? as u32;
    let data = args.get(cx, 1);
    let binary = cx.buffer_bytes(data);
    let text = if binary.is_none() { Some(cx.to_rust_string(data)?) } else { None };
    let h = host!(cx);
    if let Some(s) = h.net.sockets.get_mut(&id) {
        match (binary, text) {
            (Some(b), _) => s.send_binary(&b),
            (None, Some(t)) => s.send_text(&t),
            _ => {}
        }
    }
    Ok(Value::UNDEFINED)
}

fn n_ws_close(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let id = cx.to_number(args.get(cx, 0))? as u32;
    let code = cx.to_number(args.get(cx, 1))? as u16;
    let reason = crate::util::arg_string(cx, &args, 2)?;
    let h = host!(cx);
    if let Some(s) = h.net.sockets.get_mut(&id) {
        s.close(code, &reason);
    }
    Ok(Value::UNDEFINED)
}

/// Hands the next socket event to its script callback.
pub(crate) fn deliver_socket(cx: &mut Cx<'_>) -> JsResult<()> {
    let (id, event, callback) = {
        let Some(h) = host_opt(cx) else {
            return Ok(());
        };
        let Some((id, event)) = h.net.socket_queue.pop_front() else {
            return Ok(());
        };
        let Some(callback) = h.net.pending.get(&id).map(|p| p.callback) else {
            return Ok(());
        };
        if let SocketEvent::Close { .. } = event {
            h.net.pending.remove(&id);
            h.net.sockets.remove(&id);
        }
        (id, event, callback)
    };
    let _ = id;
    let mark = cx.roots_mark();
    cx.root(callback);
    let o = cx.new_object();
    cx.root(Value::object(o));
    let put = |cx: &mut Cx<'_>, name: &str, v: Value| -> JsResult<()> {
        let key = cx.key(name);
        cx.create_data_property_or_throw(o, key, v).map(|_| ())
    };
    match event {
        SocketEvent::Open { protocol, extensions } => {
            let t = cx.string("open");
            put(cx, "type", t)?;
            let p = cx.string(&protocol);
            put(cx, "protocol", p)?;
            let e = cx.string(&extensions);
            put(cx, "extensions", e)?;
        }
        SocketEvent::Text(text) => {
            let t = cx.string("text");
            put(cx, "type", t)?;
            let d = cx.string(&text);
            put(cx, "data", d)?;
        }
        SocketEvent::Binary(bytes) => {
            let t = cx.string("binary");
            put(cx, "type", t)?;
            let d = make_bytes(cx, bytes)?;
            put(cx, "data", d)?;
        }
        SocketEvent::Error(why) => {
            let t = cx.string("error");
            put(cx, "type", t)?;
            let d = cx.string(&why);
            put(cx, "data", d)?;
        }
        SocketEvent::Close { code, reason, clean } => {
            let t = cx.string("close");
            put(cx, "type", t)?;
            put(cx, "code", Value::int(i32::from(code)))?;
            let r = cx.string(&reason);
            put(cx, "reason", r)?;
            put(cx, "clean", Value::boolean(clean))?;
        }
    }
    let result = cx.call(callback, Value::UNDEFINED, &[Value::object(o)]);
    cx.reset_roots(mark);
    result.map(|_| ())
}

// ----- text -----

/// `TextDecoder`'s name for an encoding label (`null`: none, or the
/// replacement encoding, which `TextDecoder` refuses).
fn n_encoding(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let label = crate::util::arg_string(cx, &args, 0)?;
    match feather_encoding::Encoding::for_label(&label) {
        Some(e) if e.name() != "replacement" => {
            let name = e.name().to_ascii_lowercase();
            Ok(cx.string(&name))
        }
        _ => Ok(Value::NULL),
    }
}

/// Decodes `bytes` as encoding `name` (no byte-order mark handling: the
/// script half strips it). `fatal`: `null` on any error.
fn n_decode(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let name = crate::util::arg_string(cx, &args, 0)?;
    let bytes_value = args.get(cx, 1);
    let bytes = bytes_of(cx, bytes_value)?;
    let fatal = cx.to_boolean(args.get(cx, 2));
    let lower = name.to_ascii_lowercase();
    if lower == "utf-8" {
        return match std::str::from_utf8(&bytes) {
            Ok(s) => Ok(cx.string(s)),
            Err(_) if fatal => Ok(Value::NULL),
            Err(_) => {
                let s = String::from_utf8_lossy(&bytes);
                Ok(cx.string(&s))
            }
        };
    }
    if lower == "utf-16le" || lower == "utf-16be" {
        let le = lower == "utf-16le";
        let mut units: Vec<u16> = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|&p| if le { u16::from_le_bytes(p) } else { u16::from_be_bytes(p) })
            .collect();
        let odd = bytes.len() % 2 == 1;
        // Lone surrogates become U+FFFD (or fail).
        let mut i = 0;
        let mut bad = odd;
        while i < units.len() {
            let u = units[i];
            if (0xD800..0xDC00).contains(&u) {
                if units.get(i + 1).is_some_and(|n| (0xDC00..0xE000).contains(n)) {
                    i += 2;
                    continue;
                }
                units[i] = 0xFFFD;
                bad = true;
            } else if (0xDC00..0xE000).contains(&u) {
                units[i] = 0xFFFD;
                bad = true;
            }
            i += 1;
        }
        if bad && fatal {
            return Ok(Value::NULL);
        }
        if odd {
            units.push(0xFFFD);
        }
        return Ok(cx.string_from_units(&units));
    }
    let Some(encoding) = feather_encoding::Encoding::for_label(&name) else {
        return Ok(Value::NULL);
    };
    let text = encoding.decode_without_mark(&bytes);
    if fatal && text.contains('\u{FFFD}') {
        // Unless the input itself spelled U+FFFD, that is an error.
        return Ok(Value::NULL);
    }
    Ok(cx.string(&text))
}

/// UTF-8 bytes of a string (lone surrogates as U+FFFD).
fn n_encode(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let v = args.get(cx, 0);
    let s = cx.to_string(v)?;
    let units = cx.string_units(s);
    let text: String = char::decode_utf16(units.iter().copied())
        .map(|c| c.unwrap_or('\u{FFFD}'))
        .collect();
    make_bytes(cx, text.into_bytes())
}

/// A random UUID (for `blob:` URLs and `crypto.randomUUID`).
fn n_uuid(cx: &mut Cx<'_>, _this: Value, _args: Args) -> JsResult<Value> {
    let mut bytes = [0u8; 16];
    if feather_wincrypto::random_bytes(&mut bytes).is_err() {
        use std::hash::{BuildHasher, Hasher};
        let a = std::collections::hash_map::RandomState::new().build_hasher().finish();
        let b = std::collections::hash_map::RandomState::new().build_hasher().finish();
        bytes[..8].copy_from_slice(&a.to_le_bytes());
        bytes[8..].copy_from_slice(&b.to_le_bytes());
    }
    bytes[6] = (bytes[6] & 0x0F) | 0x40;
    bytes[8] = (bytes[8] & 0x3F) | 0x80;
    let mut s = String::with_capacity(36);
    for (i, b) in bytes.iter().enumerate() {
        if matches!(i, 4 | 6 | 8 | 10) {
            s.push('-');
        }
        s.push_str(&format!("{b:02x}"));
    }
    Ok(cx.string(&s))
}

/// Random bytes into a typed array's bytes (`crypto.getRandomValues`):
/// returns a `Uint8Array` of `n` random bytes.
fn n_random(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let n = (cx.to_number(args.get(cx, 0))? as usize).min(65_536);
    let mut bytes = vec![0u8; n];
    let _ = feather_wincrypto::random_bytes(&mut bytes);
    make_bytes(cx, bytes)
}

/// `CSP connect-src` for a URL (EventSource checks here before it fetches).
fn n_csp_connect(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let url = crate::util::arg_string(cx, &args, 0)?;
    Ok(Value::boolean(csp_allows(cx, ResourceKind::Connect, &url)))
}

/// Logs a warning from the script half.
fn n_warn(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let text = crate::util::arg_string(cx, &args, 0)?;
    if let Some(h) = host_opt(cx) {
        h.log(ConsoleLevel::Warn, text);
    }
    Ok(Value::UNDEFINED)
}

/// Parses a whole `text/event-stream` body (webcore's parser):
/// `{events: [{type, data, lastEventId}], retry, lastEventId}`.
fn n_event_stream(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let body = args.get(cx, 0);
    let bytes = bytes_of(cx, body)?;
    let last = crate::util::arg_string(cx, &args, 1)?;
    let mut parser = feather_webcore::EventStreamParser::new();
    if !last.is_empty() {
        // Seed the last event ID: a stream that sets none keeps it.
        let mut seed = Vec::new();
        let line = format!("id: {last}
");
        let _ = parser.feed(line.as_bytes(), &mut seed);
        parser.reset_for_reconnect();
    }
    let mut events = Vec::new();
    let _ = parser.feed(&bytes, &mut events);
    parser.finish();
    let mark = cx.roots_mark();
    let out = cx.new_object();
    cx.root(Value::object(out));
    let list = cx.new_array(0);
    cx.root(Value::object(list));
    for (i, e) in events.iter().take(100_000).enumerate() {
        let o = cx.new_object();
        cx.root(Value::object(o));
        for (name, text) in [("type", &e.event_type), ("data", &e.data), ("lastEventId", &e.last_event_id)] {
            let v = cx.string(text);
            let k = cx.key(name);
            cx.create_data_property_or_throw(o, k, v)?;
        }
        let k = cx.index_key(i as u64);
        cx.create_data_property_or_throw(list, k, Value::object(o))?;
    }
    let k = cx.key("events");
    cx.create_data_property_or_throw(out, k, Value::object(list))?;
    let retry = parser.reconnection_time_ms().map_or(Value::NULL, |r| Value::number(r as f64));
    let k = cx.key("retry");
    cx.create_data_property_or_throw(out, k, retry)?;
    let id = cx.string(parser.last_event_id());
    let k = cx.key("lastEventId");
    cx.create_data_property_or_throw(out, k, id)?;
    cx.reset_roots(mark);
    Ok(Value::object(out))
}

/// The script half, compiled when first needed: returns its setup function.
fn n_load(cx: &mut Cx<'_>, _this: Value, _args: Args) -> JsResult<Value> {
    let realm = cx.current_realm();
    cx.eval_script_nested(NET_JS, realm)
}

const NET_JS: &str = include_str!("net.js");

static NATIVES: &[NativeSpec] = &[
    NativeSpec::function("load", 0, n_load),
    NativeSpec::function("fetch", 2, n_fetch),
    NativeSpec::function("fetchSync", 1, n_fetch_sync),
    NativeSpec::function("abort", 1, n_abort),
    NativeSpec::function("encoding", 1, n_encoding),
    NativeSpec::function("decode", 3, n_decode),
    NativeSpec::function("encode", 1, n_encode),
    NativeSpec::function("uuid", 0, n_uuid),
    NativeSpec::function("random", 1, n_random),
    NativeSpec::function("cspConnect", 1, n_csp_connect),
    NativeSpec::function("warn", 1, n_warn),
    NativeSpec::function("wsOpen", 3, n_ws_open),
    NativeSpec::function("wsSend", 2, n_ws_send),
    NativeSpec::function("wsClose", 3, n_ws_close),
    NativeSpec::function("eventStream", 2, n_event_stream),
];

/// Puts the natives on the global as `__featherNet` for the prelude,
/// which takes them off again.
pub(crate) fn install(cx: &mut Cx<'_>) {
    let global = cx.global_object();
    let o = cx.new_object();
    cx.define_functions(o, NATIVES);
    cx.define_value(global, "__featherNet", Value::object(o), feather_js::ATTR_HIDDEN);
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn data_urls() {
        let r = data_url("data:,Hello%2C%20World!").unwrap();
        assert_eq!(r.body, b"Hello, World!");
        assert_eq!(r.headers[0].1, "text/plain;charset=US-ASCII");
        let r = data_url("data:text/plain;base64,SGVsbG8=").unwrap();
        assert_eq!(r.body, b"Hello");
        assert_eq!(r.headers[0].1, "text/plain");
        assert!(data_url("data:;base64,SGVsbG8=%").is_none());
        assert_eq!(forgiving_base64("YQ").unwrap(), b"a");
        assert!(forgiving_base64("Y").is_none());
    }
}
