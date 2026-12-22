# Feather Browser `v1.5.0`

**A lightweight Rust browser host and MCP server built primarily for Linux servers, containers, and agent workloads (with native macOS and Windows builds), enforcing memory budgets, process caps, tracker blocking, and Playwright/DevTools MCP schemas on top of system Chromium.**

[![Linux x64](https://img.shields.io/badge/Linux_x64-feather--linux--x64.tar.gz-1e293b?style=for-the-badge&logo=linux)](https://github.com/ShikeChen01/feather-browser/releases/latest/download/feather-linux-x64.tar.gz)
[![macOS Apple Silicon](https://img.shields.io/badge/macOS_M1%2FM4-feather--macos--arm64.tar.gz-0284c7?style=for-the-badge&logo=apple)](https://github.com/ShikeChen01/feather-browser/releases/latest/download/feather-macos-arm64.tar.gz)
[![Windows Installer](https://img.shields.io/badge/Windows-FeatherSetup.exe-0f766e?style=for-the-badge&logo=windows)](https://github.com/ShikeChen01/feather-browser/releases/latest/download/FeatherSetup.exe)
[![License: MIT](https://img.shields.io/badge/License-MIT-334155?style=for-the-badge)](LICENSE)

Feather wraps the system **Chromium** runtime on **Linux** (and macOS, plus OS WebView2 on Windows) rather than shipping a partial custom engine. That keeps full web platform, WebGL, WebAssembly, and Chrome DevTools Protocol (CDP) compatibility while replacing Chrome's default multi-process memory policy with explicit Linux-first controls:

- **Zero-unsafe Linux & macOS Rust host (`#![forbid(unsafe_code)]`, `src/unix_host.rs`):** Launches system Chromium/Chrome headless or windowed with V8 `--optimize-for-size`, BFCache/Prerender2/SpareRenderer disabled, `--renderer-process-limit=6`, and `/proc/<pid>/smaps_rollup` process-tree memory accounting.
- **4,805-domain ad/tracker blocker (`src/blocklist.rs`):** `O(1)` loopback PAC script + instant HTTP `403` sink on Linux and macOS (and an equivalent flat-arena FNV-1a C++ blocker on Windows).
- **Memory limits and a control API (`--control-port`):** On Linux and macOS, background tabs nobody is using are closed when they time out (`--discard-after-secs`) or when memory passes `--memory-budget-mb`. A tab with a DevTools client attached is never closed, so agents keep their pages. On Windows, idle tabs are suspended with WebView2 `TrySuspendAsync`, and unloaded tabs reload with their scroll position; both pause while a DevTools client is connected. The loopback HTTP API covers `/state`, `/memory`, `/open`, `/unload_others` and `/quit`.
- **Cross-platform stdio MCP server (`mcp/`):** Exposes **46 native `feather_*` tools** covering core `@playwright/mcp` and `chrome-devtools-mcp` workflows, plus `--compat playwright` (**57 `browser_*` tools**) and `--compat devtools` (**32 DevTools tools**), verified by **75 / 75** automated end-to-end checks.

[![Feather Browser v1.5.0 vs Google Chrome 159 — 60-Second 30 FPS Capture (click for 1080p MP4)](docs/benchmarks/feather-vs-chrome-preview.gif)](docs/benchmarks/feather-vs-chrome-60s-demo.mp4)

*99 seconds of real time sped up to 60 ([1080p MP4](docs/benchmarks/feather-vs-chrome-60s-demo.mp4)), recorded on Windows — isolated passes of Feather Browser `v1.5.0` vs. Google Chrome 159 across 10 live public websites (DuckDuckGo, Wikipedia, GitHub, Python.org, Rust-lang, Hacker News, MDN, BBC News, YouTube, LinkedIn Jobs) showing Private Working Set, Private Commit, idle auto-hibernation, and background tab discarding.*

---

## Linux Quickstart (Server, Docker & Local CLI)

```bash
# 1. Download the static Linux x64 host binary
curl -fsSL https://github.com/ShikeChen01/feather-browser/releases/latest/download/feather-linux-x64.tar.gz | tar -xz

# 2. Start headless Feather with 4,805-domain PAC blocker, RAM budget, CDP & loopback fleet API
./feather-linux-x64/feather \
  --headless \
  --remote-debugging-port 9222 \
  --control-port 9333 \
  --memory-budget-mb 800 \
  --discard-after-secs 300 \
  --renderer-limit 6
# (Add --no-sandbox inside unprivileged Linux containers)
```

`--discard-after-secs` and `--memory-budget-mb` close tabs for good, but only tabs nobody is using. Playwright and Puppeteer attach to every tab, so while one is connected nothing is closed and going over budget only prints a warning.

Connect Playwright, Puppeteer, or any CDP client over `http://127.0.0.1:9222`:

```javascript
import { chromium } from 'playwright';
const browser = await chromium.connectOverCDP('http://127.0.0.1:9222');
const page = await browser.newPage();
await page.goto('https://example.com');
```

Loopback fleet control endpoints on `127.0.0.1:9333`: `GET /state` · `GET /memory` · `POST /open?url=...` · `POST /unload_others` · `POST /quit`. Requests from web pages are refused.

---

## MCP Server (`mcp/` `v1.5.0`)

`feather-mcp-server` drives headless Feather Browser `v1.5.0` over stdio on **Linux, macOS, and Windows**. Pages are returned as compact `[Sign in](e4)` text outlines (typically a few hundred bytes instead of 200+ KB raw HTML) with stable refs across main documents and same-origin iframes, isolated temporary profiles under `$XDG_DATA_HOME/feather-mcp/sessions/` (Linux), and process-group teardown on disconnect.

### Comparison with `@playwright/mcp` and `chrome-devtools-mcp`

| Capability | Feather MCP (`mcp/` `v1.5.0`) | `@playwright/mcp` | `chrome-devtools-mcp` |
| --- | --- | --- | --- |
| **Underlying Runtime** | Lightweight Rust host + system Chromium (Linux/macOS) or OS WebView2 (Windows) | Bundled Playwright Chromium (~150–400 MB) | Local Chrome install |
| **Tool Coverage** | **46 native `feather_*` tools** covering core `@playwright/mcp` & `chrome-devtools-mcp` workflows (**75 / 75** automated checks) | 57 `browser_*` tools (across core + opt-in caps) | 32 core DevTools tools |
| **Compatibility Schemas** | `--compat playwright` (57 `browser_*` tools), `--compat devtools` (32 tools), `--compat both` (103), `--compat all` (135) | `browser_*` only | DevTools schema only |
| **Network Mocking & Throttling** | Built-in (`feather_mock_network` + `feather_emulate`: offline/3G/4G/CPU 1–20×) | Route tools + offline toggle | Mock + throttle |
| **Storage, Assertions, Traces & Heap** | `feather_storage` (`localStorage`/`sessionStorage`/`storageState`), `feather_verify`, `feather_trace_start`/`stop`, `feather_performance_insights`, `feather_heap_snapshot` | Opt-in storage/testing/tracing caps | Tracing + heap tools |
| **Ad/Tracker Blocking** | Built-in 4,805-domain blocker (enabled by default) | None | None |
| **Container & Process Governance** | `--no-sandbox` (`FEATHER_NO_SANDBOX=1`), `--memory-budget-mb`, `--renderer-limit`, process-group teardown | Managed browser context | User or temp profile |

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
*(Set `FEATHER_NO_SANDBOX=1` inside unprivileged Linux Docker containers; pass `--compat both` for 103 tools or `--compat all` for 135 tools.)*

See [`docs/MCP.md`](docs/MCP.md) for the complete 46-tool reference, full mapping tables for both `@playwright/mcp` and `chrome-devtools-mcp`, architecture diagram, and workflow examples (also [`mcp/README.md`](mcp/README.md)).

---

## Downloads (`v1.5.0`)

| Platform | Release Archive | Contents |
| --- | --- | --- |
| **Linux (x64)** | [`feather-linux-x64.tar.gz`](https://github.com/ShikeChen01/feather-browser/releases/latest/download/feather-linux-x64.tar.gz) | `#![forbid(unsafe_code)]` Rust host wrapping system Chromium with 4,805-domain loopback PAC blocker, `/proc` RAM watchdog, `--renderer-limit`, `--headless` CDP, and fleet control API |
| **macOS (Apple Silicon / Intel)** | [`feather-macos-arm64.tar.gz`](https://github.com/ShikeChen01/feather-browser/releases/latest/download/feather-macos-arm64.tar.gz) · [`feather-macos-x64.tar.gz`](https://github.com/ShikeChen01/feather-browser/releases/latest/download/feather-macos-x64.tar.gz) | Native Rust host wrapping system Chromium with 4,805-domain PAC blocker, RAM watchdog, `--headless` CDP, and fleet control API |
| **Windows 10/11 (x64)** | [`FeatherSetup.exe`](https://github.com/ShikeChen01/feather-browser/releases/latest/download/FeatherSetup.exe) · [`Feather-win64.zip`](https://github.com/ShikeChen01/feather-browser/releases/latest/download/Feather-win64.zip) | `1.05 MiB` `feather.exe` (Native Win32 UI, tuned WebView2, 4,805-domain C++ blocker, auto-hibernation, `--headless` CDP, loopback control API) |

[SHA256SUMS.txt](https://github.com/ShikeChen01/feather-browser/releases/latest/download/SHA256SUMS.txt) · [All Releases](https://github.com/ShikeChen01/feather-browser/releases)

---

## Benchmarks & 30 FPS Recordings (`v1.5.0`)

### Linux: 10 live websites

| 10 live sites, all tabs open (Linux, headless) | Private memory, median (range) | PSS | Processes | vs. Chrome |
| --- | ---: | ---: | ---: | ---: |
| Chrome, default flags | 869 MiB (856–890) | 1137 MiB | 29 | — |
| Chrome with Feather's flags | 813 MiB (777–814) | 1079 MiB | 25 | −6% |
| Feather, blocker off | 809 MiB (788–818) | 1076 MiB | 26 | −7% |
| **Feather, default** | **751 MiB** (738–768) | 1013 MiB | 25 | −14% |

Feather uses about **14% less memory than Chrome** here. Part of that comes from Chromium flags you could pass yourself, and the rest from blocking ads and trackers. 5 runs per setup, one browser at a time, fresh profiles, Chrome for Testing `159.0.8154.112`, 12th Gen Intel(R) Core(TM) i5-12600KF, Ubuntu under WSL2. Raw data: [`2026-12-22-linux-10site.json`](docs/results/2026-12-22-linux-10site.json). Reproduce it with `node tools/bench-linux-live.mjs`.

### Why the Windows numbers below look so much better

| Windows, headless, same 10 sites (median of 3) | Chrome RAM / commit | Feather RAM / commit | Difference |
| --- | ---: | ---: | ---: |
| 15 s after opening | 948 / 1,351 MiB | 810 / 1,182 MiB | −15% / −13% |
| 65 s after opening (idle tabs suspended at 30 s) | 823 / 1,208 MiB | 309 / 1,035 MiB | −62% / −14% |

Before the 30-second mark, Feather's lead on Windows is about the same size as on Linux. After it, idle tabs are suspended and Windows is asked to move their memory out of RAM, so RAM use drops sharply while committed memory changes far less. Linux has no equivalent step yet. Suspension pauses while an agent is connected, so for agent workloads expect the first row, not the second. Raw data: [`2026-12-22-windows-idle.json`](docs/results/2026-12-22-windows-idle.json), from `tools/bench-windows-idle.mjs`.

The cross-platform benchmark suite (`tools/benchmark-suite.mjs`) and tradeoff suite (`tools/bench-tradeoffs.mjs`) run identically on **Linux, macOS, and Windows** with zero npm dependencies (`node tools/benchmark-suite.mjs --tabs 1,5,10,25 --runs 3` and `node tools/bench-tradeoffs.mjs --auto`). The 30 FPS screen captures below were recorded on a desktop workstation (Intel i5-12600KF, 32 GB RAM, RTX 3070 Ti) to verify both real-site memory governance and GPU-vs-software rendering behavior. Full methodology and raw JSON live in [`docs/BENCHMARKS.md`](docs/BENCHMARKS.md) and [`docs/results/`](docs/results/).

### 1. Real-Website 3-Act AI Agent Workflow (30 FPS Capture)

[![60s 30 FPS Live LinkedIn Jobs, YouTube & Statistics Canada Agent Demo (click for 1080p MP4)](docs/benchmarks/benchmark-agent-workflow-preview.gif)](docs/benchmarks/benchmark-agent-workflow-60s.mp4)

*60-second 30 FPS capture ([1080p MP4](docs/benchmarks/benchmark-agent-workflow-60s.mp4)) — isolated passes of Feather `v1.5.0` vs. Chrome 159 running the same public-web workflow in fresh guest profiles. The tool-call text under each browser is a caption added in editing, not a live MCP log, and the recording script downloads the Statistics Canada file itself, outside both browsers:*
- **Act 1 (`linkedin.com/jobs/search`):** Public LinkedIn Jobs search (`120` job cards rendered), dismissing the public sign-in modal, opening a live AWS SDE listing, scrolling job requirements, and highlighting Apply (no personal submission) — **339.9 MiB** Private WS (`10p`) vs. Chrome **466.2 MiB** (`18p`).
- **Act 2 (`youtube.com` guest):** Searching `rust programming` and scrolling live results — **407.7 MiB** (`9p`) vs. Chrome **575.5 MiB** (`11p`).
- **Act 3 (`bankofcanada.ca` CPI + Statistics Canada CSV):** Browsing Bank of Canada Key Inflation Indicators — **327.4 MiB** (`9p`) vs. Chrome **515.8 MiB** (`12p`).

### 2. Windows: Multi-Tab Memory & Headless Scaling

Both **Private Working Set** and **Private Commit** are reported below (10 real public websites in [`2026-12-21-v15-desktop-10site.json`](docs/results/2026-12-21-v15-desktop-10site.json)):

| 10 Real Public Websites (Windows desktop windows) | Feather `v1.5.0` (Private WS / Commit / Procs) | Google Chrome 159 (Private WS / Commit / Procs) |
| --- | ---: | ---: |
| **Cold Idle (Host Only)** | **2.6 MiB** / 3.4 MiB (0 renderer procs) | ~140 MiB / ~270 MiB (11p) |
| **1 Tab** (DuckDuckGo) | **148.4 MiB** / 245.2 MiB (8p) | 243.8 MiB / 394.0 MiB (11p) |
| **5 Tabs Open** | **153.8 MiB** / 609.0 MiB (12p) | 510.6 MiB / 749.4 MiB (16p) |
| **10 Tabs Active Tour** (GitHub / Python.org / YouTube) | **299.5–397.4 MiB** / 1,467.7–1,495.9 MiB (20–22p) | 1,490.9–1,566.3 MiB / 2,300.8–2,317.8 MiB (45–52p) |
| **10 Tabs Idle (+34s, 30s auto-hibernate)** | **146.1 MiB** / 1,262.8 MiB (20p) | 1,403.3 MiB / 2,074.7 MiB (47p) |
| **Background Tabs Discarded (`/unload_others`, 10 tabs in strip)** | **46.7 MiB** / 702.8 MiB (10p) | 1,380.8 MiB / 2,056.8 MiB (47p) |

*Note: `/unload_others` discards the 9 inactive background tabs so they reload on demand (restoring scroll position) when selected; Chrome keeps all 10 tabs resident in RAM.*

**Headless CDP Multi-Tab Scaling & Verification ([`2026-12-21-v15-benchmark.json`](docs/results/2026-12-21-v15-benchmark.json)):**
- **1 → 25 headless tabs (Private WS / Procs):** Feather **`66.1 MB` (7p) → `135.7 MB` (11p) → `179.7 MB` (12p) → `286.6 MB` (12p capped)** vs. Chrome **`136.1 MB` (11p) → `184.6 MB` (15p) → `248.9 MB` (20p) → `428.3 MB` (35p)**.
- **Private commit for the same runs:** Feather `156.5` → `340.8` → `472.9` → `967.6 MB` vs. Chrome `287.6` → `388.9` → `515.7` → `822.8 MB`. At 25 tabs Feather commits **more** than Chrome.
- **Capability & Protocol Checks:** **12 / 12** Web Platform, **16 / 16** CDP `v1.5`, **5 / 5** web archetypes (`100%` extracted text parity, `37.5 ms` vs. `37.8 ms` load), **75 / 75** MCP checks (`49` native + `17` Playwright + `9` DevTools), and, from a [2026-11-24 Windows build](docs/results/2026-11-24-playwright-full-triage.md) not yet rerun on `v1.5.0`, **2,544 of 2,590** Playwright page tests (98.2%; Chrome passed all 2,620 it ran). Most failures are popups, which WebView2 does not report to DevTools clients.
- **7-Step Warm Agent Workflow (3-run median):** `130.8 ms` (Feather) vs. `122.8 ms` (Chrome); warm nav `12.8 ms` vs. `15.6 ms`; DOM outline `0.6 ms` vs. `0.8 ms`.

![Feather Browser v1.5.0 Capability & Archetype Parity Scorecard](docs/benchmarks/v15-capability-scorecard.png)

---

## Live 3D WebGL Game (`HexGL`), GPU Canvas 2D & Tradeoffs (30 FPS Capture)

On Linux headless servers, Feather passes `--disable-gpu` by default to eliminate Chromium's dedicated GPU process (~100–200 MB). To show both GPU-enabled parity and the exact software-rendering cost of `--disable-gpu`, we captured isolated passes at **30 FPS** racing **[`https://hexgl.bkcore.com/play/`](https://hexgl.bkcore.com/play/)** with live keyboard input and running a heavy GPU-composited Canvas 2D scene (`130` overlapping radial-gradient glow orbs + `shadowBlur` + `blur(2px)`, paced via `requestAnimationFrame` with zero `getImageData` readback stalls):

[![60s 30 FPS Live HexGL 3D Racing & GPU Tradeoff Capture (click for 1080p MP4)](docs/benchmarks/tradeoff-graphics-preview.gif)](docs/benchmarks/tradeoff-graphics-60s.mp4)

*60-second 30 FPS 3-panel capture ([1080p MP4](docs/benchmarks/tradeoff-graphics-60s.mp4)) — Google Chrome 159 (GPU On) vs. Feather `v1.5.0` (GPU On) vs. Feather `v1.5.0` (`--disable-gpu` SwiftShader).*

### Measured Graphics, Compute & Memory Tradeoffs

| Workload | Google Chrome 159 (GPU On) | Feather `v1.5.0` (GPU On — Windowed / Desktop) | Feather `v1.5.0` (`--disable-gpu` + `--optimize-for-size` — Linux Headless Profile)* | Tradeoff |
| --- | ---: | ---: | ---: | --- |
| **Live 3D WebGL Game (`hexgl.bkcore.com/play/`, `rAF`)** | **60.2 FPS** (`16.6 ms/f`, 272.3 MiB, 11p) | **60.0 FPS** (`16.7 ms/f`, **163.6 MiB**, 7p) | **19.3 FPS** (`51.7 ms/f`, 314.3 MiB, 7p) | GPU-enabled mode matches Chrome at 60 FPS using 1.66× less RAM; `--disable-gpu` drops 3.1× to SwiftShader CPU rasterization and moves 3D textures into system RAM |
| **Heavy GPU Canvas 2D (`rAF`, 130 glow orbs + `blur(2px)`)** | **60.1 FPS** (`262.3 MiB`, 11p) | **60.2 FPS** (**`112.2 MiB`**, 7p) | **1.1 FPS** (`874.4 ms/f`, 129.9 MiB, 7p) | GPU-enabled mode matches 60 FPS at 2.34× less RAM; `--disable-gpu` drops 54.7× on heavy blur/gradient compositing |
| **JS Prime Sieve (`n = 150,000`) & JSON (2,500 objs)** | **1.7 ms / 1.0 ms** | **1.7 ms / 1.0 ms** | **1.7 ms / 0.7 ms** | Compact V8 heap tuning (`--optimize-for-size`) keeps compute throughput on par |
| **Back Navigation (`history.back`)** | **11.2 ms** (BFCache on) | **15.6 ms** (BFCache off) | **14.4 ms** (BFCache off) | Disabling BFCache frees retained background DOM trees at ~4 ms re-fetch cost |
| **Idle Tab Suspension / Discard Wake-Up** | Instant (keeps ~1.4 GB resident) | Brief thaw (frozen) or reload w/ scroll restore (discarded) | No suspension: unused tabs are closed (`--memory-budget-mb 0 --discard-after-secs 0` to disable) | Trades background tab instant-switch for lower idle RAM; fully tunable |

*\*Measured on Windows with the flags Feather uses for headless Linux (`--disable-gpu`, `--js-flags=--optimize-for-size`, BFCache/Prerender2/SpareRenderer disabled). Use GPU-enabled mode for 3D WebGL/Canvas; reserve `--disable-gpu` for headless DOM/API/form containers without a GPU.*

---

## Documentation

- [`docs/MCP.md`](docs/MCP.md) — Complete 46-tool MCP reference, `@playwright/mcp` (57) & `chrome-devtools-mcp` (32) schemas, architecture diagram, and examples (also [`mcp/README.md`](mcp/README.md))
- [`docs/BENCHMARKS.md`](docs/BENCHMARKS.md) — Full 30 FPS videos, charts, methodology, tuning knobs, and raw JSON/CSV telemetry
- [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md) — Linux/macOS Chromium host + Windows WebView2 architecture, 4,805-domain blocker, and isolation boundaries
- [`docs/USER_GUIDE.md`](docs/USER_GUIDE.md) — Linux/Docker/macOS/Windows install, Playwright/Puppeteer, CLI flags, and loopback control API
- [`docs/DEVELOPER.md`](docs/DEVELOPER.md) & [`CONTRIBUTING.md`](CONTRIBUTING.md) — Cross-platform builds, tests, and MCP smoke suites (`75/75`)
- [`SECURITY.md`](SECURITY.md) & [`CODE_OF_CONDUCT.md`](CODE_OF_CONDUCT.md)

MIT License — see [`LICENSE`](LICENSE) and [`THIRD_PARTY_NOTICES.md`](THIRD_PARTY_NOTICES.md).
