//! feather-runtime: JavaScript in web pages.
//!
//! It joins `feather-js` (the interpreter), `feather-dom` (the tree),
//! `feather-webcore` (the event loop, mutation observers, ranges, storage)
//! and `feather-html` (the parser, which stops at each `</script>`).
//!
//! * The bindings are tables ([`binding`]): one static `Interface` per
//!   Web IDL interface with its attributes, reflected content attributes,
//!   operations and constants. `install` builds every prototype and
//!   interface object of a realm from them.
//! * A DOM node gets one wrapper object, made the first time script sees
//!   it, kept in a table by node id. Wrappers of nodes in the document are
//!   held by the host; a detached tree's wrappers live and die together;
//!   the table is pruned after each collection.
//! * The document belongs to the embedder: each call that runs script
//!   takes `&mut Document` and lends it to the host for the duration.
//! * Every task runs under a deadline, so a page that loops forever is
//!   stopped, reported, and the page goes on.
//!
//! ```no_run
//! use feather_runtime::{Runtime, RuntimeOptions};
//! let mut rt = Runtime::new(RuntimeOptions::default(), None).unwrap();
//! let mut doc = rt.parse_document("<p id=x>hi</p><script>x.textContent = 'bye'</script>");
//! rt.finish_parsing(&mut doc);
//! rt.run_until_idle(&mut doc, std::time::Duration::from_secs(1));
//! ```

#![forbid(unsafe_code)]

mod binding;
mod canvas;
mod cdp_remote;
mod collections;
mod csp;
mod cssom;
mod custom_elements;
mod docs;
mod dom;
mod elements;
mod event;
mod forms;
mod frames;
mod host;
mod images;
mod input;
mod media;
mod misc;
mod net;
mod prelude;
mod script;
mod sheets;
mod anim;
mod storage;
mod util;
mod window;

use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use feather_dom::{Document, NodeId};
use feather_html::{ParseOptions, ScriptHook};
use feather_js::{Agent, Cx, Failure, JsResult, Limits, Termination, Value};
use feather_url::Url;

use crate::event::TargetKey;
use crate::host::{FireEvent, HostState, Task};

pub use feather_forms::{FormState, FormSubmission};
pub use feather_js::validate_timezone_id;
pub use feather_style::EmulatedMedia;
pub use crate::cdp_remote::{CdpCallArgument, CdpEvalOptions, CdpEvalOutcome, CdpRemoteObject};
pub use crate::input::{InputOutcome, KeyInput, KeyModifiers, PointerInput};

/// Emulated geographic coordinates delivered by `navigator.geolocation`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GeolocationOverride {
    pub latitude: f64,
    pub longitude: f64,
    pub accuracy: f64,
}

/// The level of a console message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConsoleLevel {
    Log,
    Info,
    Warn,
    Error,
    Debug,
}

impl ConsoleLevel {
    pub fn as_str(self) -> &'static str {
        match self {
            ConsoleLevel::Log => "log",
            ConsoleLevel::Info => "info",
            ConsoleLevel::Warn => "warning",
            ConsoleLevel::Error => "error",
            ConsoleLevel::Debug => "debug",
        }
    }
}

/// A line written with `console.*`, or an error the runtime reported.
#[derive(Clone, Debug)]
pub struct ConsoleMessage {
    pub level: ConsoleLevel,
    pub text: String,
}

/// How `window.alert()`, `window.confirm()`, and `window.prompt()` respond
/// without blocking a headless page.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DialogPolicy {
    /// When true, `confirm()` returns `true` and `prompt()` returns
    /// `prompt_text` (or the prompt's default value, or `""`). When false
    /// (default), `confirm()` returns `false` and `prompt()` returns `null`.
    pub accept: bool,
    /// Optional text returned by `prompt()` when `accept` is true.
    pub prompt_text: Option<String>,
}

/// A JavaScript modal dialog (`alert`, `confirm`, `prompt`) triggered by page script.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DialogEvent {
    pub kind: String,
    pub message: String,
    pub default_value: Option<String>,
    pub accepted: bool,
    pub response: Option<String>,
}

/// A structured uncaught JavaScript exception recorded by the runtime.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExceptionEvent {
    pub text: String,
    pub name: String,
    pub message: String,
    pub line: u32,
    pub column: u32,
    pub url: String,
}

/// `localStorage` / `sessionStorage` shared by the runtimes of a session
/// (keyed by origin inside).
pub type SharedStorage = Arc<std::sync::Mutex<feather_webcore::StorageManager>>;

/// What happened on a WebSocket, for the runtime (pushed by the embedder's
/// socket from any thread).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SocketEvent {
    /// The handshake succeeded.
    Open { protocol: String, extensions: String },
    Text(String),
    Binary(Vec<u8>),
    /// The connection failed (an `error` event; a `Close` follows).
    Error(String),
    /// The connection is closed.
    Close { code: u16, reason: String, clean: bool },
}

/// Where a socket reports its events; cheap to clone, usable from any
/// thread.
#[derive(Clone)]
pub struct SocketEvents {
    pub(crate) id: u32,
    pub(crate) queue: Arc<std::sync::Mutex<Vec<(u32, SocketEvent)>>>,
}

impl SocketEvents {
    pub fn push(&self, event: SocketEvent) {
        if let Ok(mut q) = self.queue.lock()
            && q.len() < 1 << 16
        {
            q.push((self.id, event));
        }
    }
}

/// An open WebSocket (RFC 6455), as the embedder implements it.
pub trait Socket: Send {
    fn send_text(&mut self, text: &str);
    fn send_binary(&mut self, bytes: &[u8]);
    /// Starts the closing handshake.
    fn close(&mut self, code: u16, reason: &str);
}

/// Opens WebSockets for script.
pub trait SocketConnector: Send + Sync {
    /// Connects to `url` (`ws:` / `wss:`) offering `protocols`, with
    /// `origin` as the `Origin` header; reports to `events`. `Err`: the
    /// connection fails at once.
    fn connect(&self, url: &str, protocols: &[String], origin: &str, events: SocketEvents) -> Result<Box<dyn Socket>, String>;
}

/// The page's network and its policies, from the embedder.
#[derive(Clone, Default)]
pub struct Network {
    /// For `fetch`, `XMLHttpRequest`, `EventSource`, external scripts and
    /// `document.cookie` (the session's cookie jar and cache).
    pub fetcher: Option<feather_fetch::Fetcher>,
    pub sockets: Option<Arc<dyn SocketConnector>>,
    /// `Content-Security-Policy` header values, and whether each is
    /// report-only.
    pub csp: Vec<(String, bool)>,
    /// The `Referrer-Policy` header.
    pub referrer_policy: Option<String>,
    pub local_storage: Option<SharedStorage>,
    pub session_storage: Option<SharedStorage>,
}

