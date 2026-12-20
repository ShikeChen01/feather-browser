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
use feather_webcore::{EventLoop, LiveRanges, MutationObserverId, MutationObservers, RangeId};

use crate::binding::RealmData;
use crate::collections::{AttrState, Collection};
use crate::event::{EventState, Listeners, TargetKey};
use crate::misc::{ParamsState, Traversers, UrlState};
use crate::{ConsoleLevel, ConsoleMessage, DialogEvent, DialogPolicy, ExceptionEvent, ScriptLoader};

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
/// A `DOMImplementation`: the id of its document.
pub(crate) const TAG_IMPL: u64 = 15;
/// `DOMParser` and `XMLSerializer` objects.
pub(crate) const TAG_PARSER: u64 = 16;
/// `CustomElementRegistry` (`window.customElements`).
pub(crate) const TAG_REGISTRY: u64 = 17;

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
    /// A `popstate` event (from `pending_popstate`).
    PopState,
    /// A frame's navigation (its `src` or `srcdoc`).
    FrameLoad(u32),
    /// A network answer for script (`net::deliver`).
    Net(u32),
    /// The next socket event (`net::deliver_socket`).
    Socket,
    /// The next `securitypolicyviolation` event.
    Violation,
    /// The next `storage` event.
    Storage,
    /// An image's fetch, then its `load` or `error` event.
    ImageLoad(NodeId),
    /// A media element's task (for the load with that generation, or 0
    /// for any).
    Media(NodeId, u32, crate::media::MediaJob),
    /// A one-shot `navigator.geolocation.getCurrentPosition` delivery.
    Geolocation(u32),
    /// A `navigator.geolocation.watchPosition` delivery for `watch_id`.
    GeolocationWatch(u32),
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
    pub dialog_policy: DialogPolicy,
    pub dialogs: Vec<DialogEvent>,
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
    /// The parser is running (scripts may `document.write`).
    pub parsing: bool,
    /// Errors that `window.onerror` did not handle, with a message.
    pub errors: Vec<String>,
    /// Structured uncaught exceptions drained via `Runtime::take_exceptions`.
    pub exceptions: Vec<ExceptionEvent>,
    /// A scratch table for the collector: wrappers of detached trees by
    /// the root of their tree, built on the first weak step of a
    /// collection.
    gc_groups: Option<Vec<Vec<Value>>>,
    /// Attribute objects by (element, attribute index key).
    pub attr_wrappers: HashMap<(u32, String), ObjRef>,
    pub user_agent: String,
    pub platform_override: Option<String>,
    pub accept_language: Option<String>,
    pub emulated_media: feather_style::EmulatedMedia,
    pub script_disabled: bool,
    pub timezone_override: Option<String>,
    pub locale_override: Option<String>,
    pub geolocation_override: Option<crate::GeolocationOverride>,
    /// Pending one-shot `getCurrentPosition` requests: `(success_cb, error_cb)`.
    pub geo_requests: Vec<Option<(Value, Option<Value>)>>,
    /// Active `watchPosition` registrations: `watch_id -> (success_cb, error_cb)`.
    pub geo_watches: HashMap<u32, (Value, Option<Value>)>,
    pub next_geo_watch_id: u32,
    /// Pinned CDP RemoteObjects: `object_id -> (Value, optional object_group)`.
    pub remote_objects: HashMap<String, (Value, Option<String>)>,
    pub next_remote_object_id: u64,
    /// Pending `awaitPromise: true` CDP evaluations awaiting settlement.
    pub pending_cdp_promises: HashMap<u64, crate::cdp_remote::PendingCdpPromise>,
    pub next_cdp_promise_id: u64,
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
    /// External scripts' `integrity` attributes as they were when the
    /// script was prepared.
    pub script_integrity: HashMap<NodeId, String>,
    pub viewport: (u32, u32),
    pub window_name: String,
    pub history_state: Value,
    /// In-document session history entries (`pushState` / `replaceState`).
    pub history_entries: Vec<(Url, Value)>,
    /// Active index in `history_entries`.
    pub history_index: usize,
    /// Total session history length (embedder stack + in-document entries).
    pub history_length: usize,
    /// Pending cross-document history traversal delta (`history.back()` /
    /// `forward()` / `go(n)`), or `0` for `history.go(0)` reload.
    pub history_request: Option<i32>,
    pub time_origin: f64,
    pub load_fired: bool,
    pub navigation_request: Option<String>,
    pub pending_hashchange: Vec<(String, String)>,
    pub pending_popstate: Vec<Value>,
    pub scripts_run: usize,
    /// `window.event`: the event whose listener is running.
    pub window_event: Value,
    /// Documents other than the page's own (`createHTMLDocument`,
    /// `DOMParser`, frames), by the id of their document node. Their trees
    /// live in the same arena as the page's.
    pub docs: IdMap<u32, crate::docs::DocData>,
    /// The node document of every node that belongs to one of `docs`
    /// (nodes not in this table belong to the page's document).
    pub owners: IdMap<u32, NodeId>,
    /// Frames (`iframe`, `frame`), alive or discarded, by index.
    pub frame_list: Vec<crate::frames::Frame>,
    /// The live frame of each frame element.
    pub frame_of: HashMap<NodeId, u32>,
    /// Frame elements just inserted whose frame is not made yet (the
    /// scripts before them run first).
    pub pending_frames: Vec<NodeId>,
    /// Frame realms (indices) to dispose of once nothing of theirs runs.
    pub dispose_pending: Vec<usize>,
    /// The embedder's layout (CSSOM View).
    pub layout: Option<Box<dyn crate::PageLayout>>,
    /// The page's styles as script last needed them, and the sheets of
    /// its `<link>` elements as fetched.
    pub styles: Option<crate::cssom::StyleCache>,
    pub sheet_texts: HashMap<String, Option<std::rc::Rc<feather_css::Stylesheet>>>,
    /// Bumps with each new styling or viewport (for the layout).
    pub style_generation: u64,
    /// Scroll positions script gave elements.
    pub element_scroll: HashMap<NodeId, (f64, f64)>,
    /// Element scroll changes requested by script since the last poll.
    pub element_scroll_requests: HashMap<NodeId, (f64, f64)>,
    /// Where script scrolled the page, for the embedder.
    pub scroll_request: Option<(f64, f64)>,
    /// Documents opened by `document.open()` (or a `write` after
    /// loading): what was written to each, and how many of its scripts ran.
    pub open_writes: HashMap<NodeId, (String, usize)>,
    pub flushing_writes: bool,
    /// Every realm of the runtime (the page's first) and, but for the
    /// active one, whose data is `realm`, their data.
    pub realm_ids: Vec<feather_js::RealmId>,
    pub parked: Vec<RealmData>,
    /// Which realm's data `realm` holds.
    pub realm_index: usize,
    /// Stack of incumbent JS execution realms (used by cross-realm APIs such
    /// as `postMessage` to identify the calling window/origin).
    pub incumbent_realm: Vec<usize>,
    /// `fetch`, `XMLHttpRequest`, sockets.
    pub net: crate::net::NetState,
    /// The page's Content Security Policy.
    pub csp: crate::csp::CspState,
    /// The document's referrer policy (``: the default).
    pub referrer_policy: String,
    /// `storage` events waiting for their task: (window realm index, key,
    /// old value, new value, url, local).
    pub storage_events: std::collections::VecDeque<crate::storage::StorageEvent>,
    /// Shared `localStorage` / `sessionStorage` of the session, if the
    /// embedder gave them.
    pub shared_local: Option<crate::SharedStorage>,
    pub shared_session: Option<crate::SharedStorage>,
    /// Canvas contexts, gradients, patterns, paths and bitmaps.
    pub canvas: crate::canvas::CanvasState,
    /// Pictures decoded for script.
    pub images: crate::images::ImageState,
    /// `<video>` and `<audio>` elements and their players.
    pub media: crate::media::MediaState,
    /// The CSSOM sheet model's state, made when script first touches it.
    pub cssom: Option<Box<crate::sheets::CssomState>>,
    /// The document timeline styling runs CSS animations on (holds
    /// nothing until an element declares one).
    pub animations: feather_style::Animations,
    /// Events styling made, to dispatch at the next rendering update.
    pub anim_events: Vec<feather_style::AnimationEvent>,
    /// The host renders and gives the events of its own timeline.
    pub anim_external: bool,
    /// Bumps whenever advancing the animation clock actually changes at least
    /// one running animation or transition.
    pub anim_tick_epoch: u64,
    /// The script half of animations, once used.
    pub anim: Option<Box<crate::anim::AnimState>>,
    /// Custom element upgrade/lifecycle state by element node.
    pub custom_element_nodes: HashMap<NodeId, crate::custom_elements::CustomState>,
    /// `<slot>` elements queued to fire `slotchange` in the next microtask.
    pub pending_slotchange: Vec<NodeId>,
    /// Whether the `slotchange` microtask has already been queued.
    pub slotchange_queued: bool,
    /// Queued cross-frame / window `postMessage` tasks.
    pub pending_messages: Vec<Option<crate::frames::PendingMessage>>,
    pub message_free: Vec<u32>,
}

