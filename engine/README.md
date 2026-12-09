# Feather engine

Feather's own browser engine, written from the specifications in Rust, with C++ for the Windows platform layer. It is separate from the Feather shell in the parent folder, which still renders with WebView2 until this engine can take over.

For a guided tour of the pipeline, page-load walkthrough, JavaScript engine internals, and crate dependency diagrams, see [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md).

## Why it can be much smaller than Chromium

Measured from the public mirrors on 2026-11-24 (`tools/chromium-size.mjs`, raw numbers in `docs/results`): Chromium, V8 and Skia together hold about 32 million lines of code and 23 million lines of tests. Of the code, roughly 5 million lines are the web engine itself (Blink 2.9M, V8 2.2M). The rest is browser features (`chrome/browser` and `components`, 7.7M), other platforms (iOS, Android, ChromeOS, 3M), bundled libraries, a UI toolkit, and Chromium's own versions of things an operating system already provides.

This engine targets Windows only and uses what Windows provides: DirectWrite for text, Direct2D for drawing, WinHTTP for the network, the Windows imaging and media components for images and video. What it must build itself is the web platform: HTML, CSS, the DOM, layout, and a JavaScript engine.

## Rules

- **Own code.** No parser, layout or JavaScript-engine crates. Small data-only crates (Unicode tables) and `serde_json` for reading test files are fine. Cryptography and TLS are never written here; they come from Windows.
- **Measured by public suites.** Every crate has a conformance harness that prints a pass rate. A feature is done when the suite says so, not before.
- **Never panic on input.** Any byte sequence from the network must produce a result or an error value.
- **Memory first.** Trees are arenas indexed by `u32` ids, names are interned, tokens and nodes are compact. No reference-counted cell per node.
- **Suites are read-only.** `conformance/` holds other projects' test data, fetched by `node conformance/fetch.mjs` at pinned commits.

## Crates

| Crate | Does | Measured by |
| --- | --- | --- |
| `crates/dom` | Arena-backed document tree (32-byte nodes, 32-bit ids, interned names) | unit and size assertions; used by `html`, `xml`, `style`, `layout` |
| `crates/html` | WHATWG HTML tokenizer and tree builder producing a `feather-dom` tree | html5lib tokenizer and tree-construction suites (and WPT copy) |
| `crates/xml` | Non-validating XML 1.0 + Namespaces parser for XHTML pages, building the same document tree | W3C XML Conformance Test Suite (`xmlts20130923`); 10,501 CSS2 `.xht` pages |
| `crates/css` | CSS Syntax Level 3 tokenizer and parser, `An+B`, Selectors Level 4, CSS Color 3–5 | `css-parsing-tests` (all 23 files); Selectors 4 parser tests |
| `crates/url` | WHATWG URL parser, host/IP parser, own UTS #46 IDNA + Punycode + NFC, setters | web-platform-tests `wpt-url` (`urltestdata.json`, `IdnaTestV2.json`, `toascii.json`, setters) |
| `crates/encoding` | WHATWG encoding labels, HTML/XML sniffing, and decoding (Windows code pages for CJK) | html5lib `encoding/*.dat`; web-platform-tests labels and single-byte tables |
| `crates/net` | Blocking HTTP and HTTPS fetching (C++ over WinHTTP) | its own tests against a local HTTP server |
| `crates/gfx` | Text measurement, font loading, image decoding, and 2D drawing (C++ over DirectWrite, Direct2D, WIC) | pixel-probing tests (`tests/pixels.rs`); exact Ahem and loaded-font tests (`tests/fonts.rs`) |
| `crates/style` | Selector matching, CSS cascade (layers, `@media`, `@supports`, nesting, quirks), computed styles | 632 transcribed WPT/Selectors 4 cases; all 95 non-aural CSS 2.1 properties; WPT CSS2 declaration census |
| `crates/layout` | CSS 2.1 box tree, block/inline/float/table/positioned layout, bidi, and Appendix E display lists | WPT CSS2 reference tests (5,634 / 5,828 counted passes on 2026-11-25); Chrome 159 box oracle (7,518 / 7,768 pages within 1 px) |
| `crates/viewer` | Address in, picture or window out: fetch, decode, HTML/XML parse, page scripts (through `crates/runtime`), stylesheets with `@import`, web fonts, styles, pictures, layout, paint, and Win32 scrolling window (`--window`), CDP with a real `Runtime.evaluate` | local HTTP and `file:` tests; all 7,768 CSS2 reference test pages load |
| `crates/runtime` | JavaScript in pages: table-driven Web IDL bindings (135 interfaces: DOM, events, HTML elements, collections, `CSSStyleDeclaration`, ranges, traversal, `MutationObserver`, `URL`, storage, `Window`), one lazily made wrapper per node (42.5 bytes), parser-driven `<script>` with `defer` / `async` / `document.write`, the event loop with timers and animation frames, per-task time limits | 24 end-to-end tests; WPT testharness runner `examples/wpt.rs`: `dom/` 4,611 / 8,364 subtests (55.1%), `html/semantics/forms` 1,237 / 4,828 (25.6%), 0 crashes (2026-11-29) |
| `crates/reftest` | Runs WPT CSS2 reference tests (`run`) and compares element trees and bounding boxes against Chrome (`chrome`, `boxes`) | 5,634 / 5,828 counted CSS2 passes (0 crashes); 7,768 / 7,768 element trees and 7,518 / 7,768 pages' boxes match Chrome 159 (2026-11-25) |
| `crates/js` | JavaScript engine: lexer, parser, register-bytecode compiler, interpreter, mark-and-sweep heap, lazy built-ins, host hooks for embedders (`DESIGN.md`; runs pages through `crates/runtime`) | `test262-parser-tests`; `test262` (parse 53,534 / 53,801; stage 1a runtime 20,056 / 53,801 = 37.28%, 0 crashes, 2026-11-25; stage 1b in progress) |
| `crates/regexp` | ECMA-262 regular-expression compiler and bounded explicit-stack backtracking VM (Annex B, `u`, `v`, Unicode 17.0.0) | differential harness against Node v24.15.0 (V8 13.6) on 17,799 harvested test262, targeted, and fuzzed cases |
| `crates/bigint` | Arbitrary-precision signed integers implementing JavaScript `BigInt` arithmetic, bitwise ops, and conversions | differential harness against Node v24.15.0 (V8 13.6) on 61,338 cases |
| `crates/date` | Pure-function JavaScript `Date` calendar math, setters, ISO + legacy parsing, and formatting over a `TimeZone` trait | differential harness against Node v24.15.0 (V8 13.6) on 46,028 cases across 4 time zones |

In progress: stage 1b of the JavaScript standard library in `crates/js` (finishing the core built-ins and wiring `crates/regexp`, `crates/bigint`, and `crates/date`). Next: JavaScript stage 2 (classes, generators, `Proxy`, `Map`, `Set`), on-demand scaled image decoding and memory comparisons in `crates/viewer`, JavaScript stage 3 (`Promise`, async, modules), and flex layout.

## Adding a crate

Every folder under `crates/` is a workspace member, so a folder without a valid `Cargo.toml`, or a `Cargo.toml` without `src/lib.rs`, stops cargo for everybody. Create `src/lib.rs` and the manifest together, before anything else.

## Running

```
node conformance/fetch.mjs
cargo test -p <crate> --target-dir target/<crate>
```

Each crate's README says how to run its conformance harness and what it scores.
