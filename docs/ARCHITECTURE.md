# Feather Browser `v1.5.0` — Architecture

Feather Browser `v1.5.0` is a native Rust host built primarily for **Linux** servers, containers, headless agent pools, and workstations — with support for **macOS** and **Windows**. On Linux and macOS, a `#![forbid(unsafe_code)]` Rust host (`src/unix_host.rs`) wraps system Chromium/Chrome/Brave/Edge; on Windows, a `1.05 MiB` Rust + Win32 host (`src/win_main.rs` + `native/`) wraps the OS-provided WebView2 runtime. Across all three platforms, Feather keeps full Chromium web, WebGL, and WebAssembly compatibility while enforcing memory limits, process caps, tracker blocking, and idle-tab suspension/discarding over standard Chrome DevTools Protocol (CDP), a loopback HTTP control API, and a stdio Model Context Protocol (MCP) server (`mcp/`).

```mermaid
flowchart LR
    AGENT["AI Agent / Automation Client\n(Claude Code · Antigravity · Cursor · Playwright · Puppeteer · Browser-Use)"]
    MCP["Feather MCP Server (mcp/ v1.5.0)\n46 native feather_* · 57 Playwright · 32 DevTools\n[Label](eN) Outlines · Fetch Mocking · Tracing · PDF & PNG"]

    AGENT -->|"stdio MCP"| MCP
    MCP -->|"Loopback CDP"| FEATHER
    AGENT -->|"Direct CDP / Loopback HTTP API"| FEATHER

    subgraph FEATHER["Feather Browser v1.5.0 (feather / feather.exe)"]
        UNIX["Linux & macOS Host (#![forbid(unsafe_code)] Rust)\nO(1) Loopback PAC 4,805-Domain Blocker + 403 Sink\n/proc smaps_rollup RAM Watchdog · Idle Tab Discarding"]
        WIN["Windows Host (1.05 MiB Rust + Win32 UI)\nFlat-Arena 4,805-Domain C++ Blocker\nLazy WebView2 · TrySuspend · EmptyWorkingSet"]
        TUN["Shared Chromium / V8 Runtime Policy\nV8 --optimize-for-size · No BFCache/Prerender2/SpareRenderer\n--renderer-process-limit=6 · Full --headless CDP"]
        UNIX --- TUN
        WIN --- TUN
    end

    TUN --> WEB["System Chromium (Linux/macOS) / System WebView2 (Windows)\nWebGL · WASM · WebSockets · Shadow DOM · iframes"]
```

---

## 1. Linux & macOS Host (`src/unix_host.rs`)

Feather for Linux and macOS is a `#![forbid(unsafe_code)]` Rust host targeting `x86_64-unknown-linux-gnu`, `aarch64-apple-darwin`, and `x86_64-apple-darwin` (with `serde_json` as its only Cargo dependency):

- **System Chromium Discovery & Tuned Launch:** Locates system Chromium, Chrome, Brave, Edge, or Playwright Chromium (or uses `--browser-bin` / `FEATHER_BROWSER_BIN`) and launches it with `--js-flags=--optimize-for-size`, disabled `BackForwardCache`/`SpareRendererForSitePerProcess`/`Prerender2`/`MediaRouter`/`OptimizationHints`, `--renderer-process-limit=6` (configurable via `--renderer-limit`), and `--headless=new` (plus `--no-sandbox` for unprivileged Linux containers and Docker).
- **Loopback PAC 4,805-Domain Blocker (`src/blocklist.rs`):** Serves an `O(1)` `Object.create(null)` PAC script over `127.0.0.1` (`--proxy-pac-url`) that routes matching ad/tracker domains to a local HTTP `403` sink while routing all other hosts `"DIRECT"`. Because blocking runs at the proxy layer, the CDP WebSocket remains unintercepted for MCP, Playwright, and Puppeteer. Additional blocklists can be loaded via `--extra-blocklist`.
- **Process-Tree RAM Watchdog:** Samples total process-tree memory via `/proc/<pid>/smaps_rollup` on Linux and `ps` on macOS, automatically discarding/closing oldest idle background tabs when `--memory-budget-mb` or `--discard-after-secs` is exceeded.
- **Loopback HTTP Control API (`--control-port`):** Exposes JSON endpoints strictly on `127.0.0.1` (`/state`, `/memory`, `/open`, `/select`, `/close`, `/unload_others`, `/quit`). `/unload_others` closes excess background pages in headless/Unix sessions (or discards background tabs to reload on demand in interactive Windows sessions) to release renderer memory.

---

## 2. Windows Host (`src/win_main.rs` + `native/`)

On Windows, Feather compiles to a `1.05 MiB` native Rust + Win32 executable wrapping the OS-provided Microsoft Edge WebView2 runtime:

