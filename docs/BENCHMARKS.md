# Feather Browser `v1.5.0` — Benchmarks, 30 FPS Desktop Recordings & Tradeoffs

Feather Browser `v1.5.0` is a lightweight Rust host built primarily for **Linux** servers, containers, and agent workloads (with native macOS and Windows builds), wrapping system Chromium (Linux/macOS) or OS WebView2 (Windows) with explicit memory controls, a 4,570-domain blocker, and an MCP server. Every measurement and 30 FPS recording below is reproducible locally via scripts in [`tools/`](../tools/).

*Cross-platform benchmark scripts (`tools/benchmark-suite.mjs`, `tools/bench-tradeoffs.mjs`) run natively on Linux, macOS, and Windows. The reference 30 FPS desktop captures and telemetry below were collected on a dedicated GPU workstation (Intel Core i5-12600KF, 32 GB RAM, NVIDIA RTX 3070 Ti, Windows 11 x64 `10.0.26300`) comparing Feather Browser `v1.5.0` vs. Google Chrome `159.0.8154.108`.*

```bash
# Reproducible local runners on Linux, macOS, or Windows (Node.js 22+ and Python 3)
node tools/benchmark-suite.mjs --tabs 1,5,10,25 --runs 3 --out docs/results/2026-12-22-v15-benchmark.json
node tools/bench-tradeoffs.mjs --auto --out docs/results/2026-12-21-tradeoffs.json
python3 tools/generate-v15-charts.py --input docs/results/2026-12-22-v15-benchmark.json --out-dir docs/benchmarks
```

---

## Linux: 10 Live Websites (Headless)

| 10 live sites, all tabs open (Linux, headless) | Private memory, median (range) | PSS | Processes | vs. Chrome |
| --- | ---: | ---: | ---: | ---: |
| Chrome, default flags | 897 MiB (886–918) | 1,179 MiB | 29 | — |
| Chrome with Feather's flags | 826 MiB (793–837) | 1,112 MiB | 25 | −8% |
| Feather, blocker off | 831 MiB (817–833) | 1,111 MiB | 26 | −7% |
| **Feather, default** | **774 MiB** (751–786) | 1,055 MiB | 25 | −14% |

- **Setup:** 5 runs per setup, one browser at a time, fresh profiles, the same 1280x840 page size, Chrome for Testing `159.0.8154.112`, 12th Gen Intel(R) Core(TM) i5-12600KF, Ubuntu under WSL2. Feather's automatic tab closing was off, so every setup kept all 10 tabs open. Memory is summed over the whole process tree from `/proc/<pid>/smaps_rollup`, 12 s after opening the tabs.
- **Chrome with Feather's flags** is the same Chrome binary started with the exact flags Feather passes. It shows how much of the difference is flags alone.
- **Limits:** one machine, under WSL2, logged-out pages, no scrolling. Live pages change between runs.
- **Raw data:** [`2026-12-22-linux-10site.json`](results/2026-12-22-linux-10site.json)

```bash
node tools/bench-linux-live.mjs --feather target/release/feather --chrome /usr/bin/google-chrome --runs 5
```

---

## 1. Memory by Setting on 10 Live Websites (Windows)

[![The same browsing session in Chrome and three Feather settings, side by side](benchmarks/settings-demo-preview.gif)](benchmarks/settings-demo.mp4)

*One session, four settings, recorded on Windows: open 10 live websites, read one, then switch back to four others. Opening and reading are sped up; switching back plays in real time ([1080p MP4](benchmarks/settings-demo.mp4)).*

| 10 live sites, reading one of them (Windows) | In RAM | Reserved | Back to a tab: median / slowest | Tabs you are not looking at |
| --- | ---: | ---: | ---: | --- |
| Chrome 159 | 1,497 MiB | 2,181 MiB | 0.12 s / 0.15 s | Stay loaded |
| Feather, keep every tab | 723 MiB (−52%) | 1,306 MiB (−40%) | 0.12 s / 0.28 s | Keep running |
| **Feather, default** | **302 MiB (−80%)** | 1,210 MiB (−45%) | 0.13 s / 0.31 s | Freeze after 30 s. Text you typed, scroll position and page state are all kept |
| Feather, maximum saving | 221 MiB (−85%) | 442 MiB (−80%) | 0.77 s / 2.50 s | Freeze after 10 s, unload after 30 s. The page reloads where you left it, but text you typed is lost |

