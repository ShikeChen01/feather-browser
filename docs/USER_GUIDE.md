# Feather Browser `v1.5.2` — CLI & Agent User Guide

Feather Browser `v1.5.2` is a native Rust host built primarily for **Linux** servers, Docker containers, headless agent pools, and Linux workstations — with full support for **macOS** and **Windows**. It wraps system Chromium on Linux and macOS (`#![forbid(unsafe_code)]` Rust host) and the OS-provided WebView2 runtime on Windows (`1.1 MiB` Rust + Win32 host) to keep full Chromium web, WebGL, and WebAssembly compatibility while enforcing memory limits, process caps, tracker blocking, and idle-tab suspension (Windows) or closing (Linux/macOS) over standard Chrome DevTools Protocol (CDP), a loopback HTTP control API, and stdio MCP.

Platform implementation:
- **Linux & macOS:** A `#![forbid(unsafe_code)]` Rust host (`src/unix_host.rs`) wrapping system Chromium/Chrome/Brave/Edge with a **4,570-domain** blocklist via an `O(1)` loopback PAC script + HTTP `403` sink, V8 `--optimize-for-size`, disabled BFCache/Prerender2/SpareRenderer, `--renderer-limit` process capping, a `--memory-budget-mb` watchdog (`/proc/<pid>/smaps_rollup` on Linux, `ps` on macOS) that closes unused tabs, `--no-sandbox` container support, `--headless` CDP, and the loopback HTTP control API.
- **Windows:** A `1.1 MiB` Rust host with a native Win32 toolbar (`native/toolbar_host.cpp`) instead of an HTML/Electron chrome process, wrapping system Microsoft Edge WebView2 with the same **4,570-domain** blocklist as a flat-arena C++ table, V8 `--optimize-for-size`, WebView2 `TrySuspend` (`TrySuspendAsync`) + `EmptyWorkingSet` (`SetProcessWorkingSetSize`), scroll-preserving background tab discarding, `--headless` CDP, and the loopback HTTP control API.
- **Web Platform Compatibility:** 3D WebGL/WebGPU (`60.2 FPS` on HexGL), WebSockets, WebAssembly (WASM), Shadow DOM, modern Forms, iframes, and Service Workers run directly on the underlying Chromium / WebView2 engine.

---

## 1. Install

### Linux (x64) — Servers, CI & Docker
**Install Chrome or Chromium first.** Feather does not include a browser engine. It finds an installed Chromium, Chrome, Brave, Edge or Playwright Chromium (or set `--browser-bin`). Then download Feather:

```bash
curl -fsSL https://github.com/ShikeChen01/feather-browser/releases/latest/download/feather-linux-x64.tar.gz | tar -xz
./feather-linux-x64/feather --version
```

