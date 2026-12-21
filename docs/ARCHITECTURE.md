# Feather Browser `v1.5.0` — Architecture

Feather Browser `v1.5.0` is a **unified, low-RAM browser runtime built for AI agents and modern web workloads** across **Windows, Linux, and macOS**. It combines a compact native Rust host, a built-in **4,805-domain ad/tracker blocker**, aggressive V8 and tab memory governance, standard **Chrome DevTools Protocol (CDP)**, a loopback HTTP fleet control API, and an official **MCP Server (`mcp/`)** — delivering **100% Chromium web platform parity** (3D WebGL/WebGPU, WebSockets, WebAssembly, Shadow DOM, modern Forms, iframes, Service Workers, and real web games) at a fraction of stock Chrome's RAM footprint.

```mermaid
flowchart LR
    AGENT["AI Agent / Automation Client\n(Claude Code · Antigravity · Cursor · Playwright · Puppeteer · Browser-Use)"]
    MCP["Official MCP Server (mcp/ v1.5.0)\n37 native feather_* tools · 21 browser_* compat tools\nCompact [Label](eN) Outlines · Fetch Mocking · PDF & PNG"]

    AGENT -->|"stdio MCP"| MCP
    MCP -->|"Loopback CDP"| FEATHER
    AGENT -->|"Direct CDP / Fleet HTTP API"| FEATHER

    subgraph FEATHER["Unified Feather Browser v1.5.0 (feather / feather.exe)"]
        WIN["Windows Host (1.05 MiB Rust + Win32 UI)\nFlat-Arena 4,805-Domain C++ Blocker\nLazy WebView2 · Auto-Hibernate · EmptyWorkingSet"]
        UNIX["Linux & macOS Host (#![forbid(unsafe_code)] Rust)\nO(1) Loopback PAC 4,805-Domain Blocker + 403 Sink\nRAM Budget Watchdog · Idle Tab Reaping"]
        TUN["Shared Memory-Tuned Runtime Policy\nV8 --optimize-for-size · No BFCache/Prerender2/SpareRenderer\n--renderer-process-limit=6 · Full --headless CDP"]
        WIN --- TUN
        UNIX --- TUN
    end

    TUN --> WEB["Full Chromium Web Platform\n(Win: Tuned WebView2 · Linux/macOS: Tuned Chromium)\nWebGL · WASM · WebSockets · Shadow DOM · iframes"]
```

---

## 1. Windows Host (`src/win_main.rs` + `native/`)

Feather for Windows compiles into a **`1.05 MiB`** native Rust + Win32 executable that eliminates Chromium's heavy browser-chrome overhead while retaining full Edge WebView2 web compatibility:

- **Native Win32 Toolbar & Lazy WebView2 (`native/toolbar_host.cpp`, `src/native_ui.rs`):** Zero WebView2 renderer processes start on cold idle (**2.7 MB**), avoiding Chromium's ~140 MB UI overhead. A start page lives directly inside the native UI until the user or agent opens a URL.
- **Flat-Arena C++ Blocker (`native/blocker.cpp`):** Open-addressed FNV-1a hash table over a single contiguous byte buffer holding **4,805 ad and tracker domains** (< 0.5 MB total, zero per-entry heap allocations). Ad and tracker requests are dropped before extra third-party frames and renderer processes ever spawn.
- **Memory-Tuned Chromium Flags (`src/win_main.rs`):** Launches every WebView2 environment with `--js-flags=--optimize-for-size`, `--renderer-process-limit=6`, and disabled `BackForwardCache`, `SpareRendererForSitePerProcess`, `Prerender2`, `OptimizationHints`, `MediaRouter`, `Translate`, and `CalculateNativeWinOcclusion`.
- **Automatic Hibernation, Trimming & Scroll-Preserving Unload (`native/memstat.cpp`, `src/view.rs`):** Background tabs enter low-memory mode immediately, freeze after idle (`TrySuspend` + `EmptyWorkingSet`), and unload cleanly while preserving URL and scroll position when idle limits or RAM budgets are reached.
- **Headless CDP & Isolated Automation:** `--headless` and `--remote-debugging-port` run cleanly without visible windows, and when remote debugging is active, automation sessions run inside dedicated `--data-dir` profiles isolated from any interactive browsing window.

