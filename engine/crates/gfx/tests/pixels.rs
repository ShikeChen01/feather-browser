//! Pixel-probe tests: everything is drawn off-screen and checked by reading
//! pixels back, never by comparing against stored images, so the results do
//! not depend on the exact anti-aliasing of this machine's fonts.

#[cfg(windows)]
use std::ffi::c_void;
use std::path::PathBuf;

use feather_gfx::{
    Color, Context, DisplayItem, ErrorKind, Font, FontDesc, GradientStop, Image, Rect, Sides,
    Surface,
};

const RED: Color = Color::rgb(255, 0, 0);
const GREEN: Color = Color::rgb(0, 255, 0);
const BLUE: Color = Color::rgb(0, 0, 255);
const WHITE: Color = Color::WHITE;
const BLACK: Color = Color::BLACK;

/// The four quadrant colours of the image fixtures (see
/// `tests/data/make_fixtures.py`), with the device pixel at each one's centre.
const QUADRANTS: [((u32, u32), Color); 4] = [
    ((4, 4), Color::rgb(220, 40, 40)),
    ((12, 4), Color::rgb(40, 180, 60)),
    ((4, 12), Color::rgb(40, 60, 200)),
    ((12, 12), Color::rgb(240, 240, 240)),
];

/// A snapshot of a surface or image for probing.
struct Pixels {
    width: u32,
    height: u32,
    rgba: Vec<u8>,
}

impl Pixels {
    fn of(surface: &Surface) -> Pixels {
        let rgba = surface.read_pixels().expect("read pixels");
        assert_eq!(
            rgba.len(),
            surface.width() as usize * surface.height() as usize * 4
        );
        Pixels {
            width: surface.width(),
            height: surface.height(),
            rgba,
        }
    }

    fn of_image(image: &Image) -> Pixels {
        let rgba = image.to_rgba().expect("image pixels");
        Pixels {
            width: image.width(),
            height: image.height(),
            rgba,
        }
    }

    fn at(&self, x: u32, y: u32) -> Color {
        assert!(
            x < self.width && y < self.height,
            "probe ({x}, {y}) is off the surface"
        );
        let i = (y as usize * self.width as usize + x as usize) * 4;
        Color::rgba(
            self.rgba[i],
            self.rgba[i + 1],
            self.rgba[i + 2],
            self.rgba[i + 3],
        )
    }

    /// How many pixels inside the device-pixel box differ from `background`,
    /// and how many outside it do.
    fn changed(&self, background: Color, x0: u32, y0: u32, x1: u32, y1: u32) -> (usize, usize) {
        let (mut inside, mut outside) = (0, 0);
        for y in 0..self.height {
            for x in 0..self.width {
                if self.at(x, y) == background {
                    continue;
                }
                if x >= x0 && x < x1 && y >= y0 && y < y1 {
                    inside += 1;
                } else {
                    outside += 1;
                }
            }
        }
        (inside, outside)
    }
}

fn near(a: Color, b: Color, tolerance: u8) -> bool {
    a.r.abs_diff(b.r) <= tolerance
        && a.g.abs_diff(b.g) <= tolerance
        && a.b.abs_diff(b.b) <= tolerance
        && a.a.abs_diff(b.a) <= tolerance
}

fn white_surface(width: u32, height: u32, scale: f32) -> Surface {
    let mut surface = Surface::new(width, height, scale).expect("surface");
    surface.clear(WHITE).expect("clear");
    surface
}

fn font(families: &[&str], size: f32) -> Font {
    Font::new(&FontDesc::new(families, size)).expect("font")
}

