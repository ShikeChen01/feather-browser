# Feather engine architecture

Feather's browser engine is a from-scratch web engine written in Rust, with small C++ bindings for the Windows platform APIs (WinHTTP, DirectWrite, Direct2D, WIC, and Win32 windows). It is built as a standalone Cargo workspace of 16 crates under `engine/crates/`, separate from the Feather shell in the parent folder.

Every crate except the five that call Windows (`gfx`, `net`, `encoding`, `viewer`, `reftest`) is `#![forbid(unsafe_code)]`. The engine stores trees and heaps in compact `u32`-indexed arenas instead of per-node reference-counted pointers, and is measured against public conformance suites.

## Pipeline overview

This diagram shows how a web address turns into pixels on screen or in a PNG, which crate performs each stage, and where the standalone JavaScript engine sits beside the page pipeline.

```mermaid
flowchart TD
    fetch["Resolve URL and fetch bytes<br/>crates/url and crates/net"] --> decode["Sniff encoding and decode text<br/>crates/encoding"]
    decode --> parse["Parse HTML or XML<br/>crates/html and crates/xml"]
    parse --> dom["Document tree<br/>crates/dom"]
    dom --> css["Parse stylesheets<br/>crates/css"]
    dom --> cascade["Match selectors and cascade<br/>crates/style"]
    css --> cascade
    cascade --> layout["Box tree and CSS layout<br/>crates/layout"]
    layout --> paint["Measure text and rasterise<br/>crates/gfx"]
    paint --> out["Window or PNG output<br/>crates/viewer"]
    js["JavaScript engine - not wired into pages yet<br/>crates/js"] -. planned .-> dom
```

`crates/viewer` drives the whole sequence from address to picture, fetching linked stylesheets, web fonts, and images along the way. `crates/js` (with its helper crates `crates/regexp`, `crates/bigint`, and `crates/date`) is developed and tested standalone via test262 and is not yet hooked into the HTML parser or DOM.

## Life of a page load

This sequence diagram shows how `crates/viewer` coordinates `load` and `render` across the engine crates when opening a page.

```mermaid
sequenceDiagram
    participant V as viewer
    participant N as url and net
    participant E as encoding
    participant P as html or xml and dom
    participant C as css
    participant S as style
    participant L as layout
    participant G as gfx

    V->>N: Parse address and fetch document bytes
    N-->>V: Final URL, media type, charset, body
    V->>E: Sniff encoding and decode to UTF-8
    E-->>V: Decoded text
    V->>P: Parse HTML or XML into Document arena
    P-->>V: Document tree
    V->>N: Fetch linked and imported CSS and fonts
    V->>C: Parse inline, linked, and imported sheets
    C-->>V: Parsed Stylesheet arenas
    V->>G: Register fetched web fonts in FontLibrary
    V->>S: Compute styles with font metrics and base URL
    S-->>V: Shared ComputedStyle table
    V->>N: Fetch image files referenced by DOM and styles
    V->>G: Decode images via WIC
    V->>L: Build boxes, lay out lines, emit display list
    L->>G: Measure text runs and font metrics
    L-->>V: Reusable laid-out Page
    V->>G: Paint display list to Surface and present or save PNG
```

Walking through the code step by step (`crates/viewer/src/lib.rs`, `render.rs`, `images.rs`, `window.rs`, and `main.rs`):

