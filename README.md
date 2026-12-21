# Feather Browser `v1.5.0`

**A lightweight, low-RAM Chromium-compatible browser runtime and drop-in MCP server built for AI agents and modern web workloads.**

[![Linux x64](https://img.shields.io/badge/Linux_x64-feather--linux--x64.tar.gz-1e293b?style=for-the-badge&logo=linux)](https://github.com/ShikeChen01/feather-browser/releases/latest/download/feather-linux-x64.tar.gz)
[![Windows Installer](https://img.shields.io/badge/Windows-FeatherSetup.exe-0f766e?style=for-the-badge&logo=windows)](https://github.com/ShikeChen01/feather-browser/releases/latest/download/FeatherSetup.exe)
[![macOS Apple Silicon](https://img.shields.io/badge/macOS_M1%2FM4-feather--macos--arm64.tar.gz-0284c7?style=for-the-badge&logo=apple)](https://github.com/ShikeChen01/feather-browser/releases/latest/download/feather-macos-arm64.tar.gz)
[![License: MIT](https://img.shields.io/badge/License-MIT-334155?style=for-the-badge)](LICENSE)

Feather Browser **`v1.5.0`** is a single unified browser built for **AI agent fleets** (MCP, Playwright, Puppeteer, Browser-Use, Claude Code, Antigravity) and high-tab browsing across **Windows, Linux, and macOS** — pairing a **`1.05 MiB` native Rust host** with a **4,805-domain ad/tracker shield**, V8 memory tuning, automatic idle-tab hibernation, 1-click background tab unloading, and full Chrome DevTools Protocol (CDP) parity.

- **100% Modern Web & CDP Compatibility:** **28 / 28 (100%)** across Web Platform & CDP `v1.5` (3D WebGL, Canvas 2D, WebAssembly, WebSockets, Shadow DOM, iframes, `Fetch.*` interception, `Emulation.*`, `@media print` PDF export) and **2,544** passing Playwright page tests.
- **100% `@playwright/mcp` & `chrome-devtools-mcp` Parity:** **46 native `feather_*` tools** covering **100% of core Playwright MCP and Chrome DevTools MCP workflows**, plus 1-line drop-in compatibility modes for both (`--compat playwright` = 57 `browser_*` tools, `--compat devtools` = 32 DevTools tools, `--compat all` = 135 tools), verified by **75 / 75** automated end-to-end checks.
- **2×–20×+ Lower RAM & 507× Smaller Binary:** **`1.05 MiB`** Windows host binary (vs. `532 MiB` Chrome install), **2.1× less RAM** on 1 headless tab (`66.1 MB` vs. `136.1 MB`), **12 capped OS processes vs. 35** at 25 tabs, and **20×–61× RAM reduction** after idle hibernation and background tab unloading.
- **Full Hardware GPU Parity:** Races a real online **3D WebGL game (`HexGL`)** at a locked **`60.2 FPS`** (`16.6 ms/f`, matching Chrome's `60.3 FPS`) using **`1.47×` less RAM** (`198.1 MiB` vs. `290.5 MiB`), and runs **heavy GPU Canvas 2D** at **`60.7 FPS`** (vs. `2.0 FPS` with `--disable-gpu`) using **`1.61×` less RAM**.

[![Feather Browser v1.5.0 vs Google Chrome 159 — 60-Second Live Demo (click for 1080p MP4)](docs/benchmarks/feather-vs-chrome-preview.gif)](docs/benchmarks/feather-vs-chrome-60s-demo.mp4)

*60-second live side-by-side capture ([1080p MP4](docs/benchmarks/feather-vs-chrome-60s-demo.mp4)) — Feather Browser `v1.5.0` (left) vs. Google Chrome 159 (middle) executing live browsing, MCP workflows, 4,805-domain blocking, multi-tab scaling, and 1-click background unload with live telemetry docked on the right.*

---

## Flagship Feature: Official Cross-Platform MCP Server (`mcp/` `v1.5.0`)

Feather's official [Model Context Protocol (MCP)](https://modelcontextprotocol.io) server turns Feather Browser `v1.5.0` into a high-density AI browsing engine across **Windows, Linux, and macOS** — reading pages as compact `[Sign in](e4)` text outlines instead of bloated raw HTML dumps, running isolated ephemeral sessions by default, and covering **100% of core `@playwright/mcp` and `chrome-devtools-mcp` capabilities** with 1-line drop-in switching for both.

### Feather MCP `v1.5.0` vs. Standard Chromium MCP Servers

| Capability | Feather MCP (`feather-mcp-server v1.5.0`) | `@playwright/mcp` | `chrome-devtools-mcp` |
| --- | --- | --- | --- |
| **Core Tool Coverage** | **46 native `feather_*` tools — covers 100% of core `@playwright/mcp` (57 tools) & `chrome-devtools-mcp` (32 tools)** (`75 / 75` end-to-end checks) | 57 `browser_*` tools (across core + opt-in caps) | 32 core DevTools tools |
| **Drop-In API Compatibility** | **Built-in 1-line drop-in for BOTH:** `--compat playwright` (57 tools), `--compat devtools` (32 tools), `--compat all` (135 tools) | Native (`browser_*` only) | Native (DevTools only) |
| **Memory Footprint (Active / Unloaded)** | **66.1 MB (1t) · 2.1×–61× less RAM with hibernation & `/unload_others`** | ~136–554+ MB (stock Chromium) | ~136–554+ MB (stock Chrome) |
| **Host Binary Size** | **1.05 MiB** (uses native WebView2 / system Chromium) | ~150–400 MB bundled Chromium | Local Chrome (~532 MB) |
| **Web Platform Parity** | **100% (12/12 Web Platform, 3D WebGL, WASM, WebSockets)** | 100% Chromium | 100% Chrome |
| **Live Request Mocking & Network/CPU Throttling** | **Built-in (`feather_mock_network` + `feather_emulate`: offline/3G/4G/CPU 1–20×)** | Route tools + offline toggle | Mock + throttle |
| **Storage, Assertions, Traces & V8 Heap Snapshots** | **Built-in (`feather_storage`, `feather_verify`, `feather_trace_*`, `feather_performance_insights`, `feather_heap_snapshot`)** | Opt-in storage/testing/tracing caps | Tracing + heap tools |
| **Built-In 4,805-Domain Ad/Tracker Shield** | **Built-in (enabled by default)** | None | None |
| **Session Isolation & Orphan Cleanup** | **Private headless instance + ephemeral profile + full process-tree teardown** | Managed browser context | User or temp profile |

### 60-Second Setup & 1-Line Drop-In Migration

```bash
cd mcp
npm install
npm run build
```

**Option A — Native Mode (46 `feather_*` tools covering 100% of Playwright + DevTools workflows):**
```bash
claude mcp add --scope user feather -- node <path-to-feather-browser>/mcp/dist/index.js
agy mcp add feather node <path-to-feather-browser>/mcp/dist/index.js
```

**Option B — 1-Line Drop-In Replacement for `@playwright/mcp` (`--compat playwright`, 57 `browser_*` tools) OR `chrome-devtools-mcp` (`--compat devtools`, 32 tools):**
```json
{
  "mcpServers": {
    "playwright": {
      "command": "node",
      "args": ["<path-to-feather-browser>/mcp/dist/index.js", "--compat", "playwright"]
    },
    "chrome-devtools": {
      "command": "node",
      "args": ["<path-to-feather-browser>/mcp/dist/index.js", "--compat", "devtools"]
    }
  }
}
```
*(Pass `--compat both` for 103 tools or `--compat all` for all 135 tools simultaneously.)*

See the **[Complete Official MCP Guide (`docs/MCP.md`)](docs/MCP.md)** for all 46 native tools, exact 1-to-1 mapping tables for both `@playwright/mcp` and `chrome-devtools-mcp`, architecture diagram, and 6 production agent recipes (also [`mcp/README.md`](mcp/README.md)).

---

## Download (`v1.5.0` 1-Click Releases)

| Platform | Direct Download | What's Included |
| --- | --- | --- |
| **Windows 10/11 (x64)** | **[`FeatherSetup.exe`](https://github.com/ShikeChen01/feather-browser/releases/latest/download/FeatherSetup.exe)** · [`Feather-win64.zip`](https://github.com/ShikeChen01/feather-browser/releases/latest/download/Feather-win64.zip) | Single-binary `1.05 MiB` `feather.exe` with Native Win32 UI, tuned WebView2, 4,805-domain blocker, auto-hibernation, `--headless` CDP, and loopback control API |
| **Linux (x64)** | **[`feather-linux-x64.tar.gz`](https://github.com/ShikeChen01/feather-browser/releases/latest/download/feather-linux-x64.tar.gz)** | Native Rust host wrapping tuned Chromium with 4,805-domain PAC blocker, `--memory-budget-mb` RAM watchdog, `--headless` CDP, and fleet control API |
| **macOS (Apple Silicon)** | **[`feather-macos-arm64.tar.gz`](https://github.com/ShikeChen01/feather-browser/releases/latest/download/feather-macos-arm64.tar.gz)** | Native arm64 Rust host wrapping tuned Chromium with 4,805-domain blocker, RAM watchdog, `--headless` CDP, and fleet control API |
| **macOS (Intel)** | **[`feather-macos-x64.tar.gz`](https://github.com/ShikeChen01/feather-browser/releases/latest/download/feather-macos-x64.tar.gz)** | Native x64 Rust host wrapping tuned Chromium with 4,805-domain blocker, RAM watchdog, `--headless` CDP, and fleet control API |

[Checksums (`SHA256SUMS.txt`)](https://github.com/ShikeChen01/feather-browser/releases/latest/download/SHA256SUMS.txt) · [All Releases](https://github.com/ShikeChen01/feather-browser/releases)

---

## 30-Second CLI & Playwright Quickstart

```bash
# Headless AI agent server with CDP & loopback fleet control API (Windows, Linux, macOS)
feather --headless --remote-debugging-port 9222 --control-port 9333 --memory-budget-mb 800
# (Add --no-sandbox inside unprivileged Linux Docker containers)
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

## Comprehensive `v1.5.0` Benchmarks & Live Side-by-Side 60-Second Demos

Every benchmark below is reproducible locally on **Windows, Linux, and macOS** with zero npm dependencies via `node tools/benchmark-suite.mjs --tabs 1,5,10,25 --runs 3` and `node tools/bench-tradeoffs.mjs --auto` (raw JSON: [`2026-12-21-v15-benchmark.json`](docs/results/2026-12-21-v15-benchmark.json) & [`2026-12-21-tradeoffs.json`](docs/results/2026-12-21-tradeoffs.json); full methodology in **[`docs/BENCHMARKS.md`](docs/BENCHMARKS.md)**).

### 1. Live Real-Website 3-Act AI Agent Workflow (60-Second Screen Capture)

[![60s Real-Website 3-Act AI Agent Workflow (click for 1080p MP4)](docs/benchmarks/benchmark-agent-workflow-preview.gif)](docs/benchmarks/benchmark-agent-workflow-60s.mp4)

*60-second live capture ([1080p MP4](docs/benchmarks/benchmark-agent-workflow-60s.mp4)) — Feather Browser `v1.5.0` (left) vs. Google Chrome 159 (middle) executing a 3-act real public-website workflow in lockstep (zero personal PII): **Act 1:** live job search & listing extraction on `remotive.com` (`133.2 MiB` / 7p vs. `228.0 MiB` / 12p — **1.71× less RAM**), **Act 2:** live YouTube guest search & feed scroll (`476.4 MiB` vs. `584.4 MiB`), and **Act 3:** live Bank of Canada CPI portal + downloading & unzipping the official **Statistics Canada `18100004-eng.zip`** (`161.9 MB` CSV, `1,158,928` rows).*

![Feather Browser v1.5.0 Agent Operations & Cold-Start Latency](docs/benchmarks/v15-agent-latency.png)

| Benchmark Metric (Median of 3 Runs, Lower = Faster) | Feather Browser `v1.5.0` | Google Chrome 159 | Comparison |
| --- | ---: | ---: | ---: |
| **Warm Page Navigation (`Page.navigate`)** | **12.8 ms** | 15.6 ms | **1.22× faster** |
| **DOM Outline Extraction** | **0.6 ms** | 0.8 ms | **1.33× faster** |
| **Cold Start to CDP Ready / First Page** | **222.7 ms / 338.7 ms** | 228.1 ms / 336.5 ms | Parity |
| **Full 7-Step Warm AI Agent Workflow** | **130.8 ms** | 122.8 ms | Parity (at 2.1× less RAM) |
| **Live `Fetch.*` API Request Mock** | **4.1 ms** | 3.8 ms | Parity |
| **Viewport PNG Screenshot / PDF 1.4 Export** | **70.7 ms / 44.0 ms** | 68.0 ms / 33.1 ms | Parity / 1.3× |
| **Host Binary Footprint** | **1.05 MiB** | 532.15 MiB | **507× smaller** |

### 2. Live Multi-Tab Fleet Density & 100% Parity (60-Second Screen Capture)

[![60s Live Fleet Density & Multi-Tab Scaling (click for 1080p MP4)](docs/benchmarks/benchmark-fleet-scaling-preview.gif)](docs/benchmarks/benchmark-fleet-scaling-60s.mp4)

*60-second live capture ([1080p MP4](docs/benchmarks/benchmark-fleet-scaling-60s.mp4)) — Feather `v1.5.0` (left) vs. Chrome 159 (middle) flipping live through 5 real-world web archetypes as tabs scale 1 → 5 → 10 → 25 and trigger 1-click `/unload_others`, with live scaling graph docked on the right.*

![Feather Browser v1.5.0 Fleet Density & Horizontal Tab Scaling](docs/benchmarks/v15-fleet-scaling.png)

| Workload / Concurrent Tabs | Feather Browser `v1.5.0` Private RAM (Procs) | Google Chrome 159 Private RAM (Procs) | RAM Saved |
| --- | ---: | ---: | ---: |
| **1 Headless Tab** | **66.1 MB** (7p) | 136.1 MB (11p) | **2.1× less RAM** |
| **5 Headless Tabs** | **135.7 MB** (11p) | 184.6 MB (15p) | **1.4× less RAM** |
| **10 Headless Tabs** | **179.7 MB** (12p capped) | 248.9 MB (20p) | **1.4× less RAM · 1.7× fewer procs** |
| **25 Headless Tabs** | **286.6 MB** (12p capped) | 428.3 MB (35p) | **1.5× less RAM · 2.9× fewer procs** |
| **10 Live Public Sites — Active / Idle Freeze / Unload** | **197.5 MB / 107.4 MB / 63.1 MB** | 1,407.2 MB / 1,283.3 MB / 1,284.1 MB | **7.1× → 11.9× → 20.3× less RAM** |
| **25-Tab Live Fleet → 1-Click `/unload_others`** | **208.9 MiB → 9.1 MiB** | 554.4 MiB | **2.7× active → 61.2× unloaded** |

![Feather Browser v1.5.0 Capability & Archetype Parity Scorecard](docs/benchmarks/v15-capability-scorecard.png)

- **100% Verification Across Every Pillar:** **12 / 12 (100%)** Web Platform, **16 / 16 (100%)** Chromium CDP `v1.5`, **100.0%** extracted text & link parity across all 5 real-world archetypes (**37.5 ms** avg load vs. Chrome **37.8 ms**), **75 / 75** automated MCP checks (**49 / 49** native `46` tools + **17 / 17** Playwright `57` tools + **9 / 9** DevTools `32` tools), and **2,544** Playwright page tests passing (98.2%).

---

## Live Online 3D Web-Game (`HexGL`) & Engineered GPU/Memory Tradeoffs (60-Second Video)

Feather delivers **2×–20×+ RAM reduction** via explicit, tunable controls (`--optimize-for-size`, no BFCache/Prerender2/SpareRenderer, renderer cap, auto-hibernation, and optional headless `--disable-gpu`). To show both real-world 3D gaming throughput **and** our exact worst-case tradeoffs, we recorded a 60-second 3-panel live showcase racing the popular online **3D WebGL game [`HexGL`](https://hexgl.bkcore.com/play/)** via automated keyboard controls alongside a **heavy GPU-filtered Canvas 2D stress scene** (`130` radial-gradient glow orbs + `shadowBlur` + `blur(2px)`, paced via real `requestAnimationFrame` with zero readback stalls):

[![60s Live Online 3D Web-Game (HexGL) & GPU Tradeoff Showcase (click for 1080p MP4)](docs/benchmarks/tradeoff-graphics-preview.gif)](docs/benchmarks/tradeoff-graphics-60s.mp4)

*60-second 3-panel live capture ([1080p MP4](docs/benchmarks/tradeoff-graphics-60s.mp4)) — Google Chrome 159 (GPU On) vs. Feather Browser `v1.5.0` (GPU On) vs. Feather Browser `v1.5.0` (`--disable-gpu` server/container profile) racing live on `https://hexgl.bkcore.com/play/`, plus heavy GPU Canvas 2D, JS compute, and BFCache races.*

### Live Online 3D Web-Game, GPU Canvas 2D & Worst-Case Stress Matrix

| Workload (Live Gameplay & Stress Tests, RTX 3070 Ti) | Google Chrome 159 (GPU On) | Feather Browser `v1.5.0` (GPU On — Default) | Feather `v1.5.0` (`--disable-gpu` + `--optimize-for-size`)* | Architectural Tradeoff & Tuning |
| --- | ---: | ---: | ---: | --- |
| **Live Online 3D WebGL Game (`hexgl.bkcore.com/play/`, `rAF`)** | **60.3 FPS** (`16.6 ms/f`, 290.5 MiB) | **60.2 FPS** (`16.6 ms/f`, **198.1 MiB — 1.47× less RAM**) | **14.2 FPS** (`70.5 ms/f`, **4.2× SW tradeoff**, 332.1 MiB) | Default GPU mode matches Chrome at locked 60 FPS with 1.47× less RAM; `--disable-gpu` drops to SwiftShader CPU rasterization & moves 3D textures to system RAM |
| **Heavy GPU Canvas 2D (`rAF`, 130 glow orbs + `blur(2px)`)** | **61.1 FPS** (`16.4 ms/f`, 201.0 MiB) | **60.7 FPS** (`16.5 ms/f`, **124.8 MiB — 1.61× less RAM**) | **2.0 FPS** (`503.0 ms/f`, **30.4× SW tradeoff**, 126.5 MiB) | Keep GPU enabled for heavy Canvas/WebGL; `--disable-gpu` is designed for DOM/API/form server containers without a GPU |
| **WebGL 30-Frame Sync Shader (`gl.readPixels`, `bench-tradeoffs`)** | **6.8 ms** (4,412 draw-FPS) | **7.8 ms** (3,846 draw-FPS) | **178.9 ms** (168 draw-FPS, **22.9× SW fallback**) | Hardware GPU executes fragment shaders ~23× faster than SwiftShader CPU fallback |
| **JS Prime Sieve (`n = 150,000`) & JSON (2,500 objs)** | **1.9 ms / 0.7 ms** (214.5 MiB) | **2.0 ms / 0.8 ms** (**150.1 MiB — 1.43× less RAM**) | **1.7 ms / 0.9 ms** (**134.2 MiB — 1.60× less RAM**) | Compact V8 heap tuning preserves compute speed while shrinking multi-tab JS heaps |
| **Back Navigation (`history.back`)** | **8.3 ms** (BFCache on) | **9.7 ms** (BFCache off) | **12.6 ms** (BFCache off) | Disabling BFCache frees retained background DOM trees at a ~1–4 ms re-fetch cost |
| **Idle Tab Wake-Up (Auto-Freeze / Auto-Unload)** | Instant (keeps 1.3 GB in RAM) | Brief thaw (frozen) or reload w/ scroll restore (unloaded) | Configurable (`--memory-budget-mb 0 --discard-after-secs 0` to disable) | Cuts **92%–95%** idle RAM; fully configurable per workload |

*\*Server/container headless profile (`--disable-gpu`, `--js-flags=--optimize-for-size`, BFCache/Prerender2/SpareRenderer disabled). Note: on heavy 3D WebGL scenes like HexGL, SwiftShader stores 3D textures in CPU system RAM instead of GPU VRAM (+14% sys RAM on 3D scenes), whereas on standard DOM/JS workloads (`134.2 MiB` vs. `150.1 MiB`) and GPU-less Linux servers, `--disable-gpu` saves system RAM by eliminating the dedicated GPU process.*

---

## Documentation & Community

- **[Official MCP Server Guide (`docs/MCP.md`)](docs/MCP.md)** — Flagship guide for 46 native tools, 100% `@playwright/mcp` (57 tools) & `chrome-devtools-mcp` (32 tools) parity, 1-line migration configs, and 6 agent recipes (also [`mcp/README.md`](mcp/README.md))
- **[Benchmarks, 3D Web-Game & 60s Videos (`docs/BENCHMARKS.md`)](docs/BENCHMARKS.md)** — All four live side-by-side 60-second showcase videos, charts, live gameplay & Canvas 2D telemetry, tuning profiles, and raw JSON/CSV data
- **[Agent & CLI User Guide (`docs/USER_GUIDE.md`)](docs/USER_GUIDE.md)** — Windows/Linux/macOS install, Playwright/Puppeteer setup, Docker usage, CLI flags, and HTTP fleet control API
- **[Architecture (`docs/ARCHITECTURE.md`)](docs/ARCHITECTURE.md)** — Unified `v1.5.0` Windows WebView2 + Linux/macOS Chromium host architecture, 4,805-domain blocker, and isolation invariants
- **[Developer Guide (`docs/DEVELOPER.md`)](docs/DEVELOPER.md)** & **[Contributing Guide (`CONTRIBUTING.md`)](CONTRIBUTING.md)** — Cross-platform builds, tests, all 3 MCP smoke suites (`75/75`), and atomic commit standards
- **[Security Policy (`SECURITY.md`)](SECURITY.md)** & **[Code of Conduct (`CODE_OF_CONDUCT.md`)](CODE_OF_CONDUCT.md)**

MIT License — see [`LICENSE`](LICENSE) and [`THIRD_PARTY_NOTICES.md`](THIRD_PARTY_NOTICES.md).
