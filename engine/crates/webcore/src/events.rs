//! WHATWG DOM §2 Event dispatch model.
//!
//! Provides an arena-friendly, JS-independent event target registry and
//! spec-compliant Capture -> AtTarget -> Bubble propagation over
//! [`feather_dom::Document`].

use std::cell::RefCell;
use std::collections::HashMap;
use std::fmt;

use feather_dom::{Document, NodeId};

use crate::ui_events::{EventInit, EventPayload};

/// Maximum nested re-entrant [`EventRegistry::dispatch`] depth allowed before
/// failing with [`DispatchError::MaxDepthExceeded`].
pub const MAX_DISPATCH_DEPTH: usize = 64;

/// Default bound on the length of an event path (WHATWG DOM §2.9 "event
/// path"): the target, every ancestor, and the `Document` and `Window`
/// entries.
///
/// The standard has no limit, but every dispatch copies its path (for
/// [`Event::composed_path`]) and up to [`MAX_DISPATCH_DEPTH`] dispatches can
/// be nested, so an unbounded path would let one very deep tree cost
/// `64 * depth * 16` bytes per event. A target whose path would be longer
/// than the registry's bound is **not dispatched at all**:
/// [`EventRegistry::dispatch`] returns [`DispatchError::PathTooLong`] before
/// any listener runs, so no listener ever sees a truncated path. Override it
/// per registry with [`EventRegistry::set_max_path_len`].
///
/// 65,536 is far beyond real pages (Chromium's HTML parser caps nesting at
/// 512) and costs 1 MiB per in-flight path.
pub const MAX_PROPAGATION_PATH_LEN: usize = 65_536;

/// Identifies any DOM or host event target without coupling to a JS engine.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
pub enum EventTargetId {
    Window,
    Document,
    Node(NodeId),
    Custom(u32),
}

/// Opaque handle referencing a host or JS callback registered as an event
/// listener.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
pub struct ListenerId(pub u64);

impl ListenerId {
    #[inline]
    pub const fn new(id: u64) -> Self {
        Self(id)
    }

    #[inline]
    pub const fn get(self) -> u64 {
        self.0
    }
}

/// Options supplied to [`EventRegistry::add_listener`].
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub struct ListenerOptions {
    pub capture: bool,
    pub once: bool,
    pub passive: bool,
}

impl ListenerOptions {
    #[inline]
    pub const fn new(capture: bool, once: bool, passive: bool) -> Self {
        Self {
            capture,
            once,
            passive,
        }
    }

    #[inline]
    pub const fn capture() -> Self {
        Self {
            capture: true,
            once: false,
            passive: false,
        }
    }

    #[inline]
    pub const fn once() -> Self {
        Self {
            capture: false,
            once: true,
            passive: false,
        }
    }

    #[inline]
    pub const fn passive() -> Self {
        Self {
            capture: false,
            once: false,
            passive: true,
        }
    }
}

/// Event dispatch phase matching WHATWG DOM `Event.eventPhase` constants.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
#[repr(u8)]
pub enum EventPhase {
    #[default]
    None = 0,
    Capturing = 1,
    AtTarget = 2,
    Bubbling = 3,
}

/// Errors returned by [`EventRegistry::dispatch`].
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum DispatchError {
    /// Attempted to dispatch an [`Event`] whose `dispatching` flag is already
    /// set (WHATWG DOM `InvalidStateError`).
    AlreadyDispatching,
    /// Nested re-entrant dispatch exceeded [`MAX_DISPATCH_DEPTH`].
    MaxDepthExceeded,
    /// The event path would exceed the registry's path bound
    /// ([`MAX_PROPAGATION_PATH_LEN`] by default), or the ancestor chain does
    /// not end (a malformed tree). No listener was invoked.
    PathTooLong,
    /// Allocating the event path failed. No listener was invoked.
    OutOfMemory,
}

impl fmt::Display for DispatchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DispatchError::AlreadyDispatching => {
                f.write_str("event is already being dispatched")
            }
            DispatchError::MaxDepthExceeded => {
                write!(f, "event dispatch exceeded maximum nesting depth ({MAX_DISPATCH_DEPTH})")
            }
            DispatchError::PathTooLong => {
                f.write_str("event path exceeds the propagation path bound")
            }
            DispatchError::OutOfMemory => f.write_str("out of memory building the event path"),
        }
    }
}

