//! WHATWG DOM §4.3 `MutationObserver`.
//!
//! [`MutationObservers`] is the per-agent registry: it owns every observer's
//! record queue and every node's *registered observer list*, implements
//! `observe()` option validation/defaulting (§4.3.2), "queue a mutation
//! record" (§4.3.3, including `subtree`, `attributeFilter` and old-value
//! handling), transient registered observers for removed nodes, and the
//! "notify mutation observers" microtask (§4.3.4) through
//! [`MutationObservers::has_pending`] / [`MutationObservers::drain_notifications`].
//!
//! The DOM crate itself does not call back into this registry, so the host
//! either performs tree changes through the recording wrappers
//! ([`MutationObservers::insert_before`], [`MutationObservers::set_attribute`],
//! …) or calls the `queue_*` helpers next to its own mutations.

use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt;

use feather_dom::{AttrNamespace, Atom, Document, NodeId, NodeKind};

use crate::event_loop::EventLoop;

/// Default cap on queued (undelivered) records per observer. Further
/// records are dropped and counted in [`MutationObservers::dropped_records`].
pub const DEFAULT_MAX_RECORDS_PER_OBSERVER: usize = 65_536;

/// Safety cap on ancestor walks (a well-formed tree never needs more steps
/// than it has nodes; this bounds a corrupted one).
const MAX_ANCESTOR_WALK: usize = 1 << 22;

/// Handle for one `MutationObserver` instance.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
pub struct MutationObserverId(u64);

impl MutationObserverId {
    /// The raw id (non-zero, increasing in creation order).
    pub const fn get(self) -> u64 {
        self.0
    }
}

/// The `MutationObserverInit` dictionary as passed to `observe()`. `Option`
/// models "member present" for the members whose presence changes the
/// defaulting rules.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MutationObserverInit {
    pub child_list: bool,
    pub attributes: Option<bool>,
    pub character_data: Option<bool>,
    pub subtree: bool,
    pub attribute_old_value: Option<bool>,
    pub character_data_old_value: Option<bool>,
    pub attribute_filter: Option<Vec<String>>,
}

/// Validated, defaulted observer options.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MutationObserverOptions {
    pub child_list: bool,
    pub attributes: bool,
    pub character_data: bool,
    pub subtree: bool,
    pub attribute_old_value: bool,
    pub character_data_old_value: bool,
    pub attribute_filter: Option<Vec<String>>,
}

/// `observe()` failures (all are `TypeError`s in the bindings) plus misuse of
/// the registry.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum MutationObserverError {
    /// None of `childList`, `attributes`, `characterData` is true.
    NothingToObserve,
    /// `attributeOldValue: true` with `attributes: false`.
    AttributeOldValueWithoutAttributes,
    /// `attributeFilter` present with `attributes: false`.
    AttributeFilterWithoutAttributes,
    /// `characterDataOldValue: true` with `characterData: false`.
    CharacterDataOldValueWithoutCharacterData,
    /// The observer id is not (or no longer) known to this registry.
    UnknownObserver,
    /// Allocation failure.
    OutOfMemory,
}

impl fmt::Display for MutationObserverError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::NothingToObserve => {
                "The options object must set at least one of 'attributes', 'characterData', or 'childList' to true."
            }
            Self::AttributeOldValueWithoutAttributes => {
                "The options object may only set 'attributeOldValue' to true when 'attributes' is true or not present."
            }
            Self::AttributeFilterWithoutAttributes => {
                "The options object may only set 'attributeFilter' when 'attributes' is true or not present."
            }
            Self::CharacterDataOldValueWithoutCharacterData => {
                "The options object may only set 'characterDataOldValue' to true when 'characterData' is true or not present."
            }
            Self::UnknownObserver => "unknown MutationObserver",
            Self::OutOfMemory => "out of memory",
        })
    }
}

impl std::error::Error for MutationObserverError {}

impl MutationObserverInit {
    /// DOM §4.3.2 `observe()` steps 1–6.
    pub fn validate(self) -> Result<MutationObserverOptions, MutationObserverError> {
        let mut attributes = self.attributes;
        let mut character_data = self.character_data;
        if (self.attribute_old_value.is_some() || self.attribute_filter.is_some())
            && attributes.is_none()
        {
            attributes = Some(true);
        }
        if self.character_data_old_value.is_some() && character_data.is_none() {
            character_data = Some(true);
        }
        let attributes = attributes.unwrap_or(false);
        let character_data = character_data.unwrap_or(false);
        if !self.child_list && !attributes && !character_data {
            return Err(MutationObserverError::NothingToObserve);
        }
        let attribute_old_value = self.attribute_old_value.unwrap_or(false);
        if attribute_old_value && !attributes {
            return Err(MutationObserverError::AttributeOldValueWithoutAttributes);
        }
        if self.attribute_filter.is_some() && !attributes {
            return Err(MutationObserverError::AttributeFilterWithoutAttributes);
        }
        let character_data_old_value = self.character_data_old_value.unwrap_or(false);
        if character_data_old_value && !character_data {
            return Err(MutationObserverError::CharacterDataOldValueWithoutCharacterData);
        }
        Ok(MutationObserverOptions {
            child_list: self.child_list,
            attributes,
            character_data,
            subtree: self.subtree,
            attribute_old_value,
            character_data_old_value,
            attribute_filter: self.attribute_filter,
        })
    }
}

/// `MutationRecord.type`.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum MutationRecordType {
    ChildList,
    Attributes,
    CharacterData,
}

impl MutationRecordType {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ChildList => "childList",
            Self::Attributes => "attributes",
            Self::CharacterData => "characterData",
        }
    }
}

/// A `MutationRecord` (DOM §4.3.5).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MutationRecord {
    pub kind: MutationRecordType,
    pub target: NodeId,
    pub added_nodes: Vec<NodeId>,
    pub removed_nodes: Vec<NodeId>,
    pub previous_sibling: Option<NodeId>,
    pub next_sibling: Option<NodeId>,
    pub attribute_name: Option<String>,
    pub attribute_namespace: Option<String>,
    pub old_value: Option<String>,
}

/// One observer's batch handed out by
/// [`MutationObservers::drain_notifications`]: invoke the observer's
/// callback with `records`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MutationDelivery {
    pub observer: MutationObserverId,
    pub records: Vec<MutationRecord>,
}

/// One run of "notify mutation observers": the observers still to visit.
/// Returned by [`MutationObservers::begin_notify`].
#[derive(Clone, Debug, Default)]
pub struct NotifyRound {
    remaining: VecDeque<MutationObserverId>,
}

impl NotifyRound {
    /// Observers not yet visited.
    pub fn remaining(&self) -> usize {
        self.remaining.len()
    }
}

/// Tree-mutation failures of the recording wrappers (DOMException names).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum TreeMutationError {
    /// `HierarchyRequestError`.
    HierarchyRequest,
    /// `NotFoundError`.
    NotFound,
    /// Allocation failure.
    OutOfMemory,
}

impl fmt::Display for TreeMutationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::HierarchyRequest => "HierarchyRequestError",
            Self::NotFound => "NotFoundError",
            Self::OutOfMemory => "out of memory",
        })
    }
}

impl std::error::Error for TreeMutationError {}

#[derive(Clone, Debug)]
struct Registration {
    observer: MutationObserverId,
    options: MutationObserverOptions,
    /// `Some(source node)` for a transient registered observer.
    transient_source: Option<NodeId>,
}

#[derive(Debug)]
struct ObserverState {
    id: MutationObserverId,
    queue: VecDeque<MutationRecord>,
    nodes: HashSet<NodeId>,
    dropped: u64,
}

/// The per-agent `MutationObserver` registry. See the [module docs](self).
#[derive(Debug)]
pub struct MutationObservers {
    next_id: u64,
    /// Sorted by id = creation order (the agent's "mutation observers" set).
    observers: Vec<ObserverState>,
    registrations: HashMap<NodeId, Vec<Registration>>,
    microtask_queued: bool,
    microtask_requested: bool,
    max_records_per_observer: usize,
}

impl Default for MutationObservers {
    fn default() -> Self {
        Self::new()
    }
}

/// Description of one mutation for [`MutationObservers::queue_record`].
struct Pending<'a> {
    kind: MutationRecordType,
    target: NodeId,
    name: Option<&'a str>,
    namespace: Option<&'a str>,
    old_value: Option<&'a str>,
    added: &'a [NodeId],
    removed: &'a [NodeId],
    previous_sibling: Option<NodeId>,
    next_sibling: Option<NodeId>,
}