fn fixture(name: &str) -> Vec<u8> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/data")
        .join(name);
    std::fs::read(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

// ---- Rectangles, clips, borders ---------------------------------------------

#[test]
fn new_surface_is_transparent() {
    let surface = Surface::new(8, 4, 1.0).unwrap();
    assert_eq!(
        (surface.width(), surface.height(), surface.scale()),
        (8, 4, 1.0)
    );
    let pixels = Pixels::of(&surface);
    assert!(pixels.rgba.iter().all(|&byte| byte == 0));
}

#[test]
fn filled_rectangle_has_its_colour_inside_and_the_background_outside() {
    let mut surface = white_surface(100, 80, 1.0);
    surface
        .fill_rect(Rect::new(20.0, 10.0, 40.0, 30.0), RED)
        .unwrap();
    let pixels = Pixels::of(&surface);

    // Centre and the four inside corners.
    for (x, y) in [(40, 25), (20, 10), (59, 10), (20, 39), (59, 39)] {
        assert_eq!(pixels.at(x, y), RED, "inside at ({x}, {y})");
    }
    // Just outside each edge, and far away.
    for (x, y) in [(19, 25), (60, 25), (40, 9), (40, 40), (0, 0), (99, 79)] {
        assert_eq!(pixels.at(x, y), WHITE, "outside at ({x}, {y})");
    }
    assert_eq!(pixels.changed(WHITE, 20, 10, 60, 40), (40 * 30, 0));
}

#[test]
fn scale_factor_maps_css_pixels_to_device_pixels() {
    let mut surface = white_surface(200, 160, 2.0);
    surface
        .fill_rect(Rect::new(20.0, 10.0, 40.0, 30.0), BLUE)
        .unwrap();
    let pixels = Pixels::of(&surface);
    assert_eq!(pixels.changed(WHITE, 40, 20, 120, 80), (80 * 60, 0));
    assert_eq!(pixels.at(40, 20), BLUE);
    assert_eq!(pixels.at(119, 79), BLUE);
    assert_eq!(pixels.at(39, 20), WHITE);
}

#[test]
fn fractional_scale_and_edges_are_anti_aliased() {
    // At 1.5x a rectangle from 1 to 3 CSS pixels covers device pixels 1.5 to
    // 4.5: half of pixel 1, all of 2 and 3, half of pixel 4.
    let mut surface = white_surface(9, 9, 1.5);
    surface
        .fill_rect(Rect::new(1.0, 1.0, 2.0, 2.0), BLACK)
        .unwrap();
    let pixels = Pixels::of(&surface);
    assert_eq!(pixels.at(0, 2), WHITE);
    assert!(
        near(pixels.at(1, 2), Color::rgb(128, 128, 128), 2),
        "{:?}",
        pixels.at(1, 2)
    );
    assert_eq!(pixels.at(2, 2), BLACK);
    assert_eq!(pixels.at(3, 3), BLACK);
    assert!(
        near(pixels.at(4, 3), Color::rgb(128, 128, 128), 2),
        "{:?}",
        pixels.at(4, 3)
    );
    assert_eq!(pixels.at(5, 3), WHITE);
}

#[test]
fn surfaces_work_up_to_the_largest_side() {
    for (width, height) in [(Surface::MAX_SIDE, 4), (4, Surface::MAX_SIDE)] {
        let mut surface = white_surface(width, height, 1.0);
        let last = Rect::new(width as f32 - 2.0, height as f32 - 2.0, 2.0, 2.0);
        surface.fill_rect(last, RED).unwrap();
        let pixels = Pixels::of(&surface);
        assert_eq!(pixels.at(width - 1, height - 1), RED);
        assert_eq!(pixels.at(width - 3, height - 3), WHITE);
        assert_eq!(pixels.at(0, 0), WHITE);
    }
}

#[test]
fn translucent_fill_blends_over_what_is_there() {
    let mut surface = white_surface(20, 20, 1.0);
    surface
        .fill_rect(Rect::new(0.0, 0.0, 10.0, 20.0), Color::rgba(0, 0, 0, 128))
        .unwrap();
    let pixels = Pixels::of(&surface);
    assert!(
        near(pixels.at(5, 10), Color::rgb(127, 127, 127), 1),
        "{:?}",
        pixels.at(5, 10)
    );
    assert_eq!(pixels.at(15, 10), WHITE);
}

#[test]
fn clear_replaces_instead_of_blending() {
    let mut surface = white_surface(10, 10, 1.0);
    surface.clear(Color::rgba(255, 0, 0, 128)).unwrap();
    let pixel = Pixels::of(&surface).at(5, 5);
    assert_eq!(pixel.a, 128);
    assert!(near(pixel, Color::rgba(255, 0, 0, 128), 1), "{pixel:?}");
}

#[test]
fn clip_is_honoured_and_nests() {
    let mut surface = white_surface(100, 100, 1.0);
    let everything = Rect::new(0.0, 0.0, 100.0, 100.0);

    surface
        .push_clip(Rect::new(10.0, 10.0, 50.0, 50.0))
        .unwrap();
    surface.fill_rect(everything, RED).unwrap();
    // The inner clip reaches outside the outer one; only the overlap counts.
    surface
        .push_clip(Rect::new(40.0, 40.0, 50.0, 50.0))
        .unwrap();
    surface.fill_rect(everything, BLUE).unwrap();
    surface.pop_clip().unwrap();
    surface.pop_clip().unwrap();
    surface
        .fill_rect(Rect::new(90.0, 90.0, 10.0, 10.0), GREEN)
        .unwrap();

    let pixels = Pixels::of(&surface);
    assert_eq!(pixels.at(10, 10), RED);
    assert_eq!(pixels.at(39, 39), RED);
    assert_eq!(pixels.at(40, 40), BLUE);
    assert_eq!(pixels.at(59, 59), BLUE);
    assert_eq!(
        pixels.at(60, 60),
        WHITE,
        "inside the inner clip but outside the outer"
    );
    assert_eq!(pixels.at(9, 30), WHITE);
    assert_eq!(pixels.at(30, 60), WHITE);
    assert_eq!(
        pixels.at(95, 95),
        GREEN,
        "drawing is unclipped again after the pops"
    );
    assert_eq!(pixels.changed(WHITE, 10, 10, 60, 60).0, 50 * 50);
}

#[test]
fn clip_stays_in_force_across_a_read() {
    let mut surface = white_surface(40, 40, 1.0);
    surface.push_clip(Rect::new(0.0, 0.0, 20.0, 40.0)).unwrap();
    assert_eq!(Pixels::of(&surface).at(5, 5), WHITE);
    surface
        .fill_rect(Rect::new(0.0, 0.0, 40.0, 40.0), RED)
        .unwrap();
    surface.pop_clip().unwrap();
    let pixels = Pixels::of(&surface);
    assert_eq!(pixels.at(19, 20), RED);
    assert_eq!(pixels.at(20, 20), WHITE);
}

#[test]
fn popping_without_a_push_is_an_error() {
    let mut surface = white_surface(10, 10, 1.0);
    assert_eq!(surface.pop_clip().unwrap_err().kind(), ErrorKind::ClipStack);
    // The surface is still usable.
    surface
        .fill_rect(Rect::new(0.0, 0.0, 10.0, 10.0), RED)
        .unwrap();
    assert_eq!(Pixels::of(&surface).at(5, 5), RED);
}

#[test]
fn stroke_lies_just_inside_the_rectangle() {
    let mut surface = white_surface(80, 60, 1.0);
    surface
        .stroke_rect(Rect::new(10.0, 10.0, 50.0, 30.0), 3.0, BLUE)
        .unwrap();
    let pixels = Pixels::of(&surface);
    // Each side is three pixels thick, starting at the rectangle's edge.
    for (x, y) in [
        (10, 10),
        (12, 12),
        (59, 39),
        (57, 37),
        (30, 10),
        (30, 12),
        (10, 25),
        (59, 25),
    ] {
        assert_eq!(pixels.at(x, y), BLUE, "stroke at ({x}, {y})");
    }
    for (x, y) in [
        (13, 13),
        (30, 13),
        (56, 36),
        (30, 25),
        (9, 9),
        (60, 40),
        (30, 9),
        (30, 40),
    ] {
        assert_eq!(pixels.at(x, y), WHITE, "not stroke at ({x}, {y})");
    }
    let band = 50 * 30 - 44 * 24;
    assert_eq!(pixels.changed(WHITE, 10, 10, 60, 40), (band, 0));
}

#[test]
fn translucent_stroke_does_not_double_up_at_the_corners() {
    let mut surface = white_surface(40, 40, 1.0);
    surface
        .stroke_rect(
            Rect::new(5.0, 5.0, 30.0, 30.0),
            4.0,
            Color::rgba(0, 0, 0, 128),
        )
        .unwrap();
    let pixels = Pixels::of(&surface);
    assert_eq!(
        pixels.at(6, 6),
        pixels.at(20, 6),
        "corner and edge are the same grey"
    );
}

#[test]
fn border_sides_have_their_own_widths_and_colours() {
    let mut surface = white_surface(120, 100, 1.0);
    let yellow = Color::rgb(255, 255, 0);
    surface
        .draw_border(
            Rect::new(10.0, 10.0, 100.0, 80.0),
            Sides::new(4.0, 8.0, 12.0, 16.0),
            Sides::new(RED, GREEN, BLUE, yellow),
        )
        .unwrap();
    let pixels = Pixels::of(&surface);

    // Middle of each side, at its outer and inner edge.
    assert_eq!(pixels.at(60, 10), RED);
    assert_eq!(pixels.at(60, 13), RED);
    assert_eq!(pixels.at(60, 14), WHITE);
    assert_eq!(pixels.at(109, 50), GREEN);
    assert_eq!(pixels.at(102, 50), GREEN);
    assert_eq!(pixels.at(101, 50), WHITE);
    assert_eq!(pixels.at(60, 89), BLUE);
    assert_eq!(pixels.at(60, 78), BLUE);
    assert_eq!(pixels.at(60, 77), WHITE);
    assert_eq!(pixels.at(10, 50), yellow);
    assert_eq!(pixels.at(25, 50), yellow);
    assert_eq!(pixels.at(26, 50), WHITE);

    // Corners are split along the diagonal between the two sides.
    assert_eq!(
        pixels.at(22, 11),
        RED,
        "top-left corner, above the diagonal"
    );
    assert_eq!(
        pixels.at(11, 13),
        yellow,
        "top-left corner, below the diagonal"
    );
    assert_eq!(
        pixels.at(108, 87),
        GREEN,
        "bottom-right corner, right of the diagonal"
    );
    assert_eq!(
        pixels.at(103, 88),
        BLUE,
        "bottom-right corner, left of the diagonal"
    );

    // The border covers its band completely and nothing else: every pixel of
    // the band is one of the four colours, with no background on the seams.
    let band = 100 * 80 - (100 - 16 - 8) * (80 - 4 - 12);
    assert_eq!(pixels.changed(WHITE, 10, 10, 110, 90), (band, 0));
    for y in 10..90 {
        for x in 10..110 {
            let pixel = pixels.at(x, y);
            assert!(
                [RED, GREEN, BLUE, yellow, WHITE].contains(&pixel),
                "({x}, {y}) is {pixel:?}"
            );
        }
    }
}

#[test]
fn border_with_a_zero_width_side_skips_it() {
    let mut surface = white_surface(60, 60, 1.0);
    surface
        .draw_border(
            Rect::new(10.0, 10.0, 40.0, 40.0),
            Sides::new(0.0, 0.0, 5.0, 0.0),
            Sides::all(RED),
        )
        .unwrap();
    let pixels = Pixels::of(&surface);
    assert_eq!(pixels.changed(WHITE, 10, 45, 50, 50), (40 * 5, 0));
}

// ---- Text measurement -------------------------------------------------------

#[test]
fn wide_letters_measure_wider_than_narrow_ones() {
    for family in ["serif", "sans-serif"] {
        let font = font(&[family], 16.0);
        let wide = font.measure("WWWW").unwrap().width;
        let narrow = font.measure("iiii").unwrap().width;
        assert!(
            wide > narrow * 2.0,
            "{family}: WWWW = {wide}, iiii = {narrow}"
        );
        assert!(narrow > 0.0);
    }
}

#[test]
fn monospace_letters_all_have_the_same_advance() {
    let font = font(&["monospace"], 16.0);
    let wide = font.measure("WWWW").unwrap();
    let narrow = font.measure("iiii").unwrap();
    assert!(
        (wide.width - narrow.width).abs() < 0.01,
        "{} vs {}",
        wide.width,
        narrow.width
    );
    for pair in wide.advances.windows(2) {
        assert!((pair[1] - pair[0] - wide.width / 4.0).abs() < 0.01);
    }
}

#[test]
fn advances_do_not_decrease_and_end_at_the_width() {
    let font = font(&["serif"], 18.0);
    let samples = [
        "",
        "a",
        "The quick brown fox jumps over the lazy dog.",
        "  leading and trailing  ",
        "office waffle fjord AVATAR To",
        "e\u{301}a\u{308}\u{304} combining",
        "\u{1F600}\u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467} emoji",
        "\u{4F60}\u{597D}\u{FF0C}\u{4E16}\u{754C}",
        "\u{645}\u{631}\u{62D}\u{628}\u{627} \u{628}\u{627}\u{644}\u{639}\u{627}\u{644}\u{645}",
        "mixed \u{5E9}\u{5DC}\u{5D5}\u{5DD} text",
        "tab\there\nnewline\r\n",
    ];
    for text in samples {
        let measured = font.measure(text).unwrap();
        let advances = &measured.advances;
        assert_eq!(advances.len(), text.chars().count() + 1, "{text:?}");
        assert_eq!(advances[0], 0.0, "{text:?}");
        assert_eq!(*advances.last().unwrap(), measured.width, "{text:?}");
        assert!(
            advances.windows(2).all(|pair| pair[0] <= pair[1]),
            "{text:?}: {advances:?}"
        );
        assert_eq!(font.width(text).unwrap(), measured.width, "{text:?}");
        if !text.is_empty() {
            assert!(measured.width > 0.0, "{text:?}");
        }
    }
}

#[test]
fn advances_give_the_width_of_any_prefix() {
    let font = font(&["sans-serif"], 16.0);
    // No kerning pairs across the boundaries used here, so measuring a part
    // alone must agree with the advances of the whole.
    let text = "hello world again";
    let whole = font.measure(text).unwrap();
    let hello = font.width("hello").unwrap();
    let hello_world = font.width("hello world").unwrap();
    assert!(
        (whole.advances[5] - hello).abs() < 0.01,
        "{} vs {hello}",
        whole.advances[5]
    );
    assert!((whole.advances[11] - hello_world).abs() < 0.01);
    assert!((whole.advances[11] - whole.advances[6] - font.width("world").unwrap()).abs() < 0.01);
}

#[test]
fn a_cluster_shares_its_advance_between_its_chars() {
    let font = font(&["sans-serif"], 20.0);
    // "e" followed by a combining acute accent is one cluster of two chars.
    let combined = font.measure("e\u{301}").unwrap();
    let plain = font.measure("e").unwrap();
    assert_eq!(combined.advances.len(), 3);
    assert!(
        (combined.width - plain.width).abs() < 0.5,
        "the accent adds no advance"
    );
    assert!((combined.advances[1] - combined.width / 2.0).abs() < 0.01);
    // A character outside the BMP is one char, not two.
    assert_eq!(font.measure("\u{1F600}").unwrap().advances.len(), 2);
}

#[test]
fn long_runs_measure_like_short_ones() {
    // Long enough to leave the stack buffers the native side uses for short
    // runs, in both UTF-16 units and clusters.
    let font = font(&["sans-serif"], 16.0);
    let unit = "abcdefghi ";
    let text = unit.repeat(600);
    let measured = font.measure(&text).unwrap();
    assert_eq!(measured.advances.len(), 6001);
    assert!(measured.advances.windows(2).all(|pair| pair[0] < pair[1]));
    let expected = font.width(unit).unwrap() * 600.0;
    assert!(
        (measured.width - expected).abs() < expected * 0.001,
        "{} vs {expected}",
        measured.width
    );
    // The advances are right all the way along, not only at the end.
    assert!((measured.advances[3000] - expected / 2.0).abs() < expected * 0.001);

    let pair = "\u{4F60}\u{597D}";
    let measured = font.measure(&pair.repeat(400)).unwrap();
    assert_eq!(measured.advances.len(), 801);
    assert!((measured.width - font.width(pair).unwrap() * 400.0).abs() < 1.0);

    let mut surface = white_surface(200, 30, 1.0);
    surface.draw_text(&font, &text, 2.0, 20.0, BLACK).unwrap();
    assert!(Pixels::of(&surface).changed(WHITE, 0, 0, 200, 30).0 > 200);
}

#[test]
fn bold_is_at_least_as_wide_as_regular() {
    let text = "The quick brown fox";
    for family in ["serif", "sans-serif", "Segoe UI"] {
        let regular = Font::new(&FontDesc::new(&[family], 16.0)).unwrap();
        let bold = Font::new(&FontDesc::new(&[family], 16.0).weight(700)).unwrap();
        let (regular, bold) = (regular.width(text).unwrap(), bold.width(text).unwrap());
        assert!(bold >= regular, "{family}: bold {bold} < regular {regular}");
    }
}

#[test]
fn whitespace_is_measured_as_given() {
    let font = font(&["serif"], 16.0);
    let space = font.width(" ").unwrap();
    assert!(space > 0.0);
    assert!((font.width("   ").unwrap() - 3.0 * space).abs() < 0.01);
    let tight = font.width("a b").unwrap();
    assert!((font.width("a   b").unwrap() - tight - 2.0 * space).abs() < 0.01);
    assert!(
        (font.width("a b  ").unwrap() - tight - 2.0 * space).abs() < 0.01,
        "trailing"
    );
    assert!(
        (font.width("  a b").unwrap() - tight - 2.0 * space).abs() < 0.01,
        "leading"
    );
    // Tabs and line breaks do not start a new line: each is one space wide.
    assert!((font.width("a\tb").unwrap() - tight).abs() < 0.01);
    assert!((font.width("a\nb").unwrap() - tight).abs() < 0.01);
    assert!((font.width("a\r\nb").unwrap() - tight - space).abs() < 0.01);
}

#[test]
fn width_scales_with_font_size() {
    let small = font(&["sans-serif"], 10.0).width("Feather").unwrap();
    let large = font(&["sans-serif"], 40.0).width("Feather").unwrap();
    assert!((large / small - 4.0).abs() < 0.05, "{large} / {small}");
}

#[test]
fn zero_size_font_measures_and_draws_nothing() {
    let font = font(&["serif"], 0.0);
    let measured = font.measure("abc").unwrap();
    assert_eq!(measured.width, 0.0);
    assert_eq!(measured.advances, vec![0.0; 4]);
    assert_eq!(font.metrics().ascent, 0.0);
    let mut surface = white_surface(20, 20, 1.0);
    surface.draw_text(&font, "abc", 2.0, 10.0, BLACK).unwrap();
    assert_eq!(Pixels::of(&surface).changed(WHITE, 0, 0, 0, 0), (0, 0));
}

// ---- Fonts ------------------------------------------------------------------

#[test]
fn first_installed_family_wins_and_generics_resolve() {
    #[cfg(windows)]
    {
        assert_eq!(font(&["serif"], 16.0).family(), "Times New Roman");
        assert_eq!(font(&["sans-serif"], 16.0).family(), "Arial");
        assert_eq!(font(&["monospace"], 16.0).family(), "Consolas");
        assert_eq!(
            font(&["SANS-SERIF"], 16.0).family(),
            "Arial",
            "generic names ignore case"
        );
        assert_eq!(
            font(&["No Such Font 7f3a", "Georgia", "serif"], 16.0).family(),
            "Georgia"
        );
        assert_eq!(
            font(&["No Such Font 7f3a", " sans-serif "], 16.0).family(),
            "Arial"
        );
        assert_eq!(
            font(&["segoe ui"], 16.0).family(),
            "Segoe UI",
            "family names ignore case"
        );
        // Nothing usable: the default serif, not an error.
        assert_eq!(
            font(&["No Such Font 7f3a"], 16.0).family(),
            "Times New Roman"
        );
        assert_eq!(font(&[] as &[&str], 16.0).family(), "Times New Roman");
        assert_eq!(font(&["", "\u{0}", "Arial"], 16.0).family(), "Arial");
    }
    #[cfg(unix)]
    {
        let serif = font(&["serif"], 16.0).family().to_owned();
        let sans = font(&["sans-serif"], 16.0).family().to_owned();
        let mono = font(&["monospace"], 16.0).family().to_owned();
        assert!(!serif.is_empty() && !sans.is_empty() && !mono.is_empty());
        assert_ne!(serif, mono);
        assert_eq!(
            font(&["SANS-SERIF"], 16.0).family(),
            sans,
            "generic names ignore case"
        );
        assert_eq!(
            font(&["No Such Font 7f3a", " sans-serif "], 16.0).family(),
            sans
        );
        assert_eq!(
            font(&[&sans.to_lowercase()], 16.0).family(),
            sans,
            "family names ignore case"
        );
        // Nothing usable: the default serif, not an error.
        assert_eq!(font(&["No Such Font 7f3a"], 16.0).family(), serif);
        assert_eq!(font(&[] as &[&str], 16.0).family(), serif);
        assert_eq!(font(&["", "\u{0}", "sans-serif"], 16.0).family(), sans);
    }
}

#[cfg(windows)]
#[test]
fn gdi_style_family_names_are_found() {
    // DirectWrite files these faces under "Arial" and "Segoe UI"; pages name
    // them the way GDI does.
    let black = font(&["Arial Black", "monospace"], 16.0);
    assert_eq!(black.family(), "Arial");
    let regular = font(&["Arial"], 16.0);
    assert!(black.width("heavy").unwrap() > regular.width("heavy").unwrap() * 1.1);

    let light = font(&["Segoe UI Light", "monospace"], 16.0);
    assert_eq!(light.family(), "Segoe UI");
}

#[test]
fn font_metrics_are_plausible() {
    for family in ["serif", "sans-serif", "monospace"] {
        let font = font(&[family], 20.0);
        let m = font.metrics();
        assert!(m.ascent > 10.0 && m.ascent < 30.0, "{family}: {m:?}");
        assert!(m.descent > 2.0 && m.descent < 10.0, "{family}: {m:?}");
        assert!(m.line_gap >= 0.0 && m.line_gap < 10.0, "{family}: {m:?}");
        assert!(
            m.x_height > 6.0 && m.x_height < m.cap_height,
            "{family}: {m:?}"
        );
        assert!(m.cap_height < m.ascent, "{family}: {m:?}");
        assert!(
            m.underline_offset > 0.0 && m.underline_thickness > 0.0,
            "{family}: {m:?}"
        );
        assert!(
            m.strikethrough_offset < 0.0 && m.strikethrough_thickness > 0.0,
            "{family}: {m:?}"
        );
        assert_eq!(font.size(), 20.0);

        // Metrics are proportional to the size.
        let double = Font::new(&FontDesc::new(&[family], 40.0))
            .unwrap()
            .metrics();
        assert!((double.ascent - 2.0 * m.ascent).abs() < 0.01);
        assert!((double.x_height - 2.0 * m.x_height).abs() < 0.01);
    }
}

#[test]
fn italic_and_weight_are_part_of_the_description() {
    let desc = FontDesc::new(&["serif"], 16.0);
    assert_eq!((desc.weight, desc.italic), (400, false));
    let italic = desc.clone().italic(true).weight(700);
    assert_ne!(desc, italic);
    assert_eq!(
        italic,
        FontDesc::new(&["serif"], 16.0).weight(700).italic(true)
    );

    let upright = Font::new(&desc).unwrap();
    let slanted = Font::new(&desc.clone().italic(true)).unwrap();
    assert!(slanted.desc().italic);
    // Times New Roman's italic is a different design with different widths.
    let text = "different widths";
    assert_ne!(upright.width(text).unwrap(), slanted.width(text).unwrap());

    // Out-of-range weights are clamped rather than rejected.
    assert!(Font::new(&desc.clone().weight(0)).is_ok());
    assert!(Font::new(&desc.clone().weight(u16::MAX)).is_ok());
}

#[test]
fn font_clones_share_one_font() {
    let first = font(&["serif"], 16.0);
    let second = first.clone();
    drop(first);
    assert!(second.width("still alive").unwrap() > 0.0);
}

// ---- Text drawing -----------------------------------------------------------

#[test]
fn text_changes_pixels_inside_its_measured_box_and_none_outside() {
    for (family, scale) in [
        ("serif", 1.0),
        ("sans-serif", 1.0),
        ("monospace", 1.0),
        ("serif", 2.0),
    ] {
        let font = font(&[family], 20.0);
        let text = "Hello, Feather";
        let width = font.measure(text).unwrap().width;
        let metrics = font.metrics();
        let (x, baseline) = (30.0_f32, 50.0_f32);

        let mut surface = white_surface((260.0 * scale) as u32, (100.0 * scale) as u32, scale);
        surface.draw_text(&font, text, x, baseline, BLACK).unwrap();
        let pixels = Pixels::of(&surface);

        let x0 = (x * scale).floor() as u32;
        let x1 = ((x + width) * scale).ceil() as u32;
        let y0 = ((baseline - metrics.ascent) * scale).floor() as u32;
        let y1 = ((baseline + metrics.descent) * scale).ceil() as u32;
        let (inside, outside) = pixels.changed(WHITE, x0, y0, x1, y1);
        assert!(
            inside > 200,
            "{family} at {scale}x: only {inside} pixels drawn"
        );
        assert_eq!(
            outside, 0,
            "{family} at {scale}x: pixels outside the measured box"
        );

        // The ink reaches both ends of the box: the measured width is the
        // width of what was drawn, give or take the side bearings.
        let columns_with_ink =
            |from: u32, to: u32| (from..to).any(|px| (y0..y1).any(|py| pixels.at(px, py) != WHITE));
        let slack = (4.0 * scale) as u32;
        assert!(
            columns_with_ink(x0, x0 + slack),
            "{family}: nothing at the left end"
        );
        assert!(
            columns_with_ink(x1 - slack, x1),
            "{family}: nothing at the right end"
        );

        // Letters stand on the baseline: there is ink just above it, and the
        // only ink below it is the comma's tail.
        let above = ((baseline - 2.0) * scale) as u32;
        assert!(
            (x0..x1).any(|px| pixels.at(px, above) != WHITE),
            "{family}: no ink on baseline"
        );
    }
}

#[test]
fn text_is_anti_aliased_in_the_requested_colour() {
    let font = font(&["serif"], 32.0);
    let mut surface = white_surface(200, 60, 1.0);
    surface.draw_text(&font, "Shape", 10.0, 40.0, RED).unwrap();
    let pixels = Pixels::of(&surface);
    let (mut solid, mut partial) = (0, 0);
    for y in 0..60 {
        for x in 0..200 {
            let pixel = pixels.at(x, y);
            // Red ink over white only ever lowers green and blue, equally.
            assert_eq!(pixel.r, 255, "({x}, {y}) is {pixel:?}");
            assert_eq!(
                pixel.g, pixel.b,
                "({x}, {y}) is {pixel:?}: greyscale coverage expected"
            );
            match pixel.g {
                0 => solid += 1,
                255 => {}
                _ => partial += 1,
            }
        }
    }
    assert!(solid > 50, "{solid} fully covered pixels");
    assert!(partial > 50, "{partial} partly covered pixels");
}

#[test]
fn non_latin_text_measures_and_draws_through_font_fallback() {
    // Times New Roman / Liberation Serif has no Chinese glyphs, and none of
    // these scripts are in monospace, so every sample needs system fallback.
    #[cfg(windows)]
    let samples = [
        (
            "Chinese",
            "\u{4F60}\u{597D}\u{4E16}\u{754C}",
            "\u{4F60}",
            "\u{597D}",
        ),
        (
            "Arabic",
            "\u{645}\u{631}\u{62D}\u{628}\u{627}",
            "\u{645}",
            "\u{62D}",
        ),
        (
            "Japanese",
            "\u{3053}\u{3093}\u{306B}\u{3061}\u{306F}",
            "\u{3053}",
            "\u{306B}",
        ),
        (
            "Hindi",
            "\u{928}\u{92E}\u{938}\u{94D}\u{924}\u{947}",
            "\u{928}",
            "\u{92E}",
        ),
        ("Korean", "\u{C548}\u{B155}", "\u{C548}", "\u{B155}"),
    ];
    #[cfg(unix)]
    let samples = [
        (
            "Chinese",
            "\u{4F60}\u{597D}\u{4E16}\u{754C}",
            "\u{4F60}",
            "\u{597D}",
        ),
        (
            "Arabic",
            "\u{645}\u{631}\u{62D}\u{628}\u{627}",
            "\u{645}",
            "\u{62D}",
        ),
        (
            "Japanese",
            "\u{3053}\u{3093}\u{306B}\u{3061}\u{306F}",
            "\u{3053}",
            "\u{306B}",
        ),
        (
            "Hebrew",
            "\u{5E9}\u{5DC}\u{5D5}\u{5DD}",
            "\u{5E9}",
            "\u{5DC}",
        ),
    ];
    for family in ["serif", "monospace"] {
        let font = font(&[family], 24.0);
        let draw = |text: &str| {
            let mut surface = white_surface(240, 80, 1.0);
            surface.draw_text(&font, text, 10.0, 50.0, BLACK).unwrap();
            Pixels::of(&surface)
        };
        for (script, text, one, other) in samples {
            let measured = font.measure(text).unwrap();
            assert!(measured.width > 0.0, "{script} in {family}: zero width");
            assert_eq!(measured.advances.len(), text.chars().count() + 1);

            let drawn = draw(text);
            let (ink, _) = drawn.changed(WHITE, 0, 0, 240, 80);
            assert!(ink > 100, "{script} in {family}: only {ink} pixels drawn");

            // Without fallback every character would be the same "missing
            // glyph" box. Two different characters must look different.
            assert!(
                draw(one).rgba != draw(other).rgba,
                "{script} in {family}: two different characters drew identically"
            );
        }
    }
}

#[test]
fn right_to_left_text_fills_its_measured_width_from_the_left_edge() {
    let font = font(&["sans-serif"], 24.0);
    let text =
        "\u{645}\u{631}\u{62D}\u{628}\u{627} \u{628}\u{627}\u{644}\u{639}\u{627}\u{644}\u{645}";
    let width = font.measure(text).unwrap().width;
    let mut surface = white_surface(300, 80, 1.0);
    surface.draw_text(&font, text, 20.0, 50.0, BLACK).unwrap();
    let pixels = Pixels::of(&surface);
    let (inside, outside) = pixels.changed(WHITE, 20, 0, (20.0 + width).ceil() as u32, 80);
    assert!(inside > 200);
    assert_eq!(outside, 0, "Arabic ink outside x .. x + width");
}

#[cfg(windows)]
#[test]
fn emoji_draw_in_their_own_colours() {
    let font = font(&["sans-serif"], 40.0);
    let mut surface = white_surface(80, 80, 1.0);
    surface
        .draw_text(&font, "\u{1F600}", 10.0, 55.0, BLACK)
        .unwrap();
    let pixels = Pixels::of(&surface);
    let colourful = (0..80)
        .flat_map(|y| (0..80).map(move |x| (x, y)))
        .filter(|&(x, y)| {
            let pixel = pixels.at(x, y);
            pixel.r.abs_diff(pixel.b) > 60
        })
        .count();
    assert!(
        colourful > 100,
        "the grinning face has {colourful} coloured pixels"
    );
}

// ---- Images -----------------------------------------------------------------

#[test]
fn decodes_png_jpeg_gif_and_bmp() {
    for (name, tolerance) in [
        ("quad.png", 0),
        ("quad.bmp", 0),
        ("quad.gif", 0),
        ("anim.gif", 0),
        ("quad.jpg", 6),
    ] {
        let image = Image::decode(&fixture(name)).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!((image.width(), image.height()), (16, 16), "{name}");
        let pixels = Pixels::of_image(&image);
        for ((x, y), expected) in QUADRANTS {
            let got = pixels.at(x, y);
            assert!(
                near(got, expected, tolerance),
                "{name} at ({x}, {y}): {got:?}"
            );
        }
    }
}

#[test]
fn decodes_webp_when_the_codec_is_installed() {
    match Image::decode(&fixture("quad.webp")) {
        Ok(image) => {
            assert_eq!((image.width(), image.height()), (16, 16));
            let pixels = Pixels::of_image(&image);
            for ((x, y), expected) in QUADRANTS {
                assert_eq!(pixels.at(x, y), expected, "webp at ({x}, {y})");
            }
            println!("webp: decoded by the system codec");
        }
        Err(error) => {
            assert_eq!(error.kind(), ErrorKind::UnsupportedImage, "{error}");
            println!("webp: no system codec installed, skipped ({error})");
        }
    }
}

#[test]
fn decoded_alpha_is_straight() {
    let image = Image::decode(&fixture("alpha.png")).unwrap();
    let pixels = Pixels::of_image(&image);
    assert_eq!(pixels.at(4, 4), Color::rgb(220, 40, 40));
    assert_eq!(
        pixels.at(12, 12),
        Color::rgba(255, 255, 255, 128),
        "half-transparent white"
    );
    assert_eq!(pixels.at(15, 15), Color::TRANSPARENT);
}

#[test]
fn rgba_pixels_round_trip_through_an_image() {
    let rgba: Vec<u8> = [
        RED,
        GREEN,
        BLUE,
        Color::rgba(255, 255, 255, 128),
        WHITE,
        BLACK,
    ]
    .iter()
    .flat_map(|c| [c.r, c.g, c.b, c.a])
    .collect();
    let image = Image::from_rgba(3, 2, &rgba).unwrap();
    assert_eq!((image.width(), image.height()), (3, 2));
    assert_eq!(image.to_rgba().unwrap(), rgba);
}

#[test]
fn image_draws_scaled_into_its_rectangle() {
    let rgba: Vec<u8> = [RED, GREEN, BLUE, BLACK]
        .iter()
        .flat_map(|c| [c.r, c.g, c.b, c.a])
        .collect();
    let image = Image::from_rgba(2, 2, &rgba).unwrap();
    let mut surface = white_surface(80, 80, 1.0);
    surface
        .draw_image(&image, Rect::new(10.0, 20.0, 60.0, 40.0))
        .unwrap();
    // The surface must not need the image any more once the call returns.
    drop(image);
    let pixels = Pixels::of(&surface);

    // Each source pixel becomes a 30 x 20 block. Bilinear filtering blends
    // between block centres, so a probe half a pixel off-centre is a few
    // percent short of the pure colour.
    assert!(near(pixels.at(25, 30), RED, 16), "{:?}", pixels.at(25, 30));
    assert!(
        near(pixels.at(55, 30), GREEN, 16),
        "{:?}",
        pixels.at(55, 30)
    );
    assert!(near(pixels.at(25, 50), BLUE, 16), "{:?}", pixels.at(25, 50));
    assert!(
        near(pixels.at(55, 50), BLACK, 16),
        "{:?}",
        pixels.at(55, 50)
    );
    // Halfway between red and green is an even mix of the two.
    assert!(
        near(pixels.at(40, 30), Color::rgb(128, 128, 0), 16),
        "{:?}",
        pixels.at(40, 30)
    );
    let (_, outside) = pixels.changed(WHITE, 10, 20, 70, 60);
    assert_eq!(outside, 0);
    for (x, y) in [(10, 20), (69, 20), (10, 59), (69, 59)] {
        assert_ne!(pixels.at(x, y), WHITE, "corner ({x}, {y}) is covered");
    }
}

#[test]
fn image_draws_exactly_at_its_own_size_and_blends_its_alpha() {
    let image = Image::decode(&fixture("alpha.png")).unwrap();
    let mut surface = Surface::new(40, 40, 1.0).unwrap();
    surface.clear(BLACK).unwrap();
    surface
        .draw_image(&image, Rect::new(8.0, 8.0, 16.0, 16.0))
        .unwrap();
    // Drawing the same image twice, and on a second surface, works too.
    let mut other = white_surface(16, 16, 1.0);
    other
        .draw_image(&image, Rect::new(0.0, 0.0, 16.0, 16.0))
        .unwrap();
    surface
        .draw_image(&image, Rect::new(24.0, 24.0, 16.0, 16.0))
        .unwrap();

    let pixels = Pixels::of(&surface);
    for offset in [8, 24] {
        assert_eq!(pixels.at(offset + 4, offset + 4), Color::rgb(220, 40, 40));
        assert_eq!(pixels.at(offset + 12, offset + 4), Color::rgb(40, 180, 60));
        assert_eq!(pixels.at(offset + 4, offset + 12), Color::rgb(40, 60, 200));
        // Half-transparent white over black.
        assert!(near(
            pixels.at(offset + 12, offset + 12),
            Color::rgb(128, 128, 128),
            1
        ));
    }
    assert_eq!(
        pixels.at(23, 23),
        BLACK,
        "the transparent corner pixel shows the background"
    );
    assert_eq!(Pixels::of(&other).at(15, 15), WHITE);
    assert_eq!(Pixels::of(&other).at(4, 4), Color::rgb(220, 40, 40));
}

/// A CRC-32 as PNG chunks use it, to forge a header below.
fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &byte in bytes {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            crc = (crc >> 1) ^ (0xEDB8_8320 & (crc & 1).wrapping_neg());
        }
    }
    !crc
}

