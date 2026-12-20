//! `EventTarget`, `Event` and its subclasses, and dispatch (DOM 2.9).
//!
//! Listeners are kept per target as (type, callback, flags); an `Event`
//! object's state lives in a host slot named by its data word, and the
//! dictionary members of the subclasses (`clientX`, `key`, `detail`, ...)
//! in a plain object in the wrapper's first extra slot, read by generic
//! getters from one table per interface.

use std::collections::HashMap;

use feather_dom::NodeId;
use feather_js::{Args, Cx, JsResult, NativeSpec, ObjRef, Thrown, Value};

use crate::binding::{op, 
    Attr, Iface, Interface, host, host_opt, node_of, proto_for_new, proto_of, ro, rw, wrap,
};
use crate::host::{TAG_EVENT, TAG_TARGET, split, word};
use crate::util::arg_string;
use crate::ConsoleLevel;

/// An event target, as the host knows it.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) enum TargetKey {
    Window,
    /// A node; the document is its root node.
    Node(NodeId),
    /// Any other target (`new EventTarget()`, `AbortSignal`).
    Custom(u32),
}

pub(crate) struct Listener {
    pub id: u64,
    pub kind: String,
    pub callback: Value,
    pub capture: bool,
    pub once: bool,
    pub passive: bool,
    /// An event handler (`onclick`): replaced in place when set again.
    pub handler: bool,
    /// Incumbent realm index when this listener was registered.
    pub realm_index: usize,
}

#[derive(Default)]
pub(crate) struct Listeners {
    map: HashMap<TargetKey, Vec<Listener>>,
    next: u64,
}

impl Listeners {
    pub(crate) fn iter(&self) -> impl Iterator<Item = (&TargetKey, &Vec<Listener>)> {
        self.map.iter()
    }

    pub(crate) fn retain_targets(&mut self, mut keep: impl FnMut(TargetKey) -> bool) {
        self.map.retain(|key, _| keep(*key));
    }

    pub(crate) fn count(&self) -> usize {
        self.map.values().map(Vec::len).sum()
    }

    fn add(&mut self, key: TargetKey, mut listener: Listener) -> bool {
        let list = self.map.entry(key).or_default();
        if !listener.handler
            && list.iter().any(|l| {
                !l.handler
                    && l.kind == listener.kind
                    && l.capture == listener.capture
                    && l.callback == listener.callback
            })
        {
            return false;
        }
        self.next += 1;
        listener.id = self.next;
        list.push(listener);
        true
    }

    fn remove(&mut self, key: TargetKey, kind: &str, callback: Value, capture: bool) {
        if let Some(list) = self.map.get_mut(&key) {
            list.retain(|l| {
                l.handler || l.kind != kind || l.capture != capture || l.callback != callback
            });
            if list.is_empty() {
                self.map.remove(&key);
            }
        }
    }

    fn remove_id(&mut self, key: TargetKey, id: u64) {
        if let Some(list) = self.map.get_mut(&key) {
            list.retain(|l| l.id != id);
            if list.is_empty() {
                self.map.remove(&key);
            }
        }
    }

    fn contains(&self, key: TargetKey, id: u64) -> bool {
        self.map
            .get(&key)
            .is_some_and(|list| list.iter().any(|l| l.id == id))
    }

    /// The handler for `kind` on `key`, if one is set.
    pub(crate) fn handler(&self, key: TargetKey, kind: &str) -> Option<Value> {
        self.map
            .get(&key)?
            .iter()
            .find(|l| l.handler && l.kind == kind)
            .map(|l| l.callback)
    }

    /// Sets (or with null, clears) the handler for `kind` on `key`.
    pub(crate) fn set_handler(
        &mut self,
        key: TargetKey,
        kind: &str,
        callback: Option<Value>,
        realm_index: usize,
    ) {
        let list = self.map.entry(key).or_default();
        if let Some(existing) = list.iter_mut().find(|l| l.handler && l.kind == kind) {
            match callback {
                Some(cb) => {
                    existing.callback = cb;
                    existing.realm_index = realm_index;
                }
                None => {
                    list.retain(|l| !(l.handler && l.kind == kind));
                }
            }
            return;
        }
        if let Some(cb) = callback {
            self.next += 1;
            let id = self.next;
            list.push(Listener {
                id,
                kind: kind.to_string(),
                callback: cb,
                capture: false,
                once: false,
                passive: false,
                handler: true,
                realm_index,
            });
        }
    }

    pub(crate) fn has(&self, key: TargetKey, kind: &str) -> bool {
        self.map
            .get(&key)
            .is_some_and(|list| list.iter().any(|l| l.kind == kind))
    }

    pub(crate) fn has_capturing(&self, key: TargetKey, kind: &str) -> bool {
        self.map
            .get(&key)
            .is_some_and(|list| list.iter().any(|l| l.capture && l.kind == kind))
    }
}

/// One entry in an event's propagation path (DOM §2.9), preserving shadow
/// retargeting and closed-tree metadata for `composedPath()`.
#[derive(Clone, Copy)]
pub(crate) struct DispatchEntry {
    pub invocation_target: TargetKey,
    pub shadow_adjusted_target: TargetKey,
    pub related_target: Option<TargetKey>,
    pub slot_in_closed_tree: bool,
    pub root_of_closed_tree: bool,
}

/// The state of one `Event` object.
pub(crate) struct EventState {
    pub wrapper: Option<ObjRef>,
    pub kind: String,
    pub bubbles: bool,
    pub cancelable: bool,
    pub composed: bool,
    pub trusted: bool,
    pub time_stamp: f64,
    pub target: Option<TargetKey>,
    pub current_target: Option<TargetKey>,
    /// Retargeted `relatedTarget` override during/after dispatch (`None` = read from init object).
    pub related_target: Option<Option<TargetKey>>,
    pub phase: u8,
    pub canceled: bool,
    pub stop: bool,
    pub stop_immediate: bool,
    pub in_passive: bool,
    pub dispatching: bool,
    pub initialized: bool,
    pub path: Vec<DispatchEntry>,
}

impl EventState {
    pub(crate) fn new(kind: String, bubbles: bool, cancelable: bool, time_stamp: f64) -> EventState {
        EventState {
            wrapper: None,
            kind,
            bubbles,
            cancelable,
            composed: false,
            trusted: false,
            time_stamp,
            target: None,
            current_target: None,
            related_target: None,
            phase: 0,
            canceled: false,
            stop: false,
            stop_immediate: false,
            in_passive: false,
            dispatching: false,
            initialized: true,
            path: Vec::new(),
        }
    }
}

// ----- targets -----

/// The target a value is, if it is one.
pub(crate) fn target_key(cx: &mut Cx<'_>, value: Value) -> Option<TargetKey> {
    if let Some(node) = node_of(cx, value) {
        return Some(TargetKey::Node(node));
    }
    if let Some(key) = host_opt(cx).and_then(|h| h.window_key(value)) {
        return Some(key);
    }
    let data = cx.host_data(value)?;
    let (tag, id) = split(data);
    if tag == TAG_TARGET {
        return Some(TargetKey::Custom(id));
    }
    None
}

fn this_target(cx: &mut Cx<'_>, this: Value) -> JsResult<TargetKey> {
    // A call with `this` undefined (a bare `addEventListener(...)`) is on
    // the window.
    if this.is_nullish() {
        return Ok(host_opt(cx).map_or(TargetKey::Window, |h| h.current_window_key()));
    }
    match target_key(cx, this) {
        Some(key) => Ok(key),
        None => Err(cx.type_error("Illegal invocation")),
    }
}

/// The wrapper of a target (made for a node if need be).
pub(crate) fn target_value(cx: &mut Cx<'_>, key: TargetKey) -> Value {
    match key {
        TargetKey::Node(node) => wrap(cx, node),
        other => host_opt(cx)
            .and_then(|h| h.target_wrapper(other))
            .unwrap_or(Value::NULL),
    }
}

/// Makes a custom event target object with the prototype `proto`.
pub(crate) fn new_custom_target(cx: &mut Cx<'_>, proto: Value, extra: &[Value]) -> JsResult<(u32, ObjRef)> {
    let slot = {
        let h = host!(cx);
        h.add_custom_target()
    };
    let object = cx.new_host_object(proto, word(TAG_TARGET, slot), extra);
    if let Some(h) = host_opt(cx)
        && let Some(entry) = h.custom_targets.get_mut(slot as usize)
    {
        *entry = Some(object);
    }
    Ok((slot, object))
}

fn event_target_ctor(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    if !args.is_construct() {
        return Err(cx.type_error("Constructor EventTarget requires 'new'"));
    }
    let proto = proto_for_new(cx, &args, Iface::EventTarget)?;
    let (_, object) = new_custom_target(cx, proto, &[])?;
    Ok(Value::object(object))
}