impl MutationObservers {
    pub fn new() -> Self {
        Self {
            next_id: 0,
            observers: Vec::new(),
            registrations: HashMap::new(),
            microtask_queued: false,
            microtask_requested: false,
            max_records_per_observer: DEFAULT_MAX_RECORDS_PER_OBSERVER,
        }
    }

    /// Sets the per-observer queue cap (minimum 1).
    pub fn set_max_records_per_observer(&mut self, max: usize) {
        self.max_records_per_observer = max.max(1);
    }

    /// `new MutationObserver(callback)`: the host keeps the callback keyed by
    /// the returned id.
    pub fn create_observer(&mut self) -> Result<MutationObserverId, MutationObserverError> {
        self.observers
            .try_reserve(1)
            .map_err(|_| MutationObserverError::OutOfMemory)?;
        self.next_id = self.next_id.saturating_add(1);
        let id = MutationObserverId(self.next_id);
        self.observers.push(ObserverState {
            id,
            queue: VecDeque::new(),
            nodes: HashSet::new(),
            dropped: 0,
        });
        Ok(id)
    }

    /// Forgets an observer entirely (its JS object was collected).
    pub fn destroy_observer(&mut self, observer: MutationObserverId) -> bool {
        self.disconnect(observer);
        match self.index_of(observer) {
            Some(i) => {
                self.observers.remove(i);
                true
            }
            None => false,
        }
    }

    pub fn observer_count(&self) -> usize {
        self.observers.len()
    }

    fn index_of(&self, observer: MutationObserverId) -> Option<usize> {
        self.observers.binary_search_by_key(&observer, |o| o.id).ok()
    }

    /// `observer.observe(target, options)` (DOM §4.3.2). Re-observing the
    /// same target replaces the options and drops the transient registrations
    /// that came from the old registration.
    pub fn observe(
        &mut self,
        observer: MutationObserverId,
        target: NodeId,
        init: MutationObserverInit,
    ) -> Result<(), MutationObserverError> {
        let options = init.validate()?;
        let index = self
            .index_of(observer)
            .ok_or(MutationObserverError::UnknownObserver)?;
        // Step 7: an existing registration on target is updated in place.
        let existing = self.registrations.get_mut(&target).and_then(|list| {
            list.iter_mut()
                .find(|r| r.observer == observer && r.transient_source.is_none())
        });
        if let Some(reg) = existing {
            reg.options = options;
            let nodes: Vec<NodeId> = self.observers[index].nodes.iter().copied().collect();
            for node in nodes {
                if let Some(list) = self.registrations.get_mut(&node) {
                    list.retain(|r| !(r.observer == observer && r.transient_source == Some(target)));
                }
            }
            return Ok(());
        }
        // Step 8: append a new registration.
        if !self.registrations.contains_key(&target) {
            self.registrations
                .try_reserve(1)
                .map_err(|_| MutationObserverError::OutOfMemory)?;
        }
        let list = self.registrations.entry(target).or_default();
        list.try_reserve(1)
            .map_err(|_| MutationObserverError::OutOfMemory)?;
        list.push(Registration {
            observer,
            options,
            transient_source: None,
        });
        let state = &mut self.observers[index];
        state
            .nodes
            .try_reserve(1)
            .map_err(|_| MutationObserverError::OutOfMemory)?;
        state.nodes.insert(target);
        Ok(())
    }

    /// `observer.disconnect()`: removes every registration of `observer` and
    /// empties its record queue.
    pub fn disconnect(&mut self, observer: MutationObserverId) {
        let Some(index) = self.index_of(observer) else {
            return;
        };
        let nodes = std::mem::take(&mut self.observers[index].nodes);
        for node in nodes {
            if let Some(list) = self.registrations.get_mut(&node) {
                list.retain(|r| r.observer != observer);
                if list.is_empty() {
                    self.registrations.remove(&node);
                }
            }
        }
        self.observers[index].queue.clear();
    }

    /// `observer.takeRecords()`.
    pub fn take_records(&mut self, observer: MutationObserverId) -> Vec<MutationRecord> {
        match self.index_of(observer) {
            Some(i) => self.observers[i].queue.drain(..).collect(),
            None => Vec::new(),
        }
    }

    /// Number of records queued for `observer`.
    pub fn pending_record_count(&self, observer: MutationObserverId) -> usize {
        self.index_of(observer)
            .map_or(0, |i| self.observers[i].queue.len())
    }

    /// Records dropped for `observer` because its queue was full.
    pub fn dropped_records(&self, observer: MutationObserverId) -> u64 {
        self.index_of(observer)
            .map_or(0, |i| self.observers[i].dropped)
    }

    /// True if any node has a registered observer (fast path for hosts).
    pub fn has_registrations(&self) -> bool {
        !self.registrations.is_empty()
    }

    /// Drops every registration on `node` (call when the node is destroyed so
    /// a reused [`NodeId`] does not inherit stale registrations).
    pub fn forget_node(&mut self, node: NodeId) {
        if let Some(list) = self.registrations.remove(&node) {
            for reg in list {
                if let Some(i) = self.index_of(reg.observer) {
                    self.observers[i].nodes.remove(&node);
                }
            }
        }
    }

    // ----- microtask integration -----

    /// True while a "notify mutation observers" microtask is queued and not
    /// yet run (the agent's *mutation observer microtask queued* flag).
    pub fn has_pending(&self) -> bool {
        self.microtask_queued
    }

    /// Returns `true` exactly once per pending notification window: the host
    /// must then queue one microtask that runs the notification
    /// ([`begin_notify`](Self::begin_notify) /
    /// [`next_delivery`](Self::next_delivery), or
    /// [`drain_notifications`](Self::drain_notifications)).
    pub fn take_microtask_request(&mut self) -> bool {
        std::mem::take(&mut self.microtask_requested)
    }

    /// Convenience: if a notification microtask is requested, queue
    /// `payload()` on `event_loop` and return `true`.
    pub fn schedule_microtask<T>(
        &mut self,
        event_loop: &EventLoop<T>,
        payload: impl FnOnce() -> T,
    ) -> bool {
        if self.take_microtask_request() {
            event_loop.queue_microtask(payload());
            true
        } else {
            false
        }
    }

    /// "Notify mutation observers" (DOM §4.3.4) steps 1-2: clears the
    /// queued flag and snapshots the observers (in creation order). Then
    /// call [`next_delivery`](Self::next_delivery) until it returns `None`,
    /// invoking each observer's callback before asking for the next one, so
    /// records that a callback causes for a later observer are delivered in
    /// this same round, as the standard requires.
    pub fn begin_notify(&mut self) -> NotifyRound {
        self.microtask_queued = false;
        self.microtask_requested = false;
        let mut remaining = VecDeque::new();
        if remaining.try_reserve_exact(self.observers.len()).is_ok() {
            remaining.extend(self.observers.iter().map(|o| o.id));
        }
        NotifyRound { remaining }
    }

    /// Step 4 for the next observer of `round` that has records: takes its
    /// records and removes its transient registered observers. Observers
    /// with no records are skipped (their transients are still removed).
    pub fn next_delivery(&mut self, round: &mut NotifyRound) -> Option<MutationDelivery> {
        while let Some(id) = round.remaining.pop_front() {
            let Some(index) = self.index_of(id) else {
                continue; // destroyed by an earlier callback
            };
            let records: Vec<MutationRecord> = self.observers[index].queue.drain(..).collect();
            self.remove_transients(index);
            if !records.is_empty() {
                return Some(MutationDelivery {
                    observer: id,
                    records,
                });
            }
        }
        None
    }

    /// The whole notification at once: every observer's records, taken
    /// before any callback runs. Records queued by the callbacks then wait
    /// for the next microtask (use [`begin_notify`](Self::begin_notify) for
    /// the exact ordering).
    pub fn drain_notifications(&mut self) -> Vec<MutationDelivery> {
        let mut round = self.begin_notify();
        let mut deliveries = Vec::new();
        while let Some(d) = self.next_delivery(&mut round) {
            if deliveries.try_reserve(1).is_err() {
                break;
            }
            deliveries.push(d);
        }
        deliveries
    }

    fn remove_transients(&mut self, index: usize) {
        let id = self.observers[index].id;
        let nodes: Vec<NodeId> = self.observers[index].nodes.iter().copied().collect();
        for node in nodes {
            let mut now_unobserved = false;
            if let Some(list) = self.registrations.get_mut(&node) {
                let before = list.len();
                list.retain(|r| !(r.observer == id && r.transient_source.is_some()));
                if list.len() != before && !list.iter().any(|r| r.observer == id) {
                    now_unobserved = true;
                }
                if list.is_empty() {
                    self.registrations.remove(&node);
                }
            }
            if now_unobserved {
                self.observers[index].nodes.remove(&node);
            }
        }
    }
    // ----- queueing records -----

