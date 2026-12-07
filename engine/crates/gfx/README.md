# feather-gfx

Provides Windows text shaping, web-font loading, image decoding, and 2D drawing through a safe Rust API over DirectWrite, Direct2D, WIC, and GDI. In the engine pipeline ([`docs/ARCHITECTURE.md`](../../docs/ARCHITECTURE.md)), `crates/style` and `crates/layout` call it to measure fonts and text, and `crates/viewer` uses it to decode images, paint display lists to a `Surface`, and present to a window or PNG.

This diagram shows the split between the safe Rust wrapper, the 60-function C ABI, and the C++ layer over Windows graphics and imaging APIs.

```mermaid
flowchart TD
    classDef win fill:#fde8e8,stroke:#c53030,color:#1a202c

    callers["Layout and viewer<br/>crates/layout and crates/viewer"] --> rust["Safe Rust wrappers<br/>src/text.rs, surface.rs, image.rs, library.rs"]
    rust --> abi["C ABI boundary<br/>src/ffi.rs and native/feather_gfx.h"]
    abi --> dwrite["Fonts and text shaping<br/>native/text.cpp and fonts.cpp - DirectWrite"]
    abi --> d2d["Surfaces and 2D drawing<br/>native/surface.cpp - Direct2D and GDI"]
    abi --> wic["Image decode and PNG save<br/>native/image.cpp - WIC"]
    dwrite --> cache["Process-wide font cache<br/>native/cache.cpp - one DirectWrite factory"]
    dwrite --> ctx["Per-thread COM, Direct2D and WIC factories<br/>native/context.cpp"]
    d2d --> ctx
    wic --> ctx

    class dwrite,d2d,wic,ctx,cache win
```

The Feather engine's platform graphics layer: text measurement and drawing on Windows.

Shaping, rasterisation, fonts and image codecs all come from Windows. DirectWrite lays out and measures text and reads font files, Direct2D draws, and the Windows Imaging Component (WIC) decodes and encodes images. The calls are C++ (`native/`, about 5,700 lines with the headers) behind a C ABI of 60 functions (`native/feather_gfx.h`). The Rust crate (about 2,750 lines) is the safe wrapper over it and has no dependencies besides the `cc` build dependency.

Layout calls `Font::measure` for its text. The viewer builds a `&[DisplayItem]` and hands it to `Surface::draw`, then calls `Surface::present` with its window. Fonts that are not installed, such as the Ahem test font or a page's `@font-face` fonts, are loaded into a `FontLibrary`.

## API

```rust
use feather_gfx::{Color, DisplayItem, Font, FontDesc, Rect, Surface};

let font = Font::new(&FontDesc::new(&["Helvetica", "Arial", "sans-serif"], 16.0).weight(700))?;
let m = font.metrics();                     // ascent, descent, line_gap, x_height, ...
let text = "Hello, world";
let measured = font.measure(text)?;         // width + advance at every char boundary
let hello = measured.advances[5];           // width of "Hello" without measuring again

let mut surface = Surface::new(800, 600, 1.0)?;   // device pixels, scale factor
surface.draw(&[
    DisplayItem::Clear(Color::WHITE),
    DisplayItem::FillRect { rect: Rect::new(8.0, 8.0, 200.0, 40.0), color: Color::rgb(230, 240, 255) },
    DisplayItem::Text { font: &font, text, x: 16.0, baseline: 16.0 + m.ascent, color: Color::BLACK },
])?;
let rgba: Vec<u8> = surface.read_pixels()?; // width * height * 4, straight alpha
surface.save_png("page.png")?;
```

Fonts from files or bytes:

```rust
use feather_gfx::{FaceOverride, Font, FontDesc, FontLibrary, FontStyle};

let mut library = FontLibrary::new()?;

// Under the font's own name. One LoadedFace per face in the file.
let faces = library.add_file("conformance/wpt-css2/fonts/Ahem.ttf")?;
assert_eq!((faces[0].family.as_str(), faces[0].weight, faces[0].own_name), ("Ahem", 400, true));

// @font-face { font-family: Heading; font-weight: 700; font-style: italic; src: url(...) }
let rule = FaceOverride::new("Heading").weight(700).style(FontStyle::Italic);
let heading = library.add_bytes_as(&downloaded, &rule)?;

// The library first, then the installed fonts, family by family.
let ahem = Font::with_library(&FontDesc::new(&["NoSuchFont", "Ahem", "sans-serif"], 20.0), &library)?;
assert_eq!(ahem.family(), "Ahem");
assert_eq!(ahem.width("XXXX")?, 80.0);

library.remove(heading[0].source)?;         // fonts already made keep working
```

