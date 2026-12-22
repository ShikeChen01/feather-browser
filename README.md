# Feather Browser `v1.5.0`

**A lightweight Rust browser host and MCP server built primarily for Linux servers, containers, and agent workloads (with native macOS and Windows builds), enforcing memory budgets, process caps, tracker blocking, and Playwright/DevTools MCP schemas on top of system Chromium.**

[![Linux x64](https://img.shields.io/badge/Linux_x64-feather--linux--x64.tar.gz-1e293b?style=for-the-badge&logo=linux)](https://github.com/ShikeChen01/feather-browser/releases/latest/download/feather-linux-x64.tar.gz)
[![macOS Apple Silicon](https://img.shields.io/badge/macOS_M1%2FM4-feather--macos--arm64.tar.gz-0284c7?style=for-the-badge&logo=apple)](https://github.com/ShikeChen01/feather-browser/releases/latest/download/feather-macos-arm64.tar.gz)
[![Windows Installer](https://img.shields.io/badge/Windows-FeatherSetup.exe-0f766e?style=for-the-badge&logo=windows)](https://github.com/ShikeChen01/feather-browser/releases/latest/download/FeatherSetup.exe)
[![License: MIT](https://img.shields.io/badge/License-MIT-334155?style=for-the-badge)](LICENSE)

Feather wraps the system **Chromium** runtime on **Linux** (and macOS, plus OS WebView2 on Windows) rather than shipping a partial custom engine. That keeps full web platform, WebGL, WebAssembly, and Chrome DevTools Protocol (CDP) compatibility while replacing Chrome's default multi-process memory policy with explicit Linux-first controls:

- **Zero-unsafe Linux & macOS Rust host (`#![forbid(unsafe_code)]`, `src/unix_host.rs`):** Launches system Chromium/Chrome headless or windowed with V8 `--optimize-for-size`, BFCache/Prerender2/SpareRenderer disabled, `--renderer-process-limit=6`, and `/proc/<pid>/smaps_rollup` process-tree memory accounting.
- **4,570-domain ad/tracker blocker (`src/blocklist.rs`):** `O(1)` loopback PAC script + instant HTTP `403` sink on Linux and macOS (and an equivalent flat-arena FNV-1a C++ blocker on Windows).
- **Memory limits and a control API (`--control-port`):** On Linux and macOS, background tabs nobody is using are closed when they time out (`--discard-after-secs`) or when memory passes `--memory-budget-mb`. A tab with a DevTools client attached is never closed, so agents keep their pages. On Windows, idle tabs are suspended with WebView2 `TrySuspendAsync`, and unloaded tabs reload with their scroll position; both pause while a DevTools client is connected. The loopback HTTP API covers `/state`, `/memory`, `/open`, `/unload_others` and `/quit`.
- **Cross-platform stdio MCP server (`mcp/`):** Exposes **46 native `feather_*` tools** covering core `@playwright/mcp` and `chrome-devtools-mcp` workflows, plus `--compat playwright` (**57 `browser_*` tools**) and `--compat devtools` (**32 DevTools tools**), verified by **75 / 75** automated end-to-end checks.

## Memory by setting, and what it feels like

[![The same browsing session in Chrome and three Feather settings, side by side](docs/benchmarks/settings-demo-preview.gif)](docs/benchmarks/settings-demo.mp4)

*One session, four settings, recorded on Windows: open 10 live websites, read one, then switch back to four others. Opening and reading are sped up; switching back plays in real time ([1080p MP4](docs/benchmarks/settings-demo.mp4)).*

| 10 live sites, reading one of them (Windows) | In RAM | Reserved | Back to a tab: median / slowest | Tabs you are not looking at |
| --- | ---: | ---: | ---: | --- |
| Chrome 159 | 1,497 MiB | 2,181 MiB | 0.12 s / 0.15 s | Stay loaded |
| Feather, keep every tab | 723 MiB (−52%) | 1,306 MiB (−40%) | 0.12 s / 0.28 s | Keep running |
| **Feather, default** | **302 MiB (−80%)** | 1,210 MiB (−45%) | 0.13 s / 0.31 s | Freeze after 30 s. Text you typed, scroll position and page state are all kept |
| Feather, maximum saving | 221 MiB (−85%) | 442 MiB (−80%) | 0.77 s / 2.50 s | Freeze after 10 s, unload after 30 s. The page reloads where you left it, but text you typed is lost |

- **In RAM** is what the whole browser holds in RAM (private working set). **Reserved** is everything it has claimed from Windows (private commit), including memory moved out of RAM. Freezing a tab mostly lowers the first, unloading lowers both.
- Chrome ran without extensions, sync or background networking, and none of its tabs were unloaded during the session. Feather's rows include its ad blocker and its limit on renderer processes. Even when it keeps every tab, hidden tabs run in WebView2's low-memory mode.
- The default setting also unloads tabs after 10 minutes, or when Feather passes 1,200 MiB. This session is too short to show that.
- Freezing pauses while an agent is connected to the browser, so its tabs always answer. Expect the "keep every tab" row then.
- Median of 3 rounds, visible windows, fresh profiles, Chrome `159.0.8154.108`, WebView2 `159.0.4402.72`. Raw data: [`2026-12-22-windows-settings.json`](docs/results/2026-12-22-windows-settings.json).

To choose a setting on Windows, close Feather, change these values in `%LOCALAPPDATA%\Feather\config.json`, and start it again:

```json
{ "suspend_after_secs": 30, "discard_after_secs": 600, "memory_budget_mb": 1200 }
```

These are the defaults. `0` turns a step off, so three zeros keep every tab running. Maximum saving is `10`, `30`, `1200`.

**On Linux and macOS** Feather does not freeze tabs. With all 10 tabs open it uses about **14% less memory than Chrome** on Linux ([measurements](#linux-10-live-websites)).

---

## Linux Quickstart (Server, Docker & Local CLI)

```bash
# 1. Download the static Linux x64 host binary
curl -fsSL https://github.com/ShikeChen01/feather-browser/releases/latest/download/feather-linux-x64.tar.gz | tar -xz

# 2. Start headless Feather with 4,570-domain PAC blocker, RAM budget, CDP & loopback fleet API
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
| **Ad/Tracker Blocking** | Built-in 4,570-domain blocker (enabled by default) | None | None |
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
| **Linux (x64)** | [`feather-linux-x64.tar.gz`](https://github.com/ShikeChen01/feather-browser/releases/latest/download/feather-linux-x64.tar.gz) | `#![forbid(unsafe_code)]` Rust host wrapping system Chromium with 4,570-domain loopback PAC blocker, `/proc` RAM watchdog, `--renderer-limit`, `--headless` CDP, and fleet control API |
| **macOS (Apple Silicon / Intel)** | [`feather-macos-arm64.tar.gz`](https://github.com/ShikeChen01/feather-browser/releases/latest/download/feather-macos-arm64.tar.gz) · [`feather-macos-x64.tar.gz`](https://github.com/ShikeChen01/feather-browser/releases/latest/download/feather-macos-x64.tar.gz) | Native Rust host wrapping system Chromium with 4,570-domain PAC blocker, RAM watchdog, `--headless` CDP, and fleet control API |
| **Windows 10/11 (x64)** | [`FeatherSetup.exe`](https://github.com/ShikeChen01/feather-browser/releases/latest/download/FeatherSetup.exe) · [`Feather-win64.zip`](https://github.com/ShikeChen01/feather-browser/releases/latest/download/Feather-win64.zip) | `1.1 MiB` `feather.exe` (Native Win32 UI, tuned WebView2, 4,570-domain C++ blocker, auto-hibernation, `--headless` CDP, loopback control API) |

[SHA256SUMS.txt](https://github.com/ShikeChen01/feather-browser/releases/latest/download/SHA256SUMS.txt) · [All Releases](https://github.com/ShikeChen01/feather-browser/releases)

---

## Benchmarks & 30 FPS Recordings (`v1.5.0`)

### Linux: 10 live websites

| 10 live sites, all tabs open (Linux, headless) | Private memory, median (range) | PSS | Processes | vs. Chrome |
| --- | ---: | ---: | ---: | ---: |
| Chrome, default flags | 897 MiB (886–918) | 1,179 MiB | 29 | — |
| Chrome with Feather's flags | 826 MiB (793–837) | 1,112 MiB | 25 | −8% |
| Feather, blocker off | 831 MiB (817–833) | 1,111 MiB | 26 | −7% |
| **Feather, default** | **774 MiB** (751–786) | 1,055 MiB | 25 | −14% |

Feather uses about **14% less memory than Chrome** here. Part of that comes from Chromium flags you could pass yourself, and the rest from blocking ads and trackers. 5 runs per setup, one browser at a time, fresh profiles, the same 1280x840 page size, Chrome for Testing `159.0.8154.112`, 12th Gen Intel(R) Core(TM) i5-12600KF, Ubuntu under WSL2. Raw data: [`2026-12-22-linux-10site.json`](docs/results/2026-12-22-linux-10site.json). Reproduce it with `node tools/bench-linux-live.mjs`.

The cross-platform benchmark suite (`tools/benchmark-suite.mjs`) and tradeoff suite (`tools/bench-tradeoffs.mjs`) run identically on **Linux, macOS, and Windows** with zero npm dependencies (`node tools/benchmark-suite.mjs --tabs 1,5,10,25 --runs 3` and `node tools/bench-tradeoffs.mjs --auto`). The 30 FPS screen captures below were recorded on a desktop workstation (Intel i5-12600KF, 32 GB RAM, RTX 3070 Ti) to verify both real-site memory governance and GPU-vs-software rendering behavior. Full methodology and raw JSON live in [`docs/BENCHMARKS.md`](docs/BENCHMARKS.md) and [`docs/results/`](docs/results/).

### An MCP session on live websites

[![A real MCP session on Hacker News, Wikipedia and GitHub](docs/benchmarks/agent-session-preview.gif)](docs/benchmarks/agent-session.mp4)

*The MCP server driving headless Feather on Linux ([1080p MP4](docs/benchmarks/agent-session.mp4)). The panel on the right is the session's own log: every call that was sent, how long it took, and the first lines of the reply. It plays in real time, with a 1.3 s pause after each call so you can follow. A fixed script picks the calls, not a language model. Record your own with `node tools/record-agent-demo.mjs` and `python tools/render-agent-demo.py`.*

### Windows: headless scaling and compatibility checks

**Headless CDP Multi-Tab Scaling & Verification ([`2026-12-22-v15-benchmark.json`](docs/results/2026-12-22-v15-benchmark.json)):**
- **1, 5, 10 and 25 headless tabs (private RAM, processes):** Feather `63.6 MB` (7p) → `133.5 MB` (11p) → `177.1 MB` (12p) → `285.6 MB` (12p) vs. Chrome `136.4 MB` (11p) → `188.3 MB` (15p) → `257.1 MB` (20p) → `440.5 MB` (35p).
- **Private commit for the same runs (MB):** Feather `154.9` → `338.4` → `480.0` → `977.4` vs. Chrome `287.7` → `395.2` → `519.5` → `829.4`. At 25 tabs Feather commits **more** than Chrome.
- **Capability & Protocol Checks:** **12 / 12** Web Platform, **16 / 16** CDP `v1.5`, **5 / 5** web archetypes (`100%` extracted text parity, `33.4 ms` vs. `44.8 ms` load), **75 / 75** MCP checks (`49` native + `17` Playwright + `9` DevTools), and, from a [2026-11-24 Windows build](docs/results/2026-11-24-playwright-full-triage.md) not yet rerun on `v1.5.0`, **2,544 of 2,590** Playwright page tests (98.2%; Chrome passed all 2,620 it ran). Most failures are popups, which WebView2 does not report to DevTools clients.
- **7-step warm agent workflow (3-run median):** `144.5 ms` (Feather) vs. `139.2 ms` (Chrome); warm navigation `15.8 ms` vs. `17.5 ms`; DOM outline `0.6 ms` vs. `1 ms`.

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
| **Idle Tab Suspension / Discard Wake-Up** | 0.12 s (tabs stay loaded) | 0.13 s (frozen) / 0.77 s (unloaded), medians on [live sites](#memory-by-setting-and-what-it-feels-like) | No suspension: unused tabs are closed (`--memory-budget-mb 0 --discard-after-secs 0` to disable) | Trades background tab instant-switch for lower idle RAM; fully tunable |

*\*Measured on Windows with the flags Feather uses for headless Linux (`--disable-gpu`, `--js-flags=--optimize-for-size`, BFCache/Prerender2/SpareRenderer disabled). Use GPU-enabled mode for 3D WebGL/Canvas; reserve `--disable-gpu` for headless DOM/API/form containers without a GPU.*

---

## Documentation

- [`docs/MCP.md`](docs/MCP.md) — Complete 46-tool MCP reference, `@playwright/mcp` (57) & `chrome-devtools-mcp` (32) schemas, architecture diagram, and examples (also [`mcp/README.md`](mcp/README.md))
- [`docs/BENCHMARKS.md`](docs/BENCHMARKS.md) — Full 30 FPS videos, charts, methodology, tuning knobs, and raw JSON/CSV telemetry
- [`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md) — Linux/macOS Chromium host + Windows WebView2 architecture, 4,570-domain blocker, and isolation boundaries
- [`docs/USER_GUIDE.md`](docs/USER_GUIDE.md) — Linux/Docker/macOS/Windows install, Playwright/Puppeteer, CLI flags, and loopback control API
- [`docs/DEVELOPER.md`](docs/DEVELOPER.md) & [`CONTRIBUTING.md`](CONTRIBUTING.md) — Cross-platform builds, tests, and MCP smoke suites (`75/75`)
- [`SECURITY.md`](SECURITY.md) & [`CODE_OF_CONDUCT.md`](CODE_OF_CONDUCT.md)

MIT License — see [`LICENSE`](LICENSE) and [`THIRD_PARTY_NOTICES.md`](THIRD_PARTY_NOTICES.md).
