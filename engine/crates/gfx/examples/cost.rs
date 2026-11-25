//! Prints what fonts, surfaces and images cost in memory and how long the
//! common calls take on this machine. Nothing is shown on screen.
//!
//! ```text
//! cargo run -p feather-gfx --target-dir target/gfx --release --example cost
//! ```
//!
//! Memory is the growth of the process's private bytes, so small numbers are
//! averaged over many objects and still include allocator slack.
//!
//! The part about loaded fonts reads test fonts from
//! `conformance/wpt-css2/fonts` and is skipped if they have not been fetched.

use std::path::PathBuf;
use std::time::Instant;

use feather_gfx::{
    Color, Context, DisplayItem, Font, FontDesc, FontLibrary, Image, Rect, Result, Surface,
    process_private_bytes,
};

/// Font files to load: path under the test fonts, what it is, its family.
const FONT_FILES: [(&str, &str, &str); 4] = [
    ("Ahem.ttf", "TrueType", "Ahem"),
    (
        "adobe-fonts/CSSFWOrientationTest.otf",
        "OpenType/CFF",
        "CSS Full-Width Orientation Test",
    ),
    (
        "hasubi-mono/HasubiMono-Regular.woff2",
        "WOFF2",
        "Hasubi Mono",
    ),
    // The largest last, so that the others are not measured in the space it
    // leaves behind.
    ("Lato-Medium.ttf", "TrueType", "Lato"),
];

fn font_file(name: &str) -> Option<Vec<u8>> {
    let fonts = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../conformance/wpt-css2/fonts");
    std::fs::read(fonts.join(name)).ok()
}

const SENTENCE: &str = "The quick brown fox jumps over the lazy dog, twice over.";
const CHINESE: &str =
    "\u{5FEB}\u{901F}\u{7684}\u{68D5}\u{8272}\u{72D0}\u{72F8}\u{8DF3}\u{8FC7}\u{61D2}\u{72D7}";

fn kib(bytes: u64) -> String {
    format!("{:.1} KiB", bytes as f64 / 1024.0)
}

/// Private bytes added by `make`, which returns what must stay alive.
fn grown<T>(make: impl FnOnce() -> Result<T>) -> Result<(u64, T)> {
    let before = process_private_bytes();
    let kept = make()?;
    Ok((process_private_bytes().saturating_sub(before), kept))
}

/// Average time of one call, in microseconds.
fn micros(rounds: u32, mut call: impl FnMut() -> Result<()>) -> Result<f64> {
    let start = Instant::now();
    for _ in 0..rounds {
        call()?;
    }
    Ok(start.elapsed().as_secs_f64() * 1e6 / f64::from(rounds))
}

