//! Frames: `<iframe>` and `<frame>` browsing contexts (HTML §4.8.5,
//! §7.3), each with a document of its own and, once script needs one, a
//! global of its own (a realm with every interface).
//!
//! A frame is made when its element is in a document that has a browsing
//! context (the page's, or a frame's): by the insertion steps, or for
//! elements the parser made, when script first asks (`contentDocument`)
//! and at the end of parsing. It starts with an `about:blank` document;
//! `srcdoc`, or a same-origin `src` fetched through the runtime's loader,
//! replaces it in a task, whose scripts then run in the frame's realm
//! before `load` fires at the frame's window and at the element. A
//! cross-origin `src` is not loaded (the frame stays `about:blank`). A
//! frame whose element leaves its document is discarded: its document is
//! then like any other and is freed when nothing reaches it.
//!
//! A discarded frame's realm, and the realm of a document a frame
//! navigated away from, is disposed of (`Cx::dispose_realm`) after the
//! task, so its global and everything only it reaches can be collected.
//! Script navigates a frame through its element's `src` or its window's
//! `location`. A frame showing a cross-origin address is opaque: its
//! `contentDocument` is null and its window and location are stand-ins
//! that allow only what HTML lets other origins do (`postMessage`,
//! `location.href = ...`, `closed`, `length`, `parent`, ...).

use feather_dom::{NodeId, NodeKind, atom};
use feather_js::{Args, Cx, JsResult, RealmId, Value};
use feather_url::Url;
use feather_webcore::TaskSource;

use crate::binding::{RealmData, host, host_opt, this_element, wrap};
use crate::event::TargetKey;
use crate::host::{HostState, Task};

pub(crate) struct Frame {
    pub element: NodeId,
    /// The document it shows.
    pub doc: NodeId,
    /// Its realm (index into `HostState::realm_ids`), made when first
    /// needed.
    pub realm: Option<usize>,
    /// The custom event target slot of its window.
    pub target: Option<u32>,
    pub alive: bool,
    /// Where script navigated it (its window's `location`), for the next load.
    pub nav: Option<String>,
    /// It shows (or was sent to) a cross-origin address.
    pub cross_origin: bool,
    /// It loaded a document other than its first `about:blank`.
    pub navigated: bool,
    /// The opaque stand-in for its window (cross-origin).
    pub opaque: Value,
}

/// The most frames a page may make (each realm costs about a megabyte).
const MAX_FRAMES: usize = 64;

fn is_frame_element(doc: &feather_dom::Document, n: NodeId) -> bool {
    doc.is_html_element(n, atom::IFRAME) || doc.is_html_element(n, atom::FRAME)
}

impl HostState {
    /// Whether the active realm data is a frame's.
    pub(crate) fn sync_realm(&mut self, current: RealmId) {
        if self.realm_ids.len() <= 1 {
            return;
        }
        if self.realm_ids.get(self.realm_index) == Some(&current) {
            return;
        }
        if let Some(i) = self.realm_ids.iter().position(|r| *r == current) {
            let old = std::mem::take(&mut self.realm);
            if let Some(slot) = self.parked.get_mut(self.realm_index) {
                *slot = old;
            }
            self.realm = self.parked.get_mut(i).map(std::mem::take).unwrap_or_default();
            self.realm_index = i;
        }
    }

    /// The data of realm `i`.
    pub(crate) fn realm_data(&self, i: usize) -> Option<&RealmData> {
        if i == self.realm_index { Some(&self.realm) } else { self.parked.get(i) }
    }

    /// The realm index that wrappers of `node`'s nodes get their
    /// prototypes from: its document's frame's, else the page's (0).
    pub(crate) fn realm_index_of(&self, node: NodeId) -> usize {
        if self.frame_list.is_empty() {
            return 0;
        }
        let d = self.node_document(node);
        self.docs
            .get(&d.get())
            .and_then(|data| data.frame)
            .and_then(|f| self.frame_list.get(f as usize))
            .and_then(|f| f.realm)
            .unwrap_or(0)
    }

