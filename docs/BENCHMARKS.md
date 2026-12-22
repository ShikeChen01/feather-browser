# Feather Browser `v1.5.0` — Benchmarks, 30 FPS Desktop Recordings & Tradeoffs

Feather Browser `v1.5.0` is a lightweight Rust host built primarily for **Linux** servers, containers, and agent workloads (with native macOS and Windows builds), wrapping system Chromium (Linux/macOS) or OS WebView2 (Windows) with explicit memory controls, a 4,570-domain blocker, and an MCP server. Every measurement and 30 FPS recording below is reproducible locally via scripts in [`tools/`](../tools/).

*Cross-platform benchmark scripts (`tools/benchmark-suite.mjs`, `tools/bench-tradeoffs.mjs`) run natively on Linux, macOS, and Windows. The reference 30 FPS desktop captures and telemetry below were collected on a dedicated GPU workstation (Intel Core i5-12600KF, 32 GB RAM, NVIDIA RTX 3070 Ti, Windows 11 x64 `10.0.26300`) comparing Feather Browser `v1.5.0` vs. Google Chrome `159.0.8154.108`.*

```bash
# Reproducible local runners on Linux, macOS, or Windows (Node.js 22+ and Python 3)
node tools/benchmark-suite.mjs --tabs 1,5,10,25 --runs 3 --out docs/results/2026-12-21-v15-benchmark.json
node tools/bench-tradeoffs.mjs --auto --out docs/results/2026-12-21-tradeoffs.json
python3 tools/generate-v15-charts.py --input docs/results/2026-12-21-v15-benchmark.json --out-dir docs/benchmarks
```

---

## Linux: 10 Live Websites (Headless)

| 10 live sites, all tabs open (Linux, headless) | Private memory, median (range) | PSS | Processes | vs. Chrome |
| --- | ---: | ---: | ---: | ---: |
| Chrome, default flags | 869 MiB (856–890) | 1137 MiB | 29 | — |
| Chrome with Feather's flags | 813 MiB (777–814) | 1079 MiB | 25 | −6% |
| Feather, blocker off | 809 MiB (788–818) | 1076 MiB | 26 | −7% |
| **Feather, default** | **751 MiB** (738–768) | 1013 MiB | 25 | −14% |

- **Setup:** 5 runs per setup, one browser at a time, fresh profiles, Chrome for Testing `159.0.8154.112`, 12th Gen Intel(R) Core(TM) i5-12600KF, Ubuntu under WSL2. Feather's automatic tab closing was off, so every setup kept all 10 tabs open. Memory is summed over the whole process tree from `/proc/<pid>/smaps_rollup`, 12 s after opening the tabs.
- **Chrome with Feather's flags** is the same Chrome binary started with the exact flags Feather passes. It shows how much of the difference is flags alone.
- **Limits:** one machine, under WSL2, logged-out pages, no scrolling. Live pages change between runs.
- **Raw data:** [`2026-12-22-linux-10site.json`](results/2026-12-22-linux-10site.json)

```bash
node tools/bench-linux-live.mjs --feather target/release/feather --chrome /usr/bin/google-chrome --runs 5
```

### Why the Windows numbers look so much better

| Windows, headless, same 10 sites (median of 3) | Chrome RAM / commit | Feather RAM / commit | Difference |
| --- | ---: | ---: | ---: |
| 15 s after opening | 948 / 1,351 MiB | 810 / 1,182 MiB | −15% / −13% |
| 65 s after opening (idle tabs suspended at 30 s) | 823 / 1,208 MiB | 309 / 1,035 MiB | −62% / −14% |

Before the 30-second mark, Feather's lead on Windows is about the same size as on Linux. After it, idle tabs are suspended and Windows is asked to move their memory out of RAM, so RAM use drops sharply while committed memory changes far less. Linux has no equivalent step yet. Suspension pauses while an agent is connected, so for agent workloads expect the first row, not the second. Raw data: [`2026-12-22-windows-idle.json`](results/2026-12-22-windows-idle.json), from `tools/bench-windows-idle.mjs`.

---

## 1. 10 Real Public Websites — 30 FPS Desktop Recording (`v1.5.0` vs. Chrome 159, Windows)

[![Feather Browser v1.5.0 vs Google Chrome 159 — 60-Second 30 FPS Desktop Capture (click for 1080p MP4)](benchmarks/feather-vs-chrome-preview.gif)](benchmarks/feather-vs-chrome-60s-demo.mp4)

