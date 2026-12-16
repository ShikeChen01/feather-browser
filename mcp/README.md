# Feather MCP Server (`feather-mcp-server`)

The official [Model Context Protocol (MCP)](https://modelcontextprotocol.io) server for [Feather](https://github.com/ShikeChen01/feather-browser). It lets AI agents browse the web using Feather's own pure-Rust rendering and JavaScript engine (`--engine feather`), headless and OS-sandboxed at a fraction of Chromium's memory footprint — no Chromium and no WebView2 involved.

Agents read pages as structured text outlines where every link, button, and form field carries a stable ref (`[Sign in](e4)`), and interact using those refs, visible labels, or CSS selectors. Viewport and full-page PNG screenshots are available when visual layout matters.

## Requirements & Platform Status

- **Node.js 22** or later.
- **Windows (supported today):** Feather 1.2+ installed (`feather.exe` with `feather-viewer.exe` beside it), or a local build from this repository (`.\tools\pack-release.ps1 -Build`). *(Core browsing tools also work with Feather 1.0/1.1; console, network inspection, and dialog tools require Feather 1.2+.)*
- **Linux & Docker (in active development):** The MCP server's TypeScript layer is already cross-platform, and we are actively building the native Linux port of Feather's pure-Rust headless engine (`--engine feather`). Follow our milestone roadmap in [`docs/LINUX_PORT.md`](../docs/LINUX_PORT.md).

Executable lookup order:
1. `FEATHER_BIN` environment variable (if set).
2. Repository-local build (`../target/release/feather.exe`, then `../target/debug/feather.exe`) when run inside a `feather-browser` checkout.
3. Installed Feather (`%LOCALAPPDATA%\Programs\Feather`, `%ProgramFiles%\Feather`, `%ProgramFiles(x86)%\Feather`).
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
# Claude Code (user-wide across projects)
claude mcp add --scope user feather -- node <path-to-feather-browser>/mcp/dist/index.js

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

## Tools (31)

Full Chrome DevTools / Playwright MCP parity built natively on Feather's engine and network broker:

### Navigation & Reading
| Tool | What it does |
| --- | --- |
| `feather_navigate` | Open a URL (optionally in a new tab) and return the page outline |
| `feather_snapshot` | Read the page outline (including same-origin `<iframe>` contents): paged by line, searchable with `contains`, scoped with `selector`, or as a list of controls |
| `feather_screenshot` | Capture a PNG of the viewport or full page (up to 6000 px), inline or saved to disk |
| `feather_go_back`, `feather_go_forward`, `feather_reload` | Tab history navigation |
| `feather_wait_for` | Wait for text to appear/disappear or for a CSS selector to match (including inside same-origin iframes) |
| `feather_evaluate` | Run JavaScript in the page (promises are awaited; elements return usable refs) |

### Interaction, Forms & Viewport
| Tool | What it does |
| --- | --- |
| `feather_click` | Click or double-click an element by ref, visible label, or CSS selector (including inside same-origin iframes) |
| `feather_hover` | Move the pointer over an element to reveal menus, tooltips, or `:hover` styles |
| `feather_drag` | Drag a source element onto a drop target (real pointer dragging + HTML5 `DataTransfer` drag-and-drop events) |
| `feather_type` | Enter text into a field (`submit: true` presses Enter afterwards; passwords masked) |
| `feather_select_option` | Choose an option in a `<select>` control by text, value, or index |
| `feather_fill_form` | Batch-fill multiple controls (textboxes, selects, checkboxes/radios, file inputs) in one call, with optional submit |
| `feather_upload_file` | Attach one or more local files to an `<input type="file">` (real `File` / `FileList` + `input`/`change` events) |
| `feather_press_key` | Press a key or modifier combination (e.g. `Enter`, `Escape`, `Control+A`, `Shift+Tab`) |
| `feather_scroll` | Scroll by screens, to top/bottom, or to an element |
| `feather_resize` | Resize the tab viewport (`width`, `height`, `device_scale_factor`) or `reset: true` back to `1024x768` |
| `feather_handle_dialog` | Configure accept/dismiss/prompt answers for `alert()` / `confirm()` / `prompt()` and read/clear recorded dialog history |

### Debugging, Network & Headers *(Feather v1.2+)*
| Tool | What it does |
| --- | --- |
| `feather_console_messages` | Read `console.log`/`info`/`warn`/`error`/`debug` messages and uncaught JS errors captured natively by Feather's engine (filter by `level` or `contains`, or `clear: true`) |
| `feather_network_requests` | List HTTP/HTTPS document, API, and subresource requests captured natively by Feather's network broker (filter by `url_contains`, status range, or `failed_only: true`) |
| `feather_get_network_request` | Inspect full request/response headers, timing, byte counts, and response body preview (up to 64 KB) for a captured request ID |
| `feather_set_headers` | Set custom extra HTTP headers per tab (e.g. `Authorization`, `X-API-Key`, `Accept-Language`), or pass `{}` to clear |

### Tabs, Cookies & Browser Lifecycle
| Tool | What it does |
| --- | --- |
| `feather_list_tabs`, `feather_new_tab`, `feather_select_tab`, `feather_close_tab` | Multi-tab management (up to 64 tabs; pass `tab_id` to act on background tabs without switching) |
| `feather_get_cookies`, `feather_clear_cookies` | Inspect or clear cookies (values omitted unless `include_values: true`) |
| `feather_status` | Report running state, process memory, open tabs, and CDP endpoint |
| `feather_stop` | Shut Feather down cleanly; it restarts automatically on the next call |

## Runtime Isolation & Lifecycle

- **One private headless Feather per MCP server process.** Started lazily on the first browsing call and shut down cleanly when the client disconnects. Never attaches to or shares state with an interactive Feather browser window.
- **Temporary profile by default.** Cookies and storage live under `%LOCALAPPDATA%\FeatherMCP\sessions\<id>` and are deleted on exit. Set `FEATHER_MCP_PROFILE_DIR` to persist a profile across runs (use one server process per profile directory).
- **Orphan cleanup.** If the server process is killed abruptly, Feather exits with it; any leftover session directory or orphaned headless process identified by its recorded DevTools endpoint is cleaned up on the next startup.

## Configuration

All environment variables are optional:

| Variable | Default | Meaning |
| --- | --- | --- |
| `FEATHER_BIN` | auto-detected | Full path to `feather.exe` |
| `FEATHER_MCP_PROFILE_DIR` | unset (temporary) | Persistent profile directory across runs |
| `FEATHER_MCP_DATA_ROOT` | `%LOCALAPPDATA%\FeatherMCP` | Root folder for temporary profiles and run records |
| `FEATHER_MCP_NAV_TIMEOUT_MS` | `45000` | Maximum duration for a page load (ms) |
| `FEATHER_MCP_COMMAND_TIMEOUT_MS` | `20000` | Maximum duration for other CDP commands (ms) |
| `FEATHER_MCP_LAUNCH_TIMEOUT_MS` | `20000` | Maximum time to wait for Feather startup (ms) |

With Claude Code, pass environment variables during registration:

```sh
claude mcp add --scope user \
  --env FEATHER_MCP_PROFILE_DIR=C:/Users/me/feather-agent-profile \
  feather -- node <path-to-feather-browser>/mcp/dist/index.js
```

## Engine Compatibility & Limitations

The server includes defensive handling so it works cleanly with both current Feather builds and earlier 1.0/1.1 releases (for example, confirming pointer hit targets before mouse presses, handling CSS animations without stalling style reads, and walking the DOM for clean outlines). Recent Feather builds fix all seven underlying headless engine issues directly:

- Headless timers, `fetch()`, `XHR`, and `requestAnimationFrame` wake up automatically without polling CDP traffic.
- `window.scrollTo`, `scrollIntoView`, element scroll properties, `#fragment` links, and keyboard scrolling stay synchronized with rendered frames, hit-testing, and `DOM.getBoxModel`.
- `history.back()`, `history.forward()`, `history.go()`, `pushState`/`replaceState`, and CDP `Page.navigateToHistoryEntry` work natively.
- Script layout incorporates probed image metrics and page fonts so `getBoundingClientRect` and `DOM.getBoxModel` match painted pixels.
- Running CSS animations preserve `StyleCache` across reads without restyling the document on every `getComputedStyle`.
- Script-initiated navigations (`element.click()`, `location.href`) propagate load errors cleanly while preserving the current document.
- `innerText` excludes `<style>`, `<script>`, and hidden subtrees.

Known limits of the MCP surface:
- Currently requires Windows while the Linux port of `--engine feather` is in progress (see [`docs/LINUX_PORT.md`](../docs/LINUX_PORT.md)).
- Screenshots are PNG only (full-page capped at 6000 px).
- Same-origin `<iframe>` documents are included automatically in snapshots, waits, and interactions; cross-origin iframes stay opaque per browser security policy.
- File downloads and browser-level PDF printing are not yet exposed over MCP.
- Built for everyday agent browsing; for apps relying on desktop-heavy APIs (WebAssembly, IndexedDB, Service Workers, WebGL, WebRTC), pair your agent with Feather's Compatibility Host over CDP for full Chrome parity.

## Development & Testing

```sh
cd mcp
npm install
npm run build    # compile src/ to dist/
npm run smoke    # launch the built server and run all 39 end-to-end tool checks
```

`npm run smoke` serves local test pages on `127.0.0.1` and verifies all 31 tools: outlines, hover, drag-and-drop, file upload, batch form filling, viewport resizing, console logs, network request inspection, JavaScript dialogs, custom HTTP headers, same-origin iframes, image-shifted layouts, running CSS animations, multi-tab isolation, cookies, screenshots, error handling, and clean process/profile teardown.

### Package Layout

- `src/index.ts` — CLI entry point, stdio transport, and signal/exit shutdown.
- `src/tools.ts` — MCP tool definitions (all 31 tools), Zod schemas, and agent-facing output formatting.
- `src/tab.ts` — Per-tab browser operations (navigation, outlines, pointer/key/drag/upload input, diagnostics, screenshots).
- `src/engine.ts` — Executable discovery, headless lifecycle, orphan cleanup, and tab registry.
- `src/cdp.ts` — Minimal WebSocket CDP client.
- `src/config.ts` — Environment configuration and limits.
- `page/agent.js` — In-page DOM inspection, iframe traversal, and interaction script (plain ES5; no build step).
- `scripts/smoke.ts` — Full 39-check end-to-end verification suite.
