# Feather Browser Benchmarks & 3-Way Comparison Demo

This document reports live memory, process-tree, architectural RAM trade-off, and standards-conformance measurements comparing **Feather Browser Lite v0.2.0** (Pure-Rust engine + zero-WebView2 native Win32 toolbar), **Feather Browser Full v0.2.0** (100% Chromium compatibility via WebView2 + built-in tracker blocker + 30 s auto-freeze + 1-click unload), and **Google Chrome 158.0.8127.108** on Windows 11 x64 across **10 diverse real-world websites**, plus deterministic local parity benchmarks.

---

## 1. 3-Way Recorded Demo Video (Feather Lite vs Feather Full vs Chrome 158)

> **Watch the full 86.5-second 1080p 30 fps 3-way comparison video:** [`docs/benchmarks/feather-3way-demo.mp4`](benchmarks/feather-3way-demo.mp4) (5.09 MiB, H.264 MP4)

Each browser ran in its own **isolated, uncontested pass** with a clean fresh profile across the exact same 10 real public websites (preventing memory contention between browsers), with Windows full-process-tree memory sampled continuously every 200 ms, then composited **phase-locked side-by-side** with real-time HUD telemetry and a 3-line sparkline.

### Live 3-Way Comparison Frames from the Demo Video

**10 Live Tabs Open — Python.org (`198.4 MiB` Lite vs `505.9 MiB` Full vs `1,272.0 MiB` Chrome — `6.4x` / `2.5x` less RAM):**
![3-Way comparison on Python.org](benchmarks/3way-python.png)

**Honest Compatibility Trade-Off — YouTube (`181.9 MiB` Lite skeleton vs `729.5 MiB` Full pixel-identical vs `1,247.1 MiB` Chrome):**
![3-Way comparison on YouTube](benchmarks/3way-youtube.png)

**1-Click Background Unload (All 10 Tabs Still Open in Tab Bar — `47.3 MiB` Lite / `285.8 MiB` Full vs `1,237.4 MiB` Chrome — `26.2x` / `4.3x` less RAM):**
![3-Way comparison after 1-Click Background Unload](benchmarks/3way-unload.png)

**End-of-Demo 3-Way Summary Card:**
![3-Way 10-website benchmark summary](benchmarks/3way-summary.png)

---

## 2. Live 3-Way 10-Website Benchmark (v0.2.0 — 2026-12-08)

### Websites Tested (Opened Sequentially Across 10 Tabs)

| Tab | Website | Category | URL |
| :---: | --- | --- | --- |
| 1 | **DuckDuckGo** | Search Engine (Feather default) | `https://html.duckduckgo.com/html/?q=rust+browser` |
| 2 | **Wikipedia** | Long-form encyclopedia + 28 images | `https://en.wikipedia.org/wiki/Rust_(programming_language)` |
| 3 | **GitHub** | Complex web app / CSS Grid / SVGs | `https://github.com/rust-lang/rust` |
| 4 | **LinkedIn** | Social / professional landing page | `https://www.linkedin.com/` |
| 5 | **Python.org** | Rich media + gradients + code hero | `https://www.python.org/` |
| 6 | **Rust-lang.org** | Modern Flexbox / Grid marketing page | `https://www.rust-lang.org/` |
| 7 | **Hacker News** | Dense table news feed | `https://news.ycombinator.com/` |
| 8 | **MDN Web Docs** | Technical web documentation | `https://developer.mozilla.org/en-US/docs/Web/HTML` |
| 9 | **BBC News** | Heavy news portal + 42 images / ads | `https://www.bbc.com/news` |
| 10 | **YouTube** | Heavy video SPA | `https://www.youtube.com/` |

