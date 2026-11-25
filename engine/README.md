# Feather engine

Feather's own browser engine, written from the specifications in Rust, with C++ for the Windows platform layer. It is separate from the Feather shell in the parent folder, which still renders with WebView2 until this engine can take over.

## Why it can be much smaller than Chromium

Measured from the public mirrors on 2026-11-24 (`tools/chromium-size.mjs`, raw numbers in `docs/results`): Chromium, V8 and Skia together hold about 32 million lines of code and 23 million lines of tests. Of the code, roughly 5 million lines are the web engine itself (Blink 2.9M, V8 2.2M). The rest is browser features (`chrome/browser` and `components`, 7.7M), other platforms (iOS, Android, ChromeOS, 3M), bundled libraries, a UI toolkit, and Chromium's own versions of things an operating system already provides.

This engine targets Windows only and uses what Windows provides: DirectWrite for text, Direct2D for drawing, WinHTTP for the network, the Windows imaging and media components for images and video. What it must build itself is the web platform: HTML, CSS, the DOM, layout, and a JavaScript engine.

## Rules

- **Own code.** No parser, layout or JavaScript-engine crates. Small data-only crates (Unicode tables) and `serde_json` for reading test files are fine. Cryptography and TLS are never written here; they come from Windows.
- **Measured by public suites.** Every crate has a conformance harness that prints a pass rate. A feature is done when the suite says so, not before.
- **Never panic on input.** Any byte sequence from the network must produce a result or an error value.
- **Memory first.** Trees are arenas indexed by `u32` ids, names are interned, tokens and nodes are compact. No reference-counted cell per node.
- **Suites are read-only.** `conformance/` holds other projects' test data, fetched by `node conformance/fetch.mjs` at pinned commits.

## Crates

| Crate | Does | Measured by |
| --- | --- | --- |
| `crates/dom` | Document tree | used by `html` |
| `crates/html` | HTML tokenizer and tree builder | html5lib tokenizer and tree-construction tests |
| `crates/css` | CSS tokenizer, parser, selectors | css-parsing-tests |
| `crates/xml` | XML parser for XHTML pages, building the same document tree | W3C XML Conformance Test Suite; the 10,501 XHTML pages of the CSS2 tests |
| `crates/js` | JavaScript lexer and parser; the interpreter is being built (`DESIGN.md`) | test262-parser-tests; test262 (parse phase so far) |
| `crates/gfx` | Text measurement and drawing, fonts from files (C++ over DirectWrite and Direct2D) | its own pixel tests; the Ahem test font to the pixel |
| `crates/net` | HTTP and HTTPS fetching (C++ over WinHTTP) | its own tests against a local server |
| `crates/encoding` | Finding a page's character encoding and decoding it | html5lib encoding tests, web-platform-tests label and single-byte data |
| `crates/url` | URL parsing and resolving | web-platform-tests `urltestdata.json` |
| `crates/viewer` | Address in, picture or window out: fetch, decode, parse as HTML or XML, stylesheets with `@import`, web fonts, pictures, then style, layout and paint. `--window` shows the page in a window that scrolls and resizes | its own tests against a local server; real sites; all 7,768 pages of the CSS2 reference tests load |
| `crates/reftest` | Scores the engine on web-platform-tests reference tests, and compares it with real Chrome on the same pages | CSS2 reference tests: 5,828 scorable without JavaScript (a pass needs something drawn; with the placeholder layout the score is 0). Element trees match Chrome 159 on 7,768 of 7,768 pages |

In progress: layout (CSS 2 first), the rest of CSS 2.1 in style, and the JavaScript interpreter.

## Adding a crate

Every folder under `crates/` is a workspace member, so a folder without a valid `Cargo.toml`, or a `Cargo.toml` without `src/lib.rs`, stops cargo for everybody. Create `src/lib.rs` and the manifest together, before anything else.

## Running

```
node conformance/fetch.mjs
cargo test -p <crate> --target-dir target/<crate>
```

Each crate's README says how to run its conformance harness and what it scores.