    /// Queues a `childList` record for `target`.
    pub fn queue_child_list(
        &mut self,
        doc: &Document,
        target: NodeId,
        added: &[NodeId],
        removed: &[NodeId],
        previous_sibling: Option<NodeId>,
        next_sibling: Option<NodeId>,
    ) {
        if added.is_empty() && removed.is_empty() {
            return;
        }
        self.queue_record(
            doc,
            Pending {
                kind: MutationRecordType::ChildList,
                target,
                name: None,
                namespace: None,
                old_value: None,
                added,
                removed,
                previous_sibling,
                next_sibling,
            },
        );
    }

    /// Queues an `attributes` record (`namespace` is the attribute's
    /// namespace URI, `old_value` its value before the change).
    pub fn queue_attribute(
        &mut self,
        doc: &Document,
        target: NodeId,
        local_name: &str,
        namespace: Option<&str>,
        old_value: Option<&str>,
    ) {
        self.queue_record(
            doc,
            Pending {
                kind: MutationRecordType::Attributes,
                target,
                name: Some(local_name),
                namespace,
                old_value,
                added: &[],
                removed: &[],
                previous_sibling: None,
                next_sibling: None,
            },
        );
    }

    /// Queues a `characterData` record.
    pub fn queue_character_data(&mut self, doc: &Document, target: NodeId, old_value: Option<&str>) {
        self.queue_record(
            doc,
            Pending {
                kind: MutationRecordType::CharacterData,
                target,
                name: None,
                namespace: None,
                old_value,
                added: &[],
                removed: &[],
                previous_sibling: None,
                next_sibling: None,
            },
        );
    }

    /// DOM §4.3.3 "queue a mutation record".
    fn queue_record(&mut self, doc: &Document, m: Pending<'_>) {
        if self.registrations.is_empty() {
            return;
        }
        // (observer, wants old value), in first-interest order.
        let mut interested: Vec<(MutationObserverId, bool)> = Vec::new();
        let mut node = Some(m.target);
        let mut steps = 0usize;
        let cap = doc.node_count().saturating_add(1).min(MAX_ANCESTOR_WALK);
        while let Some(n) = node {
            if let Some(list) = self.registrations.get(&n) {
                for reg in list {
                    let o = &reg.options;
                    if n != m.target && !o.subtree {
                        continue;
                    }
                    let wants_old = match m.kind {
                        MutationRecordType::Attributes => {
                            if !o.attributes {
                                continue;
                            }
                            if let Some(filter) = &o.attribute_filter
                                && (m.namespace.is_some()
                                    || !filter.iter().any(|f| Some(f.as_str()) == m.name))
                            {
                                continue;
                            }
                            o.attribute_old_value
                        }
                        MutationRecordType::CharacterData => {
                            if !o.character_data {
                                continue;
                            }
                            o.character_data_old_value
                        }
                        MutationRecordType::ChildList => {
                            if !o.child_list {
                                continue;
                            }
                            false
                        }
                    };
                    match interested.iter_mut().find(|e| e.0 == reg.observer) {
                        Some(entry) => entry.1 |= wants_old,
                        None => {
                            if interested.try_reserve(1).is_err() {
                                return;
                            }
                            interested.push((reg.observer, wants_old));
                        }
                    }
                }
            }
            steps += 1;
            if steps >= cap {
                break;
            }
            node = doc.parent(n);
        }
        let mut queued_any = false;
        for (observer, wants_old) in interested {
            let Some(index) = self.index_of(observer) else {
                continue;
            };
            let max = self.max_records_per_observer;
            let state = &mut self.observers[index];
            if state.queue.len() >= max || state.queue.try_reserve(1).is_err() {
                state.dropped = state.dropped.saturating_add(1);
                continue;
            }
            let Some(record) = build_record(&m, wants_old) else {
                state.dropped = state.dropped.saturating_add(1);
                continue;
            };
            state.queue.push_back(record);
            queued_any = true;
        }
        if queued_any && !self.microtask_queued {
            self.microtask_queued = true;
            self.microtask_requested = true;
        }
    }

    /// DOM §4.2.3 "remove" step: every `subtree` registration on an inclusive
    /// ancestor of `parent` gets a transient registration on `removed`.
    pub fn add_transient_observers(&mut self, doc: &Document, parent: NodeId, removed: NodeId) {
        if self.registrations.is_empty() {
            return;
        }
        let mut transients: Vec<Registration> = Vec::new();
        let mut node = Some(parent);
        let mut steps = 0usize;
        let cap = doc.node_count().saturating_add(1).min(MAX_ANCESTOR_WALK);
        while let Some(n) = node {
            if let Some(list) = self.registrations.get(&n) {
                for reg in list.iter().filter(|r| r.options.subtree) {
                    if transients.try_reserve(1).is_err() {
                        return;
                    }
                    transients.push(Registration {
                        observer: reg.observer,
                        options: reg.options.clone(),
                        transient_source: Some(reg.transient_source.unwrap_or(n)),
                    });
                }
            }
            steps += 1;
            if steps >= cap {
                break;
            }
            node = doc.parent(n);
        }
        if transients.is_empty() {
            return;
        }
        if !self.registrations.contains_key(&removed) && self.registrations.try_reserve(1).is_err() {
            return;
        }
        for reg in transients {
            if let Some(i) = self.index_of(reg.observer)
                && self.observers[i].nodes.try_reserve(1).is_ok()
            {
                self.observers[i].nodes.insert(removed);
            }
            let list = self.registrations.entry(removed).or_default();
            if list.try_reserve(1).is_ok() {
                list.push(reg);
            }
        }
    }

    // ----- recording tree-mutation wrappers -----
    //
    // Each wrapper exists twice: `name(..)` and `name_hooked(.., hooks)`,
    // where `hooks` are the live objects (ranges, node iterators) the DOM
    // updates during the mutation. The plain form passes `&mut ()`.

    /// `parent.insertBefore(node, child)` (DOM §4.2.3 "pre-insert"): the
    /// validity checks, `childList` records (removal from the old parent,
    /// fragment emptying, insertion) and transient registrations.
    pub fn insert_before(
        &mut self,
        doc: &mut Document,
        parent: NodeId,
        node: NodeId,
        child: Option<NodeId>,
    ) -> Result<(), TreeMutationError> {
        self.insert_before_hooked(doc, parent, node, child, &mut ())
    }

    /// [`insert_before`](Self::insert_before) updating `hooks`.
    pub fn insert_before_hooked(
        &mut self,
        doc: &mut Document,
        parent: NodeId,
        node: NodeId,
        child: Option<NodeId>,
        hooks: &mut dyn TreeHooks,
    ) -> Result<(), TreeMutationError> {
        ensure_validity(doc, parent, node, child, false)?;
        // Step 3 of pre-insert: if child is node, use node's next sibling.
        let mut reference = child;
        if reference == Some(node) {
            reference = doc.next_sibling(node);
        }
        self.insert_inner(doc, parent, node, reference, false, hooks)?;
        Ok(())
    }

    /// `parent.appendChild(node)`.
    pub fn append_child(
        &mut self,
        doc: &mut Document,
        parent: NodeId,
        node: NodeId,
    ) -> Result<(), TreeMutationError> {
        self.insert_before(doc, parent, node, None)
    }

    /// [`append_child`](Self::append_child) updating `hooks`.
    pub fn append_child_hooked(
        &mut self,
        doc: &mut Document,
        parent: NodeId,
        node: NodeId,
        hooks: &mut dyn TreeHooks,
    ) -> Result<(), TreeMutationError> {
        self.insert_before_hooked(doc, parent, node, None, hooks)
    }

    /// `parent.removeChild(child)`.
    pub fn remove_child(
        &mut self,
        doc: &mut Document,
        parent: NodeId,
        child: NodeId,
    ) -> Result<(), TreeMutationError> {
        self.remove_child_hooked(doc, parent, child, &mut ())
    }

    /// [`remove_child`](Self::remove_child) updating `hooks`.
    pub fn remove_child_hooked(
        &mut self,
        doc: &mut Document,
        parent: NodeId,
        child: NodeId,
        hooks: &mut dyn TreeHooks,
    ) -> Result<(), TreeMutationError> {
        if doc.parent(child) != Some(parent) {
            return Err(TreeMutationError::NotFound);
        }
        self.remove_inner(doc, parent, child, false, hooks);
        Ok(())
    }

