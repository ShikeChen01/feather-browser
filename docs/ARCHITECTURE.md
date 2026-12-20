# Feather Browser — Architecture

Feather is a **low-RAM browser built specifically for AI agent workloads** (Playwright, Puppeteer, Browser-Use, MCP, Claude Code, and multi-agent web swarms) that stays **compatible with Chrome** via the Chrome DevTools Protocol (CDP). It delivers this through **two complementary modes** behind one CLI:

```mermaid
flowchart LR
    AGENT["AI Agent / Automation Client<br/>(Playwright · Puppeteer · Browser-Use · MCP)"]

    AGENT -->|"Mode 1: Pure-Rust Headless Engine<br/>(--engine feather --headless + mcp/)"| ENGINE_HOST
    AGENT -->|"Mode 2: Compatibility Host<br/>(default on Linux / macOS / Windows)"| COMPAT_HOST

    subgraph ENGINE_HOST["Mode 1: Pure-Rust Agent Engine (~15 MB / tab)"]
        MCP["Official MCP Server (mcp/)<br/>31 tools · text outlines · PNGs"]
        BRK["Trusted Broker + CDP Server<br/>(feather-viewer · feather-cdp · feather-fetch)"]
        WKR["OS-Sandboxed Content Worker<br/>(HTML5 · DOM · CSS · Layout · JS 98.25% test262)<br/>Win: AppContainer + ACG · Linux: seccomp + Landlock (planned)"]
        MCP --> BRK
        BRK <-->|"Framed IPC + Shared Framebuffer"| WKR
    end

    subgraph COMPAT_HOST["Mode 2: Compatibility Host (2x–20x less RAM than stock Chrome)"]
        BLK["4,805-Domain Ad & Tracker Blocker<br/>Linux/macOS: Loopback PAC + 403 Sink | Win: Flat-Arena C++"]
        MEM["Process-Tree RAM Watchdog & Idle Tab Reaping<br/>Linux: /proc | macOS: ps | Win: EX2 + EmptyWorkingSet"]
        TUN["Memory-Tuned Runtime Launch<br/>V8 --optimize-for-size · No BFCache/Prerender2 · Cap Renderers"]
        BLK --- MEM --- TUN
        TUN --> CHROM["Linux & macOS: System Chromium / Chrome<br/>Windows: Tuned WebView2"]
    end
```

---

## Mode 1: Pure-Rust Headless Engine (`--engine feather`) & MCP Server (`mcp/`)

Our long-term core is a **28-crate (~309k LOC) clean-room Rust browser engine** in [`engine/`](../engine/) paired with an official 31-tool stdio MCP server in [`mcp/`](../mcp/).

- **Purpose-built for AI agent workloads:**
  - **Bytecode JS interpreter (JIT-free):** `feather-js` runs a NaN-boxed register-bytecode interpreter with lazy function compilation, inline caches, and incremental mark-sweep GC (**52,860 / 53,801 = 98.25% `test262`**, 0 crashes). Staying JIT-free keeps per-tab memory small and lets the sandbox enforce strict kernel **Arbitrary Code Guard (ACG)** / W^X.
  - **Lightweight 2D rendering:** `feather-layout` and `feather-gfx` render CSS/Flex/Grid, SVG, and Canvas 2D off-screen without spawning a heavy GPU compositor process.
  - **Minimal attack surface & dependencies:** **20 of the 28 engine crates are `#![forbid(unsafe_code)]`**, and the entire 309k-LOC workspace uses only **one** external runtime crate (`unicode-id-start`). Crypto, TLS, and OS sandboxing delegate directly to thin OS-leaf crates.
  - **Rule-of-2 content isolation:** Web parsing, DOM, layout, and JS run inside an unprivileged content worker process (`feather-viewer --content-worker`) with zero direct network or filesystem access; all HTTP fetches, cookies, and framebuffers cross an explicit trusted broker.
- **Platform status:**
  - **Windows:** Ships today (`feather.exe --engine feather --headless`, ~14.9 MB / 1 tab → ~58.9 MB / 10 tabs) and powers `mcp/`.
  - **Linux & macOS (in active development):** 11 engine crates already compile and pass tests on Linux and macOS with zero OS dependencies, and 9 more are pure safe Rust; native Unix/Linux backends for the 8 thin OS-leaf crates are in active development — see **[`docs/LINUX_PORT.md`](LINUX_PORT.md)**.

For full crate-by-crate internals, pipeline diagrams, and conformance numbers, see [`engine/docs/ARCHITECTURE.md`](../engine/docs/ARCHITECTURE.md).

---

## Mode 2: Compatibility Host (Linux, macOS, Windows)

For workloads requiring full desktop browser APIs (WebAssembly, WebGL/WebGPU, WebRTC, IndexedDB, Service Workers), Feather's default Compatibility Host runs system Chromium or WebView2 under strict memory governance — **without forking Chromium's source tree**:

### Linux & macOS (`src/unix_host.rs`)
- **Zero-Dependency Native Rust Binary (`#![forbid(unsafe_code)]`):** Compiles cleanly on `x86_64-unknown-linux-gnu`, `aarch64-apple-darwin`, and `x86_64-apple-darwin`.
- **Auto-Discovery + Tuned Launch:** Discovers system Chromium / Chrome / Brave / Edge / Playwright Chromium and launches it with `--js-flags=--optimize-for-size`, disabled BFCache/SpareRenderer/Prerender2/MediaRouter/OptimizationHints, `--renderer-process-limit=6`, and `--headless=new` (plus `--no-sandbox` for Linux Docker containers).
- **Zero-Interference 4,805-Domain Blocker:** Serves an O(1) `Object.create(null)` PAC script on loopback (`--proxy-pac-url`) that blackholes ad/tracker domains via a local 403 sink while routing real sites `"DIRECT"` — keeping the CDP WebSocket completely untouched for Playwright/Puppeteer.
- **Process-Tree RAM Watchdog:** Reads full process-tree memory via `/proc/<pid>/smaps_rollup` on Linux and `ps` on macOS, automatically closing stale background tabs when `--memory-budget-mb` or `--discard-after-secs` is exceeded.

### Windows (`src/win_main.rs` + `native/`)
- **Native Win32 Toolbar & Lazy WebView2 (`native/toolbar_host.cpp`):** Zero WebView2 processes start on cold idle (**2.7 MB**), avoiding Chromium's ~140 MB UI overhead.
- **Flat-Arena C++ Blocker (`native/blocker.cpp`):** Open-addressed FNV-1a hash table over a single contiguous byte buffer holding **4,805 ad/tracker domains** (< 0.5 MB, zero per-entry heap allocations) dropping ad requests before extra renderer processes spawn.
- **Memory Trimming & Scroll-Preserving Unload (`native/memstat.cpp`, `src/view.rs`):** Background tabs enter low-memory mode immediately, freeze after 30 s (`TrySuspend` + `EmptyWorkingSet`), and unload cleanly while saving scroll position.
- **Isolated Automation:** When `--remote-debugging-port` is active, browser chrome runs in an isolated profile so AI agents never inspect or script UI surfaces.
