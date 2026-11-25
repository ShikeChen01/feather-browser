//! Draws a small page with every kind of display item and writes it as a PNG,
//! for looking at what the tests can only probe. Nothing is shown on screen.
//!
//! ```text
//! cargo run -p feather-gfx --target-dir target/gfx --example sample -- out.png [scale]
//! ```

use feather_gfx::{Color, DisplayItem, Font, FontDesc, Image, Rect, Result, Sides, Surface};

const INK: Color = Color::rgb(28, 30, 36);
const RULE: Color = Color::rgb(200, 205, 215);

fn main() -> Result<()> {
    let mut args = std::env::args().skip(1);
    let Some(path) = args.next() else {
        eprintln!("usage: sample <out.png> [scale]");
        std::process::exit(2);
    };
    let scale: f32 = args.next().and_then(|s| s.parse().ok()).unwrap_or(1.0);

    let heading = Font::new(&FontDesc::new(&["Georgia", "serif"], 28.0).weight(700))?;
    let body = Font::new(&FontDesc::new(&["sans-serif"], 16.0))?;
    let italic = Font::new(&FontDesc::new(&["serif"], 16.0).italic(true))?;
    let code = Font::new(&FontDesc::new(&["monospace"], 14.0))?;

    // A 4 x 4 checkerboard with translucent squares, scaled up when drawn.
    let rgba: Vec<u8> = (0..16)
        .flat_map(|i| {
            if (i % 4 + i / 4) % 2 == 0 {
                [220, 60, 60, 255]
            } else {
                [60, 90, 220, 96]
            }
        })
        .collect();
    let checker = Image::from_rgba(4, 4, &rgba)?;

    let lines = [
        (&body, "Latin, with kerning: AVATAR To Wave. fi fl ffi"),
        (
            &body,
            "\u{4E2D}\u{6587}\u{FF1A}\u{4F60}\u{597D}\u{FF0C}\u{4E16}\u{754C}  \u{65E5}\u{672C}\u{8A9E}\u{FF1A}\u{3053}\u{3093}\u{306B}\u{3061}\u{306F}  \u{D55C}\u{AD6D}\u{C5B4}",
        ),
        (
            &body,
            "\u{627}\u{644}\u{639}\u{631}\u{628}\u{64A}\u{629}: \u{645}\u{631}\u{62D}\u{628}\u{627} \u{628}\u{627}\u{644}\u{639}\u{627}\u{644}\u{645}  \u{5E2}\u{5D1}\u{5E8}\u{5D9}\u{5EA}: \u{5E9}\u{5DC}\u{5D5}\u{5DD}",
        ),
        (
            &body,
            "\u{939}\u{93F}\u{928}\u{94D}\u{926}\u{940}: \u{928}\u{92E}\u{938}\u{94D}\u{924}\u{947}  Emoji: \u{1F600} \u{1F680} \u{1F308}",
        ),
        (
            &italic,
            "Italic serif, measured and underlined by the caller.",
        ),
        (&code, "let width = font.measure(text)?.width;"),
    ];

    let mut items = vec![
        DisplayItem::Clear(Color::WHITE),
        DisplayItem::Text {
            font: &heading,
            text: "feather-gfx sample",
            x: 24.0,
            baseline: 24.0 + heading.metrics().ascent,
            color: INK,
        },
        DisplayItem::FillRect {
            rect: Rect::new(24.0, 66.0, 592.0, 1.0),
            color: RULE,
        },
    ];
    let mut y = 84.0;
    let mut underline = None;
    for (font, text) in lines {
        let metrics = font.metrics();
        let baseline = y + metrics.ascent;
        items.push(DisplayItem::Text {
            font,
            text,
            x: 24.0,
            baseline,
            color: INK,
        });
        if font.desc().italic {
            underline = Some(Rect::new(
                24.0,
                baseline + metrics.underline_offset,
                font.width(text)?,
                metrics.underline_thickness,
            ));
        }
        y += metrics.ascent + metrics.descent + metrics.line_gap + 8.0;
    }
    if let Some(rect) = underline {
        items.push(DisplayItem::FillRect { rect, color: INK });
    }

    // A box that marks the measured extent of its text exactly.
    let label = "measured box";
    let width = body.width(label)?;
    let metrics = body.metrics();
    items.extend([
        DisplayItem::FillRect {
            rect: Rect::new(24.0, y, width, metrics.ascent + metrics.descent),
            color: Color::rgb(255, 236, 170),
        },
        DisplayItem::Text {
            font: &body,
            text: label,
            x: 24.0,
            baseline: y + metrics.ascent,
            color: INK,
        },
        DisplayItem::Border {
            rect: Rect::new(160.0, y - 4.0, 120.0, 60.0),
            widths: Sides::new(2.0, 6.0, 10.0, 14.0),
            colors: Sides::new(
                Color::rgb(220, 60, 60),
                Color::rgb(60, 160, 80),
                Color::rgb(60, 90, 220),
                Color::rgb(230, 170, 30),
            ),
        },
        DisplayItem::StrokeRect {
            rect: Rect::new(300.0, y - 4.0, 120.0, 60.0),
            width: 1.0,
            color: INK,
        },
        DisplayItem::Image {
            image: &checker,
            dest: Rect::new(304.0, y, 112.0, 52.0),
        },
        // Clipped: only the part of the text inside the box is drawn.
        DisplayItem::StrokeRect {
            rect: Rect::new(440.0, y - 4.0, 176.0, 60.0),
            width: 1.0,
            color: RULE,
        },
        DisplayItem::PushClip(Rect::new(441.0, y - 3.0, 174.0, 58.0)),
        DisplayItem::Text {
            font: &heading,
            text: "clipped text runs off",
            x: 448.0,
            baseline: y + 34.0,
            color: Color::rgba(28, 30, 36, 160),
        },
        DisplayItem::PopClip,
    ]);

    let (width, height) = (640.0 * scale, (y + 80.0) * scale);
    let mut surface = Surface::new(width as u32, height as u32, scale)?;
    surface.draw(&items)?;
    surface.save_png(&path)?;
    println!(
        "{path}: {} x {} at {scale}x",
        surface.width(),
        surface.height()
    );
    Ok(())
}