#[test]
fn hostile_image_bytes_are_errors_not_crashes() {
    assert_eq!(
        Image::decode(&[]).unwrap_err().kind(),
        ErrorKind::UnsupportedImage
    );
    assert_eq!(
        Image::decode(b"not an image at all").unwrap_err().kind(),
        ErrorKind::UnsupportedImage
    );
    assert_eq!(
        Image::decode(&[0u8; 4096]).unwrap_err().kind(),
        ErrorKind::UnsupportedImage
    );

    // A PNG whose header claims 2 gigapixels on each side. The codec turns
    // it down itself.
    let mut huge = b"\x89PNG\r\n\x1a\n\x00\x00\x00\x0dIHDR".to_vec();
    huge.extend_from_slice(&[
        0x7F, 0xFF, 0xFF, 0xFF, 0x7F, 0xFF, 0xFF, 0xFF, 8, 6, 0, 0, 0,
    ]);
    let crc = crc32(&huge[12..]);
    huge.extend_from_slice(&crc.to_be_bytes());
    huge.extend_from_slice(b"\x00\x00\x00\x00IEND\xae\x42\x60\x82");
    let error = Image::decode(&huge).unwrap_err();
    println!("2^31 x 2^31 png: {error}");
    assert!(
        matches!(
            error.kind(),
            ErrorKind::TooLarge | ErrorKind::BadImage | ErrorKind::UnsupportedImage
        ),
        "huge png: {error}"
    );

    // A 64-byte run-length-encoded bitmap that is a valid 20000 x 20000
    // picture (1.6 GB decoded): the header, two palette entries and an "end
    // of bitmap" code. It is refused by its size before anything is decoded.
    let mut bomb = b"BM".to_vec();
    bomb.extend_from_slice(&64u32.to_le_bytes()); // file size
    bomb.extend_from_slice(&[0; 4]);
    bomb.extend_from_slice(&62u32.to_le_bytes()); // offset of the pixel data
    bomb.extend_from_slice(&40u32.to_le_bytes()); // header size
    bomb.extend_from_slice(&20000i32.to_le_bytes()); // width
    bomb.extend_from_slice(&20000i32.to_le_bytes()); // height
    bomb.extend_from_slice(&1u16.to_le_bytes()); // planes
    bomb.extend_from_slice(&8u16.to_le_bytes()); // bits per pixel
    bomb.extend_from_slice(&1u32.to_le_bytes()); // compression: RLE8
    bomb.extend_from_slice(&2u32.to_le_bytes()); // size of the pixel data
    bomb.extend_from_slice(&[0; 8]); // resolution
    bomb.extend_from_slice(&2u32.to_le_bytes()); // palette entries
    bomb.extend_from_slice(&[0; 4]);
    bomb.extend_from_slice(&[0, 0, 0, 0, 255, 255, 255, 0]); // palette: black, white
    bomb.extend_from_slice(&[0, 1]); // end of bitmap
    assert_eq!(bomb.len(), 64);
    let before = feather_gfx::process_private_bytes();
    let error = Image::decode(&bomb).unwrap_err();
    let grown = feather_gfx::process_private_bytes().saturating_sub(before);
    println!("20000 x 20000 bmp: {error}; private bytes grew by {grown}");
    assert_eq!(error.kind(), ErrorKind::TooLarge, "{error}");
    assert!(
        grown < 16 << 20,
        "{grown} bytes committed for an image that was refused"
    );

    // The same picture at 200 x 100 decodes, so it is the size that was
    // refused and not the format.
    bomb[18..22].copy_from_slice(&200i32.to_le_bytes());
    bomb[22..26].copy_from_slice(&100i32.to_le_bytes());
    let small = Image::decode(&bomb).expect("small run-length-encoded bitmap");
    assert_eq!((small.width(), small.height()), (200, 100));

    // Every truncation and every single-byte corruption of a fixture either
    // decodes or fails cleanly. The JPEG fixture gets two damaged versions
    // rather than thirteen hundred, because the Windows JPEG codec writes to
    // stderr for each one: the few lines like "Corrupt JPEG data" in this
    // test's output are the codec's.
    let (mut decoded, mut rejected) = (0, 0);
    let mut attempt = |name: &str, bytes: &[u8]| match Image::decode(bytes) {
        Ok(image) => {
            assert!(image.width() > 0 && image.height() > 0);
            assert!(image.to_rgba().is_ok());
            decoded += 1;
        }
        Err(error) => {
            assert!(
                matches!(
                    error.kind(),
                    ErrorKind::UnsupportedImage | ErrorKind::BadImage | ErrorKind::TooLarge
                ),
                "{name}: unexpected {error}"
            );
            rejected += 1;
        }
    };
    for name in [
        "quad.png",
        "alpha.png",
        "quad.gif",
        "anim.gif",
        "quad.bmp",
        "quad.webp",
    ] {
        let good = fixture(name);
        for end in 0..good.len() {
            attempt(name, &good[..end]);
        }
        for at in 0..good.len() {
            let mut bad = good.clone();
            bad[at] ^= 0xFF;
            attempt(name, &bad);
        }
    }
    let jpeg = fixture("quad.jpg");
    attempt("quad.jpg cut in half", &jpeg[..jpeg.len() / 2]);
    let mut bad = jpeg.clone();
    bad[jpeg.len() - 40] ^= 0xFF;
    attempt("quad.jpg with a flipped byte", &bad);
    println!("hostile images: {decoded} decoded, {rejected} rejected");
    assert!(rejected > 500);
}

