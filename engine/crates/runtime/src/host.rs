//! The embedder's state that native functions reach through `cx.host`: the
//! document, the wrapper table, listeners, timers, observers, and what the
//! collector must be told about them.

use std::collections::{HashMap, HashSet};
use std::hash::{BuildHasherDefault, Hasher};
use std::rc::Rc;
use std::time::Instant;

use feather_dom::{Document, NodeId};
use feather_js::{Host, Liveness, ObjRef, Value, WeakTracer};
use feather_url::Url;
use feather_dom::Atom;
use feather_webcore::{EventLoop, LiveRanges, MutationObserverId, MutationObservers, RangeId, StorageArea};

use crate::binding::RealmData;
use crate::collections::{AttrState, Collection};
use crate::event::{EventState, Listeners, TargetKey};
use crate::misc::{ParamsState, Traversers, UrlState};
use crate::{ConsoleLevel, ConsoleMessage, ScriptLoader};

// ----- data words of host objects -----

/// The data word of a host object: an interface tag above a 32-bit id.
pub(crate) const TAG_NODE: u64 = 1;
pub(crate) const TAG_EVENT: u64 = 2;
pub(crate) const TAG_COLLECTION: u64 = 3;
pub(crate) const TAG_OBSERVER: u64 = 4;
pub(crate) const TAG_TARGET: u64 = 5;
pub(crate) const TAG_RANGE: u64 = 6;
pub(crate) const TAG_WALKER: u64 = 7;
pub(crate) const TAG_ITERATOR: u64 = 8;
pub(crate) const TAG_URL: u64 = 10;
pub(crate) const TAG_PARAMS: u64 = 11;
pub(crate) const TAG_PLAIN: u64 = 12;
pub(crate) const TAG_ATTR: u64 = 13;
pub(crate) const TAG_VALIDITY: u64 = 14;

/// An input's checkedness (see `forms::is_checked`).
#[derive(Clone, Copy)]
pub(crate) struct Checkedness {
    pub on: bool,
    /// Script or the user set it.
    pub dirty: bool,
    /// Whether the `checked` attribute was there when it was stored: a
    /// clean entry stands only while that holds.
    pub attr: bool,
}

pub(crate) fn word(tag: u64, id: u32) -> u64 {
    (tag << 32) | u64::from(id)
}

pub(crate) fn split(word: u64) -> (u64, u32) {
    (word >> 32, word as u32)
}

/// A hasher for keys that are already well spread numbers (ids).
#[derive(Default, Clone, Copy)]
pub(crate) struct IdHasher(u64);

impl Hasher for IdHasher {
    fn finish(&self) -> u64 {
        // Fibonacci hashing spreads consecutive ids over the table.
        self.0.wrapping_mul(0x9E37_79B9_7F4A_7C15)
    }

    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 = (self.0 << 8) ^ u64::from(b) ^ (self.0 >> 56);
        }
    }

    fn write_u32(&mut self, n: u32) {
        self.0 = u64::from(n);
    }

    fn write_u64(&mut self, n: u64) {
        self.0 = n;
    }
}

pub(crate) type IdMap<K, V> = HashMap<K, V, BuildHasherDefault<IdHasher>>;

/// What the event loop runs.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Task {
    /// A timer's callback: slot in [`HostState::callbacks`].
    Timer(u32),
    /// An animation frame callback.
    Frame(u32),
    /// Run the script element (async or dynamically inserted, fetched).
    Script(NodeId),
    /// Fire a simple event at the window or the document.
    Fire(FireEvent),
    /// A `postMessage` to the window: the data in a callback slot.
    Message(u32),
    /// A `hashchange` event (from `pending_hashchange`).
    HashChange,
}

#[derive(Clone, Copy, Debug)]
pub(crate) enum FireEvent {
    Load,
    /// `scroll` at the document (`None`) or an element.
    Scroll(Option<NodeId>),
}

/// A callback held for a timer or an animation frame.
pub(crate) struct Callback {
    pub function: Value,
    pub args: Vec<Value>,
    /// The timer id for `setInterval`, so the slot is kept until cleared.
    pub repeat: bool,
    /// The timer or animation frame id.
    pub id: u32,
}

