# Feather Browser `v1.5.0` — Benchmarks, Live 3D Web-Game & 60-Second Side-by-Side Demos

Feather Browser **`v1.5.0`** is engineered for **high-density, low-RAM AI agent workloads and everyday browsing** with 100% Chromium web platform compatibility and complete transparency across both speed/RAM wins and deliberate GPU/memory tradeoffs. Every chart, table, and 60-second side-by-side video below is captured live from `v1.5.0` release binaries and reproducible locally via zero-dependency scripts in [`tools/`](../tools/).

---

## 1. Comprehensive `v1.5.0` Benchmark Suite (`tools/benchmark-suite.mjs`)

Reproduce identically on **Windows, Linux, or macOS** (Node.js 22+, zero npm dependencies, deterministic local HTTP + WebSocket test server):

```bash
node tools/benchmark-suite.mjs --tabs 1,5,10,25 --runs 3 --out docs/results/2026-12-21-v15-benchmark.json
node tools/bench-tradeoffs.mjs --auto --out docs/results/2026-12-21-tradeoffs.json
python tools/generate-v15-charts.py --input docs/results/2026-12-21-v15-benchmark.json --out-dir docs/benchmarks
python tools/record-benchmark-videos.py
```

*Baseline environment: Windows 11 x64 (`10.0.26300`), Intel Core i5-12600KF (16 threads), 32 GB RAM, NVIDIA RTX 3070 Ti, Feather Browser `v1.5.0` (`1.05 MiB` `feather.exe`) vs. Google Chrome `159.0.8154.108` (`532.15 MiB` install). Raw JSON: [`2026-12-21-v15-benchmark.json`](results/2026-12-21-v15-benchmark.json) & [`2026-12-21-tradeoffs.json`](results/2026-12-21-tradeoffs.json).*

### 1A. Flagship 60-Second Live Side-by-Side Demo (`v1.5.0` vs. Google Chrome 159)

[![Feather Browser v1.5.0 vs Google Chrome 159 — 60-Second Live Demo (click for 1080p MP4)](benchmarks/feather-vs-chrome-preview.gif)](benchmarks/feather-vs-chrome-60s-demo.mp4)

