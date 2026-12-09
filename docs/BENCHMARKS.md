# Feather Browser Benchmarks & Live Video Demo

This document reports live memory, process-tree, v0.2.0 → v1.0.1 WebView2 host-rewrite improvement, and standards-conformance measurements comparing **Feather Browser v1.0.1** (Rewritten tuned WebView2 host + zero-WebView2 native Win32 toolbar + 4,805-domain flat-arena C++ blocker + scroll-preserving tab hibernation + `EmptyWorkingSet` trimming) against **Google Chrome 158.0.8127.108** on Windows 11 x64 across **10 real public websites**.

---

## 1. Live 15-Second Demo & Full Uncut Recording (v1.0.1)

[![Feather Browser v1.0.1 vs Google Chrome 158 — 15-Second Demo (click for 1080p MP4)](benchmarks/feather-vs-chrome-preview.gif)](https://github.com/ShikeChen01/feather-browser/releases/latest/download/feather-vs-chrome-15s-demo.mp4)

> **15-second 1080p 30 fps highlight cut:** [`docs/benchmarks/feather-vs-chrome-15s-demo.mp4`](benchmarks/feather-vs-chrome-15s-demo.mp4) (0.95 MiB) · [Direct Download](https://github.com/ShikeChen01/feather-browser/releases/latest/download/feather-vs-chrome-15s-demo.mp4)  
> **Full 78.5-second uncut 1080p recording:** [`docs/benchmarks/feather-vs-chrome-demo.mp4`](benchmarks/feather-vs-chrome-demo.mp4) (4.96 MiB) · [Direct Download](https://github.com/ShikeChen01/feather-browser/releases/latest/download/feather-vs-chrome-demo.mp4)

Each browser ran in its own **isolated, uncontested pass** with a clean fresh profile across the exact same 10 real public websites (preventing memory contention between browsers), with Windows full-process-tree memory sampled continuously every 250 ms, then composited **phase-locked side-by-side** with live HUD telemetry and a real-time 2-line RAM sparkline.

### Captured Stills from the Live 1080p Demo

**10 Live Tabs Open — Python.org (`166.3 MiB` Feather vs `1,402.5 MiB` Chrome — `8.4x` less RAM, pixel-identical rendering):**
![Feather Browser v1.0.1 vs Google Chrome 158 on Python.org](benchmarks/side-by-side-python.png)

**10 Live Tabs Open — YouTube (`94.3 MiB` Feather with 2 ads blocked vs `1,406.9 MiB` Chrome — `14.9x` less RAM):**
![Feather Browser v1.0.1 vs Google Chrome 158 on YouTube](benchmarks/side-by-side-youtube.png)

**End-of-Demo 2-Way Summary Card:**
![Feather Browser v1.0.1 vs Google Chrome 158 Benchmark Summary](benchmarks/side-by-side-summary.png)

---

## 2. Live 10-Website Benchmark (v1.0.1 — 2026-12-09)

### Websites Tested (Opened Sequentially Across 10 Tabs)

| Tab | Website | Category | URL |
| :---: | --- | --- | --- |
| 1 | **DuckDuckGo** | Search Engine | `https://html.duckduckgo.com/html/?q=rust+browser` |
| 2 | **Wikipedia** | Long-form encyclopedia + images | `https://en.wikipedia.org/wiki/Rust_(programming_language)` |
| 3 | **GitHub** | Complex web app / CSS Grid / SVGs | `https://github.com/rust-lang/rust` |
| 4 | **LinkedIn** | Social / professional landing page | `https://www.linkedin.com/` |
| 5 | **Python.org** | Rich media + code hero | `https://www.python.org/` |
| 6 | **Rust-lang.org** | Modern Flexbox / Grid marketing page | `https://www.rust-lang.org/` |
| 7 | **Hacker News** | Dense news feed | `https://news.ycombinator.com/` |
| 8 | **MDN Web Docs** | Technical web documentation | `https://developer.mozilla.org/en-US/docs/Web/HTML` |
| 9 | **BBC News** | Heavy news portal + images / ads | `https://www.bbc.com/news` |
| 10 | **YouTube** | Heavy video SPA | `https://www.youtube.com/` |

### Measurement Methodology
- **Hardware / OS:** Windows 11 x64 (`2560×1440` display)
- **Isolation:** Each browser runs in its own sequential pass (fresh temporary profile, zero other browsers open) so commit pressure never distorts results.
- **Metric:** Summed **`PrivateWorkingSetSize`** (physical RAM — matches Windows Task Manager's *Memory* column) and **`PrivateUsage`** (Private Commit — virtual allocation) via `PROCESS_MEMORY_COUNTERS_EX2` across each browser's **entire OS process tree**.
- **Active 10-Tab Fairness:** To avoid reporting a transient post-`EmptyWorkingSet` dip, the **10 Tabs Open (Active Median)** row reports the exact steady-state median across all 125 samples captured during the live Phase 2 tab-switching tour (Python.org → GitHub → LinkedIn → Wikipedia → YouTube) while all 10 tabs remained open.

### Complete Results (v1.0.1 vs Chrome 158)

Raw telemetry: [`2026-12-09-v101-feather-vs-chrome.json`](results/2026-12-09-v101-feather-vs-chrome.json) | [`2026-12-09-v101-feather-vs-chrome.csv`](results/2026-12-09-v101-feather-vs-chrome.csv)

| Milestone (Same 10 Websites) | Feather Browser v1.0.1 (Private WS / Commit / Procs) | Chrome 158 (Private WS / Commit / Procs) | Feather Savings (Private WS / Commit) |
| --- | ---: | ---: | ---: |
| **Cold Start Page Idle** | **2.7 MiB** / 3.5 MiB (`feather.exe` only, 0 WV2) | ~140 MiB / ~270 MiB (11p) | **~50x / ~77x** |
| **1 Tab** (DuckDuckGo) | **78.5 MiB** / 186.9 MiB (8p) | 166.6 MiB / 355.9 MiB (12p) | **2.12x (-52.9%) / 1.90x** |
| **5 Tabs Open** (+Wiki/GH/LI/Py) | **224.5 MiB** / 830.5 MiB (14p) | 723.4 MiB / 1,133.7 MiB (19p) | **3.22x (-69.0%) / 1.37x** |
| **10 Tabs Open (Active Median)** | **197.5 MiB** / 1,252.4 MiB (18p) | 1,407.2 MiB / 2,144.6 MiB (45p) | **7.12x (-86.0%) / 1.71x** |
| **10 Tabs Auto-Frozen (+35 s)** | **107.4 MiB** / 1,038.3 MiB (19p) | 1,283.3 MiB / 1,979.9 MiB (48p) | **11.95x (-91.6%) / 1.91x** |
| **1-Click Background Unload** | **63.1 MiB** / 434.1 MiB (10p) | 1,284.1 MiB / 1,980.8 MiB (48p) | **20.34x (-95.1%) / 4.56x** |
| **After Closing 9 → 1 Tab** | **49.9 MiB** / 311.9 MiB (9p) | 291.3 MiB / 638.9 MiB (12p) | **5.83x (-82.9%) / 2.05x** |

*Why Private Commit differs from Private Working Set:* Freezing (`zz`) stops scripts/timers and trims cold physical RAM pages back to the OS via `EmptyWorkingSet`, dropping physical RAM to **107.4 MiB** while keeping tabs instantly resumable; **unloading (`off`)** destroys background WebView2 instances completely and reclaims virtual Private Commit too (**434.1 MiB** vs Chrome's **1,980.8 MiB** — **4.56x less Commit**), while Feather automatically restores your saved scroll position on click.

![Feather Browser v1.0.1 vs Chrome 158 Real-Time RAM and Commit Timeline](benchmarks/ram-timeline.png)

![Feather Browser v1.0.1 vs Chrome 158 Multi-Website RAM Comparison](benchmarks/ram-comparison-bars.png)

![Feather Browser v1.0.1 vs Chrome 158 Private Commit and OS Process Count](benchmarks/process-footprint.png)

---

## 3. Before vs After: WebView2 Host Rewrite Impact (v0.2.0 → v1.0.1)

Comparing pre-rewrite WebView2 hosting ([`2026-12-08-3way-comparison.json`](results/2026-12-08-3way-comparison.json), v0.2.0) against the 4-pillar rewritten host in v1.0.1 ([`2026-12-09-v101-feather-vs-chrome.json`](results/2026-12-09-v101-feather-vs-chrome.json)):

| Milestone | Feather v0.2.0 WebView2 (WS / Commit) | Feather v1.0.1 Rewritten Host (WS / Commit) | Improvement (WS / Commit) |
| --- | ---: | ---: | ---: |
| **1 Tab** | 112.5 MiB / 232.7 MiB | **78.5 MiB** / **186.9 MiB** | **-30.2% WS / -19.7% Commit** |
| **5 Tabs Open** | 420.3 MiB / 896.5 MiB | **224.5 MiB** / **830.5 MiB** | **-46.6% WS / -7.4% Commit** |
| **10 Tabs Open (Active)** | 756.9 MiB / 1,425.9 MiB | **197.5 MiB** / **1,252.4 MiB** | **-73.9% WS / -12.2% Commit** |
| **10 Tabs Auto-Frozen (+35 s)** | 588.8 MiB / 1,162.3 MiB | **107.4 MiB** / **1,038.3 MiB** | **-81.8% WS / -10.7% Commit** |
| **1-Click Background Unload** | 284.1 MiB / 518.4 MiB | **63.1 MiB** / **434.1 MiB** | **-77.8% WS / -16.3% Commit** |
| **Close 9 → 1 Tab** | 199.5 MiB / 375.0 MiB | **49.9 MiB** / **311.9 MiB** | **-75.0% WS / -16.8% Commit** |

![WebView2 Host Rewrite Impact: v0.2.0 to v1.0.1](benchmarks/v101-vs-v020-improvement.png)

---

## 4. Historical Benchmarks & Experimental Rust Engine Reference

- **v1.0.0 3-Way Comparison Archive (Lite vs Full vs Chrome):** [`docs/results/2026-12-09-v100-3way-comparison.json`](results/2026-12-09-v100-3way-comparison.json) — demonstrated that once the 4-pillar WebView2 host rewrite landed, the tuned WebView2 host achieved nearly identical low RAM with 100% web compatibility, leading to consolidation onto a single flagship `Feather Browser` in v1.0.1.
- **Playwright / Standards Probes (WebView2 runtime 158):**
  - Playwright page test suite (136 spec files): **2,544 pass** (triage in [`docs/results/2026-11-24-playwright-full-triage.md`](results/2026-11-24-playwright-full-triage.md))
  - Extension API probe: **64 / 67 pass** (Chrome 159 baseline: 65 / 67)
  - DevTools Protocol probe (`tools/cdp-probe.mjs`): **18 / 18 pass**
- **Experimental `--engine feather` Clean-Room Rust Engine:** **52,860 / 53,801 (98.25%)** `test262`, **17 / 17** CDP parity, **590.3 MiB/s** AppContainer zero-copy frame IPC, and **4.46x–23.84x** lower RAM on [`tools/engine-parity-bench.mjs`](../tools/engine-parity-bench.mjs).

---

## 5. Reproducing These Benchmarks Yourself

```powershell
# 1. Build & package flagship Feather Browser into dist\Feather\
.\tools\pack-release.ps1 -Build

# 2. Record the isolated 2-way 1080p demo video + auto-playing GIF + JSON/CSV telemetry
python tools\record-2way-demo.py

# 3. Regenerate all 4 matplotlib charts from docs/results/2026-12-09-v101-feather-vs-chrome.json
python tools\generate-2way-charts.py
```
