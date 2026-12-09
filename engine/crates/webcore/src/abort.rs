//! WHATWG DOM §3.1 `AbortController` and `AbortSignal` state machine.
//!
//! Supports idempotent abort propagation, single-fire listeners, and flattened,
//! cycle-free, O(1)-depth [`AbortSignal::any`] composite signals.

use std::cell::RefCell;
use std::collections::{HashSet, VecDeque};
use std::fmt;
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicU64, Ordering};

static NEXT_SIGNAL_ID: AtomicU64 = AtomicU64::new(1);
static NEXT_LISTENER_ID: AtomicU64 = AtomicU64::new(1);

fn alloc_signal_id() -> u64 {
    NEXT_SIGNAL_ID.fetch_add(1, Ordering::Relaxed)
}

fn alloc_abort_listener_id() -> AbortListenerId {
    AbortListenerId(NEXT_LISTENER_ID.fetch_add(1, Ordering::Relaxed))
}

/// Reason why an [`AbortSignal`] was aborted.
#[derive(Clone, PartialEq, Eq, Hash, Debug, Default)]
pub enum AbortReason {
    /// Default DOM `AbortError` used when aborted without an explicit reason.
    #[default]
    AbortError,
    /// DOM `TimeoutError` used for timeout-triggered aborts.
    TimeoutError,
    /// Custom reason string supplied by host or script.
    Custom(String),
}

impl AbortReason {
    /// Convenience constructor for [`AbortReason::Custom`].
    pub fn custom(message: impl Into<String>) -> Self {
        Self::Custom(message.into())
    }
}

impl fmt::Display for AbortReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            AbortReason::AbortError => f.write_str("AbortError: signal is aborted without reason"),
            AbortReason::TimeoutError => f.write_str("TimeoutError: signal timed out"),
            AbortReason::Custom(msg) => f.write_str(msg),
        }
    }
}

impl std::error::Error for AbortReason {}

/// Handle returned by [`AbortSignal::add_listener`], used to unregister a
/// listener via [`AbortSignal::remove_listener`].
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
pub struct AbortListenerId(u64);

impl AbortListenerId {
    #[inline]
    pub const fn get(self) -> u64 {
        self.0
    }
}

type AbortCallback = Box<dyn FnOnce(&AbortReason)>;

struct AbortListenerEntry {
    id: AbortListenerId,
    callback: AbortCallback,
}

struct AbortSignalState {
    id: u64,
    aborted: bool,
    reason: Option<AbortReason>,
    dependent: bool,
    /// Root source signals that this dependent signal follows (weak refs so
    /// dropped controllers are never kept alive).
    sources: Vec<Weak<RefCell<AbortSignalState>>>,
    /// Dependent signals following this root source signal (weak refs so
    /// dropped composite signals never leak).
    dependents: Vec<Weak<RefCell<AbortSignalState>>>,
    listeners: VecDeque<AbortListenerEntry>,
}

impl AbortSignalState {
    fn new(dependent: bool) -> Self {
        Self {
            id: alloc_signal_id(),
            aborted: false,
            reason: None,
            dependent,
            sources: Vec::new(),
            dependents: Vec::new(),
            listeners: VecDeque::new(),
        }
    }

    fn new_aborted(reason: AbortReason) -> Self {
        Self {
            id: alloc_signal_id(),
            aborted: true,
            reason: Some(reason),
            dependent: false,
            sources: Vec::new(),
            dependents: Vec::new(),
            listeners: VecDeque::new(),
        }
    }

    fn prune_dead_dependents(&mut self) {
        self.dependents.retain(|w| w.strong_count() > 0);
    }
}

/// Shared handle to an abort signal (WHATWG DOM §3.1 `AbortSignal`).
#[derive(Clone)]
pub struct AbortSignal {
    state: Rc<RefCell<AbortSignalState>>,
}

impl fmt::Debug for AbortSignal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AbortSignal")
            .field("id", &self.id())
            .field("aborted", &self.aborted())
            .field("reason", &self.reason())
            .finish()
    }
}

impl PartialEq for AbortSignal {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.state, &other.state)
    }
}

impl Eq for AbortSignal {}

impl AbortSignal {
    /// Creates an already-aborted `AbortSignal` with `reason` (defaulting to
    /// [`AbortReason::AbortError`]), matching `AbortSignal.abort(reason)`.
    pub fn abort(reason: Option<AbortReason>) -> Self {
        Self {
            state: Rc::new(RefCell::new(AbortSignalState::new_aborted(
                reason.unwrap_or_default(),
            ))),
        }
    }

