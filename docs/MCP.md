# Feather Official MCP Server (`feather-mcp-server` v1.5.0)

Feather ships a built-in, cross-platform [Model Context Protocol (MCP)](https://modelcontextprotocol.io) server (`v1.5.0`) with **37 native `feather_*` tools** and **1-line `@playwright/mcp` drop-in compatibility** (`--compat playwright` for 21 `browser_*` tools, or `--compat both` for all 58 tools). It drives unified **Feather Browser `v1.5.0`** (`feather` / `feather.exe --headless`) natively on **Windows, Linux, and macOS**.

Agents get compact reading-order text outlines with stable inline element references (`[Sign in](e4)`), full Chromium web platform parity (3D WebGL/WebGPU, WebSockets, WebAssembly, Shadow DOM, modern Forms, iframes, and interactive web applications and games), Feather's built-in **4,805-domain ad/tracker blocker**, memory-tuned V8 flags, deterministic `Fetch.*` network mocking, browser environment emulation, PNG screenshots, and `@media print` PDF export — all in isolated ephemeral profiles.

---

## Why Feather MCP for AI Agents

- **Structured `[Label](eN)` text outlines:** Pages are returned as compact reading-order outlines (headings as `#`, list items as `-`, tables as `| cell |`, landmarks as `--- navigation ---`, and same-origin `<iframe>` sections inline) with every interactive link, button, and form field tagged as `[label](eN)` or `[textbox: Email = "a@b.c"](e7)`. Agents consume a fraction of the tokens required by raw HTML or verbose accessibility dumps, and can page with `offset`, search with `contains`, scope with CSS `selector`, or list only controls with `mode="controls"`.
- **Full Chromium web platform parity at a fraction of the RAM:** Unified Feather Browser `v1.5.0` pairs a lightweight native Rust host (`1.05 MiB` on Windows wrapping memory-tuned WebView2; `#![forbid(unsafe_code)]` Rust host on Linux/macOS wrapping memory-tuned Chromium) with a **4,805-domain ad/tracker blocker**, V8 `--optimize-for-size`, disabled BFCache/Prerender2/SpareRenderer, and automatic idle tab memory governance. Modern web apps — 3D WebGL, WebSockets, WASM, Shadow DOM, iframes, and real web games — work out of the box.
- **Zero separate browser fleet download:** Uses the native system WebView2 runtime on Windows or existing system Chromium/Chrome/Brave/Edge on Linux and macOS — no separate ~150–400 MB Playwright browser bundle required.
- **Isolated ephemeral profiles by default:** Each MCP server process launches a private headless Feather instance with a disposable session directory that is deleted on shutdown. It never attaches to or modifies an interactive Feather browser window.
- **37 native tools + 1-line `@playwright/mcp` drop-in compatibility:** All **37 native `feather_*` tools** pass **44/44** automated end-to-end smoke checks (`npm run smoke`), and `--compat playwright` (21 `browser_*` tools) passes **13/13** automated compatibility checks (`npm run smoke:compat`). Pass `--compat both` to expose all **58 tools** simultaneously.

---

## Comparison: Feather MCP `v1.5.0` vs. `@playwright/mcp` & `chrome-devtools-mcp`

| Capability | Feather MCP (`feather-mcp-server` v1.5.0) | `@playwright/mcp` (Microsoft) | `chrome-devtools-mcp` (Google) |
| --- | --- | --- | --- |
| **Memory & blocker architecture** | **Memory-tuned Chromium/WebView2 + 4,805-domain blocker** (V8 `--optimize-for-size`, no BFCache/Prerender2, capped renderers, idle tab reaping, `1.05 MiB` Windows host) | Untuned stock Chromium process tree (~140–260+ MB baseline, no built-in ad/tracker blocker) | Untuned stock Chrome/Chromium instance (~140–260+ MB baseline, no built-in blocker) |
| **Browser binary setup** | **Zero Playwright bundle** — uses lightweight native Feather host + system WebView2 (Win) or system Chromium/Chrome (Linux/macOS) | Requires ~150–400 MB Playwright Chromium download | Requires installed Chrome / Chromium binary |
| **Web platform parity** | **Full Chromium parity** (3D WebGL, WebSockets, WASM, Shadow DOM, modern Forms, iframes, real web games) | Full Chromium parity | Full Chromium parity |
| **Profile isolation & lifecycle** | Private headless instance + ephemeral session directory by default, loopback `wsUrl`-verified orphan cleanup, never touches interactive windows | Relies on Chromium flags / `--isolated` options | Attaches to or launches Chrome profile; manual profile isolation |
| **Page representation** | Compact reading-order `[Label](eN)` text outlines with line pagination (`offset`), search (`contains`), CSS scoping (`selector`), and same-origin `<iframe>` traversal | Accessibility tree snapshots (`ref`-based) | DOM / accessibility / DevTools inspection payloads |
| **Tool coverage** | **37 native tools:** outlines, same-origin iframes, batch form fill, file upload, drag-and-drop, native console + network request/body inspection (`64 KB`), live `Fetch.*` network mocking & aborting, full `Emulation.*` (dark mode, reduced motion, UA/platform, timezone, locale, geolocation, JS/cache toggle), `@media print` PDF export, full cookie CRUD, and background `tab_id` targeting (up to 64 tabs) | 21 core `browser_*` tools (browsing, forms, uploads, dialogs, console/network list, screenshots, optional PDF); no built-in network mocking or full emulation/cookie CRUD toolset | DevTools debugging, traces, console/network inspection, emulation; DevTools-oriented surface without compact outline pagination |
| **API contract compatibility** | Native `feather_*` 37-tool superset **+ `--compat playwright` drop-in mode** (21 `browser_*` tools) **+ `--compat both`** (58 tools) | `browser_*` contract only | `chrome-devtools-mcp` tool names only |
| **Supported platforms** | Native **Windows, Linux (x64 & containers), macOS (arm64/x64)** | Windows, Linux, macOS | Windows, Linux, macOS |

---

## Architecture & Isolation Model

```mermaid
flowchart LR
    Client["Agent Client\n(Claude Code / Antigravity / Cursor / Windsurf / Claude Desktop)"]
    Server["feather-mcp-server v1.5.0\n(Node.js 22+ stdio MCP)\n37 native + 21 compat tools"]
    Host["Feather Browser v1.5.0 (--headless)\nWin: 1.05 MiB Rust+Win32 + Tuned WebView2\nLinux/macOS: Rust Host + Tuned Chromium\n4,805-Domain Blocker · V8 Tuning · RAM Watchdog"]
    Tabs["Isolated Tabs t1..t64\nFull Chromium Web Platform\n(WebGL · WASM · WebSockets · Shadow DOM · iframes)"]

    Client <-->|"stdio JSON-RPC"| Server
    Server <-->|"Loopback CDP\n(ws://127.0.0.1:port)"| Host
    Host <-->|"CDP Sessions & Ephemeral --data-dir"| Tabs
```

### Runtime Lifecycle & Session Isolation

- **Lazy startup, clean teardown:** Feather starts automatically on the first browsing tool call (such as `feather_navigate` or `feather_set_content`) with `--headless --remote-debugging-port 0 --remote-allow-origins * --data-dir <session>`. Diagnostic calls (`feather_status`, `feather_list_tabs`, `feather_stop`) do not spawn a browser process. When the MCP client disconnects or `feather_stop` is called, `feather-mcp-server` sends `Browser.close`, waits for graceful exit, and removes any ephemeral session directory.
- **Serialized per-server command queue:** Tool calls within a server process execute strictly in arrival order so multi-step tab mutations never race. Up to **64 concurrent tabs** can be open simultaneously inside a single headless Feather instance.
- **Ephemeral vs. persistent profiles:**
  - **Default (ephemeral):** Every launch creates a unique session directory `<dataRoot>/sessions/<pid>-<rand>` that is deleted on exit:
    - **Windows:** `%LOCALAPPDATA%\FeatherMCP\sessions\<run-id>` (falls back to `~/.feather-mcp` if `LOCALAPPDATA` is unset)
    - **macOS:** `~/Library/Application Support/FeatherMCP/sessions/<run-id>`
    - **Linux:** `$XDG_DATA_HOME/feather-mcp/sessions/<run-id>` (defaults to `~/.local/share/feather-mcp/sessions/<run-id>`)
  - **Persistent (`FEATHER_MCP_PROFILE_DIR`):** Point `FEATHER_MCP_PROFILE_DIR` at a dedicated directory to retain cookies and storage across runs. Run one MCP server process per persistent profile directory.
- **Automatic orphan cleanup:** While active, the server writes a run record at `<dataRoot>/running/<run-id>.json` storing `serverPid`, `featherPid`, the random loopback DevTools `wsUrl`, `dataDir`, and `temporary` flag. If a server terminates abruptly, the next startup detects the dead `serverPid`, verifies the exact headless instance by connecting to its recorded loopback `wsUrl` (avoiding PID-reuse collisions with interactive Feather windows), issues `Browser.close`, terminates the process tree if needed, and removes the stale temporary session folder.

---

## 60-Second Quickstart

### 1. Prerequisites & Build

Requires **Node.js 22+** and **Feather Browser `v1.5.0`** from [GitHub Releases](https://github.com/ShikeChen01/feather-browser/releases/latest) or a local `cargo build --release` checkout (uses system WebView2 on Windows or system Chromium/Chrome on Linux and macOS).

```sh
cd mcp
npm install
npm run build
```

### 2. Register with Your MCP Client

Replace `<path-to-feather-browser>` with your absolute checkout path.

#### Claude Code

```sh
claude mcp add --scope user feather -- node <path-to-feather-browser>/mcp/dist/index.js
```

#### Antigravity (`agy`)

```sh
agy mcp add feather node <path-to-feather-browser>/mcp/dist/index.js
```

#### Cursor / Windsurf / Claude Desktop (`mcpServers` JSON)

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

### 3. Persistent Profile & Container Configurations

#### Persistent Profile (retain cookies and session storage across runs)

```sh
claude mcp add --scope user \
  --env FEATHER_MCP_PROFILE_DIR=/path/to/feather-agent-profile \
  feather -- node <path-to-feather-browser>/mcp/dist/index.js
```

#### Linux / macOS Containers (`FEATHER_NO_SANDBOX=1` or `--no-sandbox`)

In unprivileged Linux containers where Chromium's user-namespace sandbox is unavailable, pass `FEATHER_NO_SANDBOX=1` (or append `--no-sandbox` to `args`):

```json
{
  "mcpServers": {
    "feather": {
      "command": "node",
      "args": ["/opt/feather-browser/mcp/dist/index.js", "--no-sandbox"],
      "env": {
        "FEATHER_BIN": "/usr/local/bin/feather",
        "FEATHER_NO_SANDBOX": "1"
      }
    }
  }
}
```

---

## Drop-In Migration from `@playwright/mcp`

Teams already running `@playwright/mcp` can switch to Feather Browser `v1.5.0` in **one config line** by launching `feather-mcp-server` with `--compat playwright` (or setting `FEATHER_MCP_COMPAT=playwright`). Compatibility mode preserves all **21** external `browser_*` tool names and parameter contracts (**13/13** automated checks passing via `npm run smoke:compat`) so existing prompts, agent definitions, and tool allow-lists continue working without edits. Pass `--compat both` to register all **58 tools** (37 native `feather_*` + 21 `browser_*`) simultaneously.

### Before (`@playwright/mcp`)

```json
{
  "mcpServers": {
    "playwright": {
      "command": "npx",
      "args": ["-y", "@playwright/mcp@latest", "--headless"]
    }
  }
}
```

### After (`feather-mcp-server --compat playwright`)

```json
{
  "mcpServers": {
    "playwright": {
      "command": "node",
      "args": ["<path-to-feather-browser>/mcp/dist/index.js", "--compat", "playwright"]
    }
  }
}
```

CLI registration with Claude Code or Antigravity:

```sh
# Claude Code (CLI flag)
claude mcp add --scope user playwright -- node <path-to-feather-browser>/mcp/dist/index.js --compat playwright

# Expose all 58 tools (37 native feather_* + 21 Playwright browser_*)
claude mcp add --scope user feather -- node <path-to-feather-browser>/mcp/dist/index.js --compat both

# Or via environment variable
claude mcp add --scope user \
  --env FEATHER_MCP_COMPAT=playwright \
  playwright -- node <path-to-feather-browser>/mcp/dist/index.js
```

### `browser_*` to Native `feather_*` Mapping

When you are ready to adopt Feather's full **37-tool** native surface (adding live `Fetch.*` network mocking, response body inspection, full environment emulation, cookie CRUD, custom headers, direct HTML injection, and `tab_id`-addressed background tabs), map existing `browser_*` calls directly to their native `feather_*` equivalents:

| `@playwright/mcp` (`--compat playwright`) | Native Feather MCP (`feather_*`) | Notes |
| --- | --- | --- |
| `browser_navigate` | `feather_navigate` | Adds `new_tab`, `tab_id`, `include_snapshot`, `timeout_ms` |
| `browser_navigate_back` | `feather_go_back` | Paired natively with `feather_go_forward` and `feather_reload` |
| `browser_snapshot` | `feather_snapshot` | Adds `mode="controls"`, `selector`, `contains`, `offset`, `max_chars`, `response_format` |
| `browser_click` | `feather_click` | Target by `ref`, `selector`, or visible `label`; supports `double` |
| `browser_hover` | `feather_hover` | Target by `ref`, `selector`, or `label` |
| `browser_drag` | `feather_drag` | Real pointer dragging + HTML5 `DataTransfer` events |
| `browser_type` | `feather_type` | Supports `clear` and `submit`; masks password values |
| `browser_select_option` | `feather_select_option` | Select by visible text, `value` attribute, or 0-based `index` |
| `browser_fill_form` | `feather_fill_form` | Batch text, `<select>`, checkbox/radio, and file inputs with optional `submit` |
| `browser_file_upload` | `feather_upload_file` | Attaches local files via CDP `DOM.setFileInputFiles` (up to 20 files, 8 MB/file, 16 MB total) |
| `browser_press_key` | `feather_press_key` | Single keys and modifier chords (`Control+A`, `Shift+Tab`, etc.) |
| `browser_resize` | `feather_resize` | Adds `device_scale_factor` and `reset: true`; persists across `full_page` screenshots |
| `browser_handle_dialog` | `feather_handle_dialog` | Non-blocking dialog policy + recorded dialog history (`clear`, `response_format`) |
| `browser_console_messages` | `feather_console_messages` | Adds `level`, `contains`, `clear`, `limit`, `offset`, `response_format` |
| `browser_network_requests` | `feather_network_requests` | Adds `url_contains`, `status_min`/`status_max`, `failed_only`; pair with `feather_get_network_request` for headers & 64 KB body previews |
| `browser_take_screenshot` | `feather_screenshot` | Viewport or `full_page` PNG (up to 6000 px), inline or `save_to` |
| `browser_pdf_save` | `feather_pdf` | `@media print` PDF export with `landscape`, `print_background`, `scale`, paper size, margins, `page_ranges` |
| `browser_evaluate` | `feather_evaluate` | Awaits promises; formats DOM nodes with usable `eN` refs |
| `browser_wait_for` | `feather_wait_for` | Wait on `text`, `text_gone`, `selector`, or fixed `timeout_ms` |
| `browser_tabs` | `feather_list_tabs`, `feather_new_tab`, `feather_select_tab`, `feather_close_tab` | Plus direct `tab_id` targeting on every tab tool without switching focus |
| `browser_close` | `feather_stop` | Cleanly shuts down Feather and removes ephemeral profile data |

**Additional native tools in Feather's 37-tool superset** (available beyond the 21 `browser_*` contracts): `feather_set_content`, `feather_go_forward`, `feather_reload`, `feather_scroll`, `feather_get_network_request`, `feather_set_headers`, `feather_mock_network`, `feather_emulate`, `feather_get_cookies`, `feather_set_cookie`, `feather_delete_cookies`, `feather_clear_cookies`, and `feather_status`.

---

## Complete 37-Tool Reference

**Shared parameter conventions:**
- **`tab_id`**: Optional tab identifier (e.g. `"t2"` from `feather_list_tabs`). Acts on that tab directly without changing the active tab; omit to use the active tab.
- **Element target (`ref` / `selector` / `label`)**: Interaction tools accept exactly one of `ref` (e.g. `"e12"` from the page outline), `selector` (CSS selector, first match), or `label` (visible text, case-insensitive, exact match preferred).
- **`include_snapshot`**: Optional boolean on action tools. By default, appends the start of the page outline whenever the action navigates or loads a new document.
- **`response_format`**: `"markdown"` (default, concise agent-readable text) or `"json"` (returns machine-readable JSON plus MCP `structuredContent`).

### 1. Navigation, Content & Export (10 Tools)

| Tool | Key Parameters | Description |
| --- | --- | --- |
| `feather_navigate` | `url` *(req)*, `new_tab` (`false`), `tab_id`, `include_snapshot` (`true`), `timeout_ms` (`45000`) | Open an `http://`, `https://`, `about:blank`, or `data:` URL (auto-prefixing `https://` or `http://` for localhost) and return the page header and outline. |
| `feather_set_content` | `html` *(req, max 2 MB)*, `tab_id`, `include_snapshot` (`true`), `timeout_ms` (`45000`) | Load raw HTML markup directly into a tab without a network fetch; scripts execute immediately unless disabled via `feather_emulate`. |
| `feather_go_back` | `tab_id`, `include_snapshot`, `timeout_ms` (`45000`) | Traverse one entry backward in the tab's browser navigation history. |
| `feather_go_forward` | `tab_id`, `include_snapshot`, `timeout_ms` (`45000`) | Traverse one entry forward in the tab's browser navigation history. |
| `feather_reload` | `tab_id`, `include_snapshot`, `timeout_ms` (`45000`) | Reload the current page from the network, discarding unsaved input state. |
| `feather_snapshot` | `tab_id`, `mode` (`"outline"` \| `"controls"`), `selector`, `contains`, `offset` (`0`), `max_chars` (`12000`, max `25000`), `response_format` | Read the visible page outline (including same-origin `<iframe>` content) or list interactive controls with URLs and `<select>` options. Read-only. |
| `feather_screenshot` | `tab_id`, `full_page` (`false`), `save_to` *(abs `.png`)* | Capture the visible viewport (default `1024x768`) or full page height (up to `6000` px) as PNG, returned inline (up to `3.5 MB`) and/or written exclusively to disk (`wx`). |
| `feather_pdf` | `save_to` *(req, abs `.pdf`)*, `landscape`, `print_background`, `scale` (`0.1`–`2.0`), `paper_width` (`8.5`), `paper_height` (`11.0`), `margin_top`/`bottom`/`left`/`right` (`0.4`), `page_ranges`, `tab_id` | Render the tab under `@media print` CSS rules and save a PDF document (dimensions and margins in inches; refuses to overwrite existing files). |
| `feather_wait_for` | `text`, `text_gone`, `selector` *(at most one)*, `timeout_ms` (`10000`), `tab_id`, `include_snapshot` (`false`) | Wait until text appears, disappears, or a CSS selector matches (including inside same-origin iframes), or wait for `timeout_ms` when no condition is given. |
| `feather_evaluate` | `code` *(req)*, `timeout_ms` (`10000`), `tab_id` | Evaluate JavaScript in the page and return the final expression value. Awaits returned promises and formats DOM nodes with usable `eN` refs. |

### 2. Interaction, Forms & Viewport (11 Tools)

| Tool | Key Parameters | Description |
| --- | --- | --- |
| `feather_click` | `ref` \| `selector` \| `label`, `double` (`false`), `tab_id`, `include_snapshot` | Scroll an element into view and single- or double-click it (supports same-origin iframes and verified pointer dispatch). |
| `feather_hover` | `ref` \| `selector` \| `label`, `tab_id`, `include_snapshot` | Move the pointer onto an element without clicking, firing `mouseover`/`mouseenter`/`pointerover`/`pointerenter` and triggering `:hover` states. |
| `feather_drag` | `source_ref` \| `source_selector` \| `source_label`, `target_ref` \| `target_selector` \| `target_label`, `tab_id`, `include_snapshot` | Drag a source element onto a target element with real pointer drag events and HTML5 `DataTransfer` (`dragstart`/`dragenter`/`dragover`/`drop`/`dragend`). |
| `feather_type` | `ref` \| `selector` \| `label`, `text` *(req)*, `clear` (`true`), `submit` (`false`), `tab_id`, `include_snapshot` | Enter text into a text field, search box, or textarea (passwords masked in output); optionally append (`clear=false`) or press Enter (`submit=true`). |
| `feather_select_option` | `ref` \| `selector` \| `label`, `option` \| `index`, `tab_id`, `include_snapshot` | Select an option in a native `<select>` element by visible text, `value` attribute, or 0-based `index`. |
| `feather_fill_form` | `fields` *(req, 1–50 `{ ref\|selector\|label, value }`)*, `submit` (`false`), `tab_id`, `include_snapshot` | Batch-fill text inputs/textareas (`string`), `<select>` menus (`string`), checkboxes/radios/switches (`boolean`), and `<input type="file">` (`string` or `string[]`) in one call. |
| `feather_upload_file` | `ref` \| `selector` \| `label`, `paths` *(req, 1–20 abs paths)*, `tab_id`, `include_snapshot` | Attach local files (up to `8 MB` per file, `16 MB` total) to `<input type="file">` via CDP `DOM.setFileInputFiles`, creating real `File`/`FileList` objects and firing `input` and `change`. |
| `feather_press_key` | `key` *(req)*, `tab_id`, `include_snapshot` | Press a key or modifier chord (`Enter`, `Tab`, `Escape`, `Backspace`, `Delete`, `Space`, arrows, `Home`/`End`/`PageUp`/`PageDown`, `F1`–`F12`, `Control+A`, `Shift+Tab`) in the focused element. |
| `feather_scroll` | `direction` (`"down"` \| `"up"` \| `"top"` \| `"bottom"`), `pages` (`1`), `ref` \| `selector` \| `label`, `tab_id` | Scroll the viewport using wheel input by screen multiples, to top/bottom, or to bring a specific element into view. |
| `feather_resize` | `width` (`1`–`8192`), `height` (`1`–`8192`), `device_scale_factor` (`0.25`–`4`, default `1`), `reset` (`false`), `tab_id` | Set custom CSS viewport dimensions and DPR (persists across `feather_screenshot`, including `full_page=true`), or pass `reset=true` to restore `1024x768`. |
| `feather_handle_dialog` | `accept`, `prompt_text` *(requires `accept=true`)*, `clear` (`false`), `tab_id`, `response_format` | Configure non-blocking answers for upcoming `alert()`/`confirm()`/`prompt()` dialogs and read or clear recorded dialog history. |

### 3. Debugging, Network Mocking & Emulation (6 Tools)

| Tool | Key Parameters | Description |
| --- | --- | --- |
| `feather_console_messages` | `level` (`"all"` \| `"log"` \| `"info"` \| `"warn"` \| `"warning"` \| `"error"` \| `"debug"`), `contains`, `clear` (`false`), `limit` (`100`), `offset` (`0`), `tab_id`, `response_format` | Read `console.*` messages and uncaught JavaScript exceptions captured via CDP from page startup onward, with level/text filtering and buffer clearing. |
| `feather_network_requests` | `url_contains`, `status_min`, `status_max`, `failed_only` (`false`), `clear` (`false`), `limit` (`100`), `offset` (`0`), `tab_id`, `response_format` | List HTTP/HTTPS document, API, script, stylesheet, and subresource requests captured via CDP for a tab, each with a numeric `request_id`. |
| `feather_get_network_request` | `request_id` *(req)*, `include_body` (`true`), `max_body_chars` (`8000`), `tab_id`, `response_format` | Inspect full request/response headers, redirect final URL, timing, byte counts, and response body preview (up to `64 KB` captured for text/JSON/HTML/CSS/JS/XML). |
| `feather_set_headers` | `headers` *(req `Record<string, string>`)*, `tab_id` | Attach custom extra HTTP headers (e.g. `Authorization`, `X-API-Key`, `Accept-Language`) to outgoing requests for a tab; pass `{}` to clear. (`Cookie`, `Host`, and `Content-Length` are browser-managed.) |
| `feather_mock_network` | `rules` *(up to 64 `{ url_pattern, action, status?, headers?, body?, error_reason? }`)*, `clear` (`false`), `tab_id` | Intercept outgoing requests via `Fetch.*` using glob patterns (`*`, `?`): `"fulfill"` with synthetic status/headers/body, `"abort"` with an error reason, or `"continue"` with extra headers. Pass `clear=true` to disable. |
| `feather_emulate` | `media` (`"screen"` \| `"print"` \| `""`), `color_scheme` (`"light"` \| `"dark"` \| `""`), `reduced_motion` (`"reduce"` \| `"no-preference"` \| `""`), `user_agent`, `accept_language`, `platform`, `timezone`, `locale`, `latitude` + `longitude` + `accuracy`, `clear_geolocation`, `javascript_disabled`, `cache_disabled`, `tab_id` | Configure CSS media queries, User-Agent/Accept-Language/platform, IANA timezone, BCP 47 locale, GPS geolocation, JavaScript toggle, and HTTP cache bypass in a single call. |

### 4. Tabs, Cookies & Lifecycle (10 Tools)

| Tool | Key Parameters | Description |
| --- | --- | --- |
| `feather_list_tabs` | `response_format` | List open tabs with their IDs (`t1`, `t2`, ...), titles, URLs, and active status. Does not start Feather if stopped. |
| `feather_new_tab` | `url`, `include_snapshot` (`true`), `timeout_ms` (`45000`) | Open a new blank or navigated tab (up to 64 tabs) and make it active. |
| `feather_select_tab` | `tab_id` *(req)* | Switch the active tab so subsequent calls omitting `tab_id` target it. |
| `feather_close_tab` | `tab_id` | Close the specified or active tab and immediately release its memory. |
| `feather_get_cookies` | `domain`, `include_values` (`false`), `limit` (`50`), `offset` (`0`), `response_format` | List cookies in Feather's cookie jar with domain, path, and `secure`/`http_only` flags (values omitted unless `include_values=true`). |
| `feather_set_cookie` | `name` *(req)*, `value` *(req)*, `url`, `domain`, `path`, `secure`, `http_only`, `same_site` (`"Strict"` \| `"Lax"` \| `"None"`), `expires`, `tab_id` | Set or update an individual HTTP cookie via CDP `Network.setCookie` (defaults to the active tab's URL if both `url` and `domain` are omitted). |
| `feather_delete_cookies` | `name` *(req)*, `url`, `domain`, `path`, `tab_id` | Delete specific cookies matching `name` (and optional `url`, `domain`, or `path`) without affecting other cookies. |
| `feather_clear_cookies` | *(none)* | Wipe all cookies across all sites in Feather's cookie jar. |
| `feather_status` | `response_format` | Report running state, Feather version, PID, process-tree working set memory (browser + tabs), profile path, open tabs, and loopback CDP WebSocket endpoint. |
| `feather_stop` | *(none)* | Close all tabs and shut down Feather cleanly, removing any temporary session profile. Restarts automatically on the next browsing call. |

---

## Production Agent Recipes

### 1. Structured Reading & Multi-Field Form Submission

Navigate to a portal, inspect its controls, batch-fill inputs in a single tool call, and attach a supporting document:

```json
// 1. Open the page and read the structured [Label](eN) outline
{ "tool": "feather_navigate", "arguments": { "url": "https://portal.example.com/tickets/new" } }

// 2. Inspect only form controls and dropdown options inside the form
{ "tool": "feather_snapshot", "arguments": { "selector": "form#ticket", "mode": "controls" } }

// 3. Fill text, dropdown, and checkbox controls in one atomic call
{
  "tool": "feather_fill_form",
  "arguments": {
    "fields": [
      { "label": "Subject", "value": "Quarterly invoice discrepancy" },
      { "label": "Priority", "value": "High" },
      { "label": "Notify engineering", "value": true }
    ]
  }
}

// 4. Attach a local log archive and submit
{
  "tool": "feather_upload_file",
  "arguments": {
    "selector": "input[type=file]#attachment",
    "paths": ["/abs/path/to/diagnostics.txt"]
  }
}
{ "tool": "feather_click", "arguments": { "label": "Submit ticket" } }
```

### 2. Deterministic API Mocking & Network Inspection

Intercept backend API calls with synthetic JSON responses, block third-party trackers, load the app, and verify what the page requested:

```json
// 1. Install ordered Fetch.* interception rules before loading the app
{
  "tool": "feather_mock_network",
  "arguments": {
    "rules": [
      {
        "url_pattern": "*/api/v2/billing/summary*",
        "action": "fulfill",
        "status": 200,
        "headers": { "Content-Type": "application/json", "X-Mock": "true" },
        "body": "{\"plan\":\"enterprise\",\"seats\":42,\"balanceDue\":0}"
      },
      {
        "url_pattern": "*analytics.example.com*",
        "action": "abort",
        "error_reason": "BlockedByClient"
      }
    ]
  }
}

// 2. Navigate and inspect captured requests
{ "tool": "feather_navigate", "arguments": { "url": "https://app.example.com/billing" } }
{ "tool": "feather_network_requests", "arguments": { "url_contains": "/api/v2/", "response_format": "json" } }

// 3. Inspect full headers and response body for request #3
{ "tool": "feather_get_network_request", "arguments": { "request_id": 3, "include_body": true } }
```

### 3. Device, Locale, Geo & Dark-Mode Emulation

Test a localized mobile dark-mode storefront from Tokyo with cache bypassed, then capture a full-page PNG:

```json
// 1. Configure media queries, UA, timezone, locale, geolocation, and cache bypass
{
  "tool": "feather_emulate",
  "arguments": {
    "color_scheme": "dark",
    "reduced_motion": "reduce",
    "user_agent": "Mozilla/5.0 (iPhone; CPU iPhone OS 18_0 like Mac OS X) AppleWebKit/605.1.15",
    "accept_language": "ja-JP,ja;q=0.9",
    "timezone": "Asia/Tokyo",
    "locale": "ja-JP",
    "latitude": 35.6762,
    "longitude": 139.6503,
    "accuracy": 20,
    "cache_disabled": true
  }
}

// 2. Resize viewport to mobile dimensions with 2x DPR
{ "tool": "feather_resize", "arguments": { "width": 390, "height": 844, "device_scale_factor": 2 } }

// 3. Load and capture a full-page screenshot saved to disk
{ "tool": "feather_navigate", "arguments": { "url": "https://shop.example.com", "include_snapshot": false } }
{ "tool": "feather_screenshot", "arguments": { "full_page": true, "save_to": "/tmp/tokyo-mobile-dark.png" } }
```

### 4. Clean `@media print` PDF Report Generation

Render a generated HTML report offline with `feather_set_content` (or navigate to a live dashboard URL) and export a clean landscape PDF file:

```json
// 1. Inject self-contained HTML directly into the tab (or call feather_navigate for a live URL)
{
  "tool": "feather_set_content",
  "arguments": {
    "html": "<!doctype html><html><head><style>@media print { .no-print { display: none; } body { font-family: sans-serif; } }</style></head><body><h1>Q4 Reliability Report</h1><p>Uptime: 99.98%</p><div class='no-print'>Interactive toolbar</div></body></html>",
    "include_snapshot": false
  }
}

// 2. Export under @media print rules with custom paper dimensions and margins (inches)
{
  "tool": "feather_pdf",
  "arguments": {
    "save_to": "/tmp/q4-reliability-report.pdf",
    "landscape": true,
    "print_background": true,
    "paper_width": 11.0,
    "paper_height": 8.5,
    "margin_top": 0.5,
    "margin_bottom": 0.5,
    "margin_left": 0.5,
    "margin_right": 0.5,
    "page_ranges": "1-2"
  }
}
```

### 5. Authenticated Multi-Tab Parallel Research

Pre-seed a session cookie and API bearer token, open multiple research tabs, and read/query each background tab directly by `tab_id` without switching focus:

```json
// 1. Open the base origin and set authentication state
{ "tool": "feather_navigate", "arguments": { "url": "https://docs.internal.example.com", "include_snapshot": false } }
{
  "tool": "feather_set_cookie",
  "arguments": {
    "name": "session_id",
    "value": "sess_live_token",
    "url": "https://docs.internal.example.com",
    "secure": true,
    "http_only": true,
    "same_site": "Lax"
  }
}
{
  "tool": "feather_set_headers",
  "arguments": { "headers": { "Authorization": "Bearer api_token_123" } }
}

// 2. Open two additional tabs (each gets a stable ID: t2, t3)
{ "tool": "feather_new_tab", "arguments": { "url": "https://docs.internal.example.com/rfc/104", "include_snapshot": false } }
{ "tool": "feather_new_tab", "arguments": { "url": "https://docs.internal.example.com/rfc/209", "include_snapshot": false } }

// 3. Target tabs directly by tab_id without switching active focus
{ "tool": "feather_snapshot", "arguments": { "tab_id": "t2", "contains": "rate limit" } }
{ "tool": "feather_snapshot", "arguments": { "tab_id": "t3", "contains": "rate limit" } }

// 4. Reclaim memory when done
{ "tool": "feather_close_tab", "arguments": { "tab_id": "t2" } }
{ "tool": "feather_close_tab", "arguments": { "tab_id": "t3" } }
```

---

## Configuration & Verification

### Environment Variables & CLI Flags

All environment variables are optional and read once at server startup (`mcp/src/config.ts`):

| Variable / Flag | Default | Allowed Range / Values | Purpose |
| --- | --- | --- | --- |
| `FEATHER_BIN` | auto-detected | Absolute path to `feather` or `feather.exe` | Override automatic executable discovery. |
| `FEATHER_MCP_PROFILE_DIR` | unset (ephemeral) | Directory path | Persist cookies and storage across runs instead of deleting the session folder on exit. |
| `FEATHER_MCP_DATA_ROOT` | OS data root | Directory path | Root folder for ephemeral `sessions/` and orphan-tracking `running/` records. |
| `FEATHER_NO_SANDBOX` / `--no-sandbox` | unset | `"1"` / `"true"` (Linux / macOS) | Pass `--no-sandbox` to Feather inside restricted Linux/macOS containers. |
| `FEATHER_MCP_COMPAT` / `--compat` | `"feather"` | `"feather"` \| `"playwright"` \| `"both"` | Select native 37-tool `feather_*` mode, 21-tool `@playwright/mcp` drop-in mode (`browser_*`), or both (58 tools). |
| `FEATHER_MCP_NAV_TIMEOUT_MS` | `45000` | `1000`–`300000` ms | Default maximum duration for page navigation and reload calls. |
| `FEATHER_MCP_COMMAND_TIMEOUT_MS` | `20000` | `1000`–`300000` ms | Default maximum duration for individual CDP commands. |
| `FEATHER_MCP_LAUNCH_TIMEOUT_MS` | `20000` | `1000`–`120000` ms | Maximum wait time for headless Feather startup and DevTools port binding. |

### Executable Lookup Order

When `FEATHER_BIN` is unset, `feather-mcp-server` resolves `feather` / `feather.exe` in order:
1. Repository-local build (`../target/release/feather[.exe]`, then `../target/debug/feather[.exe]`) inside a `feather-browser` checkout.
2. Platform install paths:
   - **Windows:** `%LOCALAPPDATA%\Programs\Feather`, `%ProgramFiles%\Feather`, `%ProgramFiles(x86)%\Feather`
   - **macOS:** `/Applications/Feather.app/Contents/MacOS/feather`, `/opt/homebrew/bin`, `/usr/local/bin`, `~/.local/bin`
   - **Linux:** `/usr/local/bin`, `/usr/bin`, `~/.local/bin`, `~/.cargo/bin`
3. System `PATH`.

### Built-in Safety & Payload Limits

| Limit | Value | Scope |
| --- | --- | --- |
| `CHARACTER_LIMIT` | `25,000` chars | Maximum text payload per tool call (`feather_snapshot`, `feather_evaluate`, `feather_get_network_request`) |
| `ACTION_OUTLINE_CHARS` | `6,000` chars | Inline outline excerpt appended to action results (`navigate`, `click`, etc.) |
| `MAX_FULL_PAGE_HEIGHT` | `6,000` px | Maximum CSS pixel height for `feather_screenshot` with `full_page=true` |
| `MAX_INLINE_IMAGE_BYTES` | `3.5 MB` | Maximum PNG returned inline (larger captures require `save_to`) |
| File uploads (`feather_upload_file`) | `8 MB` / file, `16 MB` total | Maximum up to `20` absolute local files per call |
| Network response body preview | `64 KB` | Maximum response body captured per request |
| `MAX_TABS` | `64` | Maximum concurrent open tabs per headless Feather instance |

### End-to-End Verification (`npm run smoke` & `npm run smoke:compat`)

Run both automated end-to-end integration suites against a real local headless Feather Browser `v1.5.0` instance:

```sh
cd mcp
npm ci
npm run build
npm run smoke          # 44/44 checks across all 37 native feather_* tools
npm run smoke:compat   # 13/13 checks across --compat playwright (21 browser_* tools) and --compat both (58 tools)
```

Set `SMOKE_VERBOSE=1` to print every tool request and response during the run.

- **`npm run smoke` (44 checks):** Launches `dist/index.js` over stdio MCP, serves local test fixtures on `127.0.0.1`, and verifies all **37 native tools**: tool metadata, lazy startup, reading-order outlines, pagination/search, clicks/double-clicks, wheel scrolling, typing/password masking, keyboard chords, `<select>` choices, history traversal, JS evaluation with promises, viewport/full-page screenshots, image-shifted layouts, running CSS animations, same-URL POST reloads, multi-tab isolation, full cookie CRUD, hover, HTML5 drag-and-drop, file uploads, batch form filling, viewport resizing, console logs, network capture + body preview, `Fetch.*` mocking/aborting, full environment emulation, JS dialogs, custom HTTP headers, same-origin iframes, direct HTML injection (`feather_set_content`), `@media print` PDF export, error handling, crash recovery, and clean process/profile teardown.
- **`npm run smoke:compat` (13 checks):** Verifies `--compat playwright`, `FEATHER_MCP_COMPAT=playwright`, and `--compat both` (58 tools), exercising all **21** `browser_*` tools end-to-end (navigation, snapshots, clicks, hover, drag-and-drop, form fill, file upload, dialogs, console/network logs, screenshots, PDF save, evaluation, wait, multi-tab management, and clean shutdown).

---

## Related Documentation

- [`mcp/README.md`](../mcp/README.md) — Package layout and quick reference inside `mcp/`.
- [`docs/ARCHITECTURE.md`](ARCHITECTURE.md) — Unified Feather Browser `v1.5.0` architecture across Windows, Linux, and macOS.
- [`docs/USER_GUIDE.md`](USER_GUIDE.md) — Installing Feather, CLI flags, Playwright/Puppeteer CDP connections, and the fleet control API.
- [`docs/DEVELOPER.md`](DEVELOPER.md) — Building, testing, and releasing Feather Browser `v1.5.0` and `feather-mcp-server`.
