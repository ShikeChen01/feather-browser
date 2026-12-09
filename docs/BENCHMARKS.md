# Feather Browser — Benchmarks & Demo Video

Are you tired of Chrome eating your RAM? Here is the exact data comparing **Feather Browser v1.0.1** against a clean, zero-extension **Google Chrome 158** across 10 real public websites on Windows 11.

---

## 1. Watch the Side-by-Side Demo

[![Feather Browser vs Google Chrome — 15-Second Demo (click for 1080p MP4)](benchmarks/feather-vs-chrome-preview.gif)](https://github.com/ShikeChen01/feather-browser/releases/latest/download/feather-vs-chrome-15s-demo.mp4)

- **15-second highlight video (1080p, 1.0 MB):** [Direct Download](https://github.com/ShikeChen01/feather-browser/releases/latest/download/feather-vs-chrome-15s-demo.mp4) · [`feather-vs-chrome-15s-demo.mp4`](benchmarks/feather-vs-chrome-15s-demo.mp4)
- **Full 78-second uncut recording (1080p, 5.0 MB):** [Direct Download](https://github.com/ShikeChen01/feather-browser/releases/latest/download/feather-vs-chrome-demo.mp4) · [`feather-vs-chrome-demo.mp4`](benchmarks/feather-vs-chrome-demo.mp4)

### Still Frames from the Recording

**10 Tabs Open — Python.org (`166 MB` Feather vs `1,403 MB` Chrome — identical page, 8.4x less RAM):**
![Feather vs Chrome on Python.org](benchmarks/side-by-side-python.png)

**10 Tabs Open — YouTube (`94 MB` Feather with 2 ads blocked vs `1,407 MB` Chrome — 14.9x less RAM):**
![Feather vs Chrome on YouTube](benchmarks/side-by-side-youtube.png)

**End Scoreboard:**
![Benchmark Summary Card](benchmarks/side-by-side-summary.png)

---

## 2. How We Tested (Fair & Uncontested)

- **Same 10 real websites opened in order:** DuckDuckGo, Wikipedia, GitHub, LinkedIn, Python.org, Rust-lang, Hacker News, MDN Web Docs, BBC News, and YouTube.
- **Clean Chrome baseline:** Fresh temporary Chrome profile with **zero extensions**, zero sync, and zero background networking.
- **Isolated passes:** Each browser ran alone (never fighting each other for memory), and we summed real Windows **Private Working Set** (what Task Manager shows as *Memory*) and **Private Commit** across every process in each browser's tree every 250 ms.
- **Honest 10-tab active number:** Reported as the median across all 125 samples while actively switching through 5 sites with all 10 tabs open (never cherry-picking a single dip).

---

## 3. Results (Feather v1.0.1 vs Chrome 158)

Raw files: [`2026-12-09-v101-feather-vs-chrome.json`](results/2026-12-09-v101-feather-vs-chrome.json) · [`2026-12-09-v101-feather-vs-chrome.csv`](results/2026-12-09-v101-feather-vs-chrome.csv)

| Milestone | Feather v1.0.1 (RAM / Commit / Procs) | Chrome 158 (RAM / Commit / Procs) | Feather Advantage |
| --- | ---: | ---: | ---: |
| **Start Page (empty)** | **2.7 MB** / 3.5 MB (0 WebView2) | ~140 MB / ~270 MB (11p) | **~50x less RAM** |
| **1 Tab** (DuckDuckGo) | **78.5 MB** / 186.9 MB (8p) | 166.6 MB / 355.9 MB (12p) | **2.1x less (-53%)** |
| **5 Tabs Open** | **224.5 MB** / 830.5 MB (14p) | 723.4 MB / 1,133.7 MB (19p) | **3.2x less (-69%)** |
| **10 Tabs Open (active median)** | **197.5 MB** / 1,252.4 MB (18p) | 1,407.2 MB / 2,144.6 MB (45p) | **7.1x less (-86%)** |
| **10 Tabs Idle (+35 s freeze)** | **107.4 MB** / 1,038.3 MB (19p) | 1,283.3 MB / 1,979.9 MB (48p) | **11.9x less (-92%)** |
| **1-Click Background Unload** | **63.1 MB** / 434.1 MB (10p) | 1,284.1 MB / 1,980.8 MB (48p) | **20.3x less (-95%)** |
| **Close 9 → 1 Tab** | **49.9 MB** / 311.9 MB (9p) | 291.3 MB / 638.9 MB (12p) | **5.8x less (-83%)** |

*Quick note:* Freezing (`zz`) stops scripts and trims physical RAM immediately while keeping tabs instant to wake. Clicking the RAM pill to **unload (`off`)** closes the background renderers completely, dropping virtual Private Commit from ~1,038 MB down to **434 MB** (vs Chrome's 1,981 MB) while saving your scroll spot.

![Live RAM and Commit Timeline](benchmarks/ram-timeline.png)

![Multi-Website RAM Comparison](benchmarks/ram-comparison-bars.png)

![Private Commit and Process Count](benchmarks/process-footprint.png)

---

## 4. Before vs After Our WebView2 Host Rewrite (v0.2.0 → v1.0.1)

Rewriting the host around a native Win32 toolbar, memory-tuned Chromium flags, a 4,805-host C++ blocker, and `EmptyWorkingSet` trimming cut active 10-tab RAM by **74%** and frozen/unloaded RAM by **78–82%** compared to our earlier WebView2 build:

![Before and After Host Rewrite](benchmarks/v101-vs-v020-improvement.png)

---

## 5. Run It Yourself

```powershell
.\tools\pack-release.ps1 -Build      # Build dist\Feather\
python tools\record-2way-demo.py     # Record isolated 2-way run + 78s MP4 + JSON/CSV
python tools\build-15s-demo.py       # Cut the 15-second 1080p MP4 & README GIF
python tools\generate-2way-charts.py # Regenerate all 4 charts
```
