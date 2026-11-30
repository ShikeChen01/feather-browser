# Memory baseline, 2026-11-29: the engine against WebView2 and Chrome

One static page, loaded, laid out and painted once at 1280x800 and then left
idle, in three programs: the engine's viewer (`feather-viewer --window`), a
minimal WebView2 host, and Chrome with one tab. Then the engine's own memory
broken down by component, and a ranked list of what to cut first.

Measured only; nothing in the engine was changed. Raw data next to this file:
[`memory-baseline-2026-11-29.csv`](memory-baseline-2026-11-29.csv) (every run of
every program) and [`memory-breakdown-2026-11-29.json`](memory-breakdown-2026-11-29.json)
(medians of the per-component figures).

## Headline

| Median of 12 pages | Engine | WebView2 (no JS) | Chrome (no JS) | Chrome (JS on) |
| --- | ---: | ---: | ---: | ---: |
| Private bytes (commit) | **18.0 MB** | 197.0 MB | 331.3 MB | 333.3 MB |
| Private working set | **14.1 MB** | 82.4 MB | 155.0 MB | 161.0 MB |
| Peak working set | **35.2 MB** | 349.4 MB | 589.1 MB | 607.6 MB |
| Processes | 1 | 7 | 11 | 11 |

Steady state, the engine holds 6 to 17 times less commit than WebView2 and 10
to 37 times less than Chrome (per page: 8.0 to 37.5 MB against 136 to 261 MB
and 292 to 400 MB). Most of what it holds is not the page: a 3.9 MB paint
surface, 1 to 12 MB of DirectWrite font state and 1 to 4 MB of heap overhead.

The exception is a transient one, and it is severe: painting a page with
`opacity` costs a full-window 4 MB Direct2D layer per opacity group in the
whole page, all alive at once until the paint is flushed. The WHATWG parsing
spec page peaks at **609 MB private / 620 MB working set** in the engine,
more than WebView2 (238 / 387 MB) and Chrome's whole 11-process tree (455 /
697 MB), and then falls back to 37.5 MB. A synthetic page with 3,000 opacity
groups reached 11 GB of commit in the offscreen path. This is cut number 1.

## Method

**Machine.** Windows 11 Pro 10.0.26300, Intel Core i5-12600KF (10 cores, 16
threads), 32 GB RAM (about 6 GB of free commit during the runs), NVIDIA
GeForce RTX 3070 Ti, 96 DPI (scale 1). Chrome 158.0.8127.37, WebView2 Runtime
158.0.4370.45, rustc 1.92.0. Engine: working tree at `3bbec64` plus the
uncommitted changes of 2026-11-29 (other workers were editing `crates/js`,
`cdp`, `security`, `reftest`, `layout`); the viewer binary was copied to
`target/membase/` before the runs so it stayed the same throughout.