| Type | What it is | Main calls |
| --- | --- | --- |
| `FontDesc` | Family list, size in px, weight 1 to 999, italic. `Eq + Hash`, so it can key a font cache. | `new(&families, size)`, `.weight(700)`, `.italic(true)` |
| `Font` | A font at a size. `Clone` is a reference-count bump. | `new(&desc)`, `with_library(&desc, &library)`, `metrics()`, `measure(text)`, `width(text)`, `upright_advances(text)`, `family()`, `size()`, `desc()` |
| `FontMetrics` | `ascent`, `descent`, `line_gap`, `x_height`, `cap_height`, underline and strikethrough offset and thickness. All in px. | |
| `TextMetrics` | `width`, and `advances`: one entry per character boundary. | |
| `FontLibrary` | A set of fonts loaded from files or bytes, owned by the caller: one per document, or one for the test fonts. | `new()`, `add_bytes(&bytes)`, `add_file(path)`, `add_bytes_as(&bytes, &face)`, `add_file_as(path, &face)`, `remove(source)`, `MAX_BYTES` |
| `LoadedFace` | One face that an `add_*` call registered: `source`, `family`, `weight`, `style`, and `own_name` (whether those are the font's own or an override's). | |
| `FaceOverride` | The family name, weight and style to register a font under instead of its own, as an `@font-face` rule declares them. | `new(family)`, `.weight(700)`, `.style(FontStyle::Italic)` |
| `FontStyle` | `Normal`, `Oblique`, `Italic`. | |
| `FontSourceId` | Names one added file within its library, for `remove`. | |
| `Surface` | An off-screen bitmap, or a surface without pixels: `probe(w, h, scale)` finds out which pictures a display list would draw in that area without drawing or decoding anything (`Image::take_drawn`); `release_pixels()` gives a window's bitmap back while nobody can see it, keeping the size, and `restore_pixels()` makes it again. | `new(w, h, scale)`, `probe`, `has_pixels`, `release_pixels`, `restore_pixels`, `draw_image_with(image, dest, Sampling::Nearest)`, `draw_image_with_interpolation(image, dst, ImageInterpolation::Nearest)`, `draw_image_nearest`, `clear`, `fill_rect`, `stroke_rect`, `draw_border`, `draw_text`, `draw_text_upright`, `draw_image`, `push_clip`, `pop_clip`, `push_rounded_clip`, `pop_rounded_clip`, `push_clip_path`, `pop_clip_path`, `push_opacity`, `pop_opacity`, `push_filter_layer`, `pop_filter_layer`, `layer_stats`, `set_layer_budget`, `draw(&[DisplayItem])`, `read_pixels`, `save_png`, `encode_png`, `encode_jpeg(quality)`, `present(hwnd, x, y)`, `present_dc(hdc, x, y)` |
| `LayerStats` | What a surface's opacity groups cost: groups, bitmaps made, groups drawn as one item, empty, over budget, culled drawing calls, live / peak / largest bitmap bytes, the budget. | |
| `DisplayItem<'a>` | One drawing command: `Clear`, `FillRect`, `StrokeRect`, `Border`, `Text`, `Image`, `PushClip`, `PopClip`, `PushRoundedClip`, `PopRoundedClip`, `PushClipPath`, `PopClipPath`, `PushOpacity`, `PopOpacity`, `PushFilterLayer`, `PopFilterLayer`, `PushTransform`, `PopTransform`, `DrawBoxShadow`, gradients. Borrows its font, text, image, paths and filter ops. | |
| `Image` | Decoded pixels, ready to draw. `Clone` is a reference-count bump. | `decode(bytes)`, `probe(bytes)` (the size, from the header, nothing decoded), `decode_scaled(bytes, w, h)` (decoded at the size it will be shown, never larger than the file), `from_rgba(w, h, &rgba)`, `deferred(w, h, source)` (a size now, pixels made by `source` only when first drawn on a surface with pixels or read; `release_pixels()` lets go of them for every handle and the next drawing makes them again), `prepare()`, `has_pixels()`, `pixel_bytes()`, `take_drawn()`, `width()`, `height()`, `to_rgba()` |
| `encode_rgba_png`, `encode_rgba_jpeg` | Zero-disk in-memory WIC PNG and JPEG encoding straight from RGBA slices (up to `MAX_ENCODE_SIDE = 8192` px per side, `SHCreateMemStream`, safe in AppContainer sandboxes and for Canvas `toDataURL` / `toBlob`). | `encode_rgba_png(w, h, &rgba)`, `encode_rgba_jpeg(w, h, &rgba, quality)` |
| `Sampling`, `ImageInterpolation` | `Linear` (bilinear, the default) or `Nearest` (`D2D1_BITMAP_INTERPOLATION_MODE_NEAREST_NEIGHBOR` for CSS `image-rendering: pixelated` / `crisp-edges`). | |
| `PathCmd`, `FillRule` | Arbitrary vector path commands (`MoveTo`, `LineTo`, `CubicTo`, `QuadTo`, `Close`; capped at `MAX_CLIP_CMDS = 65_536`) and winding rule (`NonZero`, `EvenOdd`) for `Surface::push_clip_path` (CSS `clip-path`). | |
| `FilterOp`, `apply_filters_rgba` | CSS Filter Effects Level 1 primitives (`Blur`, `Brightness`, `Contrast`, `Grayscale`, `HueRotate`, `Invert`, `Opacity`, `Saturate`, `Sepia`, `DropShadow`), usable both on raw RGBA buffers and natively on a `Surface` via `push_filter_layer` / `pop_filter_layer`. | `apply_filters_rgba(w, h, &mut rgba, &ops)` |
| `Color` | `r, g, b, a` as `u8`, sRGB, straight alpha. | `rgb`, `rgba`, `BLACK`, `WHITE`, `TRANSPARENT` |
| `Rect` | `x, y, width, height` as `f32`. | `new` |
| `Sides<T>` | `top, right, bottom, left`, for border widths and colours. | `new`, `all` |
| `Error`, `ErrorKind` | Every fallible call returns `Result<T, Error>`: a kind to match on plus the Windows `HRESULT`. | `kind()`, `hresult()` |
| `Context` | Optional: keeps a thread's factories alive between objects, and owns its glyph cache budget. | `acquire()`, `glyph_stats`, `set_glyph_budget`, `trim_glyph_cache` |
| `FontCacheStats`, `GlyphCacheStats` | What the process-wide font cache and a thread's glyph cache hold ([Font cache](#font-cache)). | `font_cache_stats()`, `set_font_cache_budget`, `trim_font_cache()`, `set_default_glyph_budget`, `DEFAULT_GLYPH_BUDGET` |
| `RunOptions`, `FontFeature`, `FontStretch` | How `Font::shape` and `Font::outline` lay out a run: letter and word spacing in px, right-to-left base direction, stretch, and up to `MAX_RUN_FEATURES` OpenType features (`kern`, `liga`, `smcp`, ...). | `RunOptions::default()`, `FontFeature::new(*b"kern", 0)` |
| `ShapedRun`, `PathCommand`, `InkBounds` | A shaped run: its `width`, the exact bounds of its ink, and, from `outline`, the glyph outlines as `MoveTo`, `LineTo`, `CubicTo` and `Close` in px, with the run's left edge at x = 0 and its baseline at y = 0, y downwards. `truncated` when it went over `MAX_OUTLINE_COMMANDS`. | |

`cargo doc -p feather-gfx --target-dir target/gfx --open` has the full documentation. The contracts that matter to callers:

**Units.** Positions and lengths are CSS pixels as `f32`, y downwards. A surface is created with a size in device pixels and a scale factor: one CSS pixel covers `scale` device pixels, so everything, text included, is drawn `scale` times larger. Measurement does not depend on the scale.

