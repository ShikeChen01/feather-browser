# Feather Browser — `v1.5` Benchmarks, Tradeoffs & 60-Second Video Showcases

Feather is engineered for **high-density, low-RAM AI agent workloads** with full transparency across both strengths and deliberate performance tradeoffs. Every chart, table, and 60-second video below is captured live from release binaries and reproducible locally via zero-dependency scripts in [`tools/`](../tools/).

---

## 1. Comprehensive `v1.5` Pure-Rust Headless Benchmark (`tools/benchmark-suite.mjs`)

Reproduce identically on **Windows, Linux, or macOS** (Node.js 22+, zero npm dependencies, deterministic local HTTP + WebSocket test server):

```bash
node tools/benchmark-suite.mjs --tabs 1,5,10,25 --runs 3 --out docs/results/2026-12-21-v15-benchmark.json
python tools/generate-v15-charts.py --input docs/results/2026-12-21-v15-benchmark.json --out-dir docs/benchmarks
```

*Baseline environment: Windows 11 x64 (`10.0.26300`), Intel Core i5-12600KF (16 threads), 32 GB RAM, NVIDIA RTX 3070 Ti, Feather `v1.5` release binaries (`15.33 MB` total) vs. Headless Chrome `159.0.8154.108` (`532.15 MB` install). Raw JSON: [`2026-12-21-v15-benchmark.json`](results/2026-12-21-v15-benchmark.json).*

### 1A. AI Agent Workflow & Cold-Start Latency (60-Second Video)

[![60s AI Agent Workflow Benchmark (click for 1080p MP4)](benchmarks/benchmark-agent-workflow-preview.gif)](benchmarks/benchmark-agent-workflow-60s.mp4)

- **60-second 1080p showcase:** [`benchmark-agent-workflow-60s.mp4`](benchmarks/benchmark-agent-workflow-60s.mp4) (1.32 MiB)
- **Live operations verified:** Cold start to CDP ready → cold first page load → structured `[Label](eN)` DOM outline extraction → form fill & submit → live `Fetch.*` API mock → viewport PNG screenshot → zero-dependency `@media print` PDF 1.4 export → `Network.getResponseBody`.

![Feather v1.5 Agent Operations & Cold-Start Latency](benchmarks/v15-agent-latency.png)

| Operation (Median of 3 Runs, Lower = Faster) | Feather Pure-Rust (`--engine feather`) | Headless Chrome 159 | Speed Ratio |
| --- | ---: | ---: | ---: |
| **Cold Start to CDP Ready** | **84.0 ms** | 240.3 ms | **2.86× faster** |
| **Cold Start to First Interactive Page** | **118.2 ms** | 348.0 ms | **2.94× faster** |
| **Viewport PNG Screenshot (`captureScreenshot`)** | **18.9 ms** | 66.6 ms | **3.52× faster** |
| **Warm Navigation (`Page.navigate`)** | **21.8 ms** | 18.2 ms | 1.20× |
| **DOM Outline Extraction** | **1.4 ms** | 1.2 ms | 1.17× |
| **Zero-Dep PDF 1.4 Export (`Page.printToPDF`)** | **41.6 ms** | 37.2 ms | 1.12× |
| **Full 7-Step Warm Agent Workflow** | **139.5 ms** | 130.9 ms | 1.07× (at 8.9× less RAM) |
| **Live `Fetch.*` Request Intercept & Mock** | **38.5 ms** | 5.5 ms | 7.00× (cross-process broker IPC) |
| **On-Disk Binary Footprint** | **15.33 MB** (`2.31` + `13.01` MB) | 532.15 MB | **34.7× smaller** |

### 1B. Fleet Density & Horizontal Multi-Tab Scaling (60-Second Video)

[![60s Fleet Density & Multi-Tab Scaling Benchmark (click for 1080p MP4)](benchmarks/benchmark-fleet-scaling-preview.gif)](benchmarks/benchmark-fleet-scaling-60s.mp4)

- **60-second 1080p showcase:** [`benchmark-fleet-scaling-60s.mp4`](benchmarks/benchmark-fleet-scaling-60s.mp4) (1.51 MiB)

![Feather v1.5 Fleet Density & Horizontal Tab Scaling](benchmarks/v15-fleet-scaling.png)

