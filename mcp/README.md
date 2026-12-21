# Feather MCP Server (`feather-mcp-server` v1.5.0)

The official [Model Context Protocol (MCP)](https://modelcontextprotocol.io) server for [Feather Browser `v1.5.0`](https://github.com/ShikeChen01/feather-browser). It lets AI agents browse, inspect, mock, emulate, and export web pages using unified **Feather Browser `v1.5.0`** (`feather` / `feather.exe --headless`) — combining a lightweight native Rust host (`1.05 MiB` on Windows), Feather's **4,805-domain ad/tracker blocker**, memory-tuned V8 flags, and full Chromium web platform parity (3D WebGL, WebSockets, WASM, Shadow DOM, modern Forms, iframes, and real web apps and games).

Agents read pages as structured text outlines where every link, button, and form field carries a stable ref (`[Sign in](e4)`), and interact using those refs, visible labels, or CSS selectors. Viewport and full-page PNG screenshots and `@media print` PDF exports are built in. Pass `--compat playwright` (or `FEATHER_MCP_COMPAT=playwright`) for **1-line drop-in migration** from `@playwright/mcp` (21 `browser_*` tools), or `--compat both` for all **58 tools**.

> **Full Guide:** See [`docs/MCP.md`](../docs/MCP.md) for the side-by-side comparison with `@playwright/mcp` and `chrome-devtools-mcp`, one-line `--compat playwright` migration guide, architecture diagram, complete parameter reference for all 37 tools, and 5 copy-pasteable production agent recipes.

## Requirements & Supported Platforms

- **Node.js 22** or later.
- **Windows, Linux, and macOS:** Native **Feather Browser `v1.5.0`** (`feather` / `feather.exe`) installed from [GitHub Releases](https://github.com/ShikeChen01/feather-browser/releases/latest) or built locally from this repository (pairs with system WebView2 on Windows or system Chromium/Chrome on Linux and macOS).

Executable lookup order:
1. `FEATHER_BIN` environment variable (if set).
2. Repository-local build (`../target/release/feather[.exe]`, then `../target/debug/feather[.exe]`) when run inside a `feather-browser` checkout.
3. Platform install paths:
   - **Windows:** `%LOCALAPPDATA%\Programs\Feather`, `%ProgramFiles%\Feather`, `%ProgramFiles(x86)%\Feather`
   - **macOS:** `/Applications/Feather.app/Contents/MacOS/feather`, `/opt/homebrew/bin`, `/usr/local/bin`, `~/.local/bin`
   - **Linux:** `/usr/local/bin`, `/usr/bin`, `~/.local/bin`, `~/.cargo/bin`
4. `PATH`.

## Install & Register

From the `mcp/` directory of this repository:

```sh
cd mcp
npm install
npm run build
```

Register the built server with your MCP client (replace `<path-to-feather-browser>` with your local checkout path):

```sh
# Claude Code (native 37 feather_* tools, user-wide across projects)
claude mcp add --scope user feather -- node <path-to-feather-browser>/mcp/dist/index.js

# Claude Code (1-line drop-in @playwright/mcp compatibility: 21 browser_* tools)
claude mcp add --scope user playwright -- node <path-to-feather-browser>/mcp/dist/index.js --compat playwright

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

## Tools (37 Native + 21 Playwright Compat)

Full Chrome DevTools / Playwright MCP parity built on unified Feather Browser `v1.5.0` and standard CDP:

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

### Interaction, Forms & Viewport (11)
| Tool | What it does |
| --- | --- |
| `feather_click` | Click or double-click an element by ref, visible label, or CSS selector (including inside same-origin iframes) |
| `feather_hover` | Move the pointer over an element to reveal menus, tooltips, or `:hover` styles |
| `feather_drag` | Drag a source element onto a drop target (real pointer dragging + HTML5 `DataTransfer` drag-and-drop events) |
| `feather_type` | Enter text into a field (`submit: true` presses Enter afterwards; passwords masked) |
| `feather_select_option` | Choose an option in a `<select>` control by text, value, or index |
| `feather_fill_form` | Batch-fill multiple controls (textboxes, selects, checkboxes/radios, file inputs) in one call, with optional submit |
| `feather_upload_file` | Attach one or more local files to an `<input type="file">` via CDP `DOM.setFileInputFiles` |
| `feather_press_key` | Press a key or modifier combination (e.g. `Enter`, `Escape`, `Control+A`, `Shift+Tab`) |
| `feather_scroll` | Scroll by screens, to top/bottom, or to an element |
| `feather_resize` | Resize the tab viewport (`width`, `height`, `device_scale_factor`) or `reset: true` back to `1024x768` |
| `feather_handle_dialog` | Configure accept/dismiss/prompt answers for `alert()` / `confirm()` / `prompt()` and read/clear recorded dialog history |

### Debugging, Network Mocking & Emulation (6)
| Tool | What it does |
| --- | --- |
| `feather_console_messages` | Read `console.log`/`info`/`warn`/`error`/`debug` messages and uncaught JS errors captured via CDP for this tab (filter by `level` or `contains`, or `clear: true`) |
| `feather_network_requests` | List HTTP/HTTPS document, API, and subresource requests captured via CDP for this tab (filter by `url_contains`, status range, or `failed_only: true`) |
| `feather_get_network_request` | Inspect full request/response headers, timing, byte counts, and response body preview (up to 64 KB) for a captured request ID |
| `feather_set_headers` | Set custom extra HTTP headers per tab (e.g. `Authorization`, `X-API-Key`, `Accept-Language`), or pass `{}` to clear |
| `feather_mock_network` | Intercept matching outgoing requests via `Fetch.*` to fulfill with synthetic responses, abort, or continue with modified headers (`clear: true` to disable) |
| `feather_emulate` | Configure media type (`screen`/`print`), `prefers-color-scheme`, `prefers-reduced-motion`, User-Agent/Accept-Language/platform, IANA timezone, BCP 47 locale, GPS geolocation, JavaScript execution toggle, and HTTP cache bypass |

### Tabs, Cookies & Browser Lifecycle (10)
| Tool | What it does |
| --- | --- |
| `feather_list_tabs`, `feather_new_tab`, `feather_select_tab`, `feather_close_tab` | Multi-tab management (up to 64 tabs; pass `tab_id` to act on background tabs without switching) |
| `feather_get_cookies`, `feather_set_cookie`, `feather_delete_cookies`, `feather_clear_cookies` | Full cookie CRUD: inspect (values omitted unless `include_values: true`), set individual cookies, delete by name/domain/url/path, or clear all |
| `feather_status` | Report running state, process memory, open tabs, and CDP endpoint |
| `feather_stop` | Shut Feather down cleanly; it restarts automatically on the next call |

### Playwright Drop-In Compatibility (`--compat playwright` / `--compat both`)
Pass `--compat playwright` (or `FEATHER_MCP_COMPAT=playwright`) to expose all **21** `@playwright/mcp` `browser_*` tools (`browser_navigate`, `browser_navigate_back`, `browser_snapshot`, `browser_click`, `browser_hover`, `browser_drag`, `browser_type`, `browser_select_option`, `browser_fill_form`, `browser_file_upload`, `browser_press_key`, `browser_resize`, `browser_handle_dialog`, `browser_console_messages`, `browser_network_requests`, `browser_take_screenshot`, `browser_pdf_save`, `browser_evaluate`, `browser_wait_for`, `browser_tabs`, `browser_close`). Pass `--compat both` to expose all **58 tools** together.

## Runtime Isolation & Lifecycle

- **One private headless Feather per MCP server process.** Started lazily on the first browsing call and shut down cleanly when the client disconnects. Never attaches to or shares state with an interactive Feather browser window.
- **Temporary profile by default.** Cookies and storage live under a per-session folder inside the platform data root and are deleted on exit:
  - **Windows:** `%LOCALAPPDATA%\FeatherMCP\sessions\<id>`
  - **macOS:** `~/Library/Application Support/FeatherMCP/sessions/<id>`
  - **Linux:** `$XDG_DATA_HOME/feather-mcp/sessions/<id>` (or `~/.local/share/feather-mcp/sessions/<id>`)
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
| `FEATHER_MCP_COMPAT` / `--compat` | `feather` | Tool surface mode: `feather` (37 native), `playwright` (21 `browser_*`), or `both` (58 tools) |
| `FEATHER_MCP_NAV_TIMEOUT_MS` | `45000` | Maximum duration for a page load (ms) |
| `FEATHER_MCP_COMMAND_TIMEOUT_MS` | `20000` | Maximum duration for other CDP commands (ms) |
| `FEATHER_MCP_LAUNCH_TIMEOUT_MS` | `20000` | Maximum time to wait for Feather startup (ms) |

With Claude Code, pass environment variables during registration:

```sh
claude mcp add --scope user \
  --env FEATHER_MCP_PROFILE_DIR=/path/to/feather-agent-profile \
  feather -- node <path-to-feather-browser>/mcp/dist/index.js
```

## Development & Testing

```sh
cd mcp
npm ci
npm run build         # compile src/ to dist/
npm run smoke         # run all 44 end-to-end checks across all 37 native feather_* tools
npm run smoke:compat  # run all 13 end-to-end checks for --compat playwright (21 tools) and --compat both (58 tools)
```

`npm run smoke` serves local test pages on `127.0.0.1` and verifies all 37 native tools end-to-end: outlines, HTML injection, hover, drag-and-drop, file upload, batch form filling, viewport resizing, console logs, network request inspection, live network mocking and aborting, environment emulation (dark mode, reduced motion, UA/platform, timezone, locale, geolocation, JS/cache), JavaScript dialogs, custom HTTP headers, same-origin iframes, image-shifted layouts, running CSS animations, multi-tab isolation, full cookie CRUD, PNG screenshots, PDF exports, error handling, and clean process/profile teardown.

### Package Layout

- `src/index.ts` — CLI entry point, stdio transport, compat mode wiring, and signal/exit shutdown.
- `src/tools.ts` — All 37 native MCP tool definitions, Zod schemas, and agent-facing output formatting.
- `src/compat-playwright.ts` — Drop-in `@playwright/mcp` compatibility layer exposing all 21 `browser_*` tools.
- `src/tab.ts` — Per-tab browser operations (navigation, outlines, pointer/key/drag/upload input, CDP event tracking, network mocking, emulation, PDF export, screenshots).
- `src/engine.ts` — Cross-platform executable discovery, headless Feather lifecycle, orphan cleanup, and tab registry.
- `src/cdp.ts` — Minimal WebSocket CDP client with request/reply correlation and event dispatch.
- `src/config.ts` — Cross-platform data roots, CLI flag & environment configuration, and limits.
- `page/agent.js` — In-page DOM inspection, iframe traversal, and interaction script (plain ES5; no build step).
- `scripts/smoke.ts` — Full 44-check native end-to-end verification suite.
- `scripts/smoke-compat.ts` — Full 13-check Playwright compatibility verification suite.