- **In RAM** is what the whole browser holds in RAM (private working set). **Reserved** is everything it has claimed from Windows (private commit), including memory moved out of RAM. Freezing a tab mostly lowers the first, unloading lowers both.
- Chrome ran without extensions, sync or background networking, and none of its tabs were unloaded during the session. Feather's rows include its ad blocker and its limit on renderer processes. Even when it keeps every tab, hidden tabs run in WebView2's low-memory mode.
- The default setting also unloads tabs after 10 minutes, or when Feather passes 1,200 MiB. This session is too short to show that.
- Freezing pauses while an agent is connected to the browser, so its tabs always answer. Expect the "keep every tab" row then.
- Median of 3 rounds, visible windows, fresh profiles, Chrome `159.0.8154.108`, WebView2 `159.0.4402.72`. Raw data: [`2026-12-22-windows-settings.json`](results/2026-12-22-windows-settings.json).
- **How it was measured:** `tools/record-settings-demo.py` opens the 10 sites, reads BBC News for 38 s, then switches back to Wikipedia, GitHub, YouTube and Hacker News. Memory is the median of the last 8 s of reading, over the whole process tree. A tab counts as back once the picture stays within 5% of how it looks when settled, so late banners count against it. A pass is repeated if anything covers the window. The order of the settings changes each round.
- **Limits:** one machine, logged-out pages, a one-minute session. Live pages change between runs.

```bash
python tools/record-settings-demo.py --rounds 3
python tools/render-settings-demo.py
```

To choose a setting on Windows, close Feather, change these values in `%LOCALAPPDATA%\Feather\config.json`, and start it again:

```json
{ "suspend_after_secs": 30, "discard_after_secs": 600, "memory_budget_mb": 1200 }
```

These are the defaults. `0` turns a step off, so three zeros keep every tab running. Maximum saving is `10`, `30`, `1200`.

---

## 2. An MCP Session on Live Websites (Linux)

[![A real MCP session on Hacker News, Wikipedia and GitHub](benchmarks/agent-session-preview.gif)](benchmarks/agent-session.mp4)

*The MCP server driving headless Feather on Linux ([1080p MP4](benchmarks/agent-session.mp4)). The panel on the right is the session's own log: every call that was sent, how long it took, and the first lines of the reply. It plays in real time, with a 1.3 s pause after each call so you can follow. A fixed script picks the calls, not a language model. Record your own with `node tools/record-agent-demo.mjs` and `python tools/render-agent-demo.py`.*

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

Raw JSON: [`2026-12-22-v15-benchmark.json`](results/2026-12-22-v15-benchmark.json).

[![60s Fleet Density & Multi-Tab Scaling (click for 1080p MP4)](benchmarks/benchmark-fleet-scaling-preview.gif)](benchmarks/benchmark-fleet-scaling-60s.mp4)

![Feather Browser v1.5.0 Fleet Density & Horizontal Tab Scaling](benchmarks/v15-fleet-scaling.png)

| Concurrent Headless Tabs | Feather `v1.5.0` Private WS (RSS / Procs) | Google Chrome 159 Private WS (RSS / Procs) | Delta |
| --- | ---: | ---: | ---: |
| **1 Tab** | **63.6 MB** (306.7 MB RSS · 7p) | 136.4 MB (539.9 MB RSS · 11p) | 2.15× lower Private WS |
| **5 Tabs** | **133.5 MB** (559.4 MB RSS · 11p) | 188.3 MB (771.5 MB RSS · 15p) | 1.41× lower Private WS |
| **10 Tabs** | **177.1 MB** (645.1 MB RSS · **12p capped**) | 257.1 MB (1,058.2 MB RSS · 20p) | 1.45× lower Private WS |
| **25 Tabs** | **285.6 MB** (758.1 MB RSS · **12p capped**) | 440.5 MB (1,895.9 MB RSS · 35p) | 1.54× lower Private WS |

