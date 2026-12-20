# Feather Browser

**A lightweight, low-RAM browser runtime and clean-room Rust headless engine built for AI agents.**

[![Linux x64](https://img.shields.io/badge/Linux_x64-feather--linux--x64.tar.gz-1e293b?style=for-the-badge&logo=linux)](https://github.com/ShikeChen01/feather-browser/releases/latest/download/feather-linux-x64.tar.gz)
[![Windows Installer](https://img.shields.io/badge/Windows-FeatherSetup.exe-0f766e?style=for-the-badge&logo=windows)](https://github.com/ShikeChen01/feather-browser/releases/latest/download/FeatherSetup.exe)
[![macOS Apple Silicon](https://img.shields.io/badge/macOS_M1%2FM4-feather--macos--arm64.tar.gz-0284c7?style=for-the-badge&logo=apple)](https://github.com/ShikeChen01/feather-browser/releases/latest/download/feather-macos-arm64.tar.gz)
[![License: MIT](https://img.shields.io/badge/License-MIT-334155?style=for-the-badge)](LICENSE)

Feather is a browser built specifically for **AI agent workloads** (Playwright, Puppeteer, Browser-Use, MCP, Claude Code, and multi-agent web swarms) — engineered for ultra-low RAM while staying **compatible with Chrome** via the Chrome DevTools Protocol (CDP) and modern web standards.

Feather ships **two complementary modes** across **Linux, macOS, and Windows** behind one CLI and Chrome DevTools Protocol (CDP) interface:

1. **Pure-Rust Headless Engine (`--engine feather --headless`) + Official 37-Tool MCP Server (`mcp/`):** A 28-crate clean-room Rust browser engine (HTML5, DOM, Shadow DOM, CSS/Flex/Grid, Canvas 2D, SVG, JS at **98.25% `test262`**, rich Chromium-compatible CDP including `Fetch.*` interception, `Emulation.*` overrides, `Runtime.callFunctionOn`/`awaitPromise`, and zero-dependency `Page.printToPDF`, plus OS process sandboxing) running natively on **Windows, Linux, and macOS** — **~14.9 MB for 1 headless tab, ~58.9 MB for 10 tabs**, zero Chromium, zero JIT, zero GPU process.
2. **Compatibility Host (`feather` default mode — Linux, macOS, Windows):** A low-overhead Rust host that wraps system Chromium (Linux/macOS) or tuned WebView2 (Windows) with a 4,805-domain ad/tracker blocker, V8/Chromium memory tuning, automatic idle-tab hibernation, and a loopback fleet control API — delivering **2x–20x lower RAM** than stock Chrome when full desktop Chromium parity is required.

[![Feather vs Chrome — 15-Second Live 10-Website Demo (click for 1080p MP4)](docs/benchmarks/feather-vs-chrome-preview.gif)](https://github.com/ShikeChen01/feather-browser/releases/latest/download/feather-vs-chrome-15s-demo.mp4)

*15-second side-by-side demo ([1080p MP4](https://github.com/ShikeChen01/feather-browser/releases/latest/download/feather-vs-chrome-15s-demo.mp4)) · [Full 78s uncut recording](https://github.com/ShikeChen01/feather-browser/releases/latest/download/feather-vs-chrome-demo.mp4)*

---

## Download (1-Click Releases)

| Platform | Direct Download | What's Included |
| --- | --- | --- |
| **Linux (x64)** | **[`feather-linux-x64.tar.gz`](https://github.com/ShikeChen01/feather-browser/releases/latest/download/feather-linux-x64.tar.gz)** | Dual-mode Linux build: native pure-Rust `--engine feather --headless` engine (`dlopen` OS backends + `seccomp-bpf`/`memfd_create` sandbox) **+** tuned Chromium Compatibility Host with 4,805-domain PAC blocker, RAM watchdog, and control API |
| **Windows 10/11 (x64)** | **[`FeatherSetup.exe`](https://github.com/ShikeChen01/feather-browser/releases/latest/download/FeatherSetup.exe)** (5.8 MB) · [`Feather-win64.zip`](https://github.com/ShikeChen01/feather-browser/releases/latest/download/Feather-win64.zip) | Full dual-engine build: tuned WebView2 Compatibility Host **+** sandboxed pure-Rust `--engine feather` engine (`feather-viewer.exe`) |
| **macOS (Apple Silicon)** | **[`feather-macos-arm64.tar.gz`](https://github.com/ShikeChen01/feather-browser/releases/latest/download/feather-macos-arm64.tar.gz)** | Dual-mode macOS build: native pure-Rust `--engine feather --headless` engine (CommonCrypto, `libicucore`, `libcurl`, CoreGraphics/CoreText/ImageIO, Seatbelt) **+** tuned Chromium Compatibility Host |
| **macOS (Intel)** | **[`feather-macos-x64.tar.gz`](https://github.com/ShikeChen01/feather-browser/releases/latest/download/feather-macos-x64.tar.gz)** | Dual-mode macOS build: native pure-Rust `--engine feather --headless` engine **+** tuned Chromium Compatibility Host |

[Checksums (`SHA256SUMS.txt`)](https://github.com/ShikeChen01/feather-browser/releases/latest/download/SHA256SUMS.txt) · [All Releases](https://github.com/ShikeChen01/feather-browser/releases)

---

## 30-Second AI Agent Quickstart

### 1. Pure-Rust Headless Engine (`--engine feather --headless`) — Linux, macOS & Windows

Run Feather's 28-crate clean-room Rust engine headless on **Linux, macOS, or Windows** with zero Chromium or WebView2 (~15 MB / 1 tab):

```bash
# Linux & macOS
feather --engine feather --headless --remote-debugging-port 9222

# Windows PowerShell
feather.exe --engine feather --headless --remote-debugging-port 9222
```

Connect Playwright, Puppeteer, or any CDP client over `http://127.0.0.1:9222`:

```javascript
import { chromium } from 'playwright';
const browser = await chromium.connectOverCDP('http://127.0.0.1:9222');
const page = await browser.newPage();
await page.goto('https://example.com');
```

### 2. Official 37-Tool Cross-Platform MCP Server (`mcp/`)

Attach the official **37-tool** [Model Context Protocol (MCP)](https://modelcontextprotocol.io) server in [`mcp/`](mcp/) directly to Claude Code, Antigravity, Cursor, Windsurf, or Claude Desktop on **Linux, macOS, or Windows** — giving agents structured text-outline snapshots (`[Sign in](e4)` with same-origin iframe support), batch form fill, file upload, hover/drag, viewport & media/locale/timezone/geolocation/UA emulation, request interception (`Fetch.*`), cookie CRUD, native console/exception/network body inspection, JS dialog handling, `Page.setDocumentContent`, zero-dependency PDF export (`Page.printToPDF`), viewport/full-page PNG screenshots, isolated temporary profiles, and multi-tab control:

```bash
cd mcp
npm install
npm run build

# Register with Claude Code (user-wide)
claude mcp add --scope user feather -- node <path-to-feather-browser>/mcp/dist/index.js

# Register with Antigravity CLI
agy mcp add feather node <path-to-feather-browser>/mcp/dist/index.js
```

See [`mcp/README.md`](mcp/README.md) for the complete 37-tool reference, JSON client config, and end-to-end smoke tests (`npm run smoke`).

### 3. Compatibility Host — Full Desktop Chromium Fleet (Linux, macOS & Windows)

```bash
curl -fsSL https://github.com/ShikeChen01/feather-browser/releases/latest/download/feather-linux-x64.tar.gz | tar -xz

# Start headless Compatibility Host with 4,805-domain blocker, memory budget & loopback fleet API
./feather-linux-x64/feather \
  --headless \
  --remote-debugging-port 9222 \
  --control-port 9333 \
  --memory-budget-mb 800
# (Add --no-sandbox inside unprivileged Linux Docker containers)
```

Fleet control endpoints on `127.0.0.1:9333` (no CDP boilerplate required):
`GET /state` · `GET /memory` · `GET /open?url=...` · `GET /unload_others` · `GET /quit`

---

## Built for Agents, Compatible with Chrome

Feather's pure-Rust engine (`engine/`, 28 crates — 20 of which are `#![forbid(unsafe_code)]`, with only **one** external runtime crate: `unicode-id-start`) focuses on the web platform, layout, JavaScript, and Chromium CDP primitives that AI agents use every day — optimizing for low RAM, fast startup, and kernel sandbox isolation across **Windows, Linux, and macOS**:

| Subsystem | Stock Chromium | Feather Pure-Rust Engine (`--engine feather`) | Agent-First Advantage |
| --- | --- | --- | --- |
| **JavaScript** | V8 4-tier JIT + WebAssembly | Clean-room bytecode interpreter (**52,860 / 53,801 = 98.25% `test262`**, 0 crashes); JIT-free | Keeps per-tab RAM tiny and enables strict kernel W^X / ACG sandboxing |
| **Rendering & PDF** | Skia + Viz + ANGLE GPU process | CPU 2D painting (HTML5, CSS/Flex/Grid, Canvas 2D, SVG, Shadow DOM) + zero-dependency PDF 1.4 writer (`Page.printToPDF`); **5,635 / 5,828** WPT CSS2 reftests | Crisp layout, DOM, PNG screenshots, and PDF export without Chromium's ~100–200 MB GPU process |
| **Networking** | Custom `//net` + BoringSSL + HTTP/3 | Delegates TLS/HTTP/2/certs to the OS (`WinHTTP` on Windows; `dlopen` `libcurl` on Linux & macOS); RFC 6265 cookies, RFC 9111 cache & CORS in Rust | Tiny binary footprint using host OS TLS and system root certificates |
| **Isolation** | Multi-process + OOPIF Site Isolation | Broker + OS-sandboxed content worker (**Windows:** AppContainer + Low-IL + ACG + Job Object; **Linux:** `seccomp-bpf` + namespaces + `PR_SET_PDEATHSIG` + `memfd_create`; **macOS:** Seatbelt + POSIX shm) | Strong Rule-of-2 content isolation at ~15 MB/tab with a minimal process tree |
| **CDP & Agent APIs** | Full Chrome DevTools Protocol | Chromium-aligned CDP (`Runtime.*` with `awaitPromise`/`callFunctionOn`/RemoteObjects, `Page.*` with `setDocumentContent`/`printToPDF`/dialogs, `Network.*` with response bodies & cookie CRUD, `Emulation.*` UA/media/timezone/locale/geo/JS overrides, `DOM.*` describe/focus/file upload, `Fetch.*` interception) + **37 MCP tools** | Native agent control over standard CDP and MCP; workloads requiring WebGL, WebRTC, WebAssembly, or IndexedDB run via Compatibility Host mode |

---

## Memory Benchmarks

### Pure-Rust Headless Engine (`--engine feather --headless`)

- **1 headless tab:** **14.9 MB** private RAM (vs ~144 MB headless Chrome on the same local pages)
- **10 headless tabs:** **58.9 MB** private RAM (vs ~263 MB headless Chrome)
- **Spec & protocol checks:** **98.25% `test262`** (52,860 / 53,801, 0 crashes), **5,635 / 5,828** WPT CSS2 reftests, full Chromium CDP integration coverage across Windows and Linux, and cross-platform 37-tool `mcp/` verification.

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
| **V8 `--optimize-for-size`** *(Compatibility Host)* | Smaller JS heaps per tab | Compact JS heaps tuned for multi-tab density | Default on for agent fleets |
| **No BFCache / Prerender2 / SpareRenderer** *(Compatibility Host)* | Removes idle speculative processes & cached pages | Back/Forward navigations re-fetch fresh state | Default on for agent fleets |
| **Renderer cap (`--renderer-process-limit=6`)** | Prevents multi-tab process explosion | Tabs beyond 6 share existing renderer processes | `--renderer-limit <N>` (Linux/macOS) |
| **Headless `--disable-gpu`** *(Linux/macOS `--headless`)* | Drops dedicated GPU process (~100–200 MB) | Software rasterization in headless mode (windowed mode keeps GPU acceleration enabled) | Runs in headless mode; desktop/windowed keeps GPU enabled |
| **Auto-freeze (30 s) & auto-unload (600 s / budget)** | **92%–95%** idle RAM reduction | Brief wake-up on frozen tabs; full reload (preserving scroll) on unloaded tabs; paused background timers | `--memory-budget-mb <MB>`, `--discard-after-secs <SECS>`, `suspend_after_secs` (`0` = disable) |
| **Pure-Rust Engine (`--engine feather --headless`)** | **~14.9 MB / 1 tab** (~10x smaller than Chrome) | JIT-free bytecode JS VM and CPU 2D renderer on Windows, Linux, and macOS | Switch per workload: `--engine feather` (max density) vs default Compatibility Host (full Chrome parity) |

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

## Native Cross-Platform Engine Architecture (Windows, Linux & macOS)

All 28 engine crates build and run natively across **Windows, Linux, and macOS**:
- **20 core crates are `#![forbid(unsafe_code)]` pure Rust**, sharing zero-dependency web-platform logic across every OS.
- **8 thin OS-leaf crates** bind directly to native platform primitives via `dlopen` / OS frameworks with zero added third-party runtime crates:

| Leaf Crate | Windows Backend | Linux Backend | macOS Backend |
| --- | --- | --- | --- |
| `wincrypto` | Windows CNG (`bcrypt.dll`) | `dlopen` OpenSSL `libcrypto` + `getrandom` | CommonCrypto (`libSystem`) |
| `encoding` | `kernel32` `MultiByteToWideChar` (`os.rs`) | POSIX `iconv` (`os.rs`) | POSIX `iconv` (`os.rs`) |
| `icu` | System32 `icu.dll` | `dlopen` `libicuuc` / `libicui18n` | `dlopen` `/usr/lib/libicucore.A.dylib` |
| `net` | WinHTTP (HTTP/2 & WebSocket) | `dlopen` `libcurl` + POSIX TLS/WS | `dlopen` `libcurl` + POSIX TLS/WS |
| `media` | Windows Media Foundation + WASAPI | Pure-Rust WAV decoder + headless sink | Pure-Rust WAV decoder + headless sink |
| `gfx` | Direct2D / DirectWrite / WIC | `dlopen` Cairo, FreeType, Fontconfig, HarfBuzz, libjpeg, libwebp, zlib | CoreGraphics, CoreText, ImageIO |
| `sandbox` | AppContainer + Low-IL + ACG + Job Object | `seccomp-bpf` + namespaces + `PR_SET_PDEATHSIG` + `memfd_create` | Seatbelt (`sandbox_init`) + POSIX shm |
| `viewer` | Headless broker/worker, CDP, Win32 `--window`, `K32GetProcessMemoryInfo` | Headless broker/worker, CDP, `/proc` memory, POSIX file URLs | Headless broker/worker, CDP, `proc_pidinfo`/Mach memory, POSIX file URLs |

See **[`docs/LINUX_PORT.md`](docs/LINUX_PORT.md)** for the full platform backend architecture and runtime library details. Contributions to core engine crates, web-platform conformance, and `mcp/` tools are welcome — see **[`CONTRIBUTING.md`](CONTRIBUTING.md)** to get started.

---

## Documentation & Community

- **[Linux & macOS Native Engine Guide](docs/LINUX_PORT.md)** — Architecture and OS-leaf backends powering `--engine feather --headless` across Linux, Docker, and macOS
- **[Official MCP Server](mcp/README.md)** — 37 cross-platform stdio MCP tools for Claude Code, Antigravity, Cursor, and AI agents
- **[Agent & CLI User Guide](docs/USER_GUIDE.md)** — Linux/Docker/macOS/Windows setup, Playwright/Puppeteer, CLI flags, and HTTP fleet control API
- **[Architecture](docs/ARCHITECTURE.md)** & **[Engine Internals](engine/docs/ARCHITECTURE.md)** — How both the pure-Rust engine and Compatibility Host work
- **[Benchmarks & Video](docs/BENCHMARKS.md)** — Side-by-side charts, still frames, and raw CSV/JSON telemetry
- **[Developer Guide](docs/DEVELOPER.md)** — Building & testing across Linux, macOS, and Windows
- **[Contributing Guide](CONTRIBUTING.md)** — Quickstart first PR guide, atomic commits, sandbox Rule-of-2 invariants, and review standards
- **[Security Policy](SECURITY.md)** & **[Code of Conduct](CODE_OF_CONDUCT.md)** — Private vulnerability reporting and community standards

MIT License — see [`LICENSE`](LICENSE) and [`THIRD_PARTY_NOTICES.md`](THIRD_PARTY_NOTICES.md).