    /// The frame showing document `doc`, if it is alive.
    pub(crate) fn frame_of_doc(&self, doc: NodeId) -> Option<u32> {
        let f = self.docs.get(&doc.get())?.frame?;
        self.frame_list.get(f as usize).filter(|fr| fr.alive && fr.doc == doc).map(|_| f)
    }

    /// Whether `node` is in a document with a browsing context (the
    /// page's, connected, or a live frame's).
    pub(crate) fn in_browsing_context(&self, node: NodeId) -> bool {
        if node == self.doc.root() || self.doc.is_connected(node) {
            return true;
        }
        if self.frame_list.is_empty() {
            return false;
        }
        let root = crate::util::root_of(&self.doc, node);
        self.doc.kind(root) == NodeKind::Document && self.frame_of_doc(root).is_some()
    }

    /// The window event target of document `doc`: the page's window, a
    /// frame's, or none.
    pub(crate) fn window_key_of_doc(&self, doc: NodeId) -> Option<TargetKey> {
        if doc == self.doc.root() {
            return Some(TargetKey::Window);
        }
        let f = self.frame_of_doc(doc)?;
        self.frame_list.get(f as usize)?.target.map(TargetKey::Custom)
    }

    /// The window event target that `value` is, if it is a window.
    pub(crate) fn window_key(&self, value: Value) -> Option<TargetKey> {
        if self.realm_data(0).is_some_and(|r| r.window == value) {
            return Some(TargetKey::Window);
        }
        if self.frame_list.is_empty() {
            return None;
        }
        for frame in &self.frame_list {
            if let (Some(ri), Some(slot)) = (frame.realm, frame.target)
                && self.realm_data(ri).is_some_and(|r| r.window == value)
            {
                return Some(TargetKey::Custom(slot));
            }
        }
        None
    }

    /// The window of the active realm, as an event target.
    pub(crate) fn current_window_key(&self) -> TargetKey {
        match self.realm.frame.and_then(|f| self.frame_list.get(f as usize)).and_then(|f| f.target) {
            Some(slot) if self.realm_index != 0 => TargetKey::Custom(slot),
            _ => TargetKey::Window,
        }
    }

    /// The realm a script element of `node`'s document runs in.
    pub(crate) fn script_realm(&self, node: NodeId) -> Option<RealmId> {
        let i = self.realm_index_of(node);
        if i == 0 {
            return None;
        }
        self.realm_ids.get(i).copied()
    }
}

/// The document's base URL for frames' addresses.
fn resolve(h: &HostState, element: NodeId, value: &str) -> Option<Url> {
    let doc = h.node_document(element);
    crate::util::base_url_of(h, doc).join(value).ok()
}

/// Makes a frame for `element` if it is in a browsing context and has
/// none: an `about:blank` document, then its `src` or `srcdoc` processed.
/// `initial`: by the insertion steps (an `about:blank` frame fires `load`
/// at once).
pub(crate) fn ensure_frame(cx: &mut Cx<'_>, element: NodeId, initial: bool) -> JsResult<Option<u32>> {
    let created = {
        let Some(h) = host_opt(cx) else {
            return Ok(None);
        };
        if let Some(&f) = h.frame_of.get(&element) {
            return Ok(Some(f));
        }
        if !is_frame_element(&h.doc, element) || !h.in_browsing_context(element) {
            return Ok(None);
        }
        if h.frame_list.iter().filter(|f| f.alive).count() >= MAX_FRAMES {
            h.log(crate::ConsoleLevel::Warn, "too many frames; this one is not made".into());
            return Ok(None);
        }
        let blank = Url::parse("about:blank", None).ok();
        let Some(blank) = blank else {
            return Ok(None);
        };
        let doc = crate::docs::create_blank_document(h, blank);
        let index = h.frame_list.len() as u32;
        h.frame_list.push(Frame {
            element,
            doc,
            realm: None,
            target: None,
            alive: true,
            nav: None,
            cross_origin: false,
            navigated: false,
            opaque: Value::UNDEFINED,
        });
        h.frame_of.insert(element, index);
        if let Some(d) = h.docs.get_mut(&doc.get()) {
            d.frame = Some(index);
        }
        index
    };
    process_attributes(cx, created, initial)?;
    Ok(Some(created))
}

