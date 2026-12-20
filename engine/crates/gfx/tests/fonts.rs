//! Fonts loaded from files and bytes.
//!
//! The Ahem test font has to measure and draw to the pixel, because the CSS
//! reference tests that use it are compared picture against picture: every
//! glyph is a box of whole pixels in the text colour with nothing around it.
//! So unlike `pixels.rs`, most checks here compare every pixel of a surface
//! with the picture it must be.
//!
//! The fonts come from `conformance/wpt-css2/fonts`, which
//! `node conformance/fetch.mjs` fetches. They are read, never installed.

use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard};

use feather_gfx::{
    Color, Context, ErrorKind, FaceOverride, Font, FontDesc, FontLibrary, FontStyle, Surface,
};

const WHITE: Color = Color::WHITE;
const BLACK: Color = Color::BLACK;
const GREEN: Color = Color::rgb(0, 128, 0);
const RED: Color = Color::rgb(255, 0, 0);

/// A family name no installed font has.
const NOT_INSTALLED: &str = "Feather Test Family 7f3a";

/// Held by the tests that load megabytes of fonts, so that the one that
/// measures the process's memory is not measuring another one's fonts.
static HEAVY: Mutex<()> = Mutex::new(());

fn heavy() -> MutexGuard<'static, ()> {
    // A test that failed while holding it has not spoiled it for the others.
    HEAVY
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn fonts_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../conformance/wpt-css2/fonts")
}

fn font_file(name: &str) -> Vec<u8> {
    let path = fonts_dir().join(name);
    std::fs::read(&path).unwrap_or_else(|error| {
        panic!(
            "{}: {error}\nthe test fonts are fetched by `node conformance/fetch.mjs`",
            path.display()
        )
    })
}

fn ahem_bytes() -> Vec<u8> {
    font_file("Ahem.ttf")
}

fn ahem_library() -> FontLibrary {
    let mut library = FontLibrary::new().expect("library");
    library.add_bytes(&ahem_bytes()).expect("Ahem loads");
    library
}

fn loaded(library: &FontLibrary, families: &[&str], size: f32) -> Font {
    Font::with_library(&FontDesc::new(families, size), library).expect("font")
}

/// A box of device pixels: left, top, right, bottom, the last two exclusive.
type Box = (u32, u32, u32, u32);

/// The em box of the `index`-th Ahem glyph of a run whose first em box has
/// its top-left corner at CSS pixel `(x, y)`, in device pixels. `top` and
/// `bottom` say which part of the em the glyph fills, in fifths of an em
/// from the top: 0 to 5 for `X`, 0 to 4 for `É`, 4 to 5 for `p`.
fn glyph_box(x: u32, y: u32, size: u32, scale: u32, index: u32, top: u32, bottom: u32) -> Box {
    let em = size * scale;
    (
        x * scale + index * em,
        y * scale + em * top / 5,
        x * scale + (index + 1) * em,
        y * scale + em * bottom / 5,
    )
}

/// Draws one run with the top of its em boxes at CSS `(x, y)` on a surface
/// cleared to `paper`, and returns the pixels as RGBA with the surface width.
fn draw_run(
    font: &Font,
    text: &str,
    (x, y): (u32, u32),
    (width, height): (u32, u32),
    scale: u32,
    ink: Color,
    paper: Color,
) -> (Vec<u8>, u32) {
    let mut surface = Surface::new(width * scale, height * scale, scale as f32).expect("surface");
    surface.clear(paper).expect("clear");
    let baseline = y as f32 + font.metrics().ascent;
    surface
        .draw_text(font, text, x as f32, baseline, ink)
        .expect("draw text");
    (surface.read_pixels().expect("read pixels"), width * scale)
}

/// Asserts that a surface is exactly `ink` inside the boxes and exactly
/// `paper` everywhere else: not one pixel of anti-aliased fringe.
fn assert_exactly(rgba: &[u8], width: u32, boxes: &[Box], ink: Color, paper: Color, what: &str) {
    let mut wrong = Vec::new();
    for (i, pixel) in rgba.as_chunks::<4>().0.iter().enumerate() {
        let (x, y) = (i as u32 % width, i as u32 / width);
        let inside = boxes
            .iter()
            .any(|&(l, t, r, b)| x >= l && x < r && y >= t && y < b);
        let expected = if inside { ink } else { paper };
        let actual = Color::rgba(pixel[0], pixel[1], pixel[2], pixel[3]);
        if actual != expected {
            wrong.push((x, y, actual));
        }
    }
    assert!(
        wrong.is_empty(),
        "{what}: {} pixels are not what they must be, first {:?} (expected boxes {boxes:?})",
        wrong.len(),
        &wrong[..wrong.len().min(6)]
    );
}

/// How many pixels are exactly `ink`, and how many are neither `ink` nor
/// `paper` (partly covered ones).
fn count_ink(rgba: &[u8], ink: Color, paper: Color) -> (usize, usize) {
    let (mut solid, mut soft) = (0, 0);
    for pixel in rgba.as_chunks::<4>().0 {
        let colour = Color::rgba(pixel[0], pixel[1], pixel[2], pixel[3]);
        if colour == ink {
            solid += 1;
        } else if colour != paper {
            soft += 1;
        }
    }
    (solid, soft)
}

// ---- Loading ----------------------------------------------------------------

#[test]
fn ahem_reports_its_own_name_weight_and_style() {
    let mut library = FontLibrary::new().unwrap();
    let faces = library.add_file(fonts_dir().join("Ahem.ttf")).unwrap();
    assert_eq!(faces.len(), 1);
    let face = &faces[0];
    assert_eq!(face.family, "Ahem");
    assert_eq!(face.weight, 400);
    assert_eq!(face.style, FontStyle::Normal);
    assert!(face.own_name);

    // The same bytes again are another file with another id.
    let again = library.add_bytes(&ahem_bytes()).unwrap();
    assert_eq!(again.len(), 1);
    assert_ne!(again[0].source, face.source);
    assert_eq!(again[0].family, "Ahem");
}

