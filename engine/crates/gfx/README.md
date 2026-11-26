# feather-gfx

Provides Windows text shaping, web-font loading, image decoding, and 2D drawing through a safe Rust API over DirectWrite, Direct2D, WIC, and GDI. In the engine pipeline ([`docs/ARCHITECTURE.md`](../../docs/ARCHITECTURE.md)), `crates/style` and `crates/layout` call it to measure fonts and text, and `crates/viewer` uses it to decode images, paint display lists to a `Surface`, and present to a window or PNG.

This diagram shows the split between the safe Rust wrapper, the 35-function C ABI, and the C++ layer over Windows graphics and imaging APIs.

```mermaid
flowchart TD
    classDef win fill:#fde8e8,stroke:#c53030,color:#1a202c

    callers["Layout and viewer<br/>crates/layout and crates/viewer"] --> rust["Safe Rust wrappers<br/>src/text.rs, surface.rs, image.rs, library.rs"]
    rust --> abi["C ABI boundary<br/>src/ffi.rs and native/feather_gfx.h"]
    abi --> dwrite["Fonts and text shaping<br/>native/text.cpp and fonts.cpp - DirectWrite"]
    abi --> d2d["Surfaces and 2D drawing<br/>native/surface.cpp - Direct2D and GDI"]
    abi --> wic["Image decode and PNG save<br/>native/image.cpp - WIC"]
    dwrite --> ctx["Per-thread COM factories<br/>native/context.cpp"]
    d2d --> ctx
    wic --> ctx

    class dwrite,d2d,wic,ctx win
```

The Feather engine's platform graphics layer: text measurement and drawing on Windows.

Shaping, rasterisation, fonts and image codecs all come from Windows. DirectWrite lays out and measures text and reads font files, Direct2D draws, and the Windows Imaging Component (WIC) decodes and encodes images. The calls are C++ (`native/`, about 2,100 lines with the headers) behind a C ABI of 33 functions (`native/feather_gfx.h`). The Rust crate (about 1,800 lines) is the safe wrapper over it and has no dependencies besides the `cc` build dependency.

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
| `Font` | A font at a size. `Clone` is a reference-count bump. | `new(&desc)`, `with_library(&desc, &library)`, `metrics()`, `measure(text)`, `width(text)`, `family()`, `size()`, `desc()` |
| `FontMetrics` | `ascent`, `descent`, `line_gap`, `x_height`, `cap_height`, underline and strikethrough offset and thickness. All in px. | |
| `TextMetrics` | `width`, and `advances`: one entry per character boundary. | |
| `FontLibrary` | A set of fonts loaded from files or bytes, owned by the caller: one per document, or one for the test fonts. | `new()`, `add_bytes(&bytes)`, `add_file(path)`, `add_bytes_as(&bytes, &face)`, `add_file_as(path, &face)`, `remove(source)`, `MAX_BYTES` |
| `LoadedFace` | One face that an `add_*` call registered: `source`, `family`, `weight`, `style`, and `own_name` (whether those are the font's own or an override's). | |
| `FaceOverride` | The family name, weight and style to register a font under instead of its own, as an `@font-face` rule declares them. | `new(family)`, `.weight(700)`, `.style(FontStyle::Italic)` |
| `FontStyle` | `Normal`, `Oblique`, `Italic`. | |
| `FontSourceId` | Names one added file within its library, for `remove`. | |
| `Surface` | An off-screen bitmap. | `new(w, h, scale)`, `clear`, `fill_rect`, `stroke_rect`, `draw_border`, `draw_text`, `draw_image`, `push_clip`, `pop_clip`, `draw(&[DisplayItem])`, `read_pixels`, `save_png`, `present(hwnd, x, y)`, `present_dc(hdc, x, y)` |
| `DisplayItem<'a>` | One drawing command: `Clear`, `FillRect`, `StrokeRect`, `Border`, `Text`, `Image`, `PushClip`, `PopClip`. Borrows its font, text and image. | |
| `Image` | Decoded pixels, ready to draw. `Clone` is a reference-count bump. | `decode(bytes)`, `probe(bytes)` (the size, from the header, nothing decoded), `decode_scaled(bytes, w, h)` (decoded at the size it will be shown, never larger than the file), `from_rgba(w, h, &rgba)`, `width()`, `height()`, `to_rgba()` |
| `Color` | `r, g, b, a` as `u8`, sRGB, straight alpha. | `rgb`, `rgba`, `BLACK`, `WHITE`, `TRANSPARENT` |
| `Rect` | `x, y, width, height` as `f32`. | `new` |
| `Sides<T>` | `top, right, bottom, left`, for border widths and colours. | `new`, `all` |
| `Error`, `ErrorKind` | Every fallible call returns `Result<T, Error>`: a kind to match on plus the Windows `HRESULT`. | `kind()`, `hresult()` |
| `Context` | Optional: keeps a thread's factories alive between objects. | `acquire()` |

