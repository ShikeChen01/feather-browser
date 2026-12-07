# `feather-css`

Tokenizes and parses stylesheets, selectors, `An+B` expressions, and CSS colors into compact arena-backed structures without touching a DOM. In the engine pipeline ([`docs/ARCHITECTURE.md`](../../docs/ARCHITECTURE.md)), `crates/viewer` feeds inline, linked, and imported stylesheet text here, and `crates/style` consumes the resulting `Stylesheet` and selector ASTs during the cascade.

CSS frontend crate for the Feather browser engine, written from the W3C specifications in safe Rust (`#![forbid(unsafe_code)]`, `std`-only runtime).

## What is implemented

1. **CSS Syntax Module Level 3** (<https://www.w3.org/TR/css-syntax-3/>)
   - Input preprocessing (`preprocess`: `\r\n`/`\r`/`\f` → `\n`, `\0` → U+FFFD, zero-copy fast path).
   - Input byte-stream encoding detection and decoding (`parse_stylesheet_bytes`, `decode_stylesheet_bytes`: BOM, protocol encoding, `@charset "..."` byte sniffing, environment encoding, UTF-8/UTF-16LE/UTF-16BE/Windows-1252/ISO-8859-2/ISO-8859-5).
   - Full tokenizer (`tokenize`, `tokenize_with_options`, `Tokenizer`): every token type including CSS escapes, numbers/percentages/dimensions preserving original source representation and integer/number flag, `<unicode-range-token>`, `<bad-string-token>`, `<bad-url-token>`, and EOF-in-string / EOF-in-url markers.
   - All generic parser entry points:
     - `parse_stylesheet` / `parse_stylesheet_bytes`
     - `parse_rule_list`
     - `parse_rule`
     - `parse_declaration`
     - `parse_declaration_list`
     - `parse_block_contents`
     - `parse_component_value`
     - `parse_component_value_list`
     - `parse_comma_separated_component_values`
   - Recursion depth guard (`MAX_NESTING_DEPTH = 256`) with iterative balanced-skip fallback so arbitrarily nested inputs cannot overflow the stack.
2. **`An+B` microsyntax** (CSS Syntax Level 3 §6)
   - `parse_an_plus_b` and `parse_an_plus_b_prefix` (also used by `:nth-child()` / `:nth-of-type()` / `:nth-col()`).
3. **Selectors Level 4** (<https://www.w3.org/TR/selectors-4/>)
   - `parse_selector_list`, `parse_forgiving_selector_list`, `parse_relative_selector_list`, `parse_forgiving_relative_selector_list`, `parse_selector_list_from_values`.
   - Complex, compound, type/universal, ID, class, attribute (all matchers `=`, `~=`, `|=`, `^=`, `$=`, `*=` and `i`/`s` case flags), namespace prefixes (`ns|`, `*|`, `|`), all combinators (` `, `>`, `+`, `~`, `||`).
   - Pseudo-classes including `:is()`, `:where()`, `:not()`, `:has()` (with nested `:has()` rejection and forgiving inner lists), `:nth-child(An+B [of S])`, `:nth-last-child(An+B [of S])`, `:nth-of-type()`, `:nth-last-of-type()`, `:nth-col()`, `:nth-last-col()`, `:lang()`, `:dir()`, `:state()`, `:heading()`, and CSS Scoping Level 1 `:host`, `:host()`, `:host-context()`.
   - Pseudo-elements (`::before`, `::after`, legacy single-colon CSS2 pseudo-elements, CSS Shadow Parts `::part()`, CSS Scoping Level 1 `::slotted()`, `::highlight()`, `::cue()`, `::view-transition-*`, etc.) with placement, chaining, and post-pseudo-element rules.
   - Selectors Level 4 §17 & CSS Scoping Level 1 `Specificity` calculation (including `:where()` = `(0,0,0)`, `:is()`/`:not()`/`:has()` max argument, `:nth-child(... of S)` sum, `:host`/`::part`/`::slotted`).
4. **CSS Color values** (Level 3, 4, and Level 5 `device-cmyk`/`light-dark`)
   - `parse_color`, `parse_color_from_values`, `Color::to_css_string`.
   - Named colors (all 148 CSS Color 4 keywords + `transparent` + `currentcolor`), 3/4/6/8-digit hex, `rgb()`/`rgba()`, `hsl()`/`hsla()`, `hwb()`, `lab()`, `lch()`, `oklab()`, `oklch()`, `color(...)` (predefined color spaces + `--custom` profiles), `device-cmyk()`, and `light-dark()`.

## Memory layout

Tokens and component values are `Copy`, arena-backed, and carry zero per-node heap allocations (strings are interned in a flat `StringPool` via 32-bit `StrId`, numeric payloads live in `CssArena` via 32-bit `NumId`, and block/function children are contiguous slices via `CvRange { start: u32, len: u32 }`):

- `std::mem::size_of::<Token>()` = **12 bytes**
- `std::mem::size_of::<ComponentValue>()` = **16 bytes**

What a parsed stylesheet keeps (all invisible to readers; the public types are unchanged):

- **Trimmed arenas.** Every parser entry point (and `tokenize`) ends with `CssArena::shrink_to_fit`: the value, number, string and span buffers give back what doubling left unused, and the string pool's lookup table is dropped (only `intern` needs it; the next `intern` on the arena, or on a clone of it, rebuilds it). The rule and item lists are trimmed too.
- **Shared value lists.** A list of component values equal to one already stored (the same `var(--x)` arguments, the same declaration block, the same selector) gets the range of that one instead of a copy. Children are stored before their parents, so equal subtrees share all the way up. Ranges are read-only slices, so nothing can tell, except that `CvRange`s of equal contents may now be equal.
- **One payload per number.** A numeric token's value and integer flag follow from its text, so the tokenizer keeps one `NumericValue` per distinct representation (`0`, `1rem`'s `1`, ...): equal numbers have equal `NumId`s.
- `Stylesheet::heap_bytes` and `CssArena::heap_bytes` / `value_count` / `number_count` / `string_count` report what is held.

Measured with `examples/sheet_memory.rs` on the stylesheet files of the memory page set (`conformance-local/memory-pages/*/res/*.css`, 984 KB of CSS, 18,638 declarations), before and after (2026-11-29):

| | Parsed bytes | Of the text | Per declaration |
| --- | ---: | ---: | ---: |
| Before | 5,544,777 | 5.63x | 297.5 B |
| After | 2,586,342 | 2.63x | 138.8 B |
| bootstrap-home (472 KB of CSS) | 2,878,998 -> 1,126,799 | 6.10x -> 2.39x | 285.4 -> 111.7 B |
| whatwg-parsing (48 KB) | 531,888 -> 239,637 | 11.0x -> 4.95x | 477.9 -> 215.3 B |

```sh
bash target/cargo-locked.sh run --release -p feather-css --example sheet_memory --target-dir target/css -j 2 -- conformance-local/memory-pages/*/res/*.css
```

The viewer's breakdown tool (`node tools/memory-breakdown.mjs --runs 3`, Rust bytes freed when the page's sheets are dropped, median of 3 runs) agrees: bootstrap-home 2,813 -> 1,101 KB, wikipedia-table 965 -> 590 KB, wikipedia-article 834 -> 523 KB, mdn-css-display 537 -> 225 KB, whatwg-parsing 521 -> 235 KB, bbc-news 460 -> 179 KB; 6.4 -> 3.0 MB over the 12 pages.