#[test]
fn every_format_windows_reads_loads_and_draws() {
    let windows = std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".to_owned());
    // Each file, what it is, and how many faces it must give at least.
    let files = [
        (fonts_dir().join("Ahem.ttf"), "TrueType", 1),
        (
            fonts_dir().join("adobe-fonts/CSSFWOrientationTest.otf"),
            "OpenType/CFF",
            1,
        ),
        (
            // Cambria and Cambria Math in one file; part of every Windows.
            PathBuf::from(windows).join("Fonts/cambria.ttc"),
            "TrueType collection",
            2,
        ),
        (fonts_dir().join("Revalia.woff"), "WOFF", 1),
        (
            fonts_dir().join("hasubi-mono/HasubiMono-Regular.woff2"),
            "WOFF2",
            1,
        ),
    ];
    for (path, format, least) in files {
        let bytes =
            std::fs::read(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()));
        let mut library = FontLibrary::new().unwrap();
        let faces = library
            .add_bytes(&bytes)
            .unwrap_or_else(|error| panic!("{format} ({}): {error}", path.display()));
        assert!(faces.len() >= least, "{format}: {faces:?}");
        let names: Vec<&str> = faces.iter().map(|face| face.family.as_str()).collect();
        println!("{format}: loaded {} bytes as {names:?}", bytes.len());

        for face in &faces {
            assert!(!face.family.is_empty(), "{format}: a face without a name");
            assert!(face.own_name);
            assert!((1..=999).contains(&face.weight), "{format}: {face:?}");
            // The face is found by the name it reports, measures and draws.
            let font = loaded(&library, &[&face.family], 24.0);
            assert_eq!(font.family(), face.family, "{format}");
            let text = "AB\u{3042}";
            assert!(font.width(text).unwrap() > 0.0, "{format}: {face:?}");
            let (rgba, _) = draw_run(&font, text, (8, 8), (160, 60), 1, BLACK, WHITE);
            let (solid, soft) = count_ink(&rgba, BLACK, WHITE);
            assert!(solid + soft > 30, "{format}: {face:?} drew nothing");
        }
    }
}

// ---- Ahem, measured ---------------------------------------------------------

#[test]
fn ahem_measures_to_the_pixel() {
    let library = ahem_library();
    let font = loaded(&library, &["Ahem"], 20.0);
    assert_eq!(font.family(), "Ahem");

    assert_eq!(font.width("X").unwrap(), 20.0);
    assert_eq!(font.width("XXXX").unwrap(), 80.0);
    assert_eq!(font.width(" ").unwrap(), 20.0);
    assert_eq!(font.width("p").unwrap(), 20.0);
    assert_eq!(font.width("\u{c9}").unwrap(), 20.0);

    let metrics = font.metrics();
    assert_eq!(metrics.ascent, 16.0);
    assert_eq!(metrics.descent, 4.0);
    assert_eq!(metrics.line_gap, 0.0);

    // Every character Ahem has is one em wide. That is all of printable
    // ASCII but the apostrophe, which the font lacks (its character map
    // jumps from U+0026 to U+0028), measured one at a time and as one run.
    let ascii: String = (' '..='~').filter(|&c| c != '\'').collect();
    assert_eq!(ascii.chars().count(), 94);
    for c in ascii.chars() {
        assert_eq!(
            font.width(c.encode_utf8(&mut [0; 4])).unwrap(),
            20.0,
            "{c:?}"
        );
    }
    let measured = font.measure(&ascii).unwrap();
    assert_eq!(measured.width, 20.0 * 94.0);
    for (i, &advance) in measured.advances.iter().enumerate() {
        assert_eq!(advance, 20.0 * i as f32, "boundary {i}");
    }
    // The apostrophe comes from a fallback font, as a narrow real glyph.
    let apostrophe = font.width("'").unwrap();
    assert!(apostrophe > 0.0 && apostrophe < 20.0, "{apostrophe}");

    // A long line stays exact: nothing accumulates.
    let long = "X p\u{c9}".repeat(400);
    let measured = font.measure(&long).unwrap();
    assert_eq!(measured.width, 20.0 * 1600.0);
    for (i, &advance) in measured.advances.iter().enumerate() {
        assert_eq!(advance, 20.0 * i as f32, "boundary {i}");
    }

    // At every size the tests use (multiples of 5 px, as the Ahem
    // documentation asks) the em, the ascent of 0.8 em and the descent of
    // 0.2 em are whole pixels.
    for size in (5..=200).step_by(5) {
        let size = size as f32;
        let font = loaded(&library, &["Ahem"], size);
        assert_eq!(font.width("X").unwrap(), size, "{size} px");
        assert_eq!(font.width("XXXX").unwrap(), 4.0 * size, "{size} px");
        let metrics = font.metrics();
        assert_eq!(metrics.ascent, size / 5.0 * 4.0, "{size} px");
        assert_eq!(metrics.descent, size / 5.0, "{size} px");
        assert_eq!(metrics.ascent + metrics.descent, size, "{size} px");
        assert_eq!(metrics.line_gap, 0.0);
    }
}

// ---- Ahem, drawn ------------------------------------------------------------

