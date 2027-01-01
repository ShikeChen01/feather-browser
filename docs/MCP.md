# Feather MCP Server (`feather-mcp-server` v1.5.1)

Feather includes a cross-platform [Model Context Protocol (MCP)](https://modelcontextprotocol.io) stdio server (`v1.5.1`) backed by headless Feather Browser (`feather` / `feather.exe --headless`) on **Linux, macOS, and Windows**. Built primarily for Linux servers, Docker containers, headless agent pools, and workstations (`#![forbid(unsafe_code)]` Rust host wrapping system Chromium, with `FEATHER_NO_SANDBOX=1` / `--no-sandbox` container support), Feather also supports macOS (system Chromium) and Windows (`1.1 MiB` Rust + Win32 host wrapping OS-provided WebView2) — keeping full Chromium web, WebGL, and WebAssembly compatibility while enforcing memory limits, process caps, a `4,570`-domain tracker blocker, and idle-tab suspension/discarding.

Supported tool schemas:
- **Native mode (`--compat feather`, default):** **46** native `feather_*` tools (**49/49** checks via `npm run smoke`)
- **Playwright schema mode (`--compat playwright`):** **57** `@playwright/mcp` `browser_*` tools (**17/17** checks via `npm run smoke:compat`)
- **Chrome DevTools schema mode (`--compat devtools`):** **32** `chrome-devtools-mcp` tools (**9/9** checks via `npm run smoke:devtools`)
- **Combined modes:** `--compat both` (**103** tools: `feather` + `playwright`) or `--compat all` (**135** tools: `feather` + `playwright` + `devtools`)

All three schemas are verified end-to-end by **75/75** automated smoke checks against headless Feather Browser `v1.5.1`.

---

## Architecture & Capabilities

- **Structured `[Label](eN)` text outlines:** Pages are serialized as compact reading-order outlines (headings as `#`, list items as `-`, tables as `| cell |`, landmarks as `--- navigation ---`, and same-origin `<iframe>` sections inline) with interactive links, buttons, and form controls tagged as `[label](eN)` or `[textbox: Email = "a@b.c"](e7)`. Agents can page with `offset`, filter with `contains`, scope with CSS `selector`, or list only controls with `mode="controls"`.
- **System Chromium / WebView2 engine with memory controls:** Feather wraps system Chromium on Linux and macOS (`#![forbid(unsafe_code)]` Rust host in `src/unix_host.rs` with an `O(1)` loopback PAC `4,570`-domain blocker + HTTP `403` sink, `/proc/<pid>/smaps_rollup` RAM watchdog on Linux and `ps` on macOS, `--renderer-limit`, `--memory-budget-mb`, and `--no-sandbox` for containers) and system WebView2 on Windows (`1.1 MiB` Rust + Win32 host with `native/toolbar_host.cpp`, a flat-arena C++ domain blocker, and WebView2 `TrySuspend` + `EmptyWorkingSet`). Across all platforms it applies V8 `--optimize-for-size`, disabled `BackForwardCache`/`Prerender2`/`SpareRendererForSitePerProcess`, and renderer process capping (`--renderer-process-limit=6`). WebGL (`60.2 FPS` on HexGL), WebSockets, WASM, Shadow DOM, and iframes run directly on the underlying Chromium engine.
- **Reuses the system browser runtime:** Uses an existing system Chromium/Chrome/Brave/Edge install on Linux and macOS (or OS-provided WebView2 on Windows) instead of downloading a separate Playwright browser bundle.
- **Isolated ephemeral profiles by default:** Each MCP server process launches a private headless Feather instance with a disposable session directory that is deleted on shutdown. It never attaches to or modifies an interactive Feather browser window.
- **Multiple tool schemas from one server:** Exposes `46` native `feather_*` tools by default, plus `--compat playwright` (`57` `browser_*` tools) and `--compat devtools` (`32` DevTools tools) schemas over the same CDP engine.

---

## Comparison: Feather MCP `v1.5.1` vs. `@playwright/mcp` & `chrome-devtools-mcp`

| Capability | Feather MCP (`feather-mcp-server` v1.5.1) | `@playwright/mcp` (Microsoft) | `chrome-devtools-mcp` (Google) |
| --- | --- | --- | --- |
| **Runtime & memory controls** | System Chromium (Linux/macOS, `#![forbid(unsafe_code)]` Rust host) or system WebView2 (Windows, `1.1 MiB` Rust host) with `4,570`-domain blocker, V8 `--optimize-for-size`, disabled BFCache/Prerender2/SpareRenderer, capped renderers, and idle-tab suspension on Windows | Playwright-managed Chromium with default Chromium flags | Local Chrome/Chromium instance with default flags |
| **Browser binary** | Uses system Chromium/Chrome (Linux/macOS) or system WebView2 (Windows) | Requires ~150–400 MB Playwright Chromium download | Requires installed Chrome / Chromium binary |
| **Web platform** | Chromium (WebGL, WebSockets, WASM, Shadow DOM, Forms, iframes) | Chromium | Chromium |
| **Profile isolation & lifecycle** | Private headless instance + ephemeral session directory by default, loopback `wsUrl`-verified orphan cleanup, separate from interactive windows | Managed browser context / `--isolated` option | Attaches to or launches Chrome profile |
| **Page representation** | Reading-order `[Label](eN)` text outlines with line pagination (`offset`), search (`contains`), CSS scoping (`selector`), and same-origin `<iframe>` traversal | Accessibility tree snapshots (`ref`-based) | DOM / accessibility / DevTools inspection payloads |
| **Workflow coverage** | `46` native tools covering outlines, iframes, batch form fill, file upload, drag-and-drop, coordinate mouse (`xy`/wheel), `localStorage`/`sessionStorage` + Playwright `storageState`, cookie CRUD, computed CSS styles, deterministic assertions & locator generation, untruncated console + network headers/body (`64 KB`), live `Fetch.*` network mocking, `Emulation.*` (media, UA, timezone, locale, geo, JS/cache, network profiles, CPU throttling), CDP `Tracing`, Core Web Vitals insights, V8 `HeapProfiler` snapshots, `@media print` PDF, and background `tab_id` targeting (up to `64` tabs) | Playwright automation, vision mouse `xy`, cookies, web storage, `storageState`, network routing/offline, verify/locator assertions, tracing, PDF | DevTools debugging, CSS style inspection, console/network detail, network mocking, emulation/throttling, performance tracing + insights, V8 heap snapshots |
| **Tool schemas** | Native `feather_*` (**46**), `--compat playwright` (**57** `browser_*`), `--compat devtools` (**32** DevTools), `--compat both` (**103**), `--compat all` (**135**) | `browser_*` schema | `chrome-devtools-mcp` schema |
| **Automated verification** | **75/75 checks** (`49` native + `17` Playwright compat + `9` DevTools compat) | External Playwright suite | External DevTools suite |

---

## Architecture & Isolation Model

```mermaid
flowchart LR
    Client["Agent Client\n(Claude Code / Antigravity / Cursor / Windsurf / Claude Desktop)"]
    Server["feather-mcp-server v1.5.1\n(Node.js 22+ stdio MCP)\n46 native · 57 Playwright · 32 DevTools"]
    Host["Feather Browser v1.5.1 (--headless)\nLinux/macOS: Rust Host + System Chromium\nWindows: 1.1 MiB Rust+Win32 + System WebView2\n4,570-Domain Blocker · V8 Tuning · Idle Discard/Suspend"]
    Tabs["Isolated Tabs t1..t64\nChromium Web Platform\n(WebGL · WASM · WebSockets · Shadow DOM · Tracing · HeapProfiler)"]

    Client <-->|"stdio JSON-RPC"| Server
    Server <-->|"Loopback CDP\n(ws://127.0.0.1:port)"| Host
    Host <-->|"CDP Sessions & Ephemeral --data-dir"| Tabs
```

### Runtime Lifecycle & Session Isolation

- **Lazy startup, clean teardown:** Feather starts automatically on the first browsing tool call (such as `feather_navigate` or `feather_set_content`) with `--headless --remote-debugging-port 0 --remote-allow-origins * --data-dir <session>`. Diagnostic calls (`feather_status`, `feather_list_tabs`, `feather_stop`) do not spawn a browser process. When the MCP client disconnects or `feather_stop` is called, `feather-mcp-server` sends `Browser.close`, waits for graceful exit, and removes any ephemeral session directory.
- **Serialized per-server command queue:** Tool calls within a server process execute strictly in arrival order so multi-step tab mutations never race. Up to **64 concurrent tabs** can be open simultaneously inside a single headless Feather instance.
- **Ephemeral vs. persistent profiles:**
  - **Default (ephemeral):** Every launch creates a unique session directory `<dataRoot>/sessions/<pid>-<rand>` that is deleted on exit:
    - **Linux:** `$XDG_DATA_HOME/feather-mcp/sessions/<run-id>` (defaults to `~/.local/share/feather-mcp/sessions/<run-id>`)
    - **macOS:** `~/Library/Application Support/FeatherMCP/sessions/<run-id>`
    - **Windows:** `%LOCALAPPDATA%\FeatherMCP\sessions\<run-id>` (falls back to `~/.feather-mcp` if `LOCALAPPDATA` is unset)
  - **Persistent (`FEATHER_MCP_PROFILE_DIR`):** Point `FEATHER_MCP_PROFILE_DIR` at a dedicated directory to retain cookies and storage across runs. Run one MCP server process per persistent profile directory.
- **Automatic orphan cleanup:** While active, the server writes a run record at `<dataRoot>/running/<run-id>.json` storing `serverPid`, `featherPid`, the random loopback DevTools `wsUrl`, `dataDir`, and `temporary` flag. If a server terminates abruptly, the next startup detects the dead `serverPid`, verifies the exact headless instance by connecting to its recorded loopback `wsUrl` (avoiding PID-reuse collisions with interactive Feather windows), issues `Browser.close`, terminates the process tree if needed, and removes the stale temporary session folder.

---

## Quickstart

### 1. Prerequisites & Build

Requires **Node.js 22+** and **Feather Browser `v1.5.1`** from [GitHub Releases](https://github.com/ShikeChen01/feather-browser/releases/latest) or a local `cargo build --release` checkout (uses system Chromium/Chrome on Linux and macOS, or system WebView2 on Windows).

On Linux and macOS, put the unpacked program where the server looks for it (on macOS the folder is `feather-macos-arm64` or `feather-macos-x64`), or set `FEATHER_BIN` to its full path (the Windows installer needs no extra step):

```sh
mkdir -p ~/.local/bin && cp feather-linux-x64/feather ~/.local/bin/
```

Then build the server:

```sh
cd mcp
npm install
npm run build
```

### 2. Register with Your MCP Client

Replace `<path-to-feather-browser>` with your absolute checkout path.

#### Claude Code

```sh
# Native mode (46 feather_* tools)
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

### 3. Container & Persistent Profile Configurations

#### Linux Containers / Docker (`FEATHER_NO_SANDBOX=1` or `--no-sandbox`)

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

#### Persistent Profile (retain cookies and session storage across runs)

```sh
claude mcp add --scope user \
  --env FEATHER_MCP_PROFILE_DIR=/path/to/feather-agent-profile \
  feather -- node <path-to-feather-browser>/mcp/dist/index.js
```

---

## Compatibility Modes (`--compat playwright` & `--compat devtools`)

Existing `@playwright/mcp` or `chrome-devtools-mcp` setups can point to `feather-mcp-server` with `--compat playwright` or `--compat devtools` while keeping their existing tool names and schemas.

| Mode (`--compat` / `FEATHER_MCP_COMPAT`) | Tool Schema | Tools | Automated Verification |
| --- | --- | --- | --- |
| `feather` *(default)* | Native `feather_*` | **46** | `npm run smoke` (**49/49**) |
| `playwright` | `@playwright/mcp` (`browser_*`) | **57** | `npm run smoke:compat` (**17/17**) |
| `devtools` | `chrome-devtools-mcp` | **32** | `npm run smoke:devtools` (**9/9**) |
| `both` | `feather` + `playwright` combined | **103** | Verified in `smoke:compat` |
| `all` | `feather` + `playwright` + `devtools` combined | **135** | Verified in `smoke:devtools` |

### 1. `@playwright/mcp` Schema (`--compat playwright`, 57 `browser_*` Tools)

**Before (`@playwright/mcp`):**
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

**After (`feather-mcp-server --compat playwright`):**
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

```sh
# Claude Code (CLI flag or FEATHER_MCP_COMPAT=playwright)
claude mcp add --scope user playwright -- node <path-to-feather-browser>/mcp/dist/index.js --compat playwright
```

#### All 57 `@playwright/mcp` Tools Supported (`--compat playwright`)

| Category | Supported `browser_*` Tools | Native `feather_*` Equivalent |
| --- | --- | --- |
| **Navigation & Tabs (5)** | `browser_navigate`, `browser_navigate_back`, `browser_tabs`, `browser_wait_for`, `browser_close` | `feather_navigate`, `feather_go_back`, `feather_*_tab`, `feather_wait_for`, `feather_stop` |
| **Reading, Export & Eval (4)** | `browser_snapshot`, `browser_take_screenshot`, `browser_pdf_save`, `browser_evaluate` | `feather_snapshot`, `feather_screenshot`, `feather_pdf`, `feather_evaluate` |
| **DOM Interaction & Forms (11)** | `browser_click`, `browser_hover`, `browser_drag`, `browser_type`, `browser_select_option`, `browser_fill_form`, `browser_file_upload`, `browser_press_key`, `browser_resize`, `browser_handle_dialog`, `browser_emulate_media` | `feather_click`, `feather_hover`, `feather_drag`, `feather_type`, `feather_select_option`, `feather_fill_form`, `feather_upload_file`, `feather_press_key`, `feather_resize`, `feather_handle_dialog`, `feather_emulate` |
| **Vision Coordinate Mouse (6)** | `browser_mouse_move_xy`, `browser_mouse_click_xy`, `browser_mouse_down`, `browser_mouse_up`, `browser_mouse_drag_xy`, `browser_mouse_wheel` | `feather_mouse` (`action="move"\|"click"\|"down"\|"up"\|"drag"\|"wheel"`) |
| **Console & Network Routing (7)** | `browser_console_messages`, `browser_network_requests`, `browser_network_request`, `browser_route`, `browser_route_list`, `browser_unroute`, `browser_network_state_set` | `feather_console_messages`, `feather_network_requests`, `feather_get_network_request`, `feather_mock_network`, `feather_emulate` (`network_conditions`) |
| **Cookies (5)** | `browser_cookie_list`, `browser_cookie_get`, `browser_cookie_set`, `browser_cookie_delete`, `browser_cookie_clear` | `feather_get_cookies`, `feather_set_cookie`, `feather_delete_cookies`, `feather_clear_cookies` |
| **Web Storage & State (12)** | `browser_localstorage_list`, `browser_localstorage_get`, `browser_localstorage_set`, `browser_localstorage_delete`, `browser_localstorage_clear`, `browser_sessionstorage_list`, `browser_sessionstorage_get`, `browser_sessionstorage_set`, `browser_sessionstorage_delete`, `browser_sessionstorage_clear`, `browser_storage_state`, `browser_set_storage_state` | `feather_storage` (`storage="local"\|"session"\|"state"`) |
| **Verify & Tracing (7)** | `browser_verify_element_visible`, `browser_verify_text_visible`, `browser_verify_list_visible`, `browser_verify_value`, `browser_generate_locator`, `browser_start_tracing`, `browser_stop_tracing` | `feather_verify`, `feather_trace_start`, `feather_trace_stop` |

### 2. `chrome-devtools-mcp` Schema (`--compat devtools`, 32 Tools)

**Before (`chrome-devtools-mcp`):**
```json
{
  "mcpServers": {
    "chrome-devtools": {
      "command": "npx",
      "args": ["-y", "chrome-devtools-mcp@latest", "--headless"]
    }
  }
}
```

**After (`feather-mcp-server --compat devtools`):**
```json
{
  "mcpServers": {
    "chrome-devtools": {
      "command": "node",
      "args": ["<path-to-feather-browser>/mcp/dist/index.js", "--compat", "devtools"]
    }
  }
}
```

```sh
# Claude Code (CLI flag or FEATHER_MCP_COMPAT=devtools)
claude mcp add --scope user chrome-devtools -- node <path-to-feather-browser>/mcp/dist/index.js --compat devtools

# Or expose all 135 tools (feather + playwright + devtools) simultaneously
claude mcp add --scope user feather -- node <path-to-feather-browser>/mcp/dist/index.js --compat all
```

#### All 32 `chrome-devtools-mcp` Tools Supported (`--compat devtools`)

| Category | Supported `chrome-devtools-mcp` Tools | Native `feather_*` Equivalent |
| --- | --- | --- |
| **Pages & Navigation (6)** | `list_pages`, `select_page`, `new_page`, `close_page`, `navigate_page`, `wait_for` | `feather_list_tabs`, `feather_select_tab`, `feather_new_tab`, `feather_close_tab`, `feather_navigate`, `feather_wait_for` |
| **Input & Forms (10)** | `click`, `click_at`, `hover`, `drag`, `fill`, `fill_form`, `type_text`, `press_key`, `upload_file`, `handle_dialog` | `feather_click`, `feather_mouse`, `feather_hover`, `feather_drag`, `feather_type`, `feather_fill_form`, `feather_press_key`, `feather_upload_file`, `feather_handle_dialog` |
| **Emulation, Snapshot & Script (5)** | `emulate`, `resize_page`, `take_snapshot`, `take_screenshot`, `evaluate_script` | `feather_emulate`, `feather_resize`, `feather_snapshot`, `feather_screenshot`, `feather_evaluate` |
| **Console, Network & Styles (7)** | `list_console_messages`, `get_console_message`, `list_network_requests`, `get_network_request`, `get_css_styles`, `mock_network`, `remove_network_mock` | `feather_console_messages`, `feather_get_console_message`, `feather_network_requests`, `feather_get_network_request`, `feather_get_styles`, `feather_mock_network` |
| **Tracing, Insights & Heap (4)** | `performance_start_trace`, `performance_stop_trace`, `performance_analyze_insight`, `take_heapsnapshot` | `feather_trace_start`, `feather_trace_stop`, `feather_performance_insights`, `feather_heap_snapshot` |

---

## Complete 46-Tool Native Reference (`--compat feather`)

**Shared parameter conventions:**
- **`tab_id`**: Optional tab identifier (e.g. `"t2"` from `feather_list_tabs`). Acts on that tab directly without changing the active tab; omit to use the active tab.
- **Element target (`ref` / `selector` / `label`)**: Interaction and inspection tools accept exactly one of `ref` (e.g. `"e12"` from the page outline), `selector` (CSS selector, first match), or `label` (visible text, case-insensitive, exact match preferred).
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
| `feather_screenshot` | `tab_id`, `full_page` (`false`), `save_to` *(abs `.png`)* | Capture the visible viewport (default `1280x840`) or full page height (up to `6000` px) as PNG, returned inline (up to `3.5 MB`) and/or written exclusively to disk (`wx`). |
| `feather_pdf` | `save_to` *(req, abs `.pdf`)*, `landscape`, `print_background`, `scale` (`0.1`–`2.0`), `paper_width` (`8.5`), `paper_height` (`11.0`), `margin_top`/`bottom`/`left`/`right` (`0.4`), `page_ranges`, `tab_id` | Render the tab under `@media print` CSS rules and save a PDF document (dimensions and margins in inches; refuses to overwrite existing files). |
| `feather_wait_for` | `text`, `text_gone`, `selector` *(at most one)*, `timeout_ms` (`10000`), `tab_id`, `include_snapshot` (`false`) | Wait until text appears, disappears, or a CSS selector matches (including inside same-origin iframes), or wait for `timeout_ms` when no condition is given. |
| `feather_evaluate` | `code` *(req)*, `timeout_ms` (`10000`), `tab_id` | Evaluate JavaScript in the page and return the final expression value. Awaits returned promises and formats DOM nodes with usable `eN` refs. |

### 2. Interaction, Forms, Coordinate Mouse & Assertions (13 Tools)

| Tool | Key Parameters | Description |
| --- | --- | --- |
| `feather_click` | `ref` \| `selector` \| `label`, `double` (`false`), `tab_id`, `include_snapshot` | Scroll an element into view and single- or double-click it (supports same-origin iframes and verified pointer dispatch). |
| `feather_hover` | `ref` \| `selector` \| `label`, `tab_id`, `include_snapshot` | Move the pointer onto an element without clicking, firing `mouseover`/`mouseenter`/`pointerover`/`pointerenter` and triggering `:hover` states. |
| `feather_drag` | `source_ref` \| `source_selector` \| `source_label`, `target_ref` \| `target_selector` \| `target_label`, `tab_id`, `include_snapshot` | Drag a source element onto a target element with real pointer drag events and HTML5 `DataTransfer` (`dragstart`/`dragenter`/`dragover`/`drop`/`dragend`). |
| `feather_mouse` | `action` *(req: `"move"` \| `"click"` \| `"down"` \| `"up"` \| `"drag"` \| `"wheel"`)*, `x`, `y`, `end_x`, `end_y`, `delta_x`, `delta_y`, `button` (`"left"` \| `"right"` \| `"middle"`), `click_count` (`1`–`3`), `modifiers`, `tab_id`, `include_snapshot` | Send coordinate-based pointer actions directly via CDP `Input.dispatchMouseEvent` for canvas apps, sliders, context menus, and exact `(x, y)` viewport coordinates. |
| `feather_type` | `ref` \| `selector` \| `label`, `text` *(req)*, `clear` (`true`), `submit` (`false`), `tab_id`, `include_snapshot` | Enter text into a text field, search box, or textarea (passwords masked in output); optionally append (`clear=false`) or press Enter (`submit=true`). |
| `feather_select_option` | `ref` \| `selector` \| `label`, `option` \| `index`, `tab_id`, `include_snapshot` | Select an option in a native `<select>` element by visible text, `value` attribute, or 0-based `index`. |
| `feather_fill_form` | `fields` *(req, 1–50 `{ ref\|selector\|label, value }`)*, `submit` (`false`), `tab_id`, `include_snapshot` | Batch-fill text inputs/textareas (`string`), `<select>` menus (`string`), checkboxes/radios/switches (`boolean`), and `<input type="file">` (`string` or `string[]`) in one call. |
| `feather_upload_file` | `ref` \| `selector` \| `label`, `paths` *(req, 1–20 abs paths)*, `tab_id`, `include_snapshot` | Attach local files (up to `8 MB` per file, `16 MB` total) to `<input type="file">` via CDP `DOM.setFileInputFiles`, creating real `File`/`FileList` objects and firing `input` and `change`. |
| `feather_press_key` | `key` *(req)*, `tab_id`, `include_snapshot` | Press a key or modifier chord (`Enter`, `Tab`, `Escape`, `Backspace`, `Delete`, `Space`, arrows, `Home`/`End`/`PageUp`/`PageDown`, `F1`–`F12`, `Control+A`, `Shift+Tab`) in the focused element. |
| `feather_scroll` | `direction` (`"down"` \| `"up"` \| `"top"` \| `"bottom"`), `pages` (`1`), `ref` \| `selector` \| `label`, `tab_id` | Scroll the viewport using wheel input by screen multiples, to top/bottom, or to bring a specific element into view. |
| `feather_resize` | `width` (`1`–`8192`), `height` (`1`–`8192`), `device_scale_factor` (`0.25`–`4`, default `1`), `reset` (`false`), `tab_id` | Set custom CSS viewport dimensions and DPR (persists across `feather_screenshot`, including `full_page=true`), or pass `reset=true` to restore `1280x840`. |
| `feather_handle_dialog` | `accept`, `prompt_text` *(requires `accept=true`)*, `clear` (`false`), `tab_id`, `response_format` | Configure non-blocking answers for upcoming `alert()`/`confirm()`/`prompt()` dialogs and read or clear recorded dialog history. |
| `feather_verify` | `check` *(req: `"element_visible"` \| `"text_visible"` \| `"list_visible"` \| `"value"` \| `"generate_locator"`)*, `ref` \| `selector` \| `label`, `role`, `accessible_name`, `text`, `items`, `expected_value`, `tab_id`, `response_format` | Run deterministic visibility/value assertions or generate a verified unique CSS selector and Playwright locator string for any element. |

### 3. Debugging, Network Mocking, Emulation & Profiling (12 Tools)

| Tool | Key Parameters | Description |
| --- | --- | --- |
| `feather_console_messages` | `level` (`"all"` \| `"log"` \| `"info"` \| `"warn"` \| `"warning"` \| `"error"` \| `"debug"`), `contains`, `clear` (`false`), `limit` (`100`), `offset` (`0`), `tab_id`, `response_format` | Read `console.*` messages and uncaught JavaScript exceptions captured via CDP from page startup onward, with level/text filtering and buffer clearing. |
| `feather_get_console_message` | `id` *(req)*, `tab_id`, `response_format` | Return the full untruncated console message or uncaught exception by numeric ID, including timestamp, source location, and stack trace. |
| `feather_network_requests` | `url_contains`, `status_min`, `status_max`, `failed_only` (`false`), `clear` (`false`), `limit` (`100`), `offset` (`0`), `tab_id`, `response_format` | List HTTP/HTTPS document, API, script, stylesheet, and subresource requests captured via CDP for a tab, each with a numeric `request_id`. |
| `feather_get_network_request` | `request_id` *(req)*, `include_body` (`true`), `max_body_chars` (`8000`), `tab_id`, `response_format` | Inspect full request/response headers, redirect final URL, timing, byte counts, and response body preview (up to `64 KB` captured for text/JSON/HTML/CSS/JS/XML). |
| `feather_set_headers` | `headers` *(req `Record<string, string>`)*, `tab_id` | Attach custom extra HTTP headers (e.g. `Authorization`, `X-API-Key`, `Accept-Language`) to outgoing requests for a tab; pass `{}` to clear. (`Cookie`, `Host`, and `Content-Length` are browser-managed.) |
| `feather_mock_network` | `rules` *(up to 64 `{ url_pattern, action, status?, headers?, body?, error_reason? }`)*, `clear` (`false`), `tab_id` | Intercept outgoing requests via `Fetch.*` using glob patterns (`*`, `?`): `"fulfill"` with synthetic status/headers/body, `"abort"` with an error reason, or `"continue"` with extra headers. Pass `clear=true` to disable. |
| `feather_emulate` | `media` (`"screen"` \| `"print"` \| `""`), `color_scheme` (`"light"` \| `"dark"` \| `""`), `reduced_motion` (`"reduce"` \| `"no-preference"` \| `""`), `user_agent`, `accept_language`, `platform`, `timezone`, `locale`, `latitude` + `longitude` + `accuracy`, `clear_geolocation`, `javascript_disabled`, `cache_disabled`, `network_conditions` (`"online"` \| `"offline"` \| `"slow-3g"` \| `"fast-3g"` \| `"4g"`), `cpu_throttling_rate` (`1`–`20`), `tab_id` | Configure CSS media queries, User-Agent/Accept-Language/platform, IANA timezone, BCP 47 locale, GPS geolocation, JavaScript toggle, HTTP cache bypass, network throttling profiles, and 1x–20x CPU throttling in a single call. |
| `feather_get_styles` | `ref` \| `selector` \| `label`, `properties`, `all` (`false`), `tab_id`, `response_format` | Read computed CSS styles (`window.getComputedStyle`) and bounding box geometry (`x`, `y`, `width`, `height`) for an element (curated ~50 key properties by default, custom `properties[]`, or `all=true`). |
| `feather_trace_start` | `categories`, `reload` (`false`), `tab_id` | Start a Chrome DevTools performance trace via CDP `Tracing.start` (optionally reloading immediately to capture the full page-load timeline). |
| `feather_trace_stop` | `path`, `tab_id`, `response_format` | Stop the active trace via CDP `Tracing.end`, optionally save raw Chrome trace JSON to `path` (loadable in Chrome DevTools Performance panel), and summarize duration, event counts, and long tasks. |
| `feather_performance_insights` | `tab_id`, `response_format` | Analyze runtime performance metrics and Core Web Vitals: Navigation Timing (DNS, TCP, TTFB, DCL, Load), Paint Timing (FP, FCP, LCP), CLS, slowest resources & transfer bytes, DOM node count, and V8 JS heap usage. |
| `feather_heap_snapshot` | `path`, `tab_id`, `response_format` | Capture a full V8 JavaScript heap snapshot via CDP `HeapProfiler.takeHeapSnapshot`, write a `.heapsnapshot` file (loadable in Chrome DevTools Memory panel), and report size, node/edge counts, and JS heap memory. |

### 4. Tabs, Cookies, Web Storage & Lifecycle (11 Tools)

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
| `feather_storage` | `storage` *(req: `"local"` \| `"session"` \| `"state"`)*, `action` *(req: `"list"` \| `"get"` \| `"set"` \| `"delete"` \| `"clear"` \| `"export"` \| `"import"`)*, `key`, `value`, `path`, `state_json`, `tab_id`, `response_format` | Full CRUD on `localStorage` and `sessionStorage`, plus Playwright-compatible `storageState` JSON export/import (cookies + origin `localStorage`, inline or file-backed). |
| `feather_status` | `response_format` | Report running state, Feather version, PID, process-tree working set memory (browser + tabs), profile path, open tabs, and loopback CDP WebSocket endpoint. |
| `feather_stop` | *(none)* | Close all tabs and shut down Feather cleanly, removing any temporary session profile. Restarts automatically on the next browsing call. |

---

## Example Workflows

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

### 3. Device, Network, CPU, Locale, Geo & Dark-Mode Emulation

Test a localized mobile dark-mode storefront from Tokyo on a `fast-3g` connection with `4x` CPU throttling and cache bypassed, then capture a full-page PNG:

```json
// 1. Configure media queries, UA, timezone, locale, geolocation, network, CPU, and cache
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
    "network_conditions": "fast-3g",
    "cpu_throttling_rate": 4,
    "cache_disabled": true
  }
}