1. **Resolve the address and fetch bytes (`crates/url`, `crates/net`, `crates/viewer`).** The CLI turns a local path into a `file:///` URL with `address_of_file`, then `feather_viewer::load` parses the address using `feather_url::Url::parse`. For `http:` and `https:`, `feather_net::Client::get` executes a blocking GET through WinHTTP (handling TLS, HTTP/2, proxies, redirects, and gzip/deflate). `crates/viewer/src/resource.rs` (`fetch`) also handles `data:` URLs and local `file:` reads while blocking remote UNC shares and forbidding network pages from reading local files.
2. **Choose syntax, detect encoding, and decode (`crates/encoding`, `crates/xml`, `crates/viewer`).** `Syntax::for_media_type` picks HTML or XML strictly from the server's media type (or file extension for local files), never by sniffing content. Inside `parse_page`, HTML documents go through `feather_encoding::decode_html` (BOM, HTTP `charset`, `<meta>` prescan, valid UTF-8 check, windows-1252 fallback), while XML documents combine `feather_xml::detect_encoding` with `feather_encoding::sniff_xml` and `Encoding::decode`.
3. **Build the document tree (`crates/html`, `crates/xml`, `crates/dom`).** HTML text is parsed by `feather_html::parse_document`; XHTML/XML text is parsed by `feather_xml::parse_document_with` with `strict_entities: true` (keeping the partial tree up to the first fatal error in `Parsed::xml_error`). Both produce the same `feather_dom::Document`: a flat vector of 32-byte nodes addressed by 32-bit `NodeId`s, with interned `Atom` names and shared text and attribute buffers. `base_url` resolves any `<base href>` against the post-redirect URL.
4. **Collect, fetch, and parse stylesheets (`crates/css`, `crates/style`, `crates/viewer`).** `load` walks the document in tree order for `<?xml-stylesheet?>` instructions (XML only), `<style>` elements, and `<link rel=stylesheet>` elements. Linked sheets are fetched up to six at a time (`FETCHES_AT_ONCE = 6` via `fetch_all_from`), decoded with `decode_css`, and parsed by `feather_css::parse_stylesheet` into a `Stylesheet`. `SheetLoader` inspects `feather_style::imports` and `feather_style::supports` to fetch `@import` rules recursively (capped at `MAX_LINKED_SHEETS = 64` and `MAX_IMPORT_DEPTH = 8`, ignoring cycles) and places imported sheets before their importer.
5. **Fetch needed web fonts (`crates/viewer`).** `fetch_fonts` scans top-level `@font-face` rules via `fonts::font_faces`, builds a `CharacterBlocks` bitset of the characters present in the document's text, and fetches the first usable source of each needed face (up to `MAX_FONT_FILES = 32`, six at a time). `load` finishes here and returns a `feather_viewer::Page`.
6. **Register fonts and run the style cascade (`crates/gfx`, `crates/style`, `crates/viewer`).** `feather_viewer::render` creates a thread-local `feather_gfx::FontLibrary` and registers every `LoadedFont` via `FontLibrary::add_bytes_as`. It filters sheets whose outer `<link>` or `@import` media queries fail (`Sheet::style_ref`) and calls `feather_style::compute_with`, supplying a `FontMetrics` callback over `FontLibrary` (for `ex` and `ch`) and the document base URL (for `url()` resolution). The result is a deduplicated `feather_style::Styles` table mapping each `NodeId` to a shared `ComputedStyle`.
7. **Fetch and decode images (`crates/viewer`, `crates/gfx`).** Because CSS properties (`background-image`, `list-style-image`, `content: url()`) as well as HTML elements (`img`, `embed`, `input type=image`, `object`) name images, `PageImages::load` runs right after style computation. It fetches up to `MAX_IMAGES = 256` unique files (six at a time, capped at 32 MiB each) and decodes them with `feather_gfx::Image::decode` through WIC.
8. **Build boxes, lay out, and record a display list (`crates/layout`, `crates/gfx`).** `feather_layout::layout` takes an `Input` holding the document, styles, viewport, `FontLibrary`, and `PageImages`. `build.rs` walks the DOM without recursion to construct the box tree, generate anonymous boxes and pseudo-elements (`::before`, `::after`, `::first-letter`, `::first-line`, list markers), collapse whitespace, and measure words via `feather_gfx::Font::measure`. `layout.rs`, `inline.rs`, `table.rs`, `floats.rs`, `replaced.rs`, and `bidi.rs` place every box and line (spilling deep trees onto a sized helper thread), and `paint.rs` builds a flat Appendix E display list. The temporary box tree is dropped, leaving a reusable `feather_layout::Page`.
9. **Paint and present (`crates/layout`, `crates/gfx`, `crates/viewer`).** `render` creates a `feather_gfx::Surface` for the viewport and scale factor and calls `Page::paint(&mut surface, scroll)`, which snaps coordinates to device pixels and draws via Direct2D. In CLI mode `main.rs` prints statistics and optionally calls `Surface::save_png`; in `--window` mode `window::show` opens a Win32 `Window` (`native/window.cpp`) and blits with `Surface::present`. Scrolling only re-runs `Page::paint` on the cached `Page`; resizing or DPI changes re-run `render`.

## The JavaScript engine inside

This diagram shows how JavaScript source text flows through the parser, register-bytecode compiler, interpreter, garbage-collected heap, lazy built-ins, and the three standalone helper crates.

