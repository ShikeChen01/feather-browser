# `feather-runtime`

JavaScript in web pages. It joins `feather-js` (the interpreter), `feather-dom` (the tree), `feather-webcore` (the event loop, mutation observers, ranges, serialization, `URLSearchParams`, storage), `feather-html` (the parser, which now stops at each `</script>`) and `feather-style` (selectors for `querySelector` and `matches`). `#![forbid(unsafe_code)]`, no third-party crates.

```rust
use feather_runtime::{Runtime, RuntimeOptions};
let mut rt = Runtime::new(RuntimeOptions::default(), None)?;       // None: no external scripts
let mut doc = rt.parse_document("<p id=x>hi</p><script>x.textContent = 'bye'</script>");
rt.finish_parsing(&mut doc);                                       // defer scripts, DOMContentLoaded, queues load
rt.run_until_idle(&mut doc, Duration::from_secs(1));              // tasks and timers that are due
rt.run_animation_frame(&mut doc);                                  // rAF callbacks
let e = rt.evaluate(&mut doc, "document.body.innerHTML");          // DevTools' Runtime.evaluate
let p = PointerInput { target: Some(node), client_x: 10.0, client_y: 20.0, ..PointerInput::default() };
rt.pointer_down(&mut doc, &p); rt.pointer_up(&mut doc, &p);         // the user's click, as DOM events
let sent = rt.take_submission();                                   // a form the page sent
```

A runtime costs memory before any script runs: the realm, the 135 interfaces and the prelude are about 1.1 MB (722 KB of JS heap). An embedder that parsed a page without one, because nothing in it can run script, makes one later with `Runtime::attach(options, loader, forms)`: the document is taken as complete (`readyState` `complete`, `load` already fired) and keeps the given form state. The viewer does this for DevTools' `Runtime.evaluate`.

The document belongs to the embedder; every call that runs script takes `&mut Document` and lends it to the host for the call. External scripts come through a `ScriptLoader` (blocking `fetch(url) -> Result<String, String>`).

## What is there

