# The window's memory regression, 2026-11-29 (task memreg)

`feather-viewer --window` held 12 to 19 MB more than MEMBASE
([`memory-baseline-2026-11-29.md`](memory-baseline-2026-11-29.md)) on
wikipedia-article, wikipedia-table and bbc-news, idle after load, while the
windowless library path had got smaller. This file covers what caused it, as
measured, what was changed in `crates/viewer` and `crates/runtime`, and the
12 pages before and after.

Raw data: [`memory-memreg-2026-11-29.csv`](memory-memreg-2026-11-29.csv)
(every run of each build: `before`, `after-scripts`, `after-no-script`).

## The cause

**The window now runs the pages' scripts, and MEMBASE's window ran none.**
MEMBASE's `window.rs` (both backup tars, `before-resume` and `wave3`) made a
`BrowserSession` with no scripting. Since then `BrowserSession` scripts by
default (W2b/W4b2), so `--window` parses every HTML page through
`feather_runtime::Runtime` and keeps the runtime for the life of the page.
`main.rs` also ignored `--no-script` together with `--window`, which is why
mem1a saw the same rise with `--no-script`.

Measured in the real window with the new `FEATHER_MEM_REPORT=1` (described
below). The current tree before the fix, idle after 10 s, then each part let
go of in turn (private bytes given back / process-heap bytes given back):

| Part | bbc-news | wikipedia-article | blank |
| --- | ---: | ---: | ---: |
| idle private bytes, page open | 50.5 MB | 33.2 MB | 9.5 MB |
| **script runtime** | **16.8 / 19.5 MB** | **10.3 / 9.6 MB** | **1.1 / 1.2 MB** |
| interaction state (`Interaction`, forms) | 0 | 0 | 0 |
| paint surface | 4.0 / 4.0 MB | 4.1 / 4.0 MB | 4.0 / 4.0 MB |
| layout | -0.6 / 0.3 MB | -2.5 / 0.7 MB | 0 |
| styles (`drawn.styles`, the only copy) | 0 / 0.07 MB | 0.1 / 0.2 MB | 0 |
| render cache (decoded pictures, font library) | 16.7 / 11.1 MB | 4.7 / 1.2 MB | 0 |
| web font files | 1.0 / 1.3 MB | 0 | 0 |
| DOM and the rest of the page | -0.1 / 0.5 MB | 1.2 / 1.4 MB | 0 |
| session HTTP cache | 0 entries, 0 B | 0 entries, 0 B | 0 |

(Negative private figures are the heap keeping pages a smaller free does not
give back.) The other suspects are not it:

- **Styles kept for state comparison**: one `Styles` (66 to 144 KB on these
  pages); `refresh` replaces it, there is no second copy.
- **Interaction and form state**: nothing measurable.
- **The session's HTTP cache**: `file:` responses are never stored (0
  entries on every page); for `http:` it is bounded at 32 MiB, 4 MiB per entry
  (`feather_fetch::cache::DEFAULT_MAX_*`).
- **The realm with no scripts**: real but small, 1.1 MB (722 KB of JS heap:
  realm, 135 interfaces, prelude) on every page, blank included.

What the runtime is made of on BBC: 54 scripts run, the JS heap reports
3.1 MB, the runtime frees 19.5 MB of Rust heap. The rest is **compiled code**.
`FEATHER_MEM_COMPILE=1` (below) compiles each of BBC's 50 script files on its
own and counts what the `feather_js::Script` keeps: 3,002 KB of source become
15,888 KB kept, **5.3 times the source** (3.0 to 6.9 per file; the source text
itself is one of those), and compiling peaks at about 3 times the kept size.
`feather-js` compiles every function of a script up front and keeps the
bytecode and the source for the life of the page, whether or not the function
is ever called. That is `crates/js`, not something the viewer or the runtime
can fix. A full collection at idle (`Runtime::collect_garbage`) gives back
about 0.2 MB: the code is reachable.

Wikipedia also grows while idle: 20.2 MB when first shown, 33 MB 1.5 s
later, because its module loader runs more scripts after `load` (5 then 7
scripts, JS heap 1.3 then 2.3 MB) and the page is drawn again.

