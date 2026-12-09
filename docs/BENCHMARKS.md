# Feather Browser — Benchmarks & Demo Video

Are you tired of Chrome eating your RAM? Here is the exact data comparing **Feather Browser** against a clean, zero-extension **Google Chrome 158** across 10 real public websites — showing why running multi-tab AI agent workloads on Feather frees up gigabytes of memory.

---

## 1. 15-Second Side-by-Side Demo

[![Feather vs Chrome — 15-Second Demo (click for 1080p MP4)](benchmarks/feather-vs-chrome-preview.gif)](https://github.com/ShikeChen01/feather-browser/releases/latest/download/feather-vs-chrome-15s-demo.mp4)

- **15-second highlight cut (1080p, 1.0 MB):** [Direct Download](https://github.com/ShikeChen01/feather-browser/releases/latest/download/feather-vs-chrome-15s-demo.mp4) · [`feather-vs-chrome-15s-demo.mp4`](benchmarks/feather-vs-chrome-15s-demo.mp4)
- **Full 78-second uncut recording (1080p, 5.0 MB):** [Direct Download](https://github.com/ShikeChen01/feather-browser/releases/latest/download/feather-vs-chrome-demo.mp4) · [`feather-vs-chrome-demo.mp4`](benchmarks/feather-vs-chrome-demo.mp4)

**10 Tabs Open — Python.org (`166 MB` Feather vs `1,403 MB` Chrome — identical rendering, 8.4x less RAM):**
![Feather vs Chrome on Python.org](benchmarks/side-by-side-python.png)

**10 Tabs Open — YouTube (`94 MB` Feather with 2 ads blocked vs `1,407 MB` Chrome — 14.9x less RAM):**
![Feather vs Chrome on YouTube](benchmarks/side-by-side-youtube.png)

**End Scoreboard:**
![Benchmark Summary Card](benchmarks/side-by-side-summary.png)

---

## 2. 10-Website Memory Results (Zero Chrome Extensions)

Same 10 live public websites (**DuckDuckGo, Wikipedia, GitHub, LinkedIn, Python.org, Rust-lang, Hacker News, MDN Web Docs, BBC News, YouTube**), measured in isolated uncontested passes across each browser's full OS process tree every 250 ms.

Raw files: [`2026-12-09-v101-feather-vs-chrome.json`](results/2026-12-09-v101-feather-vs-chrome.json) · [`2026-12-09-v101-feather-vs-chrome.csv`](results/2026-12-09-v101-feather-vs-chrome.csv)

| Milestone | Feather Browser (RAM / Commit / Procs) | Chrome 158 (RAM / Commit / Procs) | Feather Advantage |
| --- | ---: | ---: | ---: |
| **Cold Idle** | **2.7 MB** / 3.5 MB (0 WebView2) | ~140 MB / ~270 MB (11p) | **~50x less RAM** |
| **1 Tab** (DuckDuckGo) | **78.5 MB** / 186.9 MB (8p) | 166.6 MB / 355.9 MB (12p) | **2.1x less (-53%)** |
| **5 Tabs Open** | **224.5 MB** / 830.5 MB (14p) | 723.4 MB / 1,133.7 MB (19p) | **3.2x less (-69%)** |
| **10 Tabs Open (active median)** | **197.5 MB** / 1,252.4 MB (18p) | 1,407.2 MB / 2,144.6 MB (45p) | **7.1x less (-86%)** |
| **10 Tabs Idle (+35 s freeze)** | **107.4 MB** / 1,038.3 MB (19p) | 1,283.3 MB / 1,979.9 MB (48p) | **11.9x less (-92%)** |
| **Background Unload (`/unload_others`)** | **63.1 MB** / 434.1 MB (10p) | 1,284.1 MB / 1,980.8 MB (48p) | **20.3x less (-95%)** |
| **Close 9 → 1 Tab** | **49.9 MB** / 311.9 MB (9p) | 291.3 MB / 638.9 MB (12p) | **5.8x less (-83%)** |

![Live RAM and Commit Timeline](benchmarks/ram-timeline.png)

![Multi-Website RAM Comparison](benchmarks/ram-comparison-bars.png)

![Private Commit and Process Count](benchmarks/process-footprint.png)

![Before and After Host Rewrite](benchmarks/v101-vs-v020-improvement.png)

---

## 3. Automation Compatibility & Pure-Rust Headless Reference

- **Playwright page tests (136 spec files):** **2,544 pass** ([triage](results/2026-11-24-playwright-full-triage.md))
- **DevTools Protocol probe (`tools/cdp-probe.mjs`):** **18 / 18 pass**
- **Pure-Rust Headless CDP (`--engine feather --headless` on Windows):** **14.9 MB** (1 tab) → **58.9 MB** (10 tabs) vs Chrome's 144–263 MB on identical local pages, **17/17** CDP parity, and **98.25% `test262`**.