// 2. Resize viewport to mobile dimensions with 2x DPR
{ "tool": "feather_resize", "arguments": { "width": 390, "height": 844, "device_scale_factor": 2 } }

// 3. Load and capture a full-page screenshot saved to disk
{ "tool": "feather_navigate", "arguments": { "url": "https://shop.example.com", "include_snapshot": false } }
{ "tool": "feather_screenshot", "arguments": { "full_page": true, "save_to": "/tmp/tokyo-mobile-dark.png" } }
```

### 4. Performance Tracing, Core Web Vitals & V8 Heap Audit

Record a Chrome DevTools trace across a page reload, analyze Core Web Vitals, and capture a V8 `.heapsnapshot`:

```json
// 1. Navigate to the target page
{ "tool": "feather_navigate", "arguments": { "url": "https://app.example.com/dashboard", "include_snapshot": false } }

// 2. Start a CDP trace with immediate reload to capture the full load timeline
{ "tool": "feather_trace_start", "arguments": { "reload": true } }

// 3. Stop the trace, save Chrome DevTools trace JSON, and read long-task summary
{ "tool": "feather_trace_stop", "arguments": { "path": "/tmp/dashboard-trace.json" } }

// 4. Inspect FP/FCP/LCP/CLS, resource transfer bytes, and V8 heap snapshot
{ "tool": "feather_performance_insights", "arguments": { "response_format": "json" } }
{ "tool": "feather_heap_snapshot", "arguments": { "path": "/tmp/dashboard.heapsnapshot" } }
```

### 5. `@media print` PDF Generation

Render a generated HTML report offline with `feather_set_content` (or navigate to a live dashboard URL) and export a landscape PDF file:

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

### 6. Authenticated Multi-Tab Research & `storageState` Reuse

Import a Playwright-compatible `storageState` JSON (cookies + `localStorage`) or pre-seed headers, open multiple tabs, and query each background tab directly by `tab_id`:

```json
// 1. Open the base origin and restore Playwright storageState (cookies + localStorage)
{ "tool": "feather_navigate", "arguments": { "url": "https://docs.internal.example.com", "include_snapshot": false } }
{ "tool": "feather_storage", "arguments": { "storage": "state", "action": "import", "path": "/abs/path/to/auth-state.json" } }
{ "tool": "feather_set_headers", "arguments": { "headers": { "Authorization": "Bearer api_token_123" } } }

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
| `FEATHER_MCP_COMPAT` / `--compat` | `"feather"` | `"feather"` \| `"playwright"` \| `"devtools"` \| `"both"` \| `"all"` | Select native `feather_*` (46), Playwright `browser_*` (57), DevTools (32), `both` (`feather` + `playwright`, 103), or `all` (135). |
| `FEATHER_MCP_NAV_TIMEOUT_MS` | `45000` | `1000`–`300000` ms | Default maximum duration for page navigation and reload calls. |
| `FEATHER_MCP_COMMAND_TIMEOUT_MS` | `20000` | `1000`–`300000` ms | Default maximum duration for individual CDP commands. |
| `FEATHER_MCP_LAUNCH_TIMEOUT_MS` | `45000` | `1000`–`120000` ms | Maximum wait time for headless Feather startup and DevTools port binding. |

