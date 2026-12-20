# Feather Engine

A small, clean-room Rust browser engine built from web specifications and **optimized for low-RAM AI agent workloads**.

Feather's engine is designed specifically for the core web platform that AI agents rely on — HTML5, DOM, Shadow DOM, CSS/Flex/Grid, Canvas 2D, SVG, Forms, Fetch/Cookies/CORS, ECMAScript (**98.25% `test262`**), Chrome-compatible CDP, and OS-level process sandboxing — inside a compact **~309k LOC / 28-crate** Cargo workspace (`engine/crates/*`) using **~14.9 MB for 1 headless tab** and **~58.9 MB for 10 tabs**. Focusing on agent-essential primitives (bytecode JS interpreter, lightweight 2D painting, OS networking) keeps memory usage minimal and sandboxing tight.

For the full pipeline walkthrough, JavaScript engine internals, and exact 28-crate dependency map, see [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md).

---

## Platform Support: Windows Today → Linux & macOS Next

Today, all 28 crates build and run end-to-end on **Windows** (powering `--engine feather --headless` and the official 31-tool MCP server in [`../mcp/`](../mcp/)).

Most AI agent workloads run on **Linux servers and Docker containers**, so native Linux/Docker support (with shared `#[cfg(unix)]` backends for macOS) is in active development:
- **20 of the 28 crates are `#![forbid(unsafe_code)]`** — and the entire 309k-LOC engine uses only **one** external runtime crate (`unicode-id-start`).
- **11 core crates already compile and pass tests on Linux and macOS today** with zero OS dependencies.
- **Only 8 thin OS-leaf crates** (`wincrypto`, `encoding`, `icu`, `net`, `gfx`, `media`, `sandbox`, `viewer`) currently bind to Windows APIs and are receiving native Unix/Linux/macOS backends.

See **[`../docs/LINUX_PORT.md`](../docs/LINUX_PORT.md)** for the concrete crate-by-crate porting plan.

---

## Architectural Footprint

Measured from public mirrors (`tools/chromium-size.mjs`, raw numbers in `../docs/results/2026-11-24-chromium-size.json`): Chromium, V8, and Skia hold roughly 32 million lines of code (plus 23 million lines of tests). Most of that weight is desktop browser chrome, mobile/ChromeOS targets, a 4-tier optimizing JIT, a GPU compositor process, media/WebRTC stacks, and reimplementations of networking/crypto/text services the OS already provides.

Feather keeps its footprint tiny by:
1. **Delegating OS primitives to thin leaf crates** (TLS/HTTP, crypto/CSPRNG, system ICU/text shaping, OS sandboxing) instead of bundling multi-million-line C++ dependencies.
2. **Staying JIT-free and GPU-process-free**, which eliminates RWX code caches and ~100–200 MB GPU overhead while enabling strict W^X / Arbitrary Code Guard (ACG) sandboxing.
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

