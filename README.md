# Feather Browser

**A lightweight, low-RAM browser runtime, clean-room Rust headless engine, and drop-in MCP server built for AI agents.**

[![Linux x64](https://img.shields.io/badge/Linux_x64-feather--linux--x64.tar.gz-1e293b?style=for-the-badge&logo=linux)](https://github.com/ShikeChen01/feather-browser/releases/latest/download/feather-linux-x64.tar.gz)
[![Windows Installer](https://img.shields.io/badge/Windows-FeatherSetup.exe-0f766e?style=for-the-badge&logo=windows)](https://github.com/ShikeChen01/feather-browser/releases/latest/download/FeatherSetup.exe)
[![macOS Apple Silicon](https://img.shields.io/badge/macOS_M1%2FM4-feather--macos--arm64.tar.gz-0284c7?style=for-the-badge&logo=apple)](https://github.com/ShikeChen01/feather-browser/releases/latest/download/feather-macos-arm64.tar.gz)
[![License: MIT](https://img.shields.io/badge/License-MIT-334155?style=for-the-badge)](LICENSE)

Feather is built for **AI agent workloads** (MCP, Playwright, Puppeteer, Browser-Use, Claude Code, Antigravity, and multi-agent web swarms) — engineered for ultra-low RAM, instant cold starts, and full Chrome DevTools Protocol (CDP) compatibility across **Windows, Linux, and macOS**.

Feather ships **two complementary modes** behind one CLI and CDP interface so every workload gets the exact right balance of memory density and GPU throughput:

1. **Pure-Rust Headless Engine (`--engine feather --headless`) + Official MCP Server (`mcp/`):** A 28-crate clean-room Rust browser engine (HTML5, DOM, Shadow DOM, CSS/Flex/Grid, Canvas 2D, SVG, JS at **98.25% `test262`**, **16/16** Chromium CDP `v1.5` parity including `Fetch.*` interception, `Emulation.*`, `Runtime.callFunctionOn`/`awaitPromise`, and zero-dependency `Page.printToPDF`, plus OS process sandboxing) running natively on **Windows, Linux, and macOS** — **15.3 MB for 1 tab (~204 tabs per 1 GB RAM)**, **84 ms cold start (2.9× faster than Chrome)**, **15.3 MB total binary footprint (34.7× smaller than Chrome)**, zero Chromium install, zero JIT, zero GPU process.
2. **Compatibility Host (`feather` default mode — Linux, macOS, Windows):** A low-overhead Rust host wrapping system Chromium (Linux/macOS) or GPU-accelerated WebView2 (Windows) with a 4,805-domain ad/tracker blocker, V8 memory tuning, automatic idle-tab hibernation, and a loopback fleet control API — delivering **2×–20× lower RAM** than stock Chrome while matching GPU-accelerated 3D WebGL and 60 FPS Canvas throughput.

[![Feather vs Chrome — 60-Second Live 10-Website Demo (click for 1080p MP4)](docs/benchmarks/feather-vs-chrome-preview.gif)](docs/benchmarks/feather-vs-chrome-60s-demo.mp4)

*60-second side-by-side live demo ([1080p MP4](docs/benchmarks/feather-vs-chrome-60s-demo.mp4)) · [Full 78s uncut recording](docs/benchmarks/feather-vs-chrome-demo.mp4)*

---

## Flagship Feature: Official Cross-Platform MCP Server (`mcp/`)

Feather's official [Model Context Protocol (MCP)](https://modelcontextprotocol.io) server is designed as a direct, high-density upgrade over Chromium-based browser MCP servers — giving AI agents compact `[Sign in](e4)` text outlines instead of bloated raw DOM dumps, running natively on **Windows, Linux, and macOS** at **~15 MB per tab**, and offering **1-line drop-in `@playwright/mcp` API compatibility**.

### Feather MCP vs. Standard Chromium MCP Servers

| Capability | Feather MCP (`feather-mcp-server`) | `@playwright/mcp` | `chrome-devtools-mcp` |
| --- | --- | --- | --- |
| **Memory per Session (1 tab)** | **~15.3 MB** (`--engine feather`) | ~140–250+ MB (Chromium) | ~140–250+ MB (Chrome) |
| **Browser Binary Footprint** | **15.3 MB** (zero Chromium install) | ~150–400 MB Chromium download | Local Chrome install (~530 MB) |
| **Cold Start to Ready** | **84 ms** (2.9× faster) | ~240–500+ ms | ~240–500+ ms |
| **Native Tool Count** | **37 `feather_*` tools** (44/44 checks) | ~21 `browser_*` tools | ~26 DevTools tools |
| **Drop-In `@playwright/mcp` Contract** | **Built-in (`--compat playwright`, 21 `browser_*` tools)** | Native | Separate schema |
| **Live Request Mocking (`Fetch.*`)** | **Built-in (`feather_mock_network`)** | External route scripts | Network inspection |
| **Full Environment Emulation** | **Built-in (`feather_emulate`: dark mode, UA, TZ, locale, geo, JS, cache)** | Viewport/UA flags | Emulation tool |
| **Zero-Dep `@media print` PDF** | **Built-in (`feather_pdf` / `browser_pdf_save`)** | Opt-in capability | Print/export |
| **Full Cookie CRUD & Same-Origin Iframes** | **Built-in (4 cookie tools + iframe refs)** | Partial | Inspect/script |
| **OS Sandbox & Ephemeral Profiles** | **AppContainer / seccomp-bpf / Seatbelt + temp profile per session** | Chromium sandbox | User or temp profile |

### 60-Second Setup & 1-Line Migration from `@playwright/mcp`

```bash
cd mcp
npm install
npm run build
```

**Option A — Full 37-Tool Native Mode (`feather_*`):**
```bash
# Claude Code (user-wide)
claude mcp add --scope user feather -- node <path-to-feather-browser>/mcp/dist/index.js

# Antigravity CLI
agy mcp add feather node <path-to-feather-browser>/mcp/dist/index.js
```

**Option B — 1-Line Drop-In `@playwright/mcp` Compatibility (`--compat playwright`):**
Keep your existing `@playwright/mcp` prompts and `browser_*` tool contract (`browser_navigate`, `browser_snapshot`, `browser_click`, `browser_fill_form`, `browser_file_upload`, `browser_evaluate`, `browser_take_screenshot`, `browser_pdf_save`, `browser_tabs`, etc.) by swapping one command line (or use `--compat both` for all 58 tools):

```json
{
  "mcpServers": {
    "playwright": {
      "command": "node",
      "args": ["<path-to-feather-browser>/mcp/dist/index.js", "--compat", "playwright"]
    }
  }
}
```

See the **[Complete Official MCP Guide (`docs/MCP.md`)](docs/MCP.md)** for the full 37-tool parameter reference, `browser_*` → `feather_*` migration table, architecture diagram, and 5 production agent recipes (plus [`mcp/README.md`](mcp/README.md)).

---

## Download (1-Click Releases)

| Platform | Direct Download | What's Included |
| --- | --- | --- |
| **Linux (x64)** | **[`feather-linux-x64.tar.gz`](https://github.com/ShikeChen01/feather-browser/releases/latest/download/feather-linux-x64.tar.gz)** | Dual-mode Linux build: native pure-Rust `--engine feather --headless` engine (`dlopen` OS backends + `seccomp-bpf`/`memfd_create` sandbox) **+** tuned Chromium Compatibility Host |
| **Windows 10/11 (x64)** | **[`FeatherSetup.exe`](https://github.com/ShikeChen01/feather-browser/releases/latest/download/FeatherSetup.exe)** (5.8 MB) · [`Feather-win64.zip`](https://github.com/ShikeChen01/feather-browser/releases/latest/download/Feather-win64.zip) | Full dual-engine build: GPU-accelerated WebView2 Compatibility Host **+** sandboxed pure-Rust `--engine feather` engine (`feather-viewer.exe`) |
| **macOS (Apple Silicon)** | **[`feather-macos-arm64.tar.gz`](https://github.com/ShikeChen01/feather-browser/releases/latest/download/feather-macos-arm64.tar.gz)** | Dual-mode macOS build: native pure-Rust `--engine feather --headless` engine (CommonCrypto, `libicucore`, `libcurl`, CoreGraphics/CoreText/ImageIO, Seatbelt) **+** tuned Chromium Compatibility Host |
| **macOS (Intel)** | **[`feather-macos-x64.tar.gz`](https://github.com/ShikeChen01/feather-browser/releases/latest/download/feather-macos-x64.tar.gz)** | Dual-mode macOS build: native pure-Rust `--engine feather --headless` engine **+** tuned Chromium Compatibility Host |

[Checksums (`SHA256SUMS.txt`)](https://github.com/ShikeChen01/feather-browser/releases/latest/download/SHA256SUMS.txt) · [All Releases](https://github.com/ShikeChen01/feather-browser/releases)

---

## 30-Second CLI & Playwright Quickstart

```bash
# Pure-Rust Headless Engine (Linux, macOS & Windows — 15.3 MB / 1 tab)
feather --engine feather --headless --remote-debugging-port 9222

# Compatibility Host (Full GPU/Chromium parity with ad blocker, memory budget & fleet API)
feather --headless --remote-debugging-port 9222 --control-port 9333 --memory-budget-mb 800
```

Connect Playwright, Puppeteer, or any CDP client over `http://127.0.0.1:9222`:

```javascript
import { chromium } from 'playwright';
const browser = await chromium.connectOverCDP('http://127.0.0.1:9222');
const page = await browser.newPage();
await page.goto('https://example.com');
```

Fleet control endpoints on `127.0.0.1:9333`: `GET /state` · `GET /memory` · `GET /open?url=...` · `GET /unload_others` · `GET /quit`

---

## Comprehensive `v1.5` Benchmarks & 60-Second Video Showcases

Every number below is reproducible locally on **Windows, Linux, and macOS** with zero third-party dependencies via `node tools/benchmark-suite.mjs --tabs 1,5,10,25 --runs 3` (raw JSON: [`2026-12-21-v15-benchmark.json`](docs/results/2026-12-21-v15-benchmark.json); full methodology & breakdowns in **[`docs/BENCHMARKS.md`](docs/BENCHMARKS.md)**).

### 1. AI Agent Workflow & Cold-Start Speed (60-Second Walkthrough)

[![60s AI Agent Workflow Benchmark (click for 1080p MP4)](docs/benchmarks/benchmark-agent-workflow-preview.gif)](docs/benchmarks/benchmark-agent-workflow-60s.mp4)

*60-second live capture ([1080p MP4](docs/benchmarks/benchmark-agent-workflow-60s.mp4)) — cold start, structured DOM outline, form fill, `Fetch.*` API mock, PNG screenshot, and PDF export vs. Headless Chrome.*

![Feather v1.5 Agent Operations & Cold-Start Latency](docs/benchmarks/v15-agent-latency.png)

| Benchmark Metric (Median of 3 Runs, Lower = Faster) | Feather Pure-Rust (`--engine feather`) | Headless Chrome 159 | Comparison |
| --- | ---: | ---: | ---: |
| **Cold Start to CDP Ready** | **84.0 ms** | 240.3 ms | **2.9× faster** |
| **Cold Start to First Interactive Page** | **118.2 ms** | 348.0 ms | **2.9× faster** |
| **Viewport PNG Screenshot (`captureScreenshot`)** | **18.9 ms** | 66.6 ms | **3.5× faster** |
| **Warm Page Navigation / DOM Outline Extract** | **21.8 ms / 1.4 ms** | 18.2 ms / 1.2 ms | Parity |
| **Zero-Dep `@media print` PDF 1.4 (`printToPDF`)** | **41.6 ms** | 37.2 ms | 1.1× |
| **Full 7-Step Warm AI Agent Workflow** | **139.5 ms** | 130.9 ms | Parity (at 8.9× less RAM) |
| **On-Disk Binary Footprint** | **15.3 MB** | 532.2 MB | **34.7× smaller** |

### 2. Fleet Density & Real-World Web Archetype Scaling (60-Second Walkthrough)

[![60s Fleet Density & Multi-Tab Scaling Benchmark (click for 1080p MP4)](docs/benchmarks/benchmark-fleet-scaling-preview.gif)](docs/benchmarks/benchmark-fleet-scaling-60s.mp4)

*60-second live capture ([1080p MP4](docs/benchmarks/benchmark-fleet-scaling-60s.mp4)) — ramping 1 → 5 → 10 → 25 concurrent tabs across 5 real-world web archetypes (Docs, News, E-Commerce, SPA Dashboard, 500-Row Table).*

![Feather v1.5 Fleet Density & Tab Scaling](docs/benchmarks/v15-fleet-scaling.png)

| Concurrent Headless Tabs | Feather Pure-Rust Private RAM (Procs) | Headless Chrome 159 Private RAM (Procs) | RAM Saved |
| --- | ---: | ---: | ---: |
| **1 Tab** | **15.3 MB** (2p) | 136.6 MB (11p) | **8.9× less RAM** |
| **5 Tabs** | **35.6 MB** (6p) | 183.7 MB (15p) | **5.2× less RAM** |
| **10 Tabs** | **60.4 MB** (11p) | 244.4 MB (20p) | **4.0× less RAM** |
| **25 Tabs** | **134.3 MB** (26p) | 424.6 MB (35p) | **3.2× less RAM** |
| **Marginal RAM / Tab & Fleet Density** | **4.96 MB/tab → ~204 tabs / 1 GB** | 12.00 MB/tab → ~74 tabs / 1 GB | **2.8× higher density** |

![Feather v1.5 Capability & Archetype Parity Scorecard](docs/benchmarks/v15-capability-scorecard.png)

- **Protocol & Standards Verification:** **16 / 16 (100%)** Chromium CDP `v1.5` parity, **100.0%** extracted text & link parity across all 5 real-world web archetypes (`34.2 ms` avg load vs Chrome `40.7 ms`), **98.25% `test262`** (52,860 / 53,801), **5,635 / 5,828** WPT CSS2 reftests, **44 / 44** native MCP smoke checks (37 tools), and **13 / 13** Playwright MCP compat checks (21 `browser_*` tools).
- **Compatibility Host (10 Live Public Websites vs. Chrome 158):** **2.7 MB** cold idle (**~50× less**), **78.5 MB** at 1 tab (**2.1× less**), **197.5 MB** at 10 active tabs (**7.1× less**), **107.4 MB** at 10 idle frozen tabs (**11.9× less**), and **63.1 MB** after background unload (**20.3× less**); **2,544** Playwright page tests passing (98.2%).

---

## Engineered Tradeoffs: RAM Management vs. Intensive 3D Graphics & Compute

Feather achieves **3×–20× RAM savings** and **2.9× faster cold starts** by making deliberate, explicit architectural choices—dropping Chromium's GPU compositor process and V8's multi-tier JIT in Pure-Rust mode, and tuning V8/BFCache/hibernation in Compatibility Host mode.

Here is the exact tradeoff, including our **worst-case stress benchmarks**, shown live in a 60-second 3-panel video so you can see and feel the difference directly:

[![60s Performance & Intensive Graphics Tradeoff Showcase (click for 1080p MP4)](docs/benchmarks/tradeoff-graphics-preview.gif)](docs/benchmarks/tradeoff-graphics-60s.mp4)

*60-second 3-panel live capture ([1080p MP4](docs/benchmarks/tradeoff-graphics-60s.mp4)) — Google Chrome (GPU On) vs. Feather Compatibility Host (WebView2 GPU On) vs. Feather Pure-Rust (`--engine feather`, CPU 2D) running 3D WebGL shaders, 1,200 animated Canvas 2D particles, heavy JS compute, and BFCache navigation.*

### Side-by-Side Stress & Worst-Case Matrix

| Workload (Stress / Worst-Case Tests) | Google Chrome (GPU On) | Feather Compatibility Host (WebView2, GPU On) | Feather Pure-Rust (`--engine feather`) | Architectural Tradeoff & Why |
| --- | ---: | ---: | ---: | --- |
| **3D WebGL Shader + Rotating Mesh** | **60 FPS** (`16.2 ms`, 139.6 MB) | **60 FPS** (`18.0 ms`, **67.1 MB — 2.1× less RAM**) | **CPU 2D only** (**13.9 MB — 10.0× less RAM**) | Pure-Rust omits the ~100–200 MB GPU/ANGLE process; run Compatibility Host for full hardware WebGL at half Chrome's RAM |
| **Canvas 2D (1,200 animated rects/particles)** | **54.4 ms** (`157.2 MB`) | **36.5 ms** (**74.2 MB — 2.1× less RAM**) | **182.6 ms** (3.4× slower, CPU 2D, **17.1 MB — 9.2× less RAM**) | Pure-Rust paints on CPU with zero GPU process, delivering smooth DOM/screenshots while trading away 60 FPS continuous Canvas animation |
| **Heavy JS Prime Sieve (`n = 150,000`)** | **1.9 ms** (V8 TurboFan JIT) | **3.2 ms** (V8 `--optimize-for-size`) | **17.1 ms** (9.0× slower, JIT-free VM) | JIT-free bytecode interpreter enforces strict kernel W^X / ACG sandboxing and tiny per-tab RAM |
| **Large JSON Round-Trip (2,500 objects)** | **0.7 ms** | **1.8 ms** (2.6×) | **9.0 ms** (12.9×, JIT-free VM) | Same JIT-free security & RAM trade; typical page DOM extraction still runs in **1.4 ms** |
| **DOM 3,000-Node Mutation + Reflow** | **12.9 ms** | **16.0 ms** (1.2×) | **24.2 ms** (1.9×) | Clean-room Rust layout engine stays within 2× of Blink on massive synthetic reflows |
| **`Fetch.*` Live Request Intercept** | **5.5 ms** | — | **38.5 ms** (7.0×) | Cross-process Rule-of-2 broker round-trip isolates untrusted worker memory from host network stack |
| **Back Navigation (`history.back`)** | **8.2 ms** (BFCache on) | **10.6 ms** (1.3×, BFCache off) | **12.1 ms** (1.5×) | Disabling BFCache eliminates retained stale page trees in RAM at a ~4 ms re-fetch cost |
| **Strict Sandbox Web Platform Boundaries** | 12 / 12 | Full Chromium | **10 / 12** (see note) | Pure-Rust enforces AppContainer network isolation (direct loopback `ws://` gated) and tracks form-radio JS edge cases openly in [`docs/BENCHMARKS.md`](docs/BENCHMARKS.md) |

**Choosing the Right Mode:**
- **Use `--engine feather --headless` (or `mcp/`):** AI agent swarms, MCP browsing, structured DOM extraction, forms, API mocking, PNG screenshots, `@media print` PDFs, CI testing, and high-density containers (**15.3 MB/tab, 204 tabs/GB, 84 ms cold start**).
- **Use Feather Compatibility Host (`feather` default mode):** 3D WebGL scenes, 60 FPS Canvas/video apps, WebRTC, WebAssembly, IndexedDB, or heavy client-side JS compute — matching Chrome's GPU rendering speed while cutting RAM **2×–20×**.

---

## Native Cross-Platform Engine Architecture (Windows, Linux & macOS)

All 28 engine crates build, pass CI, and run natively across **Windows, Linux, and macOS** — **20 core crates are `#![forbid(unsafe_code)]` pure Rust** with only **one** external runtime crate (`unicode-id-start`), paired with **8 thin OS-leaf crates**:

| Leaf Crate | Windows Backend | Linux Backend | macOS Backend |
| --- | --- | --- | --- |
| `wincrypto` | Windows CNG (`bcrypt.dll`) | `dlopen` OpenSSL `libcrypto` + `getrandom` | CommonCrypto (`libSystem`) |
| `encoding` | `kernel32` `MultiByteToWideChar` | POSIX `iconv` | POSIX `iconv` |
| `icu` | System32 `icu.dll` | `dlopen` `libicuuc` / `libicui18n` | `dlopen` `/usr/lib/libicucore.A.dylib` |
| `net` | WinHTTP (HTTP/2 & WebSocket) | `dlopen` `libcurl` + POSIX TLS/WS | `dlopen` `libcurl` + POSIX TLS/WS |
| `media` | Windows Media Foundation + WASAPI | Pure-Rust WAV decoder + headless sink | Pure-Rust WAV decoder + headless sink |
| `gfx` | Direct2D / DirectWrite / WIC | `dlopen` Cairo, FreeType, Fontconfig, HarfBuzz, libjpeg, libwebp, zlib | CoreGraphics, CoreText, ImageIO |
| `sandbox` | AppContainer + Low-IL + ACG + Job Object | `seccomp-bpf` + namespaces + `PR_SET_PDEATHSIG` + `memfd_create` | Seatbelt (`sandbox_init`) + POSIX shm |
| `viewer` | Headless broker/worker, CDP, Win32 `--window` | Headless broker/worker, CDP, `/proc` memory | Headless broker/worker, CDP, `proc_pidinfo`/Mach |

---

## Documentation & Community

- **[Official MCP Server Guide (`docs/MCP.md`)](docs/MCP.md)** — Flagship 37-tool guide, `@playwright/mcp` & `chrome-devtools-mcp` comparison, 1-line `--compat playwright` migration, and agent recipes (also [`mcp/README.md`](mcp/README.md))
- **[Benchmarks, Tradeoffs & 60s Videos (`docs/BENCHMARKS.md`)](docs/BENCHMARKS.md)** — All four 60-second showcase videos, charts, tuning profiles, worst-case telemetry, and raw CSV/JSON data
- **[Linux & macOS Native Engine Guide (`docs/LINUX_PORT.md`)](docs/LINUX_PORT.md)** — OS-leaf backends powering `--engine feather --headless` across Linux, Docker, and macOS
- **[Agent & CLI User Guide (`docs/USER_GUIDE.md`)](docs/USER_GUIDE.md)** — CLI flags, Playwright/Puppeteer setup, Docker usage, and HTTP fleet control API
- **[Architecture (`docs/ARCHITECTURE.md`)](docs/ARCHITECTURE.md)** & **[Engine Internals (`engine/docs/ARCHITECTURE.md`)](engine/docs/ARCHITECTURE.md)** — Pure-Rust engine + Compatibility Host architecture
- **[Developer Guide (`docs/DEVELOPER.md`)](docs/DEVELOPER.md)** & **[Contributing Guide (`CONTRIBUTING.md`)](CONTRIBUTING.md)** — Cross-platform builds, tests, atomic commits, and Rule-of-2 sandbox invariants
- **[Security Policy (`SECURITY.md`)](SECURITY.md)** & **[Code of Conduct (`CODE_OF_CONDUCT.md`)](CODE_OF_CONDUCT.md)**

MIT License — see [`LICENSE`](LICENSE) and [`THIRD_PARTY_NOTICES.md`](THIRD_PARTY_NOTICES.md).