/// Flattens the options argument of add/removeEventListener.
fn listener_options(cx: &mut Cx<'_>, value: Value) -> JsResult<(bool, bool, Option<bool>, Value)> {
    let Some(object) = value.as_object() else {
        return Ok((cx.to_boolean(value), false, None, Value::UNDEFINED));
    };
    let capture = cx.get_named(object, "capture")?;
    let capture = cx.to_boolean(capture);
    let once = cx.get_named(object, "once")?;
    let once = cx.to_boolean(once);
    let passive = cx.get_named(object, "passive")?;
    let passive = if passive.is_undefined() { None } else { Some(cx.to_boolean(passive)) };
    let signal = cx.get_named(object, "signal")?;
    Ok((capture, once, passive, signal))
}

fn add_event_listener(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let key = this_target(cx, this)?;
    let kind = arg_string(cx, &args, 0)?;
    let callback = args.get(cx, 1);
    let (capture, once, passive, signal) = listener_options(cx, args.get(cx, 2))?;
    if !signal.is_undefined() && crate::misc::signal_aborted(cx, signal)? {
        return Ok(Value::UNDEFINED);
    }
    if !callback.is_object() {
        return Ok(Value::UNDEFINED);
    }
    // DOM "default passive value": touch and wheel listeners on the
    // window, the document, its element and the body are passive.
    let passive = match passive {
        Some(p) => p,
        None => {
            matches!(kind.as_str(), "touchstart" | "touchmove" | "wheel" | "mousewheel")
                && host_opt(cx).is_some_and(|h| match key {
                    TargetKey::Window => true,
                    TargetKey::Node(n) => {
                        n == h.doc.root()
                            || h.doc.parent(n) == Some(h.doc.root())
                            || crate::dom::body_element(&h.doc) == Some(n)
                    }
                    TargetKey::Custom(_) => false,
                })
        }
    };
    let added = {
        let h = host!(cx);
        let realm_index = h.incumbent_realm_index();
        h.listeners.add(
            key,
            Listener {
                id: 0,
                kind: kind.clone(),
                callback,
                capture,
                once,
                passive,
                handler: false,
                realm_index,
            },
        )
    };
    if added && signal.is_object() {
        crate::misc::signal_remove_on_abort(cx, signal, key, &kind, callback, capture)?;
    }
    Ok(Value::UNDEFINED)
}

/// Removes a listener (also used when an `AbortSignal` fires).
pub(crate) fn remove_listener(cx: &mut Cx<'_>, key: TargetKey, kind: &str, callback: Value, capture: bool) {
    if let Some(h) = host_opt(cx) {
        h.listeners.remove(key, kind, callback, capture);
    }
}

fn remove_event_listener(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let key = this_target(cx, this)?;
    let kind = arg_string(cx, &args, 0)?;
    let callback = args.get(cx, 1);
    let options = args.get(cx, 2);
    let capture = match options.as_object() {
        Some(o) => {
            let c = cx.get_named(o, "capture")?;
            cx.to_boolean(c)
        }
        None => cx.to_boolean(options),
    };
    remove_listener(cx, key, &kind, callback, capture);
    Ok(Value::UNDEFINED)
}

fn dispatch_event(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let key = this_target(cx, this)?;
    let event = args.get(cx, 0);
    let Some(slot) = event_slot(cx, event) else {
        return Err(cx.type_error(
            "Failed to execute 'dispatchEvent' on 'EventTarget': parameter 1 is not of type 'Event'.",
        ));
    };
    let bad = {
        let h = host!(cx);
        match h.events.get(slot as usize).and_then(Option::as_ref) {
            Some(state) => state.dispatching || !state.initialized,
            None => true,
        }
    };
    if bad {
        return Err(crate::util::dom_error(
            cx,
            "InvalidStateError",
            "The event is already being dispatched or was not initialized.",
        ));
    }
    if let Some(h) = host_opt(cx)
        && let Some(Some(state)) = h.events.get_mut(slot as usize)
    {
        state.trusted = false;
    }
    let result = dispatch(cx, slot, key)?;
    Ok(Value::boolean(result))
}

pub(crate) static EVENT_TARGET: Interface = Interface {
    ctor: Some(NativeSpec::constructor("EventTarget", 0, event_target_ctor)),
    methods: &[
        op!("addEventListener", 2, add_event_listener),
        op!("removeEventListener", 2, remove_event_listener),
        op!("dispatchEvent", 1, dispatch_event),
    ],
    ..Interface::new("EventTarget", None)
};

// ----- dispatch -----

/// The event's slot, if `value` is an `Event`.
pub(crate) fn event_slot(cx: &Cx<'_>, value: Value) -> Option<u32> {
    let data = cx.host_data(value)?;
    let (tag, id) = split(data);
    (tag == TAG_EVENT).then_some(id)
}

/// Reads the event's original `relatedTarget` from its init object (slot 0),
/// returning `(has_related_target_member, Option<TargetKey>)`.
fn extract_related_target(cx: &mut Cx<'_>, event_value: Value) -> (bool, Option<TargetKey>) {
    let Some(obj) = event_value.as_object() else {
        return (false, None);
    };
    let init = cx.host_slot(obj, 0);
    let Some(init_obj) = init.as_object() else {
        return (false, None);
    };
    let key = cx.key("relatedTarget");
    if !cx.has_property(init_obj, key).unwrap_or(false) {
        return (false, None);
    }
    let Ok(val) = cx.get(init_obj, key, init) else {
        return (true, None);
    };
    (true, target_key(cx, val))
}

/// The shadow-aware propagation path of an event (DOM §2.9).
fn event_path(
    cx: &mut Cx<'_>,
    target: TargetKey,
    kind: &str,
    composed: bool,
    related_target: Option<TargetKey>,
) -> Vec<DispatchEntry> {
    let TargetKey::Node(node) = target else {
        return vec![DispatchEntry {
            invocation_target: target,
            shadow_adjusted_target: target,
            related_target,
            slot_in_closed_tree: false,
            root_of_closed_tree: false,
        }];
    };
    let Some(h) = host_opt(cx) else {
        return Vec::new();
    };
    let orig_rt_node = match related_target {
        Some(TargetKey::Node(n)) => Some(n),
        _ => None,
    };
    let raw_path = feather_webcore::build_event_path(&h.doc, node, composed, orig_rt_node);
    if raw_path.is_empty() {
        return Vec::new();
    }
    let mut path: Vec<DispatchEntry> = raw_path
        .iter()
        .map(|e| DispatchEntry {
            invocation_target: TargetKey::Node(e.invocation_target),
            shadow_adjusted_target: TargetKey::Node(e.shadow_adjusted_target),
            related_target: match e.related_target {
                Some(rt) => Some(TargetKey::Node(rt)),
                None if orig_rt_node.is_none() => related_target,
                None => None,
            },
            slot_in_closed_tree: e.slot_in_closed_tree,
            root_of_closed_tree: e.root_of_closed_tree,
        })
        .collect();

    if kind != "load"
        && let Some(last) = path.last().copied()
        && let TargetKey::Node(doc_node) = last.invocation_target
        && let Some(window) = h.window_key_of_doc(doc_node)
    {
        path.push(DispatchEntry {
            invocation_target: window,
            shadow_adjusted_target: last.shadow_adjusted_target,
            related_target: last.related_target,
            slot_in_closed_tree: false,
            root_of_closed_tree: false,
        });
    }
    path
}

fn with_event<R>(cx: &mut Cx<'_>, slot: u32, f: impl FnOnce(&mut EventState) -> R) -> Option<R> {
    let h = host_opt(cx)?;
    let state = h.events.get_mut(slot as usize)?.as_mut()?;
    Some(f(state))
}

