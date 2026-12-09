# `feather-canvas`

Memory-efficient, clean-room HTML `<canvas>` 2D rendering context (`CanvasRenderingContext2D`, HTML Living Standard §4.12.5) in safe Rust (`#![forbid(unsafe_code)]`). No third-party dependencies: only `feather-css` (colours, font shorthand, filter values) and `feather-gfx` (DirectWrite shaping, glyph outlines and font metrics for text).

Everything is drawn by this crate's own rasteriser into a premultiplied RGBA8 bitmap. Text is turned into glyph outlines and filled or stroked like any path, so it is transformed, clipped, shadowed, filtered and composited exactly as paths are.

## Architecture

- **`src/lib.rs`**: the bounded framebuffer (`Canvas2D`), its lifecycle (`new`, `with_attributes`, `resize`, `reset`), `ImageData`, straight-alpha export (`to_straight_rgba`, which `feather_gfx::Image::from_rgba` takes), and the `CanvasRenderingContext2D` API.
- **`src/state.rs`**: `Transform2D`, the drawing state and its stack (`MAX_STATE_STACK = 1024`), the keyword enums (line styles, the 26 composite operations, text attributes, smoothing quality), and the shared anti-aliased `ClipMask`.
- **`src/path.rs`**: `Path2D` and the current path, iterative Bezier flattening, `isPointInPath`.
- **`src/paint.rs`**: `Rgba` and CSS colour parsing, linear, radial and conic gradients, `CanvasPattern`, and the sampler that evaluates any of them, and images, through the inverse transform with nearest, bilinear or supersampled filtering.
- **`src/raster.rs`**: the 8x sub-scanline anti-aliased rasteriser, the stroker (dashes, caps, joins, miter limit), Gaussian shadows, the 11 Porter-Duff operators and the 15 blend modes, the filter layer, `clearRect` and `drawImage`.
- **`src/scan.rs`**: the rasteriser's public face for other crates (`feather-svg` draws with it, so the engine has one rasteriser): `fill` (coverage rows of flattened subpaths), `stroke` (outline polylines with caps, joins and dashes), `blur_channel`, `blend` and `composite`.
- **`src/font.rs`**: the CSS `font` shorthand parser and its serialisation, CSS lengths.
- **`src/filter.rs`**: the `filter` value parser and the filter functions.
- **`src/text.rs`**: the text preparation algorithm, alignment and baselines, `TextMetrics`, and the outlines `fillText` and `strokeText` draw.

## Done

