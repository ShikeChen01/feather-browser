# Feather

A small tabbed web browser for Windows, written in Rust and C++, built around one goal: background tabs should not cost memory.

Feather is **not** a copy of Chrome. Chrome's engine is tens of millions of lines; nobody rewrites that. Feather is a new browser shell (window, tabs, address bar, memory manager, tracker blocker) that renders pages with WebView2, the Chromium-based engine that ships with Windows 11. Pages look and behave as they do in Chrome or Edge. What differs is everything around the page, and that is where the memory goes.

## Run it

```
cargo build --release
target\release\feather.exe                 # reopen last session (WebView2, default)
target\release\feather.exe example.com     # open one or more addresses
```

Needs Rust 1.88+, the MSVC C++ build tools, and the WebView2 runtime (preinstalled on Windows 11).

### Experimental sandboxed Rust engine (`--engine feather`)

Feather can also render content tabs with its own clean-room Rust browser engine (`engine/`), running each live tab inside a Windows **AppContainer + Low-IL + Kernel ACG + private desktop + strict handles + Job Object** content worker (`feather-viewer.exe --content-worker`) with zero-copy shared-memory RGBA8888 frame presentation (`StretchDIBits`), shared brokered HTTP/cookie/cache profile (`feather-profile`), built-in tracker blocking (`assets/blocklist.txt`), background `CompactMemory` trimming, full tab unloading (0 MB), and a native `feather-cdp` DevTools server that never exposes the toolbar.

Build the content worker binary first:

```powershell
# Inside engine/
cargo build --release -p feather-viewer --bin feather-viewer --target-dir target/viewer
```

Then run Feather with `--engine feather` (or set `"engine": "feather"` in `%LOCALAPPDATA%\Feather\config.json`):

```powershell
# Windowed GUI with Feather's sandboxed Rust engine
target\release\feather.exe --engine feather https://example.com

# Windowed GUI + live feather-cdp server (toolbar WebView2 stays isolated, never gets CDP)
target\release\feather.exe --engine feather --remote-debugging-port 9222 https://example.com

# Headless broker + CDP server for automated / Playwright testing (port 0 = ephemeral OS port)
target\release\feather.exe --engine feather --headless --remote-debugging-port 0
target\release\feather.exe --engine feather --headless --remote-debugging-port 0 --close-after-ms 300

# Override worker binary path explicitly (otherwise auto-discovered next to feather.exe,
# via FEATHER_WORKER_EXE, or under engine/target/{viewer/,}{release,debug}/feather-viewer.exe)
target\release\feather.exe --engine feather --worker-exe path\to\feather-viewer.exe
```

Supported CLI flags:

| Flag | Meaning |
| --- | --- |
| `--engine <webview2\|feather>` | Select content rendering engine (overrides `config.json`). |
| `--remote-debugging-port <port>` | Enable CDP on `127.0.0.1:<port>` (in `--engine feather`, `0` selects an ephemeral OS port). |
| `--remote-allow-origins <csv>` | Allowed `Origin` headers for `feather-cdp` (e.g. `*` or `http://localhost:3000`). |
| `--worker-exe <path>` | Explicit path to `feather-viewer.exe` content worker binary. |
| `--headless` | Run `--engine feather` broker + CDP without creating a Win32/WebView2 GUI window. |
| `--close-after-ms <ms>` | Exit cleanly after `<ms>` milliseconds (for automated smoke/CDP tests). |

## How it saves memory

| What | When | Effect |
| --- | --- | --- |
| Empty tabs have no renderer | always | A new tab costs nothing until you load a page. |
| Restored tabs stay unloaded | at start-up | Only the tab on screen is loaded; the rest load when clicked. |
| Low-memory mode | the moment a tab goes to the background | WebView2 trims the tab's memory. |
| Freeze | after 30 s in the background | Scripts and timers stop; marked `zz`. |
| Unload | after 10 min in the background | The renderer is closed, only the URL is kept; marked `off`. Click to reload. |
| Memory budget | whenever the whole browser passes 1200 MB | Least recently used background tabs are unloaded until it fits. |
| Tracker blocking | every request | Requests to about 200 ad and tracking domains never leave the machine, so their scripts are never downloaded or run. |
| Minimised window | while minimised | The visible tab is frozen too (never unloaded). |

Tabs playing audio are never frozen or unloaded. Clicking the memory figure in the toolbar unloads every background tab immediately.

## Measured

Ten sites (Wikipedia, GitHub, Stack Overflow, BBC News, CNN, The Verge, ESPN, YouTube, Amazon, Microsoft), each tab brought to the front for 8 seconds, measured about 20 seconds after the last one. The figure is the summed private working set of every process in the browser's tree, which is what Task Manager adds up. Chrome ran with a fresh profile and no extensions.