/// Dispatches the event in `slot` at `target` (DOM §2.9, shadow-aware).
/// Exceptions of listeners are reported, not thrown; only a termination stops it.
pub(crate) fn dispatch(cx: &mut Cx<'_>, slot: u32, target: TargetKey) -> JsResult<bool> {
    let (kind, composed, bubbles) = with_event(cx, slot, |s| (s.kind.clone(), s.composed, s.bubbles))
        .unwrap_or_else(|| (String::new(), false, false));
    let event_value = event_wrapper(cx, slot);
    let mark = cx.roots_mark();
    cx.root(event_value);
    let (has_rt, orig_rt) = extract_related_target(cx, event_value);
    let path = event_path(cx, target, &kind, composed, orig_rt);
    if path.is_empty() {
        cx.reset_roots(mark);
        return Ok(true);
    }
    with_event(cx, slot, |s| {
        s.dispatching = true;
        s.target = Some(path[0].shadow_adjusted_target);
        s.related_target = if has_rt { Some(path[0].related_target) } else { None };
        s.path = path.clone();
    });
    // Capturing: from the outermost ancestor to the target.
    let mut result = Ok(());
    for &step in path.iter().rev() {
        if with_event(cx, slot, |s| s.stop).unwrap_or(true) {
            break;
        }
        let at_target = step.invocation_target == step.shadow_adjusted_target;
        let phase = if at_target { 2 } else { 1 };
        with_event(cx, slot, |s| {
            s.target = Some(step.shadow_adjusted_target);
            if has_rt {
                s.related_target = Some(step.related_target);
            }
        });
        if let Err(t) = invoke(cx, slot, event_value, step.invocation_target, &kind, phase, true) {
            result = Err(t);
            break;
        }
    }
    // Bubbling: from the target out.
    if result.is_ok() {
        for &step in &path {
            if with_event(cx, slot, |s| s.stop).unwrap_or(true) {
                break;
            }
            let at_target = step.invocation_target == step.shadow_adjusted_target;
            if !at_target && !bubbles {
                continue;
            }
            let phase = if at_target { 2 } else { 3 };
            with_event(cx, slot, |s| {
                s.target = Some(step.shadow_adjusted_target);
                if has_rt {
                    s.related_target = Some(step.related_target);
                }
            });
            if let Err(t) = invoke(cx, slot, event_value, step.invocation_target, &kind, phase, false) {
                result = Err(t);
                break;
            }
        }
    }
    // DOM §2.9 post-dispatch cleanup & shadow-target clearing.
    let (final_target, final_rt) = {
        let last = path.last().copied();
        let clear = last.is_some_and(|e| {
            host_opt(cx).is_some_and(|h| {
                let target_shadow = match e.shadow_adjusted_target {
                    TargetKey::Node(n) => h.doc.is_in_shadow_tree(n),
                    _ => false,
                };
                let rt_shadow = match e.related_target {
                    Some(TargetKey::Node(n)) => h.doc.is_in_shadow_tree(n),
                    _ => false,
                };
                target_shadow || rt_shadow
            })
        });
        if clear {
            (None, if has_rt { Some(None) } else { None })
        } else {
            (
                last.map(|e| e.shadow_adjusted_target),
                if has_rt {
                    Some(last.and_then(|e| e.related_target))
                } else {
                    None
                },
            )
        }
    };
    let canceled = with_event(cx, slot, |s| {
        s.phase = 0;
        s.current_target = None;
        s.target = final_target;
        s.related_target = final_rt;
        s.dispatching = false;
        s.stop = false;
        s.stop_immediate = false;
        s.in_passive = false;
        s.path.clear();
        s.canceled
    })
    .unwrap_or(false);
    cx.reset_roots(mark);
    result.map(|()| !canceled)
}

/// Runs the listeners of one target for one phase.
fn invoke(
    cx: &mut Cx<'_>,
    slot: u32,
    event: Value,
    key: TargetKey,
    kind: &str,
    phase: u8,
    capture_pass: bool,
) -> JsResult<()> {
    compile_handler_attribute(cx, key, kind)?;
    let snapshot: Vec<(u64, Value, bool, bool, usize)> = {
        let Some(h) = host_opt(cx) else {
            return Ok(());
        };
        match h.listeners.map.get(&key) {
            Some(list) => list
                .iter()
                .filter(|l| l.kind == kind && l.capture == capture_pass)
                .map(|l| (l.id, l.callback, l.once, l.passive, l.realm_index))
                .collect(),
            None => return Ok(()),
        }
    };
    if snapshot.is_empty() {
        return Ok(());
    }
    let current = target_value(cx, key);
    let mark = cx.roots_mark();
    cx.root(current);
    for &(_, callback, _, _, _) in &snapshot {
        cx.root(callback);
    }
    with_event(cx, slot, |s| {
        s.phase = phase;
        s.current_target = Some(key);
    });
    let mut result = Ok(());
    for (id, callback, once, passive, listener_realm) in snapshot {
        if with_event(cx, slot, |s| s.stop_immediate).unwrap_or(true) {
            break;
        }
        let present = host_opt(cx).is_some_and(|h| h.listeners.contains(key, id));
        if !present {
            continue;
        }
        if once && let Some(h) = host_opt(cx) {
            h.listeners.remove_id(key, id);
        }
        with_event(cx, slot, |s| s.in_passive = passive);
        if let Some(h) = host_opt(cx) {
            h.incumbent_realm.push(listener_realm);
        }
        let outcome = call_listener(cx, callback, current, event, key, kind);
        if let Some(h) = host_opt(cx) {
            h.incumbent_realm.pop();
        }
        with_event(cx, slot, |s| s.in_passive = false);
        if let Err(Thrown::Terminate) = outcome {
            result = Err(Thrown::Terminate);
            break;
        }
    }
    cx.reset_roots(mark);
    result
}

/// Calls a listener with `window.event` set to the event meanwhile.
fn call_listener(
    cx: &mut Cx<'_>,
    callback: Value,
    this: Value,
    event: Value,
    key: TargetKey,
    kind: &str,
) -> JsResult<()> {
    let saved = host_opt(cx).map(|h| std::mem::replace(&mut h.window_event, event));
    let result = call_listener_inner(cx, callback, this, event, key, kind);
    if let (Some(h), Some(saved)) = (host_opt(cx), saved) {
        h.window_event = saved;
    }
    result
}

fn call_listener_inner(
    cx: &mut Cx<'_>,
    callback: Value,
    this: Value,
    event: Value,
    key: TargetKey,
    kind: &str,
) -> JsResult<()> {
    let outcome = if cx.is_callable(callback) {
        // `window.onerror` gets the error's parts; every other handler
        // the event.
        let is_handler = host_opt(cx)
            .and_then(|h| h.listeners.handler(key, kind))
            .is_some_and(|h| h == callback);
        let result = cx.call(callback, this, &[event]);
        if is_handler && let Ok(value) = result {
            // A handler that returns false cancels the event (true for
            // `onerror`).
            let cancel = if kind == "error" && key == TargetKey::Window {
                value.as_boolean() == Some(true)
            } else {
                value.as_boolean() == Some(false)
            };
            if cancel
                && let Some(slot) = event_slot(cx, event)
            {
                with_event(cx, slot, |s| {
                    if s.cancelable && !s.in_passive {
                        s.canceled = true;
                    }
                });
            }
        }
        result.map(|_| ())
    } else if let Some(object) = callback.as_object() {
        match cx.get_named(object, "handleEvent") {
            Ok(handle) if cx.is_callable(handle) => cx.call(handle, callback, &[event]).map(|_| ()),
            Ok(_) => Err(cx.type_error("handleEvent is not a function")),
            Err(t) => Err(t),
        }
    } else {
        Ok(())
    };
    match outcome {
        Err(Thrown::Exception) => {
            let value = cx.take_exception();
            report_exception(cx, value);
            Ok(())
        }
        other => other,
    }
}

/// HTML "report an exception": `window.onerror`, then the console.
pub(crate) fn report_exception(cx: &mut Cx<'_>, value: Value) {
    let mark = cx.roots_mark();
    cx.root(value);
    let (name, message) = cx.describe_exception(value);
    let text = if name.is_empty() {
        message.clone()
    } else if message.is_empty() {
        name.clone()
    } else {
        format!("{name}: {message}")
    };
    let full = format!("Uncaught {text}");
    let (stack_url, line, column) = extract_exception_location(cx, value);
    let handled = fire_error_event(cx, &full, value).unwrap_or(false);
    if let Some(h) = host_opt(cx) {
        if !handled {
            h.errors.push(text.clone());
            let url = stack_url.unwrap_or_else(|| {
                h.current_script
                    .and_then(|node| h.script_urls.get(&node).cloned())
                    .unwrap_or_else(|| h.url.href().to_owned())
            });
            h.push_exception(crate::ExceptionEvent {
                text: full.clone(),
                name,
                message,
                line,
                column,
                url,
            });
        }
        h.log(ConsoleLevel::Error, full);
    }
    cx.reset_roots(mark);
}

fn extract_exception_location(cx: &mut Cx<'_>, value: Value) -> (Option<String>, u32, u32) {
    let Some(obj) = value.as_object() else {
        return (None, 0, 0);
    };
    let stack_val = match cx.get_named(obj, "stack") {
        Ok(v) => v,
        Err(Thrown::Exception) => {
            cx.take_exception();
            return (None, 0, 0);
        }
        Err(Thrown::Terminate) => return (None, 0, 0),
    };
    let Some(stack_str) = stack_val
        .as_string()
        .and_then(|_| cx.to_rust_string(stack_val).ok())
    else {
        return (None, 0, 0);
    };
    parse_stack_top_location(&stack_str)
}