#[test]
fn ahem_glyphs_fill_exactly_their_part_of_the_em_box() {
    let library = ahem_library();
    let font = loaded(&library, &["Ahem"], 20.0);
    assert_eq!(font.metrics().ascent, 16.0);
    // Each glyph is drawn with its em box at CSS (10, 10) to (30, 30), so
    // with its baseline at y = 26, and must fill this box of CSS pixels and
    // nothing else.
    let cases = [
        ("X", "X", Some((10, 10, 30, 30))),
        // Below the baseline only: the descent, 0.2 em.
        ("p", "p", Some((10, 26, 30, 30))),
        // Above the baseline only: the ascent, 0.8 em.
        ("\u{c9}", "E acute", Some((10, 10, 30, 26))),
        (" ", "space", None),
    ];
    // Scale 1 and 2 are what the reference tests run at; 3 costs nothing.
    for scale in [1, 2, 3] {
        for (text, name, css_box) in cases {
            let what = format!("{name} at scale {scale}");
            let boxes: Vec<Box> = css_box
                .iter()
                .map(|&(l, t, r, b)| (l * scale, t * scale, r * scale, b * scale))
                .collect();
            let (rgba, width) = draw_run(&font, text, (10, 10), (40, 40), scale, GREEN, WHITE);
            assert_exactly(&rgba, width, &boxes, GREEN, WHITE, &what);

            // On a transparent surface the box is opaque and the rest is
            // untouched, so nothing is half transparent either.
            let clear = Color::TRANSPARENT;
            let (rgba, width) = draw_run(&font, text, (10, 10), (40, 40), scale, RED, clear);
            assert_exactly(&rgba, width, &boxes, RED, clear, &what);
        }
    }

    // The same in numbers, at scale 1 and 2: X is 20 x 20 and 40 x 40 pixels
    // of the text colour, p 20 x 4 and 40 x 8, E acute 20 x 16 and 40 x 32,
    // the space none, and no pixel is anything in between.
    for (text, at_1, at_2) in [
        ("X", 400, 1600),
        ("p", 80, 320),
        ("\u{c9}", 320, 1280),
        (" ", 0, 0),
    ] {
        for (scale, expected) in [(1, at_1), (2, at_2)] {
            let (rgba, _) = draw_run(&font, text, (10, 10), (40, 40), scale, GREEN, WHITE);
            assert_eq!(count_ink(&rgba, GREEN, WHITE), (expected, 0), "{text:?}");
        }
    }
}

#[test]
fn ahem_runs_have_no_seams_and_no_fringe() {
    let library = ahem_library();
    // "XX pÉX": two squares that must join without a seam, a gap of exactly
    // one em, then the low bar, the high bar and a square.
    let text = "XX p\u{c9}X";
    let parts = [
        Some((0, 5)),
        Some((0, 5)),
        None,
        Some((4, 5)),
        Some((0, 4)),
        Some((0, 5)),
    ];
    for size in [10, 20, 25, 40, 100] {
        for scale in [1, 2] {
            for (x, y) in [(0, 0), (7, 3)] {
                let font = loaded(&library, &["Ahem"], size as f32);
                let boxes: Vec<Box> = parts
                    .iter()
                    .enumerate()
                    .filter_map(|(i, part)| {
                        part.map(|(top, bottom)| {
                            glyph_box(x, y, size, scale, i as u32, top, bottom)
                        })
                    })
                    .collect();
                let area = (6 * size + 16, size + 12);
                let (rgba, width) = draw_run(&font, text, (x, y), area, scale, BLACK, WHITE);
                let what = format!("{size} px at scale {scale}, position ({x}, {y})");
                assert_exactly(&rgba, width, &boxes, BLACK, WHITE, &what);
            }
        }
    }
}

#[test]
fn ahem_off_the_pixel_grid_is_anti_aliased_across_and_snapped_down() {
    // What "exact" depends on, and proof that the checks above can fail.
    let library = ahem_library();
    let font = loaded(&library, &["Ahem"], 20.0);
    let draw = |x: f32, top: f32| {
        let mut surface = Surface::new(40, 40, 1.0).unwrap();
        surface.clear(WHITE).unwrap();
        surface.draw_text(&font, "X", x, top + 16.0, BLACK).unwrap();
        surface.read_pixels().unwrap()
    };
    let exact = draw(10.0, 10.0);
    assert_eq!(count_ink(&exact, BLACK, WHITE), (400, 0));

    // Half a pixel to the right: the square covers half of column 10 and
    // half of column 30, and those are drawn grey.
    let across = draw(10.5, 10.0);
    assert_eq!(count_ink(&across, BLACK, WHITE), (19 * 20, 2 * 20));
    for y in 10..30 {
        for x in [10, 30] {
            let grey = across[(y * 40 + x) * 4];
            assert!(grey > 64 && grey < 192, "({x}, {y}) is {grey}");
        }
    }

    // Vertically Direct2D puts the baseline on the nearest pixel row, so a
    // run between two rows stays sharp and moves by a whole pixel or not at
    // all.
    assert!(draw(10.0, 10.3) == exact);
    let down = draw(10.0, 10.7);
    assert_exactly(&down, 40, &[(10, 11, 30, 31)], BLACK, WHITE, "top at 10.7");

    // A size whose ascent is not a whole number of pixels (16 px: 12.8)
    // cannot be exact: the Ahem documentation asks for multiples of 5 px.
    let sixteen = loaded(&library, &["Ahem"], 16.0);
    let (rgba, _) = draw_run(&sixteen, "X", (10, 10), (40, 40), 1, BLACK, WHITE);
    let (solid, soft) = count_ink(&rgba, BLACK, WHITE);
    assert!(solid >= 15 * 16 && soft > 0, "{solid} solid, {soft} soft");
}

#[test]
fn a_loaded_font_draws_exactly_as_the_same_font_installed() {
    // Arial's own file, loaded under another name, against the installed
    // Arial: the same metrics, the same advances, the same pixels. Exact
    // boxes are Ahem's doing, not a different way of drawing loaded fonts.
    let windows = std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".to_owned());
    let mut library = FontLibrary::new().unwrap();
    let faces = library
        .add_file_as(
            PathBuf::from(windows).join("Fonts/arial.ttf"),
            &FaceOverride::new(NOT_INSTALLED),
        )
        .unwrap();
    assert_eq!(faces[0].family, NOT_INSTALLED);

    let text = "Shape, AVATAR To Wave fi \u{4F60}\u{597D}";
    for scale in [1, 2] {
        let from_file = loaded(&library, &[NOT_INSTALLED], 18.0);
        let installed = Font::new(&FontDesc::new(&["Arial"], 18.0)).unwrap();
        assert_eq!(from_file.family(), NOT_INSTALLED);
        assert_eq!(from_file.metrics(), installed.metrics());
        assert_eq!(
            from_file.measure(text).unwrap(),
            installed.measure(text).unwrap()
        );
        let (ours, _) = draw_run(&from_file, text, (8, 8), (330, 40), scale, BLACK, WHITE);
        let (theirs, _) = draw_run(&installed, text, (8, 8), (330, 40), scale, BLACK, WHITE);
        assert!(ours == theirs, "scale {scale}: the pictures differ");

        // And it is ordinary anti-aliased text, in greyscale.
        let (solid, soft) = count_ink(&ours, BLACK, WHITE);
        assert!(solid > 200, "{solid} fully covered pixels");
        assert!(soft > 200, "{soft} partly covered pixels");
        assert!(
            ours.as_chunks::<4>()
                .0
                .iter()
                .all(|p| p[0] == p[1] && p[1] == p[2])
        );
    }
}