// ---- PNG, display lists, errors ---------------------------------------------

/// A scene with opaque, translucent and transparent parts, and text.
fn paint_scene(surface: &mut Surface, font: &Font) {
    surface
        .fill_rect(Rect::new(4.0, 4.0, 60.0, 40.0), Color::rgb(30, 120, 220))
        .unwrap();
    surface
        .fill_rect(
            Rect::new(40.0, 20.0, 60.0, 40.0),
            Color::rgba(250, 200, 20, 150),
        )
        .unwrap();
    surface
        .stroke_rect(
            Rect::new(2.0, 2.0, 116.0, 76.0),
            2.0,
            Color::rgb(10, 10, 10),
        )
        .unwrap();
    surface
        .draw_text(
            font,
            "PNG \u{4F60}\u{597D}",
            10.0,
            70.0,
            Color::rgb(200, 30, 30),
        )
        .unwrap();
}

#[test]
fn png_written_by_a_surface_decodes_back_to_the_same_pixels() {
    let font = font(&["sans-serif"], 18.0);
    // Left transparent, so the file has every kind of alpha in it.
    let mut surface = Surface::new(120, 80, 1.0).unwrap();
    paint_scene(&mut surface, &font);
    let expected = Pixels::of(&surface);
    assert!(
        expected.rgba.chunks(4).any(|p| p[3] == 0),
        "scene has transparent pixels"
    );
    assert!(
        expected.rgba.chunks(4).any(|p| p[3] == 255),
        "scene has opaque pixels"
    );
    assert!(
        expected.rgba.chunks(4).any(|p| p[3] > 0 && p[3] < 255),
        "scene has translucent pixels"
    );

    let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("round-trip \u{4F60}\u{597D}.png");
    surface.save_png(&path).unwrap();
    let bytes = std::fs::read(&path).unwrap();
    assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n");

    let decoded = Image::decode(&bytes).unwrap();
    assert_eq!((decoded.width(), decoded.height()), (120, 80));
    let actual = decoded.to_rgba().unwrap();
    let different = expected
        .rgba
        .chunks(4)
        .zip(actual.chunks(4))
        .filter(|(a, b)| a != b)
        .count();
    assert_eq!(
        different,
        0,
        "{different} of {} pixels changed in the round trip",
        120 * 80
    );

    // Saving again replaces the file, and saving does not disturb the surface.
    surface.save_png(&path).unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), bytes);
    assert_eq!(Pixels::of(&surface).rgba, expected.rgba);
    std::fs::remove_file(&path).unwrap();
}