/// Fetches the source of external scripts and subresources (blocking).
pub trait ScriptLoader {
    fn fetch(&mut self, url: &str) -> Result<String, String>;

    /// Fetches the raw bytes of a binary subresource (such as an image).
    ///
    /// Returns `Some(Ok(bytes))` / `Some(Err(reason))` when the loader can
    /// return unmodified binary bytes, or `None` when it only implements UTF-8
    /// text [`fetch`](Self::fetch).
    fn fetch_bytes(&mut self, _url: &str) -> Option<Result<Vec<u8>, String>> {
        None
    }
}

/// The embedder's layout of the page, for CSSOM View (`getBoundingClientRect`,
/// `offsetTop`, `elementFromPoint`, ...) and the used values of
/// `getComputedStyle`. The runtime styles the document itself (with the
/// sheets of its `<style>` and `<link>` elements) and asks for a layout
/// with those styles only when script reads geometry.
pub trait PageLayout {
    /// Lays `document` out with `styles` in a window of `viewport` CSS
    /// pixels, unless it already did for this `generation` (which changes
    /// whenever the document, its styles or the viewport do).
    fn update(&mut self, document: &Document, styles: &feather_style::Styles, viewport: (u32, u32), generation: u64);
    /// The border boxes of `node` in page coordinates (x, y, width,
    /// height), one per fragment; empty when it makes no box.
    fn boxes(&self, node: NodeId) -> Vec<[f32; 4]>;
    /// The topmost element at `(x, y)` of the viewport when the page is
    /// scrolled by `scroll` and the containers by `scrolls`.
    fn element_at(&self, x: f32, y: f32, scroll: (f32, f32), scrolls: &[(NodeId, (f32, f32))]) -> Option<NodeId>;
    /// The size of what the page can scroll to (at least the viewport).
    fn page_size(&self) -> (f32, f32);
    /// A scroll container's scrollport (page coordinates) and the size of
    /// its content.
    fn scroll_area(&self, node: NodeId) -> Option<([f32; 4], (f32, f32))>;
}

/// How a runtime is set up.
#[derive(Clone, Debug)]
pub struct RuntimeOptions {
    /// The document's address.
    pub url: String,
    pub user_agent: String,
    /// CSS pixels, for `innerWidth` / `innerHeight`.
    pub viewport: (u32, u32),
    /// The longest one script, task or callback may run.
    pub task_time: Duration,
    /// The interpreter's heap limit.
    pub heap_bytes: usize,
    /// Gives the page `__featherAutomation`, trusted input for a test
    /// driver (WPT's testdriver.js). Never for pages on the web.
    pub automation: bool,
    /// Policy controlling `window.confirm()` and `window.prompt()` responses.
    pub dialog_policy: DialogPolicy,
    /// Optional `Accept-Language` override reflected in `navigator.language` / `languages`.
    pub accept_language: Option<String>,
    /// Optional `navigator.platform` override.
    pub platform: Option<String>,
    /// Emulated CSS media type and user-preference features (`matchMedia` / `getComputedStyle`).
    pub emulated_media: EmulatedMedia,
    /// Optional emulated IANA time zone identifier (`Date`, `Intl.DateTimeFormat`).
    pub timezone_override: Option<String>,
    /// Optional emulated BCP 47 locale (`Intl.*`, `navigator.language`).
    pub locale_override: Option<String>,
    /// Optional emulated geolocation (`navigator.geolocation`).
    pub geolocation_override: Option<GeolocationOverride>,
}

impl Default for RuntimeOptions {
    fn default() -> RuntimeOptions {
        RuntimeOptions {
            url: "about:blank".into(),
            user_agent: "Mozilla/5.0 (Windows NT 10.0; Win64; x64) Feather/0.1".into(),
            viewport: (1280, 720),
            task_time: Duration::from_secs(2),
            heap_bytes: 512 << 20,
            automation: false,
            dialog_policy: DialogPolicy::default(),
            accept_language: None,
            platform: None,
            emulated_media: EmulatedMedia::DEFAULT,
            timezone_override: None,
            locale_override: None,
            geolocation_override: None,
        }
    }
}

/// The result of [`Runtime::evaluate`].
#[derive(Clone, Debug)]
pub struct Evaluation {
    /// `typeof` the value ("undefined" when it threw).
    pub kind: String,
    /// A short text form of the value.
    pub text: String,
    /// The number, if the value is one.
    pub number: Option<f64>,
    /// The boolean, if the value is one.
    pub boolean: Option<bool>,
    /// The exception, if it threw ("Name: message").
    pub exception: Option<String>,
}

/// Counters for tests and the memory report.
#[derive(Clone, Copy, Debug, Default)]
pub struct RuntimeStats {
    pub heap_bytes: usize,
    pub wrappers: usize,
    pub listeners: usize,
    pub collections: usize,
    pub timers: usize,
    pub scripts_run: usize,
    pub gc_count: u64,
    /// Bytes held by canvas bitmaps, patterns and image bitmaps.
    pub canvas_bytes: usize,
    /// Bytes of pictures decoded for script.
    pub image_bytes: usize,
}

/// A canvas element's bitmap as the embedder paints it.
#[derive(Clone, Debug)]
pub struct CanvasFrame {
    pub width: u32,
    pub height: u32,
    /// Straight-alpha RGBA, rows top to bottom.
    pub rgba: Vec<u8>,
}

pub use crate::canvas::{MAX_CANVAS_PIXELS, MAX_PAGE_PIXELS};

/// What script did to the page's style sheets through the CSSOM
/// ([`Runtime::script_sheets`]), for a host that styles the page with
/// sheets of its own making.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ScriptSheets {
    /// Bumps with every change.
    pub epoch: u64,
    /// Owners (`<style>`, `<link rel=stylesheet>`) whose sheet script
    /// changed, in no order.
    pub overrides: Vec<SheetOverride>,
    /// The document's `adoptedStyleSheets`: their text and media, after
    /// every other sheet.
    pub adopted: Vec<(String, Option<String>)>,
}

/// One owner's sheet as script left it.
#[derive(Clone, Debug, PartialEq)]
pub struct SheetOverride {
    pub owner: NodeId,
    /// The sheet's rules as text (`None`: its own, unchanged).
    pub text: Option<String>,
    /// `sheet.media` as script set it (`None`: the owner's).
    pub media: Option<String>,
    /// `disabled` was set: the sheet does not apply.
    pub disabled: bool,
}

pub struct Runtime {
    agent: Agent,
    host: Box<HostState>,
    task_time: Duration,
}