**Private commit for the same runs (MB):** Feather `154.9` → `338.4` → `480.0` → `977.4` vs. Chrome `287.7` → `395.2` → `519.5` → `829.4`. At 25 tabs Feather commits **more** than Chrome.

![Feather Browser v1.5.0 Agent Operations & Cold-Start Latency](benchmarks/v15-agent-latency.png)

| Headless CDP Operation (3-Run Median) | Feather `v1.5.0` | Google Chrome 159 |
| --- | ---: | ---: |
| **Warm Navigation (`Page.navigate`)** | **15.8 ms** | 17.5 ms |
| **DOM Outline Extraction** | **0.6 ms** | 1 ms |
| **Cold Start to CDP Ready / First Page** | **260.3 ms / 362.8 ms** | 255.3 ms / 379.6 ms |
| **Full 7-Step Warm Agent Workflow** | **144.5 ms** | 139.2 ms |
| **Live `Fetch.*` API Request Mock** | **5.2 ms** | 3.7 ms |
| **Viewport PNG Screenshot / PDF 1.4 Export** | **66.3 ms / 54 ms** | 68.6 ms / 38 ms |

![Feather Browser v1.5.0 Capability & Archetype Parity Scorecard](benchmarks/v15-capability-scorecard.png)

| Verification Suite | Feather `v1.5.0` Result | Notes |
| --- | ---: | --- |
| **Web Platform Matrix** | **12 / 12 (100%)** | HTML5/DOM, Shadow DOM, CSS Flex/Grid, Canvas 2D, SVG, Forms, same-origin `<iframe>`, Web Storage, HTTP/DOM Cookies, `fetch()`+CORS, RFC 6455 WebSockets, ES2023+ JS |
| **Chromium CDP `v1.5` Matrix** | **16 / 16 (100%)** | `Page`, `Runtime`, `DOM`, `Network`, `Fetch`, `Emulation`, `Input`, `printToPDF`, dialogs |
| **5 Deterministic Web Archetypes** | **100.0% text parity · 5/5 PNGs** | `33.4 ms` avg load vs. Chrome `44.8 ms` |
| **MCP Automated Smoke Suites (`mcp/`)** | **75 / 75 (100%)** | `49/49` native (46 tools) + `17/17` Playwright compat (57 tools) + `9/9` DevTools compat (32 tools) |
| **Playwright page tests, Linux** | **2,640 of 2,654 that ran (99.5%)** | `v1.5.0` source build, headless, 2026-12-29, Playwright `1bfb790`, in a container with `--no-sandbox`. Chrome was not run on the same machine for comparison. [Results and failures](results/2026-12-29-playwright-linux.txt) |
| **Playwright page tests, Windows** | **2,547 of 2,590 that ran (98.3%)** | `v1.5.2` release build, visible windows, four at a time, 2027-01-01, Playwright `0caa804`, WebView2 `159.0.4402.78`. Of the 43 failures, 35 wait for a popup, which WebView2 does not report to DevTools clients, 3 are screenshots that differ because of the test screen's color profile, 3 are uploads over 50 MB that Playwright refuses over DevTools, and 2 are single cases. [Results and failures](results/2027-01-01-playwright-windows-v1.5.2.txt). `v1.5.1` passed 2,539 the same day ([results](results/2027-01-01-playwright-windows.txt)); the 8 tests gained are 7 keyboard tests and 1 click test ([why](#lost-key-presses-on-windows-fixed-in-v152)). Chrome passed all 2,620 it ran on [2026-11-24](results/2026-11-24-playwright-full-triage.md); plus `19 / 19` [`tools/cdp-probe.mjs`](../tools/cdp-probe.mjs) |

### Lost Key Presses on Windows (Fixed in `v1.5.2`)