| Concurrent Tabs | Feather Pure-Rust Private RAM (RSS / Procs) | Headless Chrome 159 Private RAM (RSS / Procs) | RAM Saved |
| --- | ---: | ---: | ---: |
| **1 Tab** | **15.30 MB** (55.8 MB RSS · 2p) | 136.55 MB (539.1 MB RSS · 11p) | **8.9× less RAM** |
| **5 Tabs** | **35.55 MB** (182.0 MB RSS · 6p) | 183.73 MB (765.3 MB RSS · 15p) | **5.2× less RAM** |
| **10 Tabs** | **60.39 MB** (340.0 MB RSS · 11p) | 244.42 MB (1,044.2 MB RSS · 20p) | **4.0× less RAM** |
| **25 Tabs** | **134.25 MB** (810.9 MB RSS · 26p) | 424.62 MB (1,875.9 MB RSS · 35p) | **3.2× less RAM** |
| **Marginal RAM / Tab** | **4.96 MB / tab** | 12.00 MB / tab | **2.4× leaner per tab** |
| **Estimated Fleet Density (1 GB RAM)** | **~204 tabs / GB** | ~74 tabs / GB | **2.8× higher density** |

### 1C. Functional Capability, CDP `v1.5` & Real-World Archetype Parity

![Feather v1.5 Capability & Archetype Parity Scorecard](benchmarks/v15-capability-scorecard.png)

| Verification Pillar | Feather Pure-Rust Result | Headless Chrome 159 | Notes |
| --- | ---: | ---: | --- |
| **Chromium CDP `v1.5` Matrix** | **16 / 16 (100%)** | 16 / 16 (100%) | `Page`, `Runtime` (`awaitPromise`/`callFunctionOn`/exceptions), `DOM` (`describeNode`/`focus`/`setFileInputFiles`), `Network` (`getResponseBody`/cookies/headers), `Fetch` (mock/abort), `Emulation` (UA/media/TZ/locale/geo), `Input`, `printToPDF`, dialogs |
| **Web Platform Matrix** | **10 / 12 (83%)** | 12 / 12 (100%) | Passes HTML5/DOM, Shadow DOM, CSS Flex/Grid, Canvas 2D, SVG, same-origin `<iframe>`, Web Storage, HTTP/DOM Cookies, `fetch()`+CORS, ES2023+ JS; open items tracked: JS `.checked = true` sibling radio uncheck and direct loopback `ws://` inside strict Windows AppContainer sandbox |
| **5 Real-World Web Archetypes** | **100.0% text parity · 5/5 PNGs** | 100.0% baseline · 5/5 PNGs | Avg load **34.2 ms** (Feather) vs **40.7 ms** (Chrome) across Tech Docs (`29.2 ms`), News Editorial (`22.4 ms`), E-Commerce Catalog (`26.5 ms`), SPA Dashboard (`60.9 ms`), and 500-Row Financial Table (`32.2 ms`) |
| **JavaScript Conformance (`test262`)** | **52,860 / 53,801 (98.25%)** | — | Zero crashes across full `test262` suite |
| **CSS2 Visual Conformance (WPT)** | **5,635 / 5,828 (96.7%)** | — | Zero crashes across WPT CSS2 reftests |
| **Official MCP Server (`mcp/`)** | **44 / 44 native + 13 / 13 Playwright compat** | — | 37 native `feather_*` tools + 21 drop-in `@playwright/mcp` `browser_*` tools (`--compat playwright`) |
| **Cross-Platform CI (`v1.5`)** | **Windows + Linux + macOS Apple Silicon** | — | Full native engine test suite & release builds verified across all 3 desktop OSes |

---

## 2. Performance & Intensive Graphics Tradeoffs (60-Second Video & Worst-Case Telemetry)

Feather delivers **3×–20× RAM savings** through explicit architectural choices—and ships **both** the Pure-Rust Engine and the GPU-accelerated Compatibility Host so developers never have to compromise when a workload demands 3D graphics or V8 JIT throughput.

[![60s Performance & Intensive Graphics Tradeoff Showcase (click for 1080p MP4)](benchmarks/tradeoff-graphics-preview.gif)](benchmarks/tradeoff-graphics-60s.mp4)