#[test]
fn saving_to_an_impossible_path_is_an_io_error() {
    let surface = white_surface(4, 4, 1.0);
    let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("no such directory/x.png");
    assert_eq!(surface.save_png(&path).unwrap_err().kind(), ErrorKind::Io);
    assert_eq!(
        surface.save_png("bad\0name.png").unwrap_err().kind(),
        ErrorKind::InvalidArgument
    );
}

#[test]
fn display_list_draws_the_same_as_the_direct_calls() {
    let font = font(&["sans-serif"], 18.0);
    let image = Image::decode(&fixture("quad.png")).unwrap();
    let clip = Rect::new(10.0, 10.0, 100.0, 60.0);
    let border = Rect::new(60.0, 8.0, 50.0, 30.0);
    let widths = Sides::new(1.0, 2.0, 3.0, 4.0);
    let colors = Sides::new(RED, GREEN, BLUE, BLACK);

    let mut direct = Surface::new(120, 80, 1.0).unwrap();
    direct.clear(WHITE).unwrap();
    direct.push_clip(clip).unwrap();
    paint_scene(&mut direct, &font);
    direct.draw_border(border, widths, colors).unwrap();
    direct
        .draw_image(&image, Rect::new(70.0, 40.0, 32.0, 32.0))
        .unwrap();
    direct.pop_clip().unwrap();

    let mut listed = Surface::new(120, 80, 1.0).unwrap();
    listed
        .draw(&[
            DisplayItem::Clear(WHITE),
            DisplayItem::PushClip(clip),
            DisplayItem::FillRect {
                rect: Rect::new(4.0, 4.0, 60.0, 40.0),
                color: Color::rgb(30, 120, 220),
            },
            DisplayItem::FillRect {
                rect: Rect::new(40.0, 20.0, 60.0, 40.0),
                color: Color::rgba(250, 200, 20, 150),
            },
            DisplayItem::StrokeRect {
                rect: Rect::new(2.0, 2.0, 116.0, 76.0),
                width: 2.0,
                color: Color::rgb(10, 10, 10),
            },
            DisplayItem::Text {
                font: &font,
                text: "PNG \u{4F60}\u{597D}",
                x: 10.0,
                baseline: 70.0,
                color: Color::rgb(200, 30, 30),
            },
            DisplayItem::Border {
                rect: border,
                widths,
                colors,
            },
            DisplayItem::Image {
                image: &image,
                dest: Rect::new(70.0, 40.0, 32.0, 32.0),
            },
            DisplayItem::PopClip,
        ])
        .unwrap();

    let (direct, listed) = (Pixels::of(&direct), Pixels::of(&listed));
    assert!(
        direct.rgba == listed.rgba,
        "display list and direct calls differ"
    );
    // And the scene is really there: clipped background, fill, image.
    assert_eq!(direct.at(5, 5), WHITE);
    assert_eq!(direct.at(20, 15), Color::rgb(30, 120, 220));
    assert_eq!(direct.at(74, 44), Color::rgb(220, 40, 40));
}