- **60-second 1080p showcase:** [`feather-vs-chrome-60s-demo.mp4`](benchmarks/feather-vs-chrome-60s-demo.mp4) — continuous live side-by-side capture (Feather `v1.5.0` left, Chrome 159 middle, live telemetry docked right) demonstrating the `1.05 MiB` host, 4,805-domain shield, live MCP agent automation, 1 → 25 tab scaling, and 1-click `/unload_others` (`208.9 MiB → 9.1 MiB`, **61.2× less RAM** than Chrome's `554.4 MiB`).

### 1B. Live Real-Website 3-Act AI Agent Workflow (60-Second Screen Capture)

[![60s Real-Website 3-Act AI Agent Workflow (click for 1080p MP4)](benchmarks/benchmark-agent-workflow-preview.gif)](benchmarks/benchmark-agent-workflow-60s.mp4)

- **60-second 1080p showcase:** [`benchmark-agent-workflow-60s.mp4`](benchmarks/benchmark-agent-workflow-60s.mp4) (2.50 MiB) — Feather `v1.5.0` (left) and Chrome 159 (middle) executing a 3-act real public-website workflow in lockstep (zero personal PII) with live MCP tool stream and docked RAM sidebar:
  - **Act 1 (0–20s) — Real Job Search (`remotive.com`):** Structured `[Label](eN)` outline extraction (`344 B` vs `256 KB` raw HTML), opening a live Senior React Full-stack Developer role, scrolling requirements, highlighting the Apply CTA — **133.2 MiB (7p)** vs. Chrome **228.0 MiB (12p)** (**1.71× less RAM**).
  - **Act 2 (20–40s) — Real YouTube Search & Feed Scroll (Clean Guest):** Live search (`rust programming`) and smooth scroll across real video cards — **476.4 MiB (11p)** vs. Chrome **584.4 MiB (15p)** (**1.23× less RAM**).
  - **Act 3 (40–60s) — Canadian CPI Portal + Official Statistics Canada CSV Download:** Live Bank of Canada Key Inflation Indicators dashboard + real download & extraction of Statistics Canada's **`18100004-eng.zip`** (`15.39 MB` ZIP → `18100004.csv`, `161.9 MB`, **`1,158,928` rows**) — **471.7 MiB (11p)** vs. Chrome **529.3 MiB (16p)** (**1.12× less RAM**).

![Feather Browser v1.5.0 Agent Operations & Cold-Start Latency](benchmarks/v15-agent-latency.png)

| Operation (Median of 3 Runs, Lower = Faster) | Feather Browser `v1.5.0` | Google Chrome 159 | Comparison |
| --- | ---: | ---: | ---: |
| **Warm Navigation (`Page.navigate`)** | **12.8 ms** | 15.6 ms | **1.22× faster** |
| **DOM Outline Extraction** | **0.6 ms** | 0.8 ms | **1.33× faster** |
| **Cold Start to CDP Ready** | **222.7 ms** | 228.1 ms | **1.02× faster** |
| **Cold Start to First Interactive Page** | **338.7 ms** | 336.5 ms | Parity |
| **Full 7-Step Warm Agent Workflow** | **130.8 ms** | 122.8 ms | Parity (at 2.1× less RAM) |
| **Live `Fetch.*` Request Intercept & Mock** | **4.1 ms** | 3.8 ms | Parity |
| **Viewport PNG Screenshot (`captureScreenshot`)** | **70.7 ms** | 68.0 ms | Parity |
| **PDF 1.4 Export (`Page.printToPDF`)** | **44.0 ms** | 33.1 ms | 1.33× |
| **On-Disk Host Binary Footprint** | **1.05 MiB** | 532.15 MiB | **507× smaller** |

### 1C. Live Multi-Tab Fleet Density & Horizontal Scaling (60-Second Screen Capture)

[![60s Live Fleet Density & Multi-Tab Scaling (click for 1080p MP4)](benchmarks/benchmark-fleet-scaling-preview.gif)](benchmarks/benchmark-fleet-scaling-60s.mp4)

- **60-second 1080p showcase:** [`benchmark-fleet-scaling-60s.mp4`](benchmarks/benchmark-fleet-scaling-60s.mp4) — continuous live browsing tour cycling through all 5 real-world web archetypes on Feather `v1.5.0` (left) and Chrome 159 (middle) as concurrent tabs ramp `1 → 5 → 10 → 25` and trigger `/unload_others`, with live scaling graph docked on the right.

![Feather Browser v1.5.0 Fleet Density & Horizontal Tab Scaling](benchmarks/v15-fleet-scaling.png)

| Concurrent Headless Tabs (`benchmark-suite.mjs`) | Feather Browser `v1.5.0` Private RAM (RSS / Procs) | Google Chrome 159 Private RAM (RSS / Procs) | Feather Advantage |
| --- | ---: | ---: | ---: |
| **1 Tab** | **66.09 MB** (308.1 MB RSS · 7p) | 136.13 MB (539.0 MB RSS · 11p) | **2.06× less RAM** |
| **5 Tabs** | **135.71 MB** (560.1 MB RSS · 11p) | 184.64 MB (767.1 MB RSS · 15p) | **1.36× less RAM** |
| **10 Tabs** | **179.66 MB** (646.7 MB RSS · **12p capped**) | 248.93 MB (1,048.0 MB RSS · 20p) | **1.39× less RAM · 1.7× fewer procs** |
| **25 Tabs** | **286.63 MB** (758.0 MB RSS · **12p capped**) | 428.33 MB (1,881.1 MB RSS · 35p) | **1.49× less Private RAM · 2.48× less RSS · 2.9× fewer procs** |
| **Marginal RAM / Tab & Fleet Density** | **9.19 MB/tab → ~105 tabs / GB** | 12.18 MB/tab → ~73 tabs / GB | **1.44× higher density** |

In the live interactive control benchmark (`record-benchmark-videos.py`) with 1-click `/unload_others` across 25 active tabs:
- **Feather Browser `v1.5.0`:** `92.4 MiB (1t)` → `124.8 MiB (10t)` → **`208.9 MiB (25t)`** → **`9.1 MiB` after `/unload_others`**
- **Google Chrome 159:** `168.4 MiB (1t)` → `324.4 MiB (10t)` → **`554.4 MiB (25t)`** (**2.65× less active RAM, 61.2× less RAM unloaded**)

### 1D. 100% Capability, CDP `v1.5`, MCP & Real-World Archetype Parity

![Feather Browser v1.5.0 Capability & Archetype Parity Scorecard](benchmarks/v15-capability-scorecard.png)

| Verification Pillar | Feather Browser `v1.5.0` | Google Chrome 159 | Notes |
| --- | ---: | ---: | --- |
| **Web Platform Matrix** | **12 / 12 (100%)** | 12 / 12 (100%) | HTML5/DOM, Shadow DOM, CSS Flex/Grid, Canvas 2D, SVG, Forms, same-origin `<iframe>`, Web Storage, HTTP/DOM Cookies, `fetch()`+CORS, RFC 6455 WebSockets, ES2023+ JS |
| **Chromium CDP `v1.5` Matrix** | **16 / 16 (100%)** | 16 / 16 (100%) | `Page`, `Runtime` (`awaitPromise`/`callFunctionOn`/exceptions), `DOM` (`describeNode`/`focus`/`setFileInputFiles`), `Network` (`getResponseBody`/cookies/headers), `Fetch` (mock/abort), `Emulation` (UA/media/TZ/locale/geo), `Input`, `printToPDF`, dialogs |
| **5 Real-World Web Archetypes** | **100.0% text parity · 5/5 PNGs** | 100.0% baseline · 5/5 PNGs | Avg load **37.5 ms** (Feather) vs. **37.8 ms** (Chrome) across Tech Docs, News Editorial, E-Commerce, SPA Dashboard, and 500-Row Table |
| **Official MCP Server (`mcp/` `v1.5.0`)** | **75 / 75 checks (100%)** | — | **46 native `feather_*` tools (`49/49`)**, **57 `@playwright/mcp` `browser_*` tools (`17/17`)**, **32 `chrome-devtools-mcp` tools (`9/9`)** — **100% core parity with both** (`--compat all` = 135 tools) |
| **Playwright Page Test Suite (136 specs)** | **2,544 pass (98.2%)** | Baseline | Full triage in [`2026-11-24-playwright-full-triage.md`](results/2026-11-24-playwright-full-triage.md); plus `18 / 18` [`tools/cdp-probe.mjs`](../tools/cdp-probe.mjs) |

---

## 2. Live Online 3D Web-Game (`HexGL`), Heavy GPU Canvas 2D & Worst-Case Tradeoffs (60-Second Video)

To stress rendering on a real public 3D web game, we raced the popular Wipeout-style online **3D WebGL game [`HexGL`](https://hexgl.bkcore.com/play/)** via automated CDP keyboard controls (`ArrowUp`/`ArrowLeft`/`ArrowRight`) across three live runtimes, followed by a fresh-instance **heavy GPU-composited Canvas 2D stress scene** (`130` overlapping radial-gradient glow orbs + `shadowBlur = 12` + `ctx.filter = 'blur(2px)'` + `'lighter'` additive blending, paced over real `requestAnimationFrame` frames with **zero `getImageData` readback stalls**):

[![60s Live Online 3D Web-Game (HexGL) & GPU Tradeoff Showcase (click for 1080p MP4)](benchmarks/tradeoff-graphics-preview.gif)](benchmarks/tradeoff-graphics-60s.mp4)

- **60-second 3-panel 1080p showcase:** [`tradeoff-graphics-60s.mp4`](benchmarks/tradeoff-graphics-60s.mp4) (4.00 MiB)
  - **0–34s — Live Online 3D WebGL Game (`https://hexgl.bkcore.com/play/`):** Google Chrome 159 GPU (`60.3 FPS` / `16.6 ms/f`, `290.5 MiB`, 12p) vs. Feather Browser `v1.5.0` GPU On (**`60.2 FPS` / `16.6 ms/f`, `198.1 MiB`, 8p — 1.47× less RAM at identical 60 FPS**) vs. Feather `v1.5.0` `--disable-gpu` SwiftShader (**`14.2 FPS` / `70.5 ms/f` — 4.2× software slowdown**, `332.1 MiB` as CPU 3D textures move into system RAM).
  - **34–50s — Heavy GPU Canvas 2D Stress (130 Glow Orbs + `blur(2px)` + `shadowBlur`, `rAF` paced, fresh instance):** Google Chrome 159 GPU (`61.1 FPS` / `16.4 ms/f`, `201.0 MiB`) vs. Feather Browser `v1.5.0` GPU On (**`60.7 FPS` / `16.5 ms/f`, `124.8 MiB` — 1.61× less RAM**) vs. Feather `v1.5.0` `--disable-gpu` (**`2.0 FPS` / `503.0 ms/f` — 30.4× software slowdown**, `126.5 MiB`).
  - **50–60s — Heavy JS Compute (`150k` Prime Sieve + `2.5k` JSON), BFCache Back-Navigation & Compact `v1.5.0` Tuning Guide.**

### Stress & Worst-Case Microbenchmark Matrix (`2026-12-21-tradeoffs.json` + Live Capture)

Reproducible locally with `node tools/bench-tradeoffs.mjs --auto --out docs/results/2026-12-21-tradeoffs.json` and `python tools/record-benchmark-videos.py --only tradeoff` (Windows 11 x64, NVIDIA RTX 3070 Ti):

| Workload | Chrome 159 (GPU On) | Feather `v1.5.0` (GPU On — Default) | Chrome 159 (`--disable-gpu`) | Feather `v1.5.0` (`--disable-gpu` + `--optimize-for-size`)* | Notes |
| --- | ---: | ---: | ---: | ---: | --- |
| **Live Online 3D WebGL Game (`HexGL`, `rAF`)** | **60.3 FPS** (`16.6 ms/f`, 290.5 MiB) | **60.2 FPS** (`16.6 ms/f`, **198.1 MiB — 1.47× less RAM**) | — | **14.2 FPS** (`70.5 ms/f`, **4.2× SW slowdown**, 332.1 MiB) | Real live 3D racing; GPU On matches Chrome at locked 60 FPS with 1.47× less RAM |
| **Heavy GPU Canvas 2D (`rAF`, live fresh instance)** | **61.1 FPS** (`16.4 ms/f`, 201.0 MiB) | **60.7 FPS** (`16.5 ms/f`, **124.8 MiB — 1.61× less RAM**) | — | **2.0 FPS** (`503.0 ms/f` — **30.4× SW slowdown**, 126.5 MiB) | Real `rAF` compositor pacing with zero `getImageData` readback stall |
| **Heavy GPU Canvas 2D (`rAF`, `bench-tradeoffs.mjs`)** | **49.1 FPS** (`20.3 ms/f`) | **53.8 FPS** (`18.6 ms/f`) | **2.1 FPS** (`483.7 ms/f`) | **2.3 FPS** (`441.0 ms/f` — **23.4× SW slowdown**) | Deterministic zero-dependency CLI verification |
| **WebGL 30-Frame Sync Shader (`gl.readPixels`)** | **6.8 ms** (4,412 draw-FPS) | **7.8 ms** (3,846 draw-FPS) | **191.4 ms** (157 draw-FPS) | **178.9 ms** (168 draw-FPS — **22.9× SW slowdown**) | Keep GPU on for 3D WebGL / WebGPU workloads |
| **JS Prime Sieve (`n = 150,000`) & JSON (2,500 objs)** | **1.9 ms / 0.7 ms** (214.5 MiB) | **2.0 ms / 0.8 ms** (**150.1 MiB — 1.43× less RAM**) | **2.2 ms / 1.2 ms** | **1.7 ms / 0.9 ms** (**134.2 MiB — 1.60× less RAM**) | Compact V8 heaps preserve compute speed while saving system RAM |
| **Back Navigation (`history.back`)** | **8.3 ms** (BFCache on) | **9.7 ms** (BFCache off) | **12.5 ms** (BFCache off) | **12.6 ms** (BFCache off) | Disabling BFCache frees retained background DOM trees |

*\*Server/container headless profile (`--disable-gpu`, `--js-flags=--optimize-for-size`, BFCache/Prerender2/SpareRenderer disabled). Note: on heavy 3D WebGL scenes like HexGL, SwiftShader stores 3D textures in CPU system RAM instead of GPU VRAM (+14% sys RAM on 3D scenes), whereas on standard DOM/JS workloads (`134.2 MiB` vs. `150.1 MiB`) and GPU-less Linux servers, `--disable-gpu` eliminates the dedicated ~100–200 MB GPU process.*

### Performance Profiles & Tuning Knobs

| Goal | Recommended Configuration |
| --- | --- |
| **Maximum agent density (lowest RAM)** | `feather --headless --memory-budget-mb 600 --discard-after-secs 120 --renderer-limit 4` |
| **Balanced (default)** | `feather --memory-budget-mb 1200 --discard-after-secs 600 --renderer-limit 6` (Windows: `suspend_after_secs: 30`) |
| **Maximum GPU & tab-resume responsiveness (3D games, heavy SPAs)** | Default GPU-enabled mode with `--memory-budget-mb 0 --discard-after-secs 0 --renderer-limit 16` (Windows `config.json`: `"suspend_after_secs": 0`) |

---

## 3. 10-Website Public Memory Results (Desktop Auto-Hibernate & Unload vs. Chrome)

Measured across 10 live public websites (**DuckDuckGo, Wikipedia, GitHub, LinkedIn, Python.org, Rust-lang, Hacker News, MDN Web Docs, BBC News, YouTube**) in isolated uncontested passes sampling each browser's full OS process tree every 250 ms:

| Milestone | Feather Browser (RAM / Commit / Procs) | Google Chrome (RAM / Commit / Procs) | Feather Advantage |
| --- | ---: | ---: | ---: |
| **Cold Idle** | **2.7 MB** / 3.5 MB (0 WebView2) | ~140 MB / ~270 MB (11p) | **~50× less RAM** |
| **1 Tab** (DuckDuckGo) | **78.5 MB** / 186.9 MB (8p) | 166.6 MB / 355.9 MB (12p) | **2.1× less (-53%)** |
| **5 Tabs Open** | **224.5 MB** / 830.5 MB (14p) | 723.4 MB / 1,133.7 MB (19p) | **3.2× less (-69%)** |
| **10 Tabs Open (active median)** | **197.5 MB** / 1,252.4 MB (18p) | 1,407.2 MB / 2,144.6 MB (45p) | **7.1× less (-86%)** |
| **10 Tabs Idle (+35 s freeze)** | **107.4 MB** / 1,038.3 MB (19p) | 1,283.3 MB / 1,979.9 MB (48p) | **11.9× less (-92%)** |
| **Background Unload (`/unload_others`)** | **63.1 MB** / 434.1 MB (10p) | 1,284.1 MB / 1,980.8 MB (48p) | **20.3× less (-95%)** |
| **Close 9 → 1 Tab** | **49.9 MB** / 311.9 MB (9p) | 291.3 MB / 638.9 MB (12p) | **5.8× less (-83%)** |

![Live RAM and Commit Timeline](benchmarks/ram-timeline.png)

![Multi-Website RAM Comparison](benchmarks/ram-comparison-bars.png)

![Private Commit and Process Count](benchmarks/process-footprint.png)
