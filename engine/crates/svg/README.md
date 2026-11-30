# `feather-svg`

Feather's SVG engine: it parses an SVG document, styles it with CSS, and
draws it to RGBA. Pure Rust, `#![forbid(unsafe_code)]`, no third-party
crates. It uses `feather-xml` and `feather-dom` (parsing), `feather-css` and
`feather-style` (values and selector matching), `feather-gfx` (fonts, glyph
outlines, raster image decoding) and `feather-canvas` (its scan converter,
stroker, blur and blend modes, through `feather_canvas::scan`). There is
one rasterizer in the engine: canvas and SVG share it.

## Public API

```rust
pub const MAX_RENDER_PIXELS: usize = 64 * 1024 * 1024;
pub fn probe(bytes: &[u8]) -> Result<(u32, u32), SvgError>;

impl SvgDocument {
    pub fn parse(bytes: &[u8]) -> Result<SvgDocument, SvgError>;
    pub fn parse_str(input: &str) -> Result<SvgDocument, SvgError>;
    /// With the page's style sheets (for an inline `<svg>`), applied before
    /// the document's own `<style>` elements.
    pub fn parse_with_stylesheets(bytes: &[u8], sheets: &[&str]) -> Result<SvgDocument, SvgError>;

    pub fn width(&self) -> u32;
    pub fn height(&self) -> u32;
    pub fn intrinsic_size(&self) -> (u32, u32);
    pub fn view_box(&self) -> Option<ViewBox>;
    pub fn preserve_aspect_ratio(&self) -> PreserveAspectRatio;
    pub fn node_count(&self) -> usize;
    /// The `href`s of `<image>` elements that are not `data:` URLs, for a
    /// host to fetch before rendering.
    pub fn image_hrefs(&self) -> Vec<&str>;

    /// Straight-alpha RGBA8, `width * height * 4` bytes.
    pub fn render_rgba(&self, width: u32, height: u32) -> Result<Vec<u8>, SvgError>;
    pub fn render_rgba_with(&self, width: u32, height: u32, options: &RenderOptions<'_>)
        -> Result<Vec<u8>, SvgError>;
}

pub struct RenderOptions<'a> {
    pub fonts: Option<&'a FontLibrary>,
    pub images: Option<&'a dyn ImageSource>,
    /// The host box's size in CSS pixels (an inline `<svg>`).
    pub viewport: Option<(f64, f64)>,
}
pub trait ImageSource { fn image(&self, href: &str) -> Option<ExternalImage>; }
pub enum ExternalImage { Rgba { width: u32, height: u32, rgba: Vec<u8> }, Svg(Arc<SvgDocument>) }
```

`render_rgba` uses the system fonts and loads only `data:` images. A host
that wants page style sheets, its own fonts, or images by URL (same-document
rasters, fetched files) parses with `parse_with_stylesheets`, fetches
`image_hrefs()`, and renders with `render_rgba_with` and an `ImageSource`.
The viewer does this for inline `<svg>` (see `crates/viewer/src/images.rs`);
an SVG used as a picture gets no image source, as SVG's secure mode wants.