#[test]
fn named_instances_of_a_variable_font_are_separate_faces() {
    // Bahnschrift, part of Windows since 10 version 1709, is one file with a
    // weight and a width axis and fifteen named instances.
    let windows = std::env::var("WINDIR").unwrap_or_else(|_| "C:\\Windows".to_owned());
    let mut library = FontLibrary::new().unwrap();
    let faces = library
        .add_file(PathBuf::from(windows).join("Fonts/bahnschrift.ttf"))
        .unwrap();
    assert!(faces.len() >= 5, "{faces:?}");
    assert!(faces.iter().all(|face| face.family == "Bahnschrift"));
    for weight in [300, 400, 700] {
        assert!(
            faces.iter().any(|face| face.weight == weight),
            "no instance of weight {weight}"
        );
    }

    // Each weight is drawn from the font's own outlines for it, exactly as
    // the installed copy is, and heavier means more ink.
    let ink = |font: &Font| {
        let (rgba, _) = draw_run(font, "Hamburg", (8, 8), (200, 50), 1, BLACK, WHITE);
        let covered: usize = rgba
            .as_chunks::<4>()
            .0
            .iter()
            .map(|p| 255 - p[0] as usize)
            .sum();
        (rgba, covered)
    };
    let mut last = 0;
    for weight in [300, 400, 700] {
        let desc = FontDesc::new(&["Bahnschrift"], 32.0).weight(weight);
        let (ours, covered) = ink(&Font::with_library(&desc, &library).unwrap());
        let (theirs, _) = ink(&Font::new(&desc).unwrap());
        assert!(
            ours == theirs,
            "weight {weight} differs from the installed font"
        );
        assert!(
            covered > last + last / 10,
            "weight {weight}: {covered} after {last}"
        );
        last = covered;
    }
}

// ---- Which font a description gets ------------------------------------------

#[test]
fn families_are_searched_in_list_order_library_before_system() {
    let library = ahem_library();
    let is_ahem = |font: &Font| font.family() == "Ahem" && font.width("XXXX").unwrap() == 80.0;

    assert!(is_ahem(&loaded(&library, &["Ahem", "sans-serif"], 20.0)));
    assert!(is_ahem(&loaded(&library, &[NOT_INSTALLED, "Ahem"], 20.0)));
    assert!(
        is_ahem(&loaded(&library, &["ahem"], 20.0)),
        "names ignore case"
    );
    assert!(
        is_ahem(&loaded(&library, &["  Ahem "], 20.0)),
        "names are trimmed"
    );

    // An installed family earlier in the list wins over a loaded one later.
    assert_eq!(
        loaded(&library, &["Georgia", "Ahem"], 20.0).family(),
        "Georgia"
    );
    assert_eq!(
        loaded(&library, &["sans-serif", "Ahem"], 20.0).family(),
        "Arial"
    );
    // Installed fonts are found as before, also by their GDI names.
    assert_eq!(loaded(&library, &["Arial Black"], 20.0).family(), "Arial");
    assert_eq!(
        loaded(&library, &[NOT_INSTALLED], 20.0).family(),
        "Times New Roman"
    );

    // Without the library the font does not exist.
    let mut library = library;
    library
        .add_bytes_as(&ahem_bytes(), &FaceOverride::new(NOT_INSTALLED))
        .unwrap();
    assert_eq!(
        loaded(&library, &[NOT_INSTALLED], 20.0).family(),
        NOT_INSTALLED
    );
    let plain = Font::new(&FontDesc::new(&[NOT_INSTALLED, "monospace"], 20.0)).unwrap();
    assert_eq!(plain.family(), "Consolas");

    // An empty library changes nothing.
    let empty = FontLibrary::new().unwrap();
    assert_eq!(loaded(&empty, &["Ahem", "Georgia"], 20.0).family(), {
        Font::new(&FontDesc::new(&["Ahem", "Georgia"], 20.0))
            .unwrap()
            .family()
            .to_owned()
    });
}

#[test]
fn a_loaded_family_hides_an_installed_one_of_the_same_name() {
    let installed = Font::new(&FontDesc::new(&["Arial"], 20.0)).unwrap();
    assert_eq!(installed.family(), "Arial");
    let installed_width = installed.width("XXXX").unwrap();
    assert_ne!(installed_width, 80.0);

    let mut library = FontLibrary::new().unwrap();
    let faces = library
        .add_bytes_as(&ahem_bytes(), &FaceOverride::new("Arial"))
        .unwrap();
    assert_eq!(faces.len(), 1);
    assert_eq!(faces[0].family, "Arial");
    assert!(!faces[0].own_name);

    let font = loaded(&library, &["Arial"], 20.0);
    assert_eq!(font.family(), "Arial");
    assert_eq!(
        font.width("XXXX").unwrap(),
        80.0,
        "the loaded Arial is Ahem"
    );
    let (rgba, width) = draw_run(&font, "X", (10, 10), (40, 40), 1, BLACK, WHITE);
    assert_exactly(
        &rgba,
        width,
        &[(10, 10, 30, 30)],
        BLACK,
        WHITE,
        "loaded Arial",
    );

    // Only for that library: the installed Arial is untouched, and so is
    // what the generic name stands for.
    assert_eq!(installed.width("XXXX").unwrap(), installed_width);
    let fresh = Font::new(&FontDesc::new(&["Arial"], 20.0)).unwrap();
    assert_eq!(fresh.width("XXXX").unwrap(), installed_width);
    let generic = loaded(&library, &["sans-serif"], 20.0);
    assert_eq!(generic.width("XXXX").unwrap(), installed_width);
}