/// HTML "process the iframe attributes".
fn process_attributes(cx: &mut Cx<'_>, frame: u32, initial: bool) -> JsResult<()> {
    let (element, wants_load) = {
        let h = host!(cx);
        let Some(f) = h.frame_list.get(frame as usize).filter(|f| f.alive) else {
            return Ok(());
        };
        let element = f.element;
        let srcdoc = h.doc.is_html_element(element, atom::IFRAME) && h.doc.has_attribute(element, atom::SRCDOC);
        let src = h.doc.attribute(element, atom::SRC).unwrap_or("").trim().to_string();
        let blank = !srcdoc && (src.is_empty() || src.eq_ignore_ascii_case("about:blank"));
        (element, !blank)
    };
    if wants_load {
        host!(cx)
            .event_loop
            .post_task(TaskSource::DomManipulation, Task::FrameLoad(frame));
    } else if initial {
        crate::event::fire(cx, TargetKey::Node(element), "load", false, false)?;
    } else {
        host!(cx)
            .event_loop
            .post_task(TaskSource::DomManipulation, Task::FrameLoad(frame));
    }
    Ok(())
}

/// After a tree change: frames whose element left its browsing context
/// are discarded.
pub(crate) fn after_mutation(h: &mut HostState) {
    if h.frame_of.is_empty() {
        return;
    }
    let gone: Vec<(NodeId, u32)> = h
        .frame_of
        .iter()
        .filter(|(e, _)| !h.in_browsing_context(**e))
        .map(|(e, f)| (*e, *f))
        .collect();
    for (e, f) in gone {
        discard(h, e, f);
    }
}

fn discard(h: &mut HostState, element: NodeId, f: u32) {
    h.frame_of.remove(&element);
    let Some(frame) = h.frame_list.get_mut(f as usize) else {
        return;
    };
    frame.alive = false;
    frame.opaque = Value::UNDEFINED;
    if let Some(ri) = frame.realm.take() {
        h.dispose_pending.push(ri);
    }
    let doc = frame.doc;
    if let Some(d) = h.docs.get_mut(&doc.get()) {
        d.frame = None;
    }
    // Nested frames go with it.
    let nested: Vec<(NodeId, u32)> = h
        .frame_of
        .iter()
        .filter(|(e, _)| h.node_document(**e) == doc)
        .map(|(e, f)| (*e, *f))
        .collect();
    for (e, f) in nested {
        discard(h, e, f);
    }
}

/// The frame's realm, made if it has none.
pub(crate) fn ensure_realm(cx: &mut Cx<'_>, frame: u32) -> Option<RealmId> {
    {
        let h = host_opt(cx)?;
        let f = h.frame_list.get(frame as usize).filter(|f| f.alive)?;
        if let Some(i) = f.realm {
            return h.realm_ids.get(i).copied();
        }
    }
    let main_window = host_opt(cx)?.realm_data(0).map_or(Value::UNDEFINED, |r| r.window);
    let realm = cx.create_realm();
    {
        let h = host_opt(cx)?;
        let doc = h.frame_list.get(frame as usize).map(|f| f.doc);
        // A fresh slot, active, for the new realm's data.
        let old = std::mem::take(&mut h.realm);
        if let Some(slot) = h.parked.get_mut(h.realm_index) {
            *slot = old;
        }
        let index = h.realm_ids.len();
        h.realm_ids.push(realm);
        h.parked.push(RealmData::default());
        h.realm_index = index;
        h.realm.doc = doc;
        h.realm.frame = Some(frame);
        if let Some(f) = h.frame_list.get_mut(frame as usize) {
            f.realm = Some(index);
        }
    }
    cx.in_realm(realm, |cx| {
        crate::binding::install(cx);
        let global = cx.global_object();
        for name in ["parent", "top"] {
            cx.define_value(global, name, main_window, feather_js::ATTR_CONFIGURABLE | feather_js::ATTR_ENUMERABLE);
        }
        if let Some(h) = host_opt(cx) {
            let slot = h.add_custom_target();
            if let Some(entry) = h.custom_targets.get_mut(slot as usize) {
                *entry = Some(global);
            }
            if let Some(f) = h.frame_list.get_mut(frame as usize) {
                f.target = Some(slot);
            }
        }
        crate::finish(cx, Ok(()));
    });
    Some(realm)
}

