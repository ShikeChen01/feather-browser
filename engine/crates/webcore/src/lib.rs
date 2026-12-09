//! Feather engine: the script-independent core of the web platform over a
//! [`feather_dom::Document`]: DOM events with typed payloads, the HTML event
//! loop and timers, `MutationObserver`, `Range`, `NodeIterator` /
//! `TreeWalker`, `DOMTokenList`, HTML fragment serialization,
//! `URLSearchParams`, `EventSource` stream parsing, origin-partitioned
//! WebStorage, and `AbortController` / `AbortSignal`.
//!
//! Pure Rust (`#![forbid(unsafe_code)]`) with no third-party dependencies:
//! only `feather-dom`, `feather-url` and `std`. Everything is plain data
//! addressed by ids (`NodeId`, `EventTargetId`, `MutationObserverId`,
//! `RangeId`, ...), so a JavaScript binding can wrap it without this crate
//! knowing about JavaScript.

#![forbid(unsafe_code)]

pub mod abort;
pub mod event_loop;
pub mod event_source;
pub mod events;
pub mod mutation;
pub mod range;
pub mod serialize;
pub mod storage;
pub mod token_list;
pub mod traversal;
pub mod ui_events;
pub mod url_params;

pub use abort::{AbortController, AbortListenerId, AbortReason, AbortSignal};
pub use event_loop::{
    DEFAULT_MAX_MICROTASKS_PER_CHECKPOINT, EventLoop, MicrotaskDrainReport, RafId, RafReport,
    TIMER_MIN_CLAMPED_DELAY_MS, TIMER_NESTING_CLAMP_THRESHOLD, TaskId, TaskSource, TimerId,
    TurnReport,
};
pub use event_source::{EventStreamError, EventStreamLimits, EventStreamParser, StreamEvent};
pub use events::{
    DispatchError, Event, EventPathEntry, EventPhase, EventRegistry, EventTargetId, ListenerId,
    ListenerOptions, MAX_DISPATCH_DEPTH, MAX_PROPAGATION_PATH_LEN, build_event_path, composed_path,
};
pub use mutation::{
    CharacterDataError, MutationDelivery, MutationObserverError, MutationObserverId,
    MutationObserverInit, MutationObserverOptions, MutationObservers, MutationRecord,
    MutationRecordType, NotifyRound, TreeHooks, TreeMutationError,
};
pub use range::{BoundaryPoint, LiveRanges, Range, RangeError, RangeId};
pub use serialize::{
    SerializeError, SerializeOptions, serialize_children, serialize_children_with_shadow,
    serialize_children_with_shadow_options, serialize_node, serialize_shadow_root,
};
pub use storage::{
    DEFAULT_GLOBAL_BUDGET_BYTES, DEFAULT_QUOTA_BYTES, StorageArea, StorageChange, StorageError,
    StorageIoError, StorageManager, utf16_byte_len, validate_origin,
};
pub use token_list::{DomTokenList, TokenListError};
pub use traversal::{
    FilterAbort, FilterResult, NodeFilter, NodeIterator, NodeIteratorId, NodeIterators, TreeWalker,
};
pub use ui_events::{
    CustomEventData, EventInit, EventPayload, FocusEventData, HostValue, InputEventData,
    KeyboardEventData, Modifiers, MouseEventData, UiEventData, UiEventKind, ui_event_init,
};
pub use url_params::UrlSearchParams;