- **Native Win32 Toolbar & Lazy WebView2 (`native/toolbar_host.cpp`, `src/native_ui.rs`):** The tab strip, address bar, and start page are rendered in Win32 rather than an HTML/Electron chrome process. No WebView2 renderer process starts until a URL is opened (`2.7 MB` cold-idle host footprint).
- **Flat-Arena C++ Domain Blocker (`native/blocker.cpp`):** An open-addressed FNV-1a hash table stored in a single contiguous byte buffer holds **4,805** ad and tracker domains (`< 0.5 MB` total, zero per-entry heap allocations). Matching subresource requests are cancelled inside WebView2's `WebResourceRequested` hook before third-party subframes and additional renderer processes spawn.
- **Memory-Tuned Chromium Flags (`src/win_main.rs`):** Launches each WebView2 environment with `--js-flags=--optimize-for-size`, `--renderer-process-limit=6` (keeping total OS processes bounded — e.g., `12` processes in 25-tab workloads), `--disable-background-networking`, `--disable-component-update`, `--disable-domain-reliability`, `--disable-sync`, and disabled `BackForwardCache`, `SpareRendererForSitePerProcess`, `Prerender2`, `OptimizationHints`, `MediaRouter`, `Translate`, and `CalculateNativeWinOcclusion`.
- **Idle Suspension, Working-Set Trimming & Tab Discarding (`native/memstat.cpp`, `src/view.rs`):** Background tabs transition through a mutually exclusive WebView2 memory state machine: `SetMemoryUsageTargetLevel(Low)` immediately on backgrounding, followed by `TrySuspend` (`TrySuspendAsync`) after idle paired with process-tree working-set trimming (`EmptyWorkingSet`, Windows' wrapper around `SetProcessWorkingSetSize`), and full tab discarding when idle timers or memory budgets trigger. Discarded tabs retain their URL and scroll position and reload on demand when reactivated.
- **Headless CDP & Isolated Automation:** `--headless` and `--remote-debugging-port` run without visible windows. When remote debugging is active, automation sessions use dedicated `--data-dir` profiles separate from interactive browsing windows.

---

## 3. MCP Server (`mcp/` — `v1.5.0`)

Feather's cross-platform Node.js 22+ stdio MCP server drives headless Feather Browser `v1.5.0` (`--headless --remote-debugging-port 0 --data-dir <session>`) over loopback CDP:

- **46 Native `feather_*` Tools (`49/49` smoke checks):** Compact reading-order `[Label](eN)` text outlines with pagination/search/CSS scoping, same-origin `<iframe>` traversal, batch form fill, file upload, drag-and-drop, coordinate mouse (`xy`/wheel), viewport resize, JS dialog handling, deterministic assertions and locator generation, untruncated console and network inspection (with up to `64 KB` response body previews), live `Fetch.*` network mocking/aborting, `Emulation.*` overrides (media, UA, timezone, locale, geolocation, network profiles, `1–20x` CPU throttling), CDP performance tracing, Core Web Vitals insights, V8 heap snapshots, `@media print` PDF export, PNG screenshots, cookie CRUD, `localStorage`/`sessionStorage` + Playwright `storageState`, and background `tab_id` targeting across up to `64` tabs.
- **Compatibility Schemas (`--compat`):** `--compat playwright` exposes **57** `@playwright/mcp` `browser_*` tools (`17/17` checks via `npm run smoke:compat`), `--compat devtools` exposes **32** `chrome-devtools-mcp` tools (`9/9` checks via `npm run smoke:devtools`), `--compat both` exposes **103** tools, and `--compat all` exposes **135** tools — totaling **75/75** automated end-to-end checks.
- **Ephemeral Isolation & Orphan Cleanup:** Each server spawns a private headless Feather process with a temporary session directory (or persistent `FEATHER_MCP_PROFILE_DIR`) and records its loopback `wsUrl` so crashed sessions are cleaned up on the next launch without affecting interactive Feather windows.

See [`docs/MCP.md`](MCP.md) for the complete tool reference, comparison tables, and example workflows.

---

## 4. Security & Isolation Invariants

- **Loopback-Only Control & Debugging:** Both CDP (`--remote-debugging-port`) and the loopback HTTP control API (`--control-port`) bind exclusively to `127.0.0.1`.
- **Isolated Profiles:** Automation and MCP sessions use dedicated per-session `--data-dir` profiles separate from interactive user sessions, with ephemeral session directories removed on exit.
- **Minimal Native Surface:** The Linux/macOS host is `#![forbid(unsafe_code)]` with only `serde_json` as a Cargo dependency. On Windows, C++20 native helpers (`native/`) use RAII handles, contiguous flat-arena buffers, and bounds-checked FFI boundaries.
