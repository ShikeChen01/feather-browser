//! Loads the Ahem test font from a file and prints how exactly it measures
//! and draws: every glyph should be a solid box of whole pixels. Nothing is
//! shown on screen.
//!
//! ```text
//! cargo run -p feather-gfx --target-dir target/gfx --example ahem [-- path/to/Ahem.ttf]
//! ```
//!
//! Without a path it reads `conformance/wpt-css2/fonts/Ahem.ttf`, which
//! `node conformance/fetch.mjs` puts there.

use std::path::PathBuf;

use feather_gfx::{Color, Font, FontDesc, FontLibrary, Result, Surface};

const INK: Color = Color::rgb(0, 128, 0);
const PAPER: Color = Color::WHITE;

/// What one drawn glyph looks like in device pixels.
struct Drawn {
    /// Pixels that are exactly the text colour, and the box around them as
    /// `(left, top, right, bottom)`, right and bottom exclusive.
    ink: usize,
    ink_box: Option<(u32, u32, u32, u32)>,
    /// Pixels that are neither the text colour nor the background: an
    /// anti-aliased fringe.
    soft: usize,
}

/// Draws `text` at CSS position (10, 10) for the top-left of its em box.
fn draw(font: &Font, text: &str, scale: f32) -> Result<Drawn> {
    let side = (font.size() * 2.0 + 20.0) * scale;
    let mut surface = Surface::new(side as u32, side as u32, scale)?;
    surface.clear(PAPER)?;
    surface.draw_text(font, text, 10.0, 10.0 + font.metrics().ascent, INK)?;
    let rgba = surface.read_pixels()?;
    let width = surface.width();

    let mut drawn = Drawn {
        ink: 0,
        ink_box: None,
        soft: 0,
    };
    for (i, pixel) in rgba.as_chunks::<4>().0.iter().enumerate() {
        let (x, y) = (i as u32 % width, i as u32 / width);
        let colour = Color::rgba(pixel[0], pixel[1], pixel[2], pixel[3]);
        if colour == INK {
            drawn.ink += 1;
            let (l, t, r, b) = drawn.ink_box.unwrap_or((x, y, x + 1, y + 1));
            drawn.ink_box = Some((l.min(x), t.min(y), r.max(x + 1), b.max(y + 1)));
        } else if colour != PAPER {
            drawn.soft += 1;
        }
    }
    Ok(drawn)
}

fn main() -> Result<()> {
    let path = std::env::args().nth(1).map_or_else(
        || {
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("../../conformance/wpt-css2/fonts/Ahem.ttf")
        },
        PathBuf::from,
    );
    let mut library = FontLibrary::new()?;
    let faces = match library.add_file(&path) {
        Ok(faces) => faces,
        Err(error) => {
            eprintln!("{}: {error}", path.display());
            std::process::exit(1);
        }
    };
    for face in &faces {
        println!(
            "loaded {:?}: weight {}, {:?}, own name: {}",
            face.family, face.weight, face.style, face.own_name
        );
    }

    println!("measurement (CSS px)");
    for size in [20.0, 25.0, 10.0, 16.0, 13.0, 100.0] {
        let font = Font::with_library(&FontDesc::new(&["Ahem"], size), &library)?;
        let m = font.metrics();
        println!(
            "  {size:>5} px: X {:?}  XXXX {:?}  space {:?}  p {:?}  \u{c9} {:?}  ascent {:?}  descent {:?}  line gap {:?}  x-height {:?}",
            font.width("X")?,
            font.width("XXXX")?,
            font.width(" ")?,
            font.width("p")?,
            font.width("\u{c9}")?,
            m.ascent,
            m.descent,
            m.line_gap,
            m.x_height,
        );
    }
    let font = Font::with_library(&FontDesc::new(&["Ahem"], 20.0), &library)?;
    println!(
        "  advances of \"Xp\u{c9} X\" at 20 px: {:?}",
        font.measure("Xp\u{c9} X")?.advances
    );

    println!("drawing at 20 px, em box at CSS (10, 10) to (30, 30), baseline at 26");
    for scale in [1.0f32, 2.0, 1.5] {
        println!("  scale {scale}");
        for (name, text) in [("X", "X"), ("p", "p"), ("\u{c9}", "\u{c9}"), ("space", " ")] {
            let drawn = draw(&font, text, scale)?;
            let ink_box = match drawn.ink_box {
                Some((l, t, r, b)) => format!("device ({l}, {t}) to ({r}, {b})"),
                None => "nowhere".to_owned(),
            };
            println!(
                "    {name:>5}: {} pixels of the text colour, {ink_box}; {} soft pixels",
                drawn.ink, drawn.soft
            );
        }
    }
    Ok(())
}
