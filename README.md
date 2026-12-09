# Feather Browser

A lightweight, memory-efficient tabbed web browser for Windows, built in Rust and C++ around one goal: fast browsing where open tabs do not eat your RAM.

Feather **v1.0.0** ships in **two standalone editions** (installable side-by-side with completely isolated profiles!) so you can pick the exact balance of memory savings and web compatibility you want:

- **Feather Browser Lite (`FeatherLiteSetup.exe`)** — Pure-Rust sandboxed engine with a **zero-WebView2 native Win32 toolbar** (**0 `msedgewebview2.exe` processes**, **23.5 MiB** on 1 tab, **103.9 MiB** active → **45.8 MiB** auto-frozen across 10 live websites — **6.0–28.5x less RAM than Chrome**, **98.25%** `test262`, AppContainer + Low-IL + Kernel ACG + Job Object isolation, **4,805-domain** flat-arena host blocker, `Ctrl+D` bookmarks, inline history autocomplete, `Ctrl+F` find-in-page, zoom, and Save-As downloads).
- **Feather Browser Full (`FeatherFullSetup.exe`)** — **Rewritten WebView2 host layer with 100% Chromium web compatibility** (YouTube 4K, Widevine DRM, Figma, Google Docs, LinkedIn): zero-WebView2 native Win32 toolbar (**4.6 MiB / 1 proc on Start Page!**), V8 `--optimize-for-size` & memory-tuned Chromium flags, **4,805-domain** flat-arena ad/tracker blocker, automatic 30 s tab freeze (`zz`) + `EmptyWorkingSet` trimming, scroll-preserving 1-click hibernation (`off`), `Ctrl+D` bookmarks, inline history autocomplete, and single-instance link opening — **2.1–21.7x less Private RAM than Chrome** with zero broken sites.

![Feather Lite v1.0.0 vs Feather Full v1.0.0 vs Google Chrome 158 on Python.org](docs/benchmarks/3way-python.png)

> **Watch the full 1080p 3-way live comparison video (10 real websites, isolated passes composited side-by-side):** [`docs/benchmarks/feather-3way-demo.mp4`](docs/benchmarks/feather-3way-demo.mp4)

## Choose Your Edition

| Feature | **Feather Lite v1.0.0** (`FeatherLiteSetup.exe`) | **Feather Full v1.0.0** (`FeatherFullSetup.exe`) | **Google Chrome 158** |
| --- | --- | --- | --- |
| **Rendering Engine** | Clean-room pure-Rust engine (`--engine feather --native-ui`) | Rewritten tuned WebView2 host (`--engine webview2 --native-ui`) | Stock Chromium |
| **Toolbar / Start Page** | Native Win32 GDI (**0 WebView2 ever**) | Native Win32 GDI (**4.6 MiB / 0 WebView2 on Start Page**) | Chromium Views |
| **1 Tab (DuckDuckGo)** | **23.5 MiB** / 27.6 MiB Cm (3p) — **7.2x less** | **79.2 MiB** / 191.9 MiB Cm (8p) — **2.1x less** | 168.3 MiB / 330.4 MiB Cm (12p) |
| **10 Live Websites Open** | **103.9 MiB** / 195.6 MiB Cm (12p) — **13.3x less** | **139.8 MiB** / 1,199.8 MiB Cm (20p) — **9.9x less** | 1,379.3 MiB / 2,044.9 MiB Cm (48p) |
| **10 Tabs Auto-Frozen (+35 s)** | **45.8 MiB** / 199.2 MiB Cm (12p) — **28.0x less** | **106.0 MiB** / 1,015.0 MiB Cm (19p) — **12.1x less** | 1,279.1 MiB / 1,957.1 MiB Cm (52p) |
| **1-Click Background Unload** | **44.9 MiB** / 49.3 MiB Cm (3p) — **28.5x less** | **58.9 MiB** / 434.2 MiB Cm (10p) — **21.7x less** | 1,277.7 MiB / 1,956.2 MiB Cm (52p) |
| **Sandbox & Security** | AppContainer + Low-IL + **Kernel ACG always-on** | Chromium sandbox + 4,805-host C++ tracker blocker | Chromium sandbox |
| **Profile Isolation** | `%LOCALAPPDATA%\Feather Lite` | `%LOCALAPPDATA%\Feather Full` | `%LOCALAPPDATA%\Google\Chrome` |
| **Best For** | Ultra-low RAM & Commit (196 MiB), research, docs, GitHub, news | YouTube 4K, Widevine DRM, Figma, Google Docs, 100% compat | Baseline |
| **Trade-Offs / Sacrifices** | No WebGL/GPU 3D, no Widevine DRM, no JS JIT (by design for ACG), heavy video SPAs | Higher Private Commit than Lite while tabs stay loaded | High RAM & commit, 48–52 procs |

