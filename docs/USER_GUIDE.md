# Feather Browser — AI Agent & CLI User Guide

Feather is a **low-RAM browser runtime built for AI agents** — giving Playwright, Puppeteer, Browser-Use, Claude Code, Antigravity, and custom MCP agents a fast, memory-capped browser over Chrome DevTools Protocol (CDP) and stdio MCP across **Linux, macOS, and Windows**.

Feather runs in two modes on every platform:
- **Pure-Rust Headless Engine (`--engine feather --headless` + 37-tool `mcp/`):** Feather's own 28-crate clean-room Rust engine running natively on **Windows, Linux, and macOS** at ~15 MB/tab with zero Chromium or WebView2.
- **Compatibility Host (`feather` default mode — Linux, macOS, Windows):** Wraps system Chromium or WebView2 with memory tuning, a 4,805-domain blocker, idle tab reaping, and an HTTP fleet control API for full Chromium site compatibility at 2x–20x less RAM.

---

## 1. Install

### Linux (x64) — Servers, CI & Docker
Download the native binary archive (ships both `--engine feather --headless` and the Chromium Compatibility Host):

```bash
curl -fsSL https://github.com/ShikeChen01/feather-browser/releases/latest/download/feather-linux-x64.tar.gz | tar -xz
./feather-linux-x64/feather --version
```

For `--engine feather --headless` on minimal Linux images, ensure standard runtime shared libraries are installed (`libicu`, `libcurl4`, `libcairo2`, `libfreetype6`, `libfontconfig1`, `libharfbuzz0b`, `libjpeg-turbo8`, `libwebp7`, `fonts-dejavu-core` — see [`docs/LINUX_PORT.md`](LINUX_PORT.md)).

**Docker / Container tip:** Inside unprivileged Linux containers where Chromium's user-namespace sandbox is unavailable, pass `--no-sandbox` when running Compatibility Host mode, or run `--engine feather --headless` directly with zero Chromium dependency:

```bash
# Pure-Rust headless engine (~15 MB / tab, zero Chromium)
./feather-linux-x64/feather \
  --engine feather \
  --headless \
  --remote-debugging-port 9222

# Compatibility Host (system Chromium + 4,805-domain blocker + fleet control API)
./feather-linux-x64/feather \
  --headless \
  --no-sandbox \
  --remote-debugging-port 9222 \
  --control-port 9333 \
  --memory-budget-mb 800
```

### macOS (Apple Silicon / Intel)
All required OS libraries (`CommonCrypto`, `libicucore`, `libcurl`, CoreGraphics, CoreText, ImageIO, Seatbelt) ship built into macOS:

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
# Linux & macOS — Pure-Rust headless engine (~15 MB/tab, zero Chromium)
feather --engine feather --headless --remote-debugging-port 9222

# Linux & macOS — Compatibility Host (system Chromium)
feather --headless --remote-debugging-port 9222 --memory-budget-mb 800

# Windows — Pure-Rust sandboxed headless engine (~15 MB/tab)
feather.exe --engine feather --headless --remote-debugging-port 9222

# Windows — Compatibility Host (tuned WebView2)
feather.exe --remote-debugging-port 9222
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

### Chromium CDP Capabilities (`--engine feather --headless`)

