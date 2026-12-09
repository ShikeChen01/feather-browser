# Feather Browser Architecture

Feather Browser combines a lightweight Windows native browser shell (`feather.exe`) with two user-selectable runtime configurations shipped as **Feather Browser Lite** and **Feather Browser Full**:

- **Feather Lite (`--engine feather --native-ui`):** Clean-room **28-crate pure-Rust web engine** (`engine/`) running inside hardened Windows AppContainer worker processes (`feather-viewer.exe --content-worker`) paired with a **zero-WebView2 double-buffered Win32 GDI toolbar** (`native/toolbar_host.cpp`). Spawns **0 `msedgewebview2.exe` processes**.
- **Feather Full (`--engine webview2 --native-ui`):** Rewritten Windows WebView2 host layer featuring the **zero-WebView2 native Win32 toolbar** with lazy WebView2 startup (**4.6 MiB / 1 proc on Start Page**), memory-tuned V8/Chromium runtime flags (`--js-flags=--optimize-for-size`, disabled BFCache/SpareRenderer/Prerender2/MediaRouter), a flat-arena **4,805-domain C++ host tracker blocker** (`native/blocker.cpp`), automatic 30 s tab freezing (`zz`) + `EmptyWorkingSet` trimming (`feather_trim_tree`), and scroll-preserving 1-click hibernation (`off`).

---

## 1. High-Level Process Architecture

```mermaid
flowchart LR
    subgraph Parent["Parent Shell: feather.exe (Normal IL)"]
        UI["Win32 Window + Toolbar<br/>Lite: Pure Win32 GDI (0 WebView2)<br/>Full: Embedded WebView2 UI"]
        SH["SurfaceHost Child HWND<br/>(Win32 StretchDIBits Presenter)"]
        MEM["Memory Manager<br/>(memstat.cpp PROCESS_MEMORY_COUNTERS_EX2)"]
        BRK["Network & Storage Broker<br/>(feather-fetch, CookieJar, HttpCache, Blocklist)"]
        CDP["feather-cdp & Loopback Control<br/>(127.0.0.1, Toolbar Isolated)"]
    end

    subgraph Workers["Sandboxed Content Workers (1 per Active Tab)"]
        W1["feather-viewer.exe --content-worker<br/>AppContainer + Low-IL + ACG + Job Cap"]
        W2["feather-viewer.exe --content-worker<br/>AppContainer + Low-IL + ACG + Job Cap"]
    end

    UI <--> Parent
    BRK <-->|"Length-Prefixed Pipe IPC<br/>(Fetch + Cookie Sync)"| W1
    BRK <-->|"Length-Prefixed Pipe IPC"| W2
    W1 -->|"Zero-Copy SharedFrameSlot<br/>(RGBA8888 Win32 Section)"| SH
    W2 -->|"Zero-Copy SharedFrameSlot"| SH
    CDP <-->|"CDP Commands<br/>(Playwright Compatible)"| W1
```

### Key Architectural Properties
- **Zero-WebView2 Native Toolbar (`native/toolbar_host.cpp` + `src/native_ui.rs`):** In Feather Lite (`--native-ui`), the entire browser chrome — tab strip (`×` close, `+` new tab, `zz`/`off` badges, middle-click close), navigation buttons, subclassed Win32 `EDIT` address bar, `Shield` toggle, `Rust Lite` indicator, clickable RAM pill, native Start Page (with quick links and live stats), and interactive `⚙` Settings panel — is rendered directly via double-buffered Win32 GDI inside `feather.exe`, eliminating ~84 MiB Private WS / ~150 MiB Commit / 6 `msedgewebview2.exe` processes per window.
- **Strict Process Isolation:** Every active Rust-engine tab runs in its own `feather-viewer.exe --content-worker` OS process. A tab crash never brings down the browser shell or other tabs.
- **Zero-Copy Frame Presentation:** Workers rasterize directly into a Win32 shared-memory `SharedFrameSlot` (measured **590+ MiB/s** at 1080p in debug builds); the parent's C++20 `native/surface_host.cpp` child HWND presents frames directly via `StretchDIBits` without copying frames through pipes or WebView2.
- **Brokered Networking & `HttpOnly` Isolation:** Sandboxed AppContainer workers have **no direct network or filesystem capabilities**. All HTTP/HTTPS requests (navigation, subresources, JS `fetch()`) flow over a length-prefixed IPC pipe to the parent broker, which enforces the host blocklist (`assets/blocklist.txt`), manages atomic CRC32-verified `CookieJar` / `HttpCache` persistence, and syncs only non-`HttpOnly` cookies to `document.cookie`.
- **Isolated Automation (`feather-cdp` & `src/control.rs`):** When `--remote-debugging-port` is enabled, `src/feather_cdp_bridge.rs` serves Chrome DevTools Protocol (`127.0.0.1:<port>`) exclusively for content tabs — the toolbar UI is never exposed to CDP clients. An opt-in strictly loopback (`127.0.0.1`) HTTP JSON tab-control server (`--control-port`, off by default) drives both Lite and Full editions identically for deterministic 3-way benchmarks.