/// Runs the microtask queue, reporting exceptions; stops at a termination.
fn drain_jobs(cx: &mut Cx<'_>) {
    loop {
        match cx.run_next_job() {
            Ok(true) => {}
            Ok(false) => break,
            Err(Failure::Thrown(value)) => event::report_exception(cx, value),
            Err(Failure::Terminated(why)) => {
                report_termination(cx, &why);
                cx.clear_jobs();
                break;
            }
        }
    }    frames::dispose_pending(cx);
}

fn report_termination(cx: &mut Cx<'_>, why: &Termination) {
    if let Some(h) = binding::host_opt(cx) {
        let text = match why {
            Termination::Budget => "a script ran too long and was stopped".to_string(),
            Termination::Stopped => "a script was stopped".to_string(),
            Termination::OutOfMemory => "a script ran out of memory and was stopped".to_string(),
            Termination::Unsupported(what) => format!("a script used an unsupported feature: {what}"),
            Termination::Internal(what) => format!("a script hit an internal engine error: {what}"),
        };
        let url = h
            .current_script
            .and_then(|node| h.script_urls.get(&node).cloned())
            .unwrap_or_else(|| h.url.href().to_owned());
        h.push_exception(ExceptionEvent {
            text: text.clone(),
            name: "Termination".to_owned(),
            message: text.clone(),
            line: 0,
            column: 0,
            url,
        });
        h.log(ConsoleLevel::Error, text.clone());
        h.errors.push(text);
    }
}

/// Ends a top-level piece of work: clears the agent's termination state
/// and reports how it ended.
fn finish(cx: &mut Cx<'_>, result: JsResult<()>) {
    match cx.finish(result) {
        Ok(()) => {}
        Err(Failure::Thrown(value)) => event::report_exception(cx, value),
        Err(Failure::Terminated(why)) => report_termination(cx, &why),
    }
}

fn run_task(cx: &mut Cx<'_>, task: Task) {
    let result = match task {
        Task::Timer(slot) => run_timer(cx, slot),
        Task::Frame(_) => Ok(()),
        Task::Script(node) => script::run_queued(cx, node),
        Task::Fire(FireEvent::Load) => fire_load(cx),
        Task::Fire(FireEvent::Scroll(element)) => fire_scroll(cx, element),
        Task::Message(slot) => frames::deliver_message(cx, slot),
        Task::HashChange => hash_change(cx),
        Task::PopState => pop_state(cx),
        Task::FrameLoad(frame) => frames::load(cx, frame),
        Task::Net(id) => net::deliver(cx, id),
        Task::Socket => net::deliver_socket(cx),
        Task::Violation => csp::fire_next(cx),
        Task::Storage => storage::fire_next(cx),
        Task::ImageLoad(node) => images::run_load(cx, node),
        Task::Media(node, load_id, job) => media::run(cx, node, load_id, job),
        Task::Geolocation(slot) => run_geolocation(cx, slot),
        Task::GeolocationWatch(id) => run_geolocation_watch(cx, id),
    };
    finish(cx, result);
    drain_jobs(cx);
}

fn run_geolocation(cx: &mut Cx<'_>, slot: u32) -> JsResult<()> {
    let entry = binding::host_opt(cx)
        .and_then(|h| h.geo_requests.get_mut(slot as usize))
        .and_then(Option::take);
    let Some((success, error)) = entry else {
        return Ok(());
    };
    window::deliver_geolocation(cx, success, error)
}

fn run_geolocation_watch(cx: &mut Cx<'_>, id: u32) -> JsResult<()> {
    let entry = binding::host_opt(cx).and_then(|h| h.geo_watches.get(&id).copied());
    let Some((success, error)) = entry else {
        return Ok(());
    };
    window::deliver_geolocation(cx, success, error)
}

fn run_timer(cx: &mut Cx<'_>, slot: u32) -> JsResult<()> {
    let Some(h) = binding::host_opt(cx) else {
        return Ok(());
    };
    let Some(Some(callback)) = h.callbacks.get(slot as usize) else {
        return Ok(());
    };
    let (function, args, repeat, id) = (callback.function, callback.args.clone(), callback.repeat, callback.id);
    if !repeat {
        h.free_callback(slot);
        h.timers.remove(&id);
    }
    let window = h.realm.window;
    let mark = cx.roots_mark();
    cx.root(function);
    for &a in &args {
        cx.root(a);
    }
    let result = window::run_callback(cx, function, window, &args);
    cx.reset_roots(mark);
    result
}

fn hash_change(cx: &mut Cx<'_>) -> JsResult<()> {
    let Some(h) = binding::host_opt(cx) else {
        return Ok(());
    };
    if h.pending_hashchange.is_empty() {
        return Ok(());
    }
    let (old, new) = h.pending_hashchange.remove(0);
    let mark = cx.roots_mark();
    let (slot, event) = event::new_event(cx, binding::Iface::HashChangeEvent, "hashchange", false, false)?;
    cx.root(event);
    let init = cx.new_object();
    cx.root(Value::object(init));
    let o = cx.string(&old);
    let key = cx.key("oldURL");
    cx.create_data_property_or_throw(init, key, o)?;
    let n = cx.string(&new);
    let key = cx.key("newURL");
    cx.create_data_property_or_throw(init, key, n)?;
    if let Some(e) = event.as_object() {
        cx.set_host_slot(e, 0, Value::object(init));
    }
    let result = event::dispatch(cx, slot, TargetKey::Window);
    cx.reset_roots(mark);
    result.map(|_| ())
}

fn pop_state(cx: &mut Cx<'_>) -> JsResult<()> {
    let Some(h) = binding::host_opt(cx) else {
        return Ok(());
    };
    if h.pending_popstate.is_empty() {
        return Ok(());
    }
    let state = h.pending_popstate.remove(0);
    let mark = cx.roots_mark();
    cx.root(state);
    let (slot, event) = event::new_event(cx, binding::Iface::PopStateEvent, "popstate", false, false)?;
    cx.root(event);
    let init = cx.new_object();
    cx.root(Value::object(init));
    let key = cx.key("state");
    cx.create_data_property_or_throw(init, key, state)?;
    if let Some(e) = event.as_object() {
        cx.set_host_slot(e, 0, Value::object(init));
    }
    let result = event::dispatch(cx, slot, TargetKey::Window);
    cx.reset_roots(mark);
    result.map(|_| ())
}