/// `document.readyState`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum ReadyState {
    Loading,
    Interactive,
    Complete,
}

pub(crate) struct HostState {
    pub doc: Document,
    pub url: Url,
    pub realm: RealmData,
    /// One wrapper per node that script has touched.
    pub wrappers: IdMap<u32, ObjRef>,
    pub listeners: Listeners,
    /// The state of every `Event` object, by slot.
    pub events: Vec<Option<EventState>>,
    pub event_free: Vec<u32>,
    /// Event targets that are neither nodes nor the window (`new
    /// EventTarget()`, `AbortSignal`): their wrappers, weakly.
    pub custom_targets: Vec<Option<ObjRef>>,
    pub custom_free: Vec<u32>,
    pub event_loop: Rc<EventLoop<Task>>,
    pub callbacks: Vec<Option<Callback>>,
    pub callback_free: Vec<u32>,
    /// Timer id to callback slot.
    pub timers: IdMap<u32, u32>,
    /// Animation frame id to callback slot.
    pub frames: IdMap<u32, u32>,
    pub observers: MutationObservers,
    /// Observer id to its wrapper (which holds the callback).
    pub observer_wrappers: HashMap<u64, ObjRef>,
    pub ranges: LiveRanges,
    pub iterators: Traversers,
    pub collections: Vec<Option<Collection>>,
    pub collection_free: Vec<u32>,
    /// Live collections by what they show, for `x.childNodes === x.childNodes`.
    pub collection_cache: HashMap<(u8, u32, u32), u32>,
    pub console: Vec<ConsoleMessage>,
    pub console_limit: usize,
    /// Script elements that have started (HTML "already started").
    pub started: HashSet<NodeId>,
    /// Parser-inserted `defer` scripts, in document order.
    pub deferred: Vec<NodeId>,
    /// Text written with `document.write` by a parser-inserted script.
    pub write_buffer: Option<String>,
    pub write_total: usize,
    pub current_script: Option<NodeId>,
    pub ready_state: ReadyState,
    pub start: Instant,
    pub local_storage: StorageArea,
    pub session_storage: StorageArea,
    /// The parser is running (scripts may `document.write`).
    pub parsing: bool,
    /// Errors that `window.onerror` did not handle, with a message.
    pub errors: Vec<String>,
    /// A scratch table for the collector: wrappers of detached trees by
    /// the root of their tree, built on the first weak step of a
    /// collection.
    gc_groups: Option<Vec<Vec<Value>>>,
    /// Attribute objects by (element, attribute index key).
    pub attr_wrappers: HashMap<(u32, String), ObjRef>,
    pub user_agent: String,
    /// The document is an XML document (its wrapper is an `XMLDocument`).
    pub xml_document: bool,
    /// An `error` event is being fired (an error in `onerror` is not
    /// reported again through it).
    pub reporting_error: bool,
    /// Event handler content attributes already compiled.
    pub compiled_handlers: HashSet<(NodeId, Atom)>,
    pub character_set: String,
    pub cookie: String,
    /// Form control state that is not in the tree (values, checkedness,
    /// selected options of selects, custom validity) and focus: the
    /// embedder's, lent for the call (`Runtime::swap_forms`).
    pub forms: feather_forms::FormState,
    /// Option selectedness set by script or by the user, per option (the
    /// selects these options are in are mirrored into `forms`).
    pub selectedness: HashMap<NodeId, bool>,
    /// Input checkedness, as script and the user left it.
    pub checkedness: HashMap<NodeId, Checkedness>,
    /// Selects whose options' selectedness was set, to mirror into `forms`.
    pub touched_selects: HashSet<NodeId>,
    /// The user's input: pointer, buttons, keys.
    pub input: crate::input::InputState,
    /// A form submission the page asked for (`requestSubmit`, a submit
    /// button), for the embedder to send.
    pub submission: Option<feather_forms::FormSubmission>,
    /// Forms whose submission events are being fired, and elements whose
    /// `click()` is running (both guard against re-entry).
    pub firing_submission: HashSet<NodeId>,
    pub click_in_progress: HashSet<NodeId>,
    /// `ValidityState` objects by element, weakly.
    pub validity_wrappers: HashMap<u32, ObjRef>,
    /// The viewport's scroll position (CSS pixels).
    pub scroll: (f64, f64),
    pub value_epoch: u64,
    pub dialog_return: HashMap<NodeId, String>,
    /// Scripts the parser inserted, and scripts whose "force async" was
    /// cleared.
    pub parser_inserted: HashSet<NodeId>,
    pub async_cleared: HashSet<NodeId>,
    pub attrs: Vec<Option<AttrState>>,
    pub attr_free: Vec<u32>,
    pub observer_ids: Vec<MutationObserverId>,
    pub range_slots: Vec<Option<(RangeId, Option<ObjRef>)>>,
    pub urls: Vec<Option<UrlState>>,
    pub params: Vec<Option<ParamsState>>,
    pub loader: Option<Box<dyn ScriptLoader>>,
    /// The resolved address of each external script.
    pub script_urls: HashMap<NodeId, String>,
    pub viewport: (u32, u32),
    pub window_name: String,
    pub history_state: Value,
    pub time_origin: f64,
    pub load_fired: bool,
    pub navigation_request: Option<String>,
    pub pending_hashchange: Vec<(String, String)>,
    pub scripts_run: usize,
    /// `window.event`: the event whose listener is running.
    pub window_event: Value,
}

