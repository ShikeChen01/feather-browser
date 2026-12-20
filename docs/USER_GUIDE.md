# Feather Browser — AI Agent & CLI User Guide

Feather is a **low-RAM browser runtime built for AI agents** — giving Playwright, Puppeteer, Browser-Use, Claude Code, Antigravity, and custom MCP agents a fast, memory-capped browser over Chrome DevTools Protocol (CDP) and stdio MCP.

Feather runs in two modes:
- **Compatibility Host** *(Linux, macOS, Windows — default)*: wraps system Chromium or WebView2 with memory tuning, a 4,805-domain blocker, idle tab reaping, and an HTTP fleet control API for full Chromium site compatibility at 2x–20x less RAM.
- **Pure-Rust Headless Engine** *(`--engine feather` + `mcp/` — Windows today; [Linux & macOS port in progress](LINUX_PORT.md))*: Feather's own 28-crate sandboxed Rust engine at ~15 MB/tab with zero Chromium or WebView2.

---

## 1. Install

### Linux (x64) — Servers, CI & Docker
Download the native binary archive (Compatibility Host mode uses system Chromium, Chrome, or Playwright's bundled Chromium; native `--engine feather` support is tracked in [docs/LINUX_PORT.md](LINUX_PORT.md)):

```bash
curl -fsSL https://github.com/ShikeChen01/feather-browser/releases/latest/download/feather-linux-x64.tar.gz | tar -xz
./feather-linux-x64/feather --version
```

**Docker / Container tip:** Inside unprivileged Linux containers where Chromium's user-namespace sandbox is unavailable, pass `--no-sandbox`:

```bash
./feather-linux-x64/feather \
  --headless \
  --no-sandbox \
  --remote-debugging-port 9222 \
  --control-port 9333 \
  --memory-budget-mb 800
```

### macOS (Apple Silicon / Intel)
```bash
# Apple Silicon (use feather-macos-x64.tar.gz on Intel Macs)
curl -fsSL https://github.com/ShikeChen01/feather-browser/releases/latest/download/feather-macos-arm64.tar.gz | tar -xz
./feather-macos-arm64/feather --version
```

### Windows 10/11 (x64)
- **[Download `FeatherSetup.exe` (5.8 MB)](https://github.com/ShikeChen01/feather-browser/releases/latest/download/FeatherSetup.exe)** (per-user install, no admin needed) or **[`Feather-win64.zip`](https://github.com/ShikeChen01/feather-browser/releases/latest/download/Feather-win64.zip)**.
- Ships **both** the tuned WebView2 Compatibility Host and the pure-Rust `--engine feather` worker (`feather-viewer.exe`).
- Silent/CI install: `FeatherSetup.exe --silent` · uninstall: `FeatherSetup.exe --uninstall --silent`.

---

## 2. Connecting AI Agents (Playwright / Puppeteer / Browser-Use)

Launch Feather with `--remote-debugging-port`:

```bash
# Linux & macOS (headless server/swarm mode — Compatibility Host)
feather --headless --remote-debugging-port 9222 --memory-budget-mb 800

# Windows (Compatibility Host via tuned WebView2)
feather.exe --remote-debugging-port 9222

# Windows (Pure-Rust sandboxed headless engine, zero Chromium/WebView2, ~15 MB/tab)
feather.exe --engine feather --headless --remote-debugging-port 9222
```

Connect from your agent framework over CDP:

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
const page = await browser.newPage();
await page.goto('https://example.com');
```

---

## 3. Official MCP Server (`mcp/`)

Feather ships an official stdio [Model Context Protocol (MCP)](https://modelcontextprotocol.io) server in [`mcp/`](../mcp/) that drives Feather's pure-Rust headless engine (`--engine feather`) with **31 structured browsing & debugging tools** — full Chrome/Playwright MCP parity (`feather_navigate`, `feather_snapshot`, `feather_click`, `feather_hover`, `feather_drag`, `feather_type`, `feather_fill_form`, `feather_upload_file`, `feather_resize`, `feather_handle_dialog`, `feather_console_messages`, `feather_network_requests`, `feather_get_network_request`, `feather_set_headers`, `feather_screenshot`, plus multi-tab and cookie tools).

> **Platform note:** `mcp/` requires Node.js 22+ and currently runs on **Windows** alongside `--engine feather`. Native Linux (Docker) and macOS engine support is in active development — see [`docs/LINUX_PORT.md`](LINUX_PORT.md).

```bash
cd mcp
npm install
npm run build

# Register with Claude Code
claude mcp add --scope user feather -- node <path-to-feather-browser>/mcp/dist/index.js

# Register with Antigravity CLI
agy mcp add feather node <path-to-feather-browser>/mcp/dist/index.js
```

Each MCP server lazily spawns a private headless Feather process with an isolated temporary profile (or a persistent profile via `FEATHER_MCP_PROFILE_DIR`) and shuts it down cleanly on disconnect. See [`mcp/README.md`](../mcp/README.md) for the full tool catalog, environment variables, and troubleshooting.

---

## 4. CLI Flags & Loopback Fleet Control API

| Flag | Default | Purpose |
| --- | --- | --- |
| `--engine <feather\|webview2>` | `webview2` (Win) | Select pure-Rust headless engine (`feather`) or Compatibility Host (`webview2`). *(Linux & macOS native `--engine feather` in progress.)* |
| `--remote-debugging-port <PORT>` | `9222` (Unix) / `0` (Win) | Expose CDP on `127.0.0.1:<PORT>` (`0` picks an ephemeral port). |
| `--headless` | off | Run headless for Linux servers, Docker containers, CI, and background agent swarms. |
| `--no-sandbox` | off | Pass `--no-sandbox` to Chromium on Linux containers where user namespaces are restricted. |
| `--control-port <PORT>` | off | Enable loopback HTTP JSON fleet control API (`127.0.0.1:<PORT>`). |
| `--memory-budget-mb <MB>` | `1200` | Automatically unload/reap oldest idle background tabs above budget. |
| `--discard-after-secs <SECS>` | `600` | Automatically unload/reap idle background tabs after `<SECS>`. |
| `--renderer-limit <N>` | `6` | Cap Chromium renderer process sprawl (Linux/macOS Compatibility Host). |
| `--browser-bin <PATH>` | auto | Override Chromium/Chrome binary path (or set `FEATHER_BROWSER_BIN`). |
| `--data-dir <PATH>` | isolated | Profile directory (or set `FEATHER_DATA_DIR`). |
| `--no-blocker` | blocker on | Disable Feather's built-in 4,805-domain ad/tracker blocker. |
| `--close-after-ms <MS>` | off | Exit cleanly after `<MS>` ms (handy for bounded jobs & CI smoke checks). |

### Loopback HTTP Control Endpoints (`--control-port`)
All control endpoints bind strictly to `127.0.0.1`:
- `GET /state` — active tab list, target IDs, process count, and live tree RAM (MB)
- `GET /memory` — live private RAM across the entire process tree
- `GET /open?url=<encoded>` — open a new tab
- `GET /select?index=<N>` / `GET /close?index=<N>` — activate or close a tab
- `GET /unload_others` — immediately unload/close all background tabs to reclaim RAM
- `GET /quit` — shut down cleanly and release all child processes