#[test]
fn display_list_leaves_the_clip_stack_as_it_found_it() {
    let everything = Rect::new(0.0, 0.0, 40.0, 40.0);
    let mut surface = white_surface(40, 40, 1.0);

    // A list that forgets to pop: the clip does not leak out of the call.
    surface
        .draw(&[DisplayItem::PushClip(Rect::new(0.0, 0.0, 10.0, 10.0))])
        .unwrap();
    surface.fill_rect(everything, RED).unwrap();
    assert_eq!(Pixels::of(&surface).at(30, 30), RED);

    // A list that pops too much: an error, and the caller's clip survives.
    surface.clear(WHITE).unwrap();
    surface.push_clip(Rect::new(0.0, 0.0, 20.0, 40.0)).unwrap();
    let error = surface
        .draw(&[
            DisplayItem::PushClip(Rect::new(0.0, 0.0, 10.0, 40.0)),
            DisplayItem::PopClip,
            DisplayItem::PopClip,
            DisplayItem::FillRect {
                rect: everything,
                color: BLUE,
            },
        ])
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::ClipStack);
    surface.fill_rect(everything, GREEN).unwrap();
    surface.pop_clip().unwrap();
    let pixels = Pixels::of(&surface);
    assert_eq!(
        pixels.at(15, 20),
        GREEN,
        "the caller's clip is still in force"
    );
    assert_eq!(
        pixels.at(25, 20),
        WHITE,
        "nothing after the failing item was drawn"
    );
    assert_eq!(surface.pop_clip().unwrap_err().kind(), ErrorKind::ClipStack);

    // An item that fails stops the list, with clips pushed so far popped.
    let error = surface
        .draw(&[
            DisplayItem::PushClip(Rect::new(0.0, 0.0, 5.0, 5.0)),
            DisplayItem::FillRect {
                rect: Rect::new(f32::NAN, 0.0, 1.0, 1.0),
                color: RED,
            },
        ])
        .unwrap_err();
    assert_eq!(error.kind(), ErrorKind::InvalidArgument);
    surface.fill_rect(everything, BLACK).unwrap();
    assert_eq!(Pixels::of(&surface).at(30, 30), BLACK);
}

#[test]
fn bad_arguments_are_errors() {
    let invalid = |result: feather_gfx::Result<Surface>| result.unwrap_err().kind();
    assert_eq!(
        invalid(Surface::new(0, 10, 1.0)),
        ErrorKind::InvalidArgument
    );
    assert_eq!(
        invalid(Surface::new(10, 0, 1.0)),
        ErrorKind::InvalidArgument
    );
    assert_eq!(
        invalid(Surface::new(10, 10, 0.0)),
        ErrorKind::InvalidArgument
    );
    assert_eq!(
        invalid(Surface::new(10, 10, -1.0)),
        ErrorKind::InvalidArgument
    );
    assert_eq!(
        invalid(Surface::new(10, 10, f32::NAN)),
        ErrorKind::InvalidArgument
    );
    assert_eq!(
        invalid(Surface::new(Surface::MAX_SIDE + 1, 10, 1.0)),
        ErrorKind::TooLarge
    );

    let font_error = |size: f32| {
        Font::new(&FontDesc::new(&["serif"], size))
            .unwrap_err()
            .kind()
    };
    assert_eq!(font_error(-1.0), ErrorKind::InvalidArgument);
    assert_eq!(font_error(f32::NAN), ErrorKind::InvalidArgument);
    assert_eq!(font_error(f32::INFINITY), ErrorKind::InvalidArgument);

    assert_eq!(
        Image::from_rgba(2, 2, &[0; 15]).unwrap_err().kind(),
        ErrorKind::InvalidArgument
    );
    assert_eq!(
        Image::from_rgba(0, 2, &[]).unwrap_err().kind(),
        ErrorKind::InvalidArgument
    );
    assert_eq!(
        Image::from_rgba(1 << 16, 1 << 16, &[]).unwrap_err().kind(),
        ErrorKind::TooLarge
    );

    let mut surface = white_surface(10, 10, 1.0);
    let font = font(&["serif"], 12.0);
    let nan = f32::NAN;
    assert!(
        surface
            .fill_rect(Rect::new(0.0, nan, 1.0, 1.0), RED)
            .is_err()
    );
    assert!(
        surface
            .stroke_rect(Rect::new(0.0, 0.0, 1.0, 1.0), nan, RED)
            .is_err()
    );
    assert!(
        surface
            .push_clip(Rect::new(0.0, 0.0, f32::INFINITY, 1.0))
            .is_err()
    );
    assert!(surface.draw_text(&font, "x", nan, 0.0, RED).is_err());
    // Shapes with no area are simply not drawn.
    surface
        .fill_rect(Rect::new(5.0, 5.0, -3.0, 2.0), RED)
        .unwrap();
    surface
        .fill_rect(Rect::new(5.0, 5.0, 0.0, 2.0), RED)
        .unwrap();
    surface
        .stroke_rect(Rect::new(1.0, 1.0, 5.0, 5.0), -1.0, RED)
        .unwrap();
    surface.draw_text(&font, "", 1.0, 5.0, RED).unwrap();
    assert_eq!(Pixels::of(&surface).changed(WHITE, 0, 0, 0, 0), (0, 0));

    let error = Surface::new(0, 0, 1.0).unwrap_err();
    assert!(error.to_string().contains("invalid argument"), "{error}");
    assert_ne!(error.hresult(), 0);
}

// ---- Windows, threads, lifetime ---------------------------------------------

#[cfg(windows)]
#[link(name = "user32")]
unsafe extern "system" {
    fn CreateWindowExW(
        ex_style: u32,
        class: *const u16,
        title: *const u16,
        style: u32,
        x: i32,
        y: i32,
        width: i32,
        height: i32,
        parent: isize,
        menu: isize,
        instance: isize,
        param: *const c_void,
    ) -> isize;
    fn DestroyWindow(hwnd: isize) -> i32;
    fn IsWindowVisible(hwnd: isize) -> i32;
}

#[cfg(windows)]
#[link(name = "gdi32")]
unsafe extern "system" {
    fn CreateCompatibleDC(hdc: isize) -> isize;
    fn CreateBitmap(width: i32, height: i32, planes: u32, bits: u32, data: *const c_void) -> isize;
    fn SelectObject(hdc: isize, object: isize) -> isize;
    fn GetPixel(hdc: isize, x: i32, y: i32) -> u32;
    fn DeleteObject(object: isize) -> i32;
    fn DeleteDC(hdc: isize) -> i32;
}

/// 32 x 16: green on the left, pink on the right, and a blue band along the
/// bottom four rows, so a copy that is mirrored either way is noticed.
#[cfg(windows)]
fn three_colour_surface() -> Surface {
    let mut surface = Surface::new(32, 16, 1.0).unwrap();
    surface.clear(Color::rgb(10, 200, 30)).unwrap();
    surface
        .fill_rect(Rect::new(16.0, 0.0, 16.0, 16.0), Color::rgb(250, 20, 100))
        .unwrap();
    surface
        .fill_rect(Rect::new(0.0, 12.0, 32.0, 4.0), Color::rgb(20, 40, 240))
        .unwrap();
    surface
}

#[cfg(windows)]
#[test]
fn presents_into_a_window_that_is_never_shown() {
    let surface = three_colour_surface();
    let class: Vec<u16> = "STATIC\0".encode_utf16().collect();
    // SAFETY: the class name is NUL-terminated; all other arguments are plain values or null.
    let hwnd = unsafe {
        CreateWindowExW(
            0,
            class.as_ptr(),
            std::ptr::null(),
            0,
            0,
            0,
            64,
            64,
            0,
            0,
            0,
            std::ptr::null(),
        )
    };
    assert_ne!(hwnd, 0, "could not create the hidden window");
    // SAFETY: `hwnd` is the window created above.
    assert_eq!(
        unsafe { IsWindowVisible(hwnd) },
        0,
        "the test window must stay hidden"
    );

    surface
        .present(hwnd, 0, 0)
        .expect("present into a hidden window");
    surface.present(hwnd, 5, 7).expect("present at an offset");

    // SAFETY: `hwnd` is still the window created above.
    assert_eq!(
        unsafe { IsWindowVisible(hwnd) },
        0,
        "presenting must not show the window"
    );
    // SAFETY: the window was created by this thread and is destroyed once.
    assert_ne!(unsafe { DestroyWindow(hwnd) }, 0);

    // A handle that is not a window is rejected, not passed to GDI.
    assert_eq!(
        surface.present(hwnd, 0, 0).unwrap_err().kind(),
        ErrorKind::InvalidArgument
    );
    assert_eq!(
        surface.present(0, 0, 0).unwrap_err().kind(),
        ErrorKind::InvalidArgument
    );
}

#[cfg(windows)]
#[test]
fn presents_the_right_pixels_into_a_device_context() {
    let surface = three_colour_surface();
    // A memory device context with a 32-bit bitmap stands in for a window's:
    // it is the same GDI path, and unlike a hidden window it can be read back.
    // SAFETY: plain GDI object creation; every handle is checked and released below.
    let (dc, bitmap) = unsafe {
        (
            CreateCompatibleDC(0),
            CreateBitmap(48, 24, 1, 32, std::ptr::null()),
        )
    };
    assert!(dc != 0 && bitmap != 0);
    // SAFETY: both handles were just created and are valid.
    let previous = unsafe { SelectObject(dc, bitmap) };
    assert_ne!(
        previous, 0,
        "the bitmap could not be selected into the device context"
    );

    // A new bitmap's contents are undefined: start from black everywhere.
    let mut black = Surface::new(48, 24, 1.0).unwrap();
    black.clear(BLACK).unwrap();
    black
        .present_dc(dc, 0, 0)
        .expect("present into a memory device context");
    surface.present_dc(dc, 8, 4).expect("present at an offset");

    // GetPixel returns 0x00BBGGRR.
    let colour = |r: u32, g: u32, b: u32| r | (g << 8) | (b << 16);
    // SAFETY: `dc` is a valid device context with `bitmap` selected.
    let probe = |x: i32, y: i32| unsafe { GetPixel(dc, x, y) };
    assert_eq!(probe(8, 4), colour(10, 200, 30), "top-left of the surface");
    assert_eq!(probe(23, 15), colour(10, 200, 30), "last green pixel");
    assert_eq!(probe(24, 4), colour(250, 20, 100), "top of the right half");
    assert_eq!(probe(39, 15), colour(250, 20, 100), "last pink pixel");
    assert_eq!(
        probe(8, 16),
        colour(20, 40, 240),
        "the band is at the bottom, not the top"
    );
    assert_eq!(
        probe(39, 19),
        colour(20, 40, 240),
        "bottom-right of the surface"
    );
    assert_eq!(probe(7, 4), 0, "left of the surface is untouched");
    assert_eq!(probe(40, 19), 0, "right of the surface is untouched");
    assert_eq!(probe(8, 3), 0, "above the surface is untouched");
    assert_eq!(probe(8, 20), 0, "below the surface is untouched");

    // SAFETY: restores the original bitmap, then deletes the two objects created above.
    unsafe {
        SelectObject(dc, previous);
        assert_ne!(DeleteObject(bitmap), 0);
        assert_ne!(DeleteDC(dc), 0);
    }
    assert_eq!(
        surface.present_dc(0, 0, 0).unwrap_err().kind(),
        ErrorKind::InvalidArgument
    );
}