What is left is mostly the 16-byte component values themselves (whitespace tokens are a third of them on hand-written sheets); making `ComponentValue` smaller would change the public types `crates/style` matches on.

## Running tests & conformance harness

From `engine/`:

```sh
cargo test -p feather-css --target-dir target/css -- --nocapture
cargo clippy -p feather-css --target-dir target/css --all-targets
```

## Conformance scores

### Required `css-parsing-tests` suites (exact match)

| File | Score |
| --- | --- |
| `component_value_list.json` | 50/50 |
| `one_component_value.json` | 10/10 |
| `declaration_list.json` | 10/10 |
| `one_declaration.json` | 21/21 |
| `one_rule.json` | 14/14 |
| `rule_list.json` | 15/15 |
| `stylesheet.json` | 16/16 |
| `An+B.json` | 128/128 |
| **Required total (8 files)** | **264/264 (100%)** |

### Optional syntax & byte-encoding suites (exact match)

| File | Score |
| --- | --- |
| `blocks_contents.json` | 13/13 |
| `stylesheet_bytes.json` | 28/28 |
| **Optional syntax total (2 files)** | **41/41 (100%)** |

### Optional color suites (`color_*.json`)

| File | Score (exact structure, 1e-6 channel tol) | Exact string match |
| --- | --- | --- |
| `color_keywords_3.json` | 160/160 | 160/160 |
| `color_keywords_4.json` | 1/1 | 1/1 |
| `color_hexadecimal_3.json` | 81/81 | 81/81 |
| `color_hexadecimal_4.json` | 324/324 | 324/324 |
| `color_hsl_3.json` | 256/256 | 256/256 |
| `color_hsl_4.json` | 500/500 | 500/500 |
| `color_hwb_4.json` | 500/500 | 460/500* |
| `color_function_4.json` | 219/219 | 219/219 |
| `color_lab_4.json` | 1500/1500 | 1500/1500 |
| `color_lch_4.json` | 1500/1500 | 1500/1500 |
| `color_oklab_4.json` | 1500/1500 | 1500/1500 |
| `color_oklch_4.json` | 1500/1500 | 1500/1500 |
| `color_functions_5.json` | 20/20 | 20/20 |
| **Color total (13 files)** | **8061/8061 (100%)** | **8021/8061** |