impl std::error::Error for DispatchError {}

/// A DOM event object (WHATWG DOM §2.2).
#[derive(Clone, Debug)]
pub struct Event {
    pub kind: String,
    pub bubbles: bool,
    pub cancelable: bool,
    pub composed: bool,
    pub is_trusted: bool,
    pub time_stamp_ms: f64,
    pub target: Option<EventTargetId>,
    pub current_target: Option<EventTargetId>,
    pub phase: EventPhase,
    pub default_prevented: bool,
    pub propagation_stopped: bool,
    pub immediate_propagation_stopped: bool,
    pub in_passive_listener: bool,
    pub dispatching: bool,
    /// Interface-specific attributes (`UIEvent`, `MouseEvent`,
    /// `KeyboardEvent`, `FocusEvent`, `InputEvent`, `CustomEvent`); a plain
    /// `Event` has [`EventPayload::None`].
    pub payload: EventPayload,
    path: Vec<EventTargetId>,
}

impl Event {
    /// Creates a new untrusted event with default flags (`bubbles = false`,
    /// `cancelable = false`, `composed = false`).
    pub fn new(kind: impl Into<String>) -> Self {
        Self {
            kind: kind.into(),
            bubbles: false,
            cancelable: false,
            composed: false,
            is_trusted: false,
            time_stamp_ms: 0.0,
            target: None,
            current_target: None,
            phase: EventPhase::None,
            default_prevented: false,
            propagation_stopped: false,
            immediate_propagation_stopped: false,
            in_passive_listener: false,
            dispatching: false,
            payload: EventPayload::None,
            path: Vec::new(),
        }
    }

    /// `new SomeEvent(type, init)`: an untrusted event carrying `payload`.
    pub fn with_payload(kind: impl Into<String>, init: EventInit, payload: EventPayload) -> Self {
        let mut ev = Self::with_options(kind, init.bubbles, init.cancelable, init.composed);
        ev.payload = payload;
        ev
    }

    /// A trusted user-agent event carrying `payload` with the flags of
    /// `init` ([`crate::ui_events::ui_event_init`] gives the UI Events
    /// defaults for each event type).
    pub fn trusted_with_payload(
        kind: impl Into<String>,
        init: EventInit,
        payload: EventPayload,
        time_stamp_ms: f64,
    ) -> Self {
        let mut ev = Self::trusted(kind, init.bubbles, init.cancelable, init.composed, time_stamp_ms);
        ev.payload = payload;
        ev
    }