impl HostState {
    pub(crate) fn new(url: Url, user_agent: String) -> HostState {
        HostState {
            doc: Document::new(),
            url,
            realm: RealmData::default(),
            wrappers: IdMap::default(),
            listeners: Listeners::default(),
            events: Vec::new(),
            event_free: Vec::new(),
            custom_targets: Vec::new(),
            custom_free: Vec::new(),
            event_loop: Rc::new(EventLoop::new()),
            callbacks: Vec::new(),
            callback_free: Vec::new(),
            timers: IdMap::default(),
            frames: IdMap::default(),
            observers: MutationObservers::new(),
            observer_wrappers: HashMap::new(),
            ranges: LiveRanges::new(),
            iterators: Traversers::default(),
            collections: Vec::new(),
            collection_free: Vec::new(),
            collection_cache: HashMap::new(),
            console: Vec::new(),
            console_limit: 10_000,
            started: HashSet::new(),
            deferred: Vec::new(),
            write_buffer: None,
            write_total: 0,
            current_script: None,
            ready_state: ReadyState::Loading,
            start: Instant::now(),
            local_storage: StorageArea::new(),
            session_storage: StorageArea::new(),
            parsing: false,
            errors: Vec::new(),
            gc_groups: None,
            attr_wrappers: HashMap::new(),
            user_agent,
            xml_document: false,
            reporting_error: false,
            compiled_handlers: HashSet::new(),
            character_set: "UTF-8".into(),
            cookie: String::new(),
            forms: feather_forms::FormState::new(),
            selectedness: HashMap::new(),
            checkedness: HashMap::new(),
            touched_selects: HashSet::new(),
            input: crate::input::InputState::default(),
            submission: None,
            firing_submission: HashSet::new(),
            click_in_progress: HashSet::new(),
            validity_wrappers: HashMap::new(),
            scroll: (0.0, 0.0),
            value_epoch: 0,
            dialog_return: HashMap::new(),
            parser_inserted: HashSet::new(),
            async_cleared: HashSet::new(),
            attrs: Vec::new(),
            attr_free: Vec::new(),
            observer_ids: Vec::new(),
            range_slots: Vec::new(),
            urls: Vec::new(),
            params: Vec::new(),
            loader: None,
            script_urls: HashMap::new(),
            viewport: (1280, 720),
            window_name: String::new(),
            history_state: Value::NULL,
            time_origin: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0.0, |d| d.as_secs_f64() * 1000.0),
            load_fired: false,
            navigation_request: None,
            pending_hashchange: Vec::new(),
            scripts_run: 0,
            window_event: Value::UNDEFINED,
        }
    }

    pub(crate) fn now_ms(&self) -> f64 {
        self.start.elapsed().as_secs_f64() * 1000.0
    }

    pub(crate) fn log(&mut self, level: ConsoleLevel, text: String) {
        if self.console.len() < self.console_limit {
            self.console.push(ConsoleMessage { level, text });
        }
    }

    // ----- slabs -----

    pub(crate) fn add_callback(&mut self, callback: Callback) -> u32 {
        if let Some(slot) = self.callback_free.pop() {
            self.callbacks[slot as usize] = Some(callback);
            slot
        } else {
            self.callbacks.push(Some(callback));
            (self.callbacks.len() - 1) as u32
        }
    }

    pub(crate) fn free_callback(&mut self, slot: u32) {
        if let Some(entry) = self.callbacks.get_mut(slot as usize)
            && entry.take().is_some()
        {
            self.callback_free.push(slot);
        }
    }

    pub(crate) fn add_event(&mut self, state: EventState) -> u32 {
        if let Some(slot) = self.event_free.pop() {
            self.events[slot as usize] = Some(state);
            slot
        } else {
            self.events.push(Some(state));
            (self.events.len() - 1) as u32
        }
    }

    pub(crate) fn add_custom_target(&mut self) -> u32 {
        if let Some(slot) = self.custom_free.pop() {
            slot
        } else {
            self.custom_targets.push(None);
            (self.custom_targets.len() - 1) as u32
        }
    }

    pub(crate) fn add_collection(&mut self, collection: Collection) -> u32 {
        if let Some(slot) = self.collection_free.pop() {
            self.collections[slot as usize] = Some(collection);
            slot
        } else {
            self.collections.push(Some(collection));
            (self.collections.len() - 1) as u32
        }
    }

    /// Whether `node`'s wrapper must live whatever script holds: its node
    /// is in the document.
    fn node_is_held(&self, node: NodeId) -> bool {
        node == self.doc.root() || self.doc.is_connected(node)
    }

    /// The wrapper of an event target, if it has one.
    pub(crate) fn target_wrapper(&self, key: TargetKey) -> Option<Value> {
        match key {
            TargetKey::Window => Some(self.realm.window),
            TargetKey::Node(node) => self.wrappers.get(&node.get()).map(|o| Value::object(*o)),
            TargetKey::Custom(slot) => self
                .custom_targets
                .get(slot as usize)
                .copied()
                .flatten()
                .map(Value::object),
        }
    }

    fn target_is_held(&self, key: TargetKey) -> bool {
        match key {
            TargetKey::Window => true,
            TargetKey::Node(node) => self.node_is_held(node),
            TargetKey::Custom(_) => false,
        }
    }

    fn build_groups(&self) -> Vec<Vec<Value>> {
        let mut by_root: HashMap<u32, usize> = HashMap::new();
        let mut groups: Vec<Vec<Value>> = Vec::new();
        let limit = self.doc.node_count();
        for (&raw, &object) in &self.wrappers {
            let Some(node) = NodeId::from_raw(raw) else {
                continue;
            };
            if self.node_is_held(node) {
                continue;
            }
            let mut root = node;
            let mut steps = 0usize;
            while let Some(parent) = self.doc.parent(root) {
                root = parent;
                steps += 1;
                if steps > limit {
                    break;
                }
            }
            // A template's contents belong with the template.
            let index = *by_root.entry(root.get()).or_insert_with(|| {
                groups.push(Vec::new());
                groups.len() - 1
            });
            groups[index].push(Value::object(object));
        }
        groups.retain(|g| g.len() > 1);
        groups
    }
}