/// `scroll` at the document (bubbling to the window) or at an element.
fn fire_scroll(cx: &mut Cx<'_>, element: Option<NodeId>) -> JsResult<()> {
    let target = match element {
        Some(e) => TargetKey::Node(e),
        None => match binding::host_opt(cx) {
            Some(h) => TargetKey::Node(h.doc.root()),
            None => return Ok(()),
        },
    };
    event::fire(cx, target, "scroll", element.is_none(), false).map(|_| ())
}

fn fire_load(cx: &mut Cx<'_>) -> JsResult<()> {
    let root = match binding::host_opt(cx) {
        Some(h) => {
            h.ready_state = host::ReadyState::Complete;
            h.doc.root()
        }
        None => return Ok(()),
    };
    event::fire(cx, TargetKey::Node(root), "readystatechange", false, false)?;
    event::fire(cx, TargetKey::Window, "load", false, false)?;
    event::fire(cx, TargetKey::Window, "pageshow", false, false)?;
    if let Some(h) = binding::host_opt(cx) {
        h.load_fired = true;
    }
    Ok(())
}

struct ParserHook<'r> {
    runtime: &'r mut Runtime,
}

impl ScriptHook for ParserHook<'_> {
    fn script_end_tag(&mut self, document: &mut Document, script: NodeId) -> Option<String> {
        self.runtime.run_parser_script(document, script)
    }
}

impl Runtime {
    /// A runtime for a document at `options.url`, with the platform objects
    /// installed. `loader` fetches external scripts.
    pub fn new(options: RuntimeOptions, loader: Option<Box<dyn ScriptLoader>>) -> Result<Runtime, String> {
        let url = Url::parse(&options.url, None).map_err(|e| format!("invalid document URL: {e:?}"))?;
        let limits = Limits {
            heap_bytes: options.heap_bytes,
            ..Limits::default()
        };
        let agent = Agent::new(limits);
        let mut host = Box::new(HostState::new(url, options.user_agent.clone()));
        host.loader = loader;
        host.viewport = options.viewport;
        host.dialog_policy = options.dialog_policy;
        host.accept_language = options.accept_language.filter(|s| !s.is_empty());
        host.platform_override = options.platform.filter(|s| !s.is_empty());
        host.emulated_media = options.emulated_media;
        host.timezone_override = options.timezone_override.filter(|s| !s.is_empty());
        host.locale_override = options.locale_override.filter(|s| !s.is_empty());
        host.geolocation_override = options.geolocation_override;
        let mut runtime = Runtime {
            agent,
            host,
            task_time: options.task_time,
        };
        {
            let mut cx = runtime.agent.cx(&mut *runtime.host);
            // The page's realm is the agent's first, and so its current one.
            let realm = cx.create_realm();
            if let Some(h) = binding::host_opt(&mut cx) {
                h.realm_ids.push(realm);
                h.parked.push(binding::RealmData::default());
            }
            let automation = options.automation;
            cx.in_realm(realm, |cx| {
                binding::install(cx);
                if automation {
                    input::install_automation(cx);
                }
                finish(cx, Ok(()));
            });
        }
        Ok(runtime)
    }

    /// A runtime for a document that was parsed without one (a page with no
    /// scripts, whose runtime is made only when something asks to run
    /// script in it, such as DevTools): the document is complete and its
    /// `load` has fired; `forms` is the form state the user left.
    pub fn attach(
        options: RuntimeOptions,
        loader: Option<Box<dyn ScriptLoader>>,
        forms: FormState,
    ) -> Result<Runtime, String> {
        let mut runtime = Runtime::new(options, loader)?;
        runtime.host.ready_state = host::ReadyState::Complete;
        runtime.host.load_fired = true;
        runtime.host.forms = forms;
        Ok(runtime)
    }

    /// Overrides `navigator.userAgent`, `navigator.language`/`languages`, and
    /// `navigator.platform` dynamically on the live runtime.
    pub fn set_user_agent_override(
        &mut self,
        user_agent: String,
        accept_language: Option<String>,
        platform: Option<String>,
    ) {
        if !user_agent.is_empty() {
            self.host.user_agent = user_agent;
        }
        self.host.accept_language = accept_language.filter(|s| !s.is_empty());
        self.host.platform_override = platform.filter(|s| !s.is_empty());
    }

    /// Updates the emulated CSS media type and media features (`matchMedia`,
    /// `getComputedStyle`), invalidating cached computed styles.
    pub fn set_emulated_media(&mut self, media: EmulatedMedia) {
        if self.host.emulated_media != media {
            self.host.emulated_media = media;
            self.host.styles = None;
            self.host.style_generation = self.host.style_generation.wrapping_add(1);
        }
    }

    /// Disables or re-enables page script execution (timers, animation frames,
    /// and DOM event handlers) and updates `@media (scripting)`.
    pub fn set_script_execution_disabled(&mut self, disabled: bool) {
        if self.host.script_disabled != disabled {
            self.host.script_disabled = disabled;
            self.host.styles = None;
            self.host.style_generation = self.host.style_generation.wrapping_add(1);
        }
    }

    /// Overrides the runtime's default IANA time zone (`None` or empty clears).
    pub fn set_timezone_override(&mut self, timezone_id: Option<String>) {
        self.host.timezone_override = timezone_id.filter(|s| !s.is_empty());
    }

    /// Overrides the runtime's default BCP 47 locale (`None` or empty clears).
    pub fn set_locale_override(&mut self, locale: Option<String>) {
        self.host.locale_override = locale.filter(|s| !s.is_empty());
    }

    /// Overrides or clears `navigator.geolocation` coordinates and notifies
    /// active `watchPosition` listeners on the event loop.
    pub fn set_geolocation_override(&mut self, geo: Option<GeolocationOverride>) {
        self.host.geolocation_override = geo;
        let ids: Vec<u32> = self.host.geo_watches.keys().copied().collect();
        for id in ids {
            self.host
                .event_loop
                .post_task(feather_webcore::TaskSource::DomManipulation, Task::GeolocationWatch(id));
        }
    }

    /// Gives the page its network (the session's fetcher, sockets) and
    /// its policies (CSP and referrer policy headers, shared storage).
    /// Call before parsing.
    pub fn set_network(&mut self, network: Network) {
        let h = &mut *self.host;
        h.net.fetcher = network.fetcher;
        h.net.sockets_connector = network.sockets;
        for (value, report_only) in &network.csp {
            h.csp.add(value, *report_only, feather_security::csp::CspSource::HttpHeader);
        }
        if let Some(p) = network.referrer_policy {
            h.referrer_policy = p;
        }
        if network.local_storage.is_some() {
            h.shared_local = network.local_storage;
        }
        if network.session_storage.is_some() {
            h.shared_session = network.session_storage;
        }
    }