    /// `parent.replaceChild(node, child)` (DOM §4.2.3 "replace").
    pub fn replace_child(
        &mut self,
        doc: &mut Document,
        parent: NodeId,
        node: NodeId,
        child: NodeId,
    ) -> Result<(), TreeMutationError> {
        self.replace_child_hooked(doc, parent, node, child, &mut ())
    }

    /// [`replace_child`](Self::replace_child) updating `hooks`.
    pub fn replace_child_hooked(
        &mut self,
        doc: &mut Document,
        parent: NodeId,
        node: NodeId,
        child: NodeId,
        hooks: &mut dyn TreeHooks,
    ) -> Result<(), TreeMutationError> {
        ensure_validity(doc, parent, node, Some(child), true)?;
        let mut reference = doc.next_sibling(child);
        if reference == Some(node) {
            reference = doc.next_sibling(node);
        }
        let previous_sibling = doc.prev_sibling(child);
        let mut removed: Vec<NodeId> = Vec::new();
        if doc.parent(child).is_some() {
            removed
                .try_reserve(1)
                .map_err(|_| TreeMutationError::OutOfMemory)?;
            removed.push(child);
            self.remove_inner(doc, parent, child, true, hooks);
        }
        let nodes = self.insert_inner(doc, parent, node, reference, true, hooks)?;
        self.queue_child_list(doc, parent, &nodes, &removed, previous_sibling, reference);
        Ok(())
    }

    /// DOM "replace all" (the `textContent` / `innerHTML` setters): removes
    /// every child of `parent`, inserts `node` (a fragment's children when it
    /// is a fragment) and queues a single `childList` record.
    pub fn replace_all(
        &mut self,
        doc: &mut Document,
        parent: NodeId,
        node: Option<NodeId>,
    ) -> Result<(), TreeMutationError> {
        self.replace_all_hooked(doc, parent, node, &mut ())
    }

    /// [`replace_all`](Self::replace_all) updating `hooks`.
    pub fn replace_all_hooked(
        &mut self,
        doc: &mut Document,
        parent: NodeId,
        node: Option<NodeId>,
        hooks: &mut dyn TreeHooks,
    ) -> Result<(), TreeMutationError> {
        if let Some(n) = node
            && (is_inclusive_ancestor(doc, n, parent)
                || !matches!(
                    doc.kind(parent),
                    NodeKind::Document | NodeKind::DocumentFragment | NodeKind::Element
                ))
        {
            return Err(TreeMutationError::HierarchyRequest);
        }
        let removed = collect_children(doc, parent)?;
        let added = match node {
            Some(n) if doc.kind(n) == NodeKind::DocumentFragment => collect_children(doc, n)?,
            Some(n) => {
                let mut v = Vec::new();
                v.try_reserve(1).map_err(|_| TreeMutationError::OutOfMemory)?;
                v.push(n);
                v
            }
            None => Vec::new(),
        };
        for &c in &removed {
            self.remove_inner(doc, parent, c, true, hooks);
        }
        if let Some(n) = node {
            self.insert_inner(doc, parent, n, None, true, hooks)?;
        }
        self.queue_child_list(doc, parent, &added, &removed, None, None);
        Ok(())
    }

    /// DOM §4.2.3 "insert" `node` into `parent` before `reference`. Returns
    /// the inserted nodes. With `suppress`, the record for `parent` is left
    /// to the caller (the fragment's own record and the removal from an old
    /// parent are always queued, as in the standard).
    fn insert_inner(
        &mut self,
        doc: &mut Document,
        parent: NodeId,
        node: NodeId,
        reference: Option<NodeId>,
        suppress: bool,
        hooks: &mut dyn TreeHooks,
    ) -> Result<Vec<NodeId>, TreeMutationError> {
        let nodes = if doc.kind(node) == NodeKind::DocumentFragment {
            let nodes = collect_children(doc, node)?;
            if nodes.is_empty() {
                return Ok(nodes);
            }
            for &c in &nodes {
                self.remove_inner(doc, node, c, true, hooks);
            }
            self.queue_child_list(doc, node, &[], &nodes, None, None);
            nodes
        } else {
            let mut nodes = Vec::new();
            nodes
                .try_reserve(1)
                .map_err(|_| TreeMutationError::OutOfMemory)?;
            nodes.push(node);
            // "Adopt": remove from the old parent (never suppressed).
            if let Some(old_parent) = doc.parent(node) {
                self.remove_inner(doc, old_parent, node, false, hooks);
            }
            nodes
        };
        let previous_sibling = match reference {
            Some(r) => doc.prev_sibling(r),
            None => doc.last_child(parent),
        };
        if hooks.wants_tree_updates() {
            let index = match reference {
                Some(r) => crate::range::node_index(doc, r),
                None => crate::range::node_length(doc, parent),
            };
            hooks.before_insert(doc, parent, index, u32::try_from(nodes.len()).unwrap_or(u32::MAX));
        }
        for &c in &nodes {
            doc.insert_before(parent, c, reference);
        }
        if !suppress {
            self.queue_child_list(doc, parent, &nodes, &[], previous_sibling, reference);
        }
        Ok(nodes)
    }

    /// DOM §4.2.3 "remove" `child` from `parent`.
    fn remove_inner(
        &mut self,
        doc: &mut Document,
        parent: NodeId,
        child: NodeId,
        suppress: bool,
        hooks: &mut dyn TreeHooks,
    ) {
        if hooks.wants_tree_updates() {
            let index = crate::range::node_index(doc, child);
            hooks.before_remove(doc, parent, index, child);
        }
        if !suppress {
            let prev = doc.prev_sibling(child);
            let next = doc.next_sibling(child);
            self.queue_child_list(doc, parent, &[], &[child], prev, next);
        }
        self.add_transient_observers(doc, parent, child);
        doc.detach(child);
    }

    /// `element.setAttribute(name, value)` for a null-namespace attribute,
    /// queueing an `attributes` record with the old value.
    pub fn set_attribute(&mut self, doc: &mut Document, element: NodeId, name: Atom, value: &str) {
        if doc.kind(element) != NodeKind::Element {
            return;
        }
        if self.has_registrations() {
            let old = doc.attribute(element, name).map(str::to_owned);
            let local = doc.atom_str(name).to_owned();
            self.queue_attribute(doc, element, &local, None, old.as_deref());
        }
        doc.set_attribute(element, name, value);
    }

    /// `element.removeAttribute(name)`; queues a record only if the attribute
    /// existed. Returns whether it existed.
    pub fn remove_attribute(&mut self, doc: &mut Document, element: NodeId, name: Atom) -> bool {
        if !doc.has_attribute(element, name) {
            return false;
        }
        if self.has_registrations() {
            let old = doc.attribute(element, name).map(str::to_owned);
            let local = doc.atom_str(name).to_owned();
            self.queue_attribute(doc, element, &local, None, old.as_deref());
        }
        doc.remove_attribute(element, name)
    }

    /// Replaces the whole data of a text or comment node (the `data` /
    /// `nodeValue` / `textContent` setters on character data), queueing a
    /// `characterData` record.
    pub fn set_character_data(&mut self, doc: &mut Document, node: NodeId, data: &str) -> bool {
        let len = crate::range::node_length(doc, node);
        self.replace_data(doc, node, 0, len, data).is_ok()
    }

    /// DOM §4.10 "replace data": replaces `count` UTF-16 code units at
    /// `offset` of a Text or Comment node with `data` (the primitive behind
    /// `appendData`, `insertData`, `deleteData`, `replaceData`).
    pub fn replace_data(
        &mut self,
        doc: &mut Document,
        node: NodeId,
        offset: u32,
        count: u32,
        data: &str,
    ) -> Result<(), CharacterDataError> {
        self.replace_data_hooked(doc, node, offset, count, data, &mut ())
    }