| Crate | Portability Today | Role | Measured By |
| --- | --- | --- | --- |
| `crates/dom` | **Portable now** | Arena-backed DOM tree (32-byte nodes, `u32` IDs, interned `Atom` names) | Unit & size assertions; `html` / `xml` / `runtime` suites |
| `crates/html` | **Portable now** | WHATWG HTML5 tokenizer and tree builder | `html5lib-tests` tokenizer (99.90%) & tree builder (99.78%) |
| `crates/xml` | **Portable now** | Non-validating XML 1.0 + Namespaces parser for XHTML/SVG | W3C `xmlts20130923` (100%); 10,501 WPT `.xht` pages |
| `crates/css` | **Portable now** | CSS Syntax Level 3, `An+B`, Selectors Level 4, CSS Color 3–5 | `css-parsing-tests` (8,366 / 8,366); Selectors 4 tests |
| `crates/url` | **Portable now** | WHATWG URL parser, IP/host parser, UTS #46 IDNA + Punycode + NFC | WPT `wpt-url` (`urltestdata`, `IdnaTestV2`, `toascii`, setters) |
| `crates/style` | **Portable now** | Selector matching, CSS cascade (layers, `@media`, `@supports`, nesting, quirks) | WPT/Selectors 4 (632/632); 95/95 CSS 2.1 properties; WPT CSS2 census (99.73%) |
| `crates/forms` | **Portable now** | HTML5 form controls, text editing, constraint validation, submission | Unit & runtime form tests |
| `crates/webcore` | **Portable now** | DOM events, event loop, `MutationObserver`, `Range`, traversal, `URLSearchParams`, `WebStorage`, `AbortSignal` | WPT `dom` & storage suites |
| `crates/regexp` | **Portable now** | ECMA-262 regex compiler & bounded explicit-stack VM (`u`, `v`, Annex B, Unicode 17) | Differential vs Node/V8 (17,798 / 17,799; 100% harvested test262) |
| `crates/bigint` | **Portable now** | Arbitrary-precision signed integers for JS `BigInt` | Differential vs Node/V8 (61,338 / 61,338 = 100%) |
| `crates/date` | **Portable now** | Pure-function ECMA-262 `Date` calendar math & parsing over `TimeZone` trait | Differential vs Node/V8 (45,942 / 46,028; 100% harvested test262) |
| `crates/cdp` | Needs `wincrypto` port | Chrome DevTools Protocol HTTP & RFC 6455 WebSocket server | CDP integration & probe suites |
| `crates/security` | Needs `wincrypto` port | CSP Level 3, SRI, Referrer Policy, Mixed Content | WPT CSP / SRI subtests |
| `crates/js` | Needs `icu` port | ECMA-262 lexer, parser, register-bytecode VM, lazy built-ins, `Promise`/`async`/modules/`Temporal`/`Intl`, incremental GC | **`test262`: 52,860 / 53,801 (98.25%)**, 0 crashes; `intl402` 99.26% |
| `crates/fetch` | Needs `net` + `security` | RFC 6265 cookies, RFC 9111 memory-bounded HTTP cache, CORS, Fetch orchestrator | WPT `fetch` / `xhr` / `websockets` subtests |
| `crates/canvas` | Needs `gfx` port | Clean-room HTML5 Canvas 2D rendering context | WPT `html/canvas` (element & offscreen) |
| `crates/layout` | Needs `gfx` port | CSS box tree, block/inline/float/table/flex/grid/writing-modes layout, bidi, Appendix E display lists | WPT CSS2 reftests (**5,635 / 5,828**); flex/grid/writing-modes reftests |
| `crates/svg` | Needs `gfx` + `canvas` | SVG DOM, styling, and 2D rendering | WPT SVG reftests |
| `crates/runtime` | Needs leaf ports | Web IDL DOM bindings (135+ interfaces), Shadow DOM, Custom Elements, script loading, event loop, timers, animations | WPT testharness (`dom`, `cssom`, `fetch`, `xhr`, `canvas`, `forms`), E2E tests |
| `crates/reftest` | Needs `viewer` + `gfx` + `net` | WPT reference test runner and Chrome `getBoundingClientRect` box oracle | Drives CSS2 / flex / grid / SVG conformance suites |

### Thin Platform-Leaf Crates (8 Crates — Unix / Linux & macOS Port Targets)

| Crate | Current Windows Binding | Planned Unix (Linux & macOS) Headless Backend |
| --- | --- | --- |
| `crates/wincrypto` | Windows CNG (`bcrypt.dll`) for SHA digests & CSPRNG | `getrandom` + OpenSSL / audited SHA-2 |
| `crates/encoding` | WHATWG sniffing/tables in Rust; `kernel32` `MultiByteToWideChar` only in `os.rs` for CJK | POSIX/glibc `iconv` in `os.rs` |
| `crates/icu` | Windows System32 `icu.dll` for IANA timezones & ECMA-402 `Intl` | System `libicu` (`dlopen`) / `icu4x` |
| `crates/net` | Blocking HTTP/HTTPS & WebSockets over WinHTTP | `libcurl` or `rustls` + system roots |
| `crates/gfx` | DirectWrite, Direct2D, WIC (text metrics, font load, image decode, 2D paint) | Headless software 2D + FreeType/HarfBuzz/Fontconfig |
| `crates/media` | HTML5 audio/video over Windows Media Foundation | Headless no-op stub first; GStreamer/FFmpeg later |
| `crates/sandbox` | AppContainer + Low-IL + ACG + Win32k lockdown + Job Object + framed IPC + shared framebuffer | `seccomp-bpf` + user/net/mount namespaces + Landlock + `memfd_create` + Unix socketpair |
| `crates/viewer` | Full page orchestrator, trusted broker, `--content-worker`, CDP host, `--png`, Win32 `--window` | Headless broker/worker + `/proc` memory + Unix IPC (`--window` gated to Windows initially) |

---

## Quick Test Commands

```bash
# On Linux, macOS, or Windows — test all 11 currently zero-OS-dep crates:
cd engine
cargo test \
  -p feather-bigint -p feather-css -p feather-date -p feather-dom \
  -p feather-forms -p feather-html -p feather-regexp -p feather-style \
  -p feather-url -p feather-webcore -p feather-xml

# On Windows — test the full runtime, viewer, and fetch conformance suites:
node conformance/fetch.mjs
cargo test -p feather-runtime
cargo test -p feather-viewer
```

## Adding a Crate

Every directory under `crates/` is a workspace member, so create `src/lib.rs` and `Cargo.toml` together before running `cargo`.
