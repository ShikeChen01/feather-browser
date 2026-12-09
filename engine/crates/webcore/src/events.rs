//! WHATWG DOM §2 Event dispatch model.
//!
//! Provides an arena-friendly, JS-independent event target registry and
//! spec-compliant Capture -> AtTarget -> Bubble propagation over
//! [`feather_dom::Document`].

use std::cell::RefCell;
use std::collections::HashMap;
use std::fmt;

use feather_dom::{Document, NodeId, ShadowRootMode};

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

    /// Builder setting `self.composed` (whether this event crosses shadow root
    /// boundaries into the light tree).
    pub fn with_composed(mut self, composed: bool) -> Self {
        self.composed = composed;
        self
    }

    /// Builder setting `self.bubbles`.
    pub fn with_bubbles(mut self, bubbles: bool) -> Self {
        self.bubbles = bubbles;
        self
    }

    /// Builder setting `self.cancelable`.
    pub fn with_cancelable(mut self, cancelable: bool) -> Self {
        self.cancelable = cancelable;
        self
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
    final_target: Option<EventTargetId>,
    final_related_target: Option<EventTargetId>,
}

impl Drop for DispatchGuard<'_, '_> {
    fn drop(&mut self) {
        self.event.phase = EventPhase::None;
        self.event.current_target = None;
        self.event.target = self.final_target;
        set_event_related_target(self.event, self.final_related_target);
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
        let orig_related = event.payload.related_target();
        let path = build_dispatch_path(
            doc,
            target,
            &event_type,
            event.composed,
            orig_related,
            max_path_len,
        )?;
        let Some(&last_entry) = path.last() else {
            // WHATWG DOM §2.9 step 5.3: target == retargeted relatedTarget (not originally equal).
            return Ok(true);
        };

        let has_closed_shadow = path
            .iter()
            .any(|e| e.root_of_closed_tree || e.slot_in_closed_tree);
        let mut path_targets = Vec::new();
        path_targets
            .try_reserve_exact(path.len())
            .map_err(|_| DispatchError::OutOfMemory)?;
        if !has_closed_shadow {
            for entry in &path {
                path_targets.push(entry.invocation_target);
            }
        }

        {
            let Ok(mut inner) = self.inner.try_borrow_mut() else {
                return Err(DispatchError::MaxDepthExceeded);
            };
            inner.dispatch_depth += 1;
        }

        let target_in_shadow = matches!(
            last_entry.shadow_adjusted_target,
            EventTargetId::Node(n) if doc.is_in_shadow_tree(n)
        );
        let related_in_shadow = matches!(
            last_entry.related_target,
            Some(EventTargetId::Node(n)) if doc.is_in_shadow_tree(n)
        );
        let clear_targets = target_in_shadow || related_in_shadow;
        let (final_target, final_related_target) = if clear_targets {
            (None, None)
        } else {
            (Some(last_entry.shadow_adjusted_target), last_entry.related_target)
        };

        event.dispatching = true;
        event.target = Some(path[0].shadow_adjusted_target);
        set_event_related_target(event, path[0].related_target);
        event.current_target = None;
        event.phase = EventPhase::None;
        event.in_passive_listener = false;
        event.path = path_targets;

        let guard = DispatchGuard {
            inner: &self.inner,
            event,
            final_target,
            final_related_target,
        };

        // 1. Capture phase: outermost ancestor -> direct parent.
        if path.len() > 1 {
            for idx in (1..path.len()).rev() {
                if guard.event.propagation_stopped {
                    break;
                }
                let entry = path[idx];
                let phase = if entry.invocation_target == entry.shadow_adjusted_target {
                    EventPhase::AtTarget
                } else {
                    EventPhase::Capturing
                };
                self.invoke_entry(
                    &path,
                    idx,
                    has_closed_shadow,
                    &event_type,
                    phase,
                    ListenerMatch::CaptureOnly,
                    guard.event,
                    &mut invoke,
                );
            }
        }

        // 2. AtTarget phase: target's listeners in registration order (capture + bubble).
        if !guard.event.propagation_stopped {
            self.invoke_entry(
                &path,
                0,
                has_closed_shadow,
                &event_type,
                EventPhase::AtTarget,
                ListenerMatch::All,
                guard.event,
                &mut invoke,
            );
        }

        // 3. Bubble phase: direct parent -> outermost ancestor.
        //    Runs for `event.bubbles` AND on retargeted shadow hosts (where
        //    `invocation_target == shadow_adjusted_target`, e.g., non-bubbling
        //    composed events like `focus`/`blur` per WHATWG DOM §2.9 step 5.12).
        if !guard.event.propagation_stopped && path.len() > 1 {
            for (idx, entry) in path.iter().enumerate().skip(1) {
                if guard.event.propagation_stopped {
                    break;
                }
                let is_retargeted_host = entry.invocation_target == entry.shadow_adjusted_target;
                if !guard.event.bubbles && !is_retargeted_host {
                    continue;
                }
                let phase = if is_retargeted_host {
                    EventPhase::AtTarget
                } else {
                    EventPhase::Bubbling
                };
                self.invoke_entry(
                    &path,
                    idx,
                    has_closed_shadow,
                    &event_type,
                    phase,
                    ListenerMatch::BubbleOnly,
                    guard.event,
                    &mut invoke,
                );
            }
        }

        let canceled = guard.event.default_prevented;
        drop(guard);
        Ok(!canceled)
    }

