# Feather Browser Benchmarks & Side-by-Side Demo

This document reports live memory, process-tree, and standards-conformance measurements comparing **Feather Browser v0.1.1** against **Google Chrome 158.0.8127.108** on Windows 11 x64 across **10 diverse real-world websites**, plus deterministic local parity benchmarks.

---

## 1. Side-by-Side Recorded Demo Video

> **Watch the full 95-second 1080p 30 fps live recording:** [`docs/benchmarks/feather-vs-chrome-demo.mp4`](benchmarks/feather-vs-chrome-demo.mp4) (4.67 MiB, H.264 MP4)

Both browsers ran live side-by-side on the primary monitor with clean isolated profiles, driven simultaneously across 10 real public websites via Chrome DevTools Protocol (CDP), with exact Windows full-process-tree memory sampled every 200 ms.

### Live Side-by-Side Frames from the Demo Video

**5 Live Tabs Open — Python.org (`190.1 MiB` Feather vs `603.2 MiB` Chrome — `3.2x` less RAM):**
![Feather vs Chrome side-by-side on Python.org](benchmarks/side-by-side-python.png)

**10 Live Tabs Open — GitHub (`rust-lang/rust`) Side-by-Side (`300.6 MiB` Feather vs `1,532.9 MiB` Chrome — `5.1x` less RAM):**
![Feather vs Chrome side-by-side on GitHub](benchmarks/side-by-side-github.png)

**End-of-Demo Summary Card:**
![Side-by-side 10-website benchmark summary](benchmarks/side-by-side-summary.png)

---

