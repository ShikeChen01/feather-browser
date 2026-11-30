# feather-reftest

Measures how faithfully the engine renders web-platform-tests CSS 2 reference tests and compares the engine's element trees and layout bounding boxes directly against headless Chrome. In the engine architecture ([`docs/ARCHITECTURE.md`](../../docs/ARCHITECTURE.md)), it sits above `crates/viewer`, serving the local conformance suite over HTTP and driving the full fetch-to-pixel pipeline on every test page.

Scores the engine on the browser makers' reference tests for CSS 2
(`conformance/wpt-css2`, fetched with `node conformance/fetch.mjs wpt-css2`),
and, with `--suite`, for CSS Flexbox, Grid, Backgrounds and Transforms
(`conformance/wpt-features`, `node conformance/fetch.mjs wpt-features`, the
same web-platform-tests commit `8c17480e`), and checks it against a real
browser.

A reference test is a page and one or more reference pages. The test passes
if the engine draws the page and a reference to the same picture, pixel for
pixel, in an 800 by 600 window (or to a different picture, for a "mismatch"
reference).

```text
cargo run --release -p feather-reftest --target-dir target/reftest -- scan             # what is in the suite
cargo run --release -p feather-reftest --target-dir target/reftest -- load             # can every page be loaded?
cargo run --release -p feather-reftest --target-dir target/reftest -- run [filter]     # the score
cargo run --release -p feather-reftest --target-dir target/reftest -- show <test>      # pictures and boxes of one test
cargo run --release -p feather-reftest --target-dir target/reftest -- chrome [filter]  # measure the pages in Chrome
cargo run --release -p feather-reftest --target-dir target/reftest -- boxes [filter]   # compare the engine with that
cargo run --release -p feather-reftest --target-dir target/reftest -- census           # tests of every suite, by kind
```

Every command but `census` takes `--suite NAME`: `css2` (the default),
`css-flexbox`, `css-grid`, `css-backgrounds`, `css-transforms`, `svg`
(web-platform-tests `svg/`, whose `.svg` tests are loaded as XML); `scan` and
`load` also `dom`, `canvas`, `forms`, `fetch`, `csp`, `sri`. A suite's
status file is `target/reftest/<suite>.status.txt` (`css2.status.txt`;
a filtered run without `--name` writes `filtered.status.txt`, or
`<suite>-filtered.status.txt`), its browser boxes
`chrome-boxes-<suite>.tsv`. The same pass rules, fuzzy allowances, flat
picture rule and `--compare` apply to every suite.

## Scores (2026-11-29, web-platform-tests `8c17480e`, Chrome 159)

Run from `engine/` through the build-slot lock (the machine is short of
memory):

```sh
node conformance/fetch.mjs wpt-css2 wpt-features
bash target/cargo-locked.sh run --release -p feather-reftest --target-dir target/reftest -j 2 -- run --threads 4 --compare target/reftest/coord-verify-w4b1.status.txt
bash target/cargo-locked.sh run --release -p feather-reftest --target-dir target/reftest -j 2 -- run --suite css-flexbox --threads 4
bash target/cargo-locked.sh run --release -p feather-reftest --target-dir target/reftest -j 2 -- run --suite css-grid --threads 4
bash target/cargo-locked.sh run --release -p feather-reftest --target-dir target/reftest -j 2 -- run --suite svg --threads 4
bash target/cargo-locked.sh run --release -p feather-reftest --target-dir target/reftest -j 2 -- chrome --suite css-flexbox
bash target/cargo-locked.sh run --release -p feather-reftest --target-dir target/reftest -j 2 -- boxes --suite css-flexbox
```

| Suite | Reference tests | Scored | Pass | Needs JS (not run) | Flagged out | Boxes as Chrome (pages) |
| --- | --- | --- | --- | --- | --- | --- |
| css2 | 6,291 | 5,828 | 5,635 (96.69%) | 320 | 143 | 7,518 / 7,768 |
| css-flexbox | 1,029 | 958 | 696 (72.65%) | 70 | 1 | 1,147 / 1,488 (77.1%); boxes 17,990 / 20,264 |
| css-grid | 1,787 | 1,647 | 592 (35.94%) | 140 | 0 | 1,623 / 2,791 (58.2%); boxes 38,948 / 62,534 |
| css-grid without `grid-lanes/` | 840 | 739 | 484 (65.5%) | 101 | 0 | |
| css-backgrounds | 579 | 283 | 161 (56.89%) | 90 | 206 (`svg`) | |
| css-transforms | 798 | 389 | 225 (57.84%) | 83 | 326 (`svg`) | |
| svg (2026-11-30) | 703 | 554 | 283 (51.08%) | 149 | 0 | |