| Browser and state | Memory | Processes |
| --- | ---: | ---: |
| Chrome, 10 tabs | 2,336 MB | 67 |
| Feather, blocking off, nothing frozen | 1,776 MB | 56 |
| Feather, nothing frozen | 1,106 MB | 26 |
| Feather, defaults, 60 s later (9 tabs frozen) | 416 MB | 26 |
| Feather, background tabs unloaded | 323 MB | 10 |

How to read this:

- These are single runs on live sites whose ads change between loads. Treat them as rough sizes, not precise ratios.
- With blocking off and nothing frozen, Feather is still a Chromium engine doing the same work. The remaining gap to Chrome is the lighter shell.
- Most of the "nothing frozen" saving is tracker blocking: ad frames each get their own process (56 processes without it, 26 with).
- Freezing moves memory out of RAM but does not free it: committed memory was still about 1.9 GB in the frozen row. Unloading is what actually releases it (about 0.6 GB committed afterwards).
- The "blocking off" row was measured on an earlier build with `process_per_site` on; the other Feather rows are the shipped defaults.

## Settings

`%LOCALAPPDATA%\Feather\config.json` is written on first run:

| Key | Default | Meaning |
| --- | --- | --- |
| `engine` | `"webview2"` | Rendering engine for content tabs: `"webview2"` (default) or `"feather"` (sandboxed Rust engine). |
| `search_url` | Google | Search engine; `{}` is replaced by the query. |
| `suspend_after_secs` | `30` | Background time before a tab is frozen. `0` turns it off. |
| `discard_after_secs` | `600` | Background time before a tab is unloaded. `0` turns it off. |
| `memory_budget_mb` | `1200` | Total budget that triggers unloading. `0` turns it off. |
| `block_trackers` | `true` | Tracker blocking at start-up (the shield button toggles it). |
| `restore_session` | `true` | Reopen the previous tabs. |
| `process_per_site` | `false` | Tabs of the same site share one process. Fewer processes and less committed memory, but more RAM in use in my test (198 MB against 154 MB for four Wikipedia tabs) and one crash closes them all. |
| `remote_debugging_port` | `0` | Port on 127.0.0.1 for the Chrome DevTools Protocol, so agents, Puppeteer or Playwright can drive the browser. `0` keeps it closed. The port has no password: any program on this machine that connects controls every tab. |

The window reopens where it was closed, maximised if it was (`window.json` in the same folder), unless that spot is no longer on a connected monitor.

To block more, put a `blocklist.txt` next to `config.json`: one domain per line, or any hosts-format list. The profile (cookies, cache, saved passwords) is in the `profile` folder beside it. Set `FEATHER_DATA_DIR` to use a different folder.

## Extensions and automation (experimental)

Create an `extensions` folder next to `config.json` and put unpacked Chrome extensions in it, one folder each. Feather installs new or changed folders when the first page loads and removes an extension when its folder is deleted. As in Chrome, a newly installed extension only reaches pages loaded after it. There is no install page yet, no Chrome Web Store install, and no toolbar button or popup for an extension.

Extensions run in the profile the tabs use. The toolbar has a profile of its own, so an extension can neither see nor script it. When `remote_debugging_port` is non-zero, the toolbar also runs in its own isolated WebView2 environment (`ui-profile`, without debugging or extensions), so DevTools Protocol clients cannot see or script Feather's interface; when `remote_debugging_port` is `0`, everything shares one environment with no extra process overhead.

Known gaps:

- `chrome.tabs.create` opens the tab but returns nothing to the extension.
- Every tab looks like its own window (of type `popup`) to an extension.
- `chrome.identity.getAuthToken` (Google account tokens) is not available.
- Tabs opened through the DevTools Protocol appear as separate windows, not Feather tabs.
- A popup opened by a page is not reported to automation tools as belonging to that page.

## Tests against outside standards

Measured on 2026-11-24 (WebView2 runtime 158); raw results are in `docs/results`.

| Standard | Feather | Stock Chromium 159 |
| --- | ---: | ---: |
| Playwright's own page tests, all 136 spec files | 2,544 pass, 46 fail, 56 skipped | 2,620 pass, 0 fail, 21 skipped |
| Extension API probe, 67 checks | 64 pass | 65 pass |
| DevTools Protocol probe, 17 checks | 16 pass | 17 pass |