- **60-second 3-panel 1080p showcase:** [`tradeoff-graphics-60s.mp4`](benchmarks/tradeoff-graphics-60s.mp4) (3.69 MiB)
  - **0–20s — 3D WebGL Shader Stress:** Google Chrome GPU (`139.6 MiB`) vs. Feather Compatibility Host WebView2 GPU (**matching 60 FPS hardware WebGL at `67.1 MiB` — 2.1× less RAM**) vs. Feather Pure-Rust (`13.9 MiB` — 10.0× less RAM, CPU 2D boundary).
  - **20–42s — Heavy Canvas 2D Stress (1,200 Animated Particles):** Replayed 1:1 at real measured frame pacing so viewers experience smooth GPU 60 FPS on Chrome & Feather Compatibility Host (`74.2 MiB`) side-by-side with Pure-Rust software CPU 2D cadence at `17.1 MiB` (9.2× less RAM).
  - **42–60s — Heavy JS Compute & BFCache Race + Decision Matrix:** Real measured prime sieve, JSON round-trip, and `history.back()` timings paired with live RAM footprint bars.

### Stress & Worst-Case Microbenchmark Matrix

Reproducible locally with `node tools/bench-tradeoffs.mjs --auto --out docs/results/2026-12-16-tradeoffs.json` (Windows 11 x64, NVIDIA RTX 3070 Ti; raw JSON: [`2026-12-16-tradeoffs.json`](results/2026-12-16-tradeoffs.json)):

| Workload (Lower ms = Faster) | Chrome (Headless, GPU on) | Chrome (`--disable-gpu` + `--optimize-for-size`)* | Feather Compatibility Host (WebView2, GPU on) | Feather Pure-Rust Engine (`--engine feather`) |
| --- | ---: | ---: | ---: | ---: |
| **WebGL 30-Frame Shader Draw** | **16.2 ms** (1,852 FPS) | **122.4 ms** (7.6× SW fallback) | **18.0 ms** (1,667 FPS · **2.1× less RAM**) | CPU 2D engine (**10.0× less RAM**) |
| **Canvas 2D (1,200 rects × 15 frames)** | **54.4 ms** | **3.1 ms** *(deferred SW queue)†* | **36.5 ms** (**1.5× faster** · **2.1× less RAM**) | **182.6 ms** (3.4×, CPU 2D · **9.2× less RAM**) |
| **JS Prime Sieve (`n = 150,000`)** | **1.9 ms** (V8 JIT) | **2.4 ms** (1.3×) | **3.2 ms** (1.7×) | **17.1 ms** (9.0×, JIT-free VM) |
| **JSON Round-Trip (2,500 objects)** | **0.7 ms** | **1.3 ms** (1.9×) | **1.8 ms** (2.6×) | **9.0 ms** (12.9×, JIT-free VM) |
| **DOM 3,000-Node Mutation + Reflow** | **12.9 ms** | **11.9 ms** | **16.0 ms** (1.2×) | **24.2 ms** (1.9×) |
| **Back Navigation (`history.back`)** | **8.2 ms** (BFCache on) | **13.9 ms** (1.7×, BFCache off) | **10.6 ms** (1.3×, BFCache off) | **12.1 ms** (1.5×) |

*\*Exact flags used by Feather's Linux/macOS `--headless` Compatibility Host (`--disable-gpu`, `--js-flags=--optimize-for-size`, BFCache/Prerender2/SpareRenderer disabled).*
*†Without a `getImageData` readback barrier, headless `--disable-gpu` queues software Canvas 2D commands asynchronously; WebGL above includes a synchronous `gl.readPixels` barrier per frame.*

### Performance Profiles & Tuning Knobs

| Goal | Recommended Configuration |
| --- | --- |
| **Maximum agent density (lowest RAM & fastest cold start)** | `--engine feather --headless` (15.3 MB/tab, ~204 tabs/GB) or Compatibility Host with `--memory-budget-mb 600 --discard-after-secs 120 --renderer-limit 4` |
| **Balanced (default Compatibility Host)** | `--memory-budget-mb 1200 --discard-after-secs 600 --renderer-limit 6` (Windows: `suspend_after_secs: 30`) |
| **Maximum GPU/JS throughput (3D WebGL, 60 FPS Canvas, heavy SPAs)** | Compatibility Host with GPU enabled and `--memory-budget-mb 0 --discard-after-secs 0 --renderer-limit 16` (Windows `config.json`: `"suspend_after_secs": 0`) |

