//! Upright text in vertical writing (`Font::upright_advances`,
//! `Surface::draw_text_upright`): vertical forms of CJK punctuation, vertical
//! metrics, glyphs without either drawn where horizontal text would be, and
//! hostile input.

use std::path::PathBuf;

use feather_gfx::{Color, Font, FontDesc, FontLibrary, Rect, Surface};

const WHITE: Color = Color::rgba(255, 255, 255, 255);
const BLACK: Color = Color::rgba(0, 0, 0, 255);

fn ahem(size: f32) -> (FontLibrary, Font) {
    let path =
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../conformance/wpt-css2/fonts/Ahem.ttf");
    let mut library = FontLibrary::new().unwrap();
    library
        .add_file(&path)
        .unwrap_or_else(|e| panic!("{}: {e} (run node conformance/fetch.mjs)", path.display()));
    let font = Font::with_library(&FontDesc::new(&["Ahem"], size), &library).unwrap();
    (library, font)
}

fn surface(width: u32, height: u32) -> Surface {
    let mut surface = Surface::new(width, height, 1.0).unwrap();
    surface
        .fill_rect(Rect::new(0.0, 0.0, width as f32, height as f32), WHITE)
        .unwrap();
    surface
}

/// The bounds `(x0, y0, x1, y1)` of the pixels darker than mid grey.
fn ink(surface: &Surface) -> Option<(u32, u32, u32, u32)> {
    let rgba = surface.read_pixels().unwrap();
    let (w, h) = (surface.width(), surface.height());
    let mut bounds: Option<(u32, u32, u32, u32)> = None;
    for y in 0..h {
        for x in 0..w {
            let i = ((y * w + x) * 4) as usize;
            if rgba[i] < 128 {
                bounds = Some(match bounds {
                    None => (x, y, x + 1, y + 1),
                    Some((x0, y0, x1, y1)) => (x0.min(x), y0.min(y), x1.max(x + 1), y1.max(y + 1)),
                });
            }
        }
    }
    bounds
}

#[test]
fn ideographic_comma_takes_its_vertical_form() {
    // The ideographic comma sits in the lower left of its em square in
    // horizontal text and in the upper right in its vertical form.
    let font = Font::new(&FontDesc::new(&["Yu Gothic", "MS Gothic", "Meiryo"], 40.0)).unwrap();
    let mut horizontal = surface(80, 80);
    let width = font.width("\u{3001}").unwrap();
    horizontal
        .draw_text(
            &font,
            "\u{3001}",
            40.0 - width / 2.0,
            20.0 + font.metrics().ascent,
            BLACK,
        )
        .unwrap();
    let mut upright = surface(80, 80);
    upright
        .draw_text_upright(
            &font,
            "\u{3001}",
            40.0,
            20.0,
            40.0,
            font.metrics().ascent,
            BLACK,
        )
        .unwrap();
    let (hx0, hy0, _, _) = ink(&horizontal).expect("horizontal comma drawn");
    let (vx0, vy0, vx1, vy1) = ink(&upright).expect("upright comma drawn");
    assert!(
        vx0 > hx0 && vy0 < hy0,
        "vertical form at {vx0},{vy0} vs horizontal {hx0},{hy0}"
    );
    // Within its cell: 20..60 both ways.
    assert!(
        vx0 >= 20 && vx1 <= 60 && vy0 >= 18 && vy1 <= 62,
        "{vx0},{vy0} {vx1},{vy1}"
    );
    // In the upper right quarter of the cell.
    assert!(
        (vx0 + vx1) / 2 > 40 && (vy0 + vy1) / 2 < 40,
        "{vx0},{vy0} {vx1},{vy1}"
    );
}

#[test]
fn upright_advances_are_vertical_metrics() {
    let font = Font::new(&FontDesc::new(&["Yu Gothic", "MS Gothic", "Meiryo"], 20.0)).unwrap();
    let advances = font.upright_advances("\u{6F22}\u{5B57}\u{3002}").unwrap();
    assert_eq!(advances.len(), 3);
    for advance in advances {
        assert!((advance - 20.0).abs() < 0.5, "{advance}");
    }
    assert!(font.upright_advances("").unwrap().is_empty());
    // A combining mark shares its base's cell.
    let advances = font.upright_advances("e\u{301}").unwrap();
    assert_eq!(advances.len(), 2);
    assert!(advances[0] > 0.0);
    assert_eq!(advances[1], 0.0);
}

#[test]
fn ahem_upright_is_where_horizontal_text_would_be() {
    // Ahem has neither vertical forms nor vertical metrics, so its glyphs
    // stand where horizontal text centred in the cell would: each X a
    // black em box, one cell under the other.
    let (_library, font) = ahem(20.0);
    let ascent = font.metrics().ascent;
    let mut s = surface(60, 100);
    s.draw_text_upright(&font, "XX", 30.0, 10.0, 20.0, ascent, BLACK)
        .unwrap();
    assert_eq!(ink(&s), Some((20, 10, 40, 50)));
    let rgba = s.read_pixels().unwrap();
    for y in 10..50u32 {
        for x in 20..40u32 {
            let i = ((y * 60 + x) * 4) as usize;
            assert_eq!(rgba[i], 0, "{x},{y}");
        }
    }
    // Without an advance each cell is the glyph's own (synthesized) advance
    // height: one em.
    let advances = font.upright_advances("XX").unwrap();
    assert_eq!(advances, vec![20.0, 20.0]);
    let mut own = surface(60, 100);
    own.draw_text_upright(&font, "XX", 30.0, 10.0, 0.0, ascent, BLACK)
        .unwrap();
    assert_eq!(ink(&own), Some((20, 10, 40, 50)));
}

#[test]
fn hostile_upright_input_is_harmless() {
    let (_library, font) = ahem(16.0);
    let mut s = surface(40, 40);
    s.draw_text_upright(&font, "", 10.0, 10.0, 16.0, 12.0, BLACK)
        .unwrap();
    assert!(
        s.draw_text_upright(&font, "X", f32::NAN, 0.0, 16.0, 12.0, BLACK)
            .is_err()
    );
    assert!(
        s.draw_text_upright(&font, "X", 0.0, f32::INFINITY, 16.0, 12.0, BLACK)
            .is_err()
    );
    let long: String = "\u{3001}a\u{301}\u{1F600}".repeat(2_000);
    s.draw_text_upright(&font, &long, 20.0, -1.0e6, 16.0, 12.0, BLACK)
        .unwrap();
    assert_eq!(
        font.upright_advances(&long).unwrap().len(),
        long.chars().count()
    );
    // Size zero draws nothing.
    let zero = Font::new(&FontDesc::new(&["Arial"], 0.0)).unwrap();
    s.draw_text_upright(&zero, "X", 10.0, 10.0, 0.0, 0.0, BLACK)
        .unwrap();
    assert_eq!(zero.upright_advances("XY").unwrap(), vec![0.0, 0.0]);
}