    #[allow(clippy::too_many_arguments)]
    fn invoke_entry(
        &self,
        path: &[DispatchEntry],
        idx: usize,
        has_closed_shadow: bool,
        event_type: &str,
        phase: EventPhase,
        filter: ListenerMatch,
        event: &mut Event,
        invoke: &mut impl FnMut(&mut Event, ListenerId),
    ) {
        let entry = path[idx];
        let snapshot = self.snapshot_listeners(entry.invocation_target, event_type, filter);
        if snapshot.is_empty() {
            return;
        }

        event.target = Some(entry.shadow_adjusted_target);
        set_event_related_target(event, entry.related_target);
        if has_closed_shadow {
            composed_path_for_dispatch(path, idx, &mut event.path);
        }
        event.phase = phase;
        event.current_target = Some(entry.invocation_target);

        for listener in snapshot {
            if event.immediate_propagation_stopped {
                break;
            }
            if !self.prepare_entry_for_invoke(entry.invocation_target, event_type, listener) {
                continue;
            }
            event.in_passive_listener = listener.options.passive;
            invoke(event, listener.id);
            event.in_passive_listener = false;
        }
    }

    fn snapshot_listeners(
        &self,
        target: EventTargetId,
        event_type: &str,
        filter: ListenerMatch,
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
            let matches_filter = match filter {
                ListenerMatch::CaptureOnly => entry.options.capture,
                ListenerMatch::All => true,
                ListenerMatch::BubbleOnly => !entry.options.capture,
            };
            if matches_filter {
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

#[derive(Clone, Copy, PartialEq, Eq)]
enum ListenerMatch {
    CaptureOnly,
    All,
    BubbleOnly,
}

fn set_event_related_target(event: &mut Event, related: Option<EventTargetId>) {
    match &mut event.payload {
        EventPayload::Mouse(m) => m.related_target = related,
        EventPayload::Focus(f) => f.related_target = related,
        _ => {}
    }
}

/// One entry in a DOM node event's propagation path (WHATWG DOM §2.9).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct EventPathEntry {
    /// The node whose listeners are invoked at this step (`invocationTarget`).
    pub invocation_target: NodeId,
    /// `true` if `invocation_target` is in a shadow tree.
    pub invocation_target_in_shadow_tree: bool,
    /// Retargeted `event.target` (`doc.retarget(original_target, invocation_target)`).
    pub shadow_adjusted_target: NodeId,
    /// Retargeted `relatedTarget` (`original_related.map(|rt| doc.retarget(rt, invocation_target))`).
    pub related_target: Option<NodeId>,
    /// `true` if `invocation_target` is an assigned `<slot>` inside a closed
    /// shadow tree (entered from a slottable).
    pub slot_in_closed_tree: bool,
    /// `true` if `invocation_target` is a closed `ShadowRoot`.
    pub root_of_closed_tree: bool,
}

/// Step kind taken while climbing the WHATWG DOM §2.9 event path.
#[derive(Clone, Copy, PartialEq, Eq)]
enum ParentStep {
    /// Regular light-tree parent (same tree root).
    LightParent(NodeId),
    /// Stepped from a slottable child of a shadow host into its assigned `<slot>`
    /// (carrying both the `<slot>` and the shadow root containing that `<slot>`).
    AssignedSlot { slot: NodeId, shadow_root: NodeId },
    /// Stepped from a `ShadowRoot` out to its shadow host.
    ShadowHost(NodeId),
}

/// Computes the next parent in an event path per WHATWG DOM §4.2.3 & §4.8.
fn next_event_parent(
    doc: &Document,
    curr: NodeId,
    target_root: NodeId,
    composed: bool,
) -> Option<ParentStep> {
    if let Some(host) = doc.shadow_host(curr) {
        if !composed && curr == target_root {
            return None;
        }
        return Some(ParentStep::ShadowHost(host));
    }
    if let Some(slot) = doc.find_slot(curr, false) {
        let sr = doc
            .parent(curr)
            .and_then(|host| doc.shadow_root(host))
            .unwrap_or_else(|| doc.root_node(slot));
        return Some(ParentStep::AssignedSlot {
            slot,
            shadow_root: sr,
        });
    }
    doc.parent(curr).map(ParentStep::LightParent)
}

fn build_node_event_path_bounded(
    doc: &Document,
    target: NodeId,
    composed: bool,
    related_target: Option<NodeId>,
    max_len: usize,
) -> Result<Vec<EventPathEntry>, DispatchError> {
    let target_root = doc.root_node(target);
    let first_related = related_target.map(|rt| doc.retarget(rt, target));
    // WHATWG DOM §2.9 step 5.3: if retargeting collapsed relatedTarget onto target
    // (when they were originally distinct), the event is not dispatched.
    if let Some(rt) = first_related
        && rt == target
        && related_target != Some(target)
    {
        return Ok(Vec::new());
    }

    let mut path = Vec::new();
    if max_len == 0 {
        return Err(DispatchError::PathTooLong);
    }
    let mut curr_root = target_root;
    let mut curr_in_shadow = doc.is_shadow_root(curr_root);
    let mut current_target = target;
    let mut current_target_root = target_root;
    let mut current_related = first_related;

    path.try_reserve(1).map_err(|_| DispatchError::OutOfMemory)?;
    path.push(EventPathEntry {
        invocation_target: target,
        invocation_target_in_shadow_tree: curr_in_shadow,
        shadow_adjusted_target: target,
        related_target: current_related,
        slot_in_closed_tree: false,
        root_of_closed_tree: doc
            .shadow_root_data(target)
            .is_some_and(|d| d.mode == ShadowRootMode::Closed),
    });

    let max_steps = doc.node_count();
    let mut steps = 0usize;
    let mut curr = target;

    while let Some(step) = next_event_parent(doc, curr, target_root, composed) {
        if steps >= max_steps {
            return Err(DispatchError::PathTooLong);
        }
        steps += 1;

        let (parent, slot_in_closed_tree, left_target_root) = match step {
            ParentStep::LightParent(p) => {
                // Same light tree: `curr_root`, `curr_in_shadow`, `current_target`,
                // and `current_related` are all invariant — strictly O(1)!
                (p, false, false)
            }
            ParentStep::AssignedSlot { slot, shadow_root } => {
                curr_root = shadow_root;
                curr_in_shadow = true;
                let closed = doc
                    .shadow_root_data(shadow_root)
                    .is_some_and(|d| d.mode == ShadowRootMode::Closed);
                if let Some(rt) = related_target {
                    current_related = Some(doc.retarget(rt, slot));
                }
                (slot, closed, false)
            }
            ParentStep::ShadowHost(host) => {
                // Leaving `curr` (a ShadowRoot) to its host.
                let left = curr == current_target_root;
                curr_root = doc.root_node(host);
                curr_in_shadow = doc.is_shadow_root(curr_root);
                if let Some(rt) = related_target {
                    current_related = Some(doc.retarget(rt, host));
                }
                (host, false, left)
            }
        };

        if left_target_root {
            if current_related == Some(parent) {
                // WHATWG DOM §2.9 step 5.9.5: stop propagation when retargeted target and
                // relatedTarget collapse onto the same shadow host.
                break;
            }
            // WHATWG DOM §2.9 step 5.9.6: retarget event.target to `parent`.
            current_target = parent;
            current_target_root = curr_root;
        }

        if path.len() >= max_len {
            return Err(DispatchError::PathTooLong);
        }
        path.try_reserve(1).map_err(|_| DispatchError::OutOfMemory)?;
        path.push(EventPathEntry {
            invocation_target: parent,
            invocation_target_in_shadow_tree: curr_in_shadow,
            shadow_adjusted_target: current_target,
            related_target: current_related,
            slot_in_closed_tree,
            root_of_closed_tree: doc
                .shadow_root_data(parent)
                .is_some_and(|d| d.mode == ShadowRootMode::Closed),
        });
        curr = parent;
    }

    Ok(path)
}

/// Builds the WHATWG DOM §2.9 node event propagation path starting at `target`.
///
/// Climbs through `parent`, assigned `<slot>`s (`doc.find_slot(node, false)`),
/// and shadow hosts (stopping at `target`'s shadow root when `composed == false`).
/// Computes per-entry retargeted `shadow_adjusted_target` and `related_target`,
/// and flags `slot_in_closed_tree` / `root_of_closed_tree` for [`composed_path`].
///
/// Bounded by [`MAX_PROPAGATION_PATH_LEN`] and document node count (never
/// overflows stack or loops on cycles).
pub fn build_event_path(
    doc: &Document,
    target: NodeId,
    composed: bool,
    related_target: Option<NodeId>,
) -> Vec<EventPathEntry> {
    build_node_event_path_bounded(
        doc,
        target,
        composed,
        related_target,
        MAX_PROPAGATION_PATH_LEN,
    )
    .unwrap_or_default()
}

/// Computes `Event.prototype.composedPath()` (WHATWG DOM §2.2) from the
/// perspective of `current_target`, hiding nodes inside closed shadow trees
/// that are not shadow-including ancestors of `current_target`.
pub fn composed_path(
    doc: &Document,
    current_target: NodeId,
    path: &[EventPathEntry],
) -> Vec<NodeId> {
    if path.is_empty() {
        return Vec::new();
    }
    let is_closed_root = |entry: &EventPathEntry| -> bool {
        entry.root_of_closed_tree
            || doc
                .shadow_root_data(entry.invocation_target)
                .is_some_and(|d| d.mode == ShadowRootMode::Closed)
    };

    let mut current_target_index: Option<usize> = None;
    let mut current_target_hidden_level: i64 = 0;

    for idx in (0..path.len()).rev() {
        let entry = &path[idx];
        if is_closed_root(entry) {
            current_target_hidden_level += 1;
        }
        if entry.invocation_target == current_target {
            current_target_index = Some(idx);
            break;
        }
        if entry.slot_in_closed_tree {
            current_target_hidden_level -= 1;
        }
    }

    let Some(ct_idx) = current_target_index else {
        return Vec::new();
    };

    let mut before_rev = Vec::new();
    let mut current_hidden = current_target_hidden_level;
    let mut max_hidden = current_target_hidden_level;
    for idx in (0..ct_idx).rev() {
        let entry = &path[idx];
        if is_closed_root(entry) {
            current_hidden += 1;
        }
        if current_hidden <= max_hidden && before_rev.try_reserve(1).is_ok() {
            before_rev.push(entry.invocation_target);
        }
        if entry.slot_in_closed_tree {
            current_hidden -= 1;
            if current_hidden < max_hidden {
                max_hidden = current_hidden;
            }
        }
    }
    before_rev.reverse();

    let mut result = before_rev;
    if result.try_reserve(1).is_ok() {
        result.push(current_target);
    }

    current_hidden = current_target_hidden_level;
    max_hidden = current_target_hidden_level;
    for entry in &path[ct_idx + 1..] {
        if entry.slot_in_closed_tree {
            current_hidden += 1;
        }
        if current_hidden <= max_hidden && result.try_reserve(1).is_ok() {
            result.push(entry.invocation_target);
        }
        if is_closed_root(entry) {
            current_hidden -= 1;
            if current_hidden < max_hidden {
                max_hidden = current_hidden;
            }
        }
    }

    result
}

#[derive(Clone, Copy, Debug)]
struct DispatchEntry {
    invocation_target: EventTargetId,
    shadow_adjusted_target: EventTargetId,
    related_target: Option<EventTargetId>,
    slot_in_closed_tree: bool,
    root_of_closed_tree: bool,
}

fn composed_path_for_dispatch(
    path: &[DispatchEntry],
    ct_idx: usize,
    out: &mut Vec<EventTargetId>,
) {
    out.clear();
    if ct_idx >= path.len() {
        return;
    }

    let mut ct_hidden_level: i64 = 0;
    for idx in (ct_idx..path.len()).rev() {
        let entry = &path[idx];
        if entry.root_of_closed_tree {
            ct_hidden_level += 1;
        }
        if idx == ct_idx {
            break;
        }
        if entry.slot_in_closed_tree {
            ct_hidden_level -= 1;
        }
    }

    let mut current_hidden = ct_hidden_level;
    let mut max_hidden = ct_hidden_level;
    for idx in (0..ct_idx).rev() {
        let entry = &path[idx];
        if entry.root_of_closed_tree {
            current_hidden += 1;
        }
        if current_hidden <= max_hidden && out.try_reserve(1).is_ok() {
            out.push(entry.invocation_target);
        }
        if entry.slot_in_closed_tree {
            current_hidden -= 1;
            if current_hidden < max_hidden {
                max_hidden = current_hidden;
            }
        }
    }
    out.reverse();

    if out.try_reserve(1).is_ok() {
        out.push(path[ct_idx].invocation_target);
    }

    current_hidden = ct_hidden_level;
    max_hidden = ct_hidden_level;
    for entry in &path[ct_idx + 1..] {
        if entry.slot_in_closed_tree {
            current_hidden += 1;
        }
        if current_hidden <= max_hidden && out.try_reserve(1).is_ok() {
            out.push(entry.invocation_target);
        }
        if entry.root_of_closed_tree {
            current_hidden -= 1;
            if current_hidden < max_hidden {
                max_hidden = current_hidden;
            }
        }
    }
}

/// Builds the full dispatch propagation path (including `Document` and `Window`
/// entries) from `target`, failing with [`DispatchError::PathTooLong`] if it
/// would hold more than `max_len` entries or encounters a cycle.
fn build_dispatch_path(
    doc: &Document,
    target: EventTargetId,
    event_type: &str,
    composed: bool,
    related_target: Option<EventTargetId>,
    max_len: usize,
) -> Result<Vec<DispatchEntry>, DispatchError> {
    fn push(
        path: &mut Vec<DispatchEntry>,
        entry: DispatchEntry,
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
        EventTargetId::Window | EventTargetId::Custom(_) => {
            let rel = match related_target {
                Some(EventTargetId::Node(rt)) => Some(EventTargetId::Node(doc.retarget(rt, doc.root()))),
                other => other,
            };
            push(
                &mut path,
                DispatchEntry {
                    invocation_target: target,
                    shadow_adjusted_target: target,
                    related_target: rel,
                    slot_in_closed_tree: false,
                    root_of_closed_tree: false,
                },
                max_len,
            )?;
        }
        EventTargetId::Document => {
            let rel = match related_target {
                Some(EventTargetId::Node(rt)) => Some(EventTargetId::Node(doc.retarget(rt, doc.root()))),
                other => other,
            };
            let entry = DispatchEntry {
                invocation_target: EventTargetId::Document,
                shadow_adjusted_target: EventTargetId::Document,
                related_target: rel,
                slot_in_closed_tree: false,
                root_of_closed_tree: false,
            };
            push(&mut path, entry, max_len)?;
            if propagate_document_to_window {
                push(
                    &mut path,
                    DispatchEntry {
                        invocation_target: EventTargetId::Window,
                        ..entry
                    },
                    max_len,
                )?;
            }
        }
        EventTargetId::Node(id) => {
            let doc_root = doc.root();
            let orig_rt_node = match related_target {
                Some(EventTargetId::Node(n)) => Some(n),
                _ => None,
            };
            if id == doc_root {
                let rel = match orig_rt_node {
                    Some(rt) => Some(EventTargetId::Node(doc.retarget(rt, doc_root))),
                    None => related_target,
                };
                let entry = DispatchEntry {
                    invocation_target: EventTargetId::Node(doc_root),
                    shadow_adjusted_target: EventTargetId::Node(doc_root),
                    related_target: rel,
                    slot_in_closed_tree: false,
                    root_of_closed_tree: false,
                };
                push(&mut path, entry, max_len)?;
                if propagate_document_to_window {
                    push(
                        &mut path,
                        DispatchEntry {
                            invocation_target: EventTargetId::Window,
                            ..entry
                        },
                        max_len,
                    )?;
                }
                return Ok(path);
            }

            let node_path =
                build_node_event_path_bounded(doc, id, composed, orig_rt_node, max_len)?;
            for entry in node_path {
                let rel = match orig_rt_node {
                    Some(_) => entry.related_target.map(EventTargetId::Node),
                    None => related_target,
                };
                let sat = EventTargetId::Node(entry.shadow_adjusted_target);
                if entry.invocation_target == doc_root {
                    let doc_entry = DispatchEntry {
                        invocation_target: EventTargetId::Document,
                        shadow_adjusted_target: sat,
                        related_target: rel,
                        slot_in_closed_tree: false,
                        root_of_closed_tree: false,
                    };
                    push(&mut path, doc_entry, max_len)?;
                    if propagate_document_to_window {
                        push(
                            &mut path,
                            DispatchEntry {
                                invocation_target: EventTargetId::Window,
                                ..doc_entry
                            },
                            max_len,
                        )?;
                    }
                    break;
                }
                push(
                    &mut path,
                    DispatchEntry {
                        invocation_target: EventTargetId::Node(entry.invocation_target),
                        shadow_adjusted_target: sat,
                        related_target: rel,
                        slot_in_closed_tree: entry.slot_in_closed_tree,
                        root_of_closed_tree: entry.root_of_closed_tree,
                    },
                    max_len,
                )?;
            }
        }
    }
    Ok(path)
}