    /// [`replace_data`](Self::replace_data) updating `hooks`.
    pub fn replace_data_hooked(
        &mut self,
        doc: &mut Document,
        node: NodeId,
        offset: u32,
        count: u32,
        data: &str,
        hooks: &mut dyn TreeHooks,
    ) -> Result<(), CharacterDataError> {
        let kind = doc.kind(node);
        let old = match kind {
            NodeKind::Text => doc.text(node),
            NodeKind::Comment => doc.comment(node),
            // Processing-instruction data cannot change in feather-dom.
            _ => return Err(CharacterDataError::NotCharacterData),
        }
        .unwrap_or("");
        let length = crate::range::utf16_len(old);
        let offset_units = offset as usize;
        if offset_units > length {
            return Err(CharacterDataError::IndexSize);
        }
        let count = count.min(u32::try_from(length - offset_units).unwrap_or(u32::MAX));
        let start = crate::range::utf16_to_byte(old, offset_units);
        let end = crate::range::utf16_to_byte(old, offset_units + count as usize).max(start);
        let mut new_data = String::new();
        new_data
            .try_reserve((old.len() - (end - start)).saturating_add(data.len()))
            .map_err(|_| CharacterDataError::OutOfMemory)?;
        new_data.push_str(&old[..start]);
        new_data.push_str(data);
        new_data.push_str(&old[end..]);
        if self.has_registrations() {
            let old = old.to_owned();
            self.queue_character_data(doc, node, Some(&old));
        }
        match kind {
            NodeKind::Text => doc.set_text(node, &new_data),
            _ => doc.set_comment(node, &new_data),
        };
        if hooks.wants_tree_updates() {
            let added = u32::try_from(crate::range::utf16_len(data)).unwrap_or(u32::MAX);
            hooks.replaced_data(doc, node, offset, count, added);
        }
        Ok(())
    }

    /// `text.splitText(offset)` (DOM §4.11 "split a Text node"): returns the
    /// new Text node holding the data after `offset`, inserted after `node`
    /// when `node` has a parent.
    pub fn split_text(
        &mut self,
        doc: &mut Document,
        node: NodeId,
        offset: u32,
        hooks: &mut dyn TreeHooks,
    ) -> Result<NodeId, CharacterDataError> {
        if doc.kind(node) != NodeKind::Text {
            return Err(CharacterDataError::NotCharacterData);
        }
        let data = doc.text(node).unwrap_or("");
        let length = crate::range::utf16_len(data);
        if offset as usize > length {
            return Err(CharacterDataError::IndexSize);
        }
        let tail = crate::range::substring_utf16(data, offset as usize, usize::MAX);
        let mut new_data = String::new();
        new_data
            .try_reserve_exact(tail.len())
            .map_err(|_| CharacterDataError::OutOfMemory)?;
        new_data.push_str(tail);
        let new_node = doc.create_text(&new_data);
        if let Some(parent) = doc.parent(node) {
            let reference = doc.next_sibling(node);
            self.insert_inner(doc, parent, new_node, reference, false, hooks)
                .map_err(|_| CharacterDataError::OutOfMemory)?;
            if hooks.wants_tree_updates() {
                let index = crate::range::node_index(doc, node);
                hooks.split_text(doc, node, offset, new_node, parent, index);
            }
        }
        let count = u32::try_from(length).unwrap_or(u32::MAX).saturating_sub(offset);
        self.replace_data_hooked(doc, node, offset, count, "", hooks)?;
        Ok(new_node)
    }
}

/// `Text` / `Comment` data operation failures.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum CharacterDataError {
    /// `IndexSizeError`: the offset is beyond the data's length.
    IndexSize,
    /// The node is not a Text or Comment node.
    NotCharacterData,
    /// Allocation failure.
    OutOfMemory,
}

impl fmt::Display for CharacterDataError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::IndexSize => "IndexSizeError",
            Self::NotCharacterData => "not a Text or Comment node",
            Self::OutOfMemory => "out of memory",
        })
    }
}

impl std::error::Error for CharacterDataError {}

/// The live objects a tree mutation must update (DOM §4.2.3 "insert" and
/// "remove", §4.10 "replace data", §4.11 "split a Text node"): live ranges
/// ([`crate::range::LiveRanges`]) and node iterators
/// ([`crate::traversal::NodeIterators`]). Combine several with a tuple.
///
/// Every method runs at the point the standard names, so the tree a hook
/// sees is the tree before the removal / insertion, and after the data
/// change.
pub trait TreeHooks {
    /// `false` lets the wrappers skip computing child indices (an O(siblings)
    /// walk) when no hook would use them.
    fn wants_tree_updates(&self) -> bool {
        true
    }

    /// `node`, the child of `parent` at `index`, is about to be removed.
    fn before_remove(&mut self, _doc: &Document, _parent: NodeId, _index: u32, _node: NodeId) {}

    /// `count` nodes are about to be inserted into `parent` before the
    /// child at `index` (`index` = child count when appending).
    fn before_insert(&mut self, _doc: &Document, _parent: NodeId, _index: u32, _count: u32) {}

    /// `count` code units at `offset` of `node` were replaced by `added`
    /// code units.
    fn replaced_data(&mut self, _doc: &Document, _node: NodeId, _offset: u32, _count: u32, _added: u32) {}

    /// `node` was split at `offset`; `new_node` was inserted after it in
    /// `parent`, where `node` is at `index`. Runs before the data after
    /// `offset` is deleted from `node`.
    fn split_text(
        &mut self,
        _doc: &Document,
        _node: NodeId,
        _offset: u32,
        _new_node: NodeId,
        _parent: NodeId,
        _index: u32,
    ) {
    }
}

/// No live objects.
impl TreeHooks for () {
    fn wants_tree_updates(&self) -> bool {
        false
    }
}

impl<A: TreeHooks, B: TreeHooks> TreeHooks for (A, B) {
    fn wants_tree_updates(&self) -> bool {
        self.0.wants_tree_updates() || self.1.wants_tree_updates()
    }

    fn before_remove(&mut self, doc: &Document, parent: NodeId, index: u32, node: NodeId) {
        self.0.before_remove(doc, parent, index, node);
        self.1.before_remove(doc, parent, index, node);
    }

    fn before_insert(&mut self, doc: &Document, parent: NodeId, index: u32, count: u32) {
        self.0.before_insert(doc, parent, index, count);
        self.1.before_insert(doc, parent, index, count);
    }

    fn replaced_data(&mut self, doc: &Document, node: NodeId, offset: u32, count: u32, added: u32) {
        self.0.replaced_data(doc, node, offset, count, added);
        self.1.replaced_data(doc, node, offset, count, added);
    }

    fn split_text(
        &mut self,
        doc: &Document,
        node: NodeId,
        offset: u32,
        new_node: NodeId,
        parent: NodeId,
        index: u32,
    ) {
        self.0.split_text(doc, node, offset, new_node, parent, index);
        self.1.split_text(doc, node, offset, new_node, parent, index);
    }
}

impl<T: TreeHooks + ?Sized> TreeHooks for &mut T {
    fn wants_tree_updates(&self) -> bool {
        (**self).wants_tree_updates()
    }

    fn before_remove(&mut self, doc: &Document, parent: NodeId, index: u32, node: NodeId) {
        (**self).before_remove(doc, parent, index, node);
    }

    fn before_insert(&mut self, doc: &Document, parent: NodeId, index: u32, count: u32) {
        (**self).before_insert(doc, parent, index, count);
    }

    fn replaced_data(&mut self, doc: &Document, node: NodeId, offset: u32, count: u32, added: u32) {
        (**self).replaced_data(doc, node, offset, count, added);
    }

    fn split_text(
        &mut self,
        doc: &Document,
        node: NodeId,
        offset: u32,
        new_node: NodeId,
        parent: NodeId,
        index: u32,
    ) {
        (**self).split_text(doc, node, offset, new_node, parent, index);
    }
}

fn collect_children(doc: &Document, parent: NodeId) -> Result<Vec<NodeId>, TreeMutationError> {
    let mut out = Vec::new();
    for c in doc.children(parent) {
        out.try_reserve(1)
            .map_err(|_| TreeMutationError::OutOfMemory)?;
        out.push(c);
    }
    Ok(out)
}
/// Builds a record, returning `None` on allocation failure.
fn build_record(m: &Pending<'_>, wants_old: bool) -> Option<MutationRecord> {
    let copy_nodes = |nodes: &[NodeId]| -> Option<Vec<NodeId>> {
        let mut v = Vec::new();
        v.try_reserve_exact(nodes.len()).ok()?;
        v.extend_from_slice(nodes);
        Some(v)
    };
    let copy_str = |s: Option<&str>| -> Option<Option<String>> {
        match s {
            None => Some(None),
            Some(s) => {
                let mut owned = String::new();
                owned.try_reserve_exact(s.len()).ok()?;
                owned.push_str(s);
                Some(Some(owned))
            }
        }
    };
    Some(MutationRecord {
        kind: m.kind,
        target: m.target,
        added_nodes: copy_nodes(m.added)?,
        removed_nodes: copy_nodes(m.removed)?,
        previous_sibling: m.previous_sibling,
        next_sibling: m.next_sibling,
        attribute_name: copy_str(m.name)?,
        attribute_namespace: copy_str(m.namespace)?,
        old_value: if wants_old { copy_str(m.old_value)? } else { None },
    })
}