Up to `v1.5.1`, keys and clicks sent over DevTools right after a page loaded could vanish. Chromium holds back a new page's first frame until something is painted, for up to 500 ms, and drops key presses and clicks during that time while telling DevTools they were delivered. This is Chromium's own behavior: a bare WebView2 host without Feather's flags or window code loses the same keys, and so does visible Chrome. `v1.5.2` starts WebView2 with `--allow-pre-commit-input` whenever the DevTools port is open, as Playwright, Puppeteer and ChromeDriver do for Chromium they start themselves.

| Page loads that lost keys | Without the switch | With the switch |
| --- | ---: | ---: |
| Small page, tab resized first, headless, many cold starts at once | 33 of 1,080 (`v1.5.1`) | 0 of 1,016 (same build plus the fix, run alongside) |
| The same, four browsers at once | not run | **0 of 1,080 (`v1.5.2`)** |
| The same, visible window | 1 of 135 | 0 of 135 |
| Page that paints nothing in view, held for the full 500 ms: Feather | 10 of 10 | 0 of 10 |
| The same page: bare WebView2 host | 10 of 10 | 0 of 10 |
| The same page: Chrome 159, visible | 10 of 10 | 0 of 10 |
| The same page: Chrome 159, headless | 0 of 10 | 0 of 10 |

Headless Chrome loses nothing because it turns the hold off for itself (`--disable-features=PaintHolding`). The first row overstates how often this happens in ordinary use: 72 fresh browsers were started up to twelve at a time, and a slow first paint is what exposes the problem. That run also used up the test PC's memory for a moment; on the fixed side one tab crashed, one launch timed out and three wrote no result, so only the 1,016 loads that finished are counted. None of the 72 `v1.5.2` launches did. WebView2 `159.0.4402.78`, 2027-01-01. [Every launch, with Chromium's own "Input Suppressed" trace events](results/2027-01-01-windows-early-input.json).

### Lost Key Presses on Linux and macOS (Fixed in `v1.5.3`)

Feather with a visible window lost input on Linux and macOS for the same reason as on Windows. `v1.5.3` starts Chromium with `--allow-pre-commit-input` there too. Headless mode, which the MCP server uses, lost none.

| Page loads that lost keys or clicks | Linux | Linux, with the switch | macOS | macOS, with the switch |
| --- | ---: | ---: | ---: | ---: |
| Page that paints nothing in view, held for the full 500 ms: Feather `v1.5.2`, visible | 50 of 50 | 0 of 50 | 50 of 50 | 0 of 50 |
| The same page: Chrome 159, visible | 50 of 50 | 0 of 50 | 50 of 50 | 0 of 50 |
| The same page: Feather `v1.5.2`, headless | 0 of 50 | 0 of 50 | 0 of 50 | 0 of 50 |
| The same page: Chrome 159, headless | 0 of 50 | 0 of 50 | 0 of 50 | 0 of 50 |
| Small page, tab resized first: Feather `v1.5.2`, visible | 1 of 50 | 0 of 50 | 10 of 50 | 0 of 50 |
| The same: Chrome 159, visible | 0 of 50 | 0 of 50 | 17 of 50 | 0 of 50 |
| The same: Feather `v1.5.2` and Chrome 159, headless | 0 of 100 | 0 of 100 | 0 of 100 | 0 of 100 |

On the held page Chromium logged an "Input Suppressed" event for every one of the 500 inputs sent in each visible run without the switch, and none in the other runs of that page. [`tools/cdp-probe.mjs`](../tools/cdp-probe.mjs) passed 15 of its 16 checks with a visible window before the change and 16 after; headless passed 16 both times. The small-page rows are not a rate to expect in ordinary use: input went out the moment the page had loaded, on shared GitHub Actions machines, and how often it is lost depends on how slowly the first frame is drawn. Chrome `159.0.8154.112` on Linux (Xvfb, `--no-sandbox`) and `159.0.8154.59` on macOS, 2027-01-01. The "with the switch" builds are `v1.5.2` source plus the change, made before the version number was raised. [Every page load](results/2027-01-01-unix-early-input.json).