```mermaid
flowchart TD
    source["JS source text"] --> parse["Lexer and parser<br/>crates/js src/lexer and src/parser"]
    parse --> compile["Scope pass and bytecode compiler<br/>crates/js src/compile"]
    compile --> vm["Register VM loop<br/>crates/js src/vm"]
    vm <--> heap["Heap and mark-sweep GC<br/>crates/js src/heap"]
    vm <--> builtins["Lazy built-in library<br/>crates/js src/builtins"]
    builtins --> regexp["Regex compiler and VM<br/>crates/regexp"]
    builtins --> bigint["Arbitrary-precision integers<br/>crates/bigint"]
    builtins --> date["Date calendar math and parsing<br/>crates/date"]
```

All four JavaScript crates are `#![forbid(unsafe_code)]`. There is no JIT compiler: values are 8-byte NaN-boxed numbers, heap objects are referenced by `u32` index plus `u16` generation, and the virtual machine is a plain `match` loop over register bytecode (`crates/js/DESIGN.md`). Keeping the engine JIT-free avoids writable-and-executable memory so content processes can enable Windows Arbitrary Code Guard.

- **Lexer and parser (`crates/js/src/lexer.rs`, `src/parser/`).** `parse_script`, `parse_module`, `parse_eval`, and `parse_function_parts` turn source text into a `Program` backed by a flat `Vec<Node>` (24 bytes per `Node`, `u32` `NodeId`, WTF-8 `Atom` interner). Left-deep operator, member, and call chains are parsed iteratively; recursive nesting is capped at `MAX_NESTING_DEPTH = 2500`, spilling from the caller's stack (160 KiB budget) onto a 32 MiB worker thread if needed.
- **Bytecode compiler (`crates/js/src/compile/`, `src/bytecode.rs`).** `compile_script` runs two passes: `scope.rs` resolves bindings into registers, captured environment slots, global lookups, or dynamic `eval`/`with` lookups (handling hoisting, TDZ, per-iteration `let`, and Annex B block functions), and the emitter writes immutable, thread-shareable `Script` bytecode of 32-bit register instructions (with optional 32-bit extension words). The syntax tree is dropped after compilation.
- **Interpreter (`crates/js/src/vm/`).** An `Agent` owns one heap, register file, frame stack, and realms; callers enter through `Cx` (`agent.cx(&mut host)`). Script-to-script calls push explicit 56-byte `Frame`s onto a `Vec` instead of recursing on the Rust stack. Default per-agent `Limits` cap script frames at 10,000, total registers at 1,000,000, native re-entry at 400 / 640 KiB, string length at `2^28` code units, and heap size at 256 MiB, alongside an optional instruction budget, deadline, and atomic stop flag.
- **Heap and garbage collector (`crates/js/src/heap/`).** Objects are 16-byte `ObjRec` records referencing shape transition trees (`shape.rs`, falling back to dictionary mode at 32 properties), power-of-two `SlotStore` blocks, and dense or sparse element storage. Environments, closures, iterators, and accessor pairs are also `ObjRec` records with internal slots, alongside tables for strings (1-byte Latin-1 or 2-byte UTF-16 flat buffers plus concatenation ropes), symbols, `BigInt` values, and compiled `Regex` instances. The collector (`gc.rs`) is precise, non-moving stop-the-world mark-and-sweep driven by an explicit worklist at bytecode safepoints; stale references are caught by generation checks and terminate the script rather than corrupting memory.
- **Built-in library (`crates/js/src/builtins/`).** Built-ins are plain Rust functions (`NativeSpec`) written against `Cx` and created lazily at two levels: global properties start as lazy intrinsic markers, and prototype methods are created on first access (an idle realm starts at 4.7 KB of heap per `DESIGN.md` §14). The built-in modules include `object`, `function`, `error`, `array`, `string`, `math`, `json`, `primitives` (`Number`, `Boolean`, `Symbol`, `Reflect`), `global`, and the newly wired `regexp`, `bigint`, and `date` modules.
- **Helper crates.** Three zero-dependency, `#![forbid(unsafe_code)]` crates implement the heavy standalone specifications and are linked by `crates/js`:
  - `crates/regexp` (`feather-regexp`): ECMA-262 regular expression parser, bytecode compiler, and explicit-stack backtracking VM on UTF-16 (`&[u16]`) with a step budget and Unicode 17.0.0 property tables.
  - `crates/bigint` (`feather-bigint`): arbitrary-precision signed integers using `u64` limbs, schoolbook/Karatsuba multiplication, Knuth Algorithm D division, exact `f64`/radix conversions, and a `2^30`-bit size cap.
  - `crates/date` (`feather-date`): pure-function ECMA-262 calendar arithmetic, getters, setters, strict ISO + legacy date parsing, and string formatting parameterized by a caller-supplied `TimeZone` trait (`crates/js/src/builtins/date.rs` provides system time and Windows registry timezone rules under `#[cfg(windows)]`, falling back to UTC on other platforms).