/// True if `a` is an inclusive ancestor of `b` (capped walk).
pub(crate) fn is_inclusive_ancestor(doc: &Document, a: NodeId, b: NodeId) -> bool {
    let cap = doc.node_count().saturating_add(1).min(MAX_ANCESTOR_WALK);
    let mut node = Some(b);
    let mut steps = 0usize;
    while let Some(n) = node {
        if n == a {
            return true;
        }
        steps += 1;
        if steps >= cap {
            return false;
        }
        node = doc.parent(n);
    }
    false
}

/// DOM §4.2.3 "ensure pre-insert validity" of inserting `node` into
/// `parent` before `child`.
pub fn ensure_pre_insert_validity(
    doc: &Document,
    parent: NodeId,
    node: NodeId,
    child: Option<NodeId>,
) -> Result<(), TreeMutationError> {
    ensure_validity(doc, parent, node, child, false)
}

/// True if `node` is a host-including inclusive ancestor of `parent`, as
/// far as `feather-dom` can tell: an inclusive ancestor, or the template
/// whose contents fragment is `parent`'s root. (A template further up a
/// chain of nested template contents is not found: the document keeps no
/// fragment-to-host link.)
fn is_host_including_inclusive_ancestor(doc: &Document, node: NodeId, parent: NodeId) -> bool {
    if is_inclusive_ancestor(doc, node, parent) {
        return true;
    }
    let root = crate::range::root_of(doc, parent);
    doc.kind(root) == NodeKind::DocumentFragment && doc.template_contents(node) == Some(root)
}

/// The shared checks of "ensure pre-insert validity" (`replacing = false`,
/// `child` is the reference child) and "replace" steps 1-6
/// (`replacing = true`, `child` is the child being replaced).
fn ensure_validity(
    doc: &Document,
    parent: NodeId,
    node: NodeId,
    child: Option<NodeId>,
    replacing: bool,
) -> Result<(), TreeMutationError> {
    let parent_kind = doc.kind(parent);
    // Step 1.
    if !matches!(
        parent_kind,
        NodeKind::Document | NodeKind::DocumentFragment | NodeKind::Element
    ) {
        return Err(TreeMutationError::HierarchyRequest);
    }
    // Step 2.
    if is_host_including_inclusive_ancestor(doc, node, parent) {
        return Err(TreeMutationError::HierarchyRequest);
    }
    // Step 3.
    if let Some(c) = child
        && doc.parent(c) != Some(parent)
    {
        return Err(TreeMutationError::NotFound);
    }
    // Steps 4-5.
    let node_kind = doc.kind(node);
    match node_kind {
        NodeKind::Document => return Err(TreeMutationError::HierarchyRequest),
        NodeKind::Text if parent_kind == NodeKind::Document => {
            return Err(TreeMutationError::HierarchyRequest);
        }
        NodeKind::Doctype if parent_kind != NodeKind::Document => {
            return Err(TreeMutationError::HierarchyRequest);
        }
        _ => {}
    }
    if parent_kind != NodeKind::Document {
        return Ok(());
    }
    // Step 6. When replacing, `child` itself does not count.
    let other = |c: NodeId| !(replacing && Some(c) == child);
    let cap = doc.node_count().saturating_add(1);
    let has_element_child = doc
        .children(parent)
        .take(cap)
        .any(|c| doc.kind(c) == NodeKind::Element && other(c));
    let has_doctype_child = doc
        .children(parent)
        .take(cap)
        .any(|c| doc.kind(c) == NodeKind::Doctype && other(c));
    let child_is_doctype = !replacing && child.is_some_and(|c| doc.kind(c) == NodeKind::Doctype);
    let doctype_following_child = child.is_some_and(|c| {
        let mut n = doc.next_sibling(c);
        for _ in 0..cap {
            let Some(s) = n else {
                break;
            };
            if doc.kind(s) == NodeKind::Doctype {
                return true;
            }
            n = doc.next_sibling(s);
        }
        false
    });
    let element_preceding_child = child.is_some_and(|c| {
        let mut n = doc.prev_sibling(c);
        for _ in 0..cap {
            let Some(s) = n else {
                break;
            };
            if doc.kind(s) == NodeKind::Element {
                return true;
            }
            n = doc.prev_sibling(s);
        }
        false
    });
    let bad = match node_kind {
        NodeKind::DocumentFragment => {
            let mut elements = 0usize;
            let mut has_text = false;
            for c in doc.children(node).take(cap) {
                match doc.kind(c) {
                    NodeKind::Element => elements += 1,
                    NodeKind::Text => has_text = true,
                    _ => {}
                }
            }
            elements > 1
                || has_text
                || (elements == 1
                    && (has_element_child || child_is_doctype || doctype_following_child))
        }
        NodeKind::Element => has_element_child || child_is_doctype || doctype_following_child,
        NodeKind::Doctype => {
            has_doctype_child
                || element_preceding_child
                || (!replacing && child.is_none() && has_element_child)
        }
        _ => false,
    };
    if bad {
        return Err(TreeMutationError::HierarchyRequest);
    }
    Ok(())
}
/// Namespace URI of an attribute namespace, for record construction.
pub fn attr_namespace_uri(ns: AttrNamespace) -> Option<&'static str> {
    ns.uri()
}

#[cfg(test)]
mod tests {
    use super::*;
    use feather_dom::{Namespace, atom};

    fn tree() -> (Document, NodeId, NodeId, NodeId) {
        let mut doc = Document::new();
        let html = doc.create_element(Namespace::Html, atom::HTML);
        let body = doc.create_element(Namespace::Html, atom::BODY);
        let div = doc.create_element(Namespace::Html, atom::DIV);
        doc.append_child(doc.root(), html);
        doc.append_child(html, body);
        doc.append_child(body, div);
        (doc, html, body, div)
    }

    fn init_child_list(subtree: bool) -> MutationObserverInit {
        MutationObserverInit {
            child_list: true,
            subtree,
            ..Default::default()
        }
    }

    #[test]
    fn init_validation_and_defaulting() {
        assert_eq!(
            MutationObserverInit::default().validate(),
            Err(MutationObserverError::NothingToObserve)
        );
        let o = MutationObserverInit {
            attribute_old_value: Some(true),
            ..Default::default()
        }
        .validate();
        assert!(o.as_ref().is_ok_and(|o| o.attributes && o.attribute_old_value));
        let o = MutationObserverInit {
            attribute_filter: Some(vec!["id".into()]),
            ..Default::default()
        }
        .validate();
        assert!(o.is_ok_and(|o| o.attributes));
        let o = MutationObserverInit {
            character_data_old_value: Some(false),
            ..Default::default()
        }
        .validate();
        assert!(o.is_ok_and(|o| o.character_data && !o.character_data_old_value));
        assert_eq!(
            MutationObserverInit {
                attributes: Some(false),
                attribute_old_value: Some(true),
                child_list: true,
                ..Default::default()
            }
            .validate(),
            Err(MutationObserverError::AttributeOldValueWithoutAttributes)
        );
        assert_eq!(
            MutationObserverInit {
                attributes: Some(false),
                attribute_filter: Some(vec![]),
                child_list: true,
                ..Default::default()
            }
            .validate(),
            Err(MutationObserverError::AttributeFilterWithoutAttributes)
        );
        assert_eq!(
            MutationObserverInit {
                character_data: Some(false),
                character_data_old_value: Some(true),
                child_list: true,
                ..Default::default()
            }
            .validate(),
            Err(MutationObserverError::CharacterDataOldValueWithoutCharacterData)
        );
    }