- **Recording:** [`feather-vs-chrome-60s-demo.mp4`](benchmarks/feather-vs-chrome-60s-demo.mp4) (`1920x1080`, `30 fps`, `60.0s`, `7.91 MiB`) captured via `ffmpeg -f gdigrab -framerate 30` on isolated visible `960x860` desktop windows (zero cross-browser memory contention).
- **Websites (exact same 10 live URLs):** DuckDuckGo, Wikipedia, GitHub, Python.org, Rust-lang, Hacker News, MDN Web Docs, BBC News, YouTube, and LinkedIn Jobs.
- **Raw telemetry:** [`2026-12-21-v15-desktop-10site.json`](results/2026-12-21-v15-desktop-10site.json) (full OS process-tree Private Working Set, Private Commit, and process count sampled every 250 ms via `PROCESS_MEMORY_COUNTERS_EX2`).

| Milestone (10 Real Public Websites) | Feather `v1.5.0` (Private WS / Commit / Procs) | Google Chrome 159 (Private WS / Commit / Procs) | Notes |
| --- | ---: | ---: | --- |
| **Cold Start Page Idle** | **2.6 MiB** / 3.4 MiB (0 WebView2) | ~140 MiB / ~270 MiB (11p) | Native Win32 Start Page spawns zero WebView2 processes until navigation |
| **1 Tab** (DuckDuckGo) | **148.4 MiB** / 245.2 MiB (8p) | 243.8 MiB / 394.0 MiB (11p) | 1.64× lower Private WS, 1.61× lower Commit |
| **5 Tabs Open** | **153.8 MiB** / 609.0 MiB (12p) | 510.6 MiB / 749.4 MiB (16p) | 3.32× lower Private WS, 1.23× lower Commit |
| **10 Tabs Active Tour** (GitHub / Python.org / YouTube) | **299.5–397.4 MiB** / 1,467.7–1,495.9 MiB (20–22p) | 1,490.9–1,566.3 MiB / 2,300.8–2,317.8 MiB (45–52p) | Active scrolling across live sites; 4,570-domain blocker active |
| **10 Tabs Auto-Frozen** (+34s idle, 30s hibernate) | **146.1 MiB** / 1,262.8 MiB (20p) | 1,403.3 MiB / 2,074.7 MiB (47p) | WebView2 `TrySuspendAsync` + `SetProcessWorkingSetSize` |
| **Background Tabs Discarded** (`/unload_others`) | **46.7 MiB** / 702.8 MiB (10p) | 1,380.8 MiB / 2,056.8 MiB (47p) | 9 inactive tabs discarded (reloaded on demand with scroll restore); Chrome retains all 10 |

---

## 2. Live 3-Act Real-Website AI Agent Workflow (30 FPS Desktop Capture)

[![60s 30 FPS Live LinkedIn Jobs, YouTube & Statistics Canada Agent Demo (click for 1080p MP4)](benchmarks/benchmark-agent-workflow-preview.gif)](benchmarks/benchmark-agent-workflow-60s.mp4)

- **Recording:** [`benchmark-agent-workflow-60s.mp4`](benchmarks/benchmark-agent-workflow-60s.mp4) (`1920x1080`, `30 fps`, `60.0s`, `5.89 MiB`) — isolated visible `840x680` desktop windows (fresh guest profiles) running three live public-website acts. The tool-call text under each browser is a caption added in editing, not a live MCP log:
  - **Act 1 (0–20s) — Real LinkedIn Jobs (`linkedin.com/jobs/search?keywords=Software%20Engineer&location=Canada`):** `120` public job cards rendered on both browsers, public sign-in modal dismissed cleanly via `×`, `[e1..e4]` cards tagged, live AWS Software Development Engineer posting opened and scrolled, Apply CTA highlighted without submitting personal data — **339.9 MiB** (`10p`) vs. Chrome **466.2 MiB** (`18p`).
  - **Act 2 (20–40s) — Real YouTube Guest Search (`rust programming`):** Smooth 30 FPS scrolling across 6 live video results — **407.7 MiB** (`9p`) vs. Chrome **575.5 MiB** (`11p`).
  - **Act 3 (40–60s) — Bank of Canada CPI Dashboard:** Live Bank of Canada Key Inflation Indicators page (`22` visuals). The Statistics Canada CSV shown on screen is downloaded once by the recording script, outside both browsers — **327.4 MiB** (`9p`) vs. Chrome **515.8 MiB** (`12p`).

---