### Measurement Methodology
- **Hardware / OS:** Windows 11 x64 (`2560×1440` display)
- **Isolation:** Each browser runs in its own clean sequential pass (fresh temporary profile, zero other browsers running) so virtual commit pressure never distorts measurements.
- **Metric:** Summed **`PrivateWorkingSetSize`** (matches Windows Task Manager's *Memory (active private working set)* column) and **`PrivateUsage`** (Private Commit) via `PROCESS_MEMORY_COUNTERS_EX2` across each browser's **entire OS process tree**.
- **Zero Hidden Processes:** Feather Lite v0.2.0 uses a pure-Win32 native GDI toolbar (`--native-ui`) with **0 `msedgewebview2.exe` processes** (`feather.exe` + 1 sandboxed `feather-viewer.exe` per active tab). Feather Full v0.2.0 includes `feather.exe` + every `msedgewebview2.exe` process.

### Complete 6-Milestone 3-Way Results

Raw telemetry: [`2026-12-08-3way-comparison.json`](results/2026-12-08-3way-comparison.json) | [`2026-12-08-3way-comparison.csv`](results/2026-12-08-3way-comparison.csv)

| Milestone (Same 10 Websites) | Feather Lite v0.2.0 (Private WS / Commit / Procs) | Feather Full v0.2.0 (Private WS / Commit / Procs) | Chrome 158 (Private WS / Commit / Procs) | Lite Savings (WS / Commit) | Full Savings (WS / Commit) |
| --- | ---: | ---: | ---: | ---: | ---: |
| **1 Tab** (DuckDuckGo) | **25.1 MiB** / 29.1 MiB (2p) | **112.5 MiB** / 232.7 MiB (8p) | 167.5 MiB / 342.6 MiB (11p) | **6.68x / 11.77x** | **1.49x / 1.47x** |
| **5 Tabs Open** (+Wiki/GH/LI/Py) | **115.0 MiB** / 131.4 MiB (6p) | **420.3 MiB** / 896.5 MiB (14p) | 668.1 MiB / 1,051.5 MiB (21p) | **5.81x / 8.00x** | **1.59x / 1.17x** |
| **10 Tabs Open (Active)** | **178.3 MiB** / 201.6 MiB (11p) | **756.9 MiB** / 1,425.9 MiB (22p) | 1,245.7 MiB / 1,810.8 MiB (36p) | **6.98x / 8.98x** | **1.65x / 1.27x** |
| **10 Tabs Auto-Frozen (+35 s)** | **180.1 MiB** / 202.3 MiB (11p) | **588.8 MiB** / 1,162.3 MiB (21p) | 1,244.2 MiB / 1,856.9 MiB (47p) | **6.91x / 9.18x** | **2.11x / 1.60x** |
| **1-Click Background Unload** | **47.3 MiB** / 51.0 MiB (2p) | **284.1 MiB** / 518.4 MiB (10p) | 1,237.2 MiB / 1,840.9 MiB (46p) | **26.17x / 36.10x** | **4.35x / 3.55x** |
| **After Closing 9 → 1 Tab** | **47.3 MiB** / 51.0 MiB (2p) | **199.5 MiB** / 375.0 MiB (9p) | 379.1 MiB / 664.1 MiB (11p) | **8.02x / 13.02x** | **1.90x / 1.77x** |

![3-Way Real-Time RAM and Commit Timeline](benchmarks/3way-timeline.png)

![3-Way Multi-Website Memory Comparison Bar Chart](benchmarks/3way-ram-bars.png)

![3-Way Private Commit Memory and OS Process Count](benchmarks/3way-process-commit.png)

---

## 3. Architectural RAM Cost Breakdown (Why We Ship Lite & Full)

Every remaining compatibility feature carries a distinct, measurable memory and security trade-off. Rather than forcing one compromise on all users, v0.2.0 exposes the trade-off transparently:

| Feature / Subsystem | Measured / Typical RAM Cost | Process & Security Impact | Feather Lite v0.2.0 | Feather Full v0.2.0 |
| --- | --- | --- | :---: | :---: |
| **Embedded WebView2 Toolbar UI** | **~80–87 MiB** Private WS / **~150–183 MiB** Commit | +6 `msedgewebview2.exe` procs on every window | **Eliminated** (native Win32 GDI toolbar: ~13 MiB total shell) | Included (shared with content WebView2) |
| **Built-in Host Tracker Blocker + Auto-Freeze + Unload** | **Saves 489–953 MiB** across 10 tabs | Eliminates ad iframe processes (-14 to -36 procs) | **Included** | **Included** |
| **GPU 3D / WebGL / Compositor Process** | **+90–220 MiB** Private WS | Dedicated GPU process + VRAM/staging buffers | **Sacrificed** (CPU `StretchDIBits` zero-copy shared slot) | **Included** (WebView2 GPU) |
| **Optimizing JS JIT Compiler (V8 TurboFan/Sparkplug)** | **+15–40 MiB / tab** | Forces **disabling Kernel ACG** (`PROHIBIT_DYNAMIC_CODE` incompatible with RWX JIT) | **Sacrificed** (bytecode VM keeps **Kernel ACG always-on**) | **Included** (V8 JIT) |
| **Full Chromium Web Compat (Widevine DRM, YouTube 4K MSE, Figma, Google Anti-Bot)** | **+87 MiB (1 tab)** to **+579 MiB (10 active tabs)** vs Lite (drops to **+237 MiB** after 1-click unload) | +6 to +11 WebView2 procs; 0 MB extra installer bloat on Windows 11 | **Sacrificed** | **Included** (100% compat) |
| **Bundled ICU 76 / CLDR 45+ Data (last 25 `intl402` tests)** | **+8–15 MiB** RAM / **+15–28 MiB** binary | vs ~0 MiB linking Windows system `icu.dll` (99.26% `intl402` already) | **Skipped** (links Windows `icu.dll`) | Included in WebView2 |
| **WOFF2 Fonts + Modern SPA Web APIs** (`MessageChannel`, `ResizeObserver`, `Streams`, `Web Workers`) | **~1–4 MiB / tab** (lazy) / +300–600 KB binary | Zero ACG compromise; great ROI for future Lite v0.3 | Roadmap (v0.3) | **Included** |

### Honest Rendering Notes on Heavy SPAs
- **DuckDuckGo, Wikipedia, GitHub, LinkedIn, Python.org, Rust-lang.org, Hacker News, MDN, and BBC News** render cleanly in **Feather Lite** (with ad/tracker requests blocked automatically by `assets/blocklist.txt`).
- **YouTube (`youtube.com`), Widevine DRM (Netflix/Spotify), Figma, and anti-bot-gated Google endpoints:** As shown directly in [`3way-youtube.png`](benchmarks/3way-youtube.png), Feather Lite intentionally renders YouTube's lightweight server-side shell instead of spinning up a ~400+ MiB Polymer/MSE/GPU video stack. Choose **Feather Full** whenever you want 100% Chromium compatibility while still cutting Chrome's RAM by **1.5–4.4x** (and you can install both side-by-side!).

---

## 4. Archive: v0.1.1 2-Way Benchmark & Pure-Engine Headless Reference

For comparison against v0.1.1 (when Feather's Rust engine still carried the ~84 MiB WebView2 toolbar before v0.2.0's native Win32 toolbar removed it):

- **v0.1.1 2-Way Demo Video:** [`docs/benchmarks/feather-vs-chrome-demo.mp4`](benchmarks/feather-vs-chrome-demo.mp4) (`112.3 MiB` 1-tab → `258.1 MiB` 10-tab with WebView2 toolbar; raw: [`2026-12-08-side-by-side-demo.json`](results/2026-12-08-side-by-side-demo.json), [`2026-12-08-side-by-side-demo.csv`](results/2026-12-08-side-by-side-demo.csv))
- **v0.1.1 Pure-Engine Headless Reference:** [`2026-12-08-multi-site-3way.json`](results/2026-12-08-multi-site-3way.json) (`16.8 MiB` 1-tab → `147.7 MiB` 10-tab headless; v0.2.0's native Win32 GUI adds only ~8 MiB over bare headless while delivering a complete desktop browser!)

---

## 5. Deterministic Apples-to-Apples Local Parity Benchmark

To eliminate live internet / SPA variance, [`tools/engine-parity-bench.mjs`](../tools/engine-parity-bench.mjs) serves identical local 103-element pages (CSS Grid, Flexbox, SVG, decoded PNGs, Canvas 2D, live JS DOM mutations) to both Feather's Rust engine and Chrome 158:

| Scenario | Feather Rust Engine (WS / Commit) | Chrome 158 (WS / Commit) | Memory Savings |
| --- | ---: | ---: | ---: |
| **1 tab** | 14.86 MiB / 18.87 MiB | 144.4 MiB / 296.3 MiB | **9.72x / 15.70x** |
| **5 tabs** | 34.35 MiB / 47.91 MiB | 197.2 MiB / 403.4 MiB | **5.74x / 8.42x** |
| **10 tabs** | 58.92 MiB / 82.13 MiB | 262.8 MiB / 527.3 MiB | **4.46x / 6.42x** |
| **Close 9 → 1 tab** | 7.01 MiB / 9.70 MiB | 167.1 MiB / 359.8 MiB | **23.84x / 37.09x** |

---

## 6. Standards & Conformance Summary

| Suite / Probe | Result | Notes |
| --- | --- | --- |
| **ECMA-262 / ECMA-402 `test262`** | **52,860 / 53,801 (98.25%)** | 0 crashes; `intl402` 99.26%, `intl402/Temporal` 99.75% (all 16 calendars). |
| **CDP Parity Matrix (`engine-parity-bench.mjs`)** | **17 / 17 PASS** | DOM, Runtime, Page, Input, Network, Screenshots, Shadow DOM, Custom Elements. |
| **DevTools Probe (`tools/cdp-probe.mjs`)** | **18 / 18 PASS** | Toolbar remains strictly isolated from CDP. |
| **Playwright (`chromium.connectOverCDP`)** | **PASS** | Verified on both `http://` and `ws://` endpoints. |
| **AppContainer Zero-Copy Frame IPC** | **590.3 MiB/s** | 1080p debug throughput via `SharedFrameSlot` (37/37 sandbox tests). |
| **CSS Style Memory Footprint** | **164.7 B / element** | Measured by `feather-style` benchmark. |

---

## 7. Reproducing These Benchmarks Yourself

```powershell
# 1. Record the 3-way 10-website 1080p comparison video + JSON/CSV telemetry
python tools\record-3way-demo.py

# 2. Regenerate all 3 matplotlib 3-way comparison charts
python tools\generate-3way-charts.py

# 3. Run the local deterministic CDP parity + 1/5/10-tab RAM benchmark
node tools\engine-parity-bench.mjs

# 4. (Optional) Run the earlier 2-way side-by-side recorder or standalone pure-engine bench
python tools\record-side-by-side-demo.py
python tools\multi-site-bench.py
```
