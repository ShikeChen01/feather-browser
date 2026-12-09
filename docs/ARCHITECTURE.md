# Feather Browser — Architecture (Windows, Linux, macOS)

Feather is designed as a **low-memory browser host for AI Agent automations** that keeps 100% Chrome DevTools Protocol (CDP) and modern website compatibility across all three desktop OSes.

```mermaid
flowchart LR
    AGENT["AI Agent Framework<br/>(Playwright / Puppeteer / Browser-Use / MCP)"]
    AGENT -->|"CDP (127.0.0.1:9222)"| HOST
    AGENT -->|"HTTP Fleet Control (--control-port)"| HOST

    subgraph HOST["Feather Native Rust Host"]
        BLK["4,805-Domain Ad & Tracker Blocker<br/>Win: Flat-Arena C++ | Unix: O(1) Loopback PAC + Sink"]
        MEM["Process-Tree RAM Watchdog<br/>Win: EX2 + EmptyWorkingSet | Linux: /proc | macOS: ps"]
        TUN["Memory-Tuned Chromium Launch<br/>V8 --optimize-for-size · No BFCache/Prerender2 · Cap Renderers"]
    end

    HOST --> ENGINE["Windows: Tuned WebView2 (+ optional --engine feather Rust worker)<br/>Linux & macOS: Tuned Headless / Windowed Chromium"]
```

---

## How Each Platform Works

### Windows (`src/win_main.rs` + `native/`)
- **Native Win32 Toolbar & Lazy WebView2 (`native/toolbar_host.cpp`):** Zero WebView2 processes start on cold idle (**2.7 MB**), avoiding Chromium's ~140 MB UI overhead.
- **Flat-Arena C++ Blocker (`native/blocker.cpp`):** Open-addressed FNV-1a hash table over a single contiguous byte buffer holding **4,805 ad/tracker domains** (< 0.5 MB, zero per-entry heap allocations) blocking ad requests before extra renderer processes spawn.
- **Memory Trimming & Scroll-Preserving Unload (`native/memstat.cpp`, `src/view.rs`):** Background tabs enter low-memory mode immediately, freeze after 30 s (`TrySuspend` + `EmptyWorkingSet`), and unload cleanly while saving scroll position.
- **Isolated Automation:** When `--remote-debugging-port` is active, the toolbar runs in an isolated profile so AI agents never see or script browser chrome.
- **Experimental Pure-Rust Engine (`--engine feather --headless`):** 28-crate clean-room Rust engine running each tab inside a Windows **AppContainer + Low-IL + Kernel ACG + Job Object** sandbox (~14.9 MB / 1 tab, 98.25% `test262`).

### Linux & macOS (`src/unix_host.rs`)
- **Zero-Dependency Native Rust Binary:** Compiles cleanly on `x86_64-unknown-linux-gnu`, `aarch64-apple-darwin`, and `x86_64-apple-darwin` with `#![forbid(unsafe_code)]`.
- **Auto-Discovery + Tuned Chromium Launch:** Finds system Chromium / Chrome / Brave / Edge / Playwright Chromium automatically and launches it with Feather's memory-saving V8/Chromium flags (`--js-flags=--optimize-for-size`, disabled BFCache/SpareRenderer/Prerender2/MediaRouter/OptimizationHints, `--renderer-process-limit=6`, `--headless=new`).
- **Zero-Interference 4,805-Domain Blocker:** Serves an O(1) `Object.create(null)` PAC script on loopback (`--proxy-pac-url`) that blackholes blocked ad/tracker domains instantly via an internal 403 sink while routing real websites `"DIRECT"` — leaving the CDP WebSocket 100% free for Playwright/Puppeteer!
- **Process-Tree RAM Watchdog:** Measures full tree memory via `/proc/<pid>/smaps_rollup` on Linux and `ps` on macOS, automatically closing stale background tabs if `--memory-budget-mb` or `--discard-after-secs` is exceeded.