impl Host for HostState {
    fn as_any(&mut self) -> &mut dyn std::any::Any {
        self
    }

    fn trace(&mut self, mark: &mut dyn FnMut(Value)) {
        self.realm.trace(mark);
        for (&raw, &object) in &self.wrappers {
            if let Some(node) = NodeId::from_raw(raw)
                && self.node_is_held(node)
            {
                mark(Value::object(object));
            }
        }
        for (key, list) in self.listeners.iter() {
            if self.target_is_held(*key) {
                for listener in list {
                    mark(listener.callback);
                }
            }
        }
        for callback in self.callbacks.iter().flatten() {
            mark(callback.function);
            for &value in &callback.args {
                mark(value);
            }
        }
        // An observer that observes something lives, and with it its
        // callback (kept on the wrapper).
        for &object in self.observer_wrappers.values() {
            mark(Value::object(object));
        }
        mark(self.history_state);
        mark(self.window_event);
    }

    fn trace_weak(&mut self, tracer: &mut WeakTracer<'_>) {
        if self.gc_groups.is_none() {
            self.gc_groups = Some(self.build_groups());
        }
        if let Some(groups) = &self.gc_groups {
            for group in groups {
                if group.iter().any(|v| tracer.is_marked(*v)) {
                    for &value in group {
                        tracer.mark(value);
                    }
                }
            }
        }
        for (key, list) in self.listeners.iter() {
            if self.target_is_held(*key) {
                continue;
            }
            let Some(wrapper) = self.target_wrapper(*key) else {
                continue;
            };
            if tracer.is_marked(wrapper) {
                for listener in list {
                    tracer.mark(listener.callback);
                }
            }
        }
    }