---

## 2. Clean-Room Rust Web Engine (`engine/crates/*`)

The `engine/` workspace is structured into **28 focused crates** with minimal external dependencies and `#![forbid(unsafe_code)]` across core parsers and renderers:

| Layer | Crates | Responsibilities |
| --- | --- | --- |
| **Document & Markup** | `url`, `encoding`, `html`, `xml`, `dom`, `webcore`, `forms` | WHATWG URL, Encoding Standard, HTML5 tree builder (incl. Declarative Shadow DOM `<template shadowrootmode>`), XML/XHTML parser, compact arena DOM + ShadowRoot/`<slot>` flat-tree, composed event dispatch (`composedPath`), HTML form controls & validation. |
| **Styling & Layout** | `css`, `style`, `layout` | CSS Syntax/Selectors 4 (`:is()`, `:where()`, `:has()`, `:host`, `::slotted()`, `::part()`), Media Queries 5 (`@media (scripting: enabled)`), cascade & computed styles (**~165 bytes/element**), Block/Inline/Flexbox/Grid/Table/Positioned layout, `filter` & `clip-path`. |
| **Graphics & Media** | `gfx`, `svg`, `canvas`, `media`, `reftest` | Pure-Rust 2D software rasterizer, DirectWrite text shaping, WIC zero-disk PNG/JPEG/WebP decoding & encoding, CSS Filter Effects 1, nearest-neighbor sampling, SVG 1.1/2 renderer, HTML `<canvas>` 2D API, WebVTT parser, Windows WASAPI live audio playback. |
| **JavaScript & Web APIs** | `js`, `bigint`, `regexp`, `date`, `icu`, `runtime` | Bytecode VM & GC (**52,860 / 53,801 — 98.25% `test262`**, 0 crashes), BigInt, ECMAScript RegExp, `Temporal` + all 16 ECMA-402 calendars (`intl402` 99.26%, `Temporal` 99.75%), DOM/CSSOM bindings, Custom Elements, `fetch()`, `postMessage`, `localStorage`, `location` navigation & client redirect following. |
| **Networking & Security** | `net`, `wincrypto`, `fetch`, `security` | Native WinHTTP HTTP/1.1 + HTTP/2 client with incremental streaming & cancellation, Windows CNG crypto, RFC 9110 `Range`/`206`, atomic CRC32 on-disk `CookieJar` & `HttpCache`, `DomainBlocklist`, CORS / CSP / Origin checks. |
| **Sandboxing, CDP & Worker** | `sandbox`, `cdp`, `viewer` | Windows AppContainer + Low-IL + ACG + Job Object spawner, `SharedFrameSlot`, CDP WebSocket/HTTP server (Playwright `connectOverCDP` compatible), worker event loop & broker. |

---

## 3. Windows Defense-in-Depth Sandbox (`feather-sandbox`)

