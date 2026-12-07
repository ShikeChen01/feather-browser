# `feather-webcore`

The script-independent core of the web platform over a `feather_dom::Document`: events, the event loop, mutation observers, ranges, traversal, serialization, `URLSearchParams`, `EventSource` parsing, storage and abort signals. `#![forbid(unsafe_code)]`; depends only on `feather-dom`, `feather-url` and `std`.

Everything is plain data addressed by ids (`NodeId`, `EventTargetId`, `ListenerId`, `MutationObserverId`, `RangeId`, `NodeIteratorId`, `HostValue`), with no JavaScript types, so the JS binding (task W2b) can wrap it. Nothing recurses on the native stack over tree depth, and every queue, buffer and walk has a bound.

## Modules

- **`events`** (WHATWG DOM §2): `EventRegistry` with Capture → AtTarget → Bubble dispatch over the document, `once` / `passive` / `capture`, listener dedup, safe add/remove during dispatch, `load` not reaching `Window`, detached subtrees, fragments and template contents stopping at their root, and full Shadow DOM support:
  - `build_event_path(doc, target, composed, related_target) -> Vec<EventPathEntry>` and `composed_path(doc, current_target, path) -> Vec<NodeId>` implement WHATWG DOM §2.9 / §2.2 in O(depth): climbing through assigned `<slot>`s and shadow hosts, clamping `composed: false` at the target's shadow root, retargeting `event.target` and `relatedTarget` across shadow boundaries, stopping propagation when retargeted `target == relatedTarget`, and hiding closed shadow trees from outer `composedPath()` callers.
  - `EventRegistry::dispatch` uses this path directly (with zero extra per-step work when no closed shadow roots are on the path).
  - Re-entrant dispatch is capped at `MAX_DISPATCH_DEPTH = 64`.
  - **The event path has an explicit bound: `MAX_PROPAGATION_PATH_LEN = 65,536` entries** (target, ancestors, `Document`, `Window`). You can change it per registry with `set_max_path_len`. If a path would be longer, or the ancestor chain is longer than the document's node count (a cycle), `dispatch` returns `DispatchError::PathTooLong` before any listener runs. Paths used to be cut short without a word. If allocating the path fails, `dispatch` returns `DispatchError::OutOfMemory`.
- **`ui_events`**: typed payloads on `Event::payload`:
  - The payload types are `UiEventData` (`view`, `detail`), `MouseEventData` (screen, client and movement coordinates, `button`, `buttons`, `relatedTarget`, modifiers), `KeyboardEventData` (`key`, `code`, `location`, `repeat`, `isComposing`, legacy `charCode` / `keyCode`), `FocusEventData`, `InputEventData` (`data`, `isComposing`, `inputType`) and `CustomEventData`.
  - `CustomEvent.detail` is an opaque `HostValue` handle.
  - `Modifiers` implements `getModifierState`.
  - `ui_event_init(type)` gives the UI Events flags (bubbles, cancelable, composed) for trusted `click`, `mouse*`, `wheel`, `key*`, `focus` / `blur` / `focusin` / `focusout`, `beforeinput` and `input`.
- **`event_source`** (HTML §9.2.6): `EventStreamParser` is an incremental `text/event-stream` parser.
  - It handles UTF-8 sequences and CR LF pairs split across chunks, strips one leading BOM, accepts CR, LF and CR LF line ends, and implements comments and the `event` / `data` / `id` / `retry` fields. An `id` containing NUL is ignored, and `retry` is digits only.
  - "Dispatch the event" follows the standard, including updating the last event ID for an event without data and dropping the final LF from data. At end of stream (`finish`) an incomplete event is discarded.
  - Buffers are bounded by `EventStreamLimits` (1 MiB line, 16 MiB event data, 64 KiB `event` / `id`). When a limit is exceeded, the parser fails (the error is sticky) so the host can fail the connection.
  - `reset_for_reconnect` keeps the last event ID, as Chromium and Firefox do.