- Paths, `Path2D`, fill rules, strokes with dashes, caps, joins and miter limit, transforms, clips, `isPointInPath`, `isPointInStroke` (current path and `Path2D`, with line styles, dashes and the transform), shadows, `globalAlpha`, `clearRect`, `ImageData`, `drawImage`.
- `globalCompositeOperation`: the 11 Porter-Duff operators and the 15 blend modes of Compositing and Blending 1 (`multiply`, `screen`, `overlay`, `darken`, `lighten`, `color-dodge`, `color-burn`, `hard-light`, `soft-light`, `difference`, `exclusion`, `hue`, `saturation`, `color`, `luminosity`), with `co = cs(1 - ab) + cb(1 - as) + as ab B(Cb, Cs)`. `normal` is `source-over`. Keywords are matched exactly, as the IDL setter does.
- Fill and stroke styles: colours, linear, radial and conic gradients (`createConicGradient`, clockwise from `startAngle`), and patterns (`createPattern` of `ImageData` or of the canvas itself, as a snapshot) with `repeat`, `repeat-x`, `repeat-y`, `no-repeat` and `""`, an invalid repetition being an error, and `CanvasPattern.setTransform` composed with the current transform.
- `imageSmoothingEnabled` (nearest neighbour when off) and `imageSmoothingQuality`: when an image or pattern is shrunk, `low` takes one bilinear tap per pixel, `medium` 2 x 2 and `high` 4 x 4 averaged taps. Enlarging is bilinear at every quality.
- `filter`: `none`, `blur()`, `brightness()`, `contrast()`, `grayscale()`, `invert()`, `opacity()`, `saturate()`, `sepia()`, `hue-rotate()` and `drop-shadow()`, chained in order, as the Filter Effects 1 matrices in sRGB. Drawing follows the HTML drawing model: the shape is rendered into a layer, filtered, its shadow cast from the filtered layer, `globalAlpha` applied after the filter, then composited with clip and operator. Invalid values and `url()` are ignored and the getter returns the last value set.
- Text: `fillText`, `strokeText` (with `maxWidth`, which squeezes horizontally; `0`, negative or NaN draws nothing) and `measureText`, whose `TextMetrics` has `width`, the actual, font and em bounding boxes and the hanging, alphabetic and ideographic baselines relative to the alignment point. Attributes: `font` (the full shorthand, system fonts as 13px `system-ui`, serialised like browsers do), `textAlign`, `textBaseline`, `direction` (`inherit` follows `set_element_direction_rtl`), `letterSpacing`, `wordSpacing`, `fontKerning`, `fontStretch`, `fontVariantCaps` (as OpenType features), `textRendering` (`optimizeSpeed` turns kerning and ligatures off). Letter spacing turns optional ligatures off. Fonts come from `set_font_library` (a document's `@font-face` fonts, or Ahem) and then the installed fonts, through the `feather-gfx` font cache; the canvas keeps only the last `Font` it made.
- `reset()`, and `getContextAttributes()` with `with_attributes`: `alpha: false` keeps every pixel opaque (drawing composites onto black); `colorSpace`, `desynchronized` and `willReadFrequently` are kept and reported.
- The state stack saves and restores every attribute above.

## Not done

- `drawImage` and `createPattern` of decoded images, video, `ImageBitmap` or other canvases: the host converts them to `ImageData` first (`feather-runtime` does, for pages). `drawFocusIfNeeded` draws nothing and `scrollPathIntoView` is not there; `OffscreenCanvas` is the runtime's (a `Canvas2D` without an element).
- `filter`: `url()` references to SVG filters. A filtered draw whose layer would exceed 4 million pixels is drawn unfiltered. Filter lengths in `em` use the current font size; `ex`, `ch` and similar take approximations.
- `display-p3`: accepted and reported, but pixels stay sRGB.
- Text: `fontVariantCaps` and `fontStretch` work only where the font has the OpenType feature or the face; nothing is synthesised. Vertical text, `textRendering` values other than `optimizeSpeed` (they draw the same), and per-glyph hinting (outlines are unhinted, so small text is softer than a browser's). The hanging baseline is 0.8 of the ascent, not the font's `BASE` table. `TextMetrics` has no `getActualBoundingBox` or per-character advances. `direction = "inherit"` needs the host to say the element's direction.
- A canvas that uses text holds a `feather-gfx` `Font`, so `Canvas2D` is neither `Send` nor `Sync`.

## For pages

- `Canvas2D::new_lazy`: the bitmap is allocated on the first drawing (or `putImageData`, or a read that needs it), so a canvas that only measures text or is never drawn on holds no pixels; `resize` and `reset` of a lazy canvas free it again. `is_allocated` and `backing_bytes` say what it holds.
- `encode_png` (`src/png.rs`): straight RGBA to a PNG (zlib with fixed-Huffman DEFLATE, CRC-32, Adler-32), for `toDataURL` and `toBlob`.
- `parse_svg_path` (`src/svgpath.rs`): SVG path data to a `Path2D` (every command, relative and absolute, implicit repeats, arcs as cubic curves, stopping at the first error as SVG says), for `new Path2D(d)`.

## Safety and resource bounds

- `MAX_DIM = 16_384`, `MAX_PIXELS = 64 * 1024 * 1024` (256 MiB RGBA8), allocated fallibly (`try_reserve_exact`) as `Err(CanvasError::TooLarge | OutOfMemory)`.
- `MAX_STATE_STACK = 1024`, `MAX_PATH_COMMANDS = 262_144`, `MAX_GRADIENT_STOPS = 4096`, `MAX_SHADOW_BLUR = 128`.
- Text: `MAX_TEXT_CHARS = 32_768` characters per call, font sizes capped at 10,000px, glyph outlines capped at 2^20 commands by `feather-gfx`.
- Filters: `MAX_FILTER_FUNCTIONS = 32`, blur and drop-shadow sigma capped at `MAX_FILTER_BLUR = 64`, filter layers capped at 4 million pixels and allocated fallibly.
- Iterative curve flattening and capped stroke and dash tessellation: no panics, stack overflows or OOM aborts on hostile input.

## Tests

```
bash target/cargo-locked.sh test -p feather-canvas --target-dir target/canvas -j 2 -- --test-threads=4
bash target/cargo-locked.sh clippy -p feather-canvas --all-targets --target-dir target/canvas -j 2 -- -D warnings
```

37 tests: 6 unit tests (font shorthand serialisation, invalid shorthands, computed sizes, lengths, filter parsing, filter matrices), 11 in `tests/canvas_suite.rs` (paths, strokes, clips, gradients, Porter-Duff, shadows, `ImageData`, hostile input), and 20 in `tests/features.rs`:

- Every blend mode against values worked out from the Compositing and Blending 1 formulas, with translucent sources, clips and the IDL keyword rules.
- Patterns in every repeat mode, pattern and context transforms, canvas snapshots; conic gradients at the four compass points and with a start angle.
- Smoothing on and off, and each quality when shrinking.
- Each filter function's pixel, blur and drop-shadow reaching outside the shape, `globalAlpha` after the filter, filters with shadows, clips, `drawImage`, `copy` and the state stack.
- `reset()`, opaque canvases, `isPointInStroke` with widths, caps, dashes and transforms.
- Text against Ahem, whose every glyph is its 1em box: `measureText` boxes for every alignment and baseline, letter and word spacing, `fillText` pixel-exact boxes, right to left, `maxWidth`, text transformed, shadowed, clipped, stroked and gradient-filled; kerning, `optimizeSpeed` and stretch on installed fonts; mixed scripts and hostile text, fonts, filters and spacings.

The text tests read `conformance/wpt-css2/fonts/Ahem.ttf` (fetched by `node conformance/fetch.mjs`) and use Times New Roman and Bahnschrift from Windows.
