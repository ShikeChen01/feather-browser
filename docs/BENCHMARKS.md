# Feather Browser — Benchmarks & Demo Video

Feather targets **low-RAM AI agent workloads**. Below are separate, clearly labeled measurements for:
1. **Feather Pure-Rust Headless Engine (`--engine feather --headless`)** — our 28-crate clean-room Rust engine (zero Chromium/WebView2).
2. **Feather Compatibility Host** vs. stock zero-extension **Google Chrome 158** across 10 real public websites.

---

## 1. Pure-Rust Headless Engine (`--engine feather --headless`, Windows)

Measured on local web pages with zero Chromium or WebView2 processes:

| Metric | Feather Pure-Rust Engine | Headless Chrome Baseline |
| --- | ---: | ---: |
| **1 Headless Tab** | **14.9 MB** private RAM | ~144 MB |
| **10 Headless Tabs** | **58.9 MB** private RAM | ~263 MB |
| **JavaScript Conformance (`test262`)** | **52,860 / 53,801 (98.25%)**, 0 crashes | — |
| **CSS2 Visual Conformance (WPT reftests)** | **5,635 / 5,828 (96.7%)**, 0 crashes | — |
| **Local CDP Parity Checks** | **17 / 17 pass** | — |
| **Official MCP Server (`mcp/` smoke suite)** | **29 / 29 pass** (all 21 tools) | — |

Raw engine memory breakdown notes live in [`engine/docs/results/`](../engine/docs/results/).

---

## 2. 15-Second Side-by-Side Demo (Compatibility Host vs. Stock Chrome)