    #[test]
    fn child_list_subtree_and_non_subtree() {
        let (mut doc, _html, body, div) = tree();
        let mut mo = MutationObservers::new();
        let a = mo.create_observer().unwrap_or(MutationObserverId(0));
        let b = mo.create_observer().unwrap_or(MutationObserverId(0));
        assert!(mo.observe(a, body, init_child_list(true)).is_ok());
        assert!(mo.observe(b, body, init_child_list(false)).is_ok());
        let span = doc.create_element(Namespace::Html, atom::SPAN);
        assert!(mo.append_child(&mut doc, div, span).is_ok());
        assert!(mo.has_pending());
        assert!(mo.take_microtask_request());
        assert!(!mo.take_microtask_request());
        let deliveries = mo.drain_notifications();
        assert!(!mo.has_pending());
        assert_eq!(deliveries.len(), 1);
        assert_eq!(deliveries[0].observer, a);
        let r = &deliveries[0].records[0];
        assert_eq!(r.kind, MutationRecordType::ChildList);
        assert_eq!(r.target, div);
        assert_eq!(r.added_nodes, vec![span]);
        assert_eq!(r.previous_sibling, None);
        // Direct child of body: both observers see it.
        let p = doc.create_element(Namespace::Html, atom::P);
        assert!(mo.insert_before(&mut doc, body, p, Some(div)).is_ok());
        let deliveries = mo.drain_notifications();
        assert_eq!(deliveries.len(), 2);
        assert_eq!(deliveries[0].observer, a);
        assert_eq!(deliveries[1].observer, b);
        assert_eq!(deliveries[1].records[0].next_sibling, Some(div));
    }

    #[test]
    fn move_records_removal_then_insertion() {
        let (mut doc, _html, body, div) = tree();
        let mut mo = MutationObservers::new();
        let a = mo.create_observer().unwrap_or(MutationObserverId(0));
        assert!(mo.observe(a, body, init_child_list(true)).is_ok());
        let span = doc.create_element(Namespace::Html, atom::SPAN);
        doc.append_child(div, span);
        assert!(mo.append_child(&mut doc, body, span).is_ok());
        let recs = mo.take_records(a);
        assert_eq!(recs.len(), 2);
        assert_eq!(recs[0].target, div);
        assert_eq!(recs[0].removed_nodes, vec![span]);
        assert_eq!(recs[1].target, body);
        assert_eq!(recs[1].added_nodes, vec![span]);
        assert_eq!(recs[1].previous_sibling, Some(div));
        // takeRecords emptied the queue; notification has nothing to deliver.
        assert!(mo.drain_notifications().is_empty());
    }

    #[test]
    fn attribute_filter_and_old_value() {
        let (mut doc, _html, body, div) = tree();
        let mut mo = MutationObservers::new();
        let a = mo.create_observer().unwrap_or(MutationObserverId(0));
        let init = MutationObserverInit {
            subtree: true,
            attribute_old_value: Some(true),
            attribute_filter: Some(vec!["class".into()]),
            ..Default::default()
        };
        assert!(mo.observe(a, body, init).is_ok());
        mo.set_attribute(&mut doc, div, atom::ID, "x");
        mo.set_attribute(&mut doc, div, atom::CLASS, "one");
        mo.set_attribute(&mut doc, div, atom::CLASS, "two");
        let recs = mo.take_records(a);
        assert_eq!(recs.len(), 2);
        assert_eq!(recs[0].attribute_name.as_deref(), Some("class"));
        assert_eq!(recs[0].old_value, None);
        assert_eq!(recs[1].old_value.as_deref(), Some("one"));
        // Namespaced attribute never matches a filter.
        mo.queue_attribute(&doc, div, "class", Some("http://www.w3.org/1999/xlink"), None);
        assert_eq!(mo.pending_record_count(a), 0);
        assert!(mo.remove_attribute(&mut doc, div, atom::CLASS));
        assert!(!mo.remove_attribute(&mut doc, div, atom::CLASS));
        let recs = mo.take_records(a);
        assert_eq!(recs.len(), 1);
        assert_eq!(recs[0].old_value.as_deref(), Some("two"));
    }

    #[test]
    fn character_data_old_value_mapping() {
        let (mut doc, _html, body, div) = tree();
        let text = doc.create_text("old");
        doc.append_child(div, text);
        let mut mo = MutationObservers::new();
        let a = mo.create_observer().unwrap_or(MutationObserverId(0));
        // Two registrations of the same observer: one wants the old value.
        let no_old = MutationObserverInit {
            character_data: Some(true),
            subtree: true,
            ..Default::default()
        };
        let with_old = MutationObserverInit {
            character_data_old_value: Some(true),
            subtree: true,
            ..Default::default()
        };
        assert!(mo.observe(a, body, no_old).is_ok());
        assert!(mo.observe(a, div, with_old).is_ok());
        assert!(mo.set_character_data(&mut doc, text, "new"));
        let recs = mo.take_records(a);
        assert_eq!(recs.len(), 1, "one record per observer");
        assert_eq!(recs[0].old_value.as_deref(), Some("old"));
        assert_eq!(doc.text(text), Some("new"));
    }

    #[test]
    fn reobserve_replaces_options_and_disconnect() {
        let (mut doc, _html, body, div) = tree();
        let mut mo = MutationObservers::new();
        let a = mo.create_observer().unwrap_or(MutationObserverId(0));
        assert!(mo.observe(a, body, init_child_list(true)).is_ok());
        assert!(mo.observe(a, body, init_child_list(false)).is_ok());
        let span = doc.create_element(Namespace::Html, atom::SPAN);
        assert!(mo.append_child(&mut doc, div, span).is_ok());
        assert_eq!(mo.pending_record_count(a), 0, "subtree was replaced by false");
        assert!(mo.append_child(&mut doc, body, span).is_ok());
        assert_eq!(mo.pending_record_count(a), 1);
        mo.disconnect(a);
        assert_eq!(mo.pending_record_count(a), 0);
        assert!(!mo.has_registrations());
        assert!(mo.remove_child(&mut doc, body, span).is_ok());
        assert_eq!(mo.pending_record_count(a), 0);
    }

    #[test]
    fn transient_observer_sees_removed_subtree_until_delivery() {
        let (mut doc, _html, body, div) = tree();
        let inner = doc.create_element(Namespace::Html, atom::SPAN);
        doc.append_child(div, inner);
        let mut mo = MutationObservers::new();
        let a = mo.create_observer().unwrap_or(MutationObserverId(0));
        assert!(mo.observe(a, body, init_child_list(true)).is_ok());
        assert!(mo.remove_child(&mut doc, body, div).is_ok());
        // div is detached but a transient registration still observes it.
        let p = doc.create_element(Namespace::Html, atom::P);
        assert!(mo.append_child(&mut doc, inner, p).is_ok());
        assert_eq!(mo.pending_record_count(a), 2);
        let d = mo.drain_notifications();
        assert_eq!(d[0].records.len(), 2);
        // After delivery the transient registration is gone.
        let q = doc.create_element(Namespace::Html, atom::P);
        assert!(mo.append_child(&mut doc, inner, q).is_ok());
        assert_eq!(mo.pending_record_count(a), 0);
    }

    #[test]
    fn fragment_insertion_and_replace_all() {
        let (mut doc, _html, body, div) = tree();
        let mut mo = MutationObservers::new();
        let a = mo.create_observer().unwrap_or(MutationObserverId(0));
        assert!(mo.observe(a, div, init_child_list(false)).is_ok());
        let frag = doc.create_fragment();
        let x = doc.create_text("x");
        let y = doc.create_text("y");
        doc.append_child(frag, x);
        doc.append_child(frag, y);
        assert!(mo.append_child(&mut doc, div, frag).is_ok());
        let recs = mo.take_records(a);
        assert_eq!(recs.len(), 1);
        assert_eq!(recs[0].added_nodes, vec![x, y]);
        assert_eq!(doc.first_child(frag), None);
        let z = doc.create_text("z");
        assert!(mo.replace_all(&mut doc, div, Some(z)).is_ok());
        let recs = mo.take_records(a);
        assert_eq!(recs.len(), 1);
        assert_eq!(recs[0].added_nodes, vec![z]);
        assert_eq!(recs[0].removed_nodes, vec![x, y]);
        let _ = body;
    }

    #[test]
    fn hierarchy_checks() {
        let (mut doc, html, body, div) = tree();
        let mut mo = MutationObservers::new();
        assert_eq!(
            mo.append_child(&mut doc, div, body),
            Err(TreeMutationError::HierarchyRequest)
        );
        let root = doc.root();
        let el = doc.create_element(Namespace::Html, atom::DIV);
        assert_eq!(
            mo.append_child(&mut doc, root, el),
            Err(TreeMutationError::HierarchyRequest)
        );
        let t = doc.create_text("t");
        assert_eq!(
            mo.append_child(&mut doc, root, t),
            Err(TreeMutationError::HierarchyRequest)
        );
        assert_eq!(
            mo.insert_before(&mut doc, body, t, Some(html)),
            Err(TreeMutationError::NotFound)
        );
        let dt = doc.create_doctype("html", "", "");
        assert_eq!(
            mo.append_child(&mut doc, root, dt),
            Err(TreeMutationError::HierarchyRequest)
        );
        assert!(mo.insert_before(&mut doc, root, dt, Some(html)).is_ok());
        assert_eq!(
            mo.append_child(&mut doc, div, dt),
            Err(TreeMutationError::HierarchyRequest)
        );
    }

