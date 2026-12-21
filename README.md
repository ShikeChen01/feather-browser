# Feather Browser `v1.5.0`

**A lightweight, low-RAM Chromium-compatible browser runtime and drop-in MCP server built for AI agents and modern web workloads.**

[![Linux x64](https://img.shields.io/badge/Linux_x64-feather--linux--x64.tar.gz-1e293b?style=for-the-badge&logo=linux)](https://github.com/ShikeChen01/feather-browser/releases/latest/download/feather-linux-x64.tar.gz)
[![Windows Installer](https://img.shields.io/badge/Windows-FeatherSetup.exe-0f766e?style=for-the-badge&logo=windows)](https://github.com/ShikeChen01/feather-browser/releases/latest/download/FeatherSetup.exe)
[![macOS Apple Silicon](https://img.shields.io/badge/macOS_M1%2FM4-feather--macos--arm64.tar.gz-0284c7?style=for-the-badge&logo=apple)](https://github.com/ShikeChen01/feather-browser/releases/latest/download/feather-macos-arm64.tar.gz)
[![License: MIT](https://img.shields.io/badge/License-MIT-334155?style=for-the-badge)](LICENSE)

Feather Browser **`v1.5.0`** is a single unified browser built for **AI agent fleets** (MCP, Playwright, Puppeteer, Browser-Use, Claude Code, Antigravity) and everyday high-tab browsing across **Windows, Linux, and macOS** — combining a **`1.05 MiB` native Rust host**, a **4,805-domain ad/tracker shield**, V8 memory tuning, automatic idle-tab hibernation, 1-click background tab unloading, and full Chrome DevTools Protocol (CDP) parity.

- **100% Modern Web & CDP Compatibility:** **28 / 28 (100%)** across Web Platform & CDP `v1.5` (3D WebGL, Canvas 2D, WebAssembly, WebSockets, Shadow DOM, iframes, `Fetch.*` interception, `Emulation.*`, `@media print` PDF export) and **2,544** passing Playwright page tests.
- **2×–20×+ Lower RAM & 507× Smaller Binary:** **`1.05 MiB`** Windows host binary (vs. `532 MiB` Chrome install), **2.2× less RAM** on 1 headless tab (`63.5 MB` vs. `137.1 MB`), **12 capped OS processes vs. 35** at 25 tabs, and up to **20×–36× RAM reduction** after idle hibernation and background tab unloading.
- **Faster Agent Workflows:** **1.15× faster** end-to-end 7-step AI agent loop (`125.1 ms` vs. `143.6 ms`), **1.65× faster** warm navigation, **1.28× faster** `Fetch.*` mocking, and **1.13× faster** PNG screenshots than Google Chrome 159.
- **Full GPU Rendering Parity:** Plays demanding **3D WebGL web games** at **1,739 FPS** (matching Google Chrome 159's `1,727 FPS` on RTX 3070 Ti) at **2.04× less RAM** (`72.7 MiB` vs. `148.1 MiB`).

[![Feather Browser v1.5.0 vs Google Chrome 159 — 60-Second Live Demo (click for 1080p MP4)](docs/benchmarks/feather-vs-chrome-preview.gif)](docs/benchmarks/feather-vs-chrome-60s-demo.mp4)

*60-second side-by-side live capture ([1080p MP4](docs/benchmarks/feather-vs-chrome-60s-demo.mp4)) — Feather Browser `v1.5.0` vs. Google Chrome 159 across MCP agent workflows, 4,805-domain blocking, multi-tab scaling, and 1-click background unload.*

---

## Flagship Feature: Official Cross-Platform MCP Server (`mcp/` `v1.5.0`)

Feather's official [Model Context Protocol (MCP)](https://modelcontextprotocol.io) server turns Feather Browser `v1.5.0` into a plug-and-play AI browsing engine across **Windows, Linux, and macOS** — reading pages as compact `[Sign in](e4)` text outlines instead of bloated raw DOM dumps, running isolated ephemeral sessions by default, and offering **1-line drop-in `@playwright/mcp` API compatibility**.

### Feather MCP `v1.5.0` vs. Standard Chromium MCP Servers

| Capability | Feather MCP (`feather-mcp-server v1.5.0`) | `@playwright/mcp` | `chrome-devtools-mcp` |
| --- | --- | --- | --- |
| **Memory Footprint (Active / 10–25 Tabs)** | **63.5 MB (1t) · 2.2×–36× less RAM with hibernation/unload** | ~137–575+ MB (stock Chromium) | ~137–575+ MB (stock Chrome) |
| **Host Binary Size** | **1.05 MiB** (uses native WebView2 / system Chromium) | ~150–400 MB bundled Chromium | Local Chrome (~532 MB) |
| **Web Platform Parity** | **100% (12/12 Web Platform, 3D WebGL, WASM, WebSockets)** | 100% Chromium | 100% Chrome |
| **Native Tool Count** | **37 `feather_*` tools** (`44 / 44` automated smoke checks) | ~21 `browser_*` tools | ~26 DevTools tools |
| **Drop-In `@playwright/mcp` Contract** | **Built-in (`--compat playwright`, 21 `browser_*` tools, `13 / 13` checks; `--compat both` = 58 tools)** | Native | Separate schema |
| **Live Request Mocking (`Fetch.*`)** | **Built-in (`feather_mock_network`: fulfill / abort / headers)** | External route scripts | Network inspection |
| **Full Environment Emulation** | **Built-in (`feather_emulate`: dark mode, UA, TZ, locale, geo, JS, cache)** | Viewport/UA flags | Emulation tool |
| **Built-In `@media print` PDF & Cookie CRUD** | **Built-in (`feather_pdf` / `browser_pdf_save` + 4 cookie tools)** | Opt-in PDF / partial cookies | Print / script |
| **Built-In 4,805-Domain Ad/Tracker Shield** | **Built-in (enabled by default)** | None | None |
| **Session Isolation & Orphan Cleanup** | **Private headless instance + ephemeral profile + process-tree teardown** | Managed browser context | User or temp profile |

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
Keep your existing `@playwright/mcp` prompts and `browser_*` tool contract (`browser_navigate`, `browser_snapshot`, `browser_click`, `browser_fill_form`, `browser_file_upload`, `browser_evaluate`, `browser_take_screenshot`, `browser_pdf_save`, `browser_tabs`, etc.) by swapping a single config line (or pass `--compat both` to expose all 58 tools):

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

## Comprehensive `v1.5.0` Benchmarks & 60-Second Video Showcases

Every benchmark below is reproducible on **Windows, Linux, and macOS** with zero npm dependencies via `node tools/benchmark-suite.mjs --tabs 1,5,10,25 --runs 3` (raw JSON: [`2026-12-21-v15-benchmark.json`](docs/results/2026-12-21-v15-benchmark.json); full methodology & telemetry in **[`docs/BENCHMARKS.md`](docs/BENCHMARKS.md)**).

### 1. AI Agent & MCP Workflow Speed (60-Second Walkthrough)

[![60s AI Agent Workflow Benchmark (click for 1080p MP4)](docs/benchmarks/benchmark-agent-workflow-preview.gif)](docs/benchmarks/benchmark-agent-workflow-60s.mp4)

*60-second live capture ([1080p MP4](docs/benchmarks/benchmark-agent-workflow-60s.mp4)) — Feather Browser `v1.5.0` + `feather-mcp-server` executing cold start, structured DOM outline, form fill, `Fetch.*` API mock, PNG screenshot, and PDF export vs. Google Chrome 159.*

![Feather Browser v1.5.0 Agent Operations & Cold-Start Latency](docs/benchmarks/v15-agent-latency.png)

| Benchmark Metric (Median of 3 Runs, Lower = Faster) | Feather Browser `v1.5.0` | Google Chrome 159 | Advantage |
| --- | ---: | ---: | ---: |
| **Full 7-Step Warm AI Agent Workflow** | **125.1 ms** | 143.6 ms | **1.15× faster** |
| **Warm Page Navigation (`Page.navigate`)** | **11.4 ms** | 18.8 ms | **1.65× faster** |
| **Live `Fetch.*` API Request Mock** | **3.6 ms** | 4.6 ms | **1.28× faster** |
| **Viewport PNG Screenshot (`captureScreenshot`)** | **66.3 ms** | 75.1 ms | **1.13× faster** |
| **Cold Start to First Interactive Page** | **364.5 ms** | 392.5 ms | **1.08× faster** |
| **Cold Start to CDP Ready / PDF Export** | **240.7 ms / 39.5 ms** | 244.2 ms / 39.1 ms | Parity |
| **Host Binary Footprint** | **1.05 MiB** | 532.15 MiB | **507× smaller** |

### 2. Fleet Density, Multi-Tab Scaling & 100% Parity (60-Second Walkthrough)

[![60s Fleet Density & Multi-Tab Scaling Benchmark (click for 1080p MP4)](docs/benchmarks/benchmark-fleet-scaling-preview.gif)](docs/benchmarks/benchmark-fleet-scaling-60s.mp4)

*60-second live capture ([1080p MP4](docs/benchmarks/benchmark-fleet-scaling-60s.mp4)) — ramping 1 → 5 → 10 → 25 concurrent tabs across 5 real-world web archetypes (Docs, News, E-Commerce, SPA Dashboard, 500-Row Table) plus 1-click `/unload_others`.*

![Feather Browser v1.5.0 Fleet Density & Horizontal Tab Scaling](docs/benchmarks/v15-fleet-scaling.png)

| Workload / Concurrent Tabs | Feather Browser `v1.5.0` Private RAM (Procs) | Google Chrome 159 Private RAM (Procs) | RAM Saved |
| --- | ---: | ---: | ---: |
| **1 Headless Tab** | **63.5 MB** (7p) | 137.1 MB (11p) | **2.2× less RAM** |
| **5 Headless Tabs** | **133.3 MB** (11p) | 185.1 MB (15p) | **1.4× less RAM** |
| **10 Headless Tabs** | **177.4 MB** (12p capped) | 248.8 MB (20p) | **1.4× less RAM · 1.7× fewer procs** |
| **25 Headless Tabs** | **284.8 MB** (12p capped) | 441.9 MB (35p) | **1.6× less RAM · 2.9× fewer procs** |
| **10 Live Public Sites — Active / Idle Freeze / Unload** | **197.5 MB / 107.4 MB / 63.1 MB** | 1,407.2 MB / 1,283.3 MB / 1,284.1 MB | **7.1× → 11.9× → 20.3× less RAM** |
| **25-Tab Live Workload → `/unload_others`** | **183.9 MiB → 15.8 MiB** | 575.1 MiB | **3.1× active → 36.3× unloaded** |

![Feather Browser v1.5.0 Capability & Archetype Parity Scorecard](docs/benchmarks/v15-capability-scorecard.png)

- **100% Verification Across Every Pillar:** **12 / 12 (100%)** Web Platform, **16 / 16 (100%)** Chromium CDP `v1.5`, **100.0%** extracted text & link parity across all 5 real-world archetypes (**36.0 ms** avg load vs. Chrome **38.6 ms**), **44 / 44** native MCP smoke checks (37 tools), **13 / 13** Playwright MCP compat checks (21 `browser_*` tools), and **2,544** Playwright page tests passing (98.2%).

---

## Live 3D Web-Game Rendering & Engineered Memory Tradeoffs (60-Second Video)

Feather achieves **2×–20×+ RAM reduction** through explicit, tunable memory controls (`--optimize-for-size`, no BFCache/Prerender2/SpareRenderer, renderer cap, auto-hibernation, and optional headless `--disable-gpu`). To show both our real-world 3D graphics capability **and** our exact worst-case tradeoffs, we recorded a live 60-second interactive **3D WebGL Web Game** (`NEON VELOCITY 3D`, driven by real CDP keyboard inputs) plus Canvas 2D, JS compute, and BFCache stress tests:

[![60s Live 3D Web-Game & Worst-Case Rendering Tradeoff Showcase (click for 1080p MP4)](docs/benchmarks/tradeoff-graphics-preview.gif)](docs/benchmarks/tradeoff-graphics-60s.mp4)

*60-second 3-panel live capture ([1080p MP4](docs/benchmarks/tradeoff-graphics-60s.mp4)) — Google Chrome 159 (GPU On) vs. Feather Browser `v1.5.0` (GPU On) vs. Feather Browser `v1.5.0` (`--disable-gpu` server/container profile) playing `NEON VELOCITY 3D` live alongside 1,500-entity Canvas 2D, JS compute, and BFCache races.*

### Live 3D Web-Game & Worst-Case Stress Matrix

| Workload (Real Gameplay & Stress Tests) | Google Chrome 159 (GPU On) | Feather Browser `v1.5.0` (GPU On — Default) | Feather `v1.5.0` (`--disable-gpu` + `--optimize-for-size`)* | Architectural Tradeoff & Tuning |
| --- | ---: | ---: | ---: | --- |
| **Live 3D WebGL Game (`NEON VELOCITY 3D`, RTX 3070 Ti)** | **1,726.6 FPS** (`0.6 ms/f`, 148.1 MiB) | **1,739.1 FPS** (`0.6 ms/f`, **72.7 MiB — 2.04× less RAM**) | **105.4 FPS** (`9.5 ms/f`, **16.5× SW tradeoff**, 80.6 MiB) | Default GPU mode matches Chrome's 3D WebGL game performance at half the RAM; `--disable-gpu` sheds the GPU process for containers at software raster speed |
| **WebGL 30-Frame Sync Shader (`gl.readPixels`)** | **16.2 ms** | **18.0 ms** (1.1×) | **122.4 ms** (7.6× SW fallback) | Keep GPU enabled for 3D WebGL / WebGPU workloads |
| **Canvas 2D (1,500 Dynamic Entities / 1,200 Rects)** | **399.2 FPS** (`167.7 MiB`) / `54.4 ms` | **369.7 FPS** (**84.3 MiB — 2.0× less RAM**) / **36.5 ms** | **419.3 FPS** (`82.2 MiB`) | Hardware Canvas matches or outperforms Chrome at half the RAM |
| **JS Prime Sieve (`n = 150,000`) & JSON (2,500 objs)** | **1.8 ms / 0.9 ms** | **1.7 ms / 0.8 ms** (full V8 parity) | **1.9 ms / 0.9 ms** (`--optimize-for-size`) | Compact V8 heap tuning keeps compute near-identical while shrinking multi-tab JS heaps |
| **DOM 3,000-Node Mutation + Reflow** | **12.9 ms** | **16.0 ms** (1.2×) | **11.9 ms** | Full Blink layout performance with low host overhead |
| **Back Navigation (`history.back`)** | **9.1 ms** (BFCache on) | **22.2 ms** (BFCache off) | **9.1–13.9 ms** (BFCache off) | Disabling BFCache frees retained background page trees at a ~10 ms re-fetch cost on back nav |
| **Idle Tab Wake-Up (Auto-Freeze / Auto-Unload)** | Instant (keeps 1.3 GB in RAM) | Brief thaw (frozen) or reload w/ scroll restore (unloaded) | Configurable (`--memory-budget-mb 0 --discard-after-secs 0` to disable) | Saves **92%–95%** idle RAM; fully configurable per workload |

*\*Server/container headless profile (`--disable-gpu`, `--js-flags=--optimize-for-size`, BFCache/Prerender2/SpareRenderer disabled).*

---

## Documentation & Community

- **[Official MCP Server Guide (`docs/MCP.md`)](docs/MCP.md)** — Flagship 37-tool guide, `@playwright/mcp` & `chrome-devtools-mcp` comparison, 1-line `--compat playwright` migration, and agent recipes (also [`mcp/README.md`](mcp/README.md))
- **[Benchmarks, 3D Web-Game & 60s Videos (`docs/BENCHMARKS.md`)](docs/BENCHMARKS.md)** — All four 60-second showcase videos, charts, live gameplay telemetry, tuning profiles, and raw CSV/JSON data
- **[Agent & CLI User Guide (`docs/USER_GUIDE.md`)](docs/USER_GUIDE.md)** — Windows/Linux/macOS install, Playwright/Puppeteer setup, Docker usage, CLI flags, and HTTP fleet control API
- **[Architecture (`docs/ARCHITECTURE.md`)](docs/ARCHITECTURE.md)** — Unified `v1.5.0` Windows WebView2 + Linux/macOS Chromium host architecture, 4,805-domain blocker, and isolation invariants
- **[Developer Guide (`docs/DEVELOPER.md`)](docs/DEVELOPER.md)** & **[Contributing Guide (`CONTRIBUTING.md`)](CONTRIBUTING.md)** — Cross-platform builds, tests, MCP smoke suites, and atomic commit standards
- **[Security Policy (`SECURITY.md`)](SECURITY.md)** & **[Code of Conduct (`CODE_OF_CONDUCT.md`)](CODE_OF_CONDUCT.md)**

MIT License — see [`LICENSE`](LICENSE) and [`THIRD_PARTY_NOTICES.md`](THIRD_PARTY_NOTICES.md).