/// `contentDocument` / `contentWindow` of a frame element.
fn content(cx: &mut Cx<'_>, this: Value, window: bool) -> JsResult<Value> {
    let element = this_element(cx, this)?;
    if host!(cx).pending_frames.contains(&element) {
        return Ok(Value::NULL);
    }
    let Some(f) = ensure_frame(cx, element, false)? else {
        return Ok(Value::NULL);
    };
    let cross = host!(cx).frame_list.get(f as usize).is_some_and(|fr| fr.cross_origin);
    if cross {
        return if window { opaque_window(cx, f) } else { Ok(Value::NULL) };
    }
    if ensure_realm(cx, f).is_none() {
        return Ok(Value::NULL);
    }
    let h = host!(cx);
    let Some(frame) = h.frame_list.get(f as usize) else {
        return Ok(Value::NULL);
    };
    if window {
        Ok(frame.realm.and_then(|i| h.realm_data(i)).map_or(Value::NULL, |r| r.window))
    } else {
        let doc = frame.doc;
        Ok(wrap(cx, doc))
    }
}

pub(crate) fn content_document(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    content(cx, this, false)
}

pub(crate) fn content_window(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    content(cx, this, true)
}

/// `window.frameElement`.
pub(crate) fn frame_element(cx: &mut Cx<'_>, _this: Value, _: Args) -> JsResult<Value> {
    let element = {
        let h = host!(cx);
        h.realm.frame.and_then(|f| h.frame_list.get(f as usize)).filter(|f| f.alive).map(|f| f.element)
    };
    Ok(crate::binding::wrap_opt(cx, element))
}

/// `window.length`: the frames in the window's document.
pub(crate) fn window_length(cx: &mut Cx<'_>, _this: Value, _: Args) -> JsResult<Value> {
    let h = host!(cx);
    let doc = h.realm.doc.unwrap_or_else(|| h.doc.root());
    let n = h.frame_of.keys().filter(|e| h.node_document(**e) == doc).count();
    Ok(Value::int(n as i32))
}

/// An attribute of a frame element changed: `src` and `srcdoc` navigate.
pub(crate) fn attribute_changed(cx: &mut Cx<'_>, element: NodeId, name: &str) -> JsResult<()> {
    if name != "src" && name != "srcdoc" {
        return Ok(());
    }
    let frame = host_opt(cx).and_then(|h| h.frame_of.get(&element).copied());
    match frame {
        Some(f) => {
            host!(cx).event_loop.post_task(TaskSource::DomManipulation, Task::FrameLoad(f));
            Ok(())
        }
        None => Ok(()),
    }
}