## 3. Live 3D WebGL Game (`HexGL`), Heavy GPU Canvas 2D & Tradeoffs (30 FPS Desktop Capture)

[![60s 30 FPS Live HexGL 3D Racing & GPU Tradeoff Capture (click for 1080p MP4)](benchmarks/tradeoff-graphics-preview.gif)](benchmarks/tradeoff-graphics-60s.mp4)

- **Recording:** [`tradeoff-graphics-60s.mp4`](benchmarks/tradeoff-graphics-60s.mp4) (`1920x1080`, `30 fps`, `60.0s`, `5.54 MiB`) — isolated visible `960x640` desktop windows captured natively via `ffmpeg -f gdigrab -framerate 30` across three runtime profiles:
  - **0–34s — Live Online 3D WebGL Game (`https://hexgl.bkcore.com/play/`):** Automated keyboard racing (`ArrowUp`/`ArrowLeft`/`ArrowRight`) with real `requestAnimationFrame` FPS measurement.
  - **34–50s — Heavy GPU Canvas 2D (`rAF` Paced):** `130` overlapping radial-gradient glow orbs + `shadowBlur = 12` + `ctx.filter = 'blur(2px)'` + `'lighter'` additive blending with zero `getImageData` GPU-to-CPU readback stalls.
  - **50–60s — Heavy JS Compute (`150k` Prime Sieve + `2.5k` JSON) & `history.back()` BFCache Comparison.**

### Measured Graphics, Compute & Memory Tradeoffs

| Workload | Chrome 159 (GPU On) | Feather `v1.5.0` (GPU On — Default) | Feather `v1.5.0` (`--disable-gpu` + `--optimize-for-size`)* | Notes |
| --- | ---: | ---: | ---: | --- |
| **Live Online 3D WebGL Game (`HexGL`, `rAF`)** | **60.2 FPS** (`16.6 ms/f`, 272.3 MiB, 11p) | **60.0 FPS** (`16.7 ms/f`, **163.6 MiB**, 7p) | **19.3 FPS** (`51.7 ms/f`, 314.3 MiB, 7p) | Hardware GPU matches Chrome at 60 FPS with 1.66× less RAM; `--disable-gpu` drops 3.1× to SwiftShader and moves 3D textures into system RAM |
| **Heavy GPU Canvas 2D (`rAF`, visible desktop)** | **60.1 FPS** (`262.3 MiB`, 11p) | **60.2 FPS** (**`112.2 MiB`**, 7p) | **1.1 FPS** (`874.4 ms/f`, 129.9 MiB, 7p) | Hardware GPU matches 60 FPS at 2.34× less RAM; `--disable-gpu` drops 54.7× on heavy blur/gradient compositing |
| **Heavy GPU Canvas 2D (`bench-tradeoffs.mjs`, headless)** | **49.1 FPS** (`20.3 ms/f`) | **53.8 FPS** (`18.6 ms/f`) | **2.3 FPS** (`441.0 ms/f`, 23.4× slower) | Raw JSON: [`2026-12-21-tradeoffs.json`](results/2026-12-21-tradeoffs.json) |
| **WebGL 30-Frame Sync Shader (`gl.readPixels`)** | **6.8 ms** | **7.8 ms** | **178.9 ms** (22.9× slower) | Keep GPU enabled for 3D WebGL / WebGPU workloads |
| **JS Prime Sieve (`n = 150,000`) & JSON (2,500 objs)** | **1.7 ms / 1.0 ms** | **1.7 ms / 1.0 ms** | **1.7 ms / 0.7 ms** | V8 `--optimize-for-size` preserves compute throughput on short loops |
| **Back Navigation (`history.back`)** | **11.2 ms** (BFCache on) | **15.6 ms** (BFCache off) | **14.4 ms** (BFCache off) | Disabling BFCache frees retained background DOM trees at ~4 ms re-fetch cost |

*\*Server/container profile (`--disable-gpu`, `--js-flags=--optimize-for-size`, BFCache/Prerender2/SpareRenderer disabled). On 3D WebGL scenes like HexGL, SwiftShader stores 3D textures in CPU system RAM instead of GPU VRAM; on headless DOM/API/form containers without a GPU, `--disable-gpu` eliminates the ~100–200 MB GPU process.*

### Tuning Knobs