#[test]
fn an_override_registers_the_declared_name_weight_and_style() {
    let ahem = ahem_bytes();
    let mut library = FontLibrary::new().unwrap();
    let regular = library
        .add_bytes_as(&ahem, &FaceOverride::new("Declared Regular"))
        .unwrap();
    assert_eq!(regular[0].family, "Declared Regular");
    assert_eq!(
        (regular[0].weight, regular[0].style),
        (400, FontStyle::Normal)
    );
    assert!(!regular[0].own_name);

    let bold_italic = library
        .add_bytes_as(
            &ahem,
            &FaceOverride::new("Declared Bold Italic")
                .weight(700)
                .style(FontStyle::Italic),
        )
        .unwrap();
    assert_eq!(bold_italic[0].family, "Declared Bold Italic");
    assert_eq!(
        (bold_italic[0].weight, bold_italic[0].style),
        (700, FontStyle::Italic)
    );
    // The font's own name is not registered next to the chosen one.
    assert_ne!(
        loaded(&library, &["Ahem", "serif"], 20.0)
            .width("X")
            .unwrap(),
        20.0
    );

    let square = [(10, 10, 30, 30)];
    let make = |family: &str, weight: u16, italic: bool| {
        let desc = FontDesc::new(&[family], 20.0).weight(weight).italic(italic);
        let font = Font::with_library(&desc, &library).unwrap();
        assert_eq!(font.family(), family);
        font
    };
    let draw = |font: &Font| draw_run(font, "X", (10, 10), (50, 40), 1, BLACK, WHITE);

    // Asked for what it was declared as, a face is used as it is: the bold
    // italic one is still the plain square, one em wide. So is a face asked
    // for less than it was declared as.
    for (family, weight, italic) in [
        ("Declared Regular", 400, false),
        ("Declared Bold Italic", 700, true),
        ("Declared Bold Italic", 400, true),
    ] {
        let font = make(family, weight, italic);
        let what = format!("{family} asked for weight {weight}");
        assert_eq!(font.width("X").unwrap(), 20.0, "{what}");
        let (rgba, width) = draw(&font);
        assert_exactly(&rgba, width, &square, BLACK, WHITE, &what);
    }

    // Asked for more than it was declared as, DirectWrite makes up the
    // difference, as browsers do: bold from a face declared regular is
    // fattened (and a fiftieth of an em wider), italic is slanted.
    let exact = draw(&make("Declared Regular", 400, false)).0;
    let bold = make("Declared Regular", 700, false);
    assert!(bold.width("X").unwrap() > 20.0);
    let emboldened = draw(&bold).0;
    assert!(count_ink(&emboldened, BLACK, WHITE).0 > 400);
    let slanted = draw(&make("Declared Regular", 400, true)).0;
    assert!(slanted != exact && slanted != emboldened);
    assert!(
        count_ink(&slanted, BLACK, WHITE).1 > 0,
        "a slanted edge is soft"
    );

    // Bad overrides are refused before the font is looked at.
    for family in ["", "   ", &"n".repeat(300)] {
        let error = library
            .add_bytes_as(&ahem, &FaceOverride::new(family))
            .unwrap_err();
        assert_eq!(error.kind(), ErrorKind::InvalidArgument, "{family:?}");
    }
    // Weights outside 1 to 999 are clamped.
    let heavy = library
        .add_bytes_as(&ahem, &FaceOverride::new("Heavy").weight(5000))
        .unwrap();
    assert_eq!(heavy[0].weight, 999);
}

#[test]
fn ahem_registered_again_as_bold_stays_exact_at_bold() {
    // With only the regular face loaded, `font-weight: bold` gets a
    // synthetic bold that is wider than the em. A second registration of the
    // same file as the family's bold face gives the plain boxes there too.
    let ahem = ahem_bytes();
    let mut library = FontLibrary::new().unwrap();
    library.add_bytes(&ahem).unwrap();
    let bold = FontDesc::new(&["Ahem"], 20.0).weight(700);
    let synthetic = Font::with_library(&bold, &library).unwrap();
    assert_eq!(
        synthetic.width("XXXX").unwrap(),
        81.6,
        "20.4 px a character"
    );

    library
        .add_bytes_as(&ahem, &FaceOverride::new("Ahem").weight(700))
        .unwrap();
    let font = Font::with_library(&bold, &library).unwrap();
    assert_eq!(font.family(), "Ahem");
    assert_eq!(font.width("XXXX").unwrap(), 80.0);
    let (rgba, width) = draw_run(&font, "X", (10, 10), (50, 40), 1, BLACK, WHITE);
    assert_exactly(&rgba, width, &[(10, 10, 30, 30)], BLACK, WHITE, "bold Ahem");
    // The regular face is still the regular face.
    assert_eq!(
        loaded(&library, &["Ahem"], 20.0).width("XXXX").unwrap(),
        80.0
    );
}

#[test]
fn of_two_faces_declared_alike_the_later_one_wins() {
    // Two @font-face rules for the same family, weight and style: the rule
    // that comes later in the style sheet is the one that counts.
    let (ahem, lato) = (ahem_bytes(), font_file("Lato-Bold.ttf"));
    let rule = FaceOverride::new("Twice");
    for ahem_last in [true, false] {
        let mut library = FontLibrary::new().unwrap();
        let order = if ahem_last {
            [&lato, &ahem]
        } else {
            [&ahem, &lato]
        };
        for bytes in order {
            library.add_bytes_as(bytes, &rule).unwrap();
        }
        let is_ahem = loaded(&library, &["Twice"], 20.0).width("XXXX").unwrap() == 80.0;
        assert_eq!(is_ahem, ahem_last, "Ahem added last: {ahem_last}");
    }
}