/// The frame's navigation (a task): its `srcdoc`, or its `src` fetched,
/// becomes its document; the scripts run; `load` fires.
pub(crate) fn load(cx: &mut Cx<'_>, frame: u32) -> JsResult<()> {
    enum Source {
        Blank,
        Html(String, Url),
        Xml(String, Url, &'static str),
    }
    let (element, source) = {
        let h = host!(cx);
        let Some(f) = h.frame_list.get(frame as usize).filter(|f| f.alive) else {
            return Ok(());
        };
        let element = f.element;
        let nav = h.frame_list.get_mut(frame as usize).and_then(|f| f.nav.take());
        let srcdoc = if nav.is_none() && h.doc.is_html_element(element, atom::IFRAME) {
            h.doc.attribute(element, atom::SRCDOC).map(str::to_string)
        } else {
            None
        };
        let source = if let Some(text) = srcdoc {
            match Url::parse("about:srcdoc", None) {
                Ok(url) => Source::Html(text, url),
                Err(_) => Source::Blank,
            }
        } else {
            let src = match nav {
                Some(n) => n,
                None => h.doc.attribute(element, atom::SRC).unwrap_or("").trim().to_string(),
            };
            let target = resolve(h, element, &src);
            let cross = target
                .as_ref()
                .is_some_and(|url| !src.is_empty() && url.href() != "about:blank" && url.origin() != h.url.origin());
            if let Some(f) = h.frame_list.get_mut(frame as usize) {
                f.cross_origin = cross;
                if !cross {
                    f.opaque = Value::UNDEFINED;
                }
            }
            match target {
                Some(url) if !src.is_empty() && url.href() != "about:blank" => {
                    let same_origin = url.origin() == h.url.origin();
                    let fetched = if same_origin {
                        match h.loader.as_mut() {
                            Some(loader) => loader.fetch(url.href()).ok(),
                            None => None,
                        }
                    } else {
                        None
                    };
                    match fetched {
                        Some(text) => {
                            let path = url.pathname().to_ascii_lowercase();
                            if path.ends_with(".xhtml") || path.ends_with(".xht") {
                                Source::Xml(text, url, "application/xhtml+xml")
                            } else if path.ends_with(".svg") {
                                Source::Xml(text, url, "image/svg+xml")
                            } else if path.ends_with(".xml") {
                                Source::Xml(text, url, "application/xml")
                            } else {
                                Source::Html(text, url)
                            }
                        }
                        None => Source::Blank,
                    }
                }
                _ => Source::Blank,
            }
        };
        (element, source)
    };
    let new_doc = {
        let h = host!(cx);
        let doc = match source {
            Source::Blank => None,
            Source::Html(text, url) => Some(crate::docs::parse_html_document(h, &text, url, true)),
            Source::Xml(text, url, ty) => Some(crate::docs::parse_xml_document(h, &text, ty, url)),
        };
        if let Some(doc) = doc {
            let old = h.frame_list.get(frame as usize).map(|f| f.doc);
            if let Some(old) = old
                && let Some(d) = h.docs.get_mut(&old.get())
            {
                d.frame = None;
            }
            if let Some(d) = h.docs.get_mut(&doc.get()) {
                d.frame = Some(frame);
            }
            // A document after the first gets a new global: the old one
            // is disposed of.
            let navigated = h.frame_list.get(frame as usize).is_some_and(|f| f.navigated);
            if navigated
                && let Some(f) = h.frame_list.get_mut(frame as usize)
                && let Some(old) = f.realm.take()
            {
                f.target = None;
                h.dispose_pending.push(old);
            }
            let ri = h.frame_list.get_mut(frame as usize).and_then(|f| {
                f.doc = doc;
                f.navigated = true;
                f.realm
            });
            if let Some(ri) = ri {
                if ri == h.realm_index {
                    h.realm.doc = Some(doc);
                } else if let Some(r) = h.parked.get_mut(ri) {
                    r.doc = Some(doc);
                }
            }
            // Frames inside the old document are gone.
            after_mutation(h);
        }
        doc
    };
    if let Some(doc) = new_doc {
        run_scripts(cx, frame, doc)?;
        // Frames the new document has.
        let inner: Vec<NodeId> = {
            let h = host!(cx);
            let mut out = Vec::new();
            let mut at = h.doc.first_child(doc);
            while let Some(n) = at {
                if is_frame_element(&h.doc, n) {
                    out.push(n);
                }
                at = crate::util::next_in_tree(&h.doc, doc, n);
            }
            out
        };
        for e in inner {
            ensure_frame(cx, e, false)?;
        }
        crate::event::fire(cx, TargetKey::Node(doc), "DOMContentLoaded", true, false)?;
        let window = host_opt(cx).and_then(|h| h.window_key_of_doc(doc));
        if let Some(key) = window {
            crate::event::fire(cx, key, "load", false, false)?;
        }
    }
    let alive = host_opt(cx).is_some_and(|h| h.frame_of.get(&element) == Some(&frame));
    if alive {
        crate::event::fire(cx, TargetKey::Node(element), "load", false, false)?;
    }
    Ok(())
}

/// Runs the scripts of a frame's new document in tree order, in the
/// frame's realm (external ones fetched as they come, `defer` ones last).
fn run_scripts(cx: &mut Cx<'_>, frame: u32, doc: NodeId) -> JsResult<()> {
    let scripts: Vec<NodeId> = {
        let h = host!(cx);
        let mut out = Vec::new();
        let mut at = h.doc.first_child(doc);
        while let Some(n) = at {
            if h.doc.is_html_element(n, atom::SCRIPT) {
                out.push(n);
            }
            at = crate::util::next_in_tree(&h.doc, doc, n);
        }
        out
    };
    if scripts.is_empty() {
        return Ok(());
    }
    if ensure_realm(cx, frame).is_none() {
        return Ok(());
    }
    let saved = std::mem::take(&mut host!(cx).deferred);
    let mut result = Ok(());
    for s in scripts {
        let still = host_opt(cx).is_some_and(|h| h.frame_list.get(frame as usize).is_some_and(|f| f.alive && f.doc == doc));
        if !still {
            break;
        }
        result = crate::script::prepare(cx, s, true);
        if result.is_err() {
            break;
        }
    }
    if result.is_ok() {
        result = crate::script::run_deferred(cx);
    }
    host!(cx).deferred = saved;
    result
}

/// At the end of parsing: frames for the frame elements the parser made.
pub(crate) fn after_parsing(cx: &mut Cx<'_>) -> JsResult<()> {
    let found: Vec<NodeId> = {
        let Some(h) = host_opt(cx) else {
            return Ok(());
        };
        let root = h.doc.root();
        let mut out = Vec::new();
        let mut at = h.doc.first_child(root);
        while let Some(n) = at {
            if is_frame_element(&h.doc, n) && !h.frame_of.contains_key(&n) {
                out.push(n);
            }
            at = crate::util::next_in_tree(&h.doc, root, n);
        }
        out
    };
    for e in found {
        ensure_frame(cx, e, false)?;
    }
    Ok(())
}

/// Navigates the frame of the running realm (its window's `location`) to
/// `url`; false when the realm is not a live frame's.
pub(crate) fn navigate_current(h: &mut HostState, url: &str) -> bool {
    let Some(f) = h.realm.frame else {
        return false;
    };
    navigate(h, f, url)
}

/// Navigates frame `f` to `url` in a task.
pub(crate) fn navigate(h: &mut HostState, f: u32, url: &str) -> bool {
    let Some(frame) = h.frame_list.get_mut(f as usize).filter(|fr| fr.alive) else {
        return false;
    };
    frame.nav = Some(url.to_string());
    h.event_loop.post_task(TaskSource::DomManipulation, Task::FrameLoad(f));
    true
}

/// Disposes of the realms of discarded frames and of documents frames
/// navigated away from (not the running one: it waits for the next turn).
pub(crate) fn dispose_pending(cx: &mut Cx<'_>) {
    let list = match host_opt(cx) {
        Some(h) if !h.dispose_pending.is_empty() => std::mem::take(&mut h.dispose_pending),
        _ => return,
    };
    let current = cx.current_realm();
    let mut keep = Vec::new();
    for i in list {
        let realm = host_opt(cx).and_then(|h| h.realm_ids.get(i).copied());
        let Some(realm) = realm else {
            continue;
        };
        if realm == current || i == 0 {
            keep.push(i);
            continue;
        }
        cx.dispose_realm(realm);
        if let Some(h) = host_opt(cx)
            && i != h.realm_index
            && let Some(slot) = h.parked.get_mut(i)
        {
            *slot = RealmData::default();
        }
    }
    if !keep.is_empty()
        && let Some(h) = host_opt(cx)
    {
        h.dispose_pending.extend(keep);
    }
}

/// The opaque stand-in for a cross-origin frame's window (HTML §7.2.3:
/// only the cross-origin properties work; the rest throw a
/// `SecurityError`).
fn opaque_window(cx: &mut Cx<'_>, f: u32) -> JsResult<Value> {
    let (known, main) = {
        let h = host!(cx);
        let known = h.frame_list.get(f as usize).map_or(Value::UNDEFINED, |fr| fr.opaque);
        (known, h.realm_data(0).map_or(Value::UNDEFINED, |r| r.window))
    };
    if known.is_object() {
        return Ok(known);
    }
    let realm = cx.current_realm();
    let factory = cx.eval_script_nested(OPAQUE_WINDOW, realm)?;
    let mark = cx.roots_mark();
    cx.root(factory);
    let navigate = cx.native_function_with(&NAVIGATE, "navigate", &[Value::int(f as i32)]);
    cx.root(Value::object(navigate));
    let result = cx.call(factory, Value::UNDEFINED, &[main, Value::object(navigate)]);
    cx.reset_roots(mark);
    let w = result?;
    if let Some(fr) = host!(cx).frame_list.get_mut(f as usize) {
        fr.opaque = w;
    }
    Ok(w)
}

static NAVIGATE: feather_js::NativeSpec = feather_js::NativeSpec::function("navigate", 1, opaque_navigate);

fn opaque_navigate(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let f = args.captured(cx, 0).as_int().unwrap_or(-1);
    let url = crate::util::arg_string(cx, &args, 0)?;
    let h = host!(cx);
    if f >= 0 {
        let target = crate::util::base_url(h).join(&url).map(|u| u.href().to_string()).unwrap_or(url);
        navigate(h, f as u32, &target);
    }
    Ok(Value::UNDEFINED)
}

const OPAQUE_WINDOW: &str = r#"((top, navigate) => {
  const deny = (name) => { throw new DOMException(`Blocked a frame from accessing a cross-origin frame (property '${String(name)}').`, 'SecurityError'); };
  const location = new Proxy(Object.create(null), {
    get(t, k) { if (k === 'replace') return (u) => navigate(String(u)); if (k === Symbol.toPrimitive || k === 'then') return undefined; return deny(k); },
    set(t, k, v) { if (k === 'href') { navigate(String(v)); return true; } return deny(k); },
    has(t, k) { return deny(k); }, ownKeys() { return deny('keys'); }, getOwnPropertyDescriptor(t, k) { return deny(k); },
    defineProperty(t, k) { return deny(k); }, deleteProperty(t, k) { return deny(k); }, getPrototypeOf() { return null; },
    setPrototypeOf() { return deny('prototype'); },
  });
  let self;
  const allowed = {
    window: () => self, self: () => self, frames: () => self, top: () => top, parent: () => top, opener: () => null,
    length: () => 0, closed: () => false, location: () => location,
    postMessage: () => function postMessage() {}, close: () => function close() {}, focus: () => function focus() {}, blur: () => function blur() {},
  };
  self = new Proxy(Object.create(null), {
    get(t, k) { if (typeof k === 'string' && Object.prototype.hasOwnProperty.call(allowed, k)) return allowed[k](); if (k === Symbol.toPrimitive || k === 'then' || k === Symbol.toStringTag) return undefined; return deny(k); },
    set(t, k, v) { if (k === 'location') { navigate(String(v)); return true; } return deny(k); },
    has(t, k) { return typeof k === 'string' && Object.prototype.hasOwnProperty.call(allowed, k); },
    ownKeys() { return []; },
    getOwnPropertyDescriptor(t, k) { return deny(k); }, defineProperty(t, k) { return deny(k); }, deleteProperty(t, k) { return deny(k); },
    getPrototypeOf() { return null; }, setPrototypeOf() { return deny('prototype'); },
  });
  return self;
})"#;