## Crate dependency graph

Dependencies below are read directly from `cargo metadata --no-deps` (`Cargo.toml` normal `[dependencies]`, excluding dev-dependencies). The workspace splits cleanly into two disconnected dependency graphs: the page rendering stack (12 crates) and the JavaScript engine (4 crates).

This diagram shows the normal dependencies among the ten core page-pipeline library crates, highlighting the ones that call Windows APIs directly or transitively.

```mermaid
flowchart TD
    classDef win fill:#fde8e8,stroke:#c53030,color:#1a202c

    html["HTML parser<br/>crates/html"] --> dom["Document tree<br/>crates/dom"]
    xml["XML parser<br/>crates/xml"] --> dom
    xml --> html
    cascade["Style cascade<br/>crates/style"] --> css["CSS parser<br/>crates/css"]
    cascade --> dom
    cascade --> url["URL parser<br/>crates/url"]
    layout["CSS layout<br/>crates/layout"] --> dom
    layout --> cascade
    layout --> gfx["Graphics and text<br/>crates/gfx"]
    net["HTTP client<br/>crates/net"]
    encoding["Character encodings<br/>crates/encoding"]

    class gfx,net,encoding,layout win
```

This diagram shows the two top-level Windows binaries (`viewer` and `reftest`) above the ten page libraries, beside the portable JavaScript crate group (`reftest` also depends directly on `dom`, `gfx`, and `net`, listed in the table below).

```mermaid
flowchart TD
    classDef win fill:#fde8e8,stroke:#c53030,color:#1a202c

    subgraph tools["Viewer and test harness"]
        reftest["Reftest runner<br/>crates/reftest"] --> viewer["Page viewer<br/>crates/viewer"]
        viewer --> libs["All 10 page libraries above"]
    end

    subgraph jsgroup["JavaScript engine"]
        js["JS parser and VM<br/>crates/js"] --> regexp["RegExp engine<br/>crates/regexp"]
        js --> bigint["BigInt arithmetic<br/>crates/bigint"]
        js --> date["Date algorithms<br/>crates/date"]
    end

    class reftest,viewer win
```

Red-tinted boxes are **Windows-only** as currently written:

- **Direct Windows bindings (4 crates):** `crates/gfx` (C++ over DirectWrite, Direct2D, WIC, GDI), `crates/net` (C++ over WinHTTP), `crates/viewer` (C++ Win32 window plus `kernel32` process memory counters in `src/memory.rs`), and `crates/encoding` (`src/os.rs` unconditionally links `kernel32` for `MultiByteToWideChar` on the 7 CJK multi-byte encodings).
- **Windows-only through dependencies (2 crates):** `crates/layout` (depends on `crates/gfx`, though `layout` itself is `#![forbid(unsafe_code)]`) and `crates/reftest` (depends on `crates/viewer`, `crates/gfx`, `crates/net`).
- **Portable (10 crates):** `dom`, `html`, `xml`, `css`, `url`, `style`, `js`, `regexp`, `bigint`, `date`. All ten are `#![forbid(unsafe_code)]`; `crates/js` reads the Windows timezone registry only under `#[cfg(windows)]` and falls back to UTC elsewhere.

Exact workspace and external dependencies from `cargo metadata --no-deps`:

| Crate | Platform | Workspace `[dependencies]` | External runtime / build deps |
| --- | --- | --- | --- |
| `crates/dom` | Portable | none | none |
| `crates/html` | Portable | `feather-dom` | none (`serde_json` dev) |
| `crates/xml` | Portable | `feather-dom`, `feather-html` | none |
| `crates/css` | Portable | none | none (`serde_json` dev) |
| `crates/url` | Portable | none | none (`serde_json` dev) |
| `crates/encoding` | Windows-only | none (`kernel32` FFI in `os.rs`) | none (`serde_json` dev) |
| `crates/net` | Windows-only | none | `cc` (build) |
| `crates/gfx` | Windows-only | none | `cc` (build) |
| `crates/style` | Portable | `feather-css`, `feather-dom`, `feather-url` | none (`serde_json` + engine crates dev) |
| `crates/layout` | Windows-only | `feather-dom`, `feather-gfx`, `feather-style` | none (`net`, `reftest`, `viewer` dev) |
| `crates/viewer` | Windows-only | all 10 page libraries above | `cc` (build) |
| `crates/reftest` | Windows-only | `feather-dom`, `feather-gfx`, `feather-net`, `feather-viewer` | none |
| `crates/regexp` | Portable | none | none |
| `crates/bigint` | Portable | none | none |
| `crates/date` | Portable | none | none |
| `crates/js` | Portable | `feather-bigint`, `feather-date`, `feather-regexp` | `unicode-id-start` |