    /// The flag that stops running script from another thread.
    pub fn stop_flag(&self) -> Arc<AtomicBool> {
        self.agent.stop_flag()
    }

    fn enter(&mut self, doc: &mut Document) {
        std::mem::swap(&mut self.host.doc, doc);
    }

    fn leave(&mut self, doc: &mut Document) {
        std::mem::swap(&mut self.host.doc, doc);
    }

    /// Runs `f` with the document lent to the host and a deadline set; then
    /// runs the microtasks.
    fn with_cx<R>(&mut self, doc: &mut Document, f: impl FnOnce(&mut Cx<'_>) -> R) -> R {
        self.enter(doc);
        self.agent.set_deadline(Some(Instant::now() + self.task_time));
        let result = {
            let mut cx = self.agent.cx(&mut *self.host);
            let r = f(&mut cx);
            drain_jobs(&mut cx);
            r
        };
        self.agent.set_deadline(None);
        forms::sync_selects(&mut self.host);
        self.leave(doc);
        result
    }

    /// Parses a document, running its parser-inserted scripts as their end
    /// tags are seen (with `document.write` inserting at that point).
    pub fn parse_document(&mut self, html: &str) -> Document {
        let options = ParseOptions {
            scripting: true,
            ..ParseOptions::default()
        };
        self.host.parsing = true;
        self.host.ready_state = host::ReadyState::Loading;
        let output = {
            let mut hook = ParserHook { runtime: self };
            feather_html::parse_document_scripted(html, &options, &mut hook)
        };
        self.host.parsing = false;
        output.document
    }

    fn run_parser_script(&mut self, document: &mut Document, script: NodeId) -> Option<String> {
        self.host.write_buffer = Some(String::new());
        self.with_cx(document, |cx| {
            if let Some(h) = binding::host_opt(cx) {
                media::scan_new(h);
                images::scan_new(h);
            }
            let r = custom_elements::upgrade_connected(cx);
            finish(cx, r);
        });
        self.with_cx(document, |cx| {
            let r = script::prepare(cx, script, true);
            finish(cx, r);
        });
        self.host.write_buffer.take().filter(|w| !w.is_empty())
    }

    /// The end of parsing: `defer` scripts, `DOMContentLoaded`, and the
    /// `load` event queued.
    pub fn finish_parsing(&mut self, doc: &mut Document) {
        self.with_cx(doc, |cx| {
            let result = (|| {
                if let Some(h) = binding::host_opt(cx) {
                    media::scan_new(h);
                    images::scan_new(h);
                }
                custom_elements::upgrade_connected(cx)?;
                frames::after_parsing(cx)?;
                let root = match binding::host_opt(cx) {
                    Some(h) => {
                        h.ready_state = host::ReadyState::Interactive;
                        h.doc.root()
                    }
                    None => return Ok(()),
                };
                event::fire(cx, TargetKey::Node(root), "readystatechange", false, false)?;
                script::run_deferred(cx)?;
                event::fire(cx, TargetKey::Node(root), "DOMContentLoaded", true, false)?;
                Ok(())
            })();
            finish(cx, result);
        });
        self.host
            .event_loop
            .post_task(feather_webcore::TaskSource::DomManipulation, Task::Fire(FireEvent::Load));
    }

    /// Runs the tasks and timers that are due, each under the task time
    /// limit, for at most `budget` of wall time. Returns true if work that
    /// is due now is left.
    pub fn run_until_idle(&mut self, doc: &mut Document, budget: Duration) -> bool {
        if self.host.script_disabled {
            return false;
        }
        let start = Instant::now();
        self.enter(doc);
        let mut more = false;
        let mut turns = 0u64;
        loop {
            {
                let h = &mut *self.host;
                h.net.poll(&h.event_loop);
                media::poll(h);
            }
            let now = self.host.now_ms() as u64;
            if !self.host.event_loop.has_immediate_work(now) {
                break;
            }
            // At least one turn runs, whatever the budget.
            if turns > 0 && start.elapsed() >= budget {
                more = true;
                break;
            }
            turns += 1;
            let event_loop = Rc::clone(&self.host.event_loop);
            self.agent.set_deadline(Some(Instant::now() + self.task_time));
            let mut cx = self.agent.cx(&mut *self.host);
            event_loop.step_turn_with(now, &mut cx, |cx, task| run_task(cx, task), |_, _| {});
            drain_jobs(&mut cx);
        }
        self.agent.set_deadline(None);
        forms::sync_selects(&mut self.host);
        self.leave(doc);
        more
    }

    /// Runs the animation frame callbacks (the "update the rendering"
    /// step); returns how many ran.
    pub fn run_animation_frame(&mut self, doc: &mut Document) -> usize {
        if self.host.script_disabled {
            return 0;
        }
        if !self.host.anim_external {
            // Update animations and send events: styling moves the
            // timeline and finds what started, iterated and ended.
            self.with_cx(doc, |cx| {
                let r = anim::update_rendering(cx);
                finish(cx, r);
                drain_jobs(cx);
            });
        } else {
            self.host.tick_animations_now();
        }
        if self.host.event_loop.pending_raf_count() == 0 {
            return 0;
        }
        let event_loop = Rc::clone(&self.host.event_loop);
        let now = self.host.now_ms();
        self.with_cx(doc, |cx| {
            let report = event_loop.run_animation_frames_with(
                now as u64,
                cx,
                |cx, _, task| {
                    if let Task::Frame(slot) = task {
                        let r = run_frame(cx, slot, now);
                        finish(cx, r);
                    }
                },
                |_, _| {},
            );
            report.executed
        })
    }

    /// Milliseconds until the next timer is due (0 if work is ready now).
    pub fn next_wakeup_ms(&self) -> Option<u64> {
        let now = self.host.now_ms() as u64;
        if self.host.event_loop.has_immediate_work(now) {
            return Some(0);
        }
        let timer = self.host.event_loop.next_due_ms().map(|due| due.saturating_sub(now));
        if self.host.net.in_flight() {
            // The network answers on other threads: come back soon.
            return Some(timer.map_or(5, |t| t.min(5)));
        }
        if self.host.media.active() {
            // So do media players.
            return Some(timer.map_or(10, |t| t.min(10)));
        }
        timer
    }

    /// Whether script asked for an animation frame, or (when the runtime
    /// keeps the timeline) animations run or have events to send.
    pub fn wants_animation_frame(&self) -> bool {
        self.host.event_loop.pending_raf_count() > 0 || self.animating()
    }

    fn animating(&self) -> bool {
        !self.host.anim_external && (!self.host.anim_events.is_empty() || !self.host.animations.is_idle())
    }

    /// Whether any task, timer or frame is pending.
    pub fn has_pending_work(&self) -> bool {
        self.host.event_loop.has_pending_work()
            || self.host.net.busy()
            || self.host.media.active()
            || self.animating()
    }

    /// The embedder renders the page with an animation timeline of its
    /// own and gives its events ([`dispatch_animation_events`](Self::dispatch_animation_events)):
    /// the runtime's timeline then serves only `getComputedStyle`, and
    /// animation frames do not style the page.
    pub fn set_host_animations(&mut self) {
        self.host.anim_external = true;
        self.host.anim_events.clear();
    }

    /// Dispatches the events of the host's own animation timeline (the
    /// one it renders with) as `AnimationEvent`s and `TransitionEvent`s,
    /// and has the runtime's timeline serve only `getComputedStyle` from
    /// then on. Call after each rendering with
    /// `feather_style::Animations::take_events`.
    pub fn dispatch_animation_events(&mut self, doc: &mut Document, events: Vec<feather_style::AnimationEvent>) {
        self.host.anim_external = true;
        self.host.tick_animations_now();
        if events.is_empty() {
            return;
        }
        self.with_cx(doc, |cx| {
            let r = anim::dispatch(cx, events);
            finish(cx, r);
            drain_jobs(cx);
        });
    }

    /// Advances the runtime's animation timeline to `now` (for an embedder
    /// driving its own animation frames). Returns whether any running
    /// animation or transition moved.
    pub fn tick_animations(&mut self) -> bool {
        self.host.tick_animations_now()
    }

    /// Whether any asynchronous network request (`fetch`, `XHR`, WebSocket) is
    /// still in flight or has unread events.
    pub fn has_in_flight_net(&self) -> bool {
        self.host.net.in_flight()
    }

    /// Whether the `load` event has been fired.
    pub fn load_fired(&self) -> bool {
        self.host.load_fired
    }

    /// Evaluates `source` with full CDP `Runtime.evaluate` semantics
    /// (`returnByValue`, `awaitPromise`, `objectGroup`, `silent`).
    pub fn evaluate_cdp(
        &mut self,
        doc: &mut Document,
        source: &str,
        options: CdpEvalOptions,
    ) -> Result<CdpEvalOutcome, String> {
        self.host.maybe_tick_external_animations();
        self.with_cx(doc, |cx| cdp_remote::evaluate_in_cx(cx, source, options))
    }

    /// Invokes `function_declaration` with `this` resolved from `object_id`
    /// (or `window` if `None`) and CDP call `arguments`.
    pub fn call_function_on(
        &mut self,
        doc: &mut Document,
        function_declaration: &str,
        object_id: Option<&str>,
        arguments: &[CdpCallArgument],
        options: CdpEvalOptions,
    ) -> Result<CdpEvalOutcome, String> {
        self.host.maybe_tick_external_animations();
        self.with_cx(doc, |cx| {
            cdp_remote::call_function_on_in_cx(
                cx,
                function_declaration,
                object_id,
                arguments,
                options,
            )
        })
    }

    /// Polls a pending `awaitPromise: true` evaluation handle returned as
    /// [`CdpEvalOutcome::Pending`]. Returns `None` while still unsettled.
    pub fn poll_cdp_promise(
        &mut self,
        doc: &mut Document,
        pending_id: u64,
    ) -> Option<Result<(CdpRemoteObject, Option<String>), String>> {
        self.with_cx(doc, |cx| cdp_remote::poll_pending_in_cx(cx, pending_id))
    }

    /// Cancels and removes a pending `awaitPromise: true` evaluation handle.
    pub fn cancel_cdp_promise(&mut self, pending_id: u64) {
        self.host.pending_cdp_promises.remove(&pending_id);
    }

    /// Releases a pinned CDP RemoteObject handle by `object_id`.
    pub fn release_object(&mut self, object_id: &str) -> bool {
        self.host.remote_objects.remove(object_id).is_some()
    }

    /// Releases all pinned CDP RemoteObjects belonging to `object_group`.
    pub fn release_object_group(&mut self, object_group: &str) {
        self.host
            .remote_objects
            .retain(|_, (_, grp)| grp.as_deref() != Some(object_group));
    }

    /// Resolves a DOM `NodeId` to a pinned CDP `RemoteObject`.
    pub fn resolve_node_to_object(
        &mut self,
        doc: &mut Document,
        node: NodeId,
        object_group: Option<String>,
    ) -> Result<CdpRemoteObject, String> {
        self.with_cx(doc, |cx| cdp_remote::resolve_node_in_cx(cx, node, object_group))
    }

    /// Returns the DOM `NodeId` backed by a pinned CDP `object_id`, if it is a DOM node.
    pub fn object_to_node(&self, object_id: &str) -> Option<NodeId> {
        let (val, _) = self.host.remote_objects.get(object_id)?;
        let word = self.agent.host_data_of(*val)?;
        let (tag, id) = host::split(word);
        if tag == host::TAG_NODE {
            NodeId::from_raw(id)
        } else {
            None
        }
    }

    /// Runs `source` as a script and describes its completion value.
    pub fn evaluate(&mut self, doc: &mut Document, source: &str) -> Evaluation {
        self.host.maybe_tick_external_animations();
        self.with_cx(doc, |cx| {
            let realm = cx.current_realm();
            if let Some(h) = binding::host_opt(cx) {
                h.incumbent_realm.push(0);
            }
            let result = cx.eval_script_nested(source, realm);
            if let Some(h) = binding::host_opt(cx) {
                h.incumbent_realm.pop();
            }
            let evaluation = match result {
                Ok(value) => {
                    let mark = cx.roots_mark();
                    cx.root(value);
                    let kind = if value.is_null() {
                        "object".to_string()
                    } else {
                        let t = cx.type_of(value);
                        cx.to_rust_string(t).unwrap_or_default()
                    };
                    let text = window::display(cx, value, 0);
                    cx.reset_roots(mark);
                    Evaluation {
                        kind,
                        text,
                        number: value.as_number(),
                        boolean: value.as_boolean(),
                        exception: None,
                    }
                }
                Err(feather_js::Thrown::Exception) => {
                    let e = cx.take_exception();
                    let (name, message) = cx.describe_exception(e);
                    Evaluation {
                        kind: "undefined".into(),
                        text: String::new(),
                        number: None,
                        boolean: None,
                        exception: Some(if message.is_empty() { name } else { format!("{name}: {message}") }),
                    }
                }
                Err(feather_js::Thrown::Terminate) => Evaluation {
                    kind: "undefined".into(),
                    text: String::new(),
                    number: None,
                    boolean: None,
                    exception: Some("the script was stopped (time or memory limit)".into()),
                },
            };
            finish(cx, Ok(()));
            evaluation
        })
    }

    /// A trusted `click` at `node` with its activation behavior, as
    /// `click()` makes it but trusted (a keyboard press, an accessibility
    /// action).
    pub fn click(&mut self, doc: &mut Document, node: NodeId) {
        self.with_cx(doc, |cx| {
            let r = forms::click(cx, node, true);
            finish(cx, r);
        });
    }

    fn input(
        &mut self,
        doc: &mut Document,
        f: impl FnOnce(&mut Cx<'_>) -> JsResult<InputOutcome>,
    ) -> InputOutcome {
        if self.host.script_disabled {
            return InputOutcome::default();
        }
        self.with_cx(doc, |cx| {
            let mut outcome = InputOutcome::default();
            let r = f(cx).map(|o| outcome = o);
            finish(cx, r);
            outcome
        })
    }

    /// The pointer moved (UI Events boundary events, `pointermove`,
    /// `mousemove`).
    pub fn pointer_move(&mut self, doc: &mut Document, pointer: &PointerInput) -> InputOutcome {
        self.input(doc, |cx| input::pointer_move(cx, pointer))
    }

    /// A button went down: `pointerdown`, `mousedown`, then focus moves
    /// to what was pressed unless canceled.
    pub fn pointer_down(&mut self, doc: &mut Document, pointer: &PointerInput) -> InputOutcome {
        self.input(doc, |cx| input::pointer_down(cx, pointer))
    }

    /// A button came up: `pointerup`, `mouseup`, and the click
    /// (`click` with activation behavior and `dblclick`, or `auxclick`
    /// and `contextmenu`). A link followed or a form sent comes out
    /// through [`take_navigation_request`](Self::take_navigation_request)
    /// and [`take_submission`](Self::take_submission).
    pub fn pointer_up(&mut self, doc: &mut Document, pointer: &PointerInput) -> InputOutcome {
        self.input(doc, |cx| input::pointer_up(cx, pointer))
    }

    /// The wheel turned (`delta` in pixels for `mode` 0, lines for 1,
    /// pages for 2). `prevented`: do not scroll.
    pub fn wheel(&mut self, doc: &mut Document, pointer: &PointerInput, delta: (f64, f64), mode: u32) -> InputOutcome {
        self.input(doc, |cx| input::wheel(cx, pointer, delta, mode))
    }

    /// A key went down: `keydown` at the focused element (or the body),
    /// then its default action. Characters come by [`text_input`](Self::text_input).
    pub fn key_down(&mut self, doc: &mut Document, key: &KeyInput) -> InputOutcome {
        self.input(doc, |cx| input::key_down(cx, key))
    }

    /// A key came up: `keyup` (a space released on a button clicks it).
    pub fn key_up(&mut self, doc: &mut Document, key: &KeyInput) -> InputOutcome {
        self.input(doc, |cx| input::key_up(cx, key))
    }

    /// Characters typed: `keypress`, `beforeinput`, the insertion into
    /// the focused text control, `input` (none after a canceled
    /// `keydown`).
    pub fn text_input(&mut self, doc: &mut Document, text: &str, modifiers: KeyModifiers) -> InputOutcome {
        self.input(doc, |cx| input::text_input(cx, text, modifiers))
    }

    /// The embedder scrolled the viewport (`element` `None`) or an
    /// element to `position`: `scroll` follows in a task.
    pub fn scrolled(&mut self, element: Option<NodeId>, position: (f64, f64)) {
        input::scrolled(&mut self.host, element, position);
    }

    /// Moves focus to `element` (`None`: away), with the focus events.
    pub fn focus(&mut self, doc: &mut Document, element: Option<NodeId>) -> bool {
        self.with_cx(doc, |cx| {
            let mut moved = false;
            let r = forms::move_focus(cx, element).map(|m| moved = m);
            finish(cx, r);
            moved
        })
    }

    /// The element with focus.
    pub fn focused(&self) -> Option<NodeId> {
        self.host.forms.focused()
    }

    /// The form state (values typed or set, checkedness, selected
    /// options, focus) that layout paints from.
    pub fn forms(&self) -> &FormState {
        &self.host.forms
    }

    /// Exchanges the runtime's form state with `forms`: an embedder that
    /// keeps the state lends it for each call and takes it back.
    pub fn swap_forms(&mut self, forms: &mut FormState) {
        std::mem::swap(&mut self.host.forms, forms);
    }

    /// A form submission the page made (a submit button, `requestSubmit`,
    /// `submit()`), to send.
    pub fn take_submission(&mut self) -> Option<FormSubmission> {
        self.host.submission.take()
    }

    /// Runs a full collection now.
    pub fn collect_garbage(&mut self, doc: &mut Document) {
        self.with_cx(doc, |cx| cx.collect());
    }

    /// Drops the compiled scripts' re-parse state (about 15 bytes per
    /// source byte), for an embedder whose page went idle; functions first
    /// called later parse their script again.
    pub fn release_compile_state(&self) {
        self.agent.release_compile_state();
    }

    /// The console messages written since the last call.
    pub fn take_console(&mut self) -> Vec<ConsoleMessage> {
        std::mem::take(&mut self.host.console)
    }

    /// Updates how subsequent `window.alert`/`confirm`/`prompt` calls respond.
    pub fn set_dialog_policy(&mut self, policy: DialogPolicy) {
        self.host.dialog_policy = policy;
    }

    /// Modal dialogs (`alert`, `confirm`, `prompt`) triggered since the last call.
    pub fn take_dialogs(&mut self) -> Vec<DialogEvent> {
        std::mem::take(&mut self.host.dialogs)
    }

    /// Structured uncaught JavaScript exceptions recorded since the last call.
    pub fn take_exceptions(&mut self) -> Vec<ExceptionEvent> {
        std::mem::take(&mut self.host.exceptions)
    }

    /// Uncaught errors no `onerror` handler took, in order.
    pub fn errors(&self) -> &[String] {
        &self.host.errors
    }

    /// The document's address (scripts may change it with `pushState`).
    pub fn url(&self) -> String {
        self.host.url.href().to_string()
    }

    /// A navigation script asked for (`location.href = ...`), if any.
    pub fn take_navigation_request(&mut self) -> Option<String> {
        self.host.navigation_request.take()
    }

    /// A cross-document history traversal script asked for (`history.back()`,
    /// `history.forward()`, `history.go(delta)`), or `Some(0)` for reload.
    pub fn take_history_request(&mut self) -> Option<i32> {
        self.host.history_request.take()
    }

    /// Updates the reported `history.length` from the embedder's tab history.
    pub fn set_history_length(&mut self, len: usize) {
        let extra = self.host.history_entries.len().saturating_sub(1);
        self.host.history_length = len.max(1).saturating_add(extra);
    }

    /// Updates the viewport size in CSS pixels (`innerWidth` / `innerHeight`,
    /// media queries, CSSOM View layout).
    pub fn set_viewport(&mut self, viewport: (u32, u32)) {
        if self.host.viewport != viewport {
            self.host.viewport = viewport;
            self.host.style_generation = self.host.style_generation.wrapping_add(1);
        }
    }

    /// Synchronizes the stored scroll position without queuing a `scroll`
    /// event (for clamping or initializing a lazily attached runtime).
    pub fn set_scroll_silent(&mut self, element: Option<NodeId>, position: (f64, f64)) {
        match element {
            None => self.host.scroll = position,
            Some(e) => {
                if position == (0.0, 0.0) {
                    self.host.element_scroll.remove(&e);
                } else {
                    self.host.element_scroll.insert(e, position);
                }
            }
        }
    }

    /// Element scroll changes script made since the last call, for the
    /// embedder to paint and hit-test with.
    pub fn take_element_scroll_requests(&mut self) -> Vec<(NodeId, (f64, f64))> {
        self.host.element_scroll_requests.drain().collect()
    }

    /// Changes to form control state that layout does not see in the
    /// tree (`input.value = ...`); bumps with each.
    pub fn state_epoch(&self) -> u64 {
        self.host
            .value_epoch
            .wrapping_add(sheets::epoch(&self.host))
            .wrapping_add(anim::epoch(&self.host))
    }

    /// Bumps whenever script changes the page's style sheets through the
    /// CSSOM (`insertRule`, `disabled`, `replaceSync`,
    /// `adoptedStyleSheets`, ...); 0 while it touched none.
    pub fn script_sheets_epoch(&self) -> u64 {
        sheets::epoch(&self.host)
    }

    /// What script did to the page's style sheets, for a host that styles
    /// the page itself; `None` while script touched none.
    pub fn script_sheets(&mut self, doc: &mut Document) -> Option<ScriptSheets> {
        self.host.cssom.as_ref()?;
        self.enter(doc);
        let r = sheets::script_sheets(&self.host);
        self.leave(doc);
        r
    }

    /// Gives the runtime the embedder's layout, for CSSOM View. Without
    /// one, script sees every element without a box.
    pub fn set_layout(&mut self, layout: Box<dyn PageLayout>) {
        self.host.layout = Some(layout);
    }

    /// Where script scrolled the page to (`window.scrollTo` and the like)
    /// since the last call, for the embedder to show.
    pub fn take_scroll_request(&mut self) -> Option<(f64, f64)> {
        self.host.scroll_request.take()
    }

    pub fn stats(&self) -> RuntimeStats {
        let h = &self.host;
        RuntimeStats {
            heap_bytes: self.agent.heap_bytes(),
            wrappers: h.wrappers.len(),
            listeners: h.listeners.count(),
            collections: h.collections.iter().flatten().count(),
            timers: h.timers.len(),
            scripts_run: h.scripts_run,
            gc_count: self.agent.collections(),
            canvas_bytes: h.canvas.backing_bytes(),
            image_bytes: h.images.bytes() + h.media.bytes(),
        }
    }

    /// Bumps whenever a canvas element's pixels may have changed (drawing,
    /// a resize, a context made or collected): the embedder paints again
    /// only when it moved.
    pub fn canvas_epoch(&self) -> u64 {
        self.host.canvas.epoch
    }

    /// The bitmap of canvas element `node`, if script drew on it (`None`:
    /// a transparent canvas with no pixels).
    pub fn canvas_frame(&self, node: NodeId) -> Option<CanvasFrame> {
        canvas::frame(&self.host, node)
    }

    /// The frame video element `node` shows now (`None` before it has one,
    /// or while the page is hidden). Asking keeps its player decoding for
    /// a moment: the embedder asks only for videos it paints.
    pub fn video_frame(&self, node: NodeId) -> Option<CanvasFrame> {
        media::embedder_frame(&self.host, node)
    }

    /// The canvas elements with a context and the video elements with a
    /// picture: what [`canvas_frame`](Self::canvas_frame) and
    /// [`video_frame`](Self::video_frame) can give pixels for.
    pub fn bitmap_nodes(&self) -> (Vec<NodeId>, Vec<NodeId>) {
        (self.host.canvas.nodes(), self.host.media.video_nodes())
    }

    /// [`canvas_epoch`](Self::canvas_epoch) and
    /// [`media_epoch`](Self::media_epoch) together: moves when a canvas
    /// or a video may show something new.
    pub fn paint_epoch(&self) -> u64 {
        self.host.canvas.epoch.wrapping_add(self.host.media.epoch)
    }

    /// Bumps when a video shows a new frame or a media element's resource
    /// changed: the embedder paints again only when it moved.
    pub fn media_epoch(&self) -> u64 {
        self.host.media.epoch
    }

    /// The page went into the background (or came back): its media
    /// elements decode nothing while it is hidden.
    pub fn set_page_hidden(&mut self, hidden: bool) {
        self.host.media.set_hidden(hidden);
    }

    /// Supplies the natural pixel dimensions of an `<img>` element that the
    /// embedder has already fetched and probed, so `naturalWidth`,
    /// `naturalHeight`, `width` and `height` report them without fetching
    /// the image a second time. Passing `(0, 0)` clears any supplied size.
    pub fn set_image_dimensions(&mut self, node: NodeId, width: u32, height: u32) {
        images::set_embedder_dimensions(&mut self.host, node, width, height);
    }

    /// Bytes of host-side tables per wrapper (the wrapper table's entry),
    /// to add to the heap cost of a wrapper object.
    pub fn wrapper_table_bytes(&self) -> usize {
        let h = &self.host;
        // A hash table entry: key, value, one control byte.
        let entry = std::mem::size_of::<u32>() + std::mem::size_of::<feather_js::ObjRef>() + 1;
        h.wrappers.capacity() * entry
    }
}

fn run_frame(cx: &mut Cx<'_>, slot: u32, now: f64) -> JsResult<()> {
    let Some(h) = binding::host_opt(cx) else {
        return Ok(());
    };
    let Some(Some(callback)) = h.callbacks.get(slot as usize) else {
        return Ok(());
    };
    let (function, id) = (callback.function, callback.id);
    h.free_callback(slot);
    h.frames.remove(&id);
    let window = h.realm.window;
    let mark = cx.roots_mark();
    cx.root(function);
    let result = window::run_callback(cx, function, window, &[Value::number(now)]);
    cx.reset_roots(mark);
    result
}