fn main() -> Result<()> {
    println!("memory (growth in private bytes)");
    let (bytes, _context) = grown(Context::acquire)?;
    println!(
        "  context: COM + DirectWrite, Direct2D, WIC factories   {}",
        kib(bytes)
    );

    let (bytes, first) = grown(|| Font::new(&FontDesc::new(&["sans-serif"], 16.0)))?;
    println!(
        "  first font (loads the system font list)               {}",
        kib(bytes)
    );
    let (bytes, _) = grown(|| first.measure(SENTENCE))?;
    println!(
        "  first measurement with it (loads the font's tables)   {}",
        kib(bytes)
    );
    let (bytes, _) = grown(|| first.measure(CHINESE))?;
    println!(
        "  first measurement needing a fallback font             {}",
        kib(bytes)
    );

    let count = 1000u32;
    let (bytes, fonts) = grown(|| {
        (0..count)
            .map(|i| Font::new(&FontDesc::new(&["sans-serif"], 8.0 + i as f32 * 0.25)))
            .collect::<Result<Vec<Font>>>()
    })?;
    println!(
        "  one more Font, same family, another size              {}",
        kib(bytes / u64::from(count))
    );
    let (bytes, _) = grown(|| {
        fonts
            .iter()
            .try_for_each(|font| font.measure(SENTENCE).map(drop))
    })?;
    println!(
        "  ... after each has measured a sentence, in addition   {}",
        kib(bytes / u64::from(count))
    );
    drop(fonts);

    // Font files loaded into libraries, 50 of each so that the averages mean
    // something, each in a library of its own.
    let (bytes, _library) = grown(FontLibrary::new)?;
    println!(
        "  an empty FontLibrary                                  {}",
        kib(bytes)
    );
    let count = 50u64;
    for (name, format, family) in FONT_FILES {
        let Some(file) = font_file(name) else {
            println!("  {name}: not fetched, skipped");
            continue;
        };
        let (loaded, libraries) = grown(|| {
            (0..count)
                .map(|_| {
                    let mut library = FontLibrary::new()?;
                    library.add_bytes(&file)?;
                    Ok(library)
                })
                .collect::<Result<Vec<FontLibrary>>>()
        })?;
        let (used, fonts) = grown(|| {
            libraries
                .iter()
                .map(|library| {
                    let font = Font::with_library(&FontDesc::new(&[family], 16.0), library)?;
                    font.measure(SENTENCE)?;
                    Ok(font)
                })
                .collect::<Result<Vec<Font>>>()
        })?;
        println!(
            "  {name}, {format}, {} as a file: {} loaded + {} once a Font has measured with it",
            kib(file.len() as u64),
            kib(loaded / count),
            kib(used / count)
        );
        // What comes back when they are dropped is measured, with room for
        // the allocator to settle, by tests/fonts.rs.
        drop(fonts);
        drop(libraries);
    }

    // The first surface also pays for Direct2D's software rasteriser and its
    // glyph cache; the ones after it, kept alive beside it, show what a
    // surface costs by itself.
    let mut surfaces = Vec::new();
    for (which, width, height) in [
        ("first", 1280u32, 720u32),
        ("second", 1280, 720),
        ("third", 1920, 1080),
    ] {
        let pixels = u64::from(width) * u64::from(height) * 4;
        let (created, mut surface) = grown(|| Surface::new(width, height, 1.0))?;
        let (drawn, _) = grown(|| {
            surface.clear(Color::WHITE)?;
            surface.draw_text(&first, SENTENCE, 10.0, 30.0, Color::BLACK)?;
            surface.read_pixels().map(drop)
        })?;
        println!(
            "  {which} Surface, {width}x{height}: {} created + {} on first drawing (pixels alone: {})",
            kib(created),
            kib(drawn),
            kib(pixels)
        );
        surfaces.push(surface);
    }
    let mut canvas = surfaces.pop().expect("three surfaces were made");
    drop(surfaces);

    let rgba = vec![200u8; 1000 * 1000 * 4];
    let (bytes, image) = grown(|| Image::from_rgba(1000, 1000, &rgba))?;
    let (drawn, _) = grown(|| {
        canvas.draw_image(&image, Rect::new(10.0, 10.0, 500.0, 500.0))?;
        canvas.read_pixels().map(drop)
    })?;
    println!(
        "  Image 1000x1000: {} created + {} when first drawn (pixels alone: {})",
        kib(bytes),
        kib(drawn),
        kib(4_000_000)
    );

    println!("time (average of many calls)");
    let chars = SENTENCE.chars().count();
    let t = micros(20_000, || first.measure(SENTENCE).map(drop))?;
    println!("  measure, {chars} Latin chars, with advances            {t:.1} us");
    let t = micros(20_000, || first.width(SENTENCE).map(drop))?;
    println!("  width only                                            {t:.1} us");
    let t = micros(20_000, || first.measure("word").map(drop))?;
    println!("  measure, one 4-letter word                            {t:.1} us");
    let t = micros(20_000, || first.measure(CHINESE).map(drop))?;
    println!(
        "  measure, {} Chinese chars (fallback font)             {t:.1} us",
        CHINESE.chars().count()
    );

    let mut surface = Surface::new(1280, 720, 1.0)?;
    let lines = 40;
    let mut list = vec![DisplayItem::Clear(Color::WHITE)];
    for line in 0..lines {
        let y = 10.0 + line as f32 * 17.0;
        list.push(DisplayItem::FillRect {
            rect: Rect::new(8.0, y, 600.0, 16.0),
            color: Color::rgb(240, 244, 250),
        });
        list.push(DisplayItem::Text {
            font: &first,
            text: SENTENCE,
            x: 10.0,
            baseline: y + 13.0,
            color: Color::BLACK,
        });
    }
    list.push(DisplayItem::Image {
        image: &image,
        dest: Rect::new(700.0, 20.0, 500.0, 500.0),
    });
    let t = micros(200, || {
        surface.draw(&list)?;
        // Reading forces the drawing to finish; a viewer would present instead.
        surface.read_pixels().map(drop)
    })?;
    println!(
        "  1280x720 page: {lines} text lines + rects + 1 scaled image, drawn and read back  {:.2} ms",
        t / 1000.0
    );
    let t = micros(200, || surface.read_pixels().map(drop))?;
    println!(
        "  of which reading back 1280x720 as RGBA                {:.2} ms",
        t / 1000.0
    );

    for (name, format, family) in FONT_FILES {
        let Some(file) = font_file(name) else {
            continue;
        };
        let t = micros(100, || FontLibrary::new()?.add_bytes(&file).map(drop))?;
        println!("  loading {name} ({format}) into a new library        {t:.0} us");
        let mut library = FontLibrary::new()?;
        library.add_bytes(&file)?;
        let desc = FontDesc::new(&[family], 16.0);
        let start = Instant::now();
        let font = Font::with_library(&desc, &library)?;
        font.measure(SENTENCE)?;
        let first = start.elapsed().as_secs_f64() * 1e6;
        let again = micros(2000, || Font::with_library(&desc, &library).map(drop))?;
        println!(
            "      its first Font and measurement {first:.0} us, each further Font {again:.1} us"
        );
    }
    Ok(())
}