**Fonts.** The first family in the list that exists wins. `Font::new` knows the installed fonts. `Font::with_library` looks each name up in the library first and in the installed fonts second, before it goes on to the next name: `Ahem, sans-serif` and `NoSuchFont, Ahem` are both Ahem if the library has it, `Georgia, Ahem` is the installed Georgia, and a loaded family called `Arial` hides the installed one for that library only. Names ignore case and surrounding spaces. `serif`, `sans-serif` and `monospace` are Times New Roman, Arial and Consolas (Chrome's defaults on Windows); `cursive`, `fantasy`, `system-ui`, `ui-serif`, `ui-sans-serif`, `ui-monospace`, `emoji`, `math` and `fangsong` are mapped too. Generic names always mean installed fonts, even if a loaded font is called `serif`. Names GDI uses for single installed faces, such as `Arial Black` or `Segoe UI Light`, are found as well. If nothing matches, the font is Times New Roman rather than an error. Size 0 is allowed and measures and draws nothing.

**Loaded fonts.** `add_bytes` and `add_file` register every face in the file under the family name, weight and style the font gives itself, and return them; that family name is what to put in a `FontDesc`. `add_bytes_as` and `add_file_as` register the first face in the file under the name, weight and style the caller declares, and not under its own. The bytes are copied (a file is read whole and closed) into the process-wide [font cache](#font-cache), where libraries that add the same bytes share one copy; nothing is installed in Windows, and no other library, no `Font::new` and no other program sees the fonts. Within a family DirectWrite picks the face closest to the weight and style asked for and synthesises what is missing, as for installed fonts. Of two faces registered under the same family, weight and style, the one added last is used. A `Font` does not notice files added after it was made; make it again. A `Font` that got a loaded family stays usable after its file is removed and after the library is dropped. It keeps the files that were in the library when it was made, so a file's memory comes back when the library no longer has it and the last such `Font` is gone. More under [Loaded fonts](#loaded-fonts) below.

**Measuring.** `measure` shapes the run as it will be drawn: kerning, ligatures, right-to-left reordering, and the system font fallback, so text in any script gets glyphs whatever the family is, a loaded one included. `advances` has `text.chars().count() + 1` entries: `advances[i]` is the distance from the start of the run to the boundary before the `i`-th `char`, in reading order. The first is 0, the last equals `width`, and they never decrease, so the width of chars `i..j` is `advances[j] - advances[i]`. Chars that form one cluster (a letter with combining marks, a ligature) share the cluster's advance equally. Whitespace is measured as given. A tab or line break is measured, and drawn, as one space: breaking lines is the caller's job. The run's base direction is left to right.

**Upright text.** For vertical writing (CSS Writing Modes 3), `Surface::draw_text_upright(font, text, center_x, top, advance, baseline, color)` stands each character's glyphs in a cell `advance` long (their own advance height when `advance` is not positive), top to bottom from `top`, centred on `center_x`. The run is shaped as `draw_text` shapes it (fallback included), then each glyph is swapped for its vertical form where the face has one (`IDWriteFontFace1::GetVerticalGlyphVariants`, the OpenType `vert`/`vrt2` substitution: the ideographic comma and full stop, brackets, the long vowel mark). A vertical form, and any glyph of a face with a `vmtx` table, is placed by its vertical origin and advance height (`GetDesignGlyphMetrics` sideways, from `vmtx`/`VORG`, which DirectWrite synthesizes from the ascent and descent when they are missing); any other glyph has its baseline `baseline` below the top of its cell, where horizontal text centred in the cell would put it, so Ahem draws exactly its em boxes. `Font::upright_advances(text)` gives each character's advance height (0 after the first character of a cluster).

**Outlines.** `Font::outline(text, &options)` shapes the run as `measure` does (fallback, kerning, ligatures, bidi) plus the spacing, direction, stretch and features in `options`, and returns the glyphs as paths for a caller with its own rasteriser (the canvas fills and strokes them). `Font::shape` gives the same width and ink bounds without the outline. With default options the width equals `width(text)`. Letter spacing is added after every character, word spacing after U+0020, U+00A0 and U+1361. The outline comes from DirectWrite (`GetGlyphRunOutline`) unhinted and unsnapped; it is capped at `MAX_OUTLINE_COMMANDS` (2^20) commands. A run that needs more is returned cut short with `truncated` set.

**Drawing.** `draw_text` puts the left edge of the run at `x` and its baseline at `baseline`; the run covers `x .. x + width`. Direct2D moves the baseline to the nearest row of device pixels; horizontally the run is drawn where it was put. Text is anti-aliased in greyscale, and colour fonts (emoji) keep their colours. Shapes are anti-aliased, and exact when their edges fall on device pixels. `stroke_rect` and `draw_border` draw inside the rectangle, as CSS borders do. Clips are rectangles, nest by intersection, and snap to device pixels. `draw` leaves the clip stack as it found it, also when an item fails.

**Pixels.** `read_pixels`, `to_rgba`, `from_rgba` and PNG files use straight-alpha RGBA. Inside, surfaces and images are premultiplied BGRA, the format Direct2D draws from. Opaque pixels are exact in both directions; a translucent pixel's colour is rounded to what its alpha can represent.

**Picture memory.** A decoded picture takes four bytes a pixel whatever its file takes: a 4000 by 3000 photograph of 1.6 MB is 46 MB decoded. `decode_scaled` to the 800 by 600 it is shown at holds 2 MB and is quicker (30 ms against 43 ms; a JPEG is decoded at a half, a quarter or an eighth directly, other formats are scaled a few rows at a time, with colour premultiplied first so that transparent edges do not darken). Measured by `cargo run --release -p feather-viewer --example picture`.

**Errors.** No input panics. Bytes that are not an image, a truncated image, bytes that are not a font (`ErrorKind::BadFont`), a font file over `FontLibrary::MAX_BYTES` (`TooLarge`), a file that cannot be read (`Io`), a NaN coordinate, a zero-sized surface and a pop without a push all come back as an `Error`. A font that is refused leaves its library as it was.

**Threads.** `Font`, `FontLibrary`, `Surface` and `Image` are neither `Send` nor `Sync`: each belongs to the thread that made it. The first one made on a thread initialises COM there (single-threaded apartment; an existing initialisation in either mode is reused) and creates that thread's Direct2D and WIC factories. They are released, and COM balanced, when the last object on that thread is dropped. Several threads can each use the crate independently, and they share one font cache: the DirectWrite factory, the installed fonts and the loaded files are made once for the process, under one lock, and released with the last context of any thread. Do not keep these objects in a `thread_local!`: they would be dropped during thread exit, when COM must not be shut down.

**Presenting.** `present(hwnd, x, y)` copies the surface's device pixels one to one into the window's client area. The viewer should be DPI-aware, create the surface at the client size in physical pixels, and pass the window's scale factor (DPI / 96) as the surface's scale. Inside `WM_PAINT`, use `present_dc` with the `HDC` from `BeginPaint`, or call `ValidateRect` after `present`.

## Opacity groups

`push_opacity` / `pop_opacity` composite what is drawn between them as one
picture at the opacity (CSS Color 4 `opacity`, Compositing 1 source-over).
They do not use Direct2D layers: on the CPU render target every
`PushLayer` allocates a bitmap (the whole target with infinite content
bounds, even if nothing is drawn into it), all of them stay until the batch
is carried out, and Direct2D keeps that memory in a process-wide pool
afterwards. Measured on this machine at 1280x800: 100 empty layers took 408
MB; flushing after each pop did not help; 313 MB were still committed after
the render target and 237 MB after the factory had been released. A group
here is instead:

- **Lazy.** Pushing a group allocates nothing. A group into which nothing
  visible is drawn never gets a bitmap, and every drawing call whose
  bounds miss the current clip (and the surface) is skipped.
- **Sized to what can show.** When the first visible item arrives, the
  group gets a WIC bitmap and render target of its own covering the clips
  around it and the surface, cut further by an axis-aligned clip pushed
  first inside the group: its bounds. `feather-layout` puts such a clip in
  every group whose content has known bounds. The bitmap starts on a
  device pixel that is also a whole CSS pixel, because Direct2D snaps text
  to rows in CSS pixels; any other origin moves text by a pixel against
  text drawn on the surface itself.
- **Released at the pop**, after it is drawn into its parent (nearest
  neighbour, one to one) and the parent flushed. Nothing is pooled.
- **Skipped for one item.** The first item drawn into pending groups is
  held (as a closure owning its text layout or picture). If the group ends
  with only that item, it is drawn directly with the opacity on its brush
  or bitmap, under the clip and transform it was given: the same pixels up
  to rounding (at most 1 in 255 per channel, measured). Text that may come
  from a colour font (emoji and symbol ranges) is not held, since its
  layers overlap. Nested groups around one item multiply their opacities.
- **Within a budget.** The bitmaps alive at once may hold at most 64 MiB or
  twice the surface's pixels, whichever is more (`set_layer_budget`). A
  group that would go over it, or whose bitmap cannot be made, is drawn
  without one, its opacity applied to each item in it: exact where its
  items do not overlap, darker where they do. Painting never fails for it.

A read in the middle of a group (`read_pixels`, `save_png`, `present`)
composites the group as it is and starts its bitmap again empty, as
Direct2D layers did. `layer_stats()` reports what the groups cost.

Measured with `tests/layers.rs` (debug build): 3,000 nested groups, each
with two overlapping items and all on screen, then 3,000 sibling groups,
on a 1280x800 surface with a 32 MiB budget: 3,008 bitmaps, 2,992 groups
over budget, a peak of 31.3 MiB of group bitmaps, and the process's
private bytes 37 MB above where they started at the deepest point, 9 MB
after the paint. Before, 3,000 groups took 11 GB of commit.

In the viewer (release, `--window`, 1280x800, `tools/memory-baseline.ps1`):
`whatwg-parsing` (hundreds of faded boxes) peaked at 620 MB of working set
with layers and peaks at 39 MB now; `wikipedia-article` went from 79 to 56
MB peak; a page of 3,000 nested and 3,000 sibling faded boxes peaks at 100
MB and settles at 18 MB private.

## Loaded fonts

### Formats

DirectWrite parses the files and unpacks WOFF and WOFF2 itself; the crate contains no font parser. What was loaded, measured and drawn on this machine (Windows 11, build 26300):

| Format | File tried | Result |
| --- | --- | --- |
| TrueType (`.ttf`) | `Ahem.ttf`, `Lato-Bold.ttf`, `Lato-Medium.ttf`, Windows' `arial.ttf` | Loads. Arial loaded from its file draws pixel for pixel like the installed Arial. |
| OpenType with CFF outlines (`.otf`) | `adobe-fonts/CSSFWOrientationTest.otf` | Loads. Slow to start: see Cost. |
| TrueType collection (`.ttc`) | Windows' `cambria.ttc` | Loads, one face per font in it: Cambria and Cambria Math. |
| WOFF | `Revalia.woff` | Loads. |
| WOFF2 | `hasubi-mono/HasubiMono-Regular.woff2` | Loads. |
| Variable TrueType | Windows' `bahnschrift.ttf` | Loads as one face per named instance (15: weights 300, 350, 400, 600 and 700 in three widths). Weights 300, 400 and 700 draw pixel for pixel like the installed font. Values between the named instances cannot be asked for. |

Not tried: OpenType collections (`.otc`), CFF2 variable fonts, colour fonts loaded from bytes, bitmap-only fonts, Type 1, EOT.

Loading needs Windows 10 version 1703 or later (`IDWriteFactory5`). On an older Windows `FontLibrary::new` should fail and everything else work as before; there was no such machine to try it on.

A file is refused as `BadFont` if DirectWrite cannot read it, and also if any table listed in its table directory reaches past the end of the file. The second check is the crate's own (it reads the directory, never a table): DirectWrite reads tables when it first needs them, so by itself it accepts a font cut off inside a table it has not looked at yet. Ahem cut from 21,768 to 21,000 bytes loaded and drew.

### Ahem, as measured

```
cargo run -p feather-gfx --target-dir target/gfx --example ahem
```

loads `conformance/wpt-css2/fonts/Ahem.ttf` (or the file given as argument) and prints:

```
loaded "Ahem": weight 400, Normal, own name: true
measurement (CSS px)
     20 px: X 20.0  XXXX 80.0  space 20.0  p 20.0  É 20.0  ascent 16.0  descent 4.0  line gap 0.0  x-height 16.0
     25 px: X 25.0  XXXX 100.0  space 25.0  p 25.0  É 25.0  ascent 20.0  descent 5.0  line gap 0.0  x-height 20.0
     10 px: X 10.0  XXXX 40.0  space 10.0  p 10.0  É 10.0  ascent 8.0  descent 2.0  line gap 0.0  x-height 8.0
     16 px: X 16.0  XXXX 64.0  space 16.0  p 16.0  É 16.0  ascent 12.8  descent 3.2  line gap 0.0  x-height 12.8
     13 px: X 13.0  XXXX 52.0  space 13.0  p 13.0  É 13.0  ascent 10.4  descent 2.6  line gap 0.0  x-height 10.4
    100 px: X 100.0  XXXX 400.0  space 100.0  p 100.0  É 100.0  ascent 80.0  descent 20.0  line gap 0.0  x-height 80.0
  advances of "XpÉ X" at 20 px: [0.0, 20.0, 40.0, 60.0, 80.0, 100.0]
drawing at 20 px, em box at CSS (10, 10) to (30, 30), baseline at 26
  scale 1
        X: 400 pixels of the text colour, device (10, 10) to (30, 30); 0 soft pixels
        p: 80 pixels of the text colour, device (10, 26) to (30, 30); 0 soft pixels
        É: 320 pixels of the text colour, device (10, 10) to (30, 26); 0 soft pixels
    space: 0 pixels of the text colour, nowhere; 0 soft pixels
  scale 2
        X: 1600 pixels of the text colour, device (20, 20) to (60, 60); 0 soft pixels
        p: 320 pixels of the text colour, device (20, 52) to (60, 60); 0 soft pixels
        É: 1280 pixels of the text colour, device (20, 20) to (60, 52); 0 soft pixels
    space: 0 pixels of the text colour, nowhere; 0 soft pixels
  scale 1.5
        X: 900 pixels of the text colour, device (15, 15) to (45, 45); 0 soft pixels
        p: 180 pixels of the text colour, device (15, 39) to (45, 45); 0 soft pixels
        É: 720 pixels of the text colour, device (15, 15) to (45, 39); 0 soft pixels
    space: 0 pixels of the text colour, nowhere; 0 soft pixels
```

A soft pixel is one that is neither the text colour nor the background.

What makes it exact, and where it stops:

- **Measurement** is exact at any size: every character Ahem has is one em wide, and advances are whole multiples of the em with nothing accumulating (checked over a run of 1,600 characters and at every 5 px from 5 to 200). Ascent and descent are 0.8 and 0.2 em, computed in double precision so that 16 and 4 come out as exactly that.
- **Drawing** is exact when the edges of the em box are on device pixels: `x * scale` whole, and the font size times the scale a multiple of 5, so that the ascent is whole. Then a glyph is a box of the text colour and nothing else, on white and on a transparent surface, with no seam between neighbours. Checked at 10, 20, 25, 40 and 100 px at scales 1 and 2, and at 20 px at scale 3 as well.
- No rendering setting had to change for this. It is the same greyscale anti-aliasing with Direct2D's default rendering mode and grid fitting that draws all other text.
- Half a pixel to the right, the left and right columns of a square are half covered and drawn grey. Vertically nothing goes soft at a fractional position, because the baseline is snapped to a pixel row: the box moves by a whole pixel or not at all.
- At 16 px the ascent is 12.8 px and the top and bottom rows are soft. The Ahem documentation asks for sizes that are multiples of 5 px for this reason.
- Ahem has no apostrophe (U+0027); it comes from a fallback font and is not one em wide. So do all characters outside Ahem's character map.
- Asking for bold when only the regular Ahem is loaded gives DirectWrite's synthetic bold, which is 1/50 em wider per character (20.4 px at 20 px). Tests that use `font-weight: bold` with Ahem would be off by that; register Ahem a second time with `FaceOverride::new("Ahem").weight(700)` to get the plain boxes at bold too.

### Limits

- One font per `Font`: the first family in the list that exists. Characters it lacks go to Windows' font fallback, which uses installed fonts. They do not go to the next family in the list, loaded or not.
- A loaded face is found by the family name `add_*` reported, which is DirectWrite's: `Lato-Medium.ttf` is family `Lato` at weight 500, and asking for `Lato Medium` does not find it.
- An override registers only the first face of a collection, and always with normal width.
- Width (`font-stretch`) is neither reported nor selectable. A file with condensed faces reports several faces that look alike in a `LoadedFace` (Bahnschrift: each weight three times), and a `Font` gets the one of normal width.
- `unicode-range`, `font-display`, `local()`, `font-stretch`, feature and variation descriptors are not here. Fetching the file and reading the `@font-face` rule are the caller's job.
- A `Font` keeps every file of its library at the time it was made, not only the one it uses.
- Two libraries share a file only if its bytes are the same. The same font served as WOFF2 by one site and as TrueType by another is held twice.
- Files over 256 MiB (`FontLibrary::MAX_BYTES`), given or unpacked, are refused. `add_file` reads the whole file into memory first.

## Font cache

One cache for the process holds everything about fonts that does not belong to a single page, so that a second page, a second tab or a second thread does not pay for it again (`native/cache.cpp`).

- **One DirectWrite factory**, with the installed font collection and the GDI name lookup, made with the first context of any thread and released with the last.
- **Loaded files by content.** A file is known by the SHA-256 of its bytes (Windows' BCrypt), their length and the library's partition. Libraries, and pages, that add the same bytes hold one copy, parsed once. `FontLibrary::set_partition` keeps libraries apart: give each origin its own and no page can tell from the cache what another loaded. DirectWrite reads the files through the crate's own loader, in place, so no second copy is made for it.
- **WOFF and WOFF2 stay packed** until text is shaped with them. They are unpacked once then, and only the unpacked copy is kept. A page that declares twenty faces and draws with three holds three unpacked.
- **Unused files stay** for the next page while together they are within the budget, 8 MiB (`set_font_cache_budget`), least recently used out first. `trim_font_cache()` lets every unused one go.
- **Library snapshots.** Libraries whose files are the same share one DirectWrite collection.
- **Faces and text formats.** A `Font` is the shared entry for its families, weight, style and size, so the same description on two pages is matched once. Entries of installed fonts stay when unused, up to 128 faces and 256 sizes; those of loaded fonts go with their last `Font`, so that the library's files can go too.
- `font_cache_stats()` reports files, bytes, unused bytes, unpacked bytes, hits, misses and evictions of each table.

**The glyph cache.** Direct2D keeps the glyphs it has rasterised, and what it needs to draw them, in its factory, and gives that memory back only with the factory: nothing else shrinks it. It was most of what a page's fonts cost: 1.7 to 2.1 MB of the 2.1 to 2.5 MB that letting go of a Wikipedia or Hacker News page's fonts gave back, and 16 to 21 MB for a page of large headings in a probe. So at the end of a drawing that drew text, a context moves its surfaces to a new factory, and the old cache goes with the old one, when the factory is 2 seconds old, or at once when what carrying out the drawing (`EndDraw`, `Flush`) added to the process's private bytes passes the budget, 4 MiB by default (`set_default_glyph_budget`, `Context::set_glyph_budget`; 0 turns all of this off). A page that was drawn and is now only read holds no glyphs; one that is redrawn all the time (scrolling, an animation) draws one frame in 2 seconds with a cold cache, which took 8 to 9 ms instead of 4.3 ms for 44 lines of text in eight fonts. A page drawn again within 2 seconds of a new factory keeps its glyphs until its next drawing after that, so a caller that knows the page has gone idle (a background tab) can call `Context::trim_glyph_cache` to let go at once. `Context::glyph_stats` reports the estimate, the budget and how many factories have been started. The private bytes are an estimate: the heap reuses memory it already has, so it counts less than Direct2D keeps (184 KB counted for Hacker News, which gave back 1.7 MB), and other threads allocate meanwhile. Counting the heap exactly with `HeapSummary` was tried and dropped: it walks every block, 15 µs a call on a small heap and 5 ms with 300,000 blocks.

## Supported

- Text in any script through DirectWrite shaping and system font fallback; bidirectional text within a run; colour emoji; synthesised bold and italic.
- Fonts loaded from files or bytes into a caller-owned library: TrueType, OpenType/CFF, TrueType collections, WOFF, WOFF2, named instances of variable fonts; under their own names or under declared ones.
- Filled rectangles, inner strokes, per-side solid borders with mitred corners, rectangular clips, images scaled with bilinear or nearest-neighbour (`ImageInterpolation::Nearest` / `Sampling::Nearest`) filtering, all with alpha.
- Rounded rectangles, borders and clips, arbitrary Direct2D vector clip paths (`push_clip_path` / `pop_clip_path` with `MoveTo`, `LineTo`, `CubicTo`, `QuadTo`, `Close` and `NonZero` / `EvenOdd` fill rules), linear and radial gradients, outer and inset box shadows, 2D affine transforms, opacity groups that cost memory only for what shows ([Opacity groups](#opacity-groups)), and CSS Filter Effects Level 1 primitives (`FilterOp`, `apply_filters_rgba`, and `Surface::push_filter_layer` / `pop_filter_layer`).
- Hard colour stops (two stops at one position) in linear gradients along x or y, under a transform that keeps axes, are whole pixels as in browsers: Direct2D draws a gradient from a texture and blurs such a stop over part of a pixel, so the gradient is drawn as bands cut at its hard stops, each edge snapped to a device pixel (halves up), each band through an aliased clip with only the stops between its edges. Gradients without a hard stop, repeating ones and slanted ones are drawn as before (2026-11-30: the six `table-cell-align` and four `table-cell-valign` writing-modes tests lost only to this; css-backgrounds unchanged).
- Image decoding by whatever WIC codecs are installed: PNG, JPEG, GIF (first frame) and BMP always; WebP when its codec is present (it is on this Windows 11 machine; the test prints which case it saw). ICO and TIFF are built into WIC, and AVIF, HEIF and JPEG XL have installable codecs; none of those is tested here.
- Reading back RGBA, writing PNG to disk, zero-disk in-memory WIC PNG and JPEG encoding (`Surface::encode_png`, `Surface::encode_jpeg`, `encode_rgba_png`, `encode_rgba_jpeg` via `SHCreateMemStream` — safe inside AppContainer sandboxes), copying to a window or any GDI device context.
- Scale factors from above 0 to 64; surfaces up to 16384 pixels a side; images up to 2^27 pixels.

## Not supported

Drawing:

- Dashed, dotted or double borders (layout draws them as pieces), stroked arbitrary paths, blend modes.
- GPU rendering. The surface is rasterised on the CPU into system memory and copied to the window with GDI, whole surface at a time, unscaled, without vsync.
- High-quality downscaling. Images are filtered bilinearly, which aliases when shrinking by more than about two.
- Subpixel (ClearType) text. Greyscale only, because a surface may be transparent.

Text:

- Per-character fallback through the family list, and the other limits of loaded fonts listed above.
- In `measure` and `draw_text`: `letter-spacing`, `word-spacing`, font features, `font-stretch`, small caps, a right-to-left base direction (`Font::shape` and `Font::outline` have all of these). Font variations. Vertical text other than upright characters (`draw_text_upright`; sideways runs are horizontal text under a transform), and vertical kerning and alternates (`vkrn`, `valt`).
- Language-specific fallback: the locale is fixed to `en-us`, so Han characters get the system's default CJK font whatever the page's `lang` is.
- Text decorations: the metrics give their position and thickness; draw them with `fill_rect`.
- Positions inside a cluster are an equal split, not the font's caret positions.
- A cache of shaped runs: every `measure` and `draw_text` builds a DirectWrite layout (cost below).

Images:

- Animation (only the first frame), incremental decoding, and showing the decoded part of a truncated file: a file cut short is an error.
- EXIF orientation, ICC colour profiles. Gamma and colour chunks are handled however the Windows codec handles them.
- A GIF first frame smaller than the logical screen is returned at its own size, not composed onto the screen.
- SVG.

## Tests

```
cargo test -p feather-gfx --target-dir target/gfx
```

`tests/cache.rs` covers the font cache: a second page with the same installed fonts and the same web font reusing the first page's file, faces and formats (hits and no new files); 50 libraries adding the same 637 KiB font holding one copy, parsed once; a WOFF2 file holding its packed size until text is shaped with it, unpacked once however often it is measured, and only the unpacked copy kept after; two partitions not sharing a file; four threads loading and measuring the same fonts at once; and 120 fonts drawn in six batches starting new factories and keeping the estimate within the budget, after which 20 more drawings of the same text keep the factory; and drawing after a new factory staying exact.

`tests/layers.rs` covers opacity groups: a group's bitmap lining up with the surface at scales 1, 1.25, 1.5, 2 and 3 (within the one-level rounding of its 8-bit bitmap); overlapping items compositing as one; one item per group drawing without a bitmap and within one level of the bitmap result, for a rectangle, text and a border; nested groups of one item multiplying; nested groups with overlap compositing inside out; 500 groups below the surface and one inside an empty clip getting no bitmap; a bounding clip sizing the bitmap, at scale 1 and 2; content drawn after the bounding clip ended still showing; a read in the middle of a group; groups over budget still drawing; and 3,000 nested plus 3,000 sibling groups keeping the bitmaps within the budget and the process's private bytes within the budget plus 64 MB.

`tests/outline.rs` covers `Font::shape` and `Font::outline`: an Ahem `X` being exactly its em box, as path and as ink bounds; runs laid glyph after glyph; spaces with width and no ink; empty text and size 0; letter and word spacing, alone, together and negative, as exact Ahem widths; a right-to-left run within its width; `kern` off widening `AVAVAV`; `liga` off; condensed Bahnschrift narrower; fallback Chinese getting outlines; too many features and NaN spacing refused; and a long run staying under the command cap with the same width as `width`.

`tests/vertical.rs` covers upright text: the ideographic comma taking its vertical form (upper right of its cell instead of lower left) within its cell; the advance heights of CJK characters being one em and a combining mark sharing its base's cell; Ahem's upright `X`s being exact em boxes one under the other, with and without a given advance; NaN and infinite positions refused, and a long mixed run with emoji and marks drawn and measured; size 0 drawing nothing.

`tests/deferred.rs` covers deferred pictures and surfaces without pixels: a deferred image drawn on a probe surface is only marked, made once when drawn for real and then kept, released for every handle and made again when read; one whose source fails draws nothing; a surface gives back and remakes its bitmap (not while a clip is pushed); and `Sampling::Nearest` keeps a 2-pixel picture enlarged 20 times sharp where bilinear filtering blends.

`tests/l5b.rs` covers in-memory PNG/JPEG encoding (`Surface::encode_png`, `Surface::encode_jpeg`, `encode_rgba_png`, `encode_rgba_jpeg` round-trips, magic bytes, JPEG quality clamping and compression ratio, non-4-aligned row strides, and hostile/probe rejections), `ImageInterpolation::Nearest` vs `Linear` crisp-block verification, `Surface::push_clip_path` / `pop_clip_path` (triangles, 5-pointed star `EvenOdd` vs `NonZero` winding rules, `CubicTo` / `QuadTo`, nested opacity/transform/mid-read preservation, empty/degenerate paths, command-cap and NaN rejections, and display-list unwinding), and every CSS Filter Effects Level 1 primitive (`Grayscale`, `Invert`, `Brightness`, `Contrast`, `Sepia`, `HueRotate`, `Saturate`, `Opacity`, premultiplied `Blur`, and `DropShadow`) both via `apply_filters_rgba` and natively on `Surface::push_filter_layer` / `pop_filter_layer` (at 1x and 2x scale, nested, transformed, clipped, culled, and unwound on error).

`tests/pixels.rs` draws off-screen and probes pixels; there are no stored reference images, so results do not depend on this machine's exact anti-aliasing. It covers: fill colour inside and background outside; the scale factor; alpha blending; nested clips, and clips kept across a read; inner strokes; hard gradient stops whole pixels in both directions along x, along y at scale 2 beside a smooth part, and a slanted gradient left to Direct2D; per-side borders including the corner diagonals; `WWWW` wider than `iiii`; advances that start at 0, never decrease and end at the width, for Latin, combining marks, emoji, Chinese, Arabic, Hebrew and control characters; bold at least as wide as regular; whitespace measured as given; text that changes pixels inside its measured box and none outside, at 1x and 2x; fallback for Chinese, Arabic, Japanese, Hindi and Korean (two different characters must draw differently, which a missing-glyph box would not); colour emoji; decoding each fixture format; about 2,900 truncated or corrupted image files that must decode or fail cleanly, and a 64-byte bitmap that claims 20000 x 20000 pixels; a PNG written by a surface decoding back to identical pixels, translucent ones included; display list against direct calls; presenting into a window that is never shown, and into a memory device context whose pixels are read back; several threads; memory returned after 200 surfaces and images are dropped. Two unit tests in `src/text.rs` call the C ABI directly with what `&str` cannot hold: bytes that are not UTF-8 (measured as U+FFFD, one per byte) and an advance buffer shorter than the text.

`tests/fonts.rs` covers loaded fonts, and unlike `pixels.rs` most of its checks compare every pixel of a surface with the picture it must be, because that is how the reference tests that use Ahem are judged. It covers: Ahem's name, weight and style as reported; each format in the table above loading, being found by the name it reports, measuring and drawing; Ahem's widths, advances, ascent and descent as exact numbers; `X`, `p`, `É` and space as exact boxes at scales 1, 2 and 3 on white and on transparent; runs without seams or fringe at five sizes and two scales; the same glyph half a pixel off being grey, so the exact checks can fail; a loaded Arial against the installed one, pixel for pixel; a variable font's instances against the installed ones; the family search order, case and spaces in names, generic names; a loaded family hiding an installed one for its library only; overrides of name, weight and style, and what synthetic bold and italic do to Ahem; Ahem registered a second time as its own bold face staying exact at bold; the later of two alike faces winning; two libraries, and a library on another thread, not seeing each other's fonts; system fallback for Chinese, Arabic and Korean next to exact Ahem boxes; a `Font` that outlives its library and its removed file; one name reloaded 1,200 times with three different fonts always measuring as the last one; memory returned after 100 fonts are loaded and dropped, three ways; no bytes, text, a PNG, random bytes, a font signature followed by noise, Ahem cut at every 1,000th byte and two bytes before its end, CFF, WOFF and WOFF2 files cut at every 1,000th byte, a buffer one byte over the size limit and a missing file, all errors; and about 5,600 fonts with flipped bytes that must each be refused or else measure and draw without a crash. A unit test in `src/library.rs` calls the C ABI directly with what the wrapper never passes: an unknown style, a face that does not exist, null pointers.

The font tests read `conformance/wpt-css2/fonts` (fetched by `node conformance/fetch.mjs`; a missing file fails the test with that hint) and `cambria.ttc`, `arial.ttf` and `bahnschrift.ttf` from the Windows fonts folder. No font is installed and none is written anywhere.

The image fixtures in `tests/data` are 16x16 files of 76 to 822 bytes written by `tests/data/make_fixtures.py` (Pillow). The tests do not run the script.

The tests assume the fonts every Windows installation has (Times New Roman, Arial, Consolas, Georgia, Cambria, Bahnschrift, Segoe UI and the system fallback fonts for the scripts above).

Some lines in the test output are written to stderr by Windows' own decoders when the tests feed them damaged files: `Corrupt JPEG data: ...` by the JPEG codec, and `offset fail; src_offset ...`, `Cannot have just one of glyf/loca` and `Implausible compression ratio ...` by the WOFF2 unpacker. They are not failures.

`present` cannot be checked by eye in a test, since no window may be shown. The test verifies that presenting into a hidden window succeeds and leaves it hidden, and verifies the pixels through `present_dc` into a memory device context, which is the same code after the `GetDC` call.

## Cost

Measured on this machine (Windows 11, x64) with

```
cargo run -p feather-gfx --target-dir target/gfx --release --example cost
```

which prints the growth of the process's private bytes around each step, and average times. Other builds were running at the time, so the times are on the slow side. Installed font files do not show up here: Windows maps them into the process shared. Loaded fonts do: their bytes are private memory.

| What | Memory |
| --- | --- |
| One `Font` | 0.7 KiB (average over 1,000 sizes of one family), and nothing more after measuring with it |
| The first `Font` on a thread, in addition | about 32 KiB, about 60 KiB at its first measurement, and 70 to 240 KiB the first time text needs a fallback font |
| An empty `FontLibrary` | nothing measurable |
| One loaded font, the first time the process sees its bytes | the size of its file (WOFF and WOFF2: packed until text is shaped with it, then unpacked instead) plus 5 to 50 KiB; up to 40 KiB more once text has been measured with it |
| The same bytes added by another library | 2 to 16 KiB: one file, one parse. Averages over 50 libraries adding one file: `Ahem.ttf` (21.3 KiB) 2.6 KiB, `CSSFWOrientationTest.otf` (CFF, 33.2 KiB) 1.6 KiB, `HasubiMono-Regular.woff2` (25.8 KiB) 2.4 KiB, `Lato-Medium.ttf` (622.1 KiB) 16.3 KiB |
| One `Surface` | its pixels, `width * height * 4` bytes, plus 40 to 120 KiB: 3.5 MiB at 1280x720, 8.0 MiB at 1920x1080 |
| The first `Surface` on a thread, in addition | about 1.5 MiB when created and 0.7 MiB at its first drawing (Direct2D's software rasteriser and glyph cache) |
| One `Image` | its pixels, `width * height * 4` bytes, plus about 10 KiB. Drawing it adds 8 KiB, not a copy: Direct2D reads the image's own memory. |
| The per-thread context | about 290 KiB (COM and the three factories; the DirectWrite one is the process's, made with the first context) |

The ranges for loaded fonts are wide because the numbers are differences of the process's private bytes, and the allocator reuses what an earlier step freed. A loaded font's memory comes back when it is dropped and the font cache lets go of the file (`trim_font_cache`, or when the unused files pass their budget). `tests/fonts.rs` loads 100 distinct copies of the 637,068-byte `Lato-Medium.ttf` (each with 8 more bytes at the end, so that the cache cannot share them), measures and draws with each, and prints what it saw; over several runs: 100 copies alive at once held 62 to 70 MB, and 0 to 5 MB were left after dropping them, whether they were 100 libraries or 100 files removed from one; 100 copies loaded, used and dropped one after another grew the process by 0 to 0.3 MB. What is left did not grow with the number of fonts in a one-off run of 2,000, where it was 2 to 6 MB; no test keeps that run.

| Call | Time |
| --- | --- |
| `measure`, a 56-character Latin line | 13 µs |
| `width`, the same line | 14 µs: the advances are free, the cost is DirectWrite building the layout |
| `measure`, one 4-letter word | 5 µs |
| `measure`, 11 Chinese characters through a fallback font | 33 µs |
| Drawing a 1280x720 page: 40 such lines, 40 rectangles, one 1000x1000 image scaled to half | about 1.3 ms |
| `read_pixels` at 1280x720 | 1.2 ms |
| `FontLibrary::new` and `add_bytes` of Ahem (21 KiB TrueType), the first time | 55 µs (measured before the font cache, which adds hashing at about 0.5 ms a MB) |
| ... its first `Font` and first measurement | 0.1 ms |
| ... of a 622 KiB TrueType font | 0.3 ms (measured before the font cache), plus about 0.3 ms of hashing, then 0.8 to 1.6 ms for the first `Font` and measurement |
| ... of a 26 KiB WOFF2 font | 0.55 to 0.6 ms, then 0.15 ms |
| ... of a 33 KiB OpenType/CFF font | 5 to 6 ms, then 10 ms for the first `Font` and measurement |
| The same bytes again, in another library (averages over 50) | Ahem 11 µs, the CFF font 16 µs, the WOFF2 font 13 µs, Lato 294 µs (hashing); then 90 to 140 µs for the first `Font` and measurement |
| Each further `Font::with_library` for a family already used | 1.5 µs |

So measuring 1,000 lines of text costs about 13 ms. A layout that measures word by word should keep the widths it has seen per font and word.

A test runner that loads Ahem for every test pays about 0.2 ms each time if a `Context` is held, and about 7 ms more if nothing else of the crate is alive on the thread, because the last object dropped takes the factories with it. Keep one library with Ahem, or at least a `Context`, for the whole run.

`cargo run -p feather-gfx --target-dir target/gfx --example sample -- out.png 1.5` draws a page with every kind of display item, in several scripts, to a PNG at the given scale factor, for looking at what the tests can only probe.

## Layout of the crate

| Path | Holds |
| --- | --- |
| `native/feather_gfx.h` | The C ABI, with each function's contract. |
| `native/common.h` | Internal: context and object structs, error macros, UTF-8 decoding. |
| `native/context.cpp` | COM, the thread's Direct2D and WIC factories, the glyph budget, error reporting. |
| `native/cache.cpp` | The process-wide font cache: the DirectWrite factory, files by content, the file loader and streams, shared faces and text formats. |
| `native/text.cpp` | Font matching in library and system, metrics, measurement. |
| `native/fonts.cpp` | Font libraries: their files, overrides, removal, snapshots. |
| `native/outline.cpp` | Shaped runs with spacing, direction, stretch and features; glyph outlines through a geometry sink. |
| `native/upright.cpp` | Upright glyphs of vertical text: glyph runs collected from a layout, their vertical forms and vertical metrics. |
| `native/surface.cpp` | Surfaces, drawing, PNG, presenting. |
| `native/image.cpp` | Decoding, pixel format conversion. |
| `src/ffi.rs` | The same ABI declared for Rust. Every `unsafe` block in the crate is a call into it. |
| `src/library.rs` | `FontLibrary` and the types that go with it. |
| `src/cache.rs` | Font and glyph cache statistics and budgets. |
| `src/outline.rs` | `Font::shape`, `Font::outline` and their types. |
| `src/*.rs` | The rest of the safe API. |
| `examples/ahem.rs` | Prints the Ahem measurements and pixel checks shown above. |
| `examples/cost.rs`, `examples/sample.rs` | The cost figures above; a page to look at. |
| `build.rs` | Compiles `native/` with the `cc` crate: MSVC, C++20, `/W4`, no warnings. |

On the C++ side every `HRESULT` is checked and mapped to a status code, and every entry point catches all exceptions, so none crosses the ABI. `fg_last_hresult()` gives the `HRESULT` behind the last failure on the thread.
