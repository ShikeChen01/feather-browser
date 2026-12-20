# Feather Engine

A small, clean-room Rust browser engine built from web specifications and **optimized for low-RAM AI agent workloads** across **Windows, Linux, and macOS**.

Feather's engine implements the core web platform that AI agents rely on — HTML5, DOM, Shadow DOM, CSS/Flex/Grid, Canvas 2D, SVG, Forms, Fetch/Cookies/CORS, ECMAScript (**98.25% `test262`**), Chromium-aligned CDP (including `Fetch.*` interception, `Emulation.*` overrides, `Runtime.callFunctionOn`/`awaitPromise`, `Page.setDocumentContent`, and zero-dependency `Page.printToPDF`), and OS-level process sandboxing — inside a compact **28-crate** Cargo workspace (`engine/crates/*`) using **~14.9 MB for 1 headless tab** and **~58.9 MB for 10 tabs**.

For the full pipeline walkthrough, JavaScript engine internals, and exact 28-crate dependency map, see [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md).

---

## Native Cross-Platform Support (Windows, Linux & macOS)

All 28 crates build and run natively on **Windows, Linux, and macOS**, powering `--engine feather --headless` and the official **37-tool** cross-platform MCP server in [`../mcp/`](../mcp/):
- **20 of the 28 crates are `#![forbid(unsafe_code)]`** — and the entire engine workspace uses only **one** external runtime crate (`unicode-id-start`).
- **All 8 thin OS-leaf crates** (`wincrypto`, `encoding`, `icu`, `net`, `media`, `gfx`, `sandbox`, `viewer`) ship native backends on Windows, Linux (`dlopen` + `seccomp-bpf` + `memfd_create`), and macOS (CommonCrypto + `libicucore` + `libcurl` + CoreGraphics/CoreText/ImageIO + Seatbelt).

See **[`../docs/LINUX_PORT.md`](../docs/LINUX_PORT.md)** for full details on Linux and macOS platform backends and runtime libraries.

---

## Architectural Footprint

Measured from public mirrors (`tools/chromium-size.mjs`, raw numbers in `../docs/results/2026-11-24-chromium-size.json`): Chromium, V8, and Skia hold roughly 32 million lines of code (plus 23 million lines of tests). Most of that weight is desktop browser chrome, mobile/ChromeOS targets, a 4-tier optimizing JIT, a GPU compositor process, media/WebRTC stacks, and reimplementations of networking/crypto/text services the OS already provides.

Feather keeps its footprint tiny by:
1. **Delegating OS primitives to 8 thin leaf crates** (TLS/HTTP, crypto/CSPRNG, system ICU/text shaping, 2D painting, OS sandboxing) instead of bundling multi-million-line C++ dependencies.
2. **Staying JIT-free and GPU-process-free**, which eliminates RWX code caches and ~100–200 MB GPU overhead while enabling strict W^X / Arbitrary Code Guard (ACG) and `seccomp-bpf` / Seatbelt sandboxing.
3. **Arena-first memory layout** — `u32`-indexed flat arenas, interned names, 32-byte DOM nodes, 8-byte NaN-boxed JS values, lazy function compilation, and incremental GC.

---

## Engineering Rules

- **Clean-room core, minimal dependencies.** Core web-platform crates (`dom`, `html`, `xml`, `css`, `style`, `layout`, `js`, `runtime`, `cdp`, etc.) are written in safe Rust (`#![forbid(unsafe_code)]`) with no third-party parser, layout, or JS engine crates. Cryptography and TLS are delegated to OS libraries, never rolled from scratch.
- **Measured by public conformance suites.** Conformance suites live read-only under `conformance/` (pinned commits in `conformance/suites.json`, fetched via `node conformance/fetch.mjs`).
- **Never panic on untrusted web input.** Any byte sequence from the network or IPC must produce a typed result or error — never an unhandled panic or stack overflow.
- **Memory first.** Compact arena storage, bounded caches, and explicit resource caps on every stage of the pipeline.

---

## Workspace Crates (28)

### Core Safe-Rust Crates (`#![forbid(unsafe_code)]` — 20 Crates)

