# Feather Engine Architecture

Feather's browser engine is a compact, clean-room web engine written in Rust across **28 crates** in `engine/crates/`, engineered specifically for **low-RAM, OS-sandboxed AI agent workloads** with Chromium-aligned CDP and web-standard semantics across **Windows, Linux, and macOS**.

- **20 of the 28 crates are `#![forbid(unsafe_code)]`.**
- **Only 1 external runtime crate (`unicode-id-start`)** is used across the entire workspace.
- **All 8 thin platform-leaf crates** ship native Windows, Linux (`dlopen` + `seccomp-bpf` + `memfd_create`), and macOS (CommonCrypto + `libicucore` + `libcurl` + CoreGraphics/CoreText/ImageIO + Seatbelt) backends — see [`../../docs/LINUX_PORT.md`](../../docs/LINUX_PORT.md).
- Trees, styles, boxes, and JS heaps live in compact `u32`-indexed arenas instead of per-node reference-counted allocations.

---

## Process & Sandbox Topology (Rule of 2)

Feather enforces Chromium's **Rule of 2**: untrusted web bytes are parsed, laid out, painted, and executed inside a locked-down content worker process (`feather-viewer --content-worker`) that has **no direct network or filesystem capabilities**. All network fetches, cookies, storage, file uploads, request interception, and CDP requests pass through a trusted broker process.

```mermaid
flowchart LR
    AGENT["AI Agent / 37-Tool MCP Server<br/>(CDP over 127.0.0.1)"] --> BRK

    subgraph BRK["Trusted Broker Process (feather-viewer)"]
        CDP["Chromium-Aligned CDP Server + Fetch.* Interception + PDF 1.4<br/>crates/cdp + crates/viewer"]
        FETCH["Fetch · Cookies · Cache · CORS · Upload Validation<br/>crates/fetch + crates/net + crates/security"]
    end

    BRK <-->|"Framed IPC + Zero-Copy RGBA SharedFrameSlot<br/>(crates/sandbox)"| WKR

    subgraph WKR["OS-Sandboxed Content Worker (--content-worker)"]
        PARSE["Decode · HTML5 / XML · DOM<br/>encoding · html · xml · dom"]
        STYLE["CSS · Cascade · Layout · SVG · Canvas<br/>css · style · layout · svg · canvas · gfx"]
        SCRIPT["DOM Runtime & JS VM (No JIT / Strict W^X)<br/>webcore · forms · runtime · js · regexp · bigint · date · icu"]
        PARSE --> STYLE
        PARSE <--> SCRIPT
        SCRIPT <--> STYLE
    end
```

`crates/sandbox` isolates the content worker with native kernel enforcement on every OS:
- **Windows:** Zero-capability **AppContainer** + **Low-integrity restricted token** + **private desktop** + **Win32k lockdown** + **Arbitrary Code Guard (ACG)** + **no-child-process Job Object** with a memory cap and explicit handle allow-list.
- **Linux:** **`seccomp-bpf`** syscall filter (blocking `PROT_EXEC` RWX allocations, child process creation, and direct sockets) + namespaces + **`PR_SET_NO_NEW_PRIVS`** + **`PR_SET_PDEATHSIG(SIGKILL)`** + `RLIMIT_AS` + explicit FD allow-list + **`memfd_create`** zero-copy RGBA shared framebuffers.
- **macOS:** **Seatbelt (`sandbox_init`)** + `RLIMIT_AS` + explicit FD allow-list + POSIX shared memory framebuffers.

---

## Page Pipeline Overview