---

## 2. Linux & macOS Host (`src/unix_host.rs`)

Feather for Linux and macOS is a zero-unsafe (**`#![forbid(unsafe_code)]`**) native Rust host that compiles cleanly on `x86_64-unknown-linux-gnu`, `aarch64-apple-darwin`, and `x86_64-apple-darwin`:

- **Auto-Discovery + Tuned Launch:** Discovers system Chromium, Chrome, Brave, Edge, or Playwright Chromium (or uses `--browser-bin` / `FEATHER_BROWSER_BIN`) and launches it with `--js-flags=--optimize-for-size`, disabled BFCache/SpareRenderer/Prerender2/MediaRouter/OptimizationHints, `--renderer-process-limit=6`, and `--headless=new` (plus `--no-sandbox` for unprivileged Linux containers).
- **Zero-Interference 4,805-Domain Blocker (`src/blocklist.rs`):** Serves an O(1) `Object.create(null)` PAC script on loopback (`--proxy-pac-url`) that blackholes ad and tracker domains to a local HTTP 403 sink while routing real sites `"DIRECT"` — keeping the CDP WebSocket completely untouched for MCP, Playwright, and Puppeteer. Supports custom blocklists via `--extra-blocklist`.
- **Process-Tree RAM Watchdog:** Measures full process-tree memory via `/proc/<pid>/smaps_rollup` on Linux and `ps` on macOS, automatically closing excess idle background tabs when `--memory-budget-mb` or `--discard-after-secs` is exceeded.
- **Loopback Fleet Control API (`--control-port`):** Exposes lightweight JSON endpoints strictly on `127.0.0.1` (`/state`, `/memory`, `/open`, `/select`, `/close`, `/unload_others`, `/quit`) for orchestrators managing multi-agent browser fleets.

---

## 3. Official MCP Server (`mcp/` — `v1.5.0`)

Feather's cross-platform Node.js 22+ stdio MCP server drives unified Feather Browser `v1.5.0` (`--headless --remote-debugging-port 0 --data-dir <session>`) over loopback CDP:

- **37 Native `feather_*` Tools (44/44 smoke checks):** Compact reading-order `[Label](eN)` text outlines with pagination/search/CSS scoping, same-origin `<iframe>` traversal, batch form fill, file upload, drag-and-drop, viewport resize, JS dialog handling, CDP console and network inspection (with up to 64 KB response body previews), live `Fetch.*` network mocking/aborting, full `Emulation.*` overrides, `@media print` PDF export, PNG screenshots, cookie CRUD, and background `tab_id` targeting across up to 64 tabs.
- **1-Line `@playwright/mcp` Drop-In Compatibility (13/13 compat checks):** `--compat playwright` (or `FEATHER_MCP_COMPAT=playwright`) exposes all 21 standard `browser_*` tools with identical external contracts, and `--compat both` exposes all 58 tools simultaneously.
- **Ephemeral Isolation & Orphan Cleanup:** Every server spawns its own private headless Feather process with a temporary session directory (or persistent `FEATHER_MCP_PROFILE_DIR`) and tracks active runs via loopback `wsUrl` records so crashed sessions are cleaned up safely without touching interactive Feather windows.

See [`docs/MCP.md`](MCP.md) for full MCP tool documentation, comparison tables, and production recipes.

---

## 4. Security & Isolation Invariants

- **Loopback-Only Control & Debugging:** Both CDP (`--remote-debugging-port`) and the fleet HTTP API (`--control-port`) bind exclusively to `127.0.0.1`.
- **Isolated Profiles:** Automation and MCP sessions use dedicated per-session `--data-dir` profiles separate from interactive user sessions, with ephemeral session directories removed on exit.
- **Minimal Native Surface:** The Linux/macOS host is `#![forbid(unsafe_code)]` with only `serde_json` as a Cargo dependency. On Windows, C++20 native helpers (`native/`) use RAII handles, contiguous flat-arena buffers, and bounds-checked FFI boundaries.