Both editions install cleanly side-by-side (`%LOCALAPPDATA%\Programs\Feather Lite` and `%LOCALAPPDATA%\Programs\Feather Full`) with separate Start Menu/Desktop shortcuts and separate Windows Installed Apps entries.

## Documentation

- **[User Guide (`docs/USER_GUIDE.md`)](docs/USER_GUIDE.md)** — Choosing Lite vs Full, installing side-by-side, auto-updates/reinstall, `⚙` Settings, shortcuts, uninstalling
- **[Benchmarks & 3-Way Video Demo (`docs/BENCHMARKS.md`)](docs/BENCHMARKS.md)** — Live 3-way 10-website RAM & commit benchmarks (Lite vs Full vs Chrome 158), RAM trade-off breakdown, charts, raw telemetry, and conformance results
- **[Architecture (`docs/ARCHITECTURE.md`)](docs/ARCHITECTURE.md)** — Process architecture, zero-WebView2 native Win32 toolbar, 28 clean-room Rust engine crates, Windows AppContainer/ACG sandbox, memory lifecycle, dual-edition LZMS installer
- **[Developer & Release Guide (`docs/DEVELOPER.md`)](docs/DEVELOPER.md)** — Building from source, running tests/benchmarks, dual-edition packaging (`pack-release.ps1`), and GitHub Releases CI

## Download & Install (Windows x64)