#[test]
fn libraries_do_not_see_each_others_fonts() {
    let mut first = FontLibrary::new().unwrap();
    let mut second = FontLibrary::new().unwrap();
    first
        .add_bytes_as(&ahem_bytes(), &FaceOverride::new(NOT_INSTALLED))
        .unwrap();
    assert_eq!(
        loaded(&first, &[NOT_INSTALLED], 20.0).family(),
        NOT_INSTALLED
    );
    assert_eq!(
        loaded(&second, &[NOT_INSTALLED], 20.0).family(),
        "Times New Roman",
        "the second library does not have the first one's font"
    );

    // The same name can be a different font in each.
    second
        .add_bytes_as(
            &font_file("Lato-Bold.ttf"),
            &FaceOverride::new(NOT_INSTALLED),
        )
        .unwrap();
    let (in_first, in_second) = (
        loaded(&first, &[NOT_INSTALLED], 20.0),
        loaded(&second, &[NOT_INSTALLED], 20.0),
    );
    assert_eq!(in_first.width("XXXX").unwrap(), 80.0);
    assert_eq!(in_second.family(), NOT_INSTALLED);
    assert_ne!(in_second.width("XXXX").unwrap(), 80.0);

    // And a library on another thread is a world of its own.
    std::thread::spawn(|| {
        let library = ahem_library();
        assert_eq!(
            loaded(&library, &["Ahem"], 20.0).width("XXXX").unwrap(),
            80.0
        );
        assert_eq!(
            loaded(&library, &[NOT_INSTALLED], 20.0).family(),
            "Times New Roman"
        );
    })
    .join()
    .expect("thread");
}

#[test]
fn characters_the_loaded_font_lacks_come_from_the_system_fallback() {
    let library = ahem_library();
    let font = loaded(&library, &["Ahem"], 20.0);
    let draw = |text: &str| draw_run(&font, text, (10, 10), (120, 50), 1, BLACK, WHITE).0;

    // Ahem has no Chinese, Arabic or emoji. With fallback they get real
    // glyphs: two different characters look different, and neither is an
    // Ahem box.
    let ahem_box = draw("X");
    for (script, one, other) in [
        ("Chinese", "\u{4F60}", "\u{597D}"),
        ("Arabic", "\u{645}", "\u{62D}"),
        ("Korean", "\u{C548}", "\u{B155}"),
    ] {
        let (first, second) = (draw(one), draw(other));
        let (solid, soft) = count_ink(&first, BLACK, WHITE);
        assert!(solid + soft > 20, "{script}: nothing drawn");
        assert!(soft > 0, "{script}: a real glyph has anti-aliased edges");
        assert!(first != second, "{script}: two characters drew identically");
        assert!(first != ahem_box, "{script}: drawn as an Ahem box");
        assert!(font.width(one).unwrap() > 0.0);
    }

    // In a mixed run the Ahem characters keep their exact em each.
    let mixed = font.measure("X\u{4F60}X").unwrap();
    assert_eq!(mixed.advances[1], 20.0);
    assert_eq!(mixed.width - mixed.advances[2], 20.0);
    let (rgba, width) = draw_run(&font, "X\u{4F60}", (10, 10), (120, 50), 1, BLACK, WHITE);
    // The X is still exactly its box; the Chinese character is to its right.
    for y in 0..50u32 {
        for x in 0..30u32 {
            let i = ((y * width + x) * 4) as usize;
            let inside = (10..30).contains(&x) && (10..30).contains(&y);
            let expected = if inside { 0 } else { 255 };
            assert_eq!(rgba[i], expected, "({x}, {y})");
        }
    }
}

// ---- Lifetime ---------------------------------------------------------------

#[test]
fn a_font_outlives_its_library_and_its_removed_file() {
    let square = [(10, 10, 30, 30)];
    let check = |font: &Font, what: &str| {
        assert_eq!(font.width("XXXX").unwrap(), 80.0, "{what}");
        assert_eq!(font.metrics().ascent, 16.0, "{what}");
        let (rgba, width) = draw_run(font, "X", (10, 10), (40, 40), 1, BLACK, WHITE);
        assert_exactly(&rgba, width, &square, BLACK, WHITE, what);
    };

    // Dropped before the font was ever used.
    let library = ahem_library();
    let font = loaded(&library, &["Ahem"], 20.0);
    drop(library);
    check(&font, "after the library was dropped");
    let clone = font.clone();
    drop(font);
    check(
        &clone,
        "a clone, after the library and the first handle were dropped",
    );

    // Text it has not shaped before needs the font's data again, long after
    // the drop.
    let other = "p\u{c9}p\u{c9} some other text";
    assert_eq!(
        clone.width(other).unwrap(),
        other.chars().count() as f32 * 20.0
    );

    // Removed from a library that lives on.
    let mut library = FontLibrary::new().unwrap();
    let faces = library.add_bytes(&ahem_bytes()).unwrap();
    let before = loaded(&library, &["Ahem"], 20.0);
    assert!(library.remove(faces[0].source).unwrap());
    assert!(!library.remove(faces[0].source).unwrap(), "already removed");
    check(&before, "after its file was removed");
    // New fonts no longer find it.
    assert_ne!(
        loaded(&library, &["Ahem", "serif"], 20.0)
            .width("XXXX")
            .unwrap(),
        80.0
    );
    // Until it is added again, which the old font does not notice.
    library.add_bytes(&ahem_bytes()).unwrap();
    check(&loaded(&library, &["Ahem"], 20.0), "added again");
    check(
        &before,
        "the font from the removed file, after adding again",
    );

    // Fonts from several libraries, dropped in the other order.
    let fonts: Vec<Font> = (0..8)
        .map(|_| loaded(&ahem_library(), &["Ahem"], 20.0))
        .collect();
    for font in fonts.iter().rev() {
        check(font, "one of several orphaned fonts");
    }
    // A zero-sized font from a library is as harmless as any other.
    let nothing = loaded(&ahem_library(), &["Ahem"], 0.0);
    assert_eq!(nothing.family(), "Ahem");
    assert_eq!(nothing.width("XXXX").unwrap(), 0.0);
}