## What was changed

`crates/viewer`:

1. **No runtime for a page that cannot run script** (`script::needs_runtime`):
   no `<script`, no `on...=` event handler attribute, no `javascript:`
   address in the page's text. Such a page is parsed with the scripting flag
   on all the same (`<noscript>` stays text) and gets `Page::script = None`.
   DevTools' `Runtime.evaluate` makes a runtime when it is first asked
   (`PageScript::attach`), so it still evaluates in any page. Saves 1.1 MB on
   blank, the novel and the three CSS2 pages.
2. **`--no-script` works with `--window`** (`WindowOptions::scripting`), and
   the window's scripts see the window's size as `innerWidth` /
   `innerHeight` (they were given 1024x768).
3. **Idle trim** (`window.rs`, `trim_idle_memory`): once nothing has happened
   for 1.5 s (no input, no script redraw), the window lets go of Direct2D's
   glyph cache (`Context::trim_glyph_cache`, as claude-mem1b asked), font
   files and faces no page uses (`feather_gfx::trim_font_cache`), and the
   free pages of every heap (`HeapSetInformation(HeapOptimizeResources)`).
   Again after each later burst of activity.
4. **Page fonts get the page's origin as their font-cache partition**
   (`FontLibrary::set_partition`, in `RenderCache::fonts_for`).
5. **`FEATHER_MEM_REPORT=1`**: the window prints private bytes and process
   heap after each step of showing the first page and around the idle trim,
   and when it closes by itself (`--close-after-ms`) the page's parts (DOM,
   styles, layout, pictures, render cache, web fonts, font and glyph caches,
   HTTP cache, script runtime) and what letting go of each gives back.
6. `examples/memory_breakdown.rs`: `--session` takes the window's path
   (`BrowserSession`, scripts, `Interaction`, `render_interactive`) with the
   counting allocator; `--no-script`; `FEATHER_MEM_COMPILE=1` for the compiled
   size of each `res/*.js`. (`feather-js` became a dev-dependency for it.)

`crates/runtime`: `Runtime::attach(options, loader, forms)`, a runtime for an
already parsed, complete document (`readyState` `complete`, `load` fired).

What the idle trim is worth, private bytes just before and after it
(`FEATHER_MEM_REPORT`, scripts on):

| Page | before trim | after | of which glyph cache |
| --- | ---: | ---: | ---: |
| wikipedia-article | 33.3 MB | 26.9 MB | -3.4 MB |
| wikipedia-table | 39.6 MB | 34.7 MB | |
| mdn-css-display | 18.5 MB | 15.6 MB | |
| whatwg-parsing | 20.1 MB | 18.3 MB | |
| bbc-news | 52.0 MB | 50.4 MB | +0.5 MB (new factory) |
| bootstrap-home | 17.8 MB | 16.0 MB | |
| hacker-news | 12.1 MB | 10.9 MB | |
| CSS2 pages | 9.8 to 11.1 MB | 9.1 to 10.3 MB | |
| blank | 8.2 MB | 8.4 MB | +0.2 MB |

The font cache trim gave back nothing on any page (every file is in use by
the open page). The glyph cache's own estimate is not a guide:
wikipedia-article reported 84 KB and trimming it gave back 3.4 MB, so the
window trims whatever the estimate says.

## Results: the 12 pages

`tools/memory-baseline.ps1` method (`--window --size 1280x800`, read after
10 s, 3 runs, median private bytes, MB). "before" is the tree when this task
started (`target/memreg/before/`), "after" the fix
(`target/memreg/after/`). The spread of the three runs is at most 6.9 %
(before), 3.0 % (after, scripts on) and 1.9 % (after, `--no-script`).