    /// Creates a composite `AbortSignal` that aborts as soon as any signal in
    /// `signals` aborts, matching `AbortSignal.any(signals)`.
    ///
    /// Flattens nested composite signals directly to their root source signals
    /// so propagation depth is always O(1), cycles are impossible, and dropped
    /// intermediate composite signals do not break propagation or leak memory.
    pub fn any(signals: &[&AbortSignal]) -> Self {
        // Step 1: if any input signal is already aborted, immediately return an
        // already-aborted signal with the first aborted signal's reason.
        for &sig in signals {
            if let Ok(st) = sig.state.try_borrow()
                && st.aborted
            {
                return Self::abort(st.reason.clone());
            }
        }

        // Step 2: collect deduplicated live root source signals.
        let mut seen_ids: HashSet<u64> = HashSet::new();
        let mut root_sources: Vec<Rc<RefCell<AbortSignalState>>> = Vec::new();

        for &sig in signals {
            let Ok(st) = sig.state.try_borrow() else {
                continue;
            };
            if !st.dependent {
                if seen_ids.insert(st.id) && root_sources.try_reserve(1).is_ok() {
                    root_sources.push(Rc::clone(&sig.state));
                }
            } else {
                for weak_src in &st.sources {
                    let Some(src_rc) = weak_src.upgrade() else {
                        continue;
                    };
                    let Ok(src_st) = src_rc.try_borrow() else {
                        continue;
                    };
                    if src_st.aborted {
                        return Self::abort(src_st.reason.clone());
                    }
                    if seen_ids.insert(src_st.id) && root_sources.try_reserve(1).is_ok() {
                        drop(src_st);
                        root_sources.push(src_rc);
                    }
                }
            }
        }

        // Step 3: create the dependent signal and link weak refs both ways.
        let dep_state = Rc::new(RefCell::new(AbortSignalState::new(true)));
        let dep_weak = Rc::downgrade(&dep_state);

        if let Ok(mut dep_mut) = dep_state.try_borrow_mut() {
            let _ = dep_mut.sources.try_reserve(root_sources.len());
            for src in &root_sources {
                dep_mut.sources.push(Rc::downgrade(src));
            }
        }

        for src in root_sources {
            if let Ok(mut src_mut) = src.try_borrow_mut() {
                if src_mut.dependents.len() >= 16
                    && src_mut.dependents.len() == src_mut.dependents.capacity()
                {
                    src_mut.prune_dead_dependents();
                }
                if src_mut.dependents.try_reserve(1).is_ok() {
                    src_mut.dependents.push(Weak::clone(&dep_weak));
                }
            }
        }

        Self { state: dep_state }
    }

    /// Unique identity of this signal.
    pub fn id(&self) -> u64 {
        self.state.try_borrow().map_or(0, |s| s.id)
    }

    /// Returns `true` if this signal has been aborted.
    pub fn aborted(&self) -> bool {
        self.state.try_borrow().is_ok_and(|s| s.aborted)
    }

    /// Returns the abort reason if aborted, or `None` otherwise.
    pub fn reason(&self) -> Option<AbortReason> {
        self.state
            .try_borrow()
            .ok()
            .and_then(|s| s.reason.clone())
    }

    /// Returns `Err(reason)` if aborted, or `Ok(())` otherwise (matching DOM
    /// `AbortSignal.prototype.throwIfAborted()`).
    pub fn throw_if_aborted(&self) -> Result<(), AbortReason> {
        match self.reason() {
            Some(reason) => Err(reason),
            None => Ok(()),
        }
    }

    /// Registers a single-fire listener invoked if and when this signal aborts.
    ///
    /// Returns `None` without registering if the signal is already aborted
    /// (matching DOM `AbortSignal` event semantics).
    pub fn add_listener(
        &self,
        callback: impl FnOnce(&AbortReason) + 'static,
    ) -> Option<AbortListenerId> {
        let mut st = self.state.try_borrow_mut().ok()?;
        if st.aborted {
            return None;
        }
        if st.listeners.try_reserve(1).is_err() {
            return None;
        }
        let id = alloc_abort_listener_id();
        st.listeners.push_back(AbortListenerEntry {
            id,
            callback: Box::new(callback),
        });
        Some(id)
    }