| Goal | Configuration |
| --- | --- |
| **Lower RAM for headless agent pools** | `feather --headless --memory-budget-mb 600 --discard-after-secs 120 --renderer-limit 4` |
| **Balanced (default)** | `feather --memory-budget-mb 1200 --discard-after-secs 600 --renderer-limit 6` (Windows: `suspend_after_secs: 30`) |
| **Maximum GPU & tab-switch responsiveness** | Default GPU-enabled mode with `--memory-budget-mb 0 --discard-after-secs 0 --renderer-limit 16` (Windows `config.json`: `"suspend_after_secs": 0`) |

---

## 4. Headless CDP Multi-Tab Scaling & Automated Verification (`benchmark-suite.mjs`)

Raw JSON: [`2026-12-21-v15-benchmark.json`](results/2026-12-21-v15-benchmark.json).

[![60s Fleet Density & Multi-Tab Scaling (click for 1080p MP4)](benchmarks/benchmark-fleet-scaling-preview.gif)](benchmarks/benchmark-fleet-scaling-60s.mp4)

![Feather Browser v1.5.0 Fleet Density & Horizontal Tab Scaling](benchmarks/v15-fleet-scaling.png)

| Concurrent Headless Tabs | Feather `v1.5.0` Private WS (RSS / Procs) | Google Chrome 159 Private WS (RSS / Procs) | Delta |
| --- | ---: | ---: | ---: |
| **1 Tab** | **66.09 MB** (308.1 MB RSS · 7p) | 136.13 MB (539.0 MB RSS · 11p) | 2.06× lower Private WS |
| **5 Tabs** | **135.71 MB** (560.1 MB RSS · 11p) | 184.64 MB (767.1 MB RSS · 15p) | 1.36× lower Private WS |
| **10 Tabs** | **179.66 MB** (646.7 MB RSS · **12p capped**) | 248.93 MB (1,048.0 MB RSS · 20p) | 1.39× lower WS · 1.7× fewer procs |
| **25 Tabs** | **286.63 MB** (758.0 MB RSS · **12p capped**) | 428.33 MB (1,881.1 MB RSS · 35p) | 1.49× lower WS · 2.48× lower RSS · 2.9× fewer procs |

![Feather Browser v1.5.0 Agent Operations & Cold-Start Latency](benchmarks/v15-agent-latency.png)

| Headless CDP Operation (3-Run Median) | Feather `v1.5.0` | Google Chrome 159 |
| --- | ---: | ---: |
| **Warm Navigation (`Page.navigate`)** | **12.8 ms** | 15.6 ms |
| **DOM Outline Extraction** | **0.6 ms** | 0.8 ms |
| **Cold Start to CDP Ready / First Page** | **222.7 ms / 338.7 ms** | 228.1 ms / 336.5 ms |
| **Full 7-Step Warm Agent Workflow** | **130.8 ms** | 122.8 ms |
| **Live `Fetch.*` API Request Mock** | **4.1 ms** | 3.8 ms |
| **Viewport PNG Screenshot / PDF 1.4 Export** | **70.7 ms / 44.0 ms** | 68.0 ms / 33.1 ms |

![Feather Browser v1.5.0 Capability & Archetype Parity Scorecard](benchmarks/v15-capability-scorecard.png)

| Verification Suite | Feather `v1.5.0` Result | Notes |
| --- | ---: | --- |
| **Web Platform Matrix** | **12 / 12 (100%)** | HTML5/DOM, Shadow DOM, CSS Flex/Grid, Canvas 2D, SVG, Forms, same-origin `<iframe>`, Web Storage, HTTP/DOM Cookies, `fetch()`+CORS, RFC 6455 WebSockets, ES2023+ JS |
| **Chromium CDP `v1.5` Matrix** | **16 / 16 (100%)** | `Page`, `Runtime`, `DOM`, `Network`, `Fetch`, `Emulation`, `Input`, `printToPDF`, dialogs |
| **5 Deterministic Web Archetypes** | **100.0% text parity · 5/5 PNGs** | `37.5 ms` avg load vs. Chrome `37.8 ms` |
| **MCP Automated Smoke Suites (`mcp/`)** | **75 / 75 (100%)** | `49/49` native (46 tools) + `17/17` Playwright compat (57 tools) + `9/9` DevTools compat (32 tools) |
| **Playwright Page Test Suite (136 specs)** | **2,544 pass (98.2%)** | Run on a 2026-11-24 Windows build, not yet repeated on `v1.5.0`; Chrome passed all 2,620 it ran. Full triage in [`2026-11-24-playwright-full-triage.md`](results/2026-11-24-playwright-full-triage.md); plus `18 / 18` [`tools/cdp-probe.mjs`](../tools/cdp-probe.mjs) |