fn parse_stack_top_location(stack: &str) -> (Option<String>, u32, u32) {
    for raw_line in stack.lines() {
        let trimmed = raw_line.trim();
        let Some(rest) = trimmed.strip_prefix("at ") else {
            continue;
        };
        let place = if let Some(open) = rest.rfind('(')
            && rest.ends_with(')')
        {
            &rest[open + 1..rest.len() - 1]
        } else {
            rest
        };
        if let Some((before_col, col_str)) = place.rsplit_once(':')
            && let Ok(col1) = col_str.parse::<u32>()
            && let Some((file, line_str)) = before_col.rsplit_once(':')
            && let Ok(line1) = line_str.parse::<u32>()
        {
            let url = (!file.is_empty() && file != "<anonymous>").then(|| file.to_owned());
            return (url, line1.saturating_sub(1), col1.saturating_sub(1));
        }
        if !place.is_empty() && place != "<anonymous>" {
            return (Some(place.to_owned()), 0, 0);
        }
        break;
    }
    (None, 0, 0)
}

/// Fires an `ErrorEvent` at the window; true if a handler canceled it.
fn fire_error_event(cx: &mut Cx<'_>, message: &str, error: Value) -> JsResult<bool> {
    let in_error = host_opt(cx).is_some_and(|h| h.reporting_error);
    if in_error {
        return Ok(false);
    }
    if let Some(h) = host_opt(cx) {
        h.reporting_error = true;
    }
    let result = (|| {
        let handler = host_opt(cx).and_then(|h| h.listeners.handler(TargetKey::Window, "error"));
        let has_listeners = host_opt(cx).is_some_and(|h| h.listeners.has(TargetKey::Window, "error"));
        if !has_listeners {
            return Ok(false);
        }
        let (slot, event) = new_event(cx, Iface::ErrorEvent, "error", false, true)?;
        let mark = cx.roots_mark();
        cx.root(event);
        let init = cx.new_object();
        let msg = cx.string(message);
        set_init(cx, init, "message", msg)?;
        let file = cx.string("");
        set_init(cx, init, "filename", file)?;
        set_init(cx, init, "lineno", Value::int(0))?;
        set_init(cx, init, "colno", Value::int(0))?;
        set_init(cx, init, "error", error)?;
        if let Some(o) = event.as_object() {
            cx.set_host_slot(o, 0, Value::object(init));
        }
        with_event(cx, slot, |s| s.trusted = true);
        // `onerror` takes (message, source, line, column, error).
        let mut canceled = false;
        if let Some(handler) = handler
            && cx.is_callable(handler)
        {
            let window = host_opt(cx).map_or(Value::UNDEFINED, |h| h.realm.window);
            let source = cx.string("");
            let r = cx.call(
                handler,
                window,
                &[msg, source, Value::int(0), Value::int(0), error],
            );
            match r {
                Ok(v) => canceled = v.as_boolean() == Some(true),
                Err(Thrown::Exception) => {
                    cx.take_exception();
                }
                Err(t) => return Err(t),
            }
            // The handler ran; listeners run through dispatch without it.
            if let Some(h) = host_opt(cx) {
                h.listeners.set_handler(TargetKey::Window, "error", None, 0);
            }
            let r = dispatch(cx, slot, TargetKey::Window);
            if let Some(h) = host_opt(cx) {
                h.listeners.set_handler(TargetKey::Window, "error", Some(handler), 0);
            }
            r?;
        } else {
            canceled = !dispatch(cx, slot, TargetKey::Window)?;
        }
        cx.reset_roots(mark);
        Ok(canceled)
    })();
    if let Some(h) = host_opt(cx) {
        h.reporting_error = false;
    }
    result
}

fn set_init(cx: &mut Cx<'_>, init: ObjRef, name: &str, value: Value) -> JsResult<()> {
    let key = cx.key(name);
    cx.create_data_property_or_throw(init, key, value)
}

/// Compiles an `on<type>` content attribute of an element into its event
/// handler the first time an event of that type reaches it.
fn compile_handler_attribute(cx: &mut Cx<'_>, key: TargetKey, kind: &str) -> JsResult<()> {
    if kind.is_empty() || kind.len() > 40 {
        return Ok(());
    }
    let (node, source) = {
        let Some(h) = host_opt(cx) else {
            return Ok(());
        };
        let node = match key {
            TargetKey::Node(n) => n,
            TargetKey::Window => match crate::dom::body_element(&h.doc) {
                Some(body) if crate::window::forwards_to_window(kind) => body,
                _ => return Ok(()),
            },
            TargetKey::Custom(_) => return Ok(()),
        };
        if h.listeners.handler(key, kind).is_some() {
            return Ok(());
        }
        let name = format!("on{kind}");
        let Some(atom) = h.doc.lookup_atom(&name) else {
            return Ok(());
        };
        let Some(text) = h.doc.attribute(node, atom) else {
            return Ok(());
        };
        if h.compiled_handlers.contains(&(node, atom)) {
            return Ok(());
        }
        h.compiled_handlers.insert((node, atom));
        (node, text.to_string())
    };
    if !crate::csp::allow_handler(cx, node, &source) {
        return Ok(());
    }
    let function = compile_handler(cx, kind, &source)?;
    if let Some(f) = function
        && let Some(h) = host_opt(cx)
    {
        let ri = h.realm_index_of(node);
        h.listeners.set_handler(key, kind, Some(f), ri);
    }
    Ok(())
}

/// A handler function from source text, or `None` with the syntax error
/// reported.
pub(crate) fn compile_handler(cx: &mut Cx<'_>, kind: &str, body: &str) -> JsResult<Option<Value>> {
    let params = if kind == "error" {
        "event, source, lineno, colno, error"
    } else {
        "event"
    };
    let source = format!("(function on{kind}({params}) {{\n{body}\n}})");
    let realm = cx.current_realm();
    match cx.eval_script_nested(&source, realm) {
        Ok(f) => Ok(Some(f)),
        Err(Thrown::Exception) => {
            let value = cx.take_exception();
            report_exception(cx, value);
            Ok(None)
        }
        Err(t) => Err(t),
    }
}

// ----- Event objects -----

/// A new event object of interface `iface` (not yet dispatched).
pub(crate) fn new_event(
    cx: &mut Cx<'_>,
    iface: Iface,
    kind: &str,
    bubbles: bool,
    cancelable: bool,
) -> JsResult<(u32, Value)> {
    let proto = proto_of(cx, iface);
    new_event_with_proto(cx, proto, kind, bubbles, cancelable)
}

fn new_event_with_proto(
    cx: &mut Cx<'_>,
    proto: Value,
    kind: &str,
    bubbles: bool,
    cancelable: bool,
) -> JsResult<(u32, Value)> {
    let slot = {
        let h = host!(cx);
        let now = h.now_ms();
        h.add_event(EventState::new(kind.to_string(), bubbles, cancelable, now))
    };
    let object = cx.new_host_object(proto, word(TAG_EVENT, slot), &[Value::UNDEFINED]);
    if let Some(h) = host_opt(cx)
        && let Some(Some(state)) = h.events.get_mut(slot as usize)
    {
        state.wrapper = Some(object);
    }
    Ok((slot, Value::object(object)))
}

fn event_wrapper(cx: &mut Cx<'_>, slot: u32) -> Value {
    host_opt(cx)
        .and_then(|h| h.events.get(slot as usize))
        .and_then(Option::as_ref)
        .and_then(|s| s.wrapper)
        .map_or(Value::UNDEFINED, Value::object)
}

/// Fires a simple trusted event of `kind` at `target`.
pub(crate) fn fire(
    cx: &mut Cx<'_>,
    target: TargetKey,
    kind: &str,
    bubbles: bool,
    cancelable: bool,
) -> JsResult<bool> {
    let (slot, event) = new_event(cx, Iface::Event, kind, bubbles, cancelable)?;
    let mark = cx.roots_mark();
    cx.root(event);
    with_event(cx, slot, |s| s.trusted = true);
    let result = dispatch(cx, slot, target);
    cx.reset_roots(mark);
    result
}

fn this_event(cx: &mut Cx<'_>, this: Value) -> JsResult<u32> {
    match event_slot(cx, this) {
        Some(slot) => Ok(slot),
        None => Err(cx.type_error("Illegal invocation")),
    }
}

fn read_event<R>(cx: &mut Cx<'_>, this: Value, f: impl FnOnce(&EventState) -> R) -> JsResult<R> {
    let slot = this_event(cx, this)?;
    let h = host!(cx);
    match h.events.get(slot as usize).and_then(Option::as_ref) {
        Some(state) => Ok(f(state)),
        None => Err(cx.type_error("Illegal invocation")),
    }
}

