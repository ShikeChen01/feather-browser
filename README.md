# Feather Browser `v1.5.0`

**A `1.05 MiB` Rust browser host and MCP server wrapping system WebView2 (Windows) and system Chromium (Linux/macOS) with explicit memory governance, tracker blocking, and Playwright/DevTools MCP schemas.**

[![Linux x64](https://img.shields.io/badge/Linux_x64-feather--linux--x64.tar.gz-1e293b?style=for-the-badge&logo=linux)](https://github.com/ShikeChen01/feather-browser/releases/latest/download/feather-linux-x64.tar.gz)
[![Windows Installer](https://img.shields.io/badge/Windows-FeatherSetup.exe-0f766e?style=for-the-badge&logo=windows)](https://github.com/ShikeChen01/feather-browser/releases/latest/download/FeatherSetup.exe)
[![macOS Apple Silicon](https://img.shields.io/badge/macOS_M1%2FM4-feather--macos--arm64.tar.gz-0284c7?style=for-the-badge&logo=apple)](https://github.com/ShikeChen01/feather-browser/releases/latest/download/feather-macos-arm64.tar.gz)
[![License: MIT](https://img.shields.io/badge/License-MIT-334155?style=for-the-badge)](LICENSE)

Feather wraps the OS-provided **WebView2** runtime on Windows and **system Chromium** on Linux and macOS rather than shipping a custom partial browser engine. That keeps 100% web platform, WebGL, WebAssembly, and Chrome DevTools Protocol (CDP) compatibility while replacing Chromium's browser chrome and default memory policy with:

- **Native Win32 UI (`native/toolbar_host.cpp`)** on Windows instead of an HTML/Electron shell (`2.6 MiB` Private WS at cold Start Page idle, zero WebView2 processes until a tab opens).
- **4,805-domain ad/tracker blocker** (flat-arena FNV-1a hash table in C++ on Windows; `O(1)` loopback PAC + `403` sink in `#![forbid(unsafe_code)]` Rust on Linux/macOS).
- **Explicit multi-tab memory controls:** V8 `--optimize-for-size`, BFCache/Prerender2/SpareRenderer disabled, renderer process cap (`--renderer-process-limit=6`), idle-tab suspension (`TrySuspendAsync` + `SetProcessWorkingSetSize`), and background tab discarding (`--discard-after-secs`, `--memory-budget-mb`, or `GET /unload_others`, reloading tabs on demand with scroll restore).
- **Stdio MCP server (`mcp/`)** exposing **46 native `feather_*` tools** covering core `@playwright/mcp` and `chrome-devtools-mcp` workflows, plus `--compat playwright` (**57 `browser_*` tools**) and `--compat devtools` (**32 DevTools tools**), verified by **75 / 75** automated end-to-end checks.

[![Feather Browser v1.5.0 vs Google Chrome 159 — 60-Second 30 FPS Desktop Capture (click for 1080p MP4)](docs/benchmarks/feather-vs-chrome-preview.gif)](docs/benchmarks/feather-vs-chrome-60s-demo.mp4)

*60-second 30 FPS `gdigrab` capture ([1080p MP4](docs/benchmarks/feather-vs-chrome-60s-demo.mp4)) — isolated visible desktop passes of Feather Browser `v1.5.0` vs. Google Chrome 159 across 10 real public websites (DuckDuckGo, Wikipedia, GitHub, Python.org, Rust-lang, Hacker News, MDN, BBC News, YouTube, LinkedIn Jobs) showing both Private Working Set and Private Commit, 30s idle auto-hibernation, and background tab discarding.*

---

## MCP Server (`mcp/` `v1.5.0`)

`feather-mcp-server` drives headless Feather Browser `v1.5.0` over stdio on **Windows, Linux, and macOS**. Pages are returned as compact `[Sign in](e4)` text outlines (typically a few hundred bytes instead of 200+ KB raw HTML) with stable refs across main documents and same-origin iframes, isolated temporary profiles per server process, and full process-tree cleanup on disconnect.

### Comparison with `@playwright/mcp` and `chrome-devtools-mcp`

| Capability | Feather MCP (`mcp/` `v1.5.0`) | `@playwright/mcp` | `chrome-devtools-mcp` |
| --- | --- | --- | --- |
| **Underlying Runtime** | `1.05 MiB` Rust host + OS WebView2 (Win) / system Chromium (Linux/macOS) | Bundled Playwright Chromium (~150–400 MB) | Local Chrome install |
| **Tool Coverage** | **46 native `feather_*` tools** covering core `@playwright/mcp` & `chrome-devtools-mcp` workflows (**75 / 75** automated checks) | 57 `browser_*` tools (across core + opt-in caps) | 32 core DevTools tools |
| **Compatibility Schemas** | `--compat playwright` (57 `browser_*` tools), `--compat devtools` (32 tools), `--compat both` (103), `--compat all` (135) | `browser_*` only | DevTools schema only |
| **Network Mocking & Throttling** | Built-in (`feather_mock_network` + `feather_emulate`: offline/3G/4G/CPU 1–20×) | Route tools + offline toggle | Mock + throttle |
| **Storage, Assertions, Traces & Heap** | `feather_storage` (`localStorage`/`sessionStorage`/`storageState`), `feather_verify`, `feather_trace_start`/`stop`, `feather_performance_insights`, `feather_heap_snapshot` | Opt-in storage/testing/tracing caps | Tracing + heap tools |
| **Ad/Tracker Blocking** | Built-in 4,805-domain shield (enabled by default) | None | None |
| **1-Tab Headless RAM (Windows)** | **66.1 MB** Private WS (7 procs) | ~136 MB (stock Chromium, 11 procs) | ~136 MB (stock Chrome, 11 procs) |

### Setup & Compatibility Modes

```bash
cd mcp
npm install
npm run build
```

**Native schema (46 `feather_*` tools):**
```bash
claude mcp add --scope user feather -- node <path-to-feather-browser>/mcp/dist/index.js
agy mcp add feather node <path-to-feather-browser>/mcp/dist/index.js
```

**Playwright (`--compat playwright`, 57 tools) or Chrome DevTools (`--compat devtools`, 32 tools) schemas:**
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
*(Use `--compat both` for 103 tools or `--compat all` for 135 tools.)*

See [`docs/MCP.md`](docs/MCP.md) for the complete 46-tool reference, full mapping tables for both `@playwright/mcp` and `chrome-devtools-mcp`, architecture diagram, and workflow examples (also [`mcp/README.md`](mcp/README.md)).

---

## Downloads (`v1.5.0`)

| Platform | Release Archive | Contents |
| --- | --- | --- |
| **Windows 10/11 (x64)** | [`FeatherSetup.exe`](https://github.com/ShikeChen01/feather-browser/releases/latest/download/FeatherSetup.exe) · [`Feather-win64.zip`](https://github.com/ShikeChen01/feather-browser/releases/latest/download/Feather-win64.zip) | `1.05 MiB` `feather.exe` (Native Win32 UI, tuned WebView2, 4,805-domain C++ blocker, auto-hibernation, `--headless` CDP, loopback control API) |
| **Linux (x64)** | [`feather-linux-x64.tar.gz`](https://github.com/ShikeChen01/feather-browser/releases/latest/download/feather-linux-x64.tar.gz) | `#![forbid(unsafe_code)]` Rust host wrapping system Chromium with 4,805-domain loopback PAC blocker, `--memory-budget-mb` watchdog, `--headless` CDP, control API |
| **macOS (Apple Silicon / Intel)** | [`feather-macos-arm64.tar.gz`](https://github.com/ShikeChen01/feather-browser/releases/latest/download/feather-macos-arm64.tar.gz) · [`feather-macos-x64.tar.gz`](https://github.com/ShikeChen01/feather-browser/releases/latest/download/feather-macos-x64.tar.gz) | Native Rust host wrapping system Chromium with 4,805-domain PAC blocker, RAM watchdog, `--headless` CDP, control API |

[SHA256SUMS.txt](https://github.com/ShikeChen01/feather-browser/releases/latest/download/SHA256SUMS.txt) · [All Releases](https://github.com/ShikeChen01/feather-browser/releases)

---

## CLI & Playwright / CDP Usage

```bash
# Headless CDP + loopback fleet control API (Windows, Linux, macOS)
feather --headless --remote-debugging-port 9222 --control-port 9333 --memory-budget-mb 800
# (Add --no-sandbox inside unprivileged Linux containers)
```

```javascript
import { chromium } from 'playwright';
const browser = await chromium.connectOverCDP('http://127.0.0.1:9222');
const page = await browser.newPage();
await page.goto('https://example.com');
```

Control endpoints on `127.0.0.1:9333`: `GET /state` · `GET /memory` · `GET /open?url=...` · `GET /unload_others` · `GET /quit`

---

## Benchmarks & 30 FPS Desktop Recordings (`v1.5.0`)

All synthetic and desktop benchmarks below are reproducible locally via zero-dependency scripts in [`tools/`](tools/) (`node tools/benchmark-suite.mjs --tabs 1,5,10,25 --runs 3`, `node tools/bench-tradeoffs.mjs --auto`, and `python tools/record-desktop-30fps.py`). Full methodology and raw JSON live in [`docs/BENCHMARKS.md`](docs/BENCHMARKS.md) and [`docs/results/`](docs/results/).

### 1. Real-Website 3-Act AI Agent Workflow (30 FPS Desktop Capture)

[![60s 30 FPS Live LinkedIn Jobs, YouTube & Statistics Canada Agent Demo (click for 1080p MP4)](docs/benchmarks/benchmark-agent-workflow-preview.gif)](docs/benchmarks/benchmark-agent-workflow-60s.mp4)

*60-second 30 FPS `gdigrab` capture ([1080p MP4](docs/benchmarks/benchmark-agent-workflow-60s.mp4)) — isolated visible desktop windows of Feather `v1.5.0` vs. Chrome 159 executing the same public-web workflow (fresh guest profiles, zero personal PII):*
- **Act 1 (`linkedin.com/jobs/search`):** Public LinkedIn Jobs search (`120` job cards rendered), dismissing the public sign-in modal, clicking a live AWS SDE role, scrolling job details, and highlighting Apply (no submission) — **339.9 MiB** Private WS (`10p`) vs. Chrome **466.2 MiB** (`18p`).
- **Act 2 (`youtube.com` guest):** Searching `rust programming` and scrolling live results — **407.7 MiB** (`9p`) vs. Chrome **575.5 MiB** (`11p`).
- **Act 3 (`bankofcanada.ca` CPI + Statistics Canada CSV):** Browsing Bank of Canada Key Inflation Indicators and downloading/unzipping official Statistics Canada **`18100004-eng.zip`** (`15.39 MB` ZIP → `18100004.csv`, `161.9 MB`, `1,158,928` rows) — **327.4 MiB** (`9p`) vs. Chrome **515.8 MiB** (`12p`).

### 2. 10-Website Desktop Memory & Headless Fleet Scaling

Both **Private Working Set** and **Private Commit** are reported below (isolated visible desktop passes in [`2026-12-21-v15-desktop-10site.json`](docs/results/2026-12-21-v15-desktop-10site.json)):

| 10 Real Public Websites (Visible Desktop Windows) | Feather `v1.5.0` (Private WS / Commit / Procs) | Google Chrome 159 (Private WS / Commit / Procs) |
| --- | ---: | ---: |
| **Cold Idle (Start Page)** | **2.6 MiB** / 3.4 MiB (0 WebView2) | ~140 MiB / ~270 MiB (11p) |
| **1 Tab** (DuckDuckGo) | **148.4 MiB** / 348.2 MiB (8p) | 243.8 MiB / 499.1 MiB (11p) |
| **5 Tabs Open** | **153.8 MiB** / 767.4 MiB (12p) | 510.6 MiB / 915.2 MiB (16p) |
| **10 Tabs Active Tour** (GitHub / Python.org / YouTube) | **299.5–397.4 MiB** / 1,467.7–1,495.9 MiB (20–22p) | 1,490.9–1,566.3 MiB / 2,300.8–2,317.8 MiB (45–52p) |
| **10 Tabs Idle (+34s, 30s auto-hibernate)** | **146.1 MiB** / 1,262.8 MiB (20p) | 1,403.3 MiB / 2,074.7 MiB (47p) |
| **Background Tabs Discarded (`/unload_others`, 10 tabs in strip)** | **46.7 MiB** / 702.8 MiB (10p) | 1,380.8 MiB / 2,056.8 MiB (47p) |

*Note: `/unload_others` discards the 9 inactive background tabs so they reload on demand (restoring scroll position) when selected; Chrome keeps all 10 tabs resident in RAM.*

**Headless CDP Multi-Tab Scaling & Verification ([`2026-12-21-v15-benchmark.json`](docs/results/2026-12-21-v15-benchmark.json)):**
- **1 → 25 headless tabs (Private WS / Procs):** Feather **`66.1 MB` (7p) → `135.7 MB` (11p) → `179.7 MB` (12p) → `286.6 MB` (12p capped)** vs. Chrome **`136.1 MB` (11p) → `184.6 MB` (15p) → `248.9 MB` (20p) → `428.3 MB` (35p)**.
- **Capability & Protocol Checks:** **12 / 12** Web Platform, **16 / 16** CDP `v1.5`, **5 / 5** web archetypes (`100%` extracted text parity, `37.5 ms` vs. `37.8 ms` load), **75 / 75** MCP checks (`49` native + `17` Playwright + `9` DevTools), **2,544** Playwright page tests passing (98.2%).
- **7-Step Warm Agent Workflow (3-run median):** `130.8 ms` (Feather) vs. `122.8 ms` (Chrome); warm nav `12.8 ms` vs. `15.6 ms`; DOM outline `0.6 ms` vs. `0.8 ms`.

![Feather Browser v1.5.0 Capability & Archetype Parity Scorecard](docs/benchmarks/v15-capability-scorecard.png)

---

## Live 3D WebGL Game (`HexGL`), GPU Canvas 2D & Tradeoffs (30 FPS Desktop Capture)

To verify real-world 3D graphics behavior and show the exact cost of `--disable-gpu`, we captured isolated real desktop windows at **30 FPS (`gdigrab`)** racing **[`https://hexgl.bkcore.com/play/`](https://hexgl.bkcore.com/play/)** with live keyboard input and running a heavy GPU-composited Canvas 2D scene (`130` overlapping radial-gradient glow orbs + `shadowBlur` + `blur(2px)`, paced via real `requestAnimationFrame` with zero `getImageData` readback stalls):

[![60s 30 FPS Live HexGL 3D Racing & GPU Tradeoff Capture (click for 1080p MP4)](docs/benchmarks/tradeoff-graphics-preview.gif)](docs/benchmarks/tradeoff-graphics-60s.mp4)

*60-second 30 FPS 3-panel capture ([1080p MP4](docs/benchmarks/tradeoff-graphics-60s.mp4)) — Google Chrome 159 (GPU On) vs. Feather `v1.5.0` (GPU On) vs. Feather `v1.5.0` (`--disable-gpu` SwiftShader).*

### Measured Graphics, Compute & Memory Tradeoffs (Windows 11 x64, RTX 3070 Ti)

| Workload | Google Chrome 159 (GPU On) | Feather `v1.5.0` (GPU On — Default) | Feather `v1.5.0` (`--disable-gpu` + `--optimize-for-size`)* | Tradeoff |
| --- | ---: | ---: | ---: | --- |
| **Live 3D WebGL Game (`hexgl.bkcore.com/play/`, `rAF`)** | **60.2 FPS** (`16.6 ms/f`, 272.3 MiB, 11p) | **60.0 FPS** (`16.7 ms/f`, **163.6 MiB**, 7p) | **19.3 FPS** (`51.7 ms/f`, 314.3 MiB, 7p) | Default GPU mode matches Chrome at 60 FPS using 1.66× less RAM; `--disable-gpu` drops 3.1× to SwiftShader CPU rasterization and moves 3D textures into system RAM |
| **Heavy GPU Canvas 2D (`rAF`, 130 glow orbs + `blur(2px)`)** | **60.1 FPS** (`262.3 MiB`, 11p) | **60.2 FPS** (**`112.2 MiB`**, 7p) | **1.1 FPS** (`874.4 ms/f`, 129.9 MiB, 7p) | Default GPU mode matches 60 FPS at 2.34× less RAM; `--disable-gpu` drops 54.7× on heavy blur/gradient compositing |
| **JS Prime Sieve (`n = 150,000`) & JSON (2,500 objs)** | **1.7 ms / 1.0 ms** | **1.7 ms / 1.0 ms** | **1.7 ms / 0.7 ms** | Compact V8 heap tuning (`--optimize-for-size`) keeps compute throughput on par |
| **Back Navigation (`history.back`)** | **11.2 ms** (BFCache on) | **15.6 ms** (BFCache off) | **14.4 ms** (BFCache off) | Disabling BFCache frees retained background DOM trees at ~4 ms re-fetch cost |
| **Idle Tab Suspension / Discard Wake-Up** | Instant (keeps ~1.4 GB resident) | Brief thaw (frozen) or reload w/ scroll restore (discarded) | Configurable (`--memory-budget-mb 0 --discard-after-secs 0` to disable) | Trades background tab instant-switch for lower idle RAM; fully tunable |

*\*Server/container profile (`--disable-gpu`, `--js-flags=--optimize-for-size`, BFCache/Prerender2/SpareRenderer disabled). Use GPU-enabled mode for 3D WebGL/Canvas; reserve `--disable-gpu` for headless DOM/API/form containers without a GPU.*

---

## Documentation

- [`docs/MCP.md`](docs/MCP.md) — Complete 46-tool MCP reference, `@playwright/mcp` (57) & `chrome-devtools-mcp` (32) schemas, architecture diagram, and examples (also [`mcp/README.md`](mcp/README.md))
- [`docs/BENCHMARKS.md`](docs/BENCHMARKS.md) — Full 30 FPS videos, charts, methodology, tuning knobs, and raw JSON/CSV telemetry
- [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md) — Win32/WebView2 + Linux/macOS Chromium host architecture, 4,805-domain blocker, and isolation boundaries
- [`docs/USER_GUIDE.md`](docs/USER_GUIDE.md) — Install, Playwright/Puppeteer, Docker, CLI flags, and loopback control API
- [`docs/DEVELOPER.md`](docs/DEVELOPER.md) & [`CONTRIBUTING.md`](CONTRIBUTING.md) — Cross-platform builds, tests, and MCP smoke suites (`75/75`)
- [`SECURITY.md`](SECURITY.md) & [`CODE_OF_CONDUCT.md`](CODE_OF_CONDUCT.md)

MIT License — see [`LICENSE`](LICENSE) and [`THIRD_PARTY_NOTICES.md`](THIRD_PARTY_NOTICES.md).