#[test]
fn a_reloaded_name_never_gets_another_fonts_data() {
    // Every file has a loader of its own, and Windows reuses the memory of
    // released ones. Nothing may be remembered by address: whatever was
    // loaded last under the name is what the name measures.
    let _context = Context::acquire().unwrap();
    let fonts = [
        ahem_bytes(),
        font_file("Lato-Bold.ttf"),
        font_file("Revalia.woff"),
    ];
    let rule = FaceOverride::new("Reloaded");
    let width = |library: &FontLibrary| loaded(library, &["Reloaded"], 20.0).width("XXXX").unwrap();
    let expected: Vec<f32> = fonts
        .iter()
        .map(|bytes| {
            let mut library = FontLibrary::new().unwrap();
            library.add_bytes_as(bytes, &rule).unwrap();
            width(&library)
        })
        .collect();
    assert_eq!(expected[0], 80.0);
    assert!(expected[1] != expected[0] && expected[2] != expected[1]);

    let mut kept = FontLibrary::new().unwrap();
    for round in 0..600usize {
        // A fixed but irregular order.
        let pick = (round * 7 + round / 3) % 3;
        // In a library of its own, dropped at once...
        let mut library = FontLibrary::new().unwrap();
        library.add_bytes_as(&fonts[pick], &rule).unwrap();
        assert_eq!(width(&library), expected[pick], "round {round}");
        // ...and added to and removed from one that stays.
        let faces = kept.add_bytes_as(&fonts[pick], &rule).unwrap();
        assert_eq!(width(&kept), expected[pick], "round {round}");
        assert!(kept.remove(faces[0].source).unwrap());
    }
}

#[test]
fn memory_returns_after_loading_and_dropping_100_fonts() {
    let _heavy = heavy();
    let _context = Context::acquire().unwrap();
    // 637 KiB each, so 100 of them are 62 MiB that must not stay. Each copy
    // has bytes of its own after the end of its tables, or the font cache
    // would hold them all as one file.
    let lato = font_file("Lato-Medium.ttf");
    let mut copies = 0u64;
    let mut copy = move || {
        copies += 1;
        let mut bytes = lato.clone();
        bytes.extend_from_slice(&copies.to_le_bytes());
        bytes
    };
    let mut surface = Surface::new(200, 60, 1.0).unwrap();
    let mut round = |keep: &mut Vec<FontLibrary>, bytes: Vec<u8>| {
        let mut library = FontLibrary::new().unwrap();
        let faces = library.add_bytes(&bytes).unwrap();
        let font = loaded(&library, &[&faces[0].family], 20.0);
        assert!(font.width("Leak?").unwrap() > 0.0);
        surface.draw_text(&font, "Leak?", 5.0, 30.0, BLACK).unwrap();
        surface.read_pixels().unwrap();
        keep.push(library);
    };

    // One at a time: load, use, drop.
    let mut none = Vec::new();
    for _ in 0..5 {
        round(&mut none, copy());
        none.clear();
    }
    let before = feather_gfx::process_private_bytes();
    for _ in 0..100 {
        round(&mut none, copy());
        none.clear();
    }
    let grown = feather_gfx::process_private_bytes().saturating_sub(before);
    println!(
        "100 fonts of 637 KiB loaded, used and dropped in turn: private bytes grew by {grown}"
    );
    assert!(
        grown < 24 << 20,
        "{grown} bytes kept after dropping 100 fonts"
    );

    // All at once: the memory is really held while they are loaded, and
    // comes back when they go.
    let before = feather_gfx::process_private_bytes();
    let mut all = Vec::new();
    for _ in 0..100 {
        round(&mut all, copy());
    }
    let held = feather_gfx::process_private_bytes().saturating_sub(before);
    drop(all);
    let kept = feather_gfx::process_private_bytes().saturating_sub(before);
    println!("100 fonts in 100 libraries: {held} bytes held, {kept} left after dropping them");
    assert!(
        held > 40 << 20,
        "only {held} bytes held for 62 MiB of fonts"
    );
    assert!(
        kept < 24 << 20,
        "{kept} bytes kept after dropping 100 fonts"
    );

    // Removing files from a library that lives on releases them too.
    let mut library = FontLibrary::new().unwrap();
    let before = feather_gfx::process_private_bytes();
    let sources: Vec<_> = (0..100)
        .map(|_| library.add_bytes(&copy()).unwrap()[0].source)
        .collect();
    assert!(loaded(&library, &["Lato"], 20.0).width("held").unwrap() > 0.0);
    let held = feather_gfx::process_private_bytes().saturating_sub(before);
    for source in sources {
        assert!(library.remove(source).unwrap());
    }
    let kept = feather_gfx::process_private_bytes().saturating_sub(before);
    println!("100 fonts in one library: {held} bytes held, {kept} left after removing them");
    assert!(
        held > 40 << 20,
        "only {held} bytes held for 62 MiB of fonts"
    );
    assert!(
        kept < 24 << 20,
        "{kept} bytes kept after removing 100 fonts"
    );
    // The emptied library is as good as new.
    library.add_bytes(&copy()).unwrap();
    assert_eq!(loaded(&library, &["Lato"], 20.0).family(), "Lato");
}

// ---- Hostile bytes ----------------------------------------------------------

/// A small deterministic generator, so the "random" bytes are the same in
/// every run.
fn noise(len: usize, seed: u64) -> Vec<u8> {
    let mut state = seed | 1;
    (0..len)
        .map(|_| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 24) as u8
        })
        .collect()
}

/// Asserts that `bytes` are refused as a font, with and without an override.
fn refuse(library: &mut FontLibrary, what: &str, bytes: &[u8]) {
    let error = library
        .add_bytes(bytes)
        .expect_err(&format!("{what} was accepted as a font"));
    assert_eq!(error.kind(), ErrorKind::BadFont, "{what}: {error}");
    let error = library
        .add_bytes_as(bytes, &FaceOverride::new("Hostile"))
        .expect_err(&format!("{what} was accepted as a font under another name"));
    assert_eq!(error.kind(), ErrorKind::BadFont, "{what}: {error}");
}