```mermaid
flowchart TD
    fetch["Resolve URL, check Fetch.* interception & CSP/CORS/blocklist & fetch bytes<br/>url · security · fetch · net"] --> decode["Sniff encoding & decode text<br/>encoding"]
    decode --> parse["Parse HTML5 or XML into Document arena<br/>html · xml · dom"]
    parse <--> runtime["Execute page scripts, timers, events, Shadow DOM, RemoteObjects & fetch()<br/>runtime · webcore · forms · js"]
    parse --> css["Parse stylesheets & @import graph<br/>css"]
    parse --> cascade["Match selectors, emulated media & compute styles<br/>style"]
    css --> cascade
    cascade --> layout["Box tree, Flex/Grid/CSS2 layout & Appendix E display list<br/>layout · svg · canvas"]
    layout --> paint["Measure text & rasterise off-screen RGBA surface<br/>gfx"]
    paint --> out["SharedFrameSlot / PNG screenshot / PDF 1.4 / CDP / Window<br/>viewer · cdp · sandbox"]
```

Walking through a page load in `crates/viewer`:

1. **Resolve, intercept, enforce policy, and fetch (`url`, `security`, `fetch`, `net`, `viewer`).** `feather_url::Url::parse` normalizes the URL; active CDP `Fetch.*` patterns can pause, continue, fulfill, or fail requests via the deadlock-free `FetchInterceptHub`; `feather_fetch` applies the domain blocklist, RFC 6265 cookies (with CDP cookie CRUD), RFC 9111 memory-bounded cache, CORS, and CSP/SRI checks (`crates/security`), delegating TLS/HTTP/2/proxies to `crates/net` (WinHTTP on Windows; `dlopen` `libcurl` on Linux & macOS).
2. **Decode text (`encoding`, `xml`).** Media type chooses HTML or XML strictly (no content sniffing). `feather_encoding` runs BOM, HTTP `charset`, and `<meta>` prescanning before decoding into UTF-8 (using `MultiByteToWideChar` on Windows and POSIX `iconv` on Unix for CJK code pages).
3. **Build DOM & run scripts (`html`, `xml`, `dom`, `webcore`, `forms`, `runtime`, `js`).** Both HTML5 and XML parsers populate a flat `feather_dom::Document` (32-byte nodes, 32-bit `NodeId`s, interned `Atom` names). `crates/runtime` wires 135+ Web IDL interfaces (DOM, events, Shadow DOM, Custom Elements, `MutationObserver`, `Range`, forms, `fetch`/`XHR`, `WebStorage`, `Canvas`, `CSSOM`, timers, `requestAnimationFrame`, History API, CDP RemoteObject registry, geolocation/media/timezone/locale overrides) into `crates/js`, driving parser-ordered `<script>`, `defer`, `async`, and headless event-loop wakes automatically.
4. **Stylesheets, fonts, images & cascade (`css`, `style`, `gfx`).** Inline, linked, and `@import` stylesheets are parsed into compact arenas; needed `@font-face` rules and DOM/CSS images are fetched and decoded; `feather_style` computes deduplicated `ComputedStyle` records honoring emulated media features (`prefers-color-scheme`, `print`, `prefers-reduced-motion`) with `StyleCache` preservation across CSS animations.
5. **Layout, paint & export (`layout`, `canvas`, `svg`, `gfx`, `viewer`).** `feather_layout` builds the formatting box tree (CSS 2.1 block/inline/float/table/positioned + Flexbox + Grid + writing modes + bidi), incorporates probed image metrics and loaded font metrics so `getBoundingClientRect` / `DOM.getBoxModel` match painted pixels, emits an Appendix E display list, and paints into an off-screen RGBA `Surface` for CDP PNG/JPEG screenshots, paginated zero-dependency PDF 1.4 export (`Page.printToPDF`), `SharedFrameSlot` transfer, PNG output, or (on Windows `--window`) Win32 presentation.

---

## The JavaScript Engine (`crates/js`)