- **Bindings are tables** (`binding.rs`). Each Web IDL interface is one `static Interface`: name, parent, constructor, attributes (getter/setter natives), reflected content attributes (string, boolean, long, unsigned long, enumerated, URL, with their defaults), operations, constants and statics. `install` builds every prototype and interface object from the tables (with `Symbol.toStringTag`, `length` and `name`). 135 interfaces come from the tables:
  - `EventTarget`, `Event`, `CustomEvent`, `UIEvent`, `MouseEvent`, `PointerEvent`, `WheelEvent`, `KeyboardEvent`, `FocusEvent`, `InputEvent`, `CompositionEvent`, `ErrorEvent`, `PromiseRejectionEvent`, `HashChangeEvent`, `PopStateEvent`, `PageTransitionEvent`, `MessageEvent`, `ProgressEvent`, `BeforeUnloadEvent`, `SubmitEvent`, `FormDataEvent`, `ToggleEvent` (dictionary members from one member table; `pageX` / `offsetX` / `x` derived; `getModifierState` with every `EventModifierInit` modifier; `initMouseEvent` / `initKeyboardEvent`), `ValidityState`.
  - `Node`, `Document`, `XMLDocument`, `DocumentFragment`, `DocumentType`, `CharacterData`, `Text`, `CDATASection`, `Comment`, `ProcessingInstruction`, `Attr`, `Element`, `HTMLElement` and the HTML element interfaces (anchor, area, audio/video/media, base, body, br, button, canvas, data, datalist, details, dialog, div, dl, embed, fieldset, font, form, frameset, head, heading, hr, html, iframe, img, input, label, legend, li, link, map, menu, meta, meter, object, ol, optgroup, option, output, p, param, picture, pre, progress, quote, script, select, slot, source, span, style, table and its parts, template, textarea, time, title, track, ul, unknown), `SVGElement`, `SVGGraphicsElement`, `SVGSVGElement`, `MathMLElement`.
  - `NodeList`, `HTMLCollection`, `HTMLFormControlsCollection`, `HTMLOptionsCollection`, `HTMLAllCollection`, `RadioNodeList` (live where the standard says, cached by the document's mutation epoch), `NamedNodeMap`, `DOMTokenList`, `DOMStringMap`, `CSSStyleDeclaration` (camel-case and dashed accessors for every property `feather-style` knows), `Storage`. Indexed and named properties are Proxy objects over one shared native handler.
  - `AbstractRange`, `Range`, `StaticRange`, `NodeIterator`, `TreeWalker`, `NodeFilter`, `MutationObserver`, `MutationRecord`, `DOMImplementation`, `URL`, `URLSearchParams`.
  - `Window` (`window`, `self`, `globalThis`, `frames`, `top`, `parent`, `document`, `location` (read; `hash` writes fire `hashchange`; other navigation is reported to the embedder), `navigator`, `history` (`pushState` same-origin), `screen`, `performance`, `console`, `setTimeout` / `setInterval` / `clear*`, `queueMicrotask`, `requestAnimationFrame` / `cancelAnimationFrame`, `postMessage` (to itself), `getComputedStyle` (inline styles only), `matchMedia` (never matches), `atob` / `btoa`, `reportError`, `structuredClone`, `localStorage` / `sessionStorage`, named access to elements by `id` / `name` through a `WindowProperties` proxy, every `on*` event handler attribute).
  - In JavaScript (`prelude.rs`): `DOMException`, `FormData` (strings; built from a form's entry list), `AbortController` / `AbortSignal` (`abort`, `timeout`, `any`, `throwIfAborted`), `Image` / `Option` / `Audio`, the collections' iterators, `customElements` (registry only), `crypto.getRandomValues` / `randomUUID` (not cryptographic).
- **Wrappers**: one JS object per DOM node, made the first time script sees the node, kept in a table by `NodeId`. The host traces them through `feather-js`'s host hooks: wrappers of nodes in the document are roots; the wrappers of a detached tree form one group (an ephemeron: if script holds any, all live, since the tree can be walked from it); dead entries are dropped after each collection. **42.5 bytes per wrapper** (23.9 in the JS heap: a host object with its data word; 18.6 in the wrapper table), measured by `tests/runtime.rs::bytes_per_wrapper` (`--nocapture`) over 20,000 nodes.
- **Events**: dispatch is the runtime's own (DOM §2.9: capture, target, bubble, `once`, `passive`, `signal`, `handleEvent`, `stopImmediatePropagation`, the window at the end of the path except for `load`). Handler content attributes are compiled when first needed, with the element, form and document in scope; setting the attribute again replaces the handler. Uncaught exceptions go to `window.onerror` / `error` listeners as an `ErrorEvent`, and, if not handled, to the console and `Runtime::errors()`; nothing in a page can crash the engine.
- **Scripts in the parser** (HTML §4.12.1, §8.1.3): classic inline and `src` scripts; parser-blocking scripts run at their end tag; `defer` scripts run in order after parsing, before `DOMContentLoaded`; `async` and script-inserted scripts run in later tasks; `type` / `language` checks (modules are reported, not run; `nomodule` is skipped); `document.currentScript`; `load` / `error` at external scripts; `readystatechange`, `DOMContentLoaded`, `load` and `pageshow`. `document.write` / `writeln` from a parser-inserted script insert at that point of the input (the parser restarts over written text + rest; scripts written this way run too), capped at 4 MiB per page; after parsing it is ignored (no implicit `document.open`).
- **The event loop** is `feather-webcore`'s `EventLoop`: script and load tasks on the DOM manipulation source, timers (nested-timer clamping comes from webcore), animation frames. Microtasks are `feather-js`'s job queue, drained after every task and callback. Every script, task and callback runs under a deadline (`RuntimeOptions::task_time`, default 2 s) and the heap cap; a page that loops forever is stopped, reported, and the page goes on with its next script or task.
- **The user's input** (`input.rs`, UI Events, Pointer Events, HTML): `Runtime::pointer_move` / `pointer_down` / `pointer_up` / `wheel` / `key_down` / `key_up` / `text_input` / `scrolled` take what the embedder hit-tested and fire trusted events in the standards' order. The pointer: `pointerover` / `pointerenter` then `mouseover` / `mouseenter` (outer to inner) and the `out` / `leave` ones (inner to outer) with `relatedTarget`, `pointermove` / `mousemove` (`movementX/Y`); `pointerdown`, `mousedown` (a canceled `pointerdown` holds back the mouse events), then focus moves to the nearest focusable ancestor unless `mousedown` was canceled; `pointerup`, `mouseup`, and `click` at the nearest common ancestor of press and release (not at disabled controls), `dblclick` after a second click within 500 ms (`detail` counts), `auxclick` for other buttons and `contextmenu` for the secondary one. Coordinates (`client`, `page`, `screen`, `offset`), `button` / `buttons`, modifiers. A hovered element taken out of the document hands the pointer to its ancestors still there. Wheel: `wheel` (`prevented` tells the embedder not to scroll; listeners on the window, document, `html` and `body` are passive by default); `scroll` in a task after the embedder scrolled. Keys: `keydown` at the focused element or the body (`key`, `code`, `location`, `repeat`, `keyCode`), then the default action unless canceled: Tab / Shift+Tab focus order, Escape, editing keys in text fields with `beforeinput` (cancelable) and `input`, Enter (`keypress`, implicit submission, a new line in a textarea), Space and Enter on buttons, checkboxes and links (Space clicks on `keyup`), arrows on selects and ranges; `text_input` fires `keypress`, `beforeinput`, the insertion and `input` (nothing after a canceled `keydown`). `RuntimeOptions::automation` adds `__featherAutomation` for test drivers.
- **Forms** (`forms.rs`): values, checkedness, selected options and focus live in a `feather_forms::FormState` that the embedder paints from (`Runtime::forms`, `swap_forms`), so a value set by script shows in the control and what the user types is what script reads. Value sanitization per input type (numbers, dates, colors as CSS colors), checkedness kept per element as HTML does (a radio taken out of its group keeps its state), customizable-select option lists. Activation behavior (DOM 2.9): one activation target per click, legacy pre-activation (a checkbox is ticked while its `click` is dispatched and unticked again if canceled; `input` and `change` otherwise), links (a fragment changes the URL and fires `hashchange`; other addresses go to `take_navigation_request`), submit and reset buttons, labels (focus or click their control, not when the click was on interactive content inside), `<summary>`. `element.focus()` / `blur()` / `click()` with `focus` / `blur` / `focusin` / `focusout` and `relatedTarget`, `change` when an edited field loses focus. The submission algorithm: `submit()` (no validation, no event) and `requestSubmit()` (the submitter checks, interactive validation with `invalid` events and focus on the first invalid control, `SubmitEvent.submitter`), `reset`; the result comes out through `Runtime::take_submission`. Constraint validation: `willValidate`, `validity`, `validationMessage`, `checkValidity`, `reportValidity`, `setCustomValidity` (`tooLong` / `tooShort` only after the user typed).
- `innerHTML` / `outerHTML` / `insertAdjacentHTML` / `createContextualFragment` set through `feather-html`'s fragment parser; scripts so inserted are marked as started and do not run, as in browsers.

## Tests and scores

```
bash target/cargo-locked.sh test -p feather-runtime --target-dir target/runtime -j 2
bash target/cargo-locked.sh run -p feather-runtime --release --example wpt --target-dir target/runtime -j 2 -- dom --threads 2 --name dom
bash target/cargo-locked.sh run -p feather-runtime --release --example wpt --target-dir target/runtime -j 2 -- dom --threads 2 --name dom --compare target/runtime/wpt/dom.baseline-w4b2.status.txt
bash target/cargo-locked.sh run -p feather-runtime --release --example wpt --target-dir target/runtime -j 2 -- html/semantics/forms --threads 2 --name html-forms --compare target/runtime/wpt/html-forms.baseline-w4b2.status.txt
bash target/cargo-locked.sh run -p feather-runtime --release --example wpt --target-dir target/runtime -j 2 -- uievents --threads 2 --name uievents --compare target/runtime/wpt/uievents.before.status.txt
```

`tests/runtime.rs`: 40 end-to-end tests (script order, `document.write`, timers / microtasks / frames, errors and `onerror`, endless loops stopped, deep recursion, wrapper identity across collections, `innerHTML`, event phases, handler attributes, mutation observers, live collections, `style`, `URL` / `AbortController` / storage, interface objects, ten hostile pages, bytes per wrapper; and the user's input: the order of pointer, mouse, focus, key and input events, boundary events with `relatedTarget`, coordinates and modifiers, `auxclick` / `contextmenu` / `dblclick`, and default actions canceled: a checkbox unticked again, a link not followed, focus kept on a canceled `mousedown`, nothing typed after a canceled `keydown` or `beforeinput`, a canceled `submit`, passive wheel listeners that cannot cancel).

`examples/wpt.rs` is a testharness.js runner over the real pipeline. Each test file (`.html` with `testharness.js`, or `.any.js` / `.window.js` wrapped in a page with its `META: script`s) is loaded from the WPT checkout (`http://web-platform.test:8000/<path>` maps to `conformance/wpt-features/<path>`, `.sub.` files get the usual substitutions), parsed with scripting on and run until testharness.js completes. `/resources/testharnessreport.js` is replaced by a reporter that keeps the results; the harness runs with `explicit_timeout` and the runner calls `timeout()` when the page has nothing left to do or its time (6 s, ×3 for `timeout=long`) is up. `/resources/testdriver-vendor.js` is replaced too: `test_driver.click`, `send_keys` and `Actions` sequences (pointer, key and wheel sources) become trusted input through `__featherAutomation`. There is no layout in the runner, so a pointer moved to an element is over that element, and one moved to viewport coordinates is over the body. It prints per-directory and total scores and writes `target/runtime/wpt/<name>.status.txt` (`pass|fail|timeout|notrun|error|crash <file> :: <subtest>`); `--compare <status file>` lists newly passing subtests and regressions (and exits 1 on a regression).

WPT at the `wpt-features` commit (`8c17480ec903`), 2026-11-29, `--threads 2`:

| run | files passing entirely | subtests passing | timed out | crashes | time |
| --- | --- | --- | --- | --- | --- |
| `dom` (697 files) | 251 | **4,611 / 8,364 (55.13%)** | 83 | 0 | 26 s |
| `html/semantics/forms` (523 files) | 76 | **1,237 / 4,828 (25.62%)** | 89 | 0 | 3 s |

After the user's input and forms (W4b2), same commit and day:

| run | files passing entirely | subtests passing | timed out | crashes | time |
| --- | --- | --- | --- | --- | --- |
| `dom` | 265 | **4,746 / 8,364 (56.74%)**, 0 regressions | 81 | 0 | 74 s |
| `html/semantics/forms` | 157 | **2,306 / 4,833 (47.71%)** | 64 | 0 | 6 s |
| `uievents` (69 files) | 39 (from 7) | **172 / 258 (66.67%)** (from 68 / 240, 28.33%) | 4 | 0 | 4 s |

The one forms subtest that passed before and fails now, `color.html` "Valid color: AccentColor", passed by accident: `input.value` echoed the string it was given and `getComputedStyle` returned the same unresolved string; system colors are not resolved yet.

| `dom/` folder | subtests |
| --- | --- |
| `collections` | 60 / 60 (100%) |
| `lists` | 185 / 189 (97.9%) |
| `abort` | 29 / 37 (78.4%) |
| `traversal` | 47 / 61 (77.0%) |
| `nodes` | 3,756 / 6,248 (60.1%) |
| `events` | 395 / 679 (58.2%); `scrolling` 4 / 86, `non-cancelable-when-passive` 9 / 53 |
| `ranges` | 34 / 158 (21.5%) |
| `nodes/moveBefore`, `observable/tentative`, `ranges/tentative` | 3 / 186, 0 / 242, 0 / 189 |

`target/runtime/wpt/dom.baseline.status.txt` and `html-forms.status.txt` are the status files of these runs. What the failures are, by message (`--verbose`): about 1,150 dom subtests need a second document (`document.implementation.createHTMLDocument` / `createDocument`, `DOMParser`, `<iframe>` documents; 488 of them read `iframe.contentDocument.documentElement`), 103 Shadow DOM, 134 the tentative `Observable`, about 450 the tentative processing-instruction attributes; forms mostly lack constraint validation (`checkValidity`, `validity`), selection APIs of text fields and form submission through script.

## Not done yet

- **Only one document per runtime.** `createHTMLDocument`, `createDocument`, `DOMParser`, `XMLSerializer`, `<iframe>` / `contentDocument` / `contentWindow`, `document.open()` and cloning or adopting into another document throw `NotSupportedError`. This is the largest WPT gap; the host's tables are keyed by `NodeId` of the one `Document`.
- Shadow DOM, custom element upgrades, `Observable`, `XPath`, `CSSOM` (`sheet`, `cssRules`, `CSS.*`; `getComputedStyle` returns the inline style), layout-dependent APIs (`getBoundingClientRect`, `offset*`, scrolling return zeros), `fetch` / `XMLHttpRequest` / WebSockets (task W3b), module scripts, `import()`, workers.
- `document.write` after parsing (it should `document.open()` the document) is ignored.
- Input: no touch or pen, no pointer capture (`setPointerCapture`), no `click` from `accesskey`, no drag and drop, no composition (IME) events, no `selectionchange`; `selectionStart` / `setSelectionRange` are not tied to the editor's caret; `FormData` holds no files; `scroll` is fired for the viewport and the scroll containers the viewer scrolls, but `scrollTop` / `scrollTo` are not wired to them.
- `script-src` CSP and SRI for scripts; scripts' `charset`; `crossorigin`; `blocking=render`.
- Timer nesting clamps and rAF timing follow `feather-webcore`; `requestAnimationFrame` runs when the embedder asks (`run_animation_frame`), at most one frame per call.