#[test]
fn each_thread_gets_its_own_working_context() {
    let widths: Vec<f32> = (0..3)
        .map(|_| {
            std::thread::spawn(|| {
                let font = font(&["sans-serif"], 16.0);
                let mut surface = white_surface(64, 32, 1.0);
                surface
                    .draw_text(&font, "thread", 2.0, 20.0, BLACK)
                    .unwrap();
                assert!(Pixels::of(&surface).changed(WHITE, 0, 0, 64, 32).0 > 50);
                font.width("thread").unwrap()
            })
        })
        .map(|handle| handle.join().expect("thread"))
        .collect();
    assert!(
        widths
            .iter()
            .all(|&width| width == widths[0] && width > 0.0)
    );
}

#[test]
fn context_is_rebuilt_after_the_last_object_is_dropped() {
    // Nothing else is alive on this test's thread, so each iteration tears
    // the context down completely and the next one builds it again.
    for _ in 0..3 {
        let font = font(&["serif"], 16.0);
        assert!(font.width("again").unwrap() > 0.0);
    }
    // Holding a `Context` keeps it across such gaps, and objects may be
    // dropped in any order relative to it.
    let context = Context::acquire().unwrap();
    let surface = white_surface(4, 4, 1.0);
    let font = font(&["serif"], 16.0);
    drop(context);
    drop(surface);
    assert!(font.width("still here").unwrap() > 0.0);
}

#[test]
fn dropped_surfaces_and_images_give_their_memory_back() {
    let _context = Context::acquire().unwrap();
    let font = font(&["sans-serif"], 14.0);
    let rgba = vec![128u8; 512 * 512 * 4];
    // One megabyte of surface and one of image per round, all dropped again.
    let round = |_| {
        let mut surface = Surface::new(512, 512, 1.0).unwrap();
        let image = Image::from_rgba(512, 512, &rgba).unwrap();
        let dest = Rect::new(0.0, 0.0, 256.0, 256.0);
        surface.draw_image(&image, dest).unwrap();
        surface
            .draw_text(&font, "leak?", 10.0, 300.0, BLACK)
            .unwrap();
        assert_eq!(surface.read_pixels().unwrap().len(), rgba.len());
    };
    (0..5).for_each(round);
    let before = feather_gfx::process_private_bytes();
    (0..200).for_each(round);
    let grown = feather_gfx::process_private_bytes().saturating_sub(before);
    println!("200 surfaces and images created and dropped: private bytes grew by {grown}");
    assert!(
        grown < 64 << 20,
        "{grown} bytes kept after dropping 400 MiB of surfaces and images"
    );
}

// ---- Modern primitives: rounded rects, clips, gradients, opacity, transforms, shadows ----

#[test]
fn rounded_rect_uniform_and_asymmetric_corners_and_clamping() {
    // Uniform radius: corners are white, centre and edge midpoints are red.
    let mut surface = white_surface(100, 100, 1.0);
    surface
        .fill_rounded_rect(Rect::new(10.0, 10.0, 80.0, 80.0), [20.0; 4], RED)
        .unwrap();
    let pixels = Pixels::of(&surface);
    assert_eq!(pixels.at(50, 50), RED);
    assert_eq!(pixels.at(50, 12), RED);
    assert_eq!(pixels.at(12, 50), RED);
    assert_eq!(pixels.at(11, 11), WHITE, "top-left corner clipped by curve");
    assert_eq!(
        pixels.at(88, 11),
        WHITE,
        "top-right corner clipped by curve"
    );
    assert_eq!(
        pixels.at(88, 88),
        WHITE,
        "bottom-right corner clipped by curve"
    );
    assert_eq!(
        pixels.at(11, 88),
        WHITE,
        "bottom-left corner clipped by curve"
    );

    // Asymmetric corners: only top-left is rounded (radius 30), other 3 are sharp.
    let mut surface = white_surface(100, 100, 1.0);
    surface
        .fill_rounded_rect(
            Rect::new(10.0, 10.0, 80.0, 80.0),
            [30.0, 0.0, 0.0, 0.0],
            BLUE,
        )
        .unwrap();
    let pixels = Pixels::of(&surface);
    assert_eq!(pixels.at(12, 12), WHITE, "rounded top-left corner");
    assert_eq!(pixels.at(88, 11), BLUE, "sharp top-right corner");
    assert_eq!(pixels.at(88, 88), BLUE, "sharp bottom-right corner");
    assert_eq!(pixels.at(11, 88), BLUE, "sharp bottom-left corner");

    // Overlapping radii clamped proportionally (CSS Backgrounds 3 §5.5):
    // 40x40 box with radii [100, 100, 100, 100] becomes a circle of radius 20.
    let mut surface = white_surface(60, 60, 1.0);
    surface
        .fill_rounded_rect(Rect::new(10.0, 10.0, 40.0, 40.0), [100.0; 4], GREEN)
        .unwrap();
    let pixels = Pixels::of(&surface);
    assert_eq!(pixels.at(30, 30), GREEN);
    assert_eq!(pixels.at(11, 11), WHITE);
    assert_eq!(pixels.at(48, 48), WHITE);
}

#[test]
fn rounded_stroke_and_multicolor_rounded_border() {
    let mut surface = white_surface(100, 100, 1.0);
    surface
        .stroke_rounded_rect(Rect::new(10.0, 10.0, 80.0, 80.0), [20.0; 4], 6.0, RED)
        .unwrap();
    let pixels = Pixels::of(&surface);
    // Middle of each edge lies in the 6px border band; centre and outer corners are white.
    assert_eq!(pixels.at(50, 12), RED);
    assert_eq!(pixels.at(50, 87), RED);
    assert_eq!(pixels.at(12, 50), RED);
    assert_eq!(pixels.at(87, 50), RED);
    assert_eq!(pixels.at(50, 50), WHITE);
    assert_eq!(pixels.at(11, 11), WHITE, "outside rounded corner");
    assert_eq!(pixels.at(50, 20), WHITE, "inside inner edge");

    // Multi-colour rounded border.
    let mut surface = white_surface(100, 100, 1.0);
    surface
        .draw_rounded_border(
            Rect::new(10.0, 10.0, 80.0, 80.0),
            [16.0; 4],
            Sides::all(8.0),
            Sides::new(RED, GREEN, BLUE, BLACK),
        )
        .unwrap();
    let pixels = Pixels::of(&surface);
    assert_eq!(pixels.at(50, 13), RED);
    assert_eq!(pixels.at(86, 50), GREEN);
    assert_eq!(pixels.at(50, 86), BLUE);
    assert_eq!(pixels.at(13, 50), BLACK);
    assert_eq!(pixels.at(50, 50), WHITE);
    assert_eq!(pixels.at(11, 11), WHITE);
}

#[test]
fn rounded_clip_clips_contents_to_curve() {
    let mut surface = white_surface(100, 100, 1.0);
    surface
        .push_rounded_clip(Rect::new(10.0, 10.0, 80.0, 80.0), [25.0; 4])
        .unwrap();
    surface
        .fill_rect(Rect::new(0.0, 0.0, 100.0, 100.0), RED)
        .unwrap();
    surface.pop_rounded_clip().unwrap();
    // Drawing after pop is unclipped.
    surface
        .fill_rect(Rect::new(0.0, 0.0, 5.0, 5.0), BLUE)
        .unwrap();

    let pixels = Pixels::of(&surface);
    assert_eq!(pixels.at(50, 50), RED);
    assert_eq!(
        pixels.at(12, 12),
        WHITE,
        "corner clipped out by rounded clip"
    );
    assert_eq!(pixels.at(87, 87), WHITE, "bottom-right clipped out");
    assert_eq!(pixels.at(2, 2), BLUE, "unclipped after pop");
}

#[test]
fn linear_and_radial_gradients_interpolate_and_repeat() {
    // Horizontal linear gradient from red (left) to blue (right).
    let mut surface = white_surface(100, 40, 1.0);
    let stops = [GradientStop::new(0.0, RED), GradientStop::new(1.0, BLUE)];
    surface
        .fill_linear_gradient(
            Rect::new(0.0, 0.0, 100.0, 40.0),
            [0.0; 4],
            (0.0, 20.0),
            (100.0, 20.0),
            &stops,
            false,
        )
        .unwrap();
    let pixels = Pixels::of(&surface);
    let left = pixels.at(1, 20);
    let mid = pixels.at(50, 20);
    let right = pixels.at(98, 20);
    assert!(left.r > 240 && left.b < 15, "left={left:?}");
    assert!(
        mid.r > 100 && mid.r < 160 && mid.b > 100 && mid.b < 160,
        "mid={mid:?}"
    );
    assert!(right.b > 240 && right.r < 15, "right={right:?}");

    // Repeating linear gradient: [0.0..0.25] repeats 4 times across 100px.
    let mut surface = white_surface(100, 20, 1.0);
    let rep_stops = [
        GradientStop::new(0.0, RED),
        GradientStop::new(0.12, RED),
        GradientStop::new(0.13, BLUE),
        GradientStop::new(0.25, BLUE),
    ];
    surface
        .fill_linear_gradient(
            Rect::new(0.0, 0.0, 100.0, 20.0),
            [0.0; 4],
            (0.0, 10.0),
            (100.0, 10.0),
            &rep_stops,
            true,
        )
        .unwrap();
    let pixels = Pixels::of(&surface);
    assert!(
        pixels.at(5, 10).r > 220,
        "cycle 1 red: {:?}",
        pixels.at(5, 10)
    );
    assert!(
        pixels.at(20, 10).b > 220,
        "cycle 1 blue: {:?}",
        pixels.at(20, 10)
    );
    assert!(
        pixels.at(30, 10).r > 220,
        "cycle 2 red: {:?}",
        pixels.at(30, 10)
    );
    assert!(
        pixels.at(45, 10).b > 220,
        "cycle 2 blue: {:?}",
        pixels.at(45, 10)
    );

    // Radial gradient centred at (50, 50) with radius 40: red in centre, green at rim.
    let mut surface = white_surface(100, 100, 1.0);
    let r_stops = [GradientStop::new(0.0, RED), GradientStop::new(1.0, GREEN)];
    surface
        .fill_radial_gradient(
            Rect::new(0.0, 0.0, 100.0, 100.0),
            [0.0; 4],
            (50.0, 50.0),
            (40.0, 40.0),
            &r_stops,
            false,
        )
        .unwrap();
    let pixels = Pixels::of(&surface);
    assert!(pixels.at(50, 50).r > 240 && pixels.at(50, 50).g < 15);
    assert!(pixels.at(70, 50).r > 90 && pixels.at(70, 50).g > 90);
    assert!(pixels.at(95, 50).g > 240 && pixels.at(95, 50).r < 15);
}