[![Feather vs Chrome — 15-Second Demo (click for 1080p MP4)](benchmarks/feather-vs-chrome-preview.gif)](https://github.com/ShikeChen01/feather-browser/releases/latest/download/feather-vs-chrome-15s-demo.mp4)

- **15-second highlight cut (1080p, 1.0 MB):** [Direct Download](https://github.com/ShikeChen01/feather-browser/releases/latest/download/feather-vs-chrome-15s-demo.mp4) · [`feather-vs-chrome-15s-demo.mp4`](benchmarks/feather-vs-chrome-15s-demo.mp4)
- **Full 78-second uncut recording (1080p, 5.0 MB):** [Direct Download](https://github.com/ShikeChen01/feather-browser/releases/latest/download/feather-vs-chrome-demo.mp4) · [`feather-vs-chrome-demo.mp4`](benchmarks/feather-vs-chrome-demo.mp4)

**10 Tabs Open — Python.org (`166 MB` Feather Compatibility Host vs `1,403 MB` Chrome — 8.4x less RAM):**
![Feather vs Chrome on Python.org](benchmarks/side-by-side-python.png)

**10 Tabs Open — YouTube (`94 MB` Feather Compatibility Host with 2 ads blocked vs `1,407 MB` Chrome — 14.9x less RAM):**
![Feather vs Chrome on YouTube](benchmarks/side-by-side-youtube.png)

**End Scoreboard:**
![Benchmark Summary Card](benchmarks/side-by-side-summary.png)

---

## 3. 10-Website Memory Results (Compatibility Host vs. Zero-Extension Chrome 158)

Same 10 live public websites (**DuckDuckGo, Wikipedia, GitHub, LinkedIn, Python.org, Rust-lang, Hacker News, MDN Web Docs, BBC News, YouTube**), measured in isolated uncontested passes across each browser's full OS process tree every 250 ms.

Raw files: [`2026-12-09-v101-feather-vs-chrome.json`](results/2026-12-09-v101-feather-vs-chrome.json) · [`2026-12-09-v101-feather-vs-chrome.csv`](results/2026-12-09-v101-feather-vs-chrome.csv)

| Milestone | Feather Compatibility Host (RAM / Commit / Procs) | Chrome 158 (RAM / Commit / Procs) | Feather Advantage |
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

## 4. Compatibility Host Automation Verification (WebView2 Mode)

- **Playwright page tests (136 spec files):** **2,544 pass** (98.2% of executed tests; 35 of 46 failures stem from WebView2 popup-target reporting — see [full triage](results/2026-11-24-playwright-full-triage.md)).
- **DevTools Protocol probe (`tools/cdp-probe.mjs`):** **18 / 18 pass**.

---

## 5. Honest Tradeoffs & Where Feather Is Slower

RAM reductions of 2x–20x come from deliberate engineering tradeoffs. To make the benchmark picture complete, this section documents **what Feather trades away** and the stress workloads where stock Chrome is faster:

### What Each Memory Optimization Costs

1. **GPU & Animation Workloads (`--disable-gpu` in Linux/macOS headless; CPU 2D painting in `--engine feather`):**
   - **Pure-Rust Engine (`--engine feather`):** Paints with CPU/Direct2D and does not implement WebGL/WebGPU or a dedicated GPU compositor thread (windowed animations tick at 100 ms / 10 Hz). Ideal for DOM inspection, forms, text extraction, and static screenshots — **not** suited for 3D WebGL scenes, 60fps Canvas games, or heavy GPU shaders.
   - **Compatibility Host on Windows:** Keeps WebView2 GPU acceleration enabled (so WebGL/video still works), while **Linux/macOS `--headless`** passes `--disable-gpu` to shed the GPU process in server/Docker containers (trading GPU raster speed for lower RAM).
2. **CPU-Heavy JavaScript Compute:**
   - **Compatibility Host:** Passes `--js-flags=--optimize-for-size` to V8, trading peak JIT throughput and longer GC cycles on compute-heavy JS apps for smaller heaps.
   - **Pure-Rust Engine (`--engine feather`):** Runs a clean-room bytecode interpreter with **no JIT compiler** (enabling strict kernel ACG/W^X and ~15 MB/tab memory), so raw CPU-bound JS loops run significantly slower than V8's TurboFan optimizing JIT.
3. **Navigation & Tab-Switch Latency:**
   - **Disabled BFCache, Prerender2 & SpareRenderer:** Back/Forward navigation re-renders or re-fetches instead of restoring instantly from an in-memory BFCache snapshot.
   - **Automatic Tab Freezing (`suspend_after_secs = 30`) & Unloading (`discard_after_secs = 600` / `--memory-budget-mb`):** Switching back to a frozen tab incurs a brief resume delay and paused background timers; switching back to an unloaded tab triggers a full reload (scroll position is restored automatically).
4. **Multi-Tab Process Sharing (`--renderer-process-limit=6`):**
   - Beyond 6 tabs, new tabs share existing renderer processes, trading away per-tab CPU isolation and crash isolation to prevent renderer process sprawl.

### Memory vs. Performance Tuning Knobs

| Goal | Recommended Configuration |
| --- | --- |
| **Maximum agent density (lowest RAM)** | `--engine feather --headless` (~15 MB/tab) or Compatibility Host with `--memory-budget-mb 600 --discard-after-secs 120 --renderer-limit 4` |
| **Balanced (default)** | Compatibility Host with `--memory-budget-mb 1200 --discard-after-secs 600 --renderer-limit 6` (Windows: `suspend_after_secs: 30`) |
| **Maximum responsiveness / speed** | Compatibility Host with `--memory-budget-mb 0 --discard-after-secs 0 --renderer-limit 16` (Windows `config.json`: `"suspend_after_secs": 0`) |

### Measured Stress Benchmarks (Where Stock Chrome Is Faster)

[![Feather Memory-vs-Performance Tradeoffs — 14-Second Benchmark Video (click for 1080p MP4)](benchmarks/feather-tradeoffs-preview.gif)](https://github.com/ShikeChen01/feather-browser/releases/latest/download/feather-tradeoffs-demo.mp4)

*14-second honest tradeoff video ([1080p MP4](https://github.com/ShikeChen01/feather-browser/releases/latest/download/feather-tradeoffs-demo.mp4) · [`feather-tradeoffs-demo.mp4`](benchmarks/feather-tradeoffs-demo.mp4) · [Scoreboard PNG](benchmarks/tradeoffs-summary.png))*

Reproducible locally with `node tools/bench-tradeoffs.mjs --auto --out docs/results/2026-12-16-tradeoffs.json` (zero npm deps, ephemeral local `127.0.0.1` server, Windows 11 x64 / NVIDIA RTX 3070 Ti; raw JSON: [`2026-12-16-tradeoffs.json`](results/2026-12-16-tradeoffs.json)):

| Stress Workload (Lower ms = Faster) | Chrome (Headless, GPU on) | Chrome (`--disable-gpu` + `--optimize-for-size`)* | Feather Compatibility Host (WebView2, GPU on) | Feather Pure-Rust Engine (`--engine feather --headless`) |
| --- | ---: | ---: | ---: | ---: |
| **WebGL 30-Frame Shader Draw** | **16.2 ms** (1,852 FPS, RTX 3070 Ti) | **122.4 ms** (245 FPS — **7.6× slower**, software fallback) | **18.0 ms** (1,667 FPS, RTX 3070 Ti) | **Unsupported** (no WebGL/WebGPU) |
| **JS Prime Sieve (`n = 150,000`)** | **1.9 ms** (V8 JIT) | **2.4 ms** (1.3× slower) | **3.2 ms** (1.7× slower) | **17.1 ms** (**9.0× slower** — JIT-free VM) |
| **JSON Round-Trip (2,500 objects)** | **0.7 ms** | **1.3 ms** (1.9× slower) | **1.8 ms** (2.6× slower) | **9.0 ms** (**12.9× slower**) |
| **DOM 3,000-Node Mutation + Reflow** | **12.9 ms** | **11.9 ms** | **16.0 ms** (1.2× slower) | **24.2 ms** (**1.9× slower**) |
| **Canvas 2D (1,200 rects × 15 frames)** | **54.4 ms** | **3.1 ms** *(deferred software queue)†* | **36.5 ms** | **182.6 ms** (**3.4× slower** — CPU 2D) |
| **Back Navigation (`history.back`)** | **8.2 ms** (BFCache on) | **13.9 ms** (1.7× slower — BFCache off) | **10.6 ms** (1.3× slower — BFCache off) | **12.1 ms** (1.5× slower) |

*\*Simulates the exact Linux/macOS `--headless` Compatibility Host flags (`--disable-gpu`, `--js-flags=--optimize-for-size`, BFCache/Prerender2/SpareRenderer disabled).*
*†Without a `getImageData` pixel readback, headless `--disable-gpu` batches software Canvas 2D commands asynchronously; WebGL above includes a synchronous `gl.readPixels` barrier per frame to measure true GPU vs. software rasterization cost (**7.6× slowdown**).*

**Takeaway:** For typical AI agent workflows (navigating pages, reading DOM outlines, clicking forms, calling APIs, taking static screenshots), spending an extra 1–15 ms on JS/DOM/Back-Forward in exchange for **2×–20× less RAM** is an easy win. For WebGL 3D apps, 60fps Canvas games, or heavy client-side JS compute, stock Chrome (or Feather's GPU-enabled Compatibility Host) is markedly faster.