### Executable Lookup Order

When `FEATHER_BIN` is unset, `feather-mcp-server` resolves `feather` / `feather.exe` in order:
1. Repository-local build (`../target/release/feather[.exe]`, then `../target/debug/feather[.exe]`) inside a `feather-browser` checkout.
2. Platform install paths:
   - **Linux:** `/usr/local/bin`, `/usr/bin`, `~/.local/bin`, `~/.cargo/bin`
   - **macOS:** `/Applications/Feather.app/Contents/MacOS/feather`, `/opt/homebrew/bin`, `/usr/local/bin`, `~/.local/bin`
   - **Windows:** `%LOCALAPPDATA%\Programs\Feather`, `%ProgramFiles%\Feather`, `%ProgramFiles(x86)%\Feather`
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

### End-to-End Verification (75 / 75 Automated Checks)

Run all three automated integration suites against a local headless Feather Browser `v1.5.1` instance:

```sh
cd mcp
npm ci
npm run build
npm run smoke           # 49/49 checks across all 46 native feather_* tools
npm run smoke:compat    # 17/17 checks across all 57 @playwright/mcp browser_* tools & --compat both (103 tools)
npm run smoke:devtools  #  9/9  checks across all 32 chrome-devtools-mcp tools & --compat all (135 tools)
```

Set `SMOKE_VERBOSE=1` to print every tool request and response during any smoke run.

---

## Related Documentation

- [`mcp/README.md`](../mcp/README.md) — Package layout and quick reference inside `mcp/`.
- [`docs/ARCHITECTURE.md`](ARCHITECTURE.md) — Feather Browser `v1.5.1` architecture across Linux, macOS, and Windows.
- [`docs/USER_GUIDE.md`](USER_GUIDE.md) — Installing Feather, CLI flags, Playwright/Puppeteer CDP connections, and the loopback HTTP control API.
- [`docs/DEVELOPER.md`](DEVELOPER.md) — Building, testing, and releasing Feather Browser `v1.5.1` and `feather-mcp-server`.