- **Playwright page tests.** Of Feather's 46 failures, 35 are the popup gap above (every test that waits for a `popup` event), 3 are key presses lost right after a navigation (about one keyboard test in ten loses its first key; cause unknown), 2 are a mouse press that never arrives on `<frameset>` pages and a file picker that opens for real in a visible browser, and the other 6 come from the harness or are expected (`navigator.webdriver`, uploads over 50 MB, storage shared between tests, one timeout that did not repeat). Feather skips 35 more tests than the baseline, 30 of them by Playwright's own rules for a visible browser. The breakdown is in `docs/results/2026-11-24-playwright-full-triage.md`.
- **Extension API probe.** `tools/probe-extension` reports which `chrome.*` calls answer sensibly; that is weaker than matching Chrome in every detail. The one check that differs between the two browsers is `chrome.tabs.create`. Two checks fail in both.
- **DevTools Protocol probe.** The single failure in the 2026-11-24 run was the exposed toolbar, which is now isolated into its own WebView2 environment when `remote_debugging_port` is set.

To run them (the browser needs `remote_debugging_port` set and one tab open):

```
node tools/cdp-probe.mjs 9811 all                 # both probes
node tests/playwright/run.mjs page-goto.spec.ts   # Playwright page tests
```

The Playwright run needs a built checkout of the Playwright repository in `third_party/playwright`; `tests/playwright/run.mjs` explains the set-up. Chromium's own extension tests are not in this list: they need Chromium's C++ test harness and cannot be pointed at another browser as they are.

## Keys

| Key | Action |
| --- | --- |
| `Ctrl+T` / `Ctrl+W` / `Ctrl+Shift+T` | New tab / close tab / reopen closed tab |
| `Ctrl+Tab` / `Ctrl+Shift+Tab` | Next / previous tab |
| `Ctrl+1`…`Ctrl+8`, `Ctrl+9` | Go to tab N / last tab |
| `Ctrl+L`, `Alt+D`, `F6` | Address bar |
| `F5`, `Alt+Left`, `Alt+Right` | Reload, back, forward |
| `F11` | Full screen |
| `F12`, `Ctrl+F`, `Ctrl+P`, `Ctrl` + wheel | Developer tools, find, print, zoom (provided by WebView2) |

Middle-click a tab to close it.

## What it does not have

- Bookmarks, a history page, sync, profiles, private windows, a settings page, multiple windows, tab dragging, address suggestions.
- An unloaded tab reloads from its URL: its back/forward history, scroll position and anything typed into a form are lost.
- The blocker matches host names only. It is not a replacement for a full content blocker.
- Starting a second copy works, but both write the same session file and the last one to close wins.
- Windows only.

## Code

| Path | Language | Role |
| --- | --- | --- |
| `src/main.rs` | Rust | Window, CLI flags, tab list, memory policy, session, headless & GUI event loops. |
| `src/view.rs` | Rust | One tab's WebView2 and its hooks: blocker, shortcuts, freeze, popups. |
| `src/feather_tab.rs` | Rust | Sandboxed Feather engine tab actor (`SandboxedTab`), shared profile & tracker blocklist, worker discovery. |
| `src/feather_cdp_bridge.rs` | Rust | Live `feather-cdp` server bridge for windowed & headless `--engine feather` modes. |
| `src/surface_host.rs` | Rust | Safe wrapper over the Win32 child HWND framebuffer host. |
| `src/input.rs` | Rust | Turns address-bar text into a URL or a search. |
| `src/config.rs` | Rust | Settings (`EngineKind`, memory policy) and the saved session. |
| `src/extensions.rs` | Rust | Installs the unpacked extensions found in the `extensions` folder. |
| `src/native.rs` | Rust | Bindings to the C++ module. |
| `native/memstat.cpp` | C++ | Adds up memory across the browser's whole process tree. |
| `native/blocker.cpp` | C++ | Allocation-free host matcher run on every request. |
| `native/surface_host.cpp` | C++ | Win32 child HWND RGBA8888->BGRA32 `StretchDIBits` presenter & input router. |
| `ui/index.html` | HTML/JS | Tab strip, toolbar and start page (compiled into the binary). |
| `tools/` | JS | Probe extension and DevTools Protocol checks. |
| `tests/playwright/` | TS/JS | Harness that runs Playwright's page tests against Feather. |
| `assets/blocklist.txt` | text | Built-in blocklist (compiled into the binary). |

`cargo test` runs the unit and end-to-end integration tests for URL handling, CLI & `EngineKind` config parsing, worker auto-discovery, shortcut mapping, tab memory state transitions, WebView2 & Feather toolbar isolation, the blocker, the memory counter, extension change detection, window placement, live sandboxed `FeatherTab` rendering/scripting/Shadow DOM/tracker-blocking/compaction/crash-isolation, and headless `feather-cdp` Playwright-handshake/DOM/input/screenshot flows.
