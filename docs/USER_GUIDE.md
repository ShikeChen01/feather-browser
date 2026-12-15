# Feather Browser — AI Agent & CLI Guide

Feather is built for **AI Agent browser automations** — giving Playwright, Puppeteer, Browser-Use, OpenClaw, and MCP browser tools a drop-in Chrome DevTools Protocol (CDP) runtime that uses a fraction of Chrome's RAM on **Windows, Linux, and macOS**.

---

## 1. Install

### Windows 10/11 (x64)
- **[Download `FeatherSetup.exe` (5.8 MB)](https://github.com/ShikeChen01/feather-browser/releases/latest/download/FeatherSetup.exe)** (per-user install, no admin needed) or **[`Feather-win64.zip`](https://github.com/ShikeChen01/feather-browser/releases/latest/download/Feather-win64.zip)**.
- Silent/CI install: `FeatherSetup.exe --silent` · uninstall: `FeatherSetup.exe --uninstall --silent`.

### Linux (x64) & macOS (Apple Silicon / Intel)
Download the native binary archive and make sure Chromium or Chrome (or Playwright's bundled Chromium) is installed on the host:
```bash
# Linux x64
curl -fsSL https://github.com/ShikeChen01/feather-browser/releases/latest/download/feather-linux-x64.tar.gz | tar -xz
./feather-linux-x64/feather --version

# macOS Apple Silicon (use feather-macos-x64.tar.gz on Intel Macs)
curl -fsSL https://github.com/ShikeChen01/feather-browser/releases/latest/download/feather-macos-arm64.tar.gz | tar -xz
./feather-macos-arm64/feather --version
```

---

## 2. Connecting AI Agents (Playwright / Puppeteer / Browser-Use)

Launch Feather with `--remote-debugging-port`:
```bash
# Linux & macOS (headless server/swarm mode)
feather --headless --remote-debugging-port 9222 --memory-budget-mb 800

# Windows (full Chromium compatibility via tuned WebView2)
feather.exe --remote-debugging-port 9222

# Windows (experimental pure-Rust zero-WebView2 headless engine, ~15 MB/tab)
feather.exe --engine feather --headless --remote-debugging-port 9222
```

Connect from your agent code:
```python
# Python Playwright / Browser-Use
from playwright.sync_api import sync_playwright

with sync_playwright() as p:
    browser = p.chromium.connect_over_cdp("http://127.0.0.1:9222")
    page = browser.new_page()
    page.goto("https://example.com")
```

```javascript
// Node.js Playwright / Puppeteer
import { chromium } from 'playwright';
const browser = await chromium.connectOverCDP('http://127.0.0.1:9222');
```

---

## 3. Official MCP Server (`mcp/`)

Feather includes an official stdio [Model Context Protocol (MCP)](https://modelcontextprotocol.io) server under [`mcp/`](../mcp/) that drives Feather's pure-Rust headless engine (`--engine feather`, Windows + Node.js 22+) with 21 browsing tools:

```bash
cd mcp
npm install
npm run build

# Register with Claude Code
claude mcp add --scope user feather -- node <path-to-feather-browser>/mcp/dist/index.js

# Register with Antigravity CLI
agy mcp add feather node <path-to-feather-browser>/mcp/dist/index.js
```

Each MCP server starts a private headless Feather process lazily on the first tool call with an isolated temporary profile (or a persistent profile via `FEATHER_MCP_PROFILE_DIR`) and shuts it down cleanly on disconnect. See [`mcp/README.md`](../mcp/README.md) for the full tool catalog, configuration variables, and troubleshooting.

---

## 4. CLI Flags & Loopback Control API

| Flag | Default | Purpose |
| --- | --- | --- |
| `--remote-debugging-port <PORT>` | `9222` (Unix) / `0` (Win) | Expose CDP on `127.0.0.1:<PORT>` (`0` picks an ephemeral port). |
| `--headless` | off | Run headless for Docker, Linux servers, CI, and background agent swarms. |
| `--control-port <PORT>` | off | Enable loopback HTTP JSON fleet control API (`127.0.0.1:<PORT>`). |
| `--memory-budget-mb <MB>` | `1200` | Automatically unload/reap oldest idle background tabs above budget. |
| `--discard-after-secs <SECS>` | `600` | Automatically unload/reap idle background tabs after `<SECS>`. |
| `--renderer-limit <N>` | `6` | Cap Chromium renderer process sprawl (Linux/macOS). |
| `--browser-bin <PATH>` | auto | Override Chromium/Chrome binary path (or set `FEATHER_BROWSER_BIN`). |
| `--data-dir <PATH>` | isolated | Profile directory (or set `FEATHER_DATA_DIR`). |
| `--no-blocker` | blocker on | Disable Feather's built-in 4,805-domain ad/tracker blocker. |
| `--close-after-ms <MS>` | off | Exit cleanly after `<MS>` ms (handy for bounded jobs & CI smoke checks). |

### Loopback HTTP Control Endpoints (`--control-port`)
- `GET /state` — active tab list, target IDs, process count, and live tree RAM (MB)
- `GET /memory` — live private RAM across the entire process tree
- `GET /open?url=<encoded>` — open a new tab
- `GET /select?index=<N>` / `GET /close?index=<N>` — activate or close a tab
- `GET /unload_others` — immediately unload/close all background tabs to reclaim RAM
- `GET /quit` — shut down cleanly and release all child processes