No crashes and no page that could not be drawn in any of them. `grid-lanes/`
(908 of the 1,647 grid tests) is CSS Grid Level 3, "masonry", which the
engine does not do. The `svg` flag (an SVG image or document) keeps a test
out, as it does in CSS2.

A reference test with a `<script>` or `class="reftest-wait"` is not run and
not a failure: it is counted as needing JavaScript, printed by `run` and
listed in the status file as `NEEDSJS` (tests a flag keeps out as `SKIP`),
so none is dropped unseen. Only `PASS` lines are read by `--compare`.

### Suites that need JavaScript in pages

`census` counts what the other folders hold (files in `resources/`,
`support/` and `tools/` are not tests, as in the web-platform-tests
manifest). Testharness pages each hold one or more subtests; scripts are
`.any.js`, `.window.js` and `.worker.js` files the server wraps in a page.

| Area | Folder | testharness pages | scripts | Reference tests (no script) | Crash tests (no script) | Manual |
| --- | --- | --- | --- | --- | --- | --- |
| DOM | `dom/` | 654 | 76 | 5 (0) | 49 (0) | 0 |
| Canvas | `html/canvas/` | 2,437 | 1,054 | 596 (2) | 19 (1) | 16 |
| Forms | `html/semantics/forms/` | 506 | 19 | 157 (53) | 50 (7) | 49 |
| Fetch | `fetch/` | 232 | 256 | 11 (10) | 4 (1) | 0 |
| CSP | `content-security-policy/` | 887 | 30 | 8 (2) | 0 | 0 |
| SRI | `subresource-integrity/` | 10 | 15 | 0 | 0 | 0 |

Without JavaScript only the forms reference tests can be scored in a
useful number: `run --suite forms` passes 17 of 53 (3 more match only as
a flat colour). The 10 fetch reference tests are `.sub.html` pages that
need the web-platform-tests server's substitutions and other origins
(0 pass, meaningless); CSP passes its 2. Most testharness tests also need
the server's Python handlers (`.py`) and other origins, which `Server`
does not provide; fetch, CSP and SRI will need them.

## What is counted

- **Scorable tests: 5,828** of the 6,291 reference tests under `css/CSS2`.
  Left out: tests with a `<script>` or `reftest-wait` (320) and tests flagged
  as needing a person, a printer, a user stylesheet, an animation, scripting
  or another document format.
- **A pass needs something drawn.** A test whose picture is one flat colour
  is not counted even if it matches its reference (`FLAT` in the status
  file). An engine that draws nothing matches 98.6% of these tests, because
  an empty page equals an empty reference; counted this way it scores 0.
- **Still not proof.** Two pages drawn wrongly in the same way match. That
  is why the `chrome` and `boxes` commands exist: Chrome for Testing (the
  build Playwright keeps under `%LOCALAPPDATA%\ms-playwright`, or
  `FEATHER_CHROME`) loads the same 7,768 pages and reports the box of every
  element, and the engine is compared with that. So far the comparison
  covers the element trees: all 7,768 pages have the same elements in the
  same order as Chrome 159 (120,096 elements) and the same quirks or
  standards mode. Positions follow when layout reports them.

The rules for several references are web-platform-tests' own: a test passes
if any of its references holds, and a reference that names references of its
own must pass one of those too; pages that name each other in a circle are
gone through once. `<meta name=fuzzy>` allowances are honoured.

## Pieces

| File | What |
| --- | --- |
| `lib.rs` | `scan` (reads each page with the engine's parsers), `resolve`, `pages`, `compare`, `Fuzzy` |
| `server.rs` | The suite over HTTP on this machine only, with web-platform-tests' media types and `.headers` files; nothing outside the folder is served |
| `run.rs` | `Renderer`, `Session`, the pass rules, the status file and the comparison with an earlier one |
| `engine.rs` | The engine as a `Renderer`; a panic is counted as a crash and the run goes on |
| `score.rs`, `oracle.rs`, `main.rs` | The commands |
| `tools/chrome_boxes.mjs` | Drives the browser over its debugging protocol; no profile of anybody's is used and none is left behind |

Results go to `target/reftest/`: `css2.status.txt` (one line per test:
`PASS`, `FLAT`, `FAIL`, `ERROR`, or for a test not run `NEEDSJS` or
`SKIP`), `chrome-boxes.tsv`; the same with the suite's name for the others. `run --compare
<status file>` lists what stopped passing and exits with status 3 if
anything did.

## Tests

`cargo test -p feather-reftest --target-dir target/reftest`: the pass rules
with a stand-in renderer, the server against path tricks and through the
engine's loader, and one real test of the suite from the server to the
drawing layer (its Ahem font arrives and measures exactly).