- **`mutation`** (DOM §4.3): `MutationObservers` holds observers, registered-observer lists and transient observers.
  - `observe()` validation and defaulting, `attributeFilter`, old values, and "queue a mutation record" all follow the standard.
  - Delivery uses a microtask flag (`take_microtask_request` / `schedule_microtask`). `begin_notify` and `next_delivery` deliver one observer at a time, so records that a callback causes for a later observer arrive in the same round, as the standard says. `drain_notifications` delivers everything at once.
  - Each observer's queue is capped at 65,536 records; records beyond the cap are dropped and counted.
  - Tree changes are made through recording wrappers: `insert_before`, `append_child`, `remove_child`, `replace_child`, `replace_all`, `set_attribute`, `remove_attribute`, `replace_data` (UTF-16 offsets), `set_character_data` and `split_text`.
  - The wrappers run the DOM §4.2.3 validity checks (pre-insert and replace) and produce the standard's records. Each wrapper has a `_hooked` form that takes `TreeHooks`.
- **`TreeHooks`** (in `mutation`): the live objects a mutation must update at the points the standard names (before remove, before insert, after replace data, split text). `LiveRanges`, `NodeIterators`, a `Range`, `()` and tuples implement it.
- **`range`** (DOM §5): `Range` with the boundary setters, `collapse`, `selectNode(Contents)`, `compareBoundaryPoints`, `comparePoint`, `isPointInRange`, `intersectsNode`, `commonAncestorContainer` and `toString`. It also has `deleteContents`, `cloneContents`, `extractContents`, `insertNode` and `surroundContents`, each in a plain form, an `_observed` form and a `_with` form that takes hooks.
  - Offsets inside text are UTF-16 code units.
  - The partially contained spines are walked iteratively, so the cost is O(depth + nodes).
  - `LiveRanges` (`RangeId` handles) keeps ranges live through the wrappers. `with_range` runs one range's mutating operation while the others follow.
- **`traversal`** (DOM §6): `NodeIterator`, `TreeWalker` (every navigation method), `whatToShow` masks, and filters passed per call (`FilterAbort` stands for a thrown exception). Every walk has a step budget.
  - `NodeIterators` (`NodeIteratorId` handles) runs the pre-remove steps through `TreeHooks`.
- **`token_list`** (DOM §7.1): `DomTokenList` is a short-lived view over `(element, attribute)`.
  - It implements the ordered-set parser, `add`, `remove`, `toggle(force)`, `replace` and `value`, with error checks that leave the list unchanged on failure.
  - The update steps do not create an absent attribute for an empty set.
  - `supports()` takes the supported tokens the caller passes in.
  - The `_observed` form records mutations.
- **`serialize`** (HTML §13.3): `innerHTML` / `outerHTML` and `getHTML({ serializableShadowRoots, shadowRoots })` serialization (`serialize_children_with_shadow`, `serialize_children_with_shadow_options`, `serialize_shadow_root`).
  - Escaping: `&`, U+00A0 and, in text, `<` / `>`. In attributes, `"` and, per the 2025 standard (on by default, like `feather-dom`), `<` / `>`.
  - It handles void elements, raw-text parents (including `noscript` with a scripting switch), template contents, declarative shadow roots (`<template shadowrootmode="open|closed" ...>`), attribute namespace prefixes, comments, processing instructions and doctypes.
  - It uses an explicit stack, caps output at 32 MiB, and detects template-contents / shadow-tree cycles.
- **`url_params`** (URL §5, §6): `UrlSearchParams` on top of `feather_url::form_urlencoded`, so there is one encoder for the engine.
  - It implements `append`, `delete(name, value)`, `get`, `getAll`, `has(name, value)`, `set`, a stable UTF-16 `sort`, `size` and the stringifier.
  - `from_url` / `update_url` link it to a `feather_url::Url` query; an empty list removes the query.
  - A list holds at most 2^20 pairs.