    /// Unregisters a previously added listener. Safe to call during abort
    /// notification to suppress a not-yet-invoked listener.
    pub fn remove_listener(&self, id: AbortListenerId) -> bool {
        let Ok(mut st) = self.state.try_borrow_mut() else {
            return false;
        };
        let Some(pos) = st.listeners.iter().position(|entry| entry.id == id) else {
            return false;
        };
        st.listeners.remove(pos);
        true
    }

    /// Number of currently registered listeners waiting on this signal.
    pub fn listener_count(&self) -> usize {
        self.state.try_borrow().map_or(0, |s| s.listeners.len())
    }

    /// Runs and drains all registered listeners on this signal with `reason`.
    fn run_listeners(&self, reason: &AbortReason) {
        loop {
            let next = {
                let Ok(mut st) = self.state.try_borrow_mut() else {
                    break;
                };
                st.listeners.pop_front()
            };
            let Some(entry) = next else {
                break;
            };
            (entry.callback)(reason);
        }
        if let Ok(mut st) = self.state.try_borrow_mut() {
            st.listeners.shrink_to_fit();
        }
    }
}

/// Controller that owns and can signal cancellation to an [`AbortSignal`]
/// (WHATWG DOM §3.1 `AbortController`).
#[derive(Debug)]
pub struct AbortController {
    signal: AbortSignal,
}

impl Default for AbortController {
    fn default() -> Self {
        Self::new()
    }
}

impl AbortController {
    /// Creates a new `AbortController` with a fresh, non-aborted signal.
    pub fn new() -> Self {
        Self {
            signal: AbortSignal {
                state: Rc::new(RefCell::new(AbortSignalState::new(false))),
            },
        }
    }

    /// Returns a cloned handle to this controller's [`AbortSignal`].
    pub fn signal(&self) -> AbortSignal {
        self.signal.clone()
    }

    /// Returns `true` if this controller's signal has already been aborted.
    pub fn aborted(&self) -> bool {
        self.signal.aborted()
    }

    /// Aborts this controller's signal (and any dependent signals) with the
    /// default [`AbortReason::AbortError`].
    ///
    /// Idempotent: returns `true` on the first abort and `false` on any
    /// subsequent calls.
    pub fn abort(&self) -> bool {
        self.abort_with_reason(AbortReason::AbortError)
    }

    /// Aborts this controller's signal (and any dependent signals) with
    /// `reason`.
    ///
    /// Idempotent: returns `true` on the first abort and `false` if already
    /// aborted.
    pub fn abort_with_reason(&self, reason: AbortReason) -> bool {
        !self.abort_collecting_signals(Some(reason)).is_empty()
    }

    /// Aborts this controller's signal (and any non-aborted dependent signals),
    /// runs all their registered listeners in order, and returns the list of
    /// newly aborted signals (starting with `self.signal()`).
    ///
    /// Returns an empty `Vec` if the controller was already aborted.
    pub fn abort_collecting_signals(&self, reason: Option<AbortReason>) -> Vec<AbortSignal> {
        let reason = reason.unwrap_or_default();

        // Phase 1: transition root signal and collect its live dependents.
        let dependents_weak = {
            let Ok(mut st) = self.signal.state.try_borrow_mut() else {
                return Vec::new();
            };
            if st.aborted {
                return Vec::new();
            }
            st.aborted = true;
            st.reason = Some(reason.clone());
            std::mem::take(&mut st.dependents)
        };

        let mut newly_aborted = Vec::new();
        let _ = newly_aborted.try_reserve(1 + dependents_weak.len());
        newly_aborted.push(self.signal.clone());

        // Phase 2: transition every live, not-yet-aborted dependent signal
        // before running any callbacks so listeners observe consistent state.
        let mut visited: HashSet<u64> = HashSet::new();
        visited.insert(self.signal.id());

        for weak_dep in dependents_weak {
            let Some(dep_rc) = weak_dep.upgrade() else {
                continue;
            };
            let Ok(mut dep_st) = dep_rc.try_borrow_mut() else {
                continue;
            };
            if dep_st.aborted || !visited.insert(dep_st.id) {
                continue;
            }
            dep_st.aborted = true;
            dep_st.reason = Some(reason.clone());
            dep_st.sources.clear();
            dep_st.sources.shrink_to_fit();
            drop(dep_st);
            newly_aborted.push(AbortSignal { state: dep_rc });
        }

        // Phase 3: run listeners with zero RefCell borrows held.
        for sig in &newly_aborted {
            sig.run_listeners(&reason);
        }

        newly_aborted
    }
}