    /// The event's interface name (`"Event"`, `"MouseEvent"`, ...).
    pub fn interface_name(&self) -> &'static str {
        self.payload.interface_name()
    }

    /// Creates a new untrusted event with explicit propagation/cancellation
    /// flags.
    pub fn with_options(
        kind: impl Into<String>,
        bubbles: bool,
        cancelable: bool,
        composed: bool,
    ) -> Self {
        let mut ev = Self::new(kind);
        ev.bubbles = bubbles;
        ev.cancelable = cancelable;
        ev.composed = composed;
        ev
    }

    /// Creates a trusted user-agent event with a timestamp in milliseconds.
    pub fn trusted(
        kind: impl Into<String>,
        bubbles: bool,
        cancelable: bool,
        composed: bool,
        time_stamp_ms: f64,
    ) -> Self {
        let mut ev = Self::with_options(kind, bubbles, cancelable, composed);
        ev.is_trusted = true;
        ev.time_stamp_ms = time_stamp_ms;
        ev
    }

    /// Sets the canceled flag if `self.cancelable` is `true` and
    /// `self.in_passive_listener` is `false` (WHATWG DOM §2.2).
    pub fn prevent_default(&mut self) {
        if self.cancelable && !self.in_passive_listener {
            self.default_prevented = true;
        }
    }

    /// Stops propagation to subsequent targets after finishing listeners on
    /// the current target (WHATWG DOM §2.2).
    pub fn stop_propagation(&mut self) {
        self.propagation_stopped = true;
    }

    /// Stops propagation immediately, preventing any remaining listeners on
    /// the current target as well as subsequent targets from running
    /// (WHATWG DOM §2.2).
    pub fn stop_immediate_propagation(&mut self) {
        self.propagation_stopped = true;
        self.immediate_propagation_stopped = true;
    }

    /// Returns the event's propagation path from target up to root while the
    /// event is being dispatched, or an empty slice otherwise (WHATWG DOM
    /// §2.2 `composedPath()`).
    pub fn composed_path(&self) -> &[EventTargetId] {
        if self.dispatching {
            &self.path
        } else {
            &[]
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct ListenerEntry {
    token: u64,
    id: ListenerId,
    options: ListenerOptions,
}

struct EventRegistryInner {
    targets: HashMap<EventTargetId, HashMap<String, Vec<ListenerEntry>>>,
    next_token: u64,
    dispatch_depth: usize,
    max_path_len: usize,
}

impl Default for EventRegistryInner {
    fn default() -> Self {
        Self {
            targets: HashMap::new(),
            next_token: 0,
            dispatch_depth: 0,
            max_path_len: MAX_PROPAGATION_PATH_LEN,
        }
    }
}

impl EventRegistryInner {
    fn next_token(&mut self) -> u64 {
        self.next_token = self.next_token.wrapping_add(1);
        if self.next_token == 0 {
            self.next_token = 1;
        }
        self.next_token
    }

    fn remove_by_token(&mut self, target: EventTargetId, event_type: &str, token: u64) -> bool {
        let Some(by_type) = self.targets.get_mut(&target) else {
            return false;
        };
        let Some(list) = by_type.get_mut(event_type) else {
            return false;
        };
        let Some(pos) = list.iter().position(|e| e.token == token) else {
            return false;
        };
        list.remove(pos);
        if list.is_empty() {
            by_type.remove(event_type);
            if by_type.is_empty() {
                self.targets.remove(&target);
            }
        }
        true
    }
}

struct DispatchGuard<'a, 'e> {
    inner: &'a RefCell<EventRegistryInner>,
    event: &'e mut Event,
}

impl Drop for DispatchGuard<'_, '_> {
    fn drop(&mut self) {
        self.event.phase = EventPhase::None;
        self.event.current_target = None;
        self.event.dispatching = false;
        self.event.propagation_stopped = false;
        self.event.immediate_propagation_stopped = false;
        self.event.in_passive_listener = false;
        self.event.path.clear();
        if let Ok(mut inner) = self.inner.try_borrow_mut() {
            inner.dispatch_depth = inner.dispatch_depth.saturating_sub(1);
        }
    }
}

/// Registry of event listeners and WHATWG DOM §2.9 dispatcher.
///
/// Uses internal [`RefCell`] borrowing that is always released before invoking
/// any listener callback, so callbacks may freely call
/// [`add_listener`](Self::add_listener),
/// [`remove_listener`](Self::remove_listener),
/// [`remove_target`](Self::remove_target), or re-entrantly call
/// [`dispatch`](Self::dispatch).
#[derive(Default)]
pub struct EventRegistry {
    inner: RefCell<EventRegistryInner>,
}

impl EventRegistry {
    /// Creates an empty event registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a listener for `(target, event_type)`.
    ///
    /// Deduplicates by `(target, event_type, listener_id, options.capture)` per
    /// WHATWG DOM §2.7. Returns `true` if the listener was inserted, or `false`
    /// if an equivalent listener was already present (or allocation failed).
    pub fn add_listener(
        &self,
        target: EventTargetId,
        event_type: &str,
        listener_id: ListenerId,
        options: ListenerOptions,
    ) -> bool {
        let Ok(mut inner) = self.inner.try_borrow_mut() else {
            return false;
        };
        let token = inner.next_token();
        if !inner.targets.contains_key(&target) {
            if inner.targets.try_reserve(1).is_err() {
                return false;
            }
            inner.targets.insert(target, HashMap::new());
        }
        let Some(by_type) = inner.targets.get_mut(&target) else {
            return false;
        };
        if !by_type.contains_key(event_type) {
            if by_type.try_reserve(1).is_err() {
                return false;
            }
            let mut owned = String::new();
            if owned.try_reserve_exact(event_type.len()).is_err() {
                return false;
            }
            owned.push_str(event_type);
            by_type.insert(owned, Vec::new());
        }
        let Some(list) = by_type.get_mut(event_type) else {
            return false;
        };
        if list
            .iter()
            .any(|e| e.id == listener_id && e.options.capture == options.capture)
        {
            return false;
        }
        if list.try_reserve(1).is_err() {
            return false;
        }
        list.push(ListenerEntry {
            token,
            id: listener_id,
            options,
        });
        true
    }

    /// Removes the listener matching `(target, event_type, listener_id, capture)`.
    ///
    /// If called during an active [`dispatch`](Self::dispatch), the removed
    /// listener is immediately skipped by any in-flight snapshot loop.
    pub fn remove_listener(
        &self,
        target: EventTargetId,
        event_type: &str,
        listener_id: ListenerId,
        capture: bool,
    ) -> bool {
        let Ok(mut inner) = self.inner.try_borrow_mut() else {
            return false;
        };
        let Some(by_type) = inner.targets.get_mut(&target) else {
            return false;
        };
        let Some(list) = by_type.get_mut(event_type) else {
            return false;
        };
        let Some(pos) = list
            .iter()
            .position(|e| e.id == listener_id && e.options.capture == capture)
        else {
            return false;
        };
        list.remove(pos);
        if list.is_empty() {
            by_type.remove(event_type);
            if by_type.is_empty() {
                inner.targets.remove(&target);
            }
        }
        true
    }

    /// Removes all listeners attached to `target`, freeing its table entry so
    /// destroyed DOM nodes never leak listeners. Returns the number of
    /// listeners removed.
    pub fn remove_target(&self, target: EventTargetId) -> usize {
        let Ok(mut inner) = self.inner.try_borrow_mut() else {
            return 0;
        };
        inner
            .targets
            .remove(&target)
            .map_or(0, |by_type| by_type.values().map(Vec::len).sum())
    }

    /// Returns the total number of registered listeners across all targets.
    pub fn listener_count(&self) -> usize {
        let Ok(inner) = self.inner.try_borrow() else {
            return 0;
        };
        inner
            .targets
            .values()
            .flat_map(HashMap::values)
            .map(Vec::len)
            .sum()
    }

    /// Returns the number of listeners registered on `target`.
    pub fn target_listener_count(&self, target: EventTargetId) -> usize {
        let Ok(inner) = self.inner.try_borrow() else {
            return 0;
        };
        inner
            .targets
            .get(&target)
            .map_or(0, |by_type| by_type.values().map(Vec::len).sum())
    }

    /// Returns `true` if `target` has at least one listener for `event_type`.
    pub fn has_listeners(&self, target: EventTargetId, event_type: &str) -> bool {
        let Ok(inner) = self.inner.try_borrow() else {
            return false;
        };
        inner
            .targets
            .get(&target)
            .and_then(|by_type| by_type.get(event_type))
            .is_some_and(|list| !list.is_empty())
    }

    /// Sets the event-path bound (minimum 1; default
    /// [`MAX_PROPAGATION_PATH_LEN`]). A dispatch whose path would be longer
    /// fails with [`DispatchError::PathTooLong`] and runs no listener.
    pub fn set_max_path_len(&self, max: usize) {
        if let Ok(mut inner) = self.inner.try_borrow_mut() {
            inner.max_path_len = max.max(1);
        }
    }

    /// The current event-path bound.
    pub fn max_path_len(&self) -> usize {
        self.inner
            .try_borrow()
            .map_or(MAX_PROPAGATION_PATH_LEN, |inner| inner.max_path_len)
    }

    /// Current re-entrant dispatch depth (`0` when idle).
    pub fn dispatch_depth(&self) -> usize {
        self.inner.try_borrow().map_or(0, |inner| inner.dispatch_depth)
    }

    /// Removes all listeners from the registry.
    pub fn clear(&self) {
        if let Ok(mut inner) = self.inner.try_borrow_mut() {
            inner.targets.clear();
        }
    }

    /// Shrinks internal hash tables to fit the current number of entries.
    pub fn shrink_to_fit(&self) {
        if let Ok(mut inner) = self.inner.try_borrow_mut() {
            for by_type in inner.targets.values_mut() {
                for list in by_type.values_mut() {
                    list.shrink_to_fit();
                }
                by_type.shrink_to_fit();
            }
            inner.targets.shrink_to_fit();
        }
    }

    /// Dispatches `event` at `target` against `doc` following WHATWG DOM §2.9.
    ///
    /// Returns `Ok(!event.default_prevented)` matching DOM
    /// `EventTarget.dispatchEvent`.
    ///
    /// # Propagation rules
    /// - Builds the ancestor chain from `target` up `doc.parent(...)` through
    ///   [`EventTargetId::Document`] to [`EventTargetId::Window`] when
    ///   connected (note: per WHATWG DOM §4.5, `"load"` events on `Document`
    ///   do not propagate to `Window`). Disconnected subtrees stop at their
    ///   disconnected root and never reach `Document` or `Window`.
    /// - **Capture:** `Window -> ... -> parent` (`capture: true` listeners).
    /// - **AtTarget:** `target` (all listeners in registration order, both
    ///   capture and bubble).
    /// - **Bubble:** if `event.bubbles`, `parent -> ... -> Window`
    ///   (`capture: false` listeners).
    /// - `once` listeners are removed *before* invocation.
    /// - `passive` listeners set `event.in_passive_listener = true` for the
    ///   duration of their callback.
    pub fn dispatch(
        &self,
        doc: &Document,
        target: EventTargetId,
        event: &mut Event,
        mut invoke: impl FnMut(&mut Event, ListenerId),
    ) -> Result<bool, DispatchError> {
        if event.dispatching {
            return Err(DispatchError::AlreadyDispatching);
        }

        let max_path_len = {
            let Ok(inner) = self.inner.try_borrow() else {
                return Err(DispatchError::MaxDepthExceeded);
            };
            if inner.dispatch_depth >= MAX_DISPATCH_DEPTH {
                return Err(DispatchError::MaxDepthExceeded);
            }
            inner.max_path_len
        };

        // The path is complete or the event is not dispatched: a listener
        // never sees a truncated path.
        let event_type = event.kind.clone();
        let path = build_propagation_path(doc, target, &event_type, max_path_len)?;
        let mut path_copy = Vec::new();
        path_copy
            .try_reserve_exact(path.len())
            .map_err(|_| DispatchError::OutOfMemory)?;
        path_copy.extend_from_slice(&path);

        {
            let Ok(mut inner) = self.inner.try_borrow_mut() else {
                return Err(DispatchError::MaxDepthExceeded);
            };
            inner.dispatch_depth += 1;
        }

        event.dispatching = true;
        event.target = Some(target);
        event.current_target = None;
        event.phase = EventPhase::None;
        event.in_passive_listener = false;
        event.path = path_copy;

        let guard = DispatchGuard {
            inner: &self.inner,
            event,
        };

        // 1. Capture phase: outermost ancestor -> direct parent.
        if path.len() > 1 {
            for &ancestor in path[1..].iter().rev() {
                if guard.event.propagation_stopped {
                    break;
                }
                self.invoke_phase(
                    ancestor,
                    &event_type,
                    EventPhase::Capturing,
                    guard.event,
                    &mut invoke,
                );
            }
        }

        // 2. AtTarget phase: target's listeners in registration order (capture + bubble).
        if !guard.event.propagation_stopped {
            self.invoke_phase(
                target,
                &event_type,
                EventPhase::AtTarget,
                guard.event,
                &mut invoke,
            );
        }

        // 3. Bubble phase: direct parent -> outermost ancestor (only if `event.bubbles`).
        if guard.event.bubbles && !guard.event.propagation_stopped && path.len() > 1 {
            for &ancestor in &path[1..] {
                if guard.event.propagation_stopped {
                    break;
                }
                self.invoke_phase(
                    ancestor,
                    &event_type,
                    EventPhase::Bubbling,
                    guard.event,
                    &mut invoke,
                );
            }
        }

        let canceled = guard.event.default_prevented;
        drop(guard);
        Ok(!canceled)
    }

    fn invoke_phase(
        &self,
        current_target: EventTargetId,
        event_type: &str,
        phase: EventPhase,
        event: &mut Event,
        invoke: &mut impl FnMut(&mut Event, ListenerId),
    ) {
        let snapshot = self.snapshot_listeners(current_target, event_type, phase);
        if snapshot.is_empty() {
            return;
        }

        event.phase = phase;
        event.current_target = Some(current_target);

        for entry in snapshot {
            if event.immediate_propagation_stopped {
                break;
            }
            if !self.prepare_entry_for_invoke(current_target, event_type, entry) {
                continue;
            }
            event.in_passive_listener = entry.options.passive;
            invoke(event, entry.id);
            event.in_passive_listener = false;
        }
    }

    fn snapshot_listeners(
        &self,
        target: EventTargetId,
        event_type: &str,
        phase: EventPhase,
    ) -> Vec<ListenerEntry> {
        let Ok(inner) = self.inner.try_borrow() else {
            return Vec::new();
        };
        let Some(list) = inner
            .targets
            .get(&target)
            .and_then(|by_type| by_type.get(event_type))
        else {
            return Vec::new();
        };
        let mut snapshot = Vec::new();
        let _ = snapshot.try_reserve(list.len());
        for &entry in list {
            let matches_phase = match phase {
                EventPhase::Capturing => entry.options.capture,
                EventPhase::AtTarget => true,
                EventPhase::Bubbling => !entry.options.capture,
                EventPhase::None => false,
            };
            if matches_phase {
                snapshot.push(entry);
            }
        }
        snapshot
    }

    /// Verifies that `entry` is still live (not removed during dispatch) and
    /// removes it before invocation if `entry.options.once` is set.
    fn prepare_entry_for_invoke(
        &self,
        target: EventTargetId,
        event_type: &str,
        entry: ListenerEntry,
    ) -> bool {
        if entry.options.once {
            let Ok(mut inner) = self.inner.try_borrow_mut() else {
                return false;
            };
            inner.remove_by_token(target, event_type, entry.token)
        } else {
            let Ok(inner) = self.inner.try_borrow() else {
                return false;
            };
            inner
                .targets
                .get(&target)
                .and_then(|by_type| by_type.get(event_type))
                .is_some_and(|list| list.iter().any(|e| e.token == entry.token))
        }
    }
}

/// Builds the propagation path from `target` up to its root, failing with
/// [`DispatchError::PathTooLong`] if it would hold more than `max_len`
/// entries or the ancestor chain is longer than the document has nodes (a
/// cycle in a malformed tree).
fn build_propagation_path(
    doc: &Document,
    target: EventTargetId,
    event_type: &str,
    max_len: usize,
) -> Result<Vec<EventTargetId>, DispatchError> {
    fn push(
        path: &mut Vec<EventTargetId>,
        entry: EventTargetId,
        max_len: usize,
    ) -> Result<(), DispatchError> {
        if path.len() >= max_len {
            return Err(DispatchError::PathTooLong);
        }
        path.try_reserve(1).map_err(|_| DispatchError::OutOfMemory)?;
        path.push(entry);
        Ok(())
    }
    let propagate_document_to_window = event_type != "load";
    let mut path = Vec::new();
    match target {
        EventTargetId::Window | EventTargetId::Custom(_) => push(&mut path, target, max_len)?,
        EventTargetId::Document => {
            push(&mut path, EventTargetId::Document, max_len)?;
            if propagate_document_to_window {
                push(&mut path, EventTargetId::Window, max_len)?;
            }
        }
        EventTargetId::Node(id) => {
            push(&mut path, EventTargetId::Node(id), max_len)?;
            let doc_root = doc.root();
            if id == doc_root {
                if propagate_document_to_window {
                    push(&mut path, EventTargetId::Window, max_len)?;
                }
                return Ok(path);
            }
            // A well-formed tree has no ancestor chain longer than its node
            // count; a longer one is a cycle.
            let max_steps = doc.node_count();
            let mut curr = doc.parent(id);
            let mut steps = 0usize;
            while let Some(parent) = curr {
                if steps >= max_steps {
                    return Err(DispatchError::PathTooLong);
                }
                steps += 1;
                if parent == doc_root {
                    push(&mut path, EventTargetId::Document, max_len)?;
                    if propagate_document_to_window {
                        push(&mut path, EventTargetId::Window, max_len)?;
                    }
                    break;
                }
                push(&mut path, EventTargetId::Node(parent), max_len)?;
                curr = doc.parent(parent);
            }
        }
    }
    Ok(path)
}
