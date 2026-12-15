# Feather Browser

**Are you tired of Chrome eating your RAM? I am.**

Feather is a drop-in, ultra-light browser runtime built for **AI Agent automations** (Playwright, Puppeteer, Browser-Use, MCP, Claude Code, and multi-agent web swarms) on **Windows, Linux, and macOS**. Run **5x–10x more concurrent browser agents** on the same machine — using **2x to 20x less memory** than stock Chrome with 100% modern website compatibility.

[![Windows Installer](https://img.shields.io/badge/Windows-FeatherSetup.exe-0f766e?style=for-the-badge&logo=windows)](https://github.com/ShikeChen01/feather-browser/releases/latest/download/FeatherSetup.exe)
[![Linux x64](https://img.shields.io/badge/Linux_x64-feather--linux--x64.tar.gz-1e293b?style=for-the-badge&logo=linux)](https://github.com/ShikeChen01/feather-browser/releases/latest/download/feather-linux-x64.tar.gz)
[![macOS Apple Silicon](https://img.shields.io/badge/macOS_M1%2FM4-feather--macos--arm64.tar.gz-0284c7?style=for-the-badge&logo=apple)](https://github.com/ShikeChen01/feather-browser/releases/latest/download/feather-macos-arm64.tar.gz)
[![License: MIT](https://img.shields.io/badge/License-MIT-334155?style=for-the-badge)](LICENSE)

[![Feather vs Chrome — 15-Second Live 10-Website Demo (click for 1080p MP4)](docs/benchmarks/feather-vs-chrome-preview.gif)](https://github.com/ShikeChen01/feather-browser/releases/latest/download/feather-vs-chrome-15s-demo.mp4)

*15-second side-by-side demo ([1080p MP4](https://github.com/ShikeChen01/feather-browser/releases/latest/download/feather-vs-chrome-15s-demo.mp4)) · [Full 78s uncut recording](https://github.com/ShikeChen01/feather-browser/releases/latest/download/feather-vs-chrome-demo.mp4)*

---

## Download (1-Click Direct Links)

| Platform | Direct Download | Quick Install |
| --- | --- | --- |
| **Windows 10/11 (x64)** | **[`FeatherSetup.exe`](https://github.com/ShikeChen01/feather-browser/releases/latest/download/FeatherSetup.exe)** (5.8 MB) · [`Feather-win64.zip`](https://github.com/ShikeChen01/feather-browser/releases/latest/download/Feather-win64.zip) | Double-click installer *(if Chrome/SmartScreen warns on unsigned exe, click **Keep** / **Run anyway**)* |
| **Linux (x64)** | **[`feather-linux-x64.tar.gz`](https://github.com/ShikeChen01/feather-browser/releases/latest/download/feather-linux-x64.tar.gz)** | `curl -fsSL https://github.com/ShikeChen01/feather-browser/releases/latest/download/feather-linux-x64.tar.gz \| tar -xz` |
| **macOS (Apple Silicon)** | **[`feather-macos-arm64.tar.gz`](https://github.com/ShikeChen01/feather-browser/releases/latest/download/feather-macos-arm64.tar.gz)** | `curl -fsSL https://github.com/ShikeChen01/feather-browser/releases/latest/download/feather-macos-arm64.tar.gz \| tar -xz` |
| **macOS (Intel)** | **[`feather-macos-x64.tar.gz`](https://github.com/ShikeChen01/feather-browser/releases/latest/download/feather-macos-x64.tar.gz)** | `curl -fsSL https://github.com/ShikeChen01/feather-browser/releases/latest/download/feather-macos-x64.tar.gz \| tar -xz` |

[Checksums (`SHA256SUMS.txt`)](https://github.com/ShikeChen01/feather-browser/releases/latest/download/SHA256SUMS.txt) · [All Releases](https://github.com/ShikeChen01/feather-browser/releases)

---

## 30-Second AI Agent Quickstart

Start Feather with Chrome DevTools Protocol (CDP) enabled, then connect Playwright, Puppeteer, Browser-Use, or any MCP browser tool directly:

```bash
# Linux / macOS (headless agent host + 4,805-domain blocker + auto memory budget)
./feather --headless --remote-debugging-port 9222 --control-port 9333

# Windows (tuned WebView2 + CDP, or ultra-light pure-Rust headless engine with --engine feather --headless)
feather.exe --remote-debugging-port 9222
```

```javascript
// Connect Playwright, Puppeteer, or your AI agent framework in 1 line:
import { chromium } from 'playwright';
const browser = await chromium.connectOverCDP('http://127.0.0.1:9222');
const page = await browser.newPage();
await page.goto('https://github.com');
```

Need programmatic fleet control without touching CDP? Hit Feather's loopback control API (`--control-port 9333`):
`GET /state` · `GET /memory` · `GET /open?url=...` · `GET /unload_others` · `GET /quit`

---

## Official MCP Server (`mcp/`)

Feather ships an officially supported [Model Context Protocol (MCP)](https://modelcontextprotocol.io) server in [`mcp/`](mcp/) so AI agents (Claude Code, Antigravity, Cursor, Windsurf, Claude Desktop, and any stdio MCP client) can browse the web directly using Feather's pure-Rust headless engine (`--engine feather`) — with 21 tools, structured text-outline snapshots (`[Sign in](e4)`), viewport/full-page PNG screenshots, isolated temporary profiles, and zero Chromium/WebView2 overhead on Windows:

```bash
cd mcp
npm install
npm run build

# Register with Claude Code (user-wide)
claude mcp add --scope user feather -- node <path-to-feather-browser>/mcp/dist/index.js

# Register with Antigravity CLI
agy mcp add feather node <path-to-feather-browser>/mcp/dist/index.js
```

See [`mcp/README.md`](mcp/README.md) for the complete 21-tool reference, JSON client config, environment variables, and smoke tests (`npm run smoke`).

---

## Why AI Agents Run Better on Feather

| Workload (10 Live Sites, Zero Chrome Extensions) | Feather Browser | Google Chrome 158 | Memory Saved |
| --- | ---: | ---: | ---: |
| **Cold Idle** | **2.7 MB** | ~140 MB | **~50x less** |
| **1 Agent Tab** (DuckDuckGo) | **78.5 MB** | 166.6 MB | **2.1x less (-53%)** |
| **5 Agent Tabs** | **224.5 MB** | 723.4 MB | **3.2x less (-69%)** |
| **10 Active Tabs** (browsing median) | **197.5 MB** | 1,407.2 MB | **7.1x less (-86%)** |
| **10 Idle Tabs** (+35 s auto-freeze) | **107.4 MB** | 1,283.3 MB | **11.9x less (-92%)** |
| **Background Tabs Unloaded** | **63.1 MB** | 1,284.1 MB | **20.3x less (-95%)** |

![Feather vs Chrome RAM comparison](docs/benchmarks/ram-comparison-bars.png)

- **Built-in 4,805-Domain Ad & Tracker Blocker:** Drops ad/tracker scripts before they load — cutting RAM, killing extra ad-iframe processes, and stripping junk noise from your agent's DOM/accessibility snapshots.
- **Memory-Tuned Chromium Runtime:** Applies V8 `--optimize-for-size`, disables BFCache / SpareRenderer / Prerender2 / MediaRouter / background sync, and caps renderer process sprawl (`--renderer-process-limit=6`).
- **Automatic Tab Hibernation & Budget Enforcement:** Freezes idle tabs after 30 s, automatically unloads/reaps stale agent tabs when total process-tree RAM passes `--memory-budget-mb`, and never leaks zombie tabs.
- **Playwright & CDP Verified:** **18/18** CDP probe checks, **2,544** Playwright page tests passing, with an isolated UI so agents cannot accidentally script browser chrome. *(Windows also includes an experimental pure-Rust `--engine feather --headless` sandboxed worker using **14.9 MB / 1 tab** and **58.9 MB / 10 tabs**.)*

---

## Docs, Contributing & Building from Source

- **[Official MCP Server](mcp/README.md)** — 21 stdio MCP tools for Claude Code, Antigravity, Cursor, and AI agents using Feather's pure-Rust engine
- **[Agent & Usage Guide](docs/USER_GUIDE.md)** — CLI flags, Playwright/MCP setup, HTTP control API, and installing on Windows/Linux/macOS
- **[Benchmarks & Video](docs/BENCHMARKS.md)** — Live 10-site charts, still frames, and raw CSV/JSON telemetry
- **[Architecture](docs/ARCHITECTURE.md)** — How Feather works on Windows, Linux, and macOS
- **[Developer Guide](docs/DEVELOPER.md)** — Build from source (`cargo build --release` on Linux/macOS; `.\tools\pack-release.ps1 -Build` on Windows)
- **[Contributing Guide](CONTRIBUTING.md)** — Chromium-style small CLs, atomic commits, code review, sandbox security invariants, and testing standards
- **[Security Policy](SECURITY.md)** & **[Code of Conduct](CODE_OF_CONDUCT.md)** — Private vulnerability reporting and community standards

MIT License — see [`LICENSE`](LICENSE) and [`THIRD_PARTY_NOTICES.md`](THIRD_PARTY_NOTICES.md).