## How it is tested

Conformance suites are pinned at fixed commits in `engine/conformance/suites.json`, fetched by `node conformance/fetch.mjs`, and treated as read-only. Every score below is taken from the crate READMEs or `engine/target/agy-status.md` (with the recorded date).

| Crate | Public suite or oracle | Recorded result | Date / source |
| --- | --- | --- | --- |
| `crates/dom` | Unit and size assertions; exercised by `html` and `xml` suites | `Node` 32 B, `Attribute` 16 B, `NodeId`/`Atom` 4 B | 2026-11-25 (`crates/dom/README.md`, `AGY.md`) |
| `crates/html` | `html5lib-tests` tokenizer; `html5lib-tests-tree` tree construction (scripting off) | Tokenizer 6,817 / 6,824 (99.90%; 6,801 with error lists); tree 1,780 / 1,784 (99.78%; 1,911 / 1,911 on WPT copy) | 2026-11-24 (`crates/html/README.md`) |
| `crates/xml` | W3C XML Conformance Test Suite (`xmlts20130923`); WPT CSS2 `.xht` pages | 1,727 / 1,727 (100%) applicable non-validating tests; 10,501 / 10,501 `.xht` pages parse | 2026-11-24 (`crates/xml/README.md`) |
| `crates/css` | `css-parsing-tests` (23 JSON files); Selectors 4 tests | 264 / 264 required, 41 / 41 optional syntax/bytes, 8,061 / 8,061 color (8,366 / 8,366 total); 486 selector assertions | Verified by 2026-11-25 (`crates/css/README.md`, `AGY.md`) |
| `crates/url` | WPT `wpt-url` (`urltestdata`, `toascii`, `IdnaTestV2`, setters, percent-encoding) | `urltestdata` 904 / 904, `toascii` 87 / 87, `IdnaTestV2` 2,675 / 2,675, setters 284 / 284, stripping 290 / 290, UTF-8 percent 7 / 7 | Verified by 2026-11-25 (`crates/url/README.md`, `AGY.md`) |
| `crates/encoding` | `html5lib-tests` `encoding/*.dat`; WPT `encodings.js` and `single-byte-decoder.js` | 82 / 82 sniffing, 228 / 228 labels (40 encodings), 27 / 27 single-byte tables (3,456 bytes) | Verified by 2026-11-25 (`crates/encoding/README.md`, `AGY.md`) |
| `crates/net` | Local HTTP test server (`tests/local.rs`) | 12 local tests (plus 2 ignored internet tests) | Verified by 2026-11-25 (`crates/net/README.md`, `AGY.md`) |
| `crates/gfx` | Pixel probes (`tests/pixels.rs`) and exact Ahem/loaded-font tests (`tests/fonts.rs`) | Exact pixel match on Ahem and loaded fonts; ~2,900 corrupt image + ~5,600 mutated font fuzz checks | Verified by 2026-11-25 (`crates/gfx/README.md`, `AGY.md`) |
| `crates/style` | Transcribed WPT/Selectors 4 cases; CSS 2.1 Appendix F table; WPT CSS2 declaration census | 632 / 632 selectors; 95 / 95 non-aural CSS 2.1 properties (783 / 783 values); 76,263 / 76,466 (99.73%) non-invalid CSS2 declarations | 2026-11-25 (`crates/style/README.md`) |
| `crates/layout` and `crates/reftest` | WPT CSS2 reference tests (`feather-reftest run`); Chrome 159 `getBoundingClientRect` oracle (`feather-reftest boxes`) | 5,634 / 5,828 (96.67%) counted reftest passes, 0 crashes; Chrome 159 boxes within 1 px on 7,518 / 7,768 pages (96.8%), 60,092 / 61,640 boxes (97.5%), 7,768 / 7,768 identical element trees | 2026-11-25 (`crates/layout/README.md`, re-run by coordinator) |
| `crates/viewer` | Local HTTP and `file:` integration tests; `feather-reftest load` | Local server and file-mode suites pass; all 7,768 CSS2 test pages load | Verified by 2026-11-25 (`crates/viewer/README.md`, `AGY.md`) |
| `crates/js` | `test262-parser-tests`; `test262` (parse phase and interpreter) | Parser: 1,983 / 1,983 pass, 720 / 729 fail, 663 / 668 early; test262 parse 53,534 / 53,801 (99.50%); test262 interp stage 1a 20,056 / 53,801 (37.28%), 0 crashes (stage 1b library slices in progress) | 2026-11-25 (`crates/js/README.md`) and 2026-11-26 (`target/agy-status.md`) |
| `crates/regexp` | Differential tests vs Node v24.15.0 (V8 13.6) on harvested test262 + targeted + fuzzed patterns | 17,798 / 17,799 (99.994%) vs V8 interpreter; 14,591 / 14,591 (100%) harvested test262 cases | Verified by 2026-11-25 (`crates/regexp/README.md`, `AGY.md`) |
| `crates/bigint` | Differential tests vs Node v24.15.0 (V8 13.6) | 61,338 / 61,338 (100.0000%), 0 disagreements | 2026-11-25 (`crates/bigint/README.md`) |
| `crates/date` | Differential tests vs Node v24.15.0 (V8 13.6) across 4 time zones | 45,942 / 46,028 (99.8132%), including 712 / 712 (100%) harvested test262 cases | 2026-11-25 (`crates/date/README.md`) |