```mermaid
flowchart TD
    source["JS source text"] --> parse["Lexer & parser<br/>crates/js src/lexer · src/parser"]
    parse --> compile["Scope pass & lazy register-bytecode compiler<br/>crates/js src/compile"]
    compile --> vm["Register VM loop + per-site inline caches<br/>crates/js src/vm"]
    vm <--> heap["NaN-boxed heap & incremental mark-sweep GC<br/>crates/js src/heap"]
    vm <--> builtins["Lazy ECMA-262 & ECMA-402 built-ins<br/>crates/js src/builtins"]
    builtins --> regexp["Regex compiler & VM<br/>crates/regexp"]
    builtins --> bigint["BigInt math<br/>crates/bigint"]
    builtins --> date["Date calendar math<br/>crates/date"]
    builtins --> icu["IANA timezones & Intl<br/>crates/icu"]
```

`crates/js`, `crates/regexp`, `crates/bigint`, and `crates/date` are all `#![forbid(unsafe_code)]`.

- **Intentionally JIT-free:** Values are 8-byte NaN-boxed `u64`s, heap handles use `(u32 index, u16 generation)`, and the VM executes 32-bit register bytecode with per-site inline caches and lazy function compilation (keeping 3.2 MB of real page scripts down to ~5 MB compiled instead of 16+ MB). Avoiding JIT eliminates RWX memory pages so the OS sandbox enforces **Arbitrary Code Guard (ACG)** / W^X unconditionally.
- **Bounded & memory-reclaiming:** Explicit call frames prevent Rust stack overflow; configurable frame, register, string, heap, and instruction budgets bound hostile scripts; empty object/string arena pages are returned to the OS after GC (shrinking retained heaps from 12.5 MB down to ~87 KB in retained-memory tests); heaps >= 4 MiB mark incrementally in ~1 ms slices.
- **Spec coverage & CDP overrides:** Implements ES stages 1–3, 5, 7 (`Temporal`), and 8 (`Intl`) — including classes, generators, `Proxy`/`Reflect`, `Promise`/`async`/`await`, ES modules + top-level `await`, `ArrayBuffer`/`TypedArray`/`Float16Array`, `WeakRef`, `Temporal`, `Intl`, and per-realm timezone/locale overrides (`Emulation.setTimezoneOverride` / `setLocaleOverride`) — passing **52,860 / 53,801 (`98.25%`)** of `test262` with **0 crashes** (`intl402`: **99.26%**).

---

## Complete 28-Crate Dependency & Platform Map

Extracted directly from `cargo metadata --no-deps --manifest-path engine/Cargo.toml`:

| Crate | Safety | Platforms | Workspace `[dependencies]` | External / Build Deps |
| --- | --- | --- | --- | --- |
| `feather-bigint` | `#![forbid(unsafe_code)]` | Win / Linux / macOS | none | none |
| `feather-css` | `#![forbid(unsafe_code)]` | Win / Linux / macOS | none | none |
| `feather-date` | `#![forbid(unsafe_code)]` | Win / Linux / macOS | none | none |
| `feather-dom` | `#![forbid(unsafe_code)]` | Win / Linux / macOS | none | none |
| `feather-forms` | `#![forbid(unsafe_code)]` | Win / Linux / macOS | `dom`, `regexp`, `url` | none |
| `feather-html` | `#![forbid(unsafe_code)]` | Win / Linux / macOS | `dom` | none |
| `feather-regexp` | `#![forbid(unsafe_code)]` | Win / Linux / macOS | none | none |
| `feather-style` | `#![forbid(unsafe_code)]` | Win / Linux / macOS | `css`, `dom`, `url` | none |
| `feather-url` | `#![forbid(unsafe_code)]` | Win / Linux / macOS | none | none |
| `feather-webcore` | `#![forbid(unsafe_code)]` | Win / Linux / macOS | `dom`, `url` | none |
| `feather-xml` | `#![forbid(unsafe_code)]` | Win / Linux / macOS | `dom`, `html` | none |
| `feather-cdp` | `#![forbid(unsafe_code)]` | Win / Linux / macOS | `wincrypto` | none |
| `feather-security` | `#![forbid(unsafe_code)]` | Win / Linux / macOS | `url`, `wincrypto` | none |
| `feather-js` | `#![forbid(unsafe_code)]` | Win / Linux / macOS | `bigint`, `date`, `icu`, `regexp` | `unicode-id-start` |
| `feather-fetch` | `#![forbid(unsafe_code)]` | Win / Linux / macOS | `net`, `security`, `url` | none |
| `feather-canvas` | `#![forbid(unsafe_code)]` | Win / Linux / macOS | `css`, `gfx` | none |
| `feather-layout` | `#![forbid(unsafe_code)]` | Win / Linux / macOS | `dom`, `forms`, `gfx`, `style` | none |
| `feather-svg` | `#![forbid(unsafe_code)]` | Win / Linux / macOS | `canvas`, `css`, `dom`, `gfx`, `style`, `xml` | none |
| `feather-runtime` | `#![forbid(unsafe_code)]` | Win / Linux / macOS | `canvas`, `css`, `dom`, `encoding`, `fetch`, `forms`, `gfx`, `html`, `js`, `media`, `security`, `style`, `url`, `webcore`, `wincrypto`, `xml` | none |
| `feather-reftest` | `#![forbid(unsafe_code)]` | Win / Linux / macOS | `dom`, `gfx`, `net`, `viewer` | none |
| `feather-wincrypto` | OS FFI (`unsafe`) | Win / Linux / macOS | none | `cc` (build) |
| `feather-encoding` | `os.rs` FFI (`unsafe`) | Win / Linux / macOS | none | none |
| `feather-icu` | OS FFI (`unsafe`) | Win / Linux / macOS | none | `cc` (build) |
| `feather-net` | OS FFI (`unsafe`) | Win / Linux / macOS | none | `cc` (build) |
| `feather-media` | OS FFI (`unsafe`) | Win / Linux / macOS | none | `cc` (build) |
| `feather-gfx` | OS FFI (`unsafe`) | Win / Linux / macOS | none | `cc` (build) |
| `feather-sandbox` | OS FFI (`unsafe`) | Win / Linux / macOS | none | `cc` (build) |
| `feather-viewer` | OS FFI (`unsafe`) | Win / Linux / macOS | `canvas`, `cdp`, `css`, `dom`, `encoding`, `fetch`, `forms`, `gfx`, `html`, `layout`, `net`, `runtime`, `sandbox`, `security`, `style`, `svg`, `url`, `webcore`, `xml` | `cc` (build) |

---

## Conformance & Verification Summary

Conformance suites are pinned in `engine/conformance/suites.json`, fetched with `node conformance/fetch.mjs`, and treated as read-only:

| Crate / Area | Public Suite / Oracle | Recorded Result |
| --- | --- | --- |
| `crates/js` | TC39 `test262` (runtime interpreter) | **52,860 / 53,801 (98.25%)**, 0 crashes (`intl402`: 3,369 / 3,394 = 99.26%; `Temporal`: 4,629 / 4,629 = 100%) |
| `crates/regexp` | Differential vs Node v24.15 (V8 13.6) | 17,798 / 17,799 (99.994%); 14,591 / 14,591 harvested test262 |
| `crates/bigint` | Differential vs Node v24.15 (V8 13.6) | 61,338 / 61,338 (100%) |
| `crates/date` | Differential vs Node v24.15 (V8 13.6) | 45,942 / 46,028 (99.81%); 712 / 712 harvested test262 |
| `crates/html` | `html5lib-tests` tokenizer & tree builder | Tokenizer 6,817 / 6,824 (99.90%); tree 1,780 / 1,784 (99.78%) |
| `crates/xml` | W3C `xmlts20130923`; WPT `.xht` pages | 1,727 / 1,727 (100%); 10,501 / 10,501 `.xht` pages |
| `crates/css` | `css-parsing-tests` (23 files) | 8,366 / 8,366 (100%) |
| `crates/url` | WPT `wpt-url` (`urltestdata`, `IdnaTestV2`, `toascii`, setters) | 100% across all tracked WPT URL tables |
| `crates/encoding` | `html5lib-tests` sniffing; WPT labels & single-byte tables | 82 / 82 sniffing; 228 / 228 labels; 27 / 27 single-byte tables |
| `crates/style` | WPT/Selectors 4; CSS 2.1 Appendix F; WPT CSS2 census | 632 / 632 selectors; 95 / 95 CSS 2.1 properties; 76,263 / 76,466 (99.73%) CSS2 declarations |
| `crates/layout` & `reftest` | WPT CSS2 / Flexbox / Grid / Writing Modes / SVG reftests; Chrome box oracle | **5,635 / 5,828** CSS2 reftests; 814 flexbox, 678 grid, 974 / 1,130 writing-modes, 312 / 554 SVG; 7,518 / 7,768 pages' boxes within 1 px of Chrome 159 |
| `crates/runtime` | WPT testharness (`dom`, `cssom`, `fetch`, `xhr`, `canvas`, `media`, `animations`) | 57,974+ DOM subtests, 2,167 fetch, 2,275 transitions, 1,499 canvas, 0 crashes |
| `crates/sandbox` | Kernel enforcement probe (`tests/sandbox.rs`) | Verified AppContainer/Low-IL/ACG/Win32k/Job Object on Windows and `seccomp-bpf`/namespaces/`memfd_create` on Linux + Seatbelt on macOS, zero-copy 1080p RGBA shared framebuffer |
| End-to-end headless + `mcp/` | Cross-platform CDP & 37-tool MCP verification | **14.9 MB** (1 tab) → **58.9 MB** (10 tabs), live Windows & Linux `--engine feather --headless` CDP checks (`Fetch.*`, `Emulation.*`, `Runtime.callFunctionOn`/`awaitPromise`, cookie CRUD, `setDocumentContent`, `printToPDF`, `captureScreenshot`), 37 cross-platform MCP tools |

---

## Glossary

- **Ahem**: A test font used across CSS reference tests where every glyph is a solid 1 em square (0.8 em ascent, 0.2 em descent) for exact pixel verification.
- **Arena**: A flat `Vec<T>` owning all records of a tree or heap, indexed by 32-bit integer IDs (`NodeId`, `BoxId`, `ObjRef`) instead of per-node `Rc`/`RefCell` allocations.
- **Arbitrary Code Guard (ACG)**: OS kernel mitigation disallowing dynamic RWX/RX executable memory allocation; enabled unconditionally because Feather's JS engine has no JIT.
- **Box tree**: The tree of CSS formatting boxes (block, inline, anonymous, table, flex, grid, list marker, pseudo-element) built by `crates/layout` before positioning.
- **Cascade**: The CSS algorithm in `crates/style` combining UA rules, layers, `@media`/`@supports`, `!important`, specificity, and inline styles into `ComputedStyle`.
- **Display list**: Flat list of paint commands sorted in CSS 2.1 Appendix E order so scrolled pages repaint without re-running layout.
- **Interning**: Storing each distinct string/tag/attribute name once in a shared table and comparing compact `u32` IDs (`Atom`, `StrId`).
- **NaN-boxing**: Packing every JavaScript value into 8 bytes (`u64`), storing IEEE 754 doubles directly and tagging integers, booleans, `null`/`undefined`, and heap handles in unused quiet-NaN bits.
- **Rule of 2**: Chromium's security invariant that no component may simultaneously process untrusted inputs, run unsafe/privileged code, and run without a sandbox.
- **Safepoint and rooting**: In `crates/js`, garbage collection runs only at bytecode instruction boundaries; native callbacks root live handles via `Cx::root`.
- **Shape (hidden class)**: Shared transition-tree node recording object property slot offsets so identically shaped objects need no per-object hash map.
- **test262**: TC39's official ECMAScript conformance suite (53,801 tests at the pinned commit).