**Docker / Container usage:** Inside unprivileged Linux containers where Chromium's user-namespace sandbox is unavailable, pass `--no-sandbox`:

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
- **[Download `FeatherSetup.exe`](https://github.com/ShikeChen01/feather-browser/releases/latest/download/FeatherSetup.exe)** (per-user install, no admin rights required) or **[`Feather-win64.zip`](https://github.com/ShikeChen01/feather-browser/releases/latest/download/Feather-win64.zip)**.
- Ships the `1.1 MiB` `feather.exe` Rust + Win32 host wrapping the OS-provided Microsoft Edge WebView2 runtime (pre-installed on Windows 10/11).
- Silent/CI install: `FeatherSetup.exe --silent` · uninstall: `FeatherSetup.exe --uninstall --silent`.

---

## 2. Connecting AI Agents (Playwright / Puppeteer / Browser-Use)

Launch Feather `v1.5.2` with `--headless --remote-debugging-port`:

```bash
# Linux & macOS
feather --headless --remote-debugging-port 9222 --memory-budget-mb 800

# Windows
feather.exe --headless --remote-debugging-port 9222
```

Connect from your agent framework over standard CDP:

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

Because Feather exposes standard Chromium CDP directly, agents have full access to `Runtime.*`, `Page.*` (including `printToPDF` and `captureScreenshot`), `Network.*` (cookies, headers, response bodies), `Fetch.*` request interception, `Emulation.*` (dark mode, reduced motion, UA, timezone, locale, geolocation), `DOM.*` (including `setFileInputFiles`), `Accessibility.*`, and `Input.*`.

---

## 3. MCP Server (`mcp/` — `v1.5.2`)

Feather includes a cross-platform stdio [Model Context Protocol (MCP)](https://modelcontextprotocol.io) server in [`mcp/`](../mcp/) (Node.js 22+) that drives headless Feather Browser `v1.5.2` (`feather` / `feather.exe --headless`) on **Linux, macOS, and Windows** over loopback CDP, verified by **75/75** automated end-to-end checks:
- **46 native `feather_*` tools** (`--compat feather`, default — **49/49** checks via `npm run smoke`): compact `[Label](eN)` text outlines, same-origin iframes, clicking, hovering, dragging, coordinate mouse (`xy`/wheel), typing, batch form fill, file upload, viewport resize, JS dialogs, deterministic assertions and locator generation, untruncated console logs, network inspection + `64 KB` response body previews, cookie CRUD, `localStorage`/`sessionStorage` + Playwright `storageState`, computed CSS styles, live `Fetch.*` mocking, `Emulation.*` overrides (including network profiles and `1–20x` CPU throttling), CDP performance tracing, Core Web Vitals insights, V8 heap snapshots, `set_content`, `@media print` PDF export, PNG screenshots, and multi-tab `tab_id` targeting.
- **`@playwright/mcp` compatibility schema** (`--compat playwright` or `FEATHER_MCP_COMPAT=playwright` — **57 `browser_*` tools**, **17/17** checks via `npm run smoke:compat`).
- **`chrome-devtools-mcp` compatibility schema** (`--compat devtools` or `FEATHER_MCP_COMPAT=devtools` — **32 tools**, **9/9** checks via `npm run smoke:devtools`).
- **Combined modes:** `--compat both` (**103 tools**: `feather` + `playwright`) and `--compat all` (**135 tools**: `feather` + `playwright` + `devtools`).

On Linux and macOS, put the unpacked program where the server looks for it (on macOS the folder is `feather-macos-arm64` or `feather-macos-x64`), or set `FEATHER_BIN` to its full path (the Windows installer needs no extra step):

```bash
mkdir -p ~/.local/bin && cp feather-linux-x64/feather ~/.local/bin/
```

Then register the server, which `npx` downloads from npm (to run it from a checkout instead, see [`docs/MCP.md`](MCP.md#end-to-end-verification-75--75-automated-checks)):

```bash
# Register with Claude Code (46 native feather_* tools)
claude mcp add --scope user feather -- npx -y feather-mcp-server

# Or @playwright/mcp compatibility schema (57 browser_* tools)
claude mcp add --scope user playwright -- npx -y feather-mcp-server --compat playwright

# Or chrome-devtools-mcp compatibility schema (32 tools)
claude mcp add --scope user chrome-devtools -- npx -y feather-mcp-server --compat devtools

# Register with Antigravity CLI
agy mcp add feather npx -y feather-mcp-server
```

Each MCP server lazily spawns a private headless Feather process with an isolated temporary profile (or a persistent profile via `FEATHER_MCP_PROFILE_DIR`) and shuts it down on disconnect. See [`docs/MCP.md`](MCP.md) for the comparison with `@playwright/mcp` and `chrome-devtools-mcp`, `--compat` configuration examples, architecture diagram, complete 46-tool reference, and example workflows, or [`mcp/README.md`](../mcp/README.md) for package layout and smoke test commands.

---

## 4. CLI Flags & Loopback HTTP Control API

| Flag | Default | Platforms | Purpose |
| --- | --- | --- | --- |
| `--headless` | off | Linux, macOS, Win | Run headless for servers, Docker containers, CI, and automated sessions. |
| `--remote-debugging-port <PORT>` | `9222` (Unix) / off (Win) | Linux, macOS, Win | Expose CDP on `127.0.0.1:<PORT>` (`0` selects an ephemeral port). |
| `--remote-allow-origins <LIST>` | loopback only | Linux, macOS, Win | Comma-separated allowed WebSocket `Origin` values (e.g. `*` or `http://localhost:3000`). |
| `--control-port <PORT>` | off | Linux, macOS, Win | Enable loopback HTTP JSON control API (`127.0.0.1:<PORT>`). |
| `--data-dir` / `--user-data-dir <PATH>` | isolated | Linux, macOS, Win | Profile directory (or set `FEATHER_DATA_DIR`). |
| `--no-blocker` | blocker on | Linux, macOS, Win | Disable Feather's built-in 4,570-domain ad/tracker blocker. |
| `--close-after-ms <MS>` | off | Linux, macOS, Win | Exit cleanly after `<MS>` ms (useful for bounded jobs and CI smoke checks). |
| `--memory-budget-mb <MB>` | `1200` | Linux, macOS | Above this, close background tabs unused for at least 30 s, longest idle first. |
| `--discard-after-secs <SECS>` | `600` | Linux, macOS | Close background tabs that have been unused for `<SECS>`. |
| `--renderer-limit <N>` | `6` | Linux, macOS | Cap Chromium renderer process count. |
| `--browser-bin <PATH>` | auto | Linux, macOS | Override Chromium/Chrome binary path (or set `FEATHER_BROWSER_BIN`). |
| `--extra-blocklist <PATH>` | none | Linux, macOS | Load an additional domain blocklist file alongside the built-in 4,570 domains. |
| `--no-sandbox` | off | Linux, macOS | Pass `--no-sandbox` inside restricted Linux/macOS containers. |
| `--native-ui` / `--webview-ui` | `--native-ui` | Windows | Choose Feather's native Win32 toolbar (default) or the optional HTML toolbar. |

### Loopback HTTP Control Endpoints (`--control-port`)
All control endpoints bind strictly to `127.0.0.1`:
- `GET /state` — active tab list, target IDs, process count, and live tree RAM (MB)
- `GET /memory` — live private RAM across the entire process tree
- `POST /open?url=<encoded>` — open a new tab
- `POST /select?index=<N>` / `POST /close?index=<N>` — activate or close a tab
- `POST /unload_others` — release background tab memory. **On Linux and macOS this closes every tab except the most recently used one**, including tabs a client is driving. On Windows, background tabs are unloaded and reload when selected.
- `POST /quit` — shut down cleanly and release all child processes

```bash
curl http://127.0.0.1:9333/state
curl -X POST 'http://127.0.0.1:9333/open?url=https%3A%2F%2Fexample.com'
```

Routes that change something require `POST`. Requests made by web pages, or with a `Host` other than `127.0.0.1` or `localhost`, get `403`.

### When Linux and macOS close tabs
`--memory-budget-mb` and `--discard-after-secs` **close** tabs; they cannot be restored. Feather never closes:
- the most recently used tab, or
- a tab with a DevTools client attached. Playwright and Puppeteer attach to every tab in the browser, so while one is connected no tab is closed automatically, and going over budget only prints a warning.

Set both flags to `0` to turn this off.

On Windows, idle tabs are recycled instead of closed. These settings are in `%LOCALAPPDATA%\Feather\config.json`; close Feather before changing them, and use `0` to turn one off:

| Setting | Default | What happens |
| --- | ---: | --- |
| `suspend_after_secs` | `30` | An unused tab freezes and its memory leaves RAM. Typed text, scroll position and page state are kept. |
| `discard_after_secs` | `600` | An unused tab is unloaded. It reloads where you left it, but typed text is lost. |
| `memory_budget_mb` | `1200` | Above this, the tab unused for longest is unloaded. |

Tabs playing sound are left alone. Freezing and unloading also pause while another program is connected to the DevTools port. The README shows [memory use and switching times for each setting](../README.md#windows-10-live-sites).
