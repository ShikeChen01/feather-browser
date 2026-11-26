# feather-reftest

Measures how faithfully the engine renders web-platform-tests CSS 2 reference tests and compares the engine's element trees and layout bounding boxes directly against headless Chrome. In the engine architecture ([`docs/ARCHITECTURE.md`](../../docs/ARCHITECTURE.md)), it sits above `crates/viewer`, serving the local conformance suite over HTTP and driving the full fetch-to-pixel pipeline on every test page.

Scores the engine on the browser makers' reference tests for CSS 2
(`conformance/wpt-css2`, fetched with `node conformance/fetch.mjs wpt-css2`),
and checks it against a real browser.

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
```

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
`PASS`, `FLAT`, `FAIL` or `ERROR`), `chrome-boxes.tsv`. `run --compare
<status file>` lists what stopped passing and exits with status 3 if
anything did.

## Tests

`cargo test -p feather-reftest --target-dir target/reftest`: the pass rules
with a stand-in renderer, the server against path tricks and through the
engine's loader, and one real test of the suite from the server to the
drawing layer (its Ahem font arrives and measures exactly).
