# `feather-svg`

Pure-Rust, `#![forbid(unsafe_code)]` SVG parser, intrinsic sizing engine, and anti-aliased scaled RGBA rasterizer for the Feather browser engine.

Zero third-party dependencies — built strictly on `feather-xml`, `feather-dom`, `feather-css`, and `std`.

## Public API

```rust
pub const MAX_RENDER_PIXELS: usize = 64 * 1024 * 1024;

pub fn probe(bytes: &[u8]) -> Result<(u32, u32), SvgError>;

impl SvgDocument {
    pub fn parse(bytes: &[u8]) -> Result<SvgDocument, SvgError>;
    pub fn parse_str(input: &str) -> Result<SvgDocument, SvgError>;

    pub fn width(&self) -> u32;
    pub fn height(&self) -> u32;
    pub fn intrinsic_size(&self) -> (u32, u32);
    pub fn view_box(&self) -> Option<ViewBox>;
    pub fn preserve_aspect_ratio(&self) -> PreserveAspectRatio;
    pub fn node_count(&self) -> usize;

    /// Straight-alpha RGBA8 (`width * height * 4`), directly consumable by
    /// `feather_gfx::Image::from_rgba(width, height, &rgba)`.
    pub fn render_rgba(&self, width: u32, height: u32) -> Result<Vec<u8>, SvgError>;
}
```

## Architecture & Module Layout

```text
src/lib.rs        SvgDocument arena (flat Vec<SvgNode>, u32 links, zero Rc/RefCell),
                  iterative DOM->SVG builder, intrinsic sizing, viewBox, preserveAspectRatio
src/path.rs       All 20 SVG path commands, compact grammar quirks, W3C F.6.5–F.6.6
                  elliptical arc -> cubic Bezier conversion, basic shapes, bounded De Casteljau
src/transform.rs  2D affine Transform([f64; 6]), composition, inversion, SVG/CSS transform parser
src/paint.rs      Colors via feather-css (including Color 4 spaces & currentColor),
                  linear/radial gradients, presentation attributes + inline style="..." inheritance
src/raster.rs     8x vertical sub-scanline + exact horizontal coverage anti-aliased rasterizer,
                  polyline stroke expansion, Porter-Duff source-over compositing,
                  offscreen group opacity layers, and <clipPath> alpha masking
tests/svg_suite.rs  24 unit, pixel-probe rasterization, real-world icon, and hostile/fuzz tests
```

## What Is Implemented

- **Parsing & Intrinsic Sizing:**
  - UTF-8 and UTF-16LE/BE (BOM) decoding via `feather-xml` (bounded entity expansion & depth).
  - Root `<svg>` `width`/`height` (`px`, `pt`, `pc`, `in`, `cm`, `mm`, `em`/`rem` at 16px, `ex`, `%` fallback), `viewBox`, and `preserveAspectRatio` (`none`, all 9 alignments, `meet`/`slice`), defaulting to `300x150` when neither explicit dimensions nor `viewBox` supply one.
  - Compact arena representation for `<svg>` (including nested `<svg>`), `<g>`, `<a>`, `<defs>`, `<symbol>`, `<use>` (`href` & `xlink:href`), `<clipPath>`, `<linearGradient>`, `<radialGradient>`, `<stop>`, `<path>`, `<rect>` (including `rx`/`ry` rounded corners), `<circle>`, `<ellipse>`, `<line>`, `<polyline>`, `<polygon>`; `<title>`/`<desc>`/`<metadata>` skipped cleanly.
  - Presentation attributes + inline `style="..."` via `feather-css` (inline styles take precedence; `inherit` resets to parent), with full property inheritance and `currentColor` resolution down `<g>`/`<use>` subtrees.
- **Path Engine (`src/path.rs`):**
  - All 20 path commands (`M/m`, `L/l`, `H/h`, `V/v`, `C/c`, `S/s`, `Q/q`, `T/t`, `A/a`, `Z/z`), implicit repeated commands, sign-separated numbers (`-10-20`), decimal-separated numbers (`.5.5`), compact arc flags (`a10,10 0 0110,10`), smooth reflection rules, W3C F.6.5–F.6.6 elliptical arcs, and iterative bounded De Casteljau flattening.
- **Rasterizer (`src/raster.rs` & `src/paint.rs`):**
  - Anti-aliased 8× vertical sub-scanline × continuous horizontal coverage scanline rasterizer supporting both `nonzero` and `evenodd` fill rules.
  - Solid paints, `currentColor`, `linearGradient` and `radialGradient` (with `userSpaceOnUse` / `objectBoundingBox`, `pad` / `reflect` / `repeat`, `gradientTransform`, `href` inheritance, focal points `fx`/`fy`/`fr`, and paint fallback colors).
  - Polyline stroke expansion with `stroke-width`, `stroke-linecap` (`butt`, `round`, `square`), `stroke-linejoin` (`miter` + `stroke-miterlimit`, `round`, `bevel`), `stroke-dasharray`, and `stroke-dashoffset`.
  - Premultiplied Porter-Duff `source-over` compositing converted in place to straight-alpha RGBA8, offscreen group `opacity` isolation layers (allocated only when `< 1.0`), and `<clipPath>` alpha masking (`userSpaceOnUse`, `objectBoundingBox`, multi-shape union, nested intersection).
- **Attack Hardening & Memory Safety:**
  - `#![forbid(unsafe_code)]`; iterative heap stacks for both DOM parsing and scene-graph rendering (tested at 5,000 nested `<g>` levels with zero native stack recursion).
  - Cycle detection + depth cap (`MAX_USE_DEPTH = 32`) + global render visit budget (`MAX_RENDER_NODES = 100_000`) neutralizing recursive `<use>` and billion-laughs `<use>` bombs.
  - Hard output cap (`MAX_RENDER_PIXELS = 64M`) and `try_reserve_exact` on all pixel/mask allocations so huge dimensions return `SvgError::TooLarge` / `SvgError::OutOfMemory` without panicking.

## Verification

Run from `engine/` (serialized via `target/.cargo_mutex.lock` on low-memory hosts):

```powershell
cargo clippy -p feather-svg --all-targets --target-dir target/svg -j 1 -- -D warnings
cargo test -p feather-svg --target-dir target/svg -j 1 -- --test-threads=2
```

Observed results:
- `cargo clippy --all-targets -- -D warnings`: **0 warnings, 0 errors**.
- `cargo test`: **24 passed, 0 failed** (`tests/svg_suite.rs`) + **1 passed, 0 failed** (doc-test).

## Not Done / Known Limitations

- `<text>` / `<tspan>` glyph rendering (requires font shaping bridge from `feather-fonts` / `feather-gfx`; planned for a downstream integration node if needed).
- Embedded `<style>` CSS stylesheet rule matching (inline `style="..."` and presentation attributes are supported; `<style>` blocks are skipped for now).
- `<filter>` effects (Gaussian blur, drop-shadow, etc.), `<mask>`, `<pattern>`, `<marker>`, and embedded `<image>` elements.
- `color-interpolation: linearRGB` (gradients interpolate in sRGB, the SVG default for `color-interpolation`).
- SMIL animation elements (`<animate>`, `<animateTransform>`, `<set>`) are skipped (static first-frame rendering only).