1. Pick your edition from the [Releases](https://github.com/ShikeChen01/feather-browser/releases) page (both native installers are ~5.8 MiB, per-user, no admin privileges required) — or grab the portable ZIPs — and verify against **`SHA256SUMS.txt`**:
   - **Ultra-Low RAM (Pure Rust, Zero WebView2):** **`FeatherLiteSetup.exe`** or **`FeatherLite-win64.zip`**
   - **100% Web Compatibility (WebView2 + Blocker + Auto-Freeze):** **`FeatherFullSetup.exe`** or **`FeatherFull-win64.zip`**
2. Double-click the installer:
   - Automatically detects any older, different, or incomplete installation of that edition (by both SemVer and on-disk SHA-256 checksums), closes running Feather windows cleanly, removes stale files, and performs a clean reinstall while preserving your settings.
   - Creates Start Menu & Desktop shortcuts and registers cleanly in Windows **Installed Apps** for 1-click uninstall.
   - Supports silent automation (works identically for `FeatherLiteSetup.exe` and `FeatherFullSetup.exe`):
     - `FeatherLiteSetup.exe --check` — inspect installed version & integrity without modifying files
     - `FeatherLiteSetup.exe --silent` — install or auto-reinstall older/wrong builds silently
     - `FeatherLiteSetup.exe --silent --force` — force a clean reinstall even when already up to date
     - `FeatherLiteSetup.exe --uninstall --silent` — uninstall cleanly

## Build & Package from Source

Needs Rust 1.88+, the MSVC C++ build tools, and Windows 10/11 (WebView2 is preinstalled on Windows 11; not required at runtime for Feather Lite).

```powershell
# Build release feather-viewer.exe, feather.exe, BOTH installers (FeatherLiteSetup.exe & FeatherFullSetup.exe),
# BOTH portable ZIPs, and SHA256SUMS.txt into dist\
.\tools\pack-release.ps1 -Build

# Or run directly from a source build
cargo build --release -p feather-viewer --manifest-path engine\Cargo.toml --target-dir engine\target\viewer
cargo build --release
target\release\feather.exe --engine feather --native-ui   # Feather Lite (pure Rust, zero WebView2)
target\release\feather.exe --engine webview2              # Feather Full (100% WebView2 + Blocker + Freeze)
target\release\feather.exe example.com                    # open one or more addresses
```

### Sandboxed Rust engine (`--engine feather`, default)

Feather renders content tabs with its own clean-room Rust browser engine (`engine/`), running each live tab inside a Windows **AppContainer + Low-IL + Kernel ACG + private desktop + strict handles + Job Object** content worker (`feather-viewer.exe --content-worker`) with zero-copy shared-memory RGBA8888 frame presentation (`StretchDIBits`), shared brokered HTTP/cookie/cache profile (`feather-profile`), built-in tracker blocking (`assets/blocklist.txt`), background `CompactMemory` trimming, full tab unloading (0 MB), and a native `feather-cdp` DevTools server that never exposes the toolbar.

```powershell
# Windowed GUI with Feather's sandboxed Rust engine (default)
target\release\feather.exe https://example.com

# Windowed GUI with Windows WebView2 Compatibility Mode
target\release\feather.exe --engine webview2 https://example.com

# Windowed GUI + live feather-cdp server (toolbar WebView2 stays isolated, never gets CDP)
target\release\feather.exe --remote-debugging-port 9222 https://example.com

# Headless broker + CDP server for automated / Playwright testing (port 0 = ephemeral OS port)
target\release\feather.exe --headless --remote-debugging-port 0 --close-after-ms 300

# Override worker binary path explicitly (otherwise auto-discovered next to feather.exe,
# via FEATHER_WORKER_EXE, or under engine/target/{viewer/,}{release,debug}/feather-viewer.exe)
target\release\feather.exe --worker-exe path\to\feather-viewer.exe
```

Supported CLI flags:

| Flag | Meaning |
| --- | --- |
| `--engine <webview2\|feather>` | Select content rendering engine (overrides `config.json`). |
| `--native-ui` / `--webview-ui` | Use the zero-WebView2 native Win32 toolbar (Feather Lite) or WebView2 toolbar (overrides `config.json`). |
| `--remote-debugging-port <port>` | Enable CDP on `127.0.0.1:<port>` (in `--engine feather`, `0` selects an ephemeral OS port). |
| `--remote-allow-origins <csv>` | Allowed `Origin` headers for `feather-cdp` (e.g. `*` or `http://localhost:3000`). |
| `--control-port <port>` | Opt-in strictly loopback (`127.0.0.1`) HTTP JSON tab-control API for deterministic benchmarking (`0` = disabled). |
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

### Live 3-Way 10-Website Benchmark (Feather Lite v1.0.0 vs Feather Full v1.0.0 vs Chrome 158)

Same 10 public websites (**DuckDuckGo, Wikipedia, GitHub, LinkedIn, Python.org, Rust-lang.org, Hacker News, MDN, BBC News, YouTube**), measured across isolated uncontested runs via Windows `PROCESS_MEMORY_COUNTERS_EX2` across each browser's full OS process tree (full 3-way charts, v0.2.0 → v1.0.0 before/after comparison, and raw CSV/JSON are in [`docs/BENCHMARKS.md`](docs/BENCHMARKS.md)):

| Milestone | Feather Lite v1.0.0 (Pure Rust · 0 WebView2) | Feather Full v1.0.0 (Rewritten WebView2 Host) | Chrome 158 (Baseline) | Savings vs Chrome (Lite / Full) |
| --- | ---: | ---: | ---: | ---: |
| **1 Tab** (DuckDuckGo) | **23.5 MiB** / 27.6 MiB (3p) | **79.2 MiB** / 191.9 MiB (8p) | 168.3 MiB / 330.4 MiB (12p) | **7.16x / 2.12x** |
| **5 Tabs** (+Wiki/GH/LI/Py) | **107.3 MiB** / 125.1 MiB (7p) | **239.3 MiB** / 771.6 MiB (14p) | 646.6 MiB / 1,050.3 MiB (21p) | **6.03x / 2.70x** |
| **10 Tabs Open (Active)** | **103.9 MiB** / 195.6 MiB (12p) | **139.8 MiB** / 1,199.8 MiB (20p) | 1,379.3 MiB / 2,044.9 MiB (48p) | **13.27x / 9.86x** |
| **10 Tabs Auto-Frozen (+35 s)** | **45.8 MiB** / 199.2 MiB (12p) | **106.0 MiB** / 1,015.0 MiB (19p) | 1,279.1 MiB / 1,957.1 MiB (52p) | **27.96x / 12.07x** |
| **1-Click Background Unload** | **44.9 MiB** / 49.3 MiB (3p) | **58.9 MiB** / 434.2 MiB (10p) | 1,277.7 MiB / 1,956.2 MiB (52p) | **28.46x / 21.68x** |
| **Close 9 → 1 Tab** | **44.9 MiB** / 49.3 MiB (3p) | **49.0 MiB** / 311.0 MiB (9p) | 295.0 MiB / 598.5 MiB (12p) | **6.57x / 6.03x** |

*(Each cell reports **Private Working Set** / Private Commit and OS process count. Blank Start Page on Feather Full v1.0.0 uses **4.6 MiB / 1 proc**, zero WebView2.)*

![3-Way Multi-Website Memory Comparison](docs/benchmarks/3way-ram-bars.png)

### Deterministic Apples-to-Apples Local Parity Benchmark (`tools/engine-parity-bench.mjs`)

Identical 103-element HTML/CSS Grid/Flexbox/SVG/PNG/Canvas/JS pages (summed private working set and commit across the full browser process tree):

| Scenario | Feather Rust Engine (WS / Commit) | Chrome 158 (WS / Commit) | Memory Savings |
| --- | ---: | ---: | ---: |
| 1 tab | 14.86 MiB / 18.87 MiB | 144.4 MiB / 296.3 MiB | **9.72x / 15.70x** |
| 5 tabs | 34.35 MiB / 47.91 MiB | 197.2 MiB / 403.4 MiB | **5.74x / 8.42x** |
| 10 tabs | 58.92 MiB / 82.13 MiB | 262.8 MiB / 527.3 MiB | **4.46x / 6.42x** |
| Close 9 -> 1 tab | 7.01 MiB / 9.70 MiB | 167.1 MiB / 359.8 MiB | **23.84x / 37.09x** |

Conformance highlights: **52,860 / 53,801 (98.25%)** `test262` (0 crashes; `intl402` 99.26%, `intl402/Temporal` 99.75%), **17/17** CDP feature parity, **18/18** `tools/cdp-probe.mjs`, and live `playwright-core` `chromium.connectOverCDP()`.

### WebView2 Compatibility Mode on 10 live sites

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

Click the **`⚙` Settings** button in the toolbar to configure Search Engine, Rendering Engine (Feather Rust Engine or Windows WebView2 Compatibility Mode), Tracker Blocking, Session Restore, and Memory Saving presets — no file editing required.

Settings are saved to `%LOCALAPPDATA%\Feather\config.json` on first run:

| Key | Default | Meaning |
| --- | --- | --- |
| `engine` | `"feather"` | Rendering engine for content tabs: `"feather"` (Feather Lite sandboxed Rust engine) or `"webview2"` (Feather Full WebView2 compatibility mode). |
| `native_ui` | `false` (`true` in Lite) | When `true` with `engine: "feather"`, renders the entire tab bar, address bar, start page, and `⚙` Settings in pure Win32 GDI with zero WebView2 processes. |
| `search_url` | DuckDuckGo HTML | Search engine (`https://html.duckduckgo.com/html/?q={}`); `{}` is replaced by the query. |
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
| `Ctrl+L`, `Alt+D`, `F6` | Address bar (with inline history & bookmark autocomplete) |
| `Ctrl+D` | Bookmark / unbookmark current page (`☆` / `★`) |
| `Ctrl+F` | Find in page (inline bar in Lite, native Chromium find in Full) |
| `Ctrl+=` / `Ctrl+-` / `Ctrl+0` / `Ctrl` + wheel | Zoom in / out / reset (both Lite and Full) |
| `F5`, `Alt+Left`, `Alt+Right` | Reload, back, forward |
| `F11` | Full screen |
| `F12`, `Ctrl+P` | Developer tools, print (WebView2 Full) |

Middle-click a tab to close it.

## What it does not have

- Cloud account sync, private/incognito windows, tab dragging across windows.
- An unloaded tab reloads from its URL (Feather Full preserves and restores your scroll position automatically).
- The blocker matches host names (4,805 curated domains). It is not a full cosmetic/element-hiding filter engine.
- Windows only.

## License

MIT License — see [`LICENSE`](LICENSE) and [`THIRD_PARTY_NOTICES.md`](THIRD_PARTY_NOTICES.md).

## Code

| Path | Language | Role |
| --- | --- | --- |
| `src/main.rs` | Rust | Window, CLI flags, tab list, memory policy, session, headless & GUI event loops. |
| `src/view.rs` | Rust | One tab's WebView2 and its hooks: blocker, shortcuts, freeze, popups. |
| `src/feather_tab.rs` | Rust | Sandboxed Feather engine tab actor (`SandboxedTab`), shared profile & tracker blocklist, worker discovery. |
| `src/feather_cdp_bridge.rs` | Rust | Live `feather-cdp` server bridge for windowed & headless `--engine feather` modes. |
| `src/surface_host.rs` | Rust | Safe wrapper over the Win32 child HWND framebuffer host. |
| `src/native_ui.rs` | Rust | Safe FFI wrapper over Feather Lite's pure-Win32 GDI toolbar, Start Page, and `⚙` Settings UI. |
| `src/control.rs` | Rust | Opt-in loopback (`127.0.0.1`) HTTP JSON tab-control API (`--control-port`). |
| `src/input.rs` | Rust | Turns address-bar text into a URL or a search. |
| `src/config.rs` | Rust | Settings (`EngineKind`, `native_ui`, memory policy) and the saved session. |
| `src/extensions.rs` | Rust | Installs the unpacked extensions found in the `extensions` folder. |
| `src/native.rs` | Rust | Bindings to the C++ module. |
| `native/memstat.cpp` | C++ | Adds up memory across the browser's whole process tree. |
| `native/blocker.cpp` | C++ | Allocation-free host matcher run on every request. |
| `native/surface_host.cpp` | C++ | Win32 child HWND RGBA8888->BGRA32 `StretchDIBits` presenter & input router. |
| `native/toolbar_host.cpp` | C++ | Zero-WebView2 double-buffered Win32 GDI tab strip, nav bar, Start Page, and `⚙` Settings panel for Feather Lite. |
| `ui/index.html` | HTML/JS | WebView2 tab strip, toolbar, start page, and Settings drawer for Feather Full (compiled into the binary). |
| `installer/` | Rust / C++ | Dual-edition native Windows LZMS installer/uninstaller (`FeatherLiteSetup.exe` & `FeatherFullSetup.exe`) with version/SHA-256 detection, auto-close reinstall, shortcuts, and Installed Apps registration. |
| `tools/` | JS / PY / PS1 | Dual-edition packager (`pack-release.ps1`), 3-way video recorder (`record-3way-demo.py`), chart generator (`generate-3way-charts.py`), parity benchmarks, and DevTools Protocol checks. |
| `tests/playwright/` | TS/JS | Harness that runs Playwright's page tests against Feather. |
| `assets/blocklist.txt` | text | Built-in blocklist (compiled into the binary). |

`cargo test` runs the unit and end-to-end integration tests for URL handling, CLI & `EngineKind` config parsing, worker auto-discovery, shortcut mapping, tab memory state transitions, WebView2 & Feather toolbar isolation, the blocker, the memory counter, extension change detection, window placement, live sandboxed `FeatherTab` rendering/scripting/Shadow DOM/tracker-blocking/compaction/crash-isolation, and headless `feather-cdp` Playwright-handshake/DOM/input/screenshot flows.