`cargo doc -p feather-gfx --target-dir target/gfx --open` has the full documentation. The contracts that matter to callers:

**Units.** Positions and lengths are CSS pixels as `f32`, y downwards. A surface is created with a size in device pixels and a scale factor: one CSS pixel covers `scale` device pixels, so everything, text included, is drawn `scale` times larger. Measurement does not depend on the scale.

**Fonts.** The first family in the list that exists wins. `Font::new` knows the installed fonts. `Font::with_library` looks each name up in the library first and in the installed fonts second, before it goes on to the next name: `Ahem, sans-serif` and `NoSuchFont, Ahem` are both Ahem if the library has it, `Georgia, Ahem` is the installed Georgia, and a loaded family called `Arial` hides the installed one for that library only. Names ignore case and surrounding spaces. `serif`, `sans-serif` and `monospace` are Times New Roman, Arial and Consolas (Chrome's defaults on Windows); `cursive`, `fantasy`, `system-ui`, `ui-serif`, `ui-sans-serif`, `ui-monospace`, `emoji`, `math` and `fangsong` are mapped too. Generic names always mean installed fonts, even if a loaded font is called `serif`. Names GDI uses for single installed faces, such as `Arial Black` or `Segoe UI Light`, are found as well. If nothing matches, the font is Times New Roman rather than an error. Size 0 is allowed and measures and draws nothing.

**Loaded fonts.** `add_bytes` and `add_file` register every face in the file under the family name, weight and style the font gives itself, and return them; that family name is what to put in a `FontDesc`. `add_bytes_as` and `add_file_as` register the first face in the file under the name, weight and style the caller declares, and not under its own. The bytes are copied (a file is read whole and closed), nothing is installed in Windows, and no other library, no `Font::new` and no other program sees the fonts. Within a family DirectWrite picks the face closest to the weight and style asked for and synthesises what is missing, as for installed fonts. Of two faces registered under the same family, weight and style, the one added last is used. A `Font` does not notice files added after it was made; make it again. A `Font` that got a loaded family stays usable after its file is removed and after the library is dropped. It keeps the files that were in the library when it was made, so a file's memory comes back when the library no longer has it and the last such `Font` is gone. More under [Loaded fonts](#loaded-fonts) below.

**Measuring.** `measure` shapes the run as it will be drawn: kerning, ligatures, right-to-left reordering, and the system font fallback, so text in any script gets glyphs whatever the family is, a loaded one included. `advances` has `text.chars().count() + 1` entries: `advances[i]` is the distance from the start of the run to the boundary before the `i`-th `char`, in reading order. The first is 0, the last equals `width`, and they never decrease, so the width of chars `i..j` is `advances[j] - advances[i]`. Chars that form one cluster (a letter with combining marks, a ligature) share the cluster's advance equally. Whitespace is measured as given. A tab or line break is measured, and drawn, as one space: breaking lines is the caller's job. The run's base direction is left to right.

**Drawing.** `draw_text` puts the left edge of the run at `x` and its baseline at `baseline`; the run covers `x .. x + width`. Direct2D moves the baseline to the nearest row of device pixels; horizontally the run is drawn where it was put. Text is anti-aliased in greyscale, and colour fonts (emoji) keep their colours. Shapes are anti-aliased, and exact when their edges fall on device pixels. `stroke_rect` and `draw_border` draw inside the rectangle, as CSS borders do. Clips are rectangles, nest by intersection, and snap to device pixels. `draw` leaves the clip stack as it found it, also when an item fails.

**Pixels.** `read_pixels`, `to_rgba`, `from_rgba` and PNG files use straight-alpha RGBA. Inside, surfaces and images are premultiplied BGRA, the format Direct2D draws from. Opaque pixels are exact in both directions; a translucent pixel's colour is rounded to what its alpha can represent.

**Picture memory.** A decoded picture takes four bytes a pixel whatever its file takes: a 4000 by 3000 photograph of 1.6 MB is 46 MB decoded. `decode_scaled` to the 800 by 600 it is shown at holds 2 MB and is quicker (30 ms against 43 ms; a JPEG is decoded at a half, a quarter or an eighth directly, other formats are scaled a few rows at a time, with colour premultiplied first so that transparent edges do not darken). Measured by `cargo run --release -p feather-viewer --example picture`.

**Errors.** No input panics. Bytes that are not an image, a truncated image, bytes that are not a font (`ErrorKind::BadFont`), a font file over `FontLibrary::MAX_BYTES` (`TooLarge`), a file that cannot be read (`Io`), a NaN coordinate, a zero-sized surface and a pop without a push all come back as an `Error`. A font that is refused leaves its library as it was.

**Threads.** Single-threaded. `Font`, `FontLibrary`, `Surface` and `Image` are neither `Send` nor `Sync`. The first one made on a thread initialises COM there (single-threaded apartment; an existing initialisation in either mode is reused) and creates the factories. They are released, and COM balanced, when the last object on that thread is dropped. Several threads can each use the crate independently. Do not keep these objects in a `thread_local!`: they would be dropped during thread exit, when COM must not be shut down.

**Presenting.** `present(hwnd, x, y)` copies the surface's device pixels one to one into the window's client area. The viewer should be DPI-aware, create the surface at the client size in physical pixels, and pass the window's scale factor (DPI / 96) as the surface's scale. Inside `WM_PAINT`, use `present_dc` with the `HDC` from `BeginPaint`, or call `ValidateRect` after `present`.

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
- Files over 256 MiB (`FontLibrary::MAX_BYTES`), given or unpacked, are refused. `add_file` reads the whole file into memory first.

## Supported

- Text in any script through DirectWrite shaping and system font fallback; bidirectional text within a run; colour emoji; synthesised bold and italic.
- Fonts loaded from files or bytes into a caller-owned library: TrueType, OpenType/CFF, TrueType collections, WOFF, WOFF2, named instances of variable fonts; under their own names or under declared ones.
- Filled rectangles, inner strokes, per-side solid borders with mitred corners, rectangular clips, images scaled with bilinear filtering, all with alpha.
- Image decoding by whatever WIC codecs are installed: PNG, JPEG, GIF (first frame) and BMP always; WebP when its codec is present (it is on this Windows 11 machine; the test prints which case it saw). ICO and TIFF are built into WIC, and AVIF, HEIF and JPEG XL have installable codecs; none of those is tested here.
- Reading back RGBA, writing PNG, copying to a window or any GDI device context.
- Scale factors from above 0 to 64; surfaces up to 16384 pixels a side; images up to 2^27 pixels.

## Not supported

Drawing:

- Rounded corners, gradients, shadows, dashed, dotted or double borders, lines and paths, transforms, non-rectangular clips, opacity groups, blend modes.
- GPU rendering. The surface is rasterised on the CPU into system memory and copied to the window with GDI, whole surface at a time, unscaled, without vsync.
- High-quality downscaling. Images are filtered bilinearly, which aliases when shrinking by more than about two.
- Subpixel (ClearType) text. Greyscale only, because a surface may be transparent.

Text:

- Per-character fallback through the family list, and the other limits of loaded fonts listed above.
- `letter-spacing`, `word-spacing`, font features and variations, `font-stretch`, small caps, vertical text, a right-to-left base direction for a run.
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

`tests/pixels.rs` draws off-screen and probes pixels; there are no stored reference images, so results do not depend on this machine's exact anti-aliasing. It covers: fill colour inside and background outside; the scale factor; alpha blending; nested clips, and clips kept across a read; inner strokes; per-side borders including the corner diagonals; `WWWW` wider than `iiii`; advances that start at 0, never decrease and end at the width, for Latin, combining marks, emoji, Chinese, Arabic, Hebrew and control characters; bold at least as wide as regular; whitespace measured as given; text that changes pixels inside its measured box and none outside, at 1x and 2x; fallback for Chinese, Arabic, Japanese, Hindi and Korean (two different characters must draw differently, which a missing-glyph box would not); colour emoji; decoding each fixture format; about 2,900 truncated or corrupted image files that must decode or fail cleanly, and a 64-byte bitmap that claims 20000 x 20000 pixels; a PNG written by a surface decoding back to identical pixels, translucent ones included; display list against direct calls; presenting into a window that is never shown, and into a memory device context whose pixels are read back; several threads; memory returned after 200 surfaces and images are dropped. Two unit tests in `src/text.rs` call the C ABI directly with what `&str` cannot hold: bytes that are not UTF-8 (measured as U+FFFD, one per byte) and an advance buffer shorter than the text.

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
| One loaded font | the size of its file, unpacked if it is WOFF or WOFF2, plus 5 to 50 KiB; up to 40 KiB more once text has been measured with it. Averages over 50 copies, in several runs: |
| ... `Ahem.ttf`, 21.3 KiB | 26 to 31 KiB loaded, 11 to 14 KiB more once measured |
| ... `CSSFWOrientationTest.otf` (CFF), 33.2 KiB | 59 to 81 KiB loaded, 0 to 2 KiB more once measured |
| ... `HasubiMono-Regular.woff2`, 25.8 KiB packed, 72.9 KiB unpacked | 64 to 94 KiB loaded, 10 to 12 KiB more once measured |
| ... `Lato-Medium.ttf`, 622.1 KiB | 632 to 650 KiB loaded, 0 to 37 KiB more once measured |
| One `Surface` | its pixels, `width * height * 4` bytes, plus 40 to 120 KiB: 3.5 MiB at 1280x720, 8.0 MiB at 1920x1080 |
| The first `Surface` on a thread, in addition | about 1.5 MiB when created and 0.7 MiB at its first drawing (Direct2D's software rasteriser and glyph cache) |
| One `Image` | its pixels, `width * height * 4` bytes, plus about 10 KiB. Drawing it adds 8 KiB, not a copy: Direct2D reads the image's own memory. |
| The per-thread context | about 290 KiB (COM and the three factories) |

The ranges for loaded fonts are wide because the numbers are differences of the process's private bytes, and the allocator reuses what an earlier step freed. A loaded font's memory comes back when it is dropped. `tests/fonts.rs` loads the 637,068-byte `Lato-Medium.ttf` 100 times, measures and draws with each, and prints what it saw; over several runs: 100 copies alive at once held 62 to 70 MB, and 0 to 5 MB were left after dropping them, whether they were 100 libraries or 100 files removed from one; 100 copies loaded, used and dropped one after another grew the process by 0 to 0.3 MB. What is left did not grow with the number of fonts in a one-off run of 2,000, where it was 2 to 6 MB; no test keeps that run.

| Call | Time |
| --- | --- |
| `measure`, a 56-character Latin line | 13 µs |
| `width`, the same line | 14 µs: the advances are free, the cost is DirectWrite building the layout |
| `measure`, one 4-letter word | 5 µs |
| `measure`, 11 Chinese characters through a fallback font | 33 µs |
| Drawing a 1280x720 page: 40 such lines, 40 rectangles, one 1000x1000 image scaled to half | about 1.3 ms |
| `read_pixels` at 1280x720 | 1.2 ms |
| `FontLibrary::new` and `add_bytes` of Ahem (21 KiB TrueType) | 55 µs |
| ... its first `Font` and first measurement | 0.1 ms |
| ... of a 622 KiB TrueType font | 0.3 ms, then 0.8 to 1.6 ms for the first `Font` and measurement |
| ... of a 26 KiB WOFF2 font | 0.55 to 0.6 ms, then 0.15 ms |
| ... of a 33 KiB OpenType/CFF font | 5 to 6 ms, then 10 ms for the first `Font` and measurement |
| Each further `Font::with_library` for a family already used | 1.5 µs |

So measuring 1,000 lines of text costs about 13 ms. A layout that measures word by word should keep the widths it has seen per font and word.

A test runner that loads Ahem for every test pays about 0.2 ms each time if a `Context` is held, and about 7 ms more if nothing else of the crate is alive on the thread, because the last object dropped takes the factories with it. Keep one library with Ahem, or at least a `Context`, for the whole run.

`cargo run -p feather-gfx --target-dir target/gfx --example sample -- out.png 1.5` draws a page with every kind of display item, in several scripts, to a PNG at the given scale factor, for looking at what the tests can only probe.

## Layout of the crate

| Path | Holds |
| --- | --- |
| `native/feather_gfx.h` | The C ABI, with each function's contract. |
| `native/common.h` | Internal: context and object structs, error macros, UTF-8 decoding. |
| `native/context.cpp` | COM, the three factories, error reporting. |
| `native/text.cpp` | Font matching in library and system, metrics, measurement. |
| `native/fonts.cpp` | Font libraries: loading from bytes, unpacking WOFF and WOFF2, overrides, removal. |
| `native/surface.cpp` | Surfaces, drawing, PNG, presenting. |
| `native/image.cpp` | Decoding, pixel format conversion. |
| `src/ffi.rs` | The same ABI declared for Rust. Every `unsafe` block in the crate is a call into it. |
| `src/library.rs` | `FontLibrary` and the types that go with it. |
| `src/*.rs` | The rest of the safe API. |
| `examples/ahem.rs` | Prints the Ahem measurements and pixel checks shown above. |
| `examples/cost.rs`, `examples/sample.rs` | The cost figures above; a page to look at. |
| `build.rs` | Compiles `native/` with the `cc` crate: MSVC, C++20, `/W4`, no warnings. |

On the C++ side every `HRESULT` is checked and mapped to a status code, and every entry point catches all exceptions, so none crosses the ABI. `fg_last_hresult()` gives the `HRESULT` behind the last failure on the thread.