## 2. Live 10-Website Real-World Benchmark (2026-12-08)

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
- **Metric:** Summed **`PrivateWorkingSetSize`** (matches Windows Task Manager's *Memory (active private working set)* column) and **`PrivateUsage`** (Private Commit) via `PROCESS_MEMORY_COUNTERS_EX2` across each browser's **entire OS process tree**.
- **Full Transparency on Feather's Toolbar:** Windowed Feather measurements include **100% of every process**: `feather.exe` + every sandboxed `feather-viewer.exe --content-worker` + Feather's embedded `msedgewebview2.exe` toolbar (~80–86 MiB constant baseline regardless of tab count). We also measure Feather's headless pure-Rust engine separately so both the full desktop GUI footprint and pure-engine footprint are clear.

---

### Side-by-Side Live Video Run (Windowed GUI vs Windowed Chrome 158)

Raw telemetry: [`2026-12-08-side-by-side-demo.json`](results/2026-12-08-side-by-side-demo.json) | [`2026-12-08-side-by-side-demo.csv`](results/2026-12-08-side-by-side-demo.csv) (389 samples @ 200 ms)

| Milestone | Feather v0.1.1 Windowed (Private WS / Commit) | Feather Breakdown (`workers` / `shell` / `toolbar`) | Chrome 158 Windowed (Private WS / Commit) | RAM Saved | Savings Ratio (WS / Commit) |
| --- | ---: | ---: | ---: | ---: | ---: |
| **1 Tab** (DuckDuckGo) | **112.3 MiB** / 212.6 MiB (8p) | 13.9 / 17.7 / 80.7 MiB | 175.6 MiB / 369.1 MiB (12p) | -63.4 MiB | **1.56x / 1.74x** |
| **5 Tabs** (+Wiki/GH/LI/Py) | **190.2 MiB** / 295.2 MiB (12p) | 73.6 / 30.0 / 86.5 MiB | 602.6 MiB / 1,079.7 MiB (21p) | -412.5 MiB | **3.17x / 3.66x** |
| **10 Tabs Open** (All 10 sites) | **258.1 MiB** / 370.7 MiB (17p) | 130.2 / 43.8 / 84.2 MiB | 1,567.0 MiB / 2,346.0 MiB (54p) | **-1,308.9 MiB** | **6.07x / 6.33x** |
| **10 Tabs Settled** | **257.7 MiB** / 367.4 MiB (17p) | 128.4 / 43.8 / 85.5 MiB | 1,454.6 MiB / 2,243.2 MiB (55p) | **-1,196.9 MiB** | **5.65x / 6.11x** |
| **After Closing 9 → 1 Tab** | **141.3 MiB** / 241.6 MiB (8p) | 11.7 / 43.8 / 85.8 MiB | 525.8 MiB / 857.7 MiB (12p) | -384.5 MiB | **3.72x / 3.55x** |

*Transient peak during live image decoding / rapid tab switching:* Feather briefly peaked at **490.9 MiB** before trimming back to **257.7 MiB**; Chrome peaked at **1,736.6 MiB** (`3.54x` higher peak) and stayed above **1,454 MiB**.

![Real-Time RAM and Commit Timeline](benchmarks/ram-timeline.png)

---

### Pure Rust Engine (Headless) vs Windowed Chrome 158 on the Same 10 Live Websites

Raw telemetry: [`2026-12-08-multi-site-3way.json`](results/2026-12-08-multi-site-3way.json)

| Milestone | Feather v0.1.1 Rust Engine (Pure Engine / Headless) | Chrome 158 (Standalone Run, 35s Settled) | Savings Ratio (WS / Commit) |
| --- | ---: | ---: | ---: |
| **1 Tab** (DuckDuckGo) | **16.8 MiB** WS / 21.6 MiB Commit (4p) | 169.4 MiB WS / 347.2 MiB Commit (12p) | **10.09x / 16.04x** |
| **5 Tabs** (+Wiki/GH/LI/Py) | **85.3 MiB** WS / 97.5 MiB Commit (7p) | 671.4 MiB WS / 1,100.7 MiB Commit (21p) | **7.87x / 11.29x** |
| **10 Tabs Open** | **147.7 MiB** WS / 170.4 MiB Commit (13p) | 1,311.9 MiB WS / 1,888.6 MiB Commit (35p) | **8.88x / 11.08x** |
| **10 Tabs Settled (+35 s)** | **147.2 MiB** WS / 169.5 MiB Commit (12p) | 1,279.8 MiB WS / 1,881.1 MiB Commit (47p) | **8.70x / 11.10x** |
| **After Closing 9 → 1 Tab** | **31.3 MiB** WS / 35.0 MiB Commit (4p) | 402.5 MiB WS / 717.2 MiB Commit (11p) | **12.86x / 20.52x** |

![Multi-Website Memory Comparison Bar Chart](benchmarks/ram-comparison-bars.png)

![Private Commit Memory and OS Process Count](benchmarks/process-footprint.png)

### Honest Rendering Notes on Heavy SPAs
- **DuckDuckGo, Wikipedia, GitHub, LinkedIn, Python.org, Rust-lang.org, Hacker News, MDN, and BBC News** all render cleanly in Feather's pure-Rust engine (with ad/tracker requests blocked automatically by `assets/blocklist.txt`).
- **YouTube (`youtube.com`):** Feather's pure-Rust engine currently renders YouTube's initial server-side skeleton shell without executing YouTube's full Polymer/MSE video player stack. That explains part of the gap on Tab 10 specifically (notice Chrome already used **602.6 MiB** at Tab 5 before BBC News or YouTube were opened, vs **190.2 MiB** for Feather Windowed and **85.3 MiB** for Feather Pure Engine). For full YouTube video playback or heavy Chromium SPAs, users can switch to **WebView2 Compatibility Mode** in one click from the **`⚙` Settings** drawer.

---

## 3. Deterministic Apples-to-Apples Local Parity Benchmark

To eliminate live internet / SPA variance, [`tools/engine-parity-bench.mjs`](../tools/engine-parity-bench.mjs) serves identical local 103-element pages (CSS Grid, Flexbox, SVG, decoded PNGs, Canvas 2D, live JS DOM mutations) to both Feather's Rust engine and Chrome 158:

| Scenario | Feather Rust Engine (WS / Commit) | Chrome 158 (WS / Commit) | Memory Savings |
| --- | ---: | ---: | ---: |
| **1 tab** | 14.86 MiB / 18.87 MiB | 144.4 MiB / 296.3 MiB | **9.72x / 15.70x** |
| **5 tabs** | 34.35 MiB / 47.91 MiB | 197.2 MiB / 403.4 MiB | **5.74x / 8.42x** |
| **10 tabs** | 58.92 MiB / 82.13 MiB | 262.8 MiB / 527.3 MiB | **4.46x / 6.42x** |
| **Close 9 → 1 tab** | 7.01 MiB / 9.70 MiB | 167.1 MiB / 359.8 MiB | **23.84x / 37.09x** |

---

## 4. Standards & Conformance Summary

| Suite / Probe | Result | Notes |
| --- | --- | --- |
| **ECMA-262 / ECMA-402 `test262`** | **52,860 / 53,801 (98.25%)** | 0 crashes; `intl402` 99.26%, `intl402/Temporal` 99.75% (all 16 calendars). |
| **CDP Parity Matrix (`engine-parity-bench.mjs`)** | **17 / 17 PASS** | DOM, Runtime, Page, Input, Network, Screenshots, Shadow DOM, Custom Elements. |
| **DevTools Probe (`tools/cdp-probe.mjs`)** | **18 / 18 PASS** | Toolbar remains strictly isolated from CDP. |
| **Playwright (`chromium.connectOverCDP`)** | **PASS** | Verified on both `http://` and `ws://` endpoints. |
| **AppContainer Zero-Copy Frame IPC** | **590.3 MiB/s** | 1080p debug throughput via `SharedFrameSlot` (37/37 sandbox tests). |
| **CSS Style Memory Footprint** | **164.7 B / element** | Measured by `feather-style` benchmark. |

---

## 5. Reproducing These Benchmarks Yourself

```powershell
# 1. Record the live side-by-side 10-website 1080p demo video + JSON/CSV telemetry
python tools\record-side-by-side-demo.py

# 2. Run the standalone 10-website pure-engine vs Chrome benchmark (with 35s settle)
python tools\multi-site-bench.py

# 3. Regenerate all 3 matplotlib benchmark charts
python tools\generate-benchmark-charts.py

# 4. Run the local deterministic CDP parity + 1/5/10-tab RAM benchmark
node tools\engine-parity-bench.mjs
```