    #[test]
    fn queue_cap_drops_and_counts() {
        let (mut doc, _html, _body, div) = tree();
        let mut mo = MutationObservers::new();
        mo.set_max_records_per_observer(3);
        let a = mo.create_observer().unwrap_or(MutationObserverId(0));
        let init = MutationObserverInit {
            attributes: Some(true),
            ..Default::default()
        };
        assert!(mo.observe(a, div, init).is_ok());
        for i in 0..10 {
            mo.set_attribute(&mut doc, div, atom::ID, &i.to_string());
        }
        assert_eq!(mo.pending_record_count(a), 3);
        assert_eq!(mo.dropped_records(a), 7);
    }

    #[test]
    fn schedule_microtask_on_event_loop() {
        let (mut doc, _html, body, _div) = tree();
        let mut mo = MutationObservers::new();
        let a = mo.create_observer().unwrap_or(MutationObserverId(0));
        assert!(mo.observe(a, body, init_child_list(false)).is_ok());
        let el: EventLoop<&'static str> = EventLoop::new();
        let s1 = doc.create_element(Namespace::Html, atom::SPAN);
        let s2 = doc.create_element(Namespace::Html, atom::SPAN);
        assert!(mo.append_child(&mut doc, body, s1).is_ok());
        assert!(mo.schedule_microtask(&el, || "notify"));
        assert!(mo.append_child(&mut doc, body, s2).is_ok());
        assert!(!mo.schedule_microtask(&el, || "notify"), "only one microtask per window");
        assert_eq!(el.pending_microtask_count(), 1);
        let d = mo.drain_notifications();
        assert_eq!(d[0].records.len(), 2);
    }

    #[test]
    fn destroy_observer_and_forget_node() {
        let (_doc, _html, body, div) = tree();
        let mut mo = MutationObservers::new();
        let a = mo.create_observer().unwrap_or(MutationObserverId(0));
        assert!(mo.observe(a, body, init_child_list(false)).is_ok());
        assert!(mo.observe(a, div, init_child_list(false)).is_ok());
        mo.forget_node(div);
        assert!(mo.destroy_observer(a));
        assert!(!mo.has_registrations());
        assert_eq!(mo.observer_count(), 0);
        assert_eq!(
            mo.observe(a, body, init_child_list(false)),
            Err(MutationObserverError::UnknownObserver)
        );
    }

    #[test]
    fn replace_child_records_and_document_rules() {
        let (mut doc, html, body, div) = tree();
        let mut mo = MutationObservers::new();
        let a = mo.create_observer().unwrap_or(MutationObserverId(0));
        assert!(mo.observe(a, body, init_child_list(false)).is_ok());
        let p = doc.create_element(Namespace::Html, atom::P);
        assert!(mo.replace_child(&mut doc, body, p, div).is_ok());
        let recs = mo.take_records(a);
        assert_eq!(recs.len(), 1, "one record for the replacement");
        assert_eq!(recs[0].added_nodes, vec![p]);
        assert_eq!(recs[0].removed_nodes, vec![div]);
        assert_eq!((recs[0].previous_sibling, recs[0].next_sibling), (None, None));
        assert_eq!(doc.parent(div), None);
        assert_eq!(
            mo.replace_child(&mut doc, body, p, div),
            Err(TreeMutationError::NotFound)
        );
        // The document element may be replaced by another element, but a
        // second element child is refused, also when re-appending itself.
        let root = doc.root();
        let other = doc.create_element(Namespace::Html, atom::HTML);
        assert_eq!(
            mo.append_child(&mut doc, root, html),
            Err(TreeMutationError::HierarchyRequest)
        );
        assert!(mo.replace_child(&mut doc, root, other, html).is_ok());
        assert_eq!(doc.first_child(root), Some(other));
        let dt = doc.create_doctype("html", "", "");
        assert_eq!(
            mo.replace_child(&mut doc, root, dt, other),
            Ok(()),
            "a doctype may replace the only element"
        );
    }

    #[test]
    fn template_contents_cannot_receive_its_template() {
        let (mut doc, _html, body, _div) = tree();
        let mut mo = MutationObservers::new();
        let t = doc.create_element(Namespace::Html, atom::TEMPLATE);
        let frag = doc.create_fragment();
        doc.set_template_contents(t, frag);
        doc.append_child(body, t);
        let inner = doc.create_element(Namespace::Html, atom::DIV);
        doc.append_child(frag, inner);
        assert_eq!(
            mo.append_child(&mut doc, inner, t),
            Err(TreeMutationError::HierarchyRequest)
        );
        assert_eq!(
            mo.append_child(&mut doc, frag, t),
            Err(TreeMutationError::HierarchyRequest)
        );
    }

    #[test]
    fn notify_round_delivers_records_caused_by_earlier_callbacks() {
        let (mut doc, _html, body, div) = tree();
        let mut mo = MutationObservers::new();
        let a = mo.create_observer().unwrap_or(MutationObserverId(0));
        let b = mo.create_observer().unwrap_or(MutationObserverId(0));
        assert!(mo.observe(a, body, init_child_list(false)).is_ok());
        assert!(mo.observe(b, div, init_child_list(false)).is_ok());
        let s = doc.create_element(Namespace::Html, atom::SPAN);
        assert!(mo.append_child(&mut doc, body, s).is_ok());
        assert!(mo.take_microtask_request());
        let mut round = mo.begin_notify();
        assert_eq!(round.remaining(), 2);
        let first = mo.next_delivery(&mut round);
        assert_eq!(first.as_ref().map(|d| d.observer), Some(a));
        // a's callback mutates div, which b observes: b sees it this round.
        let t = doc.create_text("t");
        assert!(mo.append_child(&mut doc, div, t).is_ok());
        let second = mo.next_delivery(&mut round);
        assert_eq!(second.as_ref().map(|d| d.observer), Some(b));
        assert_eq!(second.map(|d| d.records.len()), Some(1));
        assert!(mo.next_delivery(&mut round).is_none());
        // The record queued during the round re-armed the microtask flag.
        assert!(mo.has_pending());
        assert!(mo.take_microtask_request());
        assert!(mo.drain_notifications().is_empty());
    }

    #[test]
    fn replace_data_and_split_text() {
        let (mut doc, _html, _body, div) = tree();
        let text = doc.create_text("he\u{1F600}llo");
        doc.append_child(div, text);
        let mut mo = MutationObservers::new();
        let a = mo.create_observer().unwrap_or(MutationObserverId(0));
        let init = MutationObserverInit {
            character_data_old_value: Some(true),
            child_list: true,
            subtree: true,
            ..Default::default()
        };
        assert!(mo.observe(a, div, init).is_ok());
        // Offsets are UTF-16 units: the emoji is units 2-3.
        assert!(mo.replace_data(&mut doc, text, 2, 2, "-").is_ok());
        assert_eq!(doc.text(text), Some("he-llo"));
        assert!(mo.replace_data(&mut doc, text, 6, 99, "!").is_ok(), "count is clamped");
        assert_eq!(doc.text(text), Some("he-llo!"));
        assert_eq!(
            mo.replace_data(&mut doc, text, 8, 0, "x"),
            Err(CharacterDataError::IndexSize)
        );
        let recs = mo.take_records(a);
        assert_eq!(recs.len(), 2);
        assert_eq!(recs[0].old_value.as_deref(), Some("he\u{1F600}llo"));
        let tail = mo.split_text(&mut doc, text, 3, &mut ());
        assert!(tail.is_ok());
        let tail = tail.unwrap_or(text);
        assert_eq!(doc.text(text), Some("he-"));
        assert_eq!(doc.text(tail), Some("llo!"));
        assert_eq!(doc.next_sibling(text), Some(tail));
        let kinds: Vec<MutationRecordType> = mo.take_records(a).iter().map(|r| r.kind).collect();
        assert_eq!(
            kinds,
            vec![MutationRecordType::ChildList, MutationRecordType::CharacterData]
        );
        assert_eq!(
            mo.split_text(&mut doc, div, 0, &mut ()),
            Err(CharacterDataError::NotCharacterData)
        );
    }
}