---

## 3. 60-Second Live 10-Website Demo (Compatibility Host vs. Stock Chrome 158)

[![Feather vs Chrome — 60-Second Live Demo (click for 1080p MP4)](benchmarks/feather-vs-chrome-preview.gif)](benchmarks/feather-vs-chrome-60s-demo.mp4)

- **60-second showcase (1080p, 3.97 MiB):** [`feather-vs-chrome-60s-demo.mp4`](benchmarks/feather-vs-chrome-60s-demo.mp4) (rebuilt reproducibly via [`tools/build-60s-demo.py`](../tools/build-60s-demo.py))
- **Full 78-second uncut recording (1080p, 5.0 MiB):** [`feather-vs-chrome-demo.mp4`](benchmarks/feather-vs-chrome-demo.mp4)

Same 10 live public websites (**DuckDuckGo, Wikipedia, GitHub, LinkedIn, Python.org, Rust-lang, Hacker News, MDN Web Docs, BBC News, YouTube**), measured in isolated uncontested passes across each browser's full OS process tree every 250 ms.

Raw files: [`2026-12-09-v101-feather-vs-chrome.json`](results/2026-12-09-v101-feather-vs-chrome.json) · [`2026-12-09-v101-feather-vs-chrome.csv`](results/2026-12-09-v101-feather-vs-chrome.csv)

| Milestone | Feather Compatibility Host (RAM / Commit / Procs) | Chrome 158 (RAM / Commit / Procs) | Feather Advantage |
| --- | ---: | ---: | ---: |
| **Cold Idle** | **2.7 MB** / 3.5 MB (0 WebView2) | ~140 MB / ~270 MB (11p) | **~50× less RAM** |
| **1 Tab** (DuckDuckGo) | **78.5 MB** / 186.9 MB (8p) | 166.6 MB / 355.9 MB (12p) | **2.1× less (-53%)** |
| **5 Tabs Open** | **224.5 MB** / 830.5 MB (14p) | 723.4 MB / 1,133.7 MB (19p) | **3.2× less (-69%)** |
| **10 Tabs Open (active median)** | **197.5 MB** / 1,252.4 MB (18p) | 1,407.2 MB / 2,144.6 MB (45p) | **7.1× less (-86%)** |
| **10 Tabs Idle (+35 s freeze)** | **107.4 MB** / 1,038.3 MB (19p) | 1,283.3 MB / 1,979.9 MB (48p) | **11.9× less (-92%)** |
| **Background Unload (`/unload_others`)** | **63.1 MB** / 434.1 MB (10p) | 1,284.1 MB / 1,980.8 MB (48p) | **20.3× less (-95%)** |
| **Close 9 → 1 Tab** | **49.9 MB** / 311.9 MB (9p) | 291.3 MB / 638.9 MB (12p) | **5.8× less (-83%)** |

**10 Tabs Open — Python.org (`166 MB` Feather Compatibility Host vs `1,403 MB` Chrome — 8.4× less RAM):**
![Feather vs Chrome on Python.org](benchmarks/side-by-side-python.png)

**10 Tabs Open — YouTube (`94 MB` Feather Compatibility Host with 2 ads blocked vs `1,407 MB` Chrome — 14.9× less RAM):**
![Feather vs Chrome on YouTube](benchmarks/side-by-side-youtube.png)

![Live RAM and Commit Timeline](benchmarks/ram-timeline.png)

![Multi-Website RAM Comparison](benchmarks/ram-comparison-bars.png)

![Private Commit and Process Count](benchmarks/process-footprint.png)

---

## 4. Compatibility Host Automation Verification (WebView2 Mode)

- **Playwright page tests (136 spec files):** **2,544 pass** (98.2% of executed tests; see [full triage](results/2026-11-24-playwright-full-triage.md)).
- **DevTools Protocol probe (`tools/cdp-probe.mjs`):** **18 / 18 pass**.
