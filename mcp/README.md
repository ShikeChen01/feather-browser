# Feather MCP Server (`feather-mcp-server` v1.5.1)

Stdio [Model Context Protocol (MCP)](https://modelcontextprotocol.io) server for [Feather Browser `v1.5.1`](https://github.com/ShikeChen01/feather-browser) (`feather` / `feather.exe --headless`). Built primarily for Linux servers, containers, and workstations (`#![forbid(unsafe_code)]` Rust host wrapping system Chromium, with `FEATHER_NO_SANDBOX=1` container support), Feather also supports macOS (system Chromium) and Windows (`1.1 MiB` Rust + Win32 host wrapping OS-provided WebView2) — keeping full Chromium web, WebGL, and WebAssembly compatibility while enforcing memory limits, renderer process caps, a `4,570`-domain tracker blocker, and idle-tab suspension on Windows.

- **Native mode (`--compat feather`, default):** **46** native `feather_*` tools (**49/49** `npm run smoke` checks)
- **Playwright schema mode (`--compat playwright`):** **57** `@playwright/mcp` `browser_*` tools (**17/17** `npm run smoke:compat` checks)
- **Chrome DevTools schema mode (`--compat devtools`):** **32** `chrome-devtools-mcp` tools (**9/9** `npm run smoke:devtools` checks)
- **Combined modes:** `--compat both` (**103** tools: `feather` + `playwright`) and `--compat all` (**135** tools: `feather` + `playwright` + `devtools`)

> **Full Guide:** See [`docs/MCP.md`](../docs/MCP.md) for the comparison with `@playwright/mcp` and `chrome-devtools-mcp`, `--compat` configuration examples, architecture diagram, parameter reference for all 46 native tools, and example workflows.

## Requirements & Supported Platforms

- **Node.js 22** or later.
- **Linux, macOS, and Windows:** Native **Feather Browser `v1.5.1`** (`feather` / `feather.exe`) installed from [GitHub Releases](https://github.com/ShikeChen01/feather-browser/releases/latest) or built locally from this repository (pairs with system Chromium/Chrome on Linux and macOS, or system WebView2 on Windows).

Executable lookup order:
1. `FEATHER_BIN` environment variable (if set).
2. Repository-local build (`../target/release/feather[.exe]`, then `../target/debug/feather[.exe]`) when run inside a `feather-browser` checkout.
3. Platform install paths:
   - **Linux:** `/usr/local/bin`, `/usr/bin`, `~/.local/bin`, `~/.cargo/bin`
   - **macOS:** `/Applications/Feather.app/Contents/MacOS/feather`, `/opt/homebrew/bin`, `/usr/local/bin`, `~/.local/bin`
   - **Windows:** `%LOCALAPPDATA%\Programs\Feather`, `%ProgramFiles%\Feather`, `%ProgramFiles(x86)%\Feather`
4. `PATH`.

On Linux and macOS, put the unpacked program where the server looks for it (on macOS the folder is `feather-macos-arm64` or `feather-macos-x64`), or set `FEATHER_BIN` to its full path (the Windows installer needs no extra step):

```sh
mkdir -p ~/.local/bin && cp feather-linux-x64/feather ~/.local/bin/
```

## Install & Register

From the `mcp/` directory of this repository:

```sh
cd mcp
npm install
npm run build
```

Register the built server with your MCP client (replace `<path-to-feather-browser>` with your local checkout path):

```sh
# Claude Code — Native 46 feather_* tools (default)
claude mcp add --scope user feather -- node <path-to-feather-browser>/mcp/dist/index.js

# Claude Code — @playwright/mcp schema (57 browser_* tools)
claude mcp add --scope user playwright -- node <path-to-feather-browser>/mcp/dist/index.js --compat playwright

# Claude Code — chrome-devtools-mcp schema (32 tools)
claude mcp add --scope user chrome-devtools -- node <path-to-feather-browser>/mcp/dist/index.js --compat devtools

# Antigravity CLI
agy mcp add feather node <path-to-feather-browser>/mcp/dist/index.js
```

For Cursor, Windsurf, Claude Desktop, or any other stdio MCP client:

```json
{
  "mcpServers": {
    "feather": {
      "command": "node",
      "args": ["<path-to-feather-browser>/mcp/dist/index.js"]
    }
  }
}
```

To unregister:

```sh
claude mcp remove --scope user feather
agy mcp remove feather
```

## Tools (46 Native · 57 Playwright · 32 DevTools)

### Navigation, Content & Export (10)
| Tool | What it does |
| --- | --- |
| `feather_navigate` | Open a URL (optionally in a new tab) and return the page outline |
| `feather_set_content` | Load raw HTML markup directly into a tab and return the page outline |
| `feather_snapshot` | Read the page outline (including same-origin `<iframe>` contents): paged by line, searchable with `contains`, scoped with `selector`, or as a list of controls |
| `feather_screenshot` | Capture a PNG of the viewport or full page (up to 6000 px), inline or saved to disk |
| `feather_pdf` | Render the page under `@media print` and save a PDF file (landscape, background, scale, paper size, margins, page ranges) |
| `feather_go_back`, `feather_go_forward`, `feather_reload` | Standard CDP browser history traversal and reload |
| `feather_wait_for` | Wait for text to appear/disappear or for a CSS selector to match (including inside same-origin iframes) |
| `feather_evaluate` | Run JavaScript in the page (promises are awaited; elements return usable refs) |

### Interaction, Forms, Coordinate Mouse & Assertions (13)
| Tool | What it does |
| --- | --- |
| `feather_click` | Click or double-click an element by ref, visible label, or CSS selector (including inside same-origin iframes) |
| `feather_hover` | Move the pointer over an element to reveal menus, tooltips, or `:hover` styles |
| `feather_drag` | Drag a source element onto a drop target (real pointer dragging + HTML5 `DataTransfer` drag-and-drop events) |
| `feather_mouse` | Coordinate-based pointer control via CDP (`move`, `click`, `down`, `up`, `drag`, `wheel`) at exact `(x, y)` viewport pixels |
| `feather_type` | Enter text into a field (`submit: true` presses Enter afterwards; passwords masked) |
| `feather_select_option` | Choose an option in a `<select>` control by text, value, or index |
| `feather_fill_form` | Batch-fill multiple controls (textboxes, selects, checkboxes/radios, file inputs) in one call, with optional submit |
| `feather_upload_file` | Attach one or more local files to an `<input type="file">` via CDP `DOM.setFileInputFiles` |
| `feather_press_key` | Press a key or modifier combination (e.g. `Enter`, `Escape`, `Control+A`, `Shift+Tab`) |
| `feather_scroll` | Scroll by screens, to top/bottom, or to an element |
| `feather_resize` | Resize the tab viewport (`width`, `height`, `device_scale_factor`) or `reset: true` back to `1280x840` |
| `feather_handle_dialog` | Configure accept/dismiss/prompt answers for `alert()` / `confirm()` / `prompt()` and read/clear recorded dialog history |
| `feather_verify` | Run deterministic assertions (`element_visible`, `text_visible`, `list_visible`, `value`) or generate stable CSS + Playwright locators (`generate_locator`) |

### Debugging, Network Mocking, Emulation & Profiling (12)
| Tool | What it does |
| --- | --- |
| `feather_console_messages` | List `console.log`/`info`/`warn`/`error`/`debug` messages and uncaught JS errors captured via CDP (filter by `level` or `contains`, or `clear: true`) |
| `feather_get_console_message` | Retrieve a full, untruncated console message or uncaught exception and stack trace by numeric ID |
| `feather_network_requests` | List HTTP/HTTPS document, API, and subresource requests captured via CDP (filter by `url_contains`, status range, or `failed_only: true`) |
| `feather_get_network_request` | Inspect full request/response headers, timing, byte counts, and response body preview (up to 64 KB) for a captured request ID |
| `feather_set_headers` | Set custom extra HTTP headers per tab (e.g. `Authorization`, `X-API-Key`, `Accept-Language`), or pass `{}` to clear |
| `feather_mock_network` | Intercept matching outgoing requests via `Fetch.*` to fulfill with synthetic responses, abort, or continue with modified headers (`clear: true` to disable) |
| `feather_emulate` | Configure media (`screen`/`print`), `prefers-color-scheme`, `prefers-reduced-motion`, UA/Accept-Language/platform, timezone, locale, geolocation, JS/cache toggles, `network_conditions` (`online`/`offline`/`slow-3g`/`fast-3g`/`4g`), and `cpu_throttling_rate` (`1..20x`) |
| `feather_get_styles` | Inspect computed CSS styles (`window.getComputedStyle`) and bounding box dimensions for any element |
| `feather_trace_start`, `feather_trace_stop` | Record and stop Chrome DevTools performance traces via CDP `Tracing.start`/`end` with optional trace JSON export and long-task summary |
| `feather_performance_insights` | Analyze Core Web Vitals (FP, FCP, LCP, CLS), Navigation & Resource timings, DOM node count, and V8 JS heap usage |
| `feather_heap_snapshot` | Capture a V8 `.heapsnapshot` file via CDP `HeapProfiler.takeHeapSnapshot` with node/edge counts and heap size |

### Tabs, Cookies, Web Storage & Browser Lifecycle (11)
| Tool | What it does |
| --- | --- |
| `feather_list_tabs`, `feather_new_tab`, `feather_select_tab`, `feather_close_tab` | Multi-tab management (up to 64 tabs; pass `tab_id` to act on background tabs without switching) |
| `feather_get_cookies`, `feather_set_cookie`, `feather_delete_cookies`, `feather_clear_cookies` | Full cookie CRUD: inspect (values omitted unless `include_values: true`), set individual cookies, delete by name/domain/url/path, or clear all |
| `feather_storage` | `localStorage`/`sessionStorage` CRUD (`list`/`get`/`set`/`delete`/`clear`) plus Playwright `storageState` JSON export/import (`storage="state"`) |
| `feather_status` | Report running state, process memory, open tabs, and CDP endpoint |
| `feather_stop` | Shut Feather down cleanly; it restarts automatically on the next call |

### Compatibility Modes (`--compat`)
- **`--compat playwright` (57 `browser_*` tools):** Exposes the `@playwright/mcp` `browser_*` tool schema covering navigation, snapshots, DOM/form interaction, coordinate mouse `xy`, cookies, `localStorage`/`sessionStorage`, `storageState`, network routing/offline, verify/locator assertions, tracing, PDF, and media emulation.
- **`--compat devtools` (32 tools):** Exposes the `chrome-devtools-mcp` tool schema (`click`, `click_at`, `hover`, `drag`, `fill`, `fill_form`, `type_text`, `press_key`, `upload_file`, `handle_dialog`, `list_pages`, `select_page`, `new_page`, `close_page`, `navigate_page`, `wait_for`, `emulate`, `resize_page`, `take_snapshot`, `take_screenshot`, `evaluate_script`, `list_console_messages`, `get_console_message`, `list_network_requests`, `get_network_request`, `get_css_styles`, `mock_network`, `remove_network_mock`, `performance_start_trace`, `performance_stop_trace`, `performance_analyze_insight`, `take_heapsnapshot`).
- **`--compat both` (103 tools)** exposes `feather` + `playwright`; **`--compat all` (135 tools)** exposes `feather` + `playwright` + `devtools`.

## Runtime Isolation & Lifecycle

- **One private headless Feather per MCP server process.** Started lazily on the first browsing call and shut down cleanly when the client disconnects. Never attaches to or shares state with an interactive Feather browser window.
- **Temporary profile by default.** Cookies and storage live under a per-session folder inside the platform data root and are deleted on exit:
  - **Linux:** `$XDG_DATA_HOME/feather-mcp/sessions/<id>` (or `~/.local/share/feather-mcp/sessions/<id>`)
  - **macOS:** `~/Library/Application Support/FeatherMCP/sessions/<id>`
  - **Windows:** `%LOCALAPPDATA%\FeatherMCP\sessions\<id>`
  Set `FEATHER_MCP_PROFILE_DIR` to persist a profile across runs (use one server process per profile directory).
- **Orphan cleanup.** If the server process terminates abruptly, Feather and its child processes exit with it; any leftover session directory or orphaned headless process identified by its recorded DevTools endpoint is cleaned up on the next startup.

## Configuration

All environment variables and CLI flags are optional:

| Variable / Flag | Default | Meaning |
| --- | --- | --- |
| `FEATHER_BIN` | auto-detected | Full path to `feather` or `feather.exe` |
| `FEATHER_MCP_PROFILE_DIR` | unset (temporary) | Persistent profile directory across runs |
| `FEATHER_MCP_DATA_ROOT` | platform data root | Root folder for temporary profiles and run records |
| `FEATHER_NO_SANDBOX` / `--no-sandbox` | unset | Set to `1` / `true` (or pass `--no-sandbox`) on Linux/macOS to pass `--no-sandbox` in restricted containers |
| `FEATHER_MCP_COMPAT` / `--compat` | `feather` | Tool surface mode: `feather` (46), `playwright` (57), `devtools` (32), `both` (103), or `all` (135) |
| `FEATHER_MCP_NAV_TIMEOUT_MS` | `45000` | Maximum duration for a page load (ms) |
| `FEATHER_MCP_COMMAND_TIMEOUT_MS` | `20000` | Maximum duration for other CDP commands (ms) |
| `FEATHER_MCP_LAUNCH_TIMEOUT_MS` | `45000` | Maximum time to wait for Feather startup (ms) |

With Claude Code, pass environment variables during registration:

```sh
claude mcp add --scope user \
  --env FEATHER_MCP_PROFILE_DIR=/path/to/feather-agent-profile \
  feather -- node <path-to-feather-browser>/mcp/dist/index.js
```

## Development & Testing (75 / 75 Checks)

```sh
cd mcp
npm ci
npm run build           # compile src/ to dist/
npm run smoke           # 49/49 end-to-end checks across all 46 native feather_* tools
npm run smoke:compat    # 17/17 end-to-end checks for --compat playwright (57 tools) & --compat both (103 tools)
npm run smoke:devtools  #  9/9  end-to-end checks for --compat devtools (32 tools) & --compat all (135 tools)
```

### Package Layout

- `src/index.ts` — CLI entry point, stdio transport, compat mode wiring, and signal/exit shutdown.
- `src/tools.ts` — All 46 native MCP tool definitions, Zod schemas, and agent-facing output formatting.
- `src/compat-playwright.ts` — `@playwright/mcp` compatibility layer exposing 57 `browser_*` tools.
- `src/compat-devtools.ts` — `chrome-devtools-mcp` compatibility layer exposing 32 DevTools tools.
- `src/tab.ts` — Per-tab browser operations (navigation, outlines, pointer/mouse/key/drag/upload input, storage, styles, assertions, CDP event tracking, network mocking, emulation, tracing, Web Vitals, heap snapshots, PDF export, screenshots).
- `src/engine.ts` — Cross-platform executable discovery, headless Feather lifecycle, orphan cleanup, `storageState` persistence, and tab registry.
- `src/cdp.ts` — Minimal WebSocket CDP client with request/reply correlation and event dispatch.
- `src/config.ts` — Cross-platform data roots, CLI flag & environment configuration, and limits.
- `page/agent.js` — In-page DOM inspection, iframe traversal, style/locator helpers, and interaction script (plain ES5; no build step).
- `scripts/smoke.ts` — 49-check native end-to-end verification suite.
- `scripts/smoke-compat.ts` — 17-check `@playwright/mcp` compatibility verification suite.
- `scripts/smoke-devtools.ts` — 9-check `chrome-devtools-mcp` compatibility verification suite.