impl HostState {
    pub(crate) fn new(url: Url, user_agent: String) -> HostState {
        let initial_url = url.clone();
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
            dialog_policy: DialogPolicy::default(),
            dialogs: Vec::new(),
            started: HashSet::new(),
            deferred: Vec::new(),
            write_buffer: None,
            write_total: 0,
            current_script: None,
            ready_state: ReadyState::Loading,
            start: Instant::now(),
            parsing: false,
            errors: Vec::new(),
            exceptions: Vec::new(),
            gc_groups: None,
            attr_wrappers: HashMap::new(),
            user_agent,
            platform_override: None,
            accept_language: None,
            emulated_media: feather_style::EmulatedMedia::DEFAULT,
            script_disabled: false,
            timezone_override: None,
            locale_override: None,
            geolocation_override: None,
            geo_requests: Vec::new(),
            geo_watches: HashMap::new(),
            next_geo_watch_id: 1,
            remote_objects: HashMap::new(),
            next_remote_object_id: 1,
            pending_cdp_promises: HashMap::new(),
            next_cdp_promise_id: 1,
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
            script_integrity: HashMap::new(),
            viewport: (1280, 720),
            window_name: String::new(),
            history_state: Value::NULL,
            history_entries: vec![(initial_url, Value::NULL)],
            history_index: 0,
            history_length: 1,
            history_request: None,
            time_origin: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0.0, |d| d.as_secs_f64() * 1000.0),
            load_fired: false,
            navigation_request: None,
            pending_hashchange: Vec::new(),
            pending_popstate: Vec::new(),
            scripts_run: 0,
            window_event: Value::UNDEFINED,
            docs: IdMap::default(),
            owners: IdMap::default(),
            frame_list: Vec::new(),
            frame_of: HashMap::new(),
            pending_frames: Vec::new(),
            dispose_pending: Vec::new(),
            layout: None,
            styles: None,
            sheet_texts: HashMap::new(),
            style_generation: 0,
            element_scroll: HashMap::new(),
            element_scroll_requests: HashMap::new(),
            scroll_request: None,
            open_writes: HashMap::new(),
            flushing_writes: false,
            realm_ids: Vec::new(),
            parked: Vec::new(),
            realm_index: 0,
            incumbent_realm: Vec::new(),
            net: crate::net::NetState::default(),
            csp: crate::csp::CspState::default(),
            referrer_policy: String::new(),
            storage_events: std::collections::VecDeque::new(),
            shared_local: None,
            shared_session: None,
            canvas: crate::canvas::CanvasState::default(),
            images: crate::images::ImageState::default(),
            media: crate::media::MediaState::default(),
            cssom: None,
            animations: feather_style::Animations::new(),
            anim_events: Vec::new(),
            anim_external: false,
            anim_tick_epoch: 0,
            anim: None,
            custom_element_nodes: HashMap::new(),
            pending_slotchange: Vec::new(),
            slotchange_queued: false,
            pending_messages: Vec::new(),
            message_free: Vec::new(),
        }
    }

    pub(crate) fn effective_languages(&self) -> Vec<String> {
        if let Some(ref locale) = self.locale_override
            && !locale.is_empty()
        {
            return vec![locale.clone()];
        }
        if let Some(ref accept) = self.accept_language {
            let parsed: Vec<String> = accept
                .split(',')
                .filter_map(|part| {
                    let tag = part.split(';').next()?.trim();
                    if tag.is_empty() || tag == "*" {
                        None
                    } else {
                        Some(tag.to_owned())
                    }
                })
                .collect();
            if !parsed.is_empty() {
                return parsed;
            }
        }
        vec!["en-US".to_owned()]
    }

    pub(crate) fn now_ms(&self) -> f64 {
        self.start.elapsed().as_secs_f64() * 1000.0
    }

    /// Advances the runtime's animation timeline to `now` and bumps
    /// `anim_tick_epoch` only when at least one animated style actually moved.
    pub(crate) fn tick_animations_now(&mut self) -> bool {
        let now = self.now_ms();
        let changed = !self.animations.tick(now).changed.is_empty();
        if changed {
            self.anim_tick_epoch = self.anim_tick_epoch.wrapping_add(1);
        }
        changed
    }

    /// Advances an externally rendered timeline at most once per frame (~16 ms
    /// after the cached styles were built) so repeated style reads inside a
    /// script turn or rapid burst reuse the style cache.
    pub(crate) fn maybe_tick_external_animations(&mut self) {
        if !self.anim_external || self.animations.is_idle() {
            return;
        }
        const FRAME: std::time::Duration = std::time::Duration::from_millis(16);
        if self
            .styles
            .as_ref()
            .is_some_and(|c| c.computed_at.elapsed() < FRAME)
        {
            return;
        }
        self.tick_animations_now();
    }

    pub(crate) fn realm_index_for_id(&self, realm: feather_js::RealmId) -> usize {
        self.realm_ids.iter().position(|&r| r == realm).unwrap_or(0)
    }

    pub(crate) fn incumbent_realm_index(&self) -> usize {
        self.incumbent_realm.last().copied().unwrap_or(0)
    }

    pub(crate) fn log(&mut self, level: ConsoleLevel, text: String) {
        if self.console.len() < self.console_limit {
            self.console.push(ConsoleMessage { level, text });
        }
    }

    pub(crate) fn push_exception(&mut self, event: ExceptionEvent) {
        if self.exceptions.len() < 500 {
            self.exceptions.push(event);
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

    pub(crate) fn add_message(&mut self, msg: crate::frames::PendingMessage) -> u32 {
        if let Some(slot) = self.message_free.pop() {
            self.pending_messages[slot as usize] = Some(msg);
            slot
        } else {
            self.pending_messages.push(Some(msg));
            (self.pending_messages.len() - 1) as u32
        }
    }

    pub(crate) fn take_message(&mut self, slot: u32) -> Option<crate::frames::PendingMessage> {
        let entry = self.pending_messages.get_mut(slot as usize)?;
        let msg = entry.take()?;
        self.message_free.push(slot);
        Some(msg)
    }

    /// Whether `node`'s wrapper must live whatever script holds: its node
    /// is in the document.
    fn node_is_held(&self, node: NodeId) -> bool {
        node == self.doc.root()
            || self.doc.is_connected(node)
            || self.media.keeps_alive(node)
            || self.images.keeps_alive(node)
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
            while let Some(parent) = self.doc.parent(root).or_else(|| self.doc.shadow_host(root)) {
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

    fn ensure_can_compile_strings(&mut self, realm: feather_js::RealmId, _parameters: &str, _body: &str, _direct: bool) -> Result<(), String> {
        self.sync_realm(realm);
        // A frame's document from an address has a policy of its own,
        // which is not modelled: only the page's (and what an
        // `about:` frame inherits from it) gates `eval`.
        if self.realm.frame.is_some()
            && let Some(d) = self.realm.doc
            && self.document_url(d).scheme() != "about"
        {
            return Ok(());
        }
        crate::csp::ensure_can_compile(self)
    }

    fn trace(&mut self, mark: &mut dyn FnMut(Value)) {
        self.realm.trace(mark);
        for r in &self.parked {
            r.trace(mark);
        }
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
        self.media.trace(mark);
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
        for (_, state) in &self.history_entries {
            mark(*state);
        }
        for state in &self.pending_popstate {
            mark(*state);
        }
        mark(self.window_event);
        if let Some(c) = &self.cssom {
            c.trace(mark);
        }
        if let Some(a) = &self.anim {
            a.trace(mark);
        }
        for f in &self.frame_list {
            if f.alive {
                mark(f.opaque);
            }
        }
        self.net.trace(mark);
        for req in self.geo_requests.iter().flatten() {
            mark(req.0);
            if let Some(err) = req.1 {
                mark(err);
            }
        }
        for (succ, err) in self.geo_watches.values() {
            mark(*succ);
            if let Some(e) = err {
                mark(*e);
            }
        }
        for (val, _) in self.remote_objects.values() {
            mark(*val);
        }
        for pending in self.pending_cdp_promises.values() {
            match pending.state {
                crate::cdp_remote::PendingPromiseState::Waiting => {}
                crate::cdp_remote::PendingPromiseState::Fulfilled(v)
                | crate::cdp_remote::PendingPromiseState::Rejected(v) => mark(v),
            }
        }
    }

    fn timezone_offset_ms(&self, utc_ms: f64) -> f64 {
        if let Some(ref tz) = self.timezone_override
            && let Some(offset) = feather_js::timezone_offset_ms(tz, utc_ms)
        {
            return offset;
        }
        feather_js::NoHost.timezone_offset_ms(utc_ms)
    }

    fn timezone_name(&self, utc_ms: f64) -> Option<String> {
        if let Some(ref tz) = self.timezone_override {
            return feather_js::timezone_display_name(tz, utc_ms);
        }
        feather_js::NoHost.timezone_name(utc_ms)
    }

    fn default_timezone_id(&self) -> Option<&str> {
        self.timezone_override.as_deref()
    }

    fn default_locale(&self) -> Option<&str> {
        self.locale_override.as_deref()
    }

    fn trace_weak(&mut self, tracer: &mut WeakTracer<'_>) {
        if self.gc_groups.is_none() {
            self.gc_groups = Some(self.build_groups());
        }
        // A live node of another document keeps that document's wrapper
        // (its `ownerDocument`) alive.
        if !self.owners.is_empty() {
            for (raw, owner) in &self.owners {
                if let (Some(w), Some(d)) = (self.wrappers.get(raw), self.wrappers.get(&owner.get()))
                    && tracer.is_marked(Value::object(*w))
                {
                    tracer.mark(Value::object(*d));
                }
            }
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
        // A rule's declaration block keeps its rule (`parentRule`).
        if let Some(c) = &self.cssom {
            for entry in self.collections.iter().flatten() {
                if let crate::collections::CollectionKind::Block(b) = entry.kind
                    && let Some(proxy) = entry.proxy
                    && tracer.is_marked(Value::object(proxy))
                    && let Some(Some(block)) = c.blocks.get(b as usize)
                {
                    tracer.mark(block.owner);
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
                if let crate::collections::CollectionKind::Block(b) = collection.kind
                    && let Some(c) = self.cssom.as_mut()
                    && let Some(e) = c.blocks.get_mut(b as usize)
                    && e.is_some()
                {
                    *e = None;
                    c.block_free.push(b);
                }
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
        for d in self.docs.values_mut() {
            if dead(d.implementation) {
                d.implementation = None;
            }
        }
        if !self.docs.is_empty() {
            crate::docs::free_unreachable(self, &doc_wanted);
        }
        self.canvas.after_collection(&|o| live.is_live(Value::object(o)));
        let wrappers = &self.wrappers;
        let doc = &self.doc;
        self.images
            .retain(&|n| doc.is_connected(n) || wrappers.contains_key(&n.get()));
        self.media
            .retain(&|n| doc.is_connected(n) || wrappers.contains_key(&n.get()));
    }
}

/// Whether document `d` (not the page's) must be kept after a collection:
/// its wrapper lives, or a live collection, range or iterator is in it.
fn doc_wanted(h: &HostState, d: NodeId) -> bool {
    if h.wrappers.contains_key(&d.get()) || h.docs.get(&d.get()).is_some_and(|data| data.frame.is_some()) {
        return true;
    }
    let in_doc = |n: NodeId| h.node_document(n) == d;
    h.collections.iter().flatten().any(|c| in_doc(c.root))
        || h.iterators.list.iter().flatten().any(|t| in_doc(t.root))
        || h.range_slots.iter().flatten().any(|(id, _)| {
            h.ranges.get(*id).is_some_and(|r| in_doc(r.start_container()) || in_doc(r.end_container()))
        })
}