Every `feather-viewer.exe --content-worker` process is launched with layered OS-enforced mitigations:
1. **AppContainer SID:** Zero network capabilities, zero user-profile filesystem access.
2. **Low Integrity Level (Low-IL):** Prevents write access to medium/high-IL desktop objects and user files.
3. **Kernel Arbitrary Code Guard (ACG):** `PROCESS_CREATION_MITIGATION_POLICY_PROHIBIT_DYNAMIC_CODE_ALWAYS_ON` blocks RWX/JIT code injection (Feather's bytecode JS VM runs cleanly without writable executable memory).
4. **Private Desktop & Strict Handles:** Prevents UIPI/window-message snooping and restricts handle inheritance solely to the broker IPC pipe and shared-memory section.
5. **Job Object Memory & Process Limits:** Caps worker memory and enforces automatic child cleanup if the parent exits (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`).

---

## 4. Memory Management Lifecycle

```mermaid
stateDiagram-v2
    [*] --> Active: Tab created / navigated
    Active --> BackgroundTrimmed: Tab loses focus<br/>(CompactMemory / Low-Memory mode)
    BackgroundTrimmed --> Frozen: Unused > suspend_after_secs (30s)<br/>Badge: zz
    Frozen --> Unloaded: Unused > discard_after_secs (600s)<br/>or total RAM > memory_budget_mb<br/>Badge: off (0 MB worker)
    BackgroundTrimmed --> Active: User selects tab
    Frozen --> Active: User selects tab (instant resume)
    Unloaded --> Active: User selects tab (reloads URL)
```

- **True Process-Tree Accounting (`native/memstat.cpp`):** Measures exact `PrivateWorkingSetSize` and `PrivateUsage` via Windows `PROCESS_MEMORY_COUNTERS_EX2` across the entire parent + worker + toolbar process tree (with `GetProcessTimes` PID-reuse protection), matching Windows Task Manager.
- **Lazy Startup & Tab Unloading:** Empty tabs spawn zero renderers; restored session tabs stay unloaded until clicked; clicking the toolbar memory pill immediately unloads all background tabs.
- **Built-in Flat-Arena Host Blocker (`native/blocker.cpp`):** Open-addressed FNV-1a 64-bit hash table over a single contiguous byte arena holding **4,805 curated ad & tracking domains** (Peter Lowe + Disconnect + Feather baseline, zero per-entry heap allocations, O(1) allocation-free lookup) that drops ad/tracker requests before leaving the machine.
- **Working-Set Trimming & Scroll-Preserving Hibernation (`native/memstat.cpp`, `src/view.rs`):** Captures `(window.scrollX, window.scrollY)` whenever a WebView2 tab backgrounds so unloaded tabs automatically restore reading position on reload, and invokes `feather_trim_tree` (`EmptyWorkingSet`) immediately on freeze (`zz`) and unload (`off`) across both Feather Full and sleeping Feather Lite workers to return cold physical pages to the OS.
- **Single-Instance IPC & Isolated Edition Profiles (`native/win_shell.cpp`, `src/single_instance.rs`, `src/config.rs`):** Per-profile `WM_COPYDATA` message-only IPC forwards external link clicks and second launches into the running window as new tabs without interfering between side-by-side Lite (`%LOCALAPPDATA%\Feather Lite`) and Full (`%LOCALAPPDATA%\Feather Full`) installations.

---

## 5. Dual-Edition Native Windows Installers (`installer/`)

`FeatherLiteSetup.exe` and `FeatherFullSetup.exe` are built from the same standalone, zero-external-dependency Rust + C++20 Win32 installer crate (`~5.8 MiB` each) parameterized at compile time via `FEATHER_EDITION=lite|full`:
- **Payload:** Embeds both `feather.exe` and `feather-viewer.exe` compressed with Windows `cabinet.lib` **LZMS** compression and verified via built-in FIPS 180-4 **SHA-256** before writing.
- **Side-by-Side Edition Isolation:** Lite and Full use distinct default folders (`%LOCALAPPDATA%\Programs\Feather Lite` vs `Programs\Feather Full`), distinct Start Menu/Desktop shortcuts, and distinct HKCU Uninstall keys (`FeatherBrowserLite` vs `FeatherBrowserFull`) so both can coexist cleanly.
- **Smart Version & Integrity Detection:** Queries each edition's HKCU Uninstall entry (`DisplayVersion`, `InstallLocation`, `PayloadSha256`) and hashes on-disk binaries to distinguish `Fresh`, `OlderVersion`, `WrongOrCorrupted`, and `UpToDate`.
- **Safe Auto-Close Reinstall:** Enumerates only `feather.exe` / `feather-viewer.exe` processes residing inside that edition's install folder (`QueryFullProcessImageNameW`), sends graceful `WM_CLOSE` (3 s timeout + forced fallback), cleans stale binaries, writes atomically with retry handling, updates `config.json` (`engine` + `native_ui`), creates Shell `.lnk` shortcuts, and registers in **Installed Apps** (`HKCU`, zero UAC).
