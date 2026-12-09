# Feather Browser

**Ultra-light, fast Windows web browser with 100% web compatibility — built in Rust and C++ so open tabs never eat your RAM.**

[![Download Feather Browser for Windows x64](https://img.shields.io/badge/Download_FeatherSetup.exe-Windows_x64_(5.8_MiB)-0f766e?style=for-the-badge&logo=windows)](https://github.com/ShikeChen01/feather-browser/releases/latest/download/FeatherSetup.exe)
[![Download Portable ZIP](https://img.shields.io/badge/Portable_ZIP-Feather--win64.zip_(6.1_MiB)-1e293b?style=for-the-badge)](https://github.com/ShikeChen01/feather-browser/releases/latest/download/Feather-win64.zip)
[![Latest Release](https://img.shields.io/github/v/release/ShikeChen01/feather-browser?style=for-the-badge&color=0284c7)](https://github.com/ShikeChen01/feather-browser/releases/latest)
[![License: MIT](https://img.shields.io/badge/License-MIT-334155?style=for-the-badge)](LICENSE)

[![Feather Browser v1.0.1 vs Google Chrome 158 — 15-Second Live 10-Website Demo (click for 1080p MP4)](docs/benchmarks/feather-vs-chrome-preview.gif)](https://github.com/ShikeChen01/feather-browser/releases/latest/download/feather-vs-chrome-15s-demo.mp4)

> **15-second side-by-side demo** ([1080p MP4](https://github.com/ShikeChen01/feather-browser/releases/latest/download/feather-vs-chrome-15s-demo.mp4) · [repo copy](docs/benchmarks/feather-vs-chrome-15s-demo.mp4)) — or watch the [full 78s uncut 10-website run](https://github.com/ShikeChen01/feather-browser/releases/latest/download/feather-vs-chrome-demo.mp4) ([repo copy](docs/benchmarks/feather-vs-chrome-demo.mp4)).

---

## Why Feather Browser?

- **2.7 MiB Cold Start Page** — Native Win32 GDI toolbar & Start Page launch instantly with **zero WebView2 processes** until you actually load a website.
- **2.1x–20.3x Less RAM Than Chrome** — Across 10 live public websites (**DuckDuckGo, Wikipedia, GitHub, LinkedIn, Python.org, Rust-lang, Hacker News, MDN, BBC News, YouTube**), Feather stays at **197.5 MiB** active median (**107.4 MiB** auto-frozen, **63.1 MiB** 1-click hibernated) vs Chrome's **1,283–1,407 MiB**.
- **100% Modern Web Compatibility** — YouTube 4K, Widevine DRM (Netflix/Spotify), Figma, Google Docs/Meet, LinkedIn, and WebGL all work identically to Chrome via Feather's tuned Windows WebView2 host layer.
- **4,805-Domain Native Ad & Tracker Blocker** — Allocation-free flat-arena C++ host matcher blocks ad/tracker domains before requests ever leave your machine, cutting both clutter and extra ad-frame processes.
- **Automatic Hibernation & Scroll Restore** — Background tabs automatically trim memory, freeze after 30 s (`zz`), and hibernate with 1 click on the toolbar RAM badge (`off`) while automatically saving and restoring your scroll position when you return.
- **Clean Everyday UX** — `Ctrl+D` bookmarks (`☆`/`★`), inline history & bookmark address-bar autocomplete, single-instance external link handling, and a built-in **`⚙` Settings** popover (no config file editing needed).

---

## Download & Install (Windows x64)

Click a link below to download directly (Windows 10/11 x64 — per-user install, **no administrator privileges required**):

- **[Download `FeatherSetup.exe` — Native Windows Installer (Recommended, 5.83 MiB)](https://github.com/ShikeChen01/feather-browser/releases/latest/download/FeatherSetup.exe)**
- **[Download `Feather-win64.zip` — Portable Archive (6.05 MiB)](https://github.com/ShikeChen01/feather-browser/releases/latest/download/Feather-win64.zip)**
- **[Download `SHA256SUMS.txt` — Release Checksums](https://github.com/ShikeChen01/feather-browser/releases/latest/download/SHA256SUMS.txt)**
- **[Browse All Releases & Release Notes](https://github.com/ShikeChen01/feather-browser/releases)**

### Installing
1. Click **[Download `FeatherSetup.exe`](https://github.com/ShikeChen01/feather-browser/releases/latest/download/FeatherSetup.exe)** and double-click the installer.
2. Setup automatically checks WebView2 Runtime availability, detects any older or mismatched version (by SemVer and on-disk SHA-256), closes running Feather windows cleanly if upgrading, installs into `%LOCALAPPDATA%\Programs\Feather`, creates Start Menu & Desktop shortcuts, and registers cleanly in **Windows Settings → Apps → Installed apps** for 1-click uninstall.
3. Silent CLI automation for scripts and IT deployment:
   ```powershell
   FeatherSetup.exe --check                 # Check installed version & integrity without modifying files
   FeatherSetup.exe --silent                # Silent install (or auto-reinstall older/corrupted builds)
   FeatherSetup.exe --silent --force        # Force clean reinstall even if up to date
   FeatherSetup.exe --uninstall --silent    # Silent clean uninstall
   ```

---

## Live 10-Website Benchmark (v1.0.1 vs Google Chrome 158)

Measured on Windows 11 x64 across isolated, uncontested runs using Windows `PROCESS_MEMORY_COUNTERS_EX2` across each browser's entire OS process tree (**DuckDuckGo, Wikipedia, GitHub, LinkedIn, Python.org, Rust-lang, Hacker News, MDN, BBC News, YouTube**). Full charts, stills, before/after rewrite breakdown, and raw CSV/JSON telemetry live in **[`docs/BENCHMARKS.md`](docs/BENCHMARKS.md)**.

| Milestone (Same 10 Websites) | Feather Browser v1.0.1 (Private WS / Commit / Procs) | Google Chrome 158 (Private WS / Commit / Procs) | Feather Savings (Private RAM) |
| --- | ---: | ---: | ---: |
| **Cold Start Page Idle** | **2.7 MiB** / 3.5 MiB (`feather.exe` only, 0 WV2) | ~140 MiB / ~270 MiB (11p) | **~50x less** |
| **1 Tab** (DuckDuckGo) | **78.5 MiB** / 186.9 MiB (8p) | 166.6 MiB / 355.9 MiB (12p) | **2.1x less (-52.9%)** |
| **5 Tabs Open** (+Wiki/GH/LI/Py) | **224.5 MiB** / 830.5 MiB (14p) | 723.4 MiB / 1,133.7 MiB (19p) | **3.2x less (-69.0%)** |
| **10 Tabs Open (Active Median)** | **197.5 MiB** / 1,252.4 MiB (18p) | 1,407.2 MiB / 2,144.6 MiB (45p) | **7.1x less (-86.0%)** |
| **10 Tabs Auto-Frozen (+35 s)** | **107.4 MiB** / 1,038.3 MiB (19p) | 1,283.3 MiB / 1,979.9 MiB (48p) | **11.9x less (-91.6%)** |
| **1-Click Background Unload** | **63.1 MiB** / 434.1 MiB (10p) | 1,284.1 MiB / 1,980.8 MiB (48p) | **20.3x less (-95.1%)** |
| **Close 9 → 1 Tab** | **49.9 MiB** / 311.9 MiB (9p) | 291.3 MiB / 638.9 MiB (12p) | **5.8x less (-82.9%)** |

![Feather Browser v1.0.1 vs Google Chrome 158 — 10-Website RAM Comparison](docs/benchmarks/ram-comparison-bars.png)

---

## How Feather Saves Memory

| Mechanism | When | Effect |
| --- | --- | --- |
| **Native Win32 Toolbar + Lazy WebView2** | At launch / empty tabs | Start Page uses **2.7 MiB** with **zero WebView2 processes** until you open a URL. |
| **Memory-Tuned Chromium Runtime** | Every session | Applies V8 `--optimize-for-size`, disables BFCache, Prerender2, SpareRenderer, and MediaRouter, and caps renderer process sprawl. |
| **4,805-Domain Native Blocker** | Every request | Allocation-free flat-arena C++ host matcher blocks ad/tracker scripts & frames before they spawn extra processes. |
| **Instant Low-Memory Mode** | On tab switch | Background tabs enter WebView2 low-memory mode immediately. |
| **Auto-Freeze (`zz`) + OS Trim** | 30 s in background | Freezes background scripts/timers and trims cold physical RAM via `EmptyWorkingSet`. |
| **Scroll-Preserving Unload (`off`)** | 10 min idle, budget exceeded, or **1-click RAM badge** | Releases the renderer completely while saving `(scrollX, scrollY)` so clicking the tab restores your reading position automatically. |
| **Minimized Window Freeze** | While minimized | Freezes the active tab too (never unloads it; audible tabs are always protected). |

---

## Documentation

- **[User Guide (`docs/USER_GUIDE.md`)](docs/USER_GUIDE.md)** — Installing, auto-updates/repair, bookmarks, `⚙` Settings, keyboard shortcuts, and uninstalling
- **[Benchmarks & Live Video Demo (`docs/BENCHMARKS.md`)](docs/BENCHMARKS.md)** — Full 1080p video, stills, real-time timeline, v0.2.0 → v1.0.1 rewrite impact charts, and raw CSV/JSON telemetry
- **[Architecture (`docs/ARCHITECTURE.md`)](docs/ARCHITECTURE.md)** — 4-pillar WebView2 host architecture, native Win32 toolbar, flat-arena C++ blocker, memory lifecycle, native LZMS installer, and experimental Rust engine
- **[Developer & Release Guide (`docs/DEVELOPER.md`)](docs/DEVELOPER.md)** — Building from source, running tests/benchmarks, packaging `FeatherSetup.exe`, and GitHub Actions CI

---

## Keyboard Shortcuts

| Shortcut | Action |
| --- | --- |
| `Ctrl+T` / `Ctrl+W` / `Ctrl+Shift+T` | New tab / close tab / reopen closed tab |
| `Ctrl+Tab` / `Ctrl+Shift+Tab` | Next / previous tab |
| `Ctrl+1`…`Ctrl+8`, `Ctrl+9` | Jump to tab N / last tab |
| `Ctrl+L`, `Alt+D`, `F6` | Address & search bar (inline history & bookmark autocomplete) |
| `Ctrl+D` | Bookmark / unbookmark current page (`☆` / `★`) |
| `Ctrl+F` | Find in page |
| `Ctrl+=` / `Ctrl+-` / `Ctrl+0` / `Ctrl` + wheel | Zoom in / out / reset |
| `F5` / `Ctrl+R`, `Alt+Left` / `Alt+Right` | Reload, Back, Forward |
| `Esc` / `F11` / `F12` / `Ctrl+P` | Stop / Fullscreen / DevTools / Print |

Middle-click any tab to close it. Click the live memory badge (e.g., `167 MB`) to hibernate all background tabs immediately.

---

## Settings & Profile

Click the **`⚙`** icon in the toolbar to configure your Search Engine (DuckDuckGo, Bing, Google, Brave, Startpage, or custom URL), Ad & Tracker Blocking, Session Restore, and Auto-Freeze / Auto-Unload timings.

Settings and profile data live in `%LOCALAPPDATA%\Feather\` (set `FEATHER_DATA_DIR` to relocate for portable setups). You can add extra domains to block in `%LOCALAPPDATA%\Feather\blocklist.txt` (one domain per line or hosts format), and drop unpacked Chrome extensions in `%LOCALAPPDATA%\Feather\extensions\`.

---

## Build from Source

Requires Windows 10/11 x64, Rust 1.88+, and MSVC C++20 Build Tools:

```powershell
# Build feather-viewer.exe, feather.exe, FeatherSetup.exe, Feather-win64.zip, and SHA256SUMS.txt into dist\
.\tools\pack-release.ps1 -Build

# Run directly from source
target\release\feather.exe https://example.com
```

*Developer note:* Feather's experimental clean-room pure-Rust engine (`engine/`, 28 crates, 98.25% `test262`, AppContainer + Kernel ACG) remains bundled under the hood for CLI/CDP/headless testing via `feather.exe --engine feather` (and `--headless --remote-debugging-port 0`).

---

## License

MIT License — see [`LICENSE`](LICENSE) and [`THIRD_PARTY_NOTICES.md`](THIRD_PARTY_NOTICES.md).