**Counters.** `GetProcessMemoryInfo` (`PROCESS_MEMORY_COUNTERS_EX2`) on every
process a program started, summed: `PrivateUsage` (private bytes, the commit
charge of the process alone), `PrivateWorkingSetSize` (the part of that in
RAM, Task Manager's "Memory"), `WorkingSetSize`, `PeakWorkingSetSize` and
`PeakPagefileUsage` (peak private). For a multi-process browser the "peak" is
the sum of each process's own peak, an upper bound.

**Runs.** For each page and program: start it with only that page, wait 10
s (load, paint, idle), read the counters, stop it. Three runs each, medians
reported. The spread of the three runs (largest minus smallest, private
bytes) is at most 3.2 % for the engine, 3.6 % for Chrome without JavaScript,
2.3 % for WebView2 without it, and 8 % (Chrome) and 16 % (WebView2, one
outlier run on wikipedia-article) with JavaScript on. One program at a time; nothing else of ours running.
Windows were placed on a private virtual display at (2600, 40), so they were
real, visible, composited windows nobody was looking at.

- **Engine**: `feather-viewer --window --size 1280x800 <file>`, one process.
  The window is a Win32 window that presents a CPU (WIC) Direct2D surface with
  GDI.
- **WebView2**: [`tools/webview2-host`](../../tools/webview2-host/src/main.rs), a
  200-line Rust host (webview2-com 0.39, the same as the Feather shell): one
  window with a 1280x800 client area, one WebView2 filling it,
  `ICoreWebView2Settings::IsScriptEnabled` off for "no JS"; counted: the host
  process and every `msedgewebview2.exe` of its new, temporary user data folder.
  (The Feather shell itself would add its toolbar WebView and its renderer.)
- **Chrome**: one normal window (1280 x 887 outer, so the page gets about
  1280x800) with one tab, a new temporary `--user-data-dir`, no extensions,
  background networking, sync and component updates off; JavaScript off
  through the profile's `default_content_setting_values.javascript = 2`;
  counted: every `chrome.exe` whose command line names that folder (browser,
  GPU, network, storage, crashpad and 6 renderers: the page's and Chrome's own
  spare and internal ones).
- WebView2 and Chrome got `--host-resolver-rules="MAP * ~NOTFOUND"` and
  `--force-device-scale-factor=1`: every page is a local file, and nothing a
  page script or the browser itself asks for can reach the network. Each
  temporary folder was deleted after its run; `tasklist` showed no process of
  ours left over.

What the counters do not see, which flatters Chromium a little: memory on the
discrete GPU (both Chromium hosts composite and rasterise on the GPU; the
engine draws on the CPU, so all of its pixels are in its private bytes), and
pagefile-backed shared sections that Chromium processes map but did not
privately commit.

**Breakdown.** A counting allocator and a release-by-release accounting in
`crates/viewer/examples/memory_breakdown.rs`, built only with the new
`mem-breakdown` feature (normal builds, the viewer binary and its tests are
unchanged). It loads, styles, lays out and paints the page as `feather-viewer
--png` does (offscreen, no window), reads the picture back once (which makes
Direct2D carry out the batched drawing, as presenting does), and then lets go
of the parts one at a time: what each release frees, in exact Rust heap bytes
(the allocator) and in native heap bytes (`HeapSummary` on the process heap,
which C++ `new`, DirectWrite, Direct2D and WIC allocate from), is that part's
cost. It also reports what the crates say about themselves
(`Document::heap_bytes`, `Styles::memory`, `layout::Page::memory`), the
transient peaks, the process heap's committed against allocated bytes, and
committed private blocks outside every heap (`VirtualQuery`).

### Reproduce

From `engine/`:

```
node tools/memory-pages.mjs                     # the page set (once; --force to download again)
bash target/cargo-locked.sh build --release -p feather-viewer --target-dir target/viewer -j 2
bash target/cargo-locked.sh build --release -p feather-viewer --features mem-breakdown --example memory_breakdown --target-dir target/viewer -j 2
bash target/cargo-locked.sh build --release --manifest-path tools/webview2-host/Cargo.toml --target-dir target/webview2-host -j 2
mkdir -p target/membase && cp target/viewer/release/feather-viewer.exe target/viewer/release/examples/memory_breakdown.exe target/membase/

# the three programs (about 45 minutes; windows open at -WindowAt, put them on a display nobody watches)
powershell -NoProfile -ExecutionPolicy Bypass -File tools/memory-baseline.ps1 -Runs 3 -SettleMs 10000 -Csv docs/results/memory-baseline-2026-11-29.csv
node tools/memory-tables.mjs docs/results/memory-baseline-2026-11-29.csv

# the engine by component (about 3 minutes)
node tools/memory-breakdown.mjs --runs 3 --json docs/results/memory-breakdown-2026-11-29.json

# one page, by hand; FEATHER_MEM_REGIONS=1 lists the largest private blocks,
# FEATHER_MEM_REPEAT=n draws the page n more times and shows what stays
target/membase/memory_breakdown.exe conformance-local/memory-pages/whatwg-parsing/index.html
```

## Page set

Saved by [`tools/memory-pages.mjs`](../../tools/memory-pages.mjs) on
2026-11-29 into `conformance-local/memory-pages/<name>/` (14 MB with
subresources; `manifest.json` and each `page.json` list every file). Live
pages change, so a later `--force` run measures different bytes; the copies
used here stay on disk. All three programs read the same files through
`file:` addresses. The script keeps scripts (for the JS-on runs) and
rewrites stylesheets, pictures, fonts and scripts to local copies; it drops
`srcset` and `<picture>` sources (everyone loads the same 1x `src`),
`<iframe>`s (the engine has no frames), preload/prefetch/icon links, `<base>`
and CSP `<meta>`.

| Page | Stands for | Source | HTML | Subresources | Without JavaScript it loses |
| --- | --- | --- | ---: | ---: | --- |
| blank | process floor | `<!DOCTYPE html><title>blank</title>` | 36 B | 0 | nothing |
| wikipedia-article | article with pictures | en.wikipedia.org/wiki/Web_browser | 408 KB | 143 files, 537 KB | collapsible sections and pinned contents menu, page previews, appearance menu (built to work without JS) |
| wikipedia-table | table-heavy page | en.wikipedia.org/wiki/List_of_countries_and_dependencies_by_population | 1,287 KB | 372 files, 846 KB | table sorting; otherwise the same as above |
| mdn-css-display | documentation | developer.mozilla.org/en-US/docs/Web/CSS/display | 364 KB | 87 files, 1,038 KB | theme switcher, search, "Try it" examples (iframes, dropped for all) |
| novel-single-page | long plain text | standardebooks.org Pride and Prejudice, single page | 842 KB | 2 files, 15 KB | nothing |
| whatwg-parsing | very long spec text | html.spec.whatwg.org/multipage/parsing.html | 853 KB | 23 files, 95 KB | reference ("dfn") panels and MDN annotation toggles |
| bbc-news | image-heavy news front | www.bbc.com/news | 348 KB | 92 files, 4.4 MB (3 MB of it scripts) | carousels and late-loading media; ad slots stay empty (also with JS: network blocked) |
| bootstrap-home | CSS-heavy landing page | getbootstrap.com | 46 KB | 19 files, 813 KB | colour-mode toggle, copy buttons |
| hacker-news | small table layout | news.ycombinator.com | 32 KB | 5 files, 13 KB | nothing visible |
| css2-section-index | CSS2 test, long index | `conformance/wpt-css2/css/CSS2/section-index.xht` (in place) | 73 KB | 0 | nothing |
| css2-table-borders | CSS2 test, tables | `.../tables/border-conflict-element-001d.xht` | 8 KB | 4 pictures | nothing |
| css2-background-position | CSS2 test, background pictures | `.../backgrounds/background-position-203.xht` | 9 KB | 2 pictures | nothing |

Two candidates were refused by their servers (Project Gutenberg answered 503,
The Guardian 403) and were replaced by Standard Ebooks and BBC News.

What the engine made of them (from the breakdown run):

| Page | Nodes | Text KB | CSS KB | Top-level rules | Unique styles | Boxes | Pictures (decoded) | Decoded pixels MB | Web fonts KB |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| blank | 8 | 0 | 0 | 0 | 4 | 3 | 0 (0) | 0.00 | 0 |
| wikipedia-article | 7,667 | 52 | 196 | 681 | 463 | 7,250 | 19 (18) | 0.30 | 0 |
| wikipedia-table | 18,600 | 107 | 215 | 710 | 503 | 17,332 | 247 (246) | 2.78 | 0 |
| mdn-css-display | 9,913 | 58 | 79 | 445 | 500 | 3,265 | 6 (8) | 0.10 | 660 |
| novel-single-page | 12,048 | 700 | 10 | 1 | 26 | 9,549 | 2 (2) | 2.47 | 0 |
| whatwg-parsing | 34,515 | 308 | 47 | 441 | 437 | 33,968 | 12 (2) | 0.74 | 11 |
| bbc-news | 2,019 | 174 | 62 | 637 | 227 | 1,614 | 22 (41) | 10.43 | 1,853 |
| bootstrap-home | 505 | 6 | 461 | 118 | 269 | 252 | 0 (12) | 0.02 | 116 |
| hacker-news | 1,212 | 4 | 7 | 64 | 47 | 1,240 | 3 (2) | 0.00 | 0 |
| css2-section-index | 3,144 | 16 | 3 | 38 | 24 | 1,743 | 0 (0) | 0.00 | 0 |
| css2-table-borders | 226 | 2 | 1 | 20 | 22 | 149 | 4 (4) | 0.00 | 0 |
| css2-background-position | 227 | 4 | 4 | 61 | 24 | 155 | 2 (2) | 0.01 | 0 |

("Decoded" counts inline `<svg>` rasterisations too, so it can exceed the
pictures loaded.)

## Results: the three programs

Medians of 3 runs, MB. The ratio columns divide the no-JS WebView2 and Chrome
figures by the engine's.

#### Private bytes (commit)

| Page | Engine | WebView2 no JS | WebView2 | Chrome no JS | Chrome | WebView2 no JS / engine | Chrome no JS / engine |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| blank | 8.0 | 136.4 | 135.8 | 296.3 | 292.4 | 17.2x | 37.3x |
| wikipedia-article | 18.5 | 251.4 | 260.7 | 400.1 | 398.1 | 13.6x | 21.6x |
| wikipedia-table | 25.8 | 236.7 | 233.4 | 381.4 | 384.7 | 9.2x | 14.8x |
| mdn-css-display | 18.2 | 216.9 | 212.3 | 351.2 | 346.1 | 11.9x | 19.3x |
| novel-single-page | 21.9 | 202.3 | 202.7 | 340.8 | 338.7 | 9.2x | 15.5x |
| whatwg-parsing | 37.5 | 220.2 | 218.4 | 369.9 | 371.3 | 5.9x | 9.8x |
| bbc-news | 31.5 | 200.9 | 216.5 | 332.5 | 353.5 | 6.4x | 10.6x |
| bootstrap-home | 17.9 | 193.2 | 194.9 | 330.1 | 327.8 | 10.8x | 18.5x |
| hacker-news | 11.4 | 173.0 | 175.1 | 300.9 | 304.8 | 15.2x | 26.5x |
| css2-section-index | 11.9 | 174.3 | 173.2 | 304.2 | 306.3 | 14.6x | 25.5x |
| css2-table-borders | 9.4 | 153.2 | 152.3 | 298.8 | 300.7 | 16.3x | 31.8x |
| css2-background-position | 10.2 | 158.3 | 157.8 | 297.2 | 296.5 | 15.6x | 29.3x |
| **median of pages** | **18.0** | **197.0** | **198.8** | **331.3** | **333.3** | **12.8x** | **20.5x** |

#### Private working set

| Page | Engine | WebView2 no JS | WebView2 | Chrome no JS | Chrome | WebView2 no JS / engine | Chrome no JS / engine |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| blank | 6.8 | 61.3 | 61.4 | 142.8 | 141.3 | 8.9x | 20.9x |
| wikipedia-article | 15.3 | 98.2 | 91.6 | 172.8 | 167.0 | 6.4x | 11.3x |
| wikipedia-table | 21.3 | 119.5 | 112.0 | 197.3 | 193.6 | 5.6x | 9.3x |
| mdn-css-display | 14.8 | 95.8 | 91.1 | 177.9 | 174.4 | 6.5x | 12.0x |
| novel-single-page | 18.8 | 99.5 | 100.0 | 176.9 | 179.3 | 5.3x | 9.4x |
| whatwg-parsing | 28.4 | 123.9 | 122.2 | 209.8 | 209.6 | 4.4x | 7.4x |
| bbc-news | 28.9 | 85.0 | 97.0 | 157.2 | 177.0 | 2.9x | 5.4x |
| bootstrap-home | 13.3 | 79.7 | 81.4 | 152.8 | 154.9 | 6.0x | 11.5x |
| hacker-news | 8.7 | 71.0 | 71.9 | 145.2 | 145.4 | 8.1x | 16.6x |
| css2-section-index | 9.4 | 71.7 | 71.7 | 145.4 | 148.6 | 7.7x | 15.5x |
| css2-table-borders | 7.7 | 64.8 | 64.6 | 140.4 | 144.1 | 8.5x | 18.3x |
| css2-background-position | 8.1 | 65.6 | 65.8 | 139.6 | 138.7 | 8.1x | 17.3x |
| **median of pages** | **14.1** | **82.4** | **86.2** | **155.0** | **161.0** | **6.4x** | **11.7x** |

#### Peak working set (sum of each process's peak)

| Page | Engine | WebView2 no JS | WebView2 | Chrome no JS | Chrome | WebView2 no JS / engine | Chrome no JS / engine |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| blank | 24.6 | 299.8 | 300.2 | 553.4 | 554.4 | 12.2x | 22.5x |
| wikipedia-article | 61.0 | 370.3 | 367.4 | 622.0 | 618.5 | 6.1x | 10.2x |
| wikipedia-table | 67.2 | 388.7 | 382.5 | 644.8 | 645.9 | 5.8x | 9.6x |
| mdn-css-display | 35.8 | 415.1 | 406.2 | 662.3 | 661.5 | 11.6x | 18.5x |
| novel-single-page | 41.3 | 360.1 | 358.9 | 616.5 | 616.4 | 8.7x | 14.9x |
| whatwg-parsing | **619.8** | 387.4 | 384.9 | 696.8 | 696.4 | **0.6x** | **1.1x** |
| bbc-news | 55.0 | 346.3 | 362.3 | 584.2 | 614.5 | 6.3x | 10.6x |
| bootstrap-home | 34.6 | 352.5 | 358.1 | 594.0 | 600.7 | 10.2x | 17.2x |
| hacker-news | 28.4 | 335.1 | 338.8 | 573.2 | 577.2 | 11.8x | 20.2x |
| css2-section-index | 31.3 | 333.7 | 333.5 | 568.5 | 571.6 | 10.7x | 18.2x |
| css2-table-borders | 27.1 | 309.4 | 309.1 | 563.3 | 567.8 | 11.4x | 20.8x |
| css2-background-position | 27.1 | 317.6 | 318.1 | 556.7 | 557.2 | 11.7x | 20.6x |
| **median of pages** | **35.2** | **349.4** | **358.5** | **589.1** | **607.6** | **10.4x** | **17.7x** |

#### Peak private bytes (sum of each process's peak)

| Page | Engine | WebView2 no JS | WebView2 | Chrome no JS | Chrome |
| --- | ---: | ---: | ---: | ---: | ---: |
| blank | 8.0 | 140.4 | 139.8 | 302.9 | 300.0 |
| wikipedia-article | **42.4** | 258.2 | 269.5 | 416.0 | 435.4 |
| wikipedia-table | **49.6** | 249.1 | 239.8 | 413.9 | 411.9 |
| mdn-css-display | 18.5 | 290.7 | 284.3 | 424.0 | 421.7 |
| novel-single-page | 31.8 | 220.6 | 219.8 | 363.9 | 364.0 |
| whatwg-parsing | **609.0** | 237.9 | 236.3 | 454.6 | 455.6 |
| bbc-news | 31.6 | 208.7 | 222.4 | 338.2 | 361.9 |
| bootstrap-home | 18.4 | 222.1 | 222.1 | 359.0 | 357.1 |
| hacker-news | 11.4 | 192.6 | 195.1 | 311.0 | 313.6 |
| css2-section-index | 11.9 | 193.4 | 191.0 | 314.2 | 315.6 |
| css2-table-borders | 9.5 | 157.9 | 157.1 | 311.8 | 314.1 |
| css2-background-position | 10.2 | 168.4 | 169.1 | 306.7 | 304.3 |

Where the Chromium memory is, by process (first run, private MB):

- blank, WebView2: host 2.7, browser 30.7, GPU 63.2, network 11.4, storage 7.3, crashpad 2.6, renderer 19.3.
- wikipedia-article, WebView2: host 2.7, browser 30.7, GPU 148.9, network 11.3, storage 7.3, crashpad 2.6, renderer 47.0.
- blank, Chrome: browser 44.1, GPU 102.9, network 11.1, storage 7.6, crashpad 2.7, six renderers 14 to 32 (128.7 together).
- wikipedia-article, Chrome: browser 45.9, GPU 180.8, network 11.1, storage 7.6, crashpad 2.7, six renderers (the page's 45.5; 150 together).

Reading these:

- The engine's floor (blank page, window open) is 8.0 MB; WebView2's is
  136 MB and Chrome's 293 MB. Chromium's GPU process alone (63 to 181 MB) is
  bigger than the engine on every page.
- JavaScript on or off changes almost nothing for these pages (within run-to-run
  noise, except BBC, +16 MB in WebView2 and +21 MB in Chrome): the scripts are mostly UI and analytics, and their
  network requests are blocked.
- On a typical article the page's own renderer (41 to 47 MB) is 2.5 times
  the engine's whole process (18.5 MB).

## Results: the engine by component

From the breakdown example, medians of 3 runs, MB, offscreen (no window).
Each column is what letting go of that part freed, Rust and native heap
together, except: *process base* (private bytes before anything, the
executable and runtime), *net client* (what creating the WinHTTP client
added), *heap overhead* (process heap committed minus allocated), and *D2D
paint flush* (what carrying out the batched drawing added to private bytes:
Direct2D's layer bitmaps and rasteriser state). *Other* is what is left
(thread stacks, factories, the window-less D2D state; columns overlap by up
to 1 MB, so it can come out slightly negative).

| Page | Process base | Net client | Paint surface | DirectWrite font library | DOM | Stylesheets (parsed) | Computed styles | Layout record | Images (files + decoded) | Web font files | Heap overhead | D2D paint flush | Other | **Private bytes** | Rust peak while drawing |
| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |
| blank | 1.3 | 0.6 | 3.9 | 0.5 | 0.0 | 0.0 | 0.0 | 0.0 | 0.0 | 0.0 | 0.5 | 0.0 | 1.0 | **7.8** | 0.2 |
| wikipedia-article | 1.3 | 0.6 | 3.9 | 3.2 | 1.0 | 0.8 | 0.2 | 1.2 | 1.1 | 0.0 | 2.6 | 25.6 | 0.6 | **42.1** | 3.9 |
| wikipedia-table | 1.3 | 0.6 | 3.9 | 2.9 | 3.8 | 0.9 | 0.2 | 2.0 | 4.1 | 0.0 | 3.2 | 25.1 | 1.3 | **49.3** | 12.1 |
| mdn-css-display | 1.3 | 0.6 | 3.9 | 4.0 | 0.8 | 0.5 | 0.1 | 0.6 | 0.3 | 0.6 | 2.8 | 1.3 | 1.4 | **18.3** | 3.1 |
| novel-single-page | 1.3 | 0.6 | 3.9 | 0.7 | 1.8 | 0.1 | 0.1 | 7.5 | 2.6 | 0.0 | 3.2 | 0.7 | -0.8 | **21.5** | 21.8 |
| whatwg-parsing | 1.3 | 0.6 | 3.9 | 11.9 | 4.1 | 0.5 | 0.2 | 7.9 | 0.8 | 0.0 | 4.0 | 306.5 | -10.4 | **331.3** | 28.3 |
| bbc-news | 1.3 | 0.6 | 3.9 | 6.7 | 0.7 | 0.4 | 0.1 | 0.4 | 10.9 | 1.2 | 2.2 | 0.7 | 2.3 | **31.4** | 3.5 |
| bootstrap-home | 1.3 | 0.6 | 3.9 | 3.1 | 0.1 | 2.7 | 0.1 | 0.0 | 0.3 | 0.1 | 2.6 | 0.0 | 3.1 | **18.1** | 3.7 |
| hacker-news | 1.3 | 0.6 | 3.9 | 2.1 | 0.1 | 0.1 | 0.0 | 0.1 | 0.0 | 0.0 | 1.3 | 0.0 | 1.6 | **11.1** | 0.6 |
| css2-section-index | 1.3 | 0.6 | 3.9 | 1.7 | 0.2 | 0.0 | 0.0 | 0.3 | 0.0 | 0.0 | 1.2 | 0.4 | 2.1 | **11.7** | 0.8 |
| css2-table-borders | 1.3 | 0.6 | 3.9 | 0.9 | 0.0 | 0.0 | 0.0 | 0.0 | 0.0 | 0.0 | 1.0 | 1.0 | 0.6 | **9.4** | 0.3 |
| css2-background-position | 1.3 | 0.6 | 3.9 | 1.1 | 0.0 | 0.0 | 0.0 | 0.0 | 0.0 | 0.0 | 1.3 | 0.6 | 1.0 | **10.0** | 0.3 |

The window (the measured `feather-viewer --window` figures) holds the same
parts without the flush column: in the window the layer bitmaps are given
back after the first frames (wikipedia-article 18.5 MB steady, 42.4 MB peak;
whatwg 37.5 MB steady, 609 MB peak), while the offscreen path keeps them as a
high-water pool (drawing the same page again reuses it and does not grow:
`FEATHER_MEM_REPEAT=3` on 40 opacity groups stays at 166 to 168 MB).
Window-only extras (the window, GDI present, interaction state) are about 1
to 2 MB.

Other findings from the same runs:

- **The crates' own size reports are right.** Measured Rust bytes freed
  against `Document::heap_bytes`, `Styles::memory().total()` and
  `layout::Page::memory().bytes` agree within 3 % on every page (wikipedia-table:
  3.82 / 3.73, 0.20 / 0.19, 2.03 / 2.03 MB).
- **Style sharing works.** Computed styles are 0.01 to 0.24 MB: 26 to 503
  unique styles for up to 34,515 nodes, 4 bytes per node.
- **The DOM is half slack.** Its contents (32-byte nodes, text, 16-byte
  attribute records and their values) are 1.91 MB on wikipedia-table and 1.89
  MB on whatwg, but it holds 3.73 and 4.02 MB: the arenas grow by doubling and
  are never trimmed after parsing (id map and interned names are the rest).
- **Parsed CSS is 4 to 6 times its text**: bootstrap 2.75 MB for 461 KB,
  wikipedia 0.81 MB for 196 KB; kept for the life of the page.
- **Layout's record is the big Rust item on text pages**: novel 7.5 MB,
  because its justified text is drawn word by word (124,922 fragments, one
  28-byte display command and one hit-test command each, for 700 KB of text);
  whatwg 7.9 MB for 34k boxes. While laying out, another 3 to 18 MB is held
  and freed (box tree, lines, fragments: `layout_bytes` 13.1 MB on the novel,
  17.8 MB on whatwg), which is most of the Rust peak.
- **Pictures are decoded for the whole page, not the screen.** BBC decodes 41
  pictures, 10.4 MB of pixels, for a first screen that shows about 8. The
  encoded files are only 0.3 MB.
- **DirectWrite is the biggest steady native item**: 0.5 MB with nothing on the
  page, 2 to 4 MB for ordinary pages, 6.7 MB with BBC's 30 web fonts, 11.9 MB
  on the whatwg page (many font sizes, styles and fallback runs).
- **Network buffers are transient and small**: the Rust peak while loading is
  0.1 to 7 MB (the raw page bytes, decoded text and tokenizer), nothing is kept
  after parsing except picture and font file bytes. The WinHTTP client costs
  0.6 MB.
- **The process keeps 3 to 7 MB after a page is let go of** (heap committed,
  not decommitted), plus the D2D pool in the offscreen path.

## Top consumers and proposed cuts

Ranked by what they cost on the page set, steady and peak. Savings are
estimates from the figures above; each line is a follow-up task.

1. **Direct2D opacity layers: up to 570 MB transient, 25 to 300 MB kept offscreen.**
   `fg_surface_push_opacity` (`crates/gfx/native/surface.cpp`) creates
   `CreateLayer(nullptr)` and pushes it with `D2D1::InfiniteRect()` content
   bounds on a software (WIC) render target, so each opacity group gets a
   layer bitmap the size of the whole surface (4 MB at 1280x800, 16 MB at
   2x). The surface keeps one `BeginDraw` bracket for the whole paint, and
   `Page::paint` plays the whole page's display list, off-screen items
   included, so every group in the page holds its bitmap until `EndDraw`.
   40 groups cost 160 MB; whatwg peaks at 609 MB; 3,000 groups took 11 GB of
   commit (a crash on this machine's 6 GB of free commit). Cuts, in order of
   value: (a) cull display-list items (and whole opacity/clip groups) that do
   not meet the painted rectangle plus a margin; (b) give each layer the
   group's bounds as `contentBounds` (layout knows them), so the bitmap is the
   group's size, not the window's; (c) paint a group with one item (the usual
   case: a faded icon or text) with the alpha on the brush or bitmap instead of
   a layer; (d) flush (`EndDraw`/`BeginDraw`) when the layer bytes outstanding
   pass a cap. **Estimated saving: peak private on whatwg 609 to about 40 MB,
   wikipedia 42 to about 19 MB; the offscreen pool (25 MB on Wikipedia, 306
   MB on whatwg) to under 4 MB; removes the out-of-memory risk.**

2. **The paint surface: 3.9 MB on every page (22 % of the median page), 15.6 MB
   at scale 2.** A CPU WIC bitmap of the window, kept while the page is open,
   presented with GDI. Cuts: (a) let go of it for a hidden or background tab
   and repaint from the display list when shown (painting takes milliseconds);
   (b) in the long run draw into a flip-model DXGI swap chain with a D2D device
   context, which moves the pixels out of the process's private bytes (Chromium
   does the same, which is part of why its GPU process is large). **Estimated
   saving: 3.9 MB per background tab at 1x (15.6 MB at 2x); (b) another 3.9 MB
   on the visible tab but GPU memory instead.**

3. **DirectWrite font state: 0.5 to 11.9 MB native (median about 2.5 MB).**
   `FontLibrary` is built per render (`RenderCache::fonts_for`) and the Font
   objects layout keeps hold text formats and font faces for every family,
   size, weight and fallback run used. Cuts: (a) one process-wide font
   collection and fallback cache shared by every page and every render instead
   of one library per page; (b) key cached fonts by face, not by size, and
   build size-specific objects on demand during layout only, dropping them
   afterwards; (c) an LRU cap on cached faces. First, find what the 11.9 MB on
   whatwg is (per-size text formats or fallback faces). **Estimated saving:
   1 to 2 MB on ordinary pages, 5 to 9 MB on whatwg and BBC, and the per-tab
   copy entirely once tabs share it.**

4. **Layout: record 0.1 to 7.9 MB, plus 3 to 18 MB transient while laying out.**
   Justified text is emitted as one `Cmd::Text` and one `HitCmd` per word;
   `Page` also keeps its own copy of all text (`Page::text`) next to the DOM's,
   and a hit list parallel to the display list. Cuts: (a) one text command per
   line fragment with the justification and word-spacing amounts, applied by
   the drawing layer (DirectWrite glyph runs take per-glyph advances); (b)
   point into the DOM's text instead of copying it; (c) hit-test from the box
   entries and the display list instead of a third list; (d) free the box tree
   and fragments of finished blocks as layout goes (or keep them in one arena
   reset per layout). **Estimated saving: novel 7.5 to about 2 MB steady and
   about 8 MB off its peak; whatwg about 3 MB steady and 8 to 10 MB off its
   peak; 0.3 to 1 MB on ordinary pages.**

5. **Decoded pictures of the whole page: 10.4 MB on BBC, 2.8 MB on
   wikipedia-table.** Decoding at drawn size works, but everything laid out is
   decoded, not what is on screen. Cuts: with the culling of cut 1, decode only
   pictures that meet the painted rectangle plus one screen, and drop decoded
   bitmaps that scroll more than a few screens away (the 0.3 MB of encoded file
   bytes stay). **Estimated saving: BBC about 8 MB, wikipedia-table about 2 MB,
   less work for every long page with pictures.**

6. **Heap overhead, slack and retention: 1 to 4 MB committed but unallocated,
   DOM arenas about 50 % slack, 3 to 7 MB kept after a page goes.** Cuts: (a)
   `shrink_to_fit` the DOM's node, text and attribute arenas when parsing ends
   (wikipedia-table about 1.8 MB, whatwg about 2.1 MB, and the same for the
   layout record's vectors); (b) give each page its own arenas (DOM, styles,
   layout record) carved from one reservation that is released whole on
   navigation, so nothing fragments the process heap; (c)
   `HeapSetInformation(HeapOptimizeResources)` after a navigation or when a tab
   goes to the background. **Estimated saving: 2 to 5 MB per page, and the
   3 to 7 MB left behind after navigating away.**

7. **Parsed stylesheets: 0.1 to 2.7 MB, 4 to 6 times the CSS text.** The whole
   `CssArena` (component values of every declaration of every rule) is kept for
   the page's life, even for rules whose selectors can never match it. Cuts:
   keep declarations in their compiled form and drop the token arena once the
   cascade has its rule index; skip storing rules whose rightmost compound
   names a class, id or tag absent from the document (re-check when scripts
   arrive); share parsed sheets between tabs by content hash. **Estimated
   saving: bootstrap about 2 MB, Wikipedia about 0.5 MB.**

Not worth a task yet: computed styles (at most 0.24 MB), the net client (0.6
MB), web font file bytes (1.2 MB on BBC; check whether DirectWrite's in-memory
loader keeps a second copy, which item 3 would find), the network buffers
(transient).

If cuts 1 to 5 land, the median page would hold about 11 to 13 MB instead of
18 MB visible and about 8 MB as a background tab, and no page would peak far
above its steady state.

## Surprises

- The engine's worst page is not a big one by its counts: whatwg-parsing has
  34k nodes and its Rust data is under 30 MB, but its paint flush adds 306 MB
  (about 75 window-sized layer bitmaps for the `opacity` groups down a very
  long page), so it peaks higher than Chrome's whole 11-process tree.
- In Chromium the page is the smaller part: the GPU process (63 to 181 MB)
  and the browser process (31 to 46 MB) cost more than the page's renderer,
  and Chrome starts five extra renderers for one tab.
- JavaScript makes no measurable difference on these saved pages.
- The crates' own `memory()` reports matched the allocator to within 3 %, so
  they can be trusted for per-component regression tests.

## Files

- `tools/memory-pages.mjs`: downloads the page set into `conformance-local/memory-pages/`.
- `tools/memory-baseline.ps1`: the three-program measurement (CSV with every run).
- `tools/memory-tables.mjs`: medians and ratios from that CSV.
- `tools/webview2-host/`: the minimal WebView2 host (its own Cargo project, not a workspace member).
- `tools/memory-breakdown.mjs`: runs the breakdown example over the page set.
- `crates/viewer/examples/memory_breakdown.rs` and the `mem-breakdown` feature in
  `crates/viewer/Cargo.toml`: the counting allocator and per-component report.
- `docs/results/memory-baseline-2026-11-29.csv`, `docs/results/memory-breakdown-2026-11-29.json`: raw data.