#[test]
fn hard_gradient_stops_are_whole_pixels() {
    // transparent 25%, red 25%, red 75%, transparent 75% over 40px from
    // x = 11: the edges at 21 and 41 must not tint pixels 20 and 41.
    let clear = Color::rgba(0, 0, 0, 0);
    let stops = [
        GradientStop::new(0.25, clear),
        GradientStop::new(0.25, RED),
        GradientStop::new(0.75, RED),
        GradientStop::new(0.75, clear),
    ];
    for (start, end) in [((11.0, 10.0), (51.0, 10.0)), ((51.0, 10.0), (11.0, 10.0))] {
        let mut surface = white_surface(60, 20, 1.0);
        surface
            .fill_linear_gradient(
                Rect::new(11.0, 0.0, 40.0, 20.0),
                [0.0; 4],
                start,
                end,
                &stops,
                false,
            )
            .unwrap();
        let pixels = Pixels::of(&surface);
        for x in 0..60 {
            let expected = if (21..41).contains(&x) { RED } else { WHITE };
            assert_eq!(pixels.at(x, 10), expected, "x={x} from {start:?}");
        }
    }

    // Vertical, with a smooth part beside a hard stop at half a pixel
    // (rounded up) and a scaled surface: rows are whole device pixels.
    let mut surface = white_surface(10, 60, 2.0);
    let stops = [
        GradientStop::new(0.0, BLUE),
        GradientStop::new(0.5, GREEN),
        GradientStop::new(0.5, RED),
    ];
    surface
        .fill_linear_gradient(
            Rect::new(0.0, 0.0, 5.0, 30.0),
            [0.0; 4],
            (2.0, 0.0),
            (2.0, 30.0),
            &stops,
            false,
        )
        .unwrap();
    let pixels = Pixels::of(&surface);
    assert_eq!(pixels.at(4, 30), RED);
    assert_eq!(pixels.at(4, 59), RED);
    let above = pixels.at(4, 29);
    assert!(above.r == 0 && above.g > 100, "above the edge: {above:?}");
    let top = pixels.at(4, 0);
    assert!(top.b > 240 && top.r == 0, "top: {top:?}");

    // A rotated gradient keeps Direct2D's own drawing.
    let mut surface = white_surface(40, 40, 1.0);
    let stops = [GradientStop::new(0.5, RED), GradientStop::new(0.5, BLUE)];
    surface
        .fill_linear_gradient(
            Rect::new(0.0, 0.0, 40.0, 40.0),
            [0.0; 4],
            (0.0, 0.0),
            (40.0, 40.0),
            &stops,
            false,
        )
        .unwrap();
    let pixels = Pixels::of(&surface);
    assert_eq!(pixels.at(5, 5), RED);
    assert_eq!(pixels.at(35, 35), BLUE);
}

#[test]
fn opacity_layer_composites_group_as_a_whole() {
    // Draw opaque red, then overlapping opaque blue inside push_opacity(0.5).
    // Group compositing means blue completely occludes red BEFORE blending at 50%
    // over white, yielding (128, 128, 255) instead of red bleeding through!
    let mut surface = white_surface(80, 40, 1.0);
    surface.push_opacity(0.5).unwrap();
    surface
        .fill_rect(Rect::new(10.0, 10.0, 40.0, 20.0), RED)
        .unwrap();
    surface
        .fill_rect(Rect::new(25.0, 10.0, 40.0, 20.0), BLUE)
        .unwrap();
    surface.pop_opacity().unwrap();
    let pixels = Pixels::of(&surface);

    // Left (only red): 50% red over white = (255, 128, 128)
    assert!(
        near(pixels.at(15, 20), Color::rgb(255, 128, 128), 3),
        "red only: {:?}",
        pixels.at(15, 20)
    );
    // Overlap (blue over red inside group): 50% blue over white = (128, 128, 255)
    assert!(
        near(pixels.at(35, 20), Color::rgb(128, 128, 255), 3),
        "group overlap: {:?}",
        pixels.at(35, 20)
    );
    // Right (only blue): same as overlap!
    assert_eq!(pixels.at(35, 20), pixels.at(55, 20));
}

#[test]
fn affine_transforms_translate_scale_rotate_and_nest() {
    let mut surface = white_surface(100, 100, 1.0);
    // Translate by (20, 10), then scale by (2, 2) -> rect (5, 5, 10, 10) becomes (30, 20, 20, 20).
    surface
        .push_transform([1.0, 0.0, 0.0, 1.0, 20.0, 10.0])
        .unwrap();
    surface
        .push_transform([2.0, 0.0, 0.0, 2.0, 0.0, 0.0])
        .unwrap();
    surface
        .fill_rect(Rect::new(5.0, 5.0, 10.0, 10.0), RED)
        .unwrap();
    surface.pop_transform().unwrap();
    // Only outer translate (20, 10) active: (0, 0, 5, 5) -> (20, 10, 5, 5).
    surface
        .fill_rect(Rect::new(0.0, 0.0, 5.0, 5.0), GREEN)
        .unwrap();
    surface.pop_transform().unwrap();
    // Identity again: (0, 0, 5, 5) -> (0, 0, 5, 5).
    surface
        .fill_rect(Rect::new(0.0, 0.0, 5.0, 5.0), BLUE)
        .unwrap();

    let pixels = Pixels::of(&surface);
    assert_eq!(pixels.at(35, 25), RED);
    assert_eq!(pixels.at(49, 39), RED);
    assert_eq!(pixels.at(29, 25), WHITE);
    assert_eq!(pixels.at(22, 12), GREEN);
    assert_eq!(pixels.at(2, 2), BLUE);
}

#[test]
fn outer_and_inset_box_shadows_sharp_and_blurred() {
    // 1. Sharp outer shadow (blur == 0) with offset (10, 10):
    // must NOT draw inside the element's own rect!
    let mut surface = white_surface(100, 100, 1.0);
    surface
        .draw_box_shadow(
            Rect::new(20.0, 20.0, 40.0, 40.0),
            [0.0; 4],
            (10.0, 10.0),
            0.0,
            0.0,
            BLACK,
            false,
        )
        .unwrap();
    let pixels = Pixels::of(&surface);
    assert_eq!(
        pixels.at(40, 40),
        WHITE,
        "outer shadow excluded from box interior"
    );
    assert_eq!(
        pixels.at(65, 50),
        BLACK,
        "outer shadow visible right of box"
    );
    assert_eq!(pixels.at(50, 65), BLACK, "outer shadow visible below box");
    assert_eq!(pixels.at(72, 50), WHITE, "outside shadow extent");

    // 2. Blurred outer shadow (blur == 12): fades smoothly outward, still excluded inside.
    let mut surface = white_surface(120, 120, 1.0);
    surface
        .draw_box_shadow(
            Rect::new(30.0, 30.0, 40.0, 40.0),
            [0.0; 4],
            (0.0, 0.0),
            12.0,
            4.0,
            BLACK,
            false,
        )
        .unwrap();
    let pixels = Pixels::of(&surface);
    assert_eq!(
        pixels.at(50, 50),
        WHITE,
        "blurred outer shadow excluded inside box"
    );
    let near_edge = pixels.at(72, 50).r;
    let mid_blur = pixels.at(76, 50).r;
    let far_out = pixels.at(105, 50).r;
    assert!(
        near_edge < mid_blur && mid_blur < far_out && far_out == 255,
        "expected smooth falloff: near={near_edge}, mid={mid_blur}, far={far_out}"
    );

    // 3. Sharp inset shadow (blur == 0): drawn inside the box edges, nothing outside.
    let mut surface = white_surface(100, 100, 1.0);
    surface
        .draw_box_shadow(
            Rect::new(20.0, 20.0, 60.0, 60.0),
            [0.0; 4],
            (8.0, 8.0),
            0.0,
            0.0,
            BLACK,
            true,
        )
        .unwrap();
    let pixels = Pixels::of(&surface);
    assert_eq!(pixels.at(18, 50), WHITE, "inset shadow never leaks outside");
    assert_eq!(pixels.at(24, 50), BLACK, "inset shadow on left inside edge");
    assert_eq!(pixels.at(50, 24), BLACK, "inset shadow on top inside edge");
    assert_eq!(pixels.at(50, 50), WHITE, "centre of box stays clear");

    // 4. Blurred inset shadow: darker near top-left inside edge, fading toward centre.
    let mut surface = white_surface(100, 100, 1.0);
    surface
        .draw_box_shadow(
            Rect::new(20.0, 20.0, 60.0, 60.0),
            [0.0; 4],
            (0.0, 0.0),
            12.0,
            4.0,
            BLACK,
            true,
        )
        .unwrap();
    let pixels = Pixels::of(&surface);
    assert_eq!(
        pixels.at(18, 50),
        WHITE,
        "blurred inset never leaks outside"
    );
    let rim = pixels.at(22, 50).r;
    let middle = pixels.at(50, 50).r;
    assert!(rim < middle && middle > 240, "rim={rim}, middle={middle}");
}

#[test]
fn modern_display_list_unwinds_layers_and_transforms_on_error() {
    let mut surface = white_surface(40, 40, 1.0);
    let err = surface
        .draw(&[
            DisplayItem::PushTransform([1.0, 0.0, 0.0, 1.0, 10.0, 10.0]),
            DisplayItem::PushOpacity(0.5),
            DisplayItem::PushRoundedClip {
                rect: Rect::new(0.0, 0.0, 20.0, 20.0),
                radii: [5.0; 4],
            },
            // Triggers InvalidArgument mid-list: all three pushes must unwind!
            DisplayItem::FillRoundedRect {
                rect: Rect::new(f32::NAN, 0.0, 10.0, 10.0),
                radii: [2.0; 4],
                color: RED,
            },
        ])
        .unwrap_err();
    assert_eq!(err.kind(), ErrorKind::InvalidArgument);
    // Surface is completely restored: opaque, untransformed, unclipped!
    surface
        .fill_rect(Rect::new(0.0, 0.0, 40.0, 40.0), RED)
        .unwrap();
    assert_eq!(Pixels::of(&surface).at(35, 35), RED);
    assert_eq!(
        surface.pop_opacity().unwrap_err().kind(),
        ErrorKind::ClipStack
    );
    assert_eq!(
        surface.pop_rounded_clip().unwrap_err().kind(),
        ErrorKind::ClipStack
    );
    assert_eq!(
        surface.pop_transform().unwrap_err().kind(),
        ErrorKind::ClipStack
    );
}