`RenderOptions::viewport` (added by the viewer's `svgwire` task) is the CSS
size of the box a host draws the document in: a root without a `viewBox`
then has CSS pixels as user units and the box as its viewport (instead of
its intrinsic size stretched to the target), the root's `transform` applies
to the box in CSS pixels about its centre, outside the `viewBox`, and
`vector-effect: non-scaling-stroke` strokes in the box's CSS pixels after
that transform. SVG images inside never use it.

## Layout

```text
src/lib.rs        SvgDocument: a flat arena of nodes built iteratively from the DOM,
                  intrinsic size, viewBox, preserveAspectRatio, element definitions
                  (shapes, text, image, marker, mask, pattern, filter, clipPath, switch)
src/css.rs        <style> sheets: parsing, selector matching via feather-style,
                  the cascade (attributes < sheet < inline, then !important)
src/paint.rs      properties: colours, paints (incl. context-fill/-stroke), lengths,
                  inheritance, currentColor, the CSS geometry properties (x, r, d, ...)
src/path.rs       path data, arcs to cubics, flattening, bounding boxes
src/transform.rs  2D affine transforms and the transform attribute/property parser
src/raster.rs     the renderer: an explicit op stack (no native recursion), layers for
                  opacity/mask/filter/mix-blend-mode/isolation, clip masks, gradients,
                  patterns, markers, images, text painting, all memory budgets
src/text.rs       <text>/<tspan>/<textPath> layout: per-glyph positions, anchors,
                  baselines, glyph outlines from feather-gfx
src/filter.rs     filter effects on f32 premultiplied buffers
tests/svg_suite.rs  24 tests (parsing, rasterization, hostile input)
tests/features.rs   21 tests (CSS, masks, patterns, markers, filters, text, images, ...)
examples/wpt_svg.rs development aid: renders WPT svg/ tests whose reference is an .svg
                    straight through this crate and compares the pictures
```

## What is implemented

- **Structure:** `svg` (nested, with viewport clipping and overflow), `g`,
  `a`, `defs`, `symbol`, `use` (with sizing for `svg`/`symbol`), `switch`
  (`requiredExtensions`, `systemLanguage`), all basic shapes and `path`.
  `transform`, `transform-origin` and `transform-box`; `pathLength`.
- **CSS:** `<style>` elements and host sheets, type/class/id/attribute and
  combinator selectors, presentation attributes, inline `style`,
  `!important`, inheritance, `inherit`, `currentColor`. Geometry properties
  in CSS (`x`, `y`, `width`, `height`, `cx`, `cy`, `r`, `rx`, `ry` incl.
  `auto`, and `d: path(...)`). Markup that was serialized as HTML (void
  elements left open) is accepted.
- **Painting:** solid colours, linear and radial gradients, patterns
  (`patternUnits`, `patternContentUnits`, `patternTransform`, `viewBox`,
  `href` chains), `context-fill` / `context-stroke` (from `use` and
  markers), fallbacks; strokes with dashes, caps, joins and
  `vector-effect: non-scaling-stroke`; `paint-order`.
- **Markers:** start/mid/end and the `marker` shorthand, `orient` (angle,
  `auto`, `auto-start-reverse`), `markerUnits`, `viewBox`, overflow.
- **Clipping and masking:** `clip-path` (shapes, text, `use`, nested and
  clipped clipPaths, both unit systems), `mask` (luminance and alpha,
  `mask-type`, mask and content units).
- **Compositing:** `opacity`, `mix-blend-mode` (all separable and
  non-separable modes), `isolation`.
- **Text:** `text`, `tspan`, `textPath` (`startOffset`, `pathLength`, `path`
  or `href`), `x`/`y`/`dx`/`dy`/`rotate` lists, `text-anchor` by chunk,
  `dominant-baseline` and `alignment-baseline` basics, `baseline-shift`,
  fill and stroke of glyph outlines.
- **Images:** `data:` URLs (base64 and percent-encoded; raster formats via
  `feather_gfx::Image`, and SVG rendered at device resolution, up to three
  images deep), other URLs through the host's `ImageSource`;
  `preserveAspectRatio`, which replaces an SVG image's own.
- **Filters:** `feGaussianBlur`, `feOffset`, `feFlood`, `feBlend`,
  `feColorMatrix`, `feComposite` (incl. `arithmetic`), `feMerge`,
  `feDropShadow`, `feComponentTransfer`, `feTile`, `feMorphology`; filter
  region, `filterUnits`, `primitiveUnits`, primitive subregions,
  `result`/`in` chaining, `color-interpolation-filters`. Results are freed
  after their last use.
- **Limits (no input can exhaust memory, panic or recurse on the native
  stack):** 500k nodes, 200k rendered nodes, 384 MiB of live offscreen
  buffers, 256M pixels of offscreen work, 16 nested layers and clips, 6
  nested mask/pattern walks, pattern tiles of 2048 px a side and 4M pixels,
  20k markers, 16M-pixel images, filters of 64 primitives, 4M pixels and
  256 MiB, 4096 CSS rules.

## Verification

From `engine/`, through the build-slot lock:

```sh
bash target/cargo-locked.sh test -p feather-svg --target-dir target/svg -j 2 -- --test-threads=4
bash target/cargo-locked.sh clippy -p feather-svg --target-dir target/svg -j 2 --all-targets -- -D warnings
bash target/cargo-locked.sh run --release -p feather-reftest --target-dir target/reftest -j 2 -- run --suite svg --threads 4
bash target/cargo-locked.sh run --release -p feather-svg --target-dir target/svg -j 2 --example wpt_svg -- conformance/wpt-features/svg
```

Results (2026-11-30): 24 + 21 tests and the doc-test pass; clippy is clean.
The WPT `svg/` suite through the whole viewer (`feather-reftest --suite
svg`): **283 of 554 pass (51.08%)**; 312 once the viewer gave inline `<svg>` the page's CSS, fonts and pictures (`svgwire`, see the viewer README), 149 not run (need JavaScript), no
crashes. Through this crate alone (`wpt_svg`, tests whose reference is an
`.svg`): 217 of 314 pass.

## Not done

- External resources: `use` and paint servers in other files, `@font-face`
  rules inside an SVG file (a host's fonts come through
  `RenderOptions::fonts`; the viewer passes the page's to inline `<svg>`).
- `var()` and `calc()` in SVG properties and attributes; `use` element
  shadow-tree selectors; wide-gamut colour spaces beyond sRGB-family.
- Text: `inline-size` and multi-line text, `textLength`/`lengthAdjust`,
  vertical writing, exact `dominant-baseline` tables.
- Filters: `feImage`, `feTurbulence`, `feConvolveMatrix`, lighting,
  `feDisplacementMap` (they produce transparent black); CSS filter
  functions on SVG elements.
- SMIL animation and scripting (first frame only); `z-index`.