\* In `color_hwb_4.json`, 40 cases compute `55 / 141.2 * 255 = 99.327195467...` (true 6-decimal round: `99.327195`) or `100 / 112 * 255 = 227.678571428...` (true 6-decimal round: `227.678571`), whereas upstream `generate_color_json.py` uses `round(value + 0.0000001, 6)` yielding `99.327196` and `227.678572`. Production code keeps exact mathematical rounding; the conformance harness checks exact token structure with a `1e-6` numeric channel tolerance.

### Grand total (`css-parsing-tests`, all 23 JSON files)

- **8366/8366** (264/264 required + 41/41 optional syntax/bytes + 8061/8061 color within `1e-6` channel tolerance; 8326/8366 strict byte-for-byte string match).

### Selectors Level 4, CSS Scoping Level 1 & WPT `css/selectors/parsing/` tests (`tests/selectors.rs`)

- **577 selector test assertions** across 5 test functions (305 valid selectors, 226 invalid selectors, 46 specificity assertions, plus AST structure/forgiving/relative/scoping assertions), all passing.

### Robustness & fuzzing (`tests/robustness.rs`)

- **5/5** passing (plus 2 unit tests in `src/arena.rs` for trimming, sharing and interning after a trim): compact type size assertions, comma-separated component values, 20,000-deep nested blocks/parens/squares/functions, 500-deep nested functional selectors, 200-deep `light-dark()`, all truncated UTF-8 prefixes, and 500 deterministic pseudo-random byte/ASCII inputs across all entry points.

## What is missing / out of scope

- Selector matching against a DOM (belongs to the future `style` crate).
- Property-specific value parsers beyond `<color>` and `An+B`, CSS `calc()` / math expressions inside color channels, relative color syntax (`from <color>`), `color-mix()`, and CSS Nesting implicit `&` resolution.
- Full WHATWG Encoding Standard legacy East Asian / rare single-byte encodings beyond UTF-8, UTF-16LE, UTF-16BE, Windows-1252, ISO-8859-2, and ISO-8859-5 (sufficient for 100% of `stylesheet_bytes.json`).