fn write_event(cx: &mut Cx<'_>, this: Value, f: impl FnOnce(&mut EventState)) -> JsResult<Value> {
    let slot = this_event(cx, this)?;
    with_event(cx, slot, f);
    Ok(Value::UNDEFINED)
}

/// The dictionary members an event constructor reads, by interface.
#[derive(Clone, Copy)]
pub(crate) enum Member {
    Num(&'static str),
    Long(&'static str),
    Bool(&'static str),
    Str(&'static str),
    /// Any value, default null.
    Any(&'static str),
    /// Any value, default undefined.
    AnyUndef(&'static str),
    /// A number with a default other than 0.
    NumD(&'static str, f64),
    /// A nullable string, default null.
    NullStr(&'static str),
}

impl Member {
    fn name(self) -> &'static str {
        match self {
            Member::Num(n)
            | Member::Long(n)
            | Member::Bool(n)
            | Member::Str(n)
            | Member::Any(n)
            | Member::AnyUndef(n)
            | Member::NumD(n, _)
            | Member::NullStr(n) => n,
        }
    }
}

fn members_of(iface: Iface) -> (&'static [Member], Option<Iface>) {
    use Member::*;
    match iface {
        Iface::CustomEvent => (&[Any("detail")], None),
        Iface::UIEvent => (&[Any("view"), Long("detail"), Long("which")], None),
        Iface::FocusEvent => (&[Any("relatedTarget")], Some(Iface::UIEvent)),
        Iface::MouseEvent => (
            &[
                Long("screenX"),
                Long("screenY"),
                Long("clientX"),
                Long("clientY"),
                Long("button"),
                Long("buttons"),
                Any("relatedTarget"),
                Bool("ctrlKey"),
                Bool("shiftKey"),
                Bool("altKey"),
                Bool("metaKey"),
                Num("movementX"),
                Num("movementY"),
            ],
            Some(Iface::UIEvent),
        ),
        Iface::WheelEvent => (
            &[Num("deltaX"), Num("deltaY"), Num("deltaZ"), Long("deltaMode")],
            Some(Iface::MouseEvent),
        ),
        Iface::PointerEvent => (
            &[
                Long("pointerId"),
                NumD("width", 1.0),
                NumD("height", 1.0),
                Num("pressure"),
                Num("tangentialPressure"),
                Long("tiltX"),
                Long("tiltY"),
                Long("twist"),
                NumD("altitudeAngle", std::f64::consts::FRAC_PI_2),
                Num("azimuthAngle"),
                Str("pointerType"),
                Bool("isPrimary"),
                Long("persistentDeviceId"),
            ],
            Some(Iface::MouseEvent),
        ),
        Iface::KeyboardEvent => (
            &[
                Str("key"),
                Str("code"),
                Long("location"),
                Bool("ctrlKey"),
                Bool("shiftKey"),
                Bool("altKey"),
                Bool("metaKey"),
                Bool("repeat"),
                Bool("isComposing"),
                Long("charCode"),
                Long("keyCode"),
            ],
            Some(Iface::UIEvent),
        ),
        Iface::InputEvent => (
            &[Any("data"), Bool("isComposing"), Str("inputType"), Any("dataTransfer")],
            Some(Iface::UIEvent),
        ),
        Iface::CompositionEvent => (&[Str("data")], Some(Iface::UIEvent)),
        Iface::ErrorEvent => (
            &[Str("message"), Str("filename"), Long("lineno"), Long("colno"), AnyUndef("error")],
            None,
        ),
        Iface::PromiseRejectionEvent => (&[AnyUndef("promise"), AnyUndef("reason")], None),
        Iface::HashChangeEvent => (&[Str("oldURL"), Str("newURL")], None),
        Iface::PopStateEvent => (&[Any("state")], None),
        Iface::MessageEvent => (
            &[Any("data"), Str("origin"), Str("lastEventId"), Any("source")],
            None,
        ),
        Iface::ProgressEvent => (&[Bool("lengthComputable"), Num("loaded"), Num("total")], None),
        Iface::StorageEvent => (
            &[NullStr("key"), NullStr("oldValue"), NullStr("newValue"), Str("url"), Any("storageArea")],
            None,
        ),
        Iface::CloseEvent => (&[Bool("wasClean"), Long("code"), Str("reason")], None),
        Iface::SecurityPolicyViolationEvent => (
            &[
                Str("documentURI"),
                Str("referrer"),
                Str("blockedURI"),
                Str("violatedDirective"),
                Str("effectiveDirective"),
                Str("originalPolicy"),
                Str("sourceFile"),
                Str("sample"),
                Str("disposition"),
                Long("statusCode"),
                Long("lineNumber"),
                Long("columnNumber"),
            ],
            None,
        ),
        Iface::PageTransitionEvent => (&[Bool("persisted")], None),
        Iface::SubmitEvent => (&[Any("submitter")], None),
        Iface::FormDataEvent => (&[Any("formData")], None),
        Iface::ToggleEvent => (&[Str("oldState"), Str("newState")], None),
        Iface::AnimationEvent => (&[Str("animationName"), Num("elapsedTime"), Str("pseudoElement")], None),
        Iface::TransitionEvent => (&[Str("propertyName"), Num("elapsedTime"), Str("pseudoElement")], None),
        _ => (&[], None),
    }
}

fn default_of(cx: &mut Cx<'_>, member: Member) -> Value {
    match member {
        Member::NumD(_, d) => Value::number(d),
        Member::Num(_) | Member::Long(_) => Value::int(0),
        Member::Bool(_) => Value::FALSE,
        Member::Str(_) => cx.string(""),
        Member::Any(_) => Value::NULL,
        Member::AnyUndef(_) => Value::UNDEFINED,
        Member::NullStr(_) => Value::NULL,
    }
}

fn convert_member(cx: &mut Cx<'_>, member: Member, value: Value) -> JsResult<Value> {
    Ok(match member {
        Member::Num(_) | Member::NumD(..) => {
            let n = cx.to_number(value)?;
            Value::number(n)
        }
        Member::Long(_) => Value::number(f64::from(cx.to_int32(value)?)),
        Member::Bool(_) => Value::boolean(cx.to_boolean(value)),
        Member::Str(_) => {
            let s = cx.to_string(value)?;
            Value::string(s)
        }
        Member::Any(_) | Member::AnyUndef(_) => value,
        Member::NullStr(_) => {
            if value.is_null() {
                Value::NULL
            } else {
                let s = cx.to_string(value)?;
                Value::string(s)
            }
        }
    })
}

/// The interface whose constructor is running.
fn ctor_iface(cx: &Cx<'_>, args: &Args) -> Iface {
    args.captured(cx, 0)
        .as_int()
        .and_then(|i| crate::binding::ALL.get(i as usize).copied())
        .unwrap_or(Iface::Event)
}

fn event_ctor(cx: &mut Cx<'_>, _this: Value, args: Args) -> JsResult<Value> {
    let iface = ctor_iface(cx, &args);
    if !args.is_construct() {
        return Err(cx.type_error("Failed to construct 'Event': Please use the 'new' operator"));
    }
    if args.is_empty() {
        return Err(cx.type_error("Failed to construct 'Event': 1 argument required, but only 0 present."));
    }
    let kind = arg_string(cx, &args, 0)?;
    let dict = args.get(cx, 1);
    if !dict.is_nullish() && !dict.is_object() {
        return Err(cx.type_error("The provided value is not of type 'EventInit'."));
    }
    let proto = proto_for_new(cx, &args, iface)?;
    let mark = cx.roots_mark();
    cx.root(proto);
    let (mut bubbles, mut cancelable, mut composed) = (false, false, false);
    // The members, most derived interface last, as the dictionaries
    // inherit (base members are read first, in order).
    let mut chain = Vec::new();
    let mut at = Some(iface);
    while let Some(i) = at {
        let (members, parent) = members_of(i);
        chain.push(members);
        at = parent;
    }
    let init = cx.new_object();
    cx.root(Value::object(init));
    if let Some(d) = dict.as_object() {
        let b = cx.get_named(d, "bubbles")?;
        bubbles = cx.to_boolean(b);
        let c = cx.get_named(d, "cancelable")?;
        cancelable = cx.to_boolean(c);
        let c = cx.get_named(d, "composed")?;
        composed = cx.to_boolean(c);
    }
    for members in chain.iter().rev() {
        for &member in members.iter() {
            let value = match dict.as_object() {
                Some(d) => {
                    let v = cx.get_named(d, member.name())?;
                    if v.is_undefined() {
                        default_of(cx, member)
                    } else {
                        convert_member(cx, member, v)?
                    }
                }
                None => default_of(cx, member),
            };
            set_init(cx, init, member.name(), value)?;
        }
    }
    if is_mouse_family(iface) || iface == Iface::KeyboardEvent {
        // EventModifierInit's other modifiers, read by getModifierState.
        for &(_, name) in EXTRA_MODIFIERS {
            let on = match dict.as_object() {
                Some(d) => {
                    let v = cx.get_named(d, name)?;
                    cx.to_boolean(v)
                }
                None => false,
            };
            set_init(cx, init, name, Value::boolean(on))?;
        }
    }
    if is_mouse_family(iface) {
        derive_mouse_members(cx, init)?;
    }
    let (slot, event) = new_event_with_proto(cx, proto, &kind, bubbles, cancelable)?;
    with_event(cx, slot, |s| s.composed = composed);
    if let Some(o) = event.as_object() {
        cx.set_host_slot(o, 0, Value::object(init));
    }
    cx.reset_roots(mark);
    Ok(event)
}

/// Getter of a dictionary member: reads the init object (or retargeted
/// `relatedTarget` when dispatching across shadow trees).
fn member_get(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let slot = this_event(cx, this)?;
    let Some(object) = this.as_object() else {
        return Ok(Value::UNDEFINED);
    };
    let name = args.captured(cx, 0);
    if name.as_string().is_some_and(|s| cx.string_lossy(s) == "relatedTarget")
        && let Some(rt_override) = host_opt(cx)
            .and_then(|h| h.events.get(slot as usize))
            .and_then(Option::as_ref)
            .and_then(|s| s.related_target)
    {
        return Ok(match rt_override {
            Some(key) => target_value(cx, key),
            None => Value::NULL,
        });
    }
    let init = cx.host_slot(object, 0);
    let Some(init) = init.as_object() else {
        return Ok(Value::UNDEFINED);
    };
    let key = cx.to_property_key(name)?;
    cx.get(init, key, Value::object(init))
}

static MEMBER_GET: NativeSpec = NativeSpec::function("", 0, member_get);

/// Defines the dictionary members of the event interfaces as getters on
/// their prototypes.
pub(crate) fn install_members(cx: &mut Cx<'_>) {
    for &iface in crate::binding::ALL {
        let (members, _) = members_of(iface);
        let derived: &[Member] = if iface == Iface::MouseEvent { DERIVED_MOUSE } else { &[] };
        let members: Vec<Member> = members.iter().chain(derived.iter()).copied().collect();
        if members.is_empty() {
            continue;
        }
        let Some(proto) = proto_of(cx, iface).as_object() else {
            continue;
        };
        for member in &members {
            let name = member.name();
            // Members redefined by a subclass (`relatedTarget` on
            // MouseEvent and FocusEvent) are read from the same object.
            let captured = cx.string(name);
            let get = cx.native_function_with(&MEMBER_GET, &format!("get {name}"), &[captured]);
            let key = cx.key(name);
            let _ = cx.define_own_property(
                proto,
                key,
                &feather_js::Descriptor {
                    get: Some(Value::object(get)),
                    set: Some(Value::UNDEFINED),
                    enumerable: Some(true),
                    configurable: Some(true),
                    ..feather_js::Descriptor::default()
                },
            );
        }
    }
}

fn ev_type(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let kind = read_event(cx, this, |s| s.kind.clone())?;
    Ok(cx.string(&kind))
}

fn ev_target(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let target = read_event(cx, this, |s| s.target)?;
    Ok(match target {
        Some(key) => target_value(cx, key),
        None => Value::NULL,
    })
}

fn ev_current_target(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let target = read_event(cx, this, |s| s.current_target)?;
    Ok(match target {
        Some(key) => target_value(cx, key),
        None => Value::NULL,
    })
}

fn ev_phase(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    Ok(Value::int(i32::from(read_event(cx, this, |s| s.phase)?)))
}

fn ev_bubbles(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    Ok(Value::boolean(read_event(cx, this, |s| s.bubbles)?))
}

fn ev_cancelable(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    Ok(Value::boolean(read_event(cx, this, |s| s.cancelable)?))
}

fn ev_composed(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    Ok(Value::boolean(read_event(cx, this, |s| s.composed)?))
}

fn ev_default_prevented(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    Ok(Value::boolean(read_event(cx, this, |s| s.canceled)?))
}

fn ev_trusted(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    Ok(Value::boolean(read_event(cx, this, |s| s.trusted)?))
}

fn ev_time_stamp(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    Ok(Value::number(read_event(cx, this, |s| s.time_stamp)?))
}

fn ev_cancel_bubble(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    Ok(Value::boolean(read_event(cx, this, |s| s.stop)?))
}

fn ev_set_cancel_bubble(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let on = cx.to_boolean(args.get(cx, 0));
    write_event(cx, this, |s| {
        if on {
            s.stop = true;
        }
    })
}

fn ev_return_value(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    Ok(Value::boolean(!read_event(cx, this, |s| s.canceled)?))
}

fn ev_set_return_value(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let value = cx.to_boolean(args.get(cx, 0));
    write_event(cx, this, |s| {
        if !value && s.cancelable && !s.in_passive {
            s.canceled = true;
        }
    })
}

fn ev_stop_propagation(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    write_event(cx, this, |s| s.stop = true)
}

fn ev_stop_immediate(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    write_event(cx, this, |s| {
        s.stop = true;
        s.stop_immediate = true;
    })
}

fn ev_prevent_default(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    write_event(cx, this, |s| {
        if s.cancelable && !s.in_passive {
            s.canceled = true;
        }
    })
}

fn ev_composed_path(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    let (dispatching, current_target, path) = read_event(cx, this, |s| {
        if s.dispatching {
            (true, s.current_target, s.path.clone())
        } else {
            (false, None, Vec::new())
        }
    })?;
    if !dispatching || path.is_empty() {
        return Ok(Value::object(cx.new_array(0)));
    }
    let Some(current) = current_target else {
        return Ok(Value::object(cx.new_array(0)));
    };
    // DOM §2.2 composedPath(): hides closed shadow roots that are not
    // shadow-including ancestors of `currentTarget`.
    let visible: Vec<TargetKey> = {
        let mut ct_idx: Option<usize> = None;
        let mut ct_hidden_level: i64 = 0;
        for idx in (0..path.len()).rev() {
            let e = &path[idx];
            if e.root_of_closed_tree {
                ct_hidden_level += 1;
            }
            if e.invocation_target == current {
                ct_idx = Some(idx);
                break;
            }
            if e.slot_in_closed_tree {
                ct_hidden_level -= 1;
            }
        }
        if let Some(ct_idx) = ct_idx {
            let mut before_rev = Vec::new();
            let mut cur_hidden = ct_hidden_level;
            let mut max_hidden = ct_hidden_level;
            for idx in (0..ct_idx).rev() {
                let e = &path[idx];
                if e.root_of_closed_tree {
                    cur_hidden += 1;
                }
                if cur_hidden <= max_hidden {
                    before_rev.push(e.invocation_target);
                }
                if e.slot_in_closed_tree {
                    cur_hidden -= 1;
                    if cur_hidden < max_hidden {
                        max_hidden = cur_hidden;
                    }
                }
            }
            before_rev.reverse();
            let mut out = before_rev;
            out.push(current);
            cur_hidden = ct_hidden_level;
            max_hidden = ct_hidden_level;
            for e in &path[ct_idx + 1..] {
                if e.slot_in_closed_tree {
                    cur_hidden += 1;
                }
                if cur_hidden <= max_hidden {
                    out.push(e.invocation_target);
                }
                if e.root_of_closed_tree {
                    cur_hidden -= 1;
                    if cur_hidden < max_hidden {
                        max_hidden = cur_hidden;
                    }
                }
            }
            out
        } else {
            Vec::new()
        }
    };
    let mut values = Vec::with_capacity(visible.len());
    let mark = cx.roots_mark();
    for key in visible {
        let v = target_value(cx, key);
        cx.root(v);
        values.push(v);
    }
    let array = cx.array_from(&values);
    cx.reset_roots(mark);
    Ok(Value::object(array))
}

fn ev_init_event(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let kind = arg_string(cx, &args, 0)?;
    let bubbles = cx.to_boolean(args.get(cx, 1));
    let cancelable = cx.to_boolean(args.get(cx, 2));
    write_event(cx, this, |s| {
        if s.dispatching {
            return;
        }
        s.initialized = true;
        s.stop = false;
        s.stop_immediate = false;
        s.canceled = false;
        s.trusted = false;
        s.target = None;
        s.related_target = None;
        s.kind = kind;
        s.bubbles = bubbles;
        s.cancelable = cancelable;
    })
}

fn custom_init(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let dispatching = read_event(cx, this, |s| s.dispatching)?;
    if dispatching {
        return Ok(Value::UNDEFINED);
    }
    ev_init_event(cx, this, args)?;
    let detail = args.get(cx, 3);
    if let Some(o) = this.as_object() {
        let init = cx.host_slot(o, 0);
        let init = match init.as_object() {
            Some(i) => i,
            None => {
                let i = cx.new_object();
                cx.set_host_slot(o, 0, Value::object(i));
                i
            }
        };
        set_init(cx, init, "detail", detail)?;
    }
    Ok(Value::UNDEFINED)
}

fn ui_init(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    ev_init_event(cx, this, args)?;
    let view = args.get(cx, 3);
    let detail = cx.to_int32(args.get(cx, 4))?;
    if let Some(o) = this.as_object() {
        let init = cx.host_slot(o, 0);
        if let Some(i) = init.as_object() {
            set_init(cx, i, "view", view)?;
            set_init(cx, i, "detail", Value::int(detail))?;
        }
    }
    Ok(Value::UNDEFINED)
}

/// The modifier keys of EventModifierInit beyond the four with
/// attributes: key name and dictionary member.
const EXTRA_MODIFIERS: &[(&str, &str)] = &[
    ("AltGraph", "modifierAltGraph"),
    ("CapsLock", "modifierCapsLock"),
    ("Fn", "modifierFn"),
    ("FnLock", "modifierFnLock"),
    ("Hyper", "modifierHyper"),
    ("NumLock", "modifierNumLock"),
    ("ScrollLock", "modifierScrollLock"),
    ("Super", "modifierSuper"),
    ("Symbol", "modifierSymbol"),
    ("SymbolLock", "modifierSymbolLock"),
];

fn mouse_modifier(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let key = arg_string(cx, &args, 0)?;
    let name = match key.as_str() {
        "Control" => "ctrlKey",
        "Shift" => "shiftKey",
        "Alt" => "altKey",
        "Meta" => "metaKey",
        other => match EXTRA_MODIFIERS.iter().find(|&&(k, _)| k == other) {
            Some(&(_, name)) => name,
            None => return Ok(Value::FALSE),
        },
    };
    let Some(o) = this.as_object() else {
        return Ok(Value::FALSE);
    };
    let init = cx.host_slot(o, 0);
    let Some(init) = init.as_object() else {
        return Ok(Value::FALSE);
    };
    let v = cx.get_named(init, name)?;
    Ok(Value::boolean(cx.to_boolean(v)))
}

const PHASES: &[(&str, f64)] = &[
    ("NONE", 0.0),
    ("CAPTURING_PHASE", 1.0),
    ("AT_TARGET", 2.0),
    ("BUBBLING_PHASE", 3.0),
];

static EVENT_ATTRS: &[Attr] = &[
    ro("type", ev_type),
    ro("target", ev_target),
    ro("srcElement", ev_target),
    ro("currentTarget", ev_current_target),
    ro("eventPhase", ev_phase),
    rw("cancelBubble", ev_cancel_bubble, ev_set_cancel_bubble),
    ro("bubbles", ev_bubbles),
    ro("cancelable", ev_cancelable),
    rw("returnValue", ev_return_value, ev_set_return_value),
    ro("defaultPrevented", ev_default_prevented),
    ro("composed", ev_composed),
    ro("isTrusted", ev_trusted),
    ro("timeStamp", ev_time_stamp),
];

const fn event_iface(name: &'static str, parent: Iface) -> Interface {
    Interface {
        ctor: Some(NativeSpec::constructor("", 1, event_ctor)),
        ..Interface::new(name, Some(parent))
    }
}

pub(crate) static EVENT: Interface = Interface {
    ctor: Some(NativeSpec::constructor("Event", 1, event_ctor)),
    attrs: EVENT_ATTRS,
    methods: &[
        op!("composedPath", 0, ev_composed_path),
        op!("stopPropagation", 0, ev_stop_propagation),
        op!("stopImmediatePropagation", 0, ev_stop_immediate),
        op!("preventDefault", 0, ev_prevent_default),
        op!("initEvent", 1, ev_init_event),
    ],
    consts: PHASES,
    ..Interface::new("Event", Some(Iface::EventTarget))
};
pub(crate) static CUSTOM_EVENT: Interface = Interface {
    methods: &[op!("initCustomEvent", 1, custom_init)],
    ..event_iface("CustomEvent", Iface::Event)
};
pub(crate) static UI_EVENT: Interface = Interface {
    methods: &[op!("initUIEvent", 1, ui_init)],
    ..event_iface("UIEvent", Iface::Event)
};
pub(crate) static FOCUS_EVENT: Interface = event_iface("FocusEvent", Iface::UIEvent);
pub(crate) static MOUSE_EVENT: Interface = Interface {
    methods: &[op!("getModifierState", 1, mouse_modifier), op!("initMouseEvent", 1, mouse_init)],
    ..event_iface("MouseEvent", Iface::UIEvent)
};
pub(crate) static WHEEL_EVENT: Interface = Interface {
    consts: &[("DOM_DELTA_PIXEL", 0.0), ("DOM_DELTA_LINE", 1.0), ("DOM_DELTA_PAGE", 2.0)],
    ..event_iface("WheelEvent", Iface::MouseEvent)
};
pub(crate) static POINTER_EVENT: Interface = Interface {
    methods: &[op!("getCoalescedEvents", 0, empty_list), op!("getPredictedEvents", 0, empty_list)],
    ..event_iface("PointerEvent", Iface::MouseEvent)
};
pub(crate) static KEYBOARD_EVENT: Interface = Interface {
    methods: &[op!("getModifierState", 1, mouse_modifier), op!("initKeyboardEvent", 1, keyboard_init)],
    consts: &[
        ("DOM_KEY_LOCATION_STANDARD", 0.0),
        ("DOM_KEY_LOCATION_LEFT", 1.0),
        ("DOM_KEY_LOCATION_RIGHT", 2.0),
        ("DOM_KEY_LOCATION_NUMPAD", 3.0),
    ],
    ..event_iface("KeyboardEvent", Iface::UIEvent)
};
pub(crate) static INPUT_EVENT: Interface = Interface {
    methods: &[op!("getTargetRanges", 0, empty_list)],
    ..event_iface("InputEvent", Iface::UIEvent)
};
pub(crate) static COMPOSITION_EVENT: Interface = event_iface("CompositionEvent", Iface::UIEvent);
pub(crate) static ERROR_EVENT: Interface = event_iface("ErrorEvent", Iface::Event);
pub(crate) static PROMISE_REJECTION_EVENT: Interface =
    event_iface("PromiseRejectionEvent", Iface::Event);
pub(crate) static HASH_CHANGE_EVENT: Interface = event_iface("HashChangeEvent", Iface::Event);
pub(crate) static POP_STATE_EVENT: Interface = event_iface("PopStateEvent", Iface::Event);
pub(crate) static MESSAGE_EVENT: Interface = event_iface("MessageEvent", Iface::Event);
pub(crate) static PROGRESS_EVENT: Interface = event_iface("ProgressEvent", Iface::Event);
pub(crate) static STORAGE_EVENT: Interface = event_iface("StorageEvent", Iface::Event);
pub(crate) static CLOSE_EVENT: Interface = event_iface("CloseEvent", Iface::Event);
pub(crate) static SECURITY_POLICY_VIOLATION_EVENT: Interface =
    event_iface("SecurityPolicyViolationEvent", Iface::Event);
pub(crate) static PAGE_TRANSITION_EVENT: Interface =
    event_iface("PageTransitionEvent", Iface::Event);
pub(crate) static BEFORE_UNLOAD_EVENT: Interface = event_iface("BeforeUnloadEvent", Iface::Event);

// ----- event handler IDL attributes -----

/// Getter of `on<type>`: the event type is the captured value.
fn handler_get(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let key = this_target(cx, this)?;
    let kind = args.captured(cx, 0);
    let kind = cx.to_rust_string(kind)?;
    let key = crate::window::handler_target(cx, key, &kind);
    compile_handler_attribute(cx, key, &kind)?;
    let h = host!(cx);
    Ok(h.listeners.handler(key, &kind).unwrap_or(Value::NULL))
}

fn handler_set(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    let key = this_target(cx, this)?;
    let kind = args.captured(cx, 0);
    let kind = cx.to_rust_string(kind)?;
    let key = crate::window::handler_target(cx, key, &kind);
    let value = args.get(cx, 0);
    let callback = if value.is_object() { Some(value) } else { None };
    let h = host!(cx);
    let ri = h.incumbent_realm_index();
    h.listeners.set_handler(key, &kind, callback, ri);
    Ok(Value::UNDEFINED)
}

static HANDLER_GET: NativeSpec = NativeSpec::function("", 0, handler_get);
static HANDLER_SET: NativeSpec = NativeSpec::function("", 1, handler_set);

/// Defines `on<type>` accessors on `target` for each type.
pub(crate) fn define_handlers(cx: &mut Cx<'_>, target: ObjRef, types: &[&str]) {
    for kind in types {
        let name = format!("on{kind}");
        let captured = cx.string(kind);
        let get = cx.native_function_with(&HANDLER_GET, &format!("get {name}"), &[captured]);
        let set = cx.native_function_with(&HANDLER_SET, &format!("set {name}"), &[captured]);
        let key = cx.key(&name);
        let _ = cx.define_own_property(
            target,
            key,
            &feather_js::Descriptor {
                get: Some(Value::object(get)),
                set: Some(Value::object(set)),
                enumerable: Some(true),
                configurable: Some(true),
                ..feather_js::Descriptor::default()
            },
        );
    }
}

// ----- trusted UI events -----

/// `MouseEvent` attributes that are not dictionary members (CSSOM View):
/// read from the same init object, set from the client coordinates by the
/// constructor and from the input by the user agent.
static DERIVED_MOUSE: &[Member] = &[
    Member::Num("pageX"),
    Member::Num("pageY"),
    Member::Num("x"),
    Member::Num("y"),
    Member::Num("offsetX"),
    Member::Num("offsetY"),
    Member::Num("layerX"),
    Member::Num("layerY"),
];

pub(crate) fn is_mouse_family(iface: Iface) -> bool {
    matches!(iface, Iface::MouseEvent | Iface::WheelEvent | Iface::PointerEvent)
}

/// Sets the derived mouse attributes from `clientX` / `clientY` (and the
/// viewport's scroll for `pageX` / `pageY`).
fn derive_mouse_members(cx: &mut Cx<'_>, init: ObjRef) -> JsResult<()> {
    let client_x = cx.get_named(init, "clientX")?;
    let client_y = cx.get_named(init, "clientY")?;
    let x = client_x.as_number().unwrap_or(0.0);
    let y = client_y.as_number().unwrap_or(0.0);
    let (sx, sy) = host_opt(cx).map_or((0.0, 0.0), |h| h.scroll);
    for (name, value) in [
        ("pageX", x + sx),
        ("pageY", y + sy),
        ("x", x),
        ("y", y),
        ("offsetX", x + sx),
        ("offsetY", y + sy),
        ("layerX", x + sx),
        ("layerY", y + sy),
    ] {
        set_init(cx, init, name, Value::number(value))?;
    }
    Ok(())
}

/// An init object with every member of `iface` (and its parents) at its
/// default.
pub(crate) fn init_defaults(cx: &mut Cx<'_>, iface: Iface) -> JsResult<ObjRef> {
    let init = cx.new_object();
    let mark = cx.roots_mark();
    cx.root(Value::object(init));
    let mut at = Some(iface);
    let mut chain = Vec::new();
    while let Some(i) = at {
        let (members, parent) = members_of(i);
        chain.push(members);
        at = parent;
    }
    let mut result = Ok(());
    'outer: for members in chain.iter().rev() {
        for &member in members.iter() {
            let value = default_of(cx, member);
            if let Err(t) = set_init(cx, init, member.name(), value) {
                result = Err(t);
                break 'outer;
            }
        }
    }
    if result.is_ok() && is_mouse_family(iface) {
        result = derive_mouse_members(cx, init);
    }
    cx.reset_roots(mark);
    result.map(|()| init)
}

/// The flags of a trusted event.
#[derive(Clone, Copy)]
pub(crate) struct Flags {
    pub bubbles: bool,
    pub cancelable: bool,
    pub composed: bool,
}

/// A trusted event of `iface` with its members at their defaults but
/// `fields`, ready to dispatch. The values in `fields` are rooted while
/// the event is made.
pub(crate) fn new_trusted(
    cx: &mut Cx<'_>,
    iface: Iface,
    kind: &str,
    flags: Flags,
    fields: &[(&str, Value)],
) -> JsResult<(u32, Value)> {
    let mark = cx.roots_mark();
    for &(_, v) in fields {
        cx.root(v);
    }
    let result = (|| {
        let init = init_defaults(cx, iface)?;
        cx.root(Value::object(init));
        for &(name, value) in fields {
            set_init(cx, init, name, value)?;
        }
        let (slot, event) = new_event(cx, iface, kind, flags.bubbles, flags.cancelable)?;
        if let Some(o) = event.as_object() {
            cx.set_host_slot(o, 0, Value::object(init));
        }
        with_event(cx, slot, |s| {
            s.trusted = true;
            s.composed = flags.composed;
        });
        Ok((slot, event))
    })();
    cx.reset_roots(mark);
    result
}

/// Makes and dispatches a trusted event; returns whether it was not
/// canceled.
pub(crate) fn fire_trusted(
    cx: &mut Cx<'_>,
    target: TargetKey,
    iface: Iface,
    kind: &str,
    flags: Flags,
    fields: &[(&str, Value)],
) -> JsResult<bool> {
    let (slot, event) = new_trusted(cx, iface, kind, flags, fields)?;
    let mark = cx.roots_mark();
    cx.root(event);
    let result = dispatch(cx, slot, target);
    cx.reset_roots(mark);
    result
}

/// Sets the trusted flag of the event in `slot`.
pub(crate) fn set_trusted(cx: &mut Cx<'_>, slot: u32, trusted: bool) {
    with_event(cx, slot, |s| s.trusted = trusted);
}

/// Sets members of a legacy initializer from its arguments, from
/// argument `from` on.
fn init_members_from_args(cx: &mut Cx<'_>, this: Value, args: &Args, names: &[Member], from: usize) -> JsResult<()> {
    let Some(o) = this.as_object() else {
        return Ok(());
    };
    let init = cx.host_slot(o, 0);
    let Some(init) = init.as_object() else {
        return Ok(());
    };
    for (i, &member) in names.iter().enumerate() {
        let v = args.get(cx, from + i);
        let value = if v.is_undefined() { default_of(cx, member) } else { convert_member(cx, member, v)? };
        set_init(cx, init, member.name(), value)?;
    }
    Ok(())
}

fn mouse_init(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    if read_event(cx, this, |s| s.dispatching)? {
        return Ok(Value::UNDEFINED);
    }
    ui_init(cx, this, args)?;
    use Member::*;
    init_members_from_args(
        cx,
        this,
        &args,
        &[
            Long("screenX"),
            Long("screenY"),
            Long("clientX"),
            Long("clientY"),
            Bool("ctrlKey"),
            Bool("altKey"),
            Bool("shiftKey"),
            Bool("metaKey"),
            Long("button"),
            Any("relatedTarget"),
        ],
        5,
    )?;
    if let Some(o) = this.as_object()
        && let Some(init) = cx.host_slot(o, 0).as_object()
    {
        derive_mouse_members(cx, init)?;
    }
    Ok(Value::UNDEFINED)
}

fn keyboard_init(cx: &mut Cx<'_>, this: Value, args: Args) -> JsResult<Value> {
    if read_event(cx, this, |s| s.dispatching)? {
        return Ok(Value::UNDEFINED);
    }
    ui_init(cx, this, args)?;
    use Member::*;
    init_members_from_args(
        cx,
        this,
        &args,
        &[Str("key"), Long("location"), Bool("ctrlKey"), Bool("altKey"), Bool("shiftKey"), Bool("metaKey")],
        4,
    )?;
    Ok(Value::UNDEFINED)
}

fn empty_list(cx: &mut Cx<'_>, this: Value, _: Args) -> JsResult<Value> {
    this_event(cx, this)?;
    Ok(Value::object(cx.new_array(0)))
}

pub(crate) static SUBMIT_EVENT: Interface = event_iface("SubmitEvent", Iface::Event);
pub(crate) static FORM_DATA_EVENT: Interface = event_iface("FormDataEvent", Iface::Event);
pub(crate) static TOGGLE_EVENT: Interface = event_iface("ToggleEvent", Iface::Event);
pub(crate) static ANIMATION_EVENT: Interface = event_iface("AnimationEvent", Iface::Event);
pub(crate) static TRANSITION_EVENT: Interface = event_iface("TransitionEvent", Iface::Event);

/// Marks the event in `slot` as dispatched by the user agent.
pub(crate) fn mark_trusted(cx: &mut Cx<'_>, slot: u32) {
    with_event(cx, slot, |s| s.trusted = true);
}