#[test]
fn bytes_that_are_not_a_font_are_an_error() {
    let mut library = ahem_library();

    refuse(&mut library, "no bytes", &[]);
    refuse(&mut library, "one byte", &[0]);
    refuse(&mut library, "text", b"this is not a font, it only says so");
    refuse(&mut library, "zeros", &[0u8; 4096]);
    let png = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/data/quad.png");
    refuse(&mut library, "a PNG", &std::fs::read(png).unwrap());
    for (i, len) in [1, 4, 12, 100, 1000, 21768, 65536, 1 << 20]
        .into_iter()
        .enumerate()
    {
        let bytes = noise(len, 0x9E37_79B9 + i as u64);
        refuse(&mut library, &format!("{len} random bytes"), &bytes);
    }
    // Random bytes behind each signature DirectWrite knows.
    let signatures: [&[u8]; 6] = [
        b"\x00\x01\x00\x00",
        b"OTTO",
        b"ttcf",
        b"true",
        b"wOFF",
        b"wOF2",
    ];
    for signature in signatures {
        for len in [0, 8, 200, 5000] {
            let mut bytes = signature.to_vec();
            bytes.extend(noise(len, 77 + len as u64));
            let what = format!("{signature:?} and {len} random bytes");
            refuse(&mut library, &what, &bytes);
        }
    }

    // Ahem cut short at every 1,000th byte. DirectWrite itself accepts the
    // last of these, 21,000 bytes, where only the 'post' table is cut.
    let ahem = ahem_bytes();
    assert_eq!(ahem.len(), 21768);
    for end in (0..ahem.len()).step_by(1000) {
        refuse(
            &mut library,
            &format!("Ahem cut to {end} bytes"),
            &ahem[..end],
        );
    }
    // Two bytes short: the last table has lost its last byte. (One byte
    // short would be a whole font: Ahem ends in a byte of padding.)
    refuse(
        &mut library,
        "Ahem without its last two bytes",
        &ahem[..21766],
    );
    // And the other formats cut short the same way.
    for name in [
        "adobe-fonts/CSSFWOrientationTest.otf",
        "Revalia.woff",
        "hasubi-mono/HasubiMono-Regular.woff2",
    ] {
        let whole = font_file(name);
        for end in (0..whole.len()).step_by(1000) {
            let what = format!("{name} cut to {end} bytes");
            refuse(&mut library, &what, &whole[..end]);
        }
    }

    // None of that disturbed the library.
    let font = loaded(&library, &["Ahem"], 20.0);
    assert_eq!(font.width("XXXX").unwrap(), 80.0);
    assert_eq!(
        loaded(&library, &["Hostile", "Georgia"], 20.0).family(),
        "Georgia"
    );

    let missing = library
        .add_file(fonts_dir().join("no such font.ttf"))
        .unwrap_err();
    assert_eq!(missing.kind(), ErrorKind::Io, "{missing}");
    assert_ne!(missing.hresult(), 0);

    // One byte over the limit is refused by its size, before anything looks
    // at it. (Zeroed memory that is never touched costs nothing.)
    let huge = vec![0u8; FontLibrary::MAX_BYTES + 1];
    let error = library.add_bytes(&huge).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::TooLarge, "{error}");
}

#[test]
fn damaged_fonts_load_or_fail_but_never_crash() {
    // One flipped byte somewhere in a good font. DirectWrite refuses some of
    // these and accepts most; an accepted one is then used, because damage
    // in glyph data only shows when text is shaped and drawn. Whatever comes
    // out, wrong widths or errors, is fine: the process must survive it.
    //
    // The few lines such as "offset fail; src_offset ..." in this test's
    // output are written to stderr by the WOFF2 decoder inside Windows.
    let _heavy = heavy();
    // Kept, or every round would set COM and the factories up again.
    let _context = Context::acquire().unwrap();
    let text = "Xp\u{c9} A1\u{3042}";
    let before = feather_gfx::process_private_bytes();
    let (mut accepted, mut refused) = (0, 0);
    // Each file, how many bytes from its start are all tried (the header and
    // the table directory), and how far apart the tried bytes are after
    // that. The CFF font gets fewer: DirectWrite takes 20 ms over each.
    for (name, head, step) in [
        ("Ahem.ttf", 256, 16),
        ("pass.woff", 2112, 1),
        ("hasubi-mono/HasubiMono-Regular.woff2", 256, 16),
        ("adobe-fonts/CSSFWOrientationTest.otf", 16, 1024),
    ] {
        let good = font_file(name);
        let places = (0..good.len()).filter(|at| *at < head || at % step == 0);
        for (round, at) in places.enumerate() {
            let mut bad = good.clone();
            bad[at] ^= 0xFF;
            let mut library = FontLibrary::new().unwrap();
            // Alternately under its own name, whatever is left of it, and
            // under a given one.
            let faces = if round % 2 == 0 {
                library.add_bytes(&bad)
            } else {
                library.add_bytes_as(&bad, &FaceOverride::new("Damaged"))
            };
            match faces {
                Ok(faces) => {
                    accepted += 1;
                    assert!(!faces.is_empty());
                    let font = loaded(&library, &[&faces[0].family, "serif"], 20.0);
                    if let Ok(measured) = font.measure(text) {
                        assert_eq!(measured.advances.len(), text.chars().count() + 1);
                    }
                    let mut surface = Surface::new(160, 40, 1.0).unwrap();
                    let _ = surface.clear(WHITE);
                    let _ = surface.draw_text(&font, text, 5.0, 26.0, BLACK);
                    if let Ok(rgba) = surface.read_pixels() {
                        assert_eq!(rgba.len(), 160 * 40 * 4);
                    }
                }
                Err(error) => {
                    assert!(
                        matches!(error.kind(), ErrorKind::BadFont | ErrorKind::TooLarge),
                        "{name} with byte {at} flipped: unexpected {error}"
                    );
                    refused += 1;
                }
            }
        }
    }
    let grown = feather_gfx::process_private_bytes().saturating_sub(before);
    println!(
        "damaged fonts: {accepted} accepted and used, {refused} refused; private bytes grew by {grown}"
    );
    assert!(accepted > 500 && refused > 500);
    // A header that claims gigabytes must not get them.
    assert!(grown < 64 << 20, "{grown} bytes kept after damaged fonts");
}