- **`event_loop`** (HTML §8.1.7, §8.6): `EventLoop<T>` with round-robin task sources, timers with the nesting clamp, microtask checkpoints with a runaway cap, and `requestAnimationFrame`.
- **`storage`** (HTML §11.2): origin-partitioned `StorageArea` / `StorageManager` with UTF-16 quota accounting (5 MiB/origin, 50 MiB global) and atomic on-disk profile persistence (`save_to_file`, `load_from_file`, `load_from_file_with_limits` with versioned magic header, FNV-1a checksum, temp-file write + rename, and pre-allocation quota/bounds checks against corrupt or hostile files).
- **`abort`** (DOM §3.1): `AbortController` / `AbortSignal`, including `AbortSignal::any`.

## Tests

Run from `engine/`:

```
cargo clippy -p feather-dom -p feather-webcore --all-targets --target-dir target/w5a -j 1 -- -D warnings
cargo test -p feather-dom -p feather-webcore --target-dir target/w5a -j 1 -- --test-threads=2
```

2026-12-07: **115 `feather-webcore` tests pass** (and 43 + 1 doctest in `feather-dom`), and clippy reports 0 warnings.

- 73 unit tests: `mutation` 16, `range` 15, `serialize` 9, `token_list` 8, `traversal` 8, `url_params` 8, `event_source` 6, `ui_events` 3.
- 42 integration tests: `events` 20, `event_loop` 9, `storage` 8, `abort` 5.

The deep-tree tests (10,000 levels for serialization, ranges and traversal; 65,534 levels for the event path bound) check that nothing recurses. A seeded random-bytes test checks the stream parser's bounds.

These are this crate's own tests, written from the specifications. No web-platform-tests run here yet.

## Not done

- **No WPT conformance run.** The `dom/ranges`, `dom/traversal`, `dom/nodes/MutationObserver-*`, `domparsing`, `url/urlsearchparams-*` and `eventsource` suites need a JS engine wired to these types (W2b). Until then, conformance is only what the unit tests check.
- **`feather-dom` sends no notifications.** Ranges stay live, node iterators get their pre-remove steps, and mutation records are queued only when the tree changes through the `MutationObservers` wrappers. A change made directly on a `Document` (the parser, other crates) updates nothing.
- **The host-including inclusive-ancestor check is partial.** It finds the template whose contents fragment is the insertion parent's root, but not a template further up a chain of nested template contents, because `feather-dom` keeps no link from a fragment to its host. A `template_host(fragment)` in `feather-dom` would fix this.
- **No `innerHTML` / `outerHTML` setters.** They need the HTML fragment parser (`feather-html`); this crate only serializes. `replace_all` is the tree half of those setters.
- **Some standard features are missing.**
  - `Node.normalize()`, and its live-range steps.
  - `StaticRange`, and `Range.getClientRects()` / `getBoundingClientRect()` (layout).
  - Selection.
  - Shadow DOM `slotchange` signal scheduling (event path, retargeting, `composed` clamping, and `composedPath()` closed-tree hiding are now implemented in `events`).
  - Composition, wheel and pointer payload types.
  - `InputEvent.dataTransfer` / `getTargetRanges()`.
  - `MouseEvent` `offsetX/Y` (needs layout; `pageX/Y` is derived from a scroll offset).
- **These are left to the host:**
  - The `EventSource` object itself (`readyState`, reconnect timing, `Last-Event-ID` headers, MIME checks).
  - Setting a `URLSearchParams` list from a URL that changed elsewhere.
  - The traversers' *active flag* against re-entrant filters.
- **Attribute records cover null-namespace attributes only.** Mutation-recording wrappers exist for those; namespaced attribute changes have to be queued with `queue_attribute` directly.
- **Storage host wiring & JS bindings.** Wiring `StorageManager::save_to_file`/`load_from_file` to the viewer profile path and the JS realm bindings for all of the above.