Why `feather-reftest boxes` exists alongside `feather-reftest run`: a reference test passes when a test page and its reference page draw identically, which can happen if an engine draws both pages wrong in the same way (or draws nothing, which `feather-reftest` already disqualifies as `FLAT`). `feather-reftest chrome` loads all 7,768 pages in headless Chrome for Testing and records every element's tag name and `getBoundingClientRect()`; `feather-reftest boxes` then renders the same pages in Feather and checks both element tree order and every box position within 1 CSS pixel.

## Glossary

- **Ahem**: A test font used across CSS reference tests where every glyph is a solid square 1 em wide with a 0.8 em ascent and 0.2 em descent, making line height and box placement verifiable to the exact pixel.
- **Arena**: A flat `Vec<T>` that owns all records of a tree or heap, indexed by 32-bit integer IDs (`NodeId`, `BoxId`, `ObjRef`) instead of individual heap allocations or `Rc`/`RefCell`. Dropping the arena frees everything at once.
- **Box tree**: The tree of CSS formatting boxes (block, inline, anonymous, table, list marker, pseudo-element) built from the DOM and computed styles by `crates/layout` before line breaking and positioning.
- **Cascade**: The CSS algorithm in `crates/style` that combines user-agent rules, HTML presentational hints, author stylesheets, layers, `!important`, specificity, and inline `style` attributes to pick the winning declaration for every property.
- **Display list**: A flat list of painting commands (rectangles, borders, tiled backgrounds, text runs, images, clips) sorted in CSS 2.1 Appendix E paint order so `crates/layout` can repaint a scrolled page without re-running layout.
- **Interning**: Storing each distinct string or name once in a shared table and referring to it everywhere by a compact integer ID (`Atom`, `StrId`, `Key`), so equality checks compare integers instead of bytes.
- **NaN-boxing**: Packing a JavaScript value into 8 bytes (`u64`) by storing ordinary IEEE 754 doubles directly and tagging integers, booleans, `null`/`undefined`, and heap handles inside unused quiet-NaN bit patterns.
- **Quirks mode**: A document compatibility mode triggered by missing or legacy HTML DOCTYPEs that activates historical rules such as unitless CSS lengths, hashless hex colors, and case-insensitive class/ID matching.
- **Reftest (reference test)**: A visual conformance test consisting of a test page and one or more reference pages that must render pixel-for-pixel identically (or differently for a mismatch test) in an 800x600 viewport.
- **Safepoint and rooting**: In `crates/js`, garbage collection runs only at bytecode instruction boundaries (safepoints). Native Rust functions that call back into script register live handles with `Cx::root` so the collector keeps them alive.
- **Shape (hidden class)**: A shared descriptor node in a transition tree recording which property names live at which slot offsets of a JavaScript object, so objects created the same way store only their values and no per-object key map.
- **test262**: TC39's official ECMAScript conformance suite (53,801 tests at the pinned commit), covering JavaScript parsing, early errors, runtime semantics, and the standard library.
- **WIC / DirectWrite / Direct2D**: The Windows system libraries wrapped by `crates/gfx` for image decoding/encoding (Windows Imaging Component), text shaping and font loading (DirectWrite), and 2D rasterisation (Direct2D).
