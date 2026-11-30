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
mod collections;
mod dom;
mod elements;
mod event;
mod forms;
mod host;
mod input;
mod misc;
mod prelude;
mod script;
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
pub use crate::input::{InputOutcome, KeyInput, KeyModifiers, PointerInput};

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

/// Fetches the source of external scripts (blocking).
pub trait ScriptLoader {
    fn fetch(&mut self, url: &str) -> Result<String, String>;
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
    }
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
        Task::Message(slot) => post_message(cx, slot),
        Task::HashChange => hash_change(cx),
    };
    finish(cx, result);
    drain_jobs(cx);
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

fn post_message(cx: &mut Cx<'_>, slot: u32) -> JsResult<()> {
    let Some(h) = binding::host_opt(cx) else {
        return Ok(());
    };
    let data = h.callbacks.get(slot as usize).and_then(Option::as_ref).map_or(Value::UNDEFINED, |c| c.function);
    h.free_callback(slot);
    let origin = h.url.origin();
    let window = h.realm.window;
    let mark = cx.roots_mark();
    cx.root(data);
    let (event_slot, event) = event::new_event(cx, binding::Iface::MessageEvent, "message", false, false)?;
    cx.root(event);
    let init = cx.new_object();
    cx.root(Value::object(init));
    let key = cx.key("data");
    cx.create_data_property_or_throw(init, key, data)?;
    let origin = cx.string(&origin);
    let key = cx.key("origin");
    cx.create_data_property_or_throw(init, key, origin)?;
    let key = cx.key("source");
    cx.create_data_property_or_throw(init, key, window)?;
    let empty = cx.string("");
    let key = cx.key("lastEventId");
    cx.create_data_property_or_throw(init, key, empty)?;
    if let Some(o) = event.as_object() {
        cx.set_host_slot(o, 0, Value::object(init));
    }
    let result = event::dispatch(cx, event_slot, TargetKey::Window);
    cx.reset_roots(mark);
    result.map(|_| ())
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
        let mut runtime = Runtime {
            agent,
            host,
            task_time: options.task_time,
        };
        {
            let mut cx = runtime.agent.cx(&mut *runtime.host);
            // The page's realm is the agent's first, and so its current one.
            let realm = cx.create_realm();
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
        let start = Instant::now();
        self.enter(doc);
        let mut more = false;
        let mut turns = 0u64;
        loop {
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
        self.host.event_loop.next_due_ms().map(|due| due.saturating_sub(now))
    }

    /// Whether script asked for an animation frame.
    pub fn wants_animation_frame(&self) -> bool {
        self.host.event_loop.pending_raf_count() > 0
    }

    /// Whether any task, timer or frame is pending.
    pub fn has_pending_work(&self) -> bool {
        self.host.event_loop.has_pending_work()
    }

    /// Whether the `load` event has been fired.
    pub fn load_fired(&self) -> bool {
        self.host.load_fired
    }

    /// Runs `source` as a script and describes its completion value.
    pub fn evaluate(&mut self, doc: &mut Document, source: &str) -> Evaluation {
        self.with_cx(doc, |cx| {
            let realm = cx.current_realm();
            let result = cx.eval_script_nested(source, realm);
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

    /// The console messages written since the last call.
    pub fn take_console(&mut self) -> Vec<ConsoleMessage> {
        std::mem::take(&mut self.host.console)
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

    /// Changes to form control state that layout does not see in the
    /// tree (`input.value = ...`); bumps with each.
    pub fn state_epoch(&self) -> u64 {
        self.host.value_epoch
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
        }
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