Feather's built-in CDP server supports:
- **Runtime & Evaluation:** `Runtime.enable`, `Runtime.consoleAPICalled`, `Runtime.exceptionThrown`, `Runtime.evaluate` (`awaitPromise`, `returnByValue`), RemoteObject registry (`Runtime.callFunctionOn`, `Runtime.getProperties`, `Runtime.releaseObject`).
- **Page & Export:** `Page.navigate`, `Page.reload`, `Page.setDocumentContent`, `Page.captureScreenshot` (PNG/JPEG), zero-dependency `Page.printToPDF` (PDF 1.4), `Page.handleJavaScriptDialog` + dialog events, navigation history, `Page.addScriptToEvaluateOnNewDocument`.
- **Network & Interception:** `Network.enable`, request/response lifecycle events, `Network.getResponseBody`, `Network.setCookie` / `setCookies` / `getCookies` / `deleteCookies`, `Network.setCacheDisabled`, `Network.clearBrowserCache`, `Network.setExtraHTTPHeaders`, `Network.setUserAgentOverride`, plus `Fetch.enable` / `disable` / `requestPaused` / `continueRequest` / `fulfillRequest` / `failRequest`.
- **Emulation:** `Emulation.setDeviceMetricsOverride`, `Emulation.setUserAgentOverride`, `Emulation.setEmulatedMedia` (e.g., `prefers-color-scheme: dark`, `print`, `prefers-reduced-motion`), `Emulation.setScriptExecutionDisabled`, `Emulation.setTimezoneOverride`, `Emulation.setLocaleOverride`, `Emulation.setGeolocationOverride`.
- **DOM, Accessibility & Input:** `DOM.getDocument`, `DOM.querySelector`/`All`, `DOM.describeNode`, `DOM.focus`, `DOM.resolveNode`, `DOM.requestNode`, broker-validated `DOM.setFileInputFiles`, `Accessibility.getFullAXTree`, `Input.dispatchMouseEvent` / `dispatchKeyEvent` / `insertText`.

---

## 3. Official 37-Tool MCP Server (`mcp/`)

Feather ships an official cross-platform stdio [Model Context Protocol (MCP)](https://modelcontextprotocol.io) server in [`mcp/`](../mcp/) (Node.js 22+) that drives Feather's pure-Rust headless engine (`--engine feather --headless`) on **Windows, Linux, and macOS** with **37 structured browsing & debugging tools** — covering navigation, text-outline snapshots, clicking, hovering, dragging, typing, batch form fill, file upload, viewport resize, JS dialogs, console/exception logs, network inspection + response bodies, cookie CRUD, request interception/mocking, media/locale/timezone/geolocation/UA emulation, `setDocumentContent`, PDF export (`printToPDF`), PNG screenshots, and multi-tab management.

```bash
cd mcp
npm install
npm run build

# Register with Claude Code
claude mcp add --scope user feather -- node <path-to-feather-browser>/mcp/dist/index.js

# Register with Antigravity CLI
agy mcp add feather node <path-to-feather-browser>/mcp/dist/index.js
```

Each MCP server lazily spawns a private headless Feather process with an isolated temporary profile (or a persistent profile via `FEATHER_MCP_PROFILE_DIR`) and shuts it down cleanly on disconnect. Teams migrating from `@playwright/mcp` can pass `--compat playwright` (or `FEATHER_MCP_COMPAT=playwright`) to keep existing `browser_*` tool contracts unchanged. See [`docs/MCP.md`](MCP.md) for the `@playwright/mcp` / `chrome-devtools-mcp` comparison, migration guide, architecture diagram, full 37-tool parameter reference, and production agent recipes, or [`mcp/README.md`](../mcp/README.md) for package layout and verification via `npm run smoke` (44 automated end-to-end checks).

---

## 4. CLI Flags & Loopback Fleet Control API

| Flag | Default | Purpose |
| --- | --- | --- |
| `--engine <feather\|chromium\|webview2>` | `chromium` (Unix) / `webview2` (Win) | Select the pure-Rust headless engine (`feather`) or Compatibility Host (`chromium` on Linux/macOS, `webview2` on Windows). |
| `--remote-debugging-port <PORT>` | `9222` (Unix) / `0` (Win) | Expose CDP on `127.0.0.1:<PORT>` (`0` picks an ephemeral port). |
| `--remote-allow-origins <LIST>` | loopback only | Comma-separated allowed WebSocket `Origin` values (e.g. `*` or `http://localhost:3000`). |
| `--headless` | off | Run headless for Linux servers, Docker containers, CI, and background agent swarms. |
| `--worker-exe <PATH>` | auto | Override the `feather-viewer` content worker path (or set `FEATHER_VIEWER_EXE`). |
| `--no-sandbox` | off | Pass `--no-sandbox` in restricted Linux/macOS containers where OS sandbox or user-namespace policies are unavailable. |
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