    fn after_collection(&mut self, live: &Liveness<'_>) {
        self.gc_groups = None;
        self.wrappers
            .retain(|_, object| live.is_live(Value::object(*object)));
        self.attr_wrappers
            .retain(|_, object| live.is_live(Value::object(*object)));
        self.validity_wrappers
            .retain(|_, object| live.is_live(Value::object(*object)));
        for (slot, entry) in self.custom_targets.iter_mut().enumerate() {
            if let Some(object) = entry
                && !live.is_live(Value::object(*object))
            {
                *entry = None;
                self.custom_free.push(slot as u32);
            }
        }
        // Listeners whose target can no longer be reached go with it.
        let wrappers = &self.wrappers;
        let customs = &self.custom_targets;
        let doc = &self.doc;
        self.listeners.retain_targets(|key| match key {
            TargetKey::Window => true,
            TargetKey::Node(node) => {
                node == doc.root() || doc.is_connected(node) || wrappers.contains_key(&node.get())
            }
            TargetKey::Custom(slot) => customs.get(slot as usize).copied().flatten().is_some(),
        });
        for (slot, entry) in self.events.iter_mut().enumerate() {
            if let Some(state) = entry
                && let Some(object) = state.wrapper
                && !live.is_live(Value::object(object))
            {
                *entry = None;
                self.event_free.push(slot as u32);
            }
        }
        for (slot, entry) in self.collections.iter_mut().enumerate() {
            if let Some(collection) = entry
                && collection.proxy.is_some_and(|o| !live.is_live(Value::object(o)))
            {
                *entry = None;
                self.collection_free.push(slot as u32);
            }
        }
        let collections = &self.collections;
        self.collection_cache
            .retain(|_, slot| collections.get(*slot as usize).is_some_and(Option::is_some));
        let dead = |w: Option<ObjRef>| w.is_some_and(|o| !live.is_live(Value::object(o)));
        for (slot, entry) in self.attrs.iter_mut().enumerate() {
            if entry.as_ref().is_some_and(|s| dead(s.wrapper)) {
                *entry = None;
                self.attr_free.push(slot as u32);
            }
        }
        for entry in &mut self.range_slots {
            if let Some((id, wrapper)) = *entry
                && dead(wrapper)
            {
                self.ranges.remove(id);
                *entry = None;
            }
        }
        for entry in &mut self.urls {
            if entry.as_ref().is_some_and(|s| dead(s.wrapper)) {
                *entry = None;
            }
        }
        for entry in &mut self.params {
            if entry.as_ref().is_some_and(|s| dead(s.wrapper)) {
                *entry = None;
            }
        }
        for (slot, entry) in self.iterators.list.iter_mut().enumerate() {
            if entry.as_ref().is_some_and(|t| dead(t.wrapper)) {
                *entry = None;
                self.iterators.free.push(slot as u32);
            }
        }
    }
}