| Page | MEMBASE (no scripts) | before | after, scripts on | after, `--no-script` |
| --- | ---: | ---: | ---: | ---: |
| blank | 8.0 | 9.4 | 8.1 | 8.1 |
| wikipedia-article | 18.5 | 32.4 | **25.5** | 12.9 |
| wikipedia-table | 25.8 | 38.5 | **33.1** | 18.8 |
| mdn-css-display | 18.2 | 17.4 | 14.4 | 13.1 |
| novel-single-page | 21.9 | 16.9 | 14.4 | 14.4 |
| whatwg-parsing | 37.5 | 19.4 | 17.3 | 15.9 |
| bbc-news | 31.5 | 50.7 | **48.8** | 25.7 |
| bootstrap-home | 17.9 | 17.1 | 14.8 | 11.3 |
| hacker-news | 11.4 | 11.1 | 10.2 | 8.7 |
| css2-section-index | 11.9 | 10.4 | 9.7 | 9.7 |
| css2-table-borders | 9.4 | 8.9 | 8.3 | 8.3 |
| css2-background-position | 10.2 | 9.1 | 8.7 | 8.7 |

- Compared like for like (MEMBASE's window ran no scripts), **all 12 pages
  are at or below MEMBASE** with `--no-script`, by up to 21.6 MB (whatwg, the
  opacity-layer fix of mem1b) and 5.6 to 7 MB on the two Wikipedia pages and
  BBC.
- With scripts on (the default), 9 of the 12 are at or below MEMBASE. The
  three that run a lot of script are not: wikipedia-article +7.0 MB,
  wikipedia-table +7.3 MB, bbc-news +17.3 MB. Their script runtimes are 9.0,
  8.3 and 16.9 MB of private bytes (`FEATHER_MEM_REPORT`), most of it
  compiled code. Getting those three under MEMBASE with their scripts
  running needs `feather-js` to compile functions when first called (and
  keep less per compiled byte); proposed as a `crates/js` task.

## Checks

- `cargo test -p feather-viewer` and `cargo test -p feather-runtime`: pass
  (a new unit test for `needs_runtime`).
- `cargo clippy -p feather-viewer -p feather-runtime --all-targets --features feather-viewer/mem-breakdown`:
  no warnings in either (one in `feather-style`).
- WPT `dom/` (`feather-runtime --example wpt -- dom --threads 4 --compare target/runtime/wpt/coord-verify-dom.status.txt`):
  4,740 / 8,364, 135 newly passing, 6 regressions, all "too few arguments"
  cases (`initCustomEvent`, `initEvent`, `initUIEvent` without their first
  argument, `UIEvent` with a wrong `view`, `substringData()` with too few
  arguments). `crates/js` was being edited during the run (`vm/mod.rs` 22:33,
  `vm/interp.rs` 22:55); the only change to `crates/runtime` here is the new
  `Runtime::attach`, which the WPT runner never calls, and nothing in the
  viewer is on its path. To be re-run when `crates/js` settles.

## Reproduce

From `engine/`:

```
bash target/cargo-locked.sh build --release -p feather-viewer --target-dir target/viewer -j 2
powershell -NoProfile -ExecutionPolicy Bypass -File tools/memory-baseline.ps1 -Programs viewer -Runs 3 -Viewer target\viewer\release\feather-viewer.exe
# --no-script: the same with "--no-script" added to the viewer's arguments in Measure-Viewer

# one page, by component, in the real window
FEATHER_MEM_REPORT=1 target/viewer/release/feather-viewer.exe --window --size 1280x800 --close-after-ms 10000 conformance-local/memory-pages/bbc-news/index.html

# the window's path with the counting allocator, and what compiled scripts keep
bash target/cargo-locked.sh build --release -p feather-viewer --features mem-breakdown --example memory_breakdown --target-dir target/viewer -j 2
FEATHER_MEM_COMPILE=1 target/viewer/release/examples/memory_breakdown.exe --session conformance-local/memory-pages/bbc-news/index.html
```

## Surprises

- The regression was a feature arriving: page scripts in the window. The
  flag meant to turn it off for comparison was silently ignored.
- Compiled JavaScript is 5.3 times its source and is all kept; on BBC it is
  a third of the process.
- `HeapOptimizeResources` and the glyph-cache trim give back 1.5 to 6 MB on
  ordinary pages at no visible cost; the glyph cache's own estimate said
  84 KB where 3.4 MB came back.
