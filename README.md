# Feather Browser

**A lightweight, low-RAM browser runtime and clean-room Rust headless engine built for AI agents.**

[![Linux x64](https://img.shields.io/badge/Linux_x64-feather--linux--x64.tar.gz-1e293b?style=for-the-badge&logo=linux)](https://github.com/ShikeChen01/feather-browser/releases/latest/download/feather-linux-x64.tar.gz)
[![Windows Installer](https://img.shields.io/badge/Windows-FeatherSetup.exe-0f766e?style=for-the-badge&logo=windows)](https://github.com/ShikeChen01/feather-browser/releases/latest/download/FeatherSetup.exe)
[![macOS Apple Silicon](https://img.shields.io/badge/macOS_M1%2FM4-feather--macos--arm64.tar.gz-0284c7?style=for-the-badge&logo=apple)](https://github.com/ShikeChen01/feather-browser/releases/latest/download/feather-macos-arm64.tar.gz)
[![License: MIT](https://img.shields.io/badge/License-MIT-334155?style=for-the-badge)](LICENSE)

Feather is a browser built specifically for **AI agent workloads** (Playwright, Puppeteer, Browser-Use, MCP, Claude Code, and multi-agent web swarms) — engineered for ultra-low RAM while staying **compatible with Chrome** via the Chrome DevTools Protocol (CDP) and modern web standards.

Feather ships **two complementary modes** behind one CLI and Chrome DevTools Protocol (CDP) interface:

1. **Pure-Rust Headless Engine (`--engine feather`) + Official MCP Server (`mcp/`):** A 28-crate (~309k LOC) clean-room Rust browser engine (HTML5, DOM, Shadow DOM, CSS/Flex/Grid, Canvas 2D, SVG, JS at **98.25% `test262`**, CDP, OS sandbox) intentionally kept small and RAM-first — **~14.9 MB for 1 headless tab, ~58.9 MB for 10 tabs**, zero Chromium, zero JIT, zero GPU process. *Ships on Windows today; **native Linux (Docker) and macOS support is in active development** (see [Linux & macOS Engine Port Roadmap](docs/LINUX_PORT.md)).*
2. **Compatibility Host (`feather` default mode — Linux, macOS, Windows):** A low-overhead Rust host that wraps system Chromium (Linux/macOS) or tuned WebView2 (Windows) with a 4,805-domain ad/tracker blocker, V8/Chromium memory tuning, automatic idle-tab hibernation, and a loopback fleet control API — giving agents **2x–20x lower RAM** than stock Chrome when full Chromium parity is required today.

[![Feather vs Chrome — 15-Second Live 10-Website Demo (click for 1080p MP4)](docs/benchmarks/feather-vs-chrome-preview.gif)](https://github.com/ShikeChen01/feather-browser/releases/latest/download/feather-vs-chrome-15s-demo.mp4)

*15-second side-by-side demo ([1080p MP4](https://github.com/ShikeChen01/feather-browser/releases/latest/download/feather-vs-chrome-15s-demo.mp4)) · [Full 78s uncut recording](https://github.com/ShikeChen01/feather-browser/releases/latest/download/feather-vs-chrome-demo.mp4)*

---

## Download (1-Click Releases)

| Platform | Direct Download | What's Included Today |
| --- | --- | --- |
| **Linux (x64)** | **[`feather-linux-x64.tar.gz`](https://github.com/ShikeChen01/feather-browser/releases/latest/download/feather-linux-x64.tar.gz)** | Compatibility host (tuned headless/windowed Chromium + 4,805-domain PAC blocker + RAM watchdog + control API). *Native `--engine feather` port in active development ([roadmap](docs/LINUX_PORT.md)).* |
| **Windows 10/11 (x64)** | **[`FeatherSetup.exe`](https://github.com/ShikeChen01/feather-browser/releases/latest/download/FeatherSetup.exe)** (5.8 MB) · [`Feather-win64.zip`](https://github.com/ShikeChen01/feather-browser/releases/latest/download/Feather-win64.zip) | Full dual-engine build: tuned WebView2 compatibility host **+** sandboxed pure-Rust `--engine feather` engine (`feather-viewer.exe`) |
| **macOS (Apple Silicon)** | **[`feather-macos-arm64.tar.gz`](https://github.com/ShikeChen01/feather-browser/releases/latest/download/feather-macos-arm64.tar.gz)** | Compatibility host (tuned Chromium + PAC blocker + RAM watchdog + control API). *Native `--engine feather` port in active development ([roadmap](docs/LINUX_PORT.md)).* |
| **macOS (Intel)** | **[`feather-macos-x64.tar.gz`](https://github.com/ShikeChen01/feather-browser/releases/latest/download/feather-macos-x64.tar.gz)** | Compatibility host (tuned Chromium + PAC blocker + RAM watchdog + control API). *Native `--engine feather` port in active development ([roadmap](docs/LINUX_PORT.md)).* |

[Checksums (`SHA256SUMS.txt`)](https://github.com/ShikeChen01/feather-browser/releases/latest/download/SHA256SUMS.txt) · [All Releases](https://github.com/ShikeChen01/feather-browser/releases)

---

## 30-Second AI Agent Quickstart

### 1. Linux / Docker / macOS — Headless CDP Fleet (Compatibility Host)

```bash
curl -fsSL https://github.com/ShikeChen01/feather-browser/releases/latest/download/feather-linux-x64.tar.gz | tar -xz

# Start headless agent host with 4,805-domain blocker, memory budget & loopback fleet API
./feather-linux-x64/feather \
  --headless \
  --remote-debugging-port 9222 \
  --control-port 9333 \
  --memory-budget-mb 800
# (Add --no-sandbox inside unprivileged Linux Docker containers)
```

Connect Playwright, Puppeteer, or Browser-Use in 1 line:

```javascript
import { chromium } from 'playwright';
const browser = await chromium.connectOverCDP('http://127.0.0.1:9222');
const page = await browser.newPage();
await page.goto('https://github.com');
```

Fleet control endpoints on `127.0.0.1:9333` (no CDP boilerplate required):
`GET /state` · `GET /memory` · `GET /open?url=...` · `GET /unload_others` · `GET /quit`

### 2. Pure-Rust Headless Engine (`--engine feather`) & Official MCP Server (`mcp/`)

Run Feather's own 28-crate Rust engine headless with zero Chromium or WebView2 (Windows today; [Linux & macOS port in progress](docs/LINUX_PORT.md)):

```powershell
# Pure-Rust sandboxed headless engine over CDP (~15 MB / 1 tab)
feather.exe --engine feather --headless --remote-debugging-port 9222
```

Or attach the official 31-tool [Model Context Protocol (MCP)](https://modelcontextprotocol.io) server in [`mcp/`](mcp/) directly to Claude Code, Antigravity, Cursor, Windsurf, or Claude Desktop — giving agents structured text-outline snapshots (`[Sign in](e4)` with same-origin iframe support), batch form fill, file upload, hover/drag, viewport resize, native console & network inspection, JS dialog handling, custom headers, viewport/full-page PNG screenshots, isolated temporary profiles, and multi-tab control:

```bash
cd mcp
npm install
npm run build

# Register with Claude Code (user-wide)
claude mcp add --scope user feather -- node <path-to-feather-browser>/mcp/dist/index.js

# Register with Antigravity CLI
agy mcp add feather node <path-to-feather-browser>/mcp/dist/index.js
```

See [`mcp/README.md`](mcp/README.md) for the complete 31-tool reference, JSON client config, and end-to-end smoke tests (`npm run smoke`).

---

## Built for Agents, Compatible with Chrome

Feather's pure-Rust engine (`engine/`, ~309k LOC across 28 crates, 20 of which are `#![forbid(unsafe_code)]`, with only **one** external runtime crate: `unicode-id-start`) focuses specifically on the web platform, layout, JavaScript, and CDP primitives that AI agents use every day — optimizing for low RAM, fast startup, and sandbox isolation:

| Subsystem | Stock Chromium | Feather Pure-Rust Engine (`--engine feather`) | Agent-First Advantage |
| --- | --- | --- | --- |
| **JavaScript** | V8 4-tier JIT + WebAssembly | Clean-room bytecode interpreter (**52,860 / 53,801 = 98.25% `test262`**, 0 crashes); JIT-free | Keeps per-tab RAM tiny and enables strict kernel W^X / ACG sandboxing |
| **Rendering** | Skia + Viz + ANGLE GPU process, WebGL / WebGPU | CPU / 2D painting (HTML5, CSS/Flex/Grid, Canvas 2D, SVG, Shadow DOM); **5,635 / 5,828** WPT CSS2 reftests | Delivers crisp layout, DOM, and screenshots while skipping Chromium's ~100–200 MB GPU process |
| **Networking** | Custom `//net` + BoringSSL + HTTP/3 | Delegates TLS/HTTP/2/certs to the OS (`WinHTTP` today; Unix backend planned); RFC 6265 cookies, RFC 9111 cache & CORS in Rust | Keeps the binary tiny and lets the host OS handle TLS and root certificates |
| **Isolation** | Multi-process + OOPIF Site Isolation | Broker + OS-sandboxed content worker (Windows AppContainer + Low-IL + ACG + Job Object; Linux seccomp/Landlock/namespaces & macOS Seatbelt planned) | Strong per-tab isolation at ~15 MB/tab with a minimal process tree |
| **Web APIs** | Full desktop web platform | Core agent web: HTML5/XML, DOM, Events, Shadow DOM, Custom Elements, Fetch, WebSockets, WebStorage, History, Timers, CSP, Chrome-compatible CDP + 31 MCP tools | Built for everyday agent browsing; desktop-heavy APIs (WebAssembly, IndexedDB, Service Workers, WebRTC, WebGL/WebGPU, DRM, Extensions) are served by Compatibility Host mode |

For workloads requiring WebGL, WebRTC, WebAssembly, or IndexedDB, run Feather's **Compatibility Host** (default on Linux, macOS, and Windows) for full Chromium parity at 2x–20x lower RAM.

---

## Memory Benchmarks

### Pure-Rust Headless Engine (`--engine feather --headless`, Windows)

- **1 headless tab:** **14.9 MB** private RAM (vs ~144 MB headless Chrome on the same local pages)
- **10 headless tabs:** **58.9 MB** private RAM (vs ~263 MB headless Chrome)
- **Spec & protocol checks:** **98.25% `test262`** (52,860 / 53,801, 0 crashes), **5,635 / 5,828** WPT CSS2 reftests, **17 / 17** local CDP checks, **39 / 39** `mcp/` end-to-end tool checks.

### Compatibility Host vs. Stock Google Chrome 158 (10 Live Websites, Zero Extensions)

| Workload (10 Live Public Sites) | Feather Compatibility Host | Google Chrome 158 | Memory Saved |
| --- | ---: | ---: | ---: |
| **Cold Idle** | **2.7 MB** | ~140 MB | **~50x less** |
| **1 Agent Tab** (DuckDuckGo) | **78.5 MB** | 166.6 MB | **2.1x less (-53%)** |
| **5 Agent Tabs** | **224.5 MB** | 723.4 MB | **3.2x less (-69%)** |
| **10 Active Tabs** (browsing median) | **197.5 MB** | 1,407.2 MB | **7.1x less (-86%)** |
| **10 Idle Tabs** (+35 s auto-freeze) | **107.4 MB** | 1,283.3 MB | **11.9x less (-92%)** |
| **Background Tabs Unloaded** | **63.1 MB** | 1,284.1 MB | **20.3x less (-95%)** |

- **Compatibility verification (WebView2 host):** **2,544** Playwright page tests passing (98.2% of executed tests; see [full triage](docs/results/2026-11-24-playwright-full-triage.md)) and **18 / 18** CDP probe checks.

![Feather vs Chrome RAM comparison](docs/benchmarks/ram-comparison-bars.png)

See [`docs/BENCHMARKS.md`](docs/BENCHMARKS.md) for methodology, still frames, **performance profiles & tuning knobs**, and raw CSV/JSON telemetry.

### Performance Profiles & Tuning Knobs

Feather achieves 70%–95% RAM savings through deliberate defaults tuned for AI agent fleets. Each control is configurable so you can balance memory density against compute throughput or tab-resume latency:

| Mechanism | Memory Impact | Runtime Behavior | Configuration |
| --- | --- | --- | --- |
| **V8 `--optimize-for-size`** *(Compatibility Host)* | Smaller JS heaps per tab | Compact JS heaps; lower peak throughput on CPU-bound JS loops | Default on for agent fleets |
| **No BFCache / Prerender2 / SpareRenderer** *(Compatibility Host)* | Removes idle speculative processes & cached pages | Back/Forward navigations re-fetch rather than restoring cached in-memory snapshots | Default on for agent fleets |
| **Renderer cap (`--renderer-process-limit=6`)** | Prevents multi-tab process explosion | Tabs beyond 6 share existing renderer processes | `--renderer-limit <N>` (Linux/macOS) |
| **Headless `--disable-gpu`** *(Linux/macOS `--headless`)* | Drops dedicated GPU process (~100–200 MB) | Software rasterization in headless mode (windowed mode keeps GPU acceleration enabled) | Runs in headless mode; desktop/windowed keeps GPU enabled |
| **Auto-freeze (30 s) & auto-unload (600 s / budget)** | **92%–95%** idle RAM reduction | Brief wake-up on frozen tabs; full reload (preserving scroll) on unloaded tabs; paused background timers | `--memory-budget-mb <MB>`, `--discard-after-secs <SECS>`, `suspend_after_secs` (`0` = disable) |
| **Pure-Rust Engine (`--engine feather`)** | **~14.9 MB / 1 tab** (~10x smaller than Chrome) | JIT-free bytecode JS VM and CPU 2D renderer; scoped to core agent web APIs (use Compatibility Host for WebGL/Wasm/WebRTC/IndexedDB) | Switch per workload: `--engine feather` (max density) vs default Compatibility Host (full Chrome parity) |

#### Compute, Layout & Rendering Microbenchmarks

Reproducible locally via `node tools/bench-tradeoffs.mjs --auto` (Windows 11 x64, NVIDIA RTX 3070 Ti; raw JSON: [`2026-12-16-tradeoffs.json`](docs/results/2026-12-16-tradeoffs.json)):

| Workload (Lower ms = Faster) | Chrome (GPU on) | Chrome (`--disable-gpu` + `--optimize-for-size`)* | Feather WebView2 (GPU on) | Feather Pure-Rust (`--engine feather`) |
| --- | ---: | ---: | ---: | ---: |
| **WebGL 30-Frame Shader Draw** | **16.2 ms** (1,852 FPS) | **122.4 ms** (7.6×, SW fallback) | **18.0 ms** (1,667 FPS) | N/A (CPU 2D) |
| **JS Prime Sieve (`n = 150,000`)** | **1.9 ms** (V8 JIT) | **2.4 ms** (1.3×) | **3.2 ms** (1.7×) | **17.1 ms** (9.0×, JIT-free VM) |
| **JSON Round-Trip (2,500 objects)** | **0.7 ms** | **1.3 ms** (1.9×) | **1.8 ms** (2.6×) | **9.0 ms** (12.9×) |
| **DOM 3,000-Node Reflow** | **12.9 ms** | **11.9 ms** | **16.0 ms** (1.2×) | **24.2 ms** (1.9×) |
| **Canvas 2D (1,200 rects × 15f)** | **54.4 ms** (276 FPS) | *deferred SW queue* | **36.5 ms** (411 FPS) | **182.6 ms** (3.4×, CPU 2D) |
| **Back Navigation (`history.back`)** | **8.2 ms** (BFCache) | **13.9 ms** (1.7×, BFCache off) | **10.6 ms** (1.3×, BFCache off) | **12.1 ms** (1.5×) |

*\*Exact flags used by Feather's Linux/macOS `--headless` Compatibility Host. See full methodology & notes in [`docs/BENCHMARKS.md`](docs/BENCHMARKS.md#5-performance-profiles--tuning-knobs).*

---

## Roadmap: Native Linux & macOS Engine Port (In Active Development)

Most AI agent fleets run on **Linux servers and Docker containers**, and many developers build on **macOS**. Feather's Compatibility Host ships natively on both today, and **we are actively porting the pure-Rust engine (`engine/`) and MCP server to Linux/Docker and macOS** over a shared `#[cfg(unix)]` layer.

The architecture is already cleanly factored for Unix:
- **11 crates already compile and pass tests on Linux and macOS today** with zero OS dependencies (`dom`, `html`, `xml`, `css`, `url`, `style`, `forms`, `webcore`, `regexp`, `bigint`, `date`).
- **9 more core crates are pure `#![forbid(unsafe_code)]` Rust** (`cdp`, `security`, `js`, `fetch`, `canvas`, `layout`, `svg`, `runtime`, `reftest`) built purely on top of those leaf abstractions.
- **Only 8 thin OS-leaf crates** are being given native Unix/Linux/macOS backends to bring `--engine feather --headless` and `mcp/` natively to Linux, Docker, and macOS:

| Leaf Crate | Current Windows Backend | Planned Unix (Linux & macOS) Headless Backend |
| --- | --- | --- |
| `wincrypto` *(287 LOC)* | Windows CNG (`bcrypt.dll`) | `getrandom`/OS CSPRNG + OpenSSL/CommonCrypto SHA-2 (unlocks `cdp` & `security`) |
| `encoding` *(only `os.rs`)* | `kernel32` `MultiByteToWideChar` (CJK) | POSIX `iconv` or pure-Rust CJK table fallback |
| `icu` | Windows System32 `icu.dll` | System `libicu` / `libicucore` via `dlopen` (unlocks `feather-js` on Linux & macOS) |
| `net` | WinHTTP | `libcurl` (`dlopen`) or `rustls` HTTP/WS client (unlocks `feather-fetch`) |
| `gfx` | Direct2D / DirectWrite / WIC | Headless software 2D + FreeType/HarfBuzz/Fontconfig / Cairo (or CoreText on macOS) |
| `media` | Windows Media Foundation | Headless no-op stub first; GStreamer/FFmpeg later |
| `sandbox` | AppContainer + Low-IL + ACG + Job Object | Linux: `seccomp-bpf` + namespaces + Landlock + `PR_SET_PDEATHSIG`; macOS: Seatbelt + POSIX shm |
| `viewer` | Win32 window + `kernel32` memory/IPC | Headless Unix worker + `/proc` (Linux) / `proc_pidinfo` (macOS) memory + Unix domain sockets |

Follow our milestone-by-milestone engineering plan in **[`docs/LINUX_PORT.md`](docs/LINUX_PORT.md)**. Contributions to core engine crates, web-platform conformance, `mcp/` tools, and bug reports are always welcome — see **[`CONTRIBUTING.md`](CONTRIBUTING.md)** to get started!

---

## Documentation & Community

- **[Linux & macOS Engine Port Roadmap](docs/LINUX_PORT.md)** — Exact crate-by-crate plan to bring `--engine feather --headless` & `mcp/` to Linux, Docker, and macOS
- **[Official MCP Server](mcp/README.md)** — 31 stdio MCP tools (full Chrome/Playwright MCP parity) for Claude Code, Antigravity, Cursor, and AI agents
- **[Agent & CLI User Guide](docs/USER_GUIDE.md)** — Linux/Docker/macOS/Windows setup, Playwright/Puppeteer, CLI flags, and HTTP fleet control API
- **[Architecture](docs/ARCHITECTURE.md)** & **[Engine Internals](engine/docs/ARCHITECTURE.md)** — How both the Compatibility Host and the 28-crate pure-Rust engine work
- **[Benchmarks & Video](docs/BENCHMARKS.md)** — Side-by-side charts, still frames, and raw CSV/JSON telemetry
- **[Developer Guide](docs/DEVELOPER.md)** — Building & testing on Linux, macOS, and Windows
- **[Contributing Guide](CONTRIBUTING.md)** — Quickstart first PR guide, atomic commits, sandbox Rule-of-2 invariants, and review standards
- **[Security Policy](SECURITY.md)** & **[Code of Conduct](CODE_OF_CONDUCT.md)** — Private vulnerability reporting and community standards

MIT License — see [`LICENSE`](LICENSE) and [`THIRD_PARTY_NOTICES.md`](THIRD_PARTY_NOTICES.md).