| Crate | Platforms | Role | Measured By |
| --- | --- | --- | --- |
| `crates/dom` | Win / Linux / macOS | Arena-backed DOM tree (32-byte nodes, `u32` IDs, interned `Atom` names) | Unit & size assertions; `html` / `xml` / `runtime` suites |
| `crates/html` | Win / Linux / macOS | WHATWG HTML5 tokenizer and tree builder | `html5lib-tests` tokenizer (99.90%) & tree builder (99.78%) |
| `crates/xml` | Win / Linux / macOS | Non-validating XML 1.0 + Namespaces parser for XHTML/SVG | W3C `xmlts20130923` (100%); 10,501 WPT `.xht` pages |
| `crates/css` | Win / Linux / macOS | CSS Syntax Level 3, `An+B`, Selectors Level 4, CSS Color 3–5 | `css-parsing-tests` (8,366 / 8,366); Selectors 4 tests |
| `crates/url` | Win / Linux / macOS | WHATWG URL parser, IP/host parser, UTS #46 IDNA + Punycode + NFC | WPT `wpt-url` (`urltestdata`, `IdnaTestV2`, `toascii`, setters) |
| `crates/style` | Win / Linux / macOS | Selector matching, CSS cascade (layers, `@media`, `@supports`, nesting, quirks) | WPT/Selectors 4 (632/632); 95/95 CSS 2.1 properties; WPT CSS2 census (99.73%) |
| `crates/forms` | Win / Linux / macOS | HTML5 form controls, text editing, constraint validation, submission | Unit & runtime form tests |
| `crates/webcore` | Win / Linux / macOS | DOM events, event loop, `MutationObserver`, `Range`, traversal, `URLSearchParams`, `WebStorage`, `AbortSignal` | WPT `dom` & storage suites |
| `crates/regexp` | Win / Linux / macOS | ECMA-262 regex compiler & bounded explicit-stack VM (`u`, `v`, Annex B, Unicode 17) | Differential vs Node/V8 (17,798 / 17,799; 100% harvested test262) |
| `crates/bigint` | Win / Linux / macOS | Arbitrary-precision signed integers for JS `BigInt` | Differential vs Node/V8 (61,338 / 61,338 = 100%) |
| `crates/date` | Win / Linux / macOS | Pure-function ECMA-262 `Date` calendar math & parsing over `TimeZone` trait | Differential vs Node/V8 (45,942 / 46,028; 100% harvested test262) |
| `crates/cdp` | Win / Linux / macOS | Chrome DevTools Protocol HTTP & RFC 6455 WebSocket server with concurrent interception dispatch | CDP integration & probe suites |
| `crates/security` | Win / Linux / macOS | CSP Level 3, SRI, Referrer Policy, Mixed Content | WPT CSP / SRI subtests |
| `crates/js` | Win / Linux / macOS | ECMA-262 lexer, parser, register-bytecode VM, lazy built-ins, `Promise`/`async`/modules/`Temporal`/`Intl`, timezone/locale overrides, incremental GC | **`test262`: 52,860 / 53,801 (98.25%)**, 0 crashes; `intl402` 99.26% |
| `crates/fetch` | Win / Linux / macOS | RFC 6265 cookies (with CDP cookie CRUD), RFC 9111 memory-bounded HTTP cache, CORS, Fetch orchestrator | WPT `fetch` / `xhr` / `websockets` subtests |
| `crates/canvas` | Win / Linux / macOS | Clean-room HTML5 Canvas 2D rendering context + pure-Rust PNG/zlib encoding | WPT `html/canvas` (element & offscreen) |
| `crates/layout` | Win / Linux / macOS | CSS box tree, block/inline/float/table/flex/grid/writing-modes layout, bidi, Appendix E display lists | WPT CSS2 reftests (**5,635 / 5,828**); flex/grid/writing-modes reftests |
| `crates/svg` | Win / Linux / macOS | SVG DOM, styling, and 2D rendering | WPT SVG reftests |
| `crates/runtime` | Win / Linux / macOS | Web IDL DOM bindings (135+ interfaces), Shadow DOM, Custom Elements, script loading, CDP RemoteObject registry, geolocation/media emulation, event loop, timers, animations | WPT testharness (`dom`, `cssom`, `fetch`, `xhr`, `canvas`, `forms`), E2E tests |
| `crates/reftest` | Win / Linux / macOS | WPT reference test runner and Chrome `getBoundingClientRect` box oracle | Drives CSS2 / flex / grid / SVG conformance suites |

### Thin Platform-Leaf Crates (8 Crates — Native Windows, Linux & macOS Backends)

| Crate | Windows Backend | Linux Backend | macOS Backend |
| --- | --- | --- | --- |
| `crates/wincrypto` | Windows CNG (`bcrypt.dll`) | `dlopen` OpenSSL `libcrypto` + `getrandom` | CommonCrypto (`libSystem`) |
| `crates/encoding` | `kernel32` `MultiByteToWideChar` (`os.rs`) | POSIX `iconv` (`os.rs`) | POSIX `iconv` (`os.rs`) |
| `crates/icu` | System32 `icu.dll` | `dlopen` `libicuuc` / `libicui18n` | `dlopen` `/usr/lib/libicucore.A.dylib` |
| `crates/net` | WinHTTP (HTTP/2 & WebSocket) | `dlopen` `libcurl` + POSIX TLS/WS | `dlopen` `libcurl` + POSIX TLS/WS |
| `crates/media` | Windows Media Foundation + WASAPI | Pure-Rust WAV decoder + headless sink | Pure-Rust WAV decoder + headless sink |
| `crates/gfx` | DirectWrite, Direct2D, WIC | `dlopen` Cairo, FreeType, Fontconfig, HarfBuzz, libjpeg, libwebp, zlib | CoreGraphics, CoreText, ImageIO |
| `crates/sandbox` | AppContainer + Low-IL + ACG + Win32k lockdown + Job Object | `seccomp-bpf` + namespaces + `PR_SET_PDEATHSIG` + `memfd_create` | Seatbelt (`sandbox_init`) + POSIX shm |
| `crates/viewer` | Broker, `--content-worker`, CDP, PDF 1.4, `--png`, Win32 `--window` | Broker, `--content-worker`, CDP, PDF 1.4, `--png`, `/proc` memory | Broker, `--content-worker`, CDP, PDF 1.4, `--png`, `proc_pidinfo`/Mach memory |

---

## Quick Test Commands

```bash
# On Linux, macOS, or Windows — run native engine & viewer tests:
cd engine
cargo build -p feather-sandbox --example sandbox_probe
cargo test \
  -p feather-wincrypto -p feather-icu -p feather-net -p feather-fetch \
  -p feather-cdp -p feather-security -p feather-media -p feather-svg \
  -p feather-sandbox -p feather-runtime -p feather-viewer
cargo test -p feather-encoding --lib
cargo test -p feather-canvas --lib --test canvas_suite
cargo test -p feather-gfx --lib --test deferred --test l5b --test layers --test pixels --test scaled

# Fetch external conformance suites (WPT, test262, html5lib, Ahem.ttf):
node conformance/fetch.mjs
```

## Adding a Crate

Every directory under `crates/` is a workspace member, so create `src/lib.rs` and `Cargo.toml` together before running `cargo`.
