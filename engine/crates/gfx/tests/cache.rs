//! The process-wide font cache and the glyph cache budget: what a second
//! page reuses, what is held once, what stays packed, and that threads can
//! share it.
//!
//! The cache's counts are for the whole process, so every test here holds
//! one lock and lets go of what it made before it ends.

use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard};

use feather_gfx::{
    Color, Context, DisplayItem, FaceOverride, Font, FontCacheStats, FontDesc, FontLibrary,
    Surface, font_cache_stats, trim_font_cache,
};

static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

fn one_at_a_time() -> MutexGuard<'static, ()> {
    ONE_AT_A_TIME
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn font_file(name: &str) -> Vec<u8> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../conformance/wpt-css2/fonts")
        .join(name);
    std::fs::read(&path).unwrap_or_else(|error| {
        panic!(
            "{}: {error}\nthe test fonts are fetched by `node conformance/fetch.mjs`",
            path.display()
        )
    })
}

/// What one page does with fonts: two web fonts, one of them under two
/// `@font-face` rules, and some installed fonts; measured and drawn. Returns
/// the widths it measured.
fn page(ahem: &[u8], woff2: &[u8]) -> Vec<f32> {
    let mut library = FontLibrary::new().unwrap();
    library
        .add_bytes_as(ahem, &FaceOverride::new("Ahem"))
        .unwrap();
    library
        .add_bytes_as(woff2, &FaceOverride::new("Mono"))
        .unwrap();
    library
        .add_bytes_as(woff2, &FaceOverride::new("Mono Again").weight(700))
        .unwrap();
    let descs = [
        FontDesc::new(&["Ahem"], 20.0),
        FontDesc::new(&["Mono", "monospace"], 16.0),
        FontDesc::new(&["Georgia", "serif"], 16.0),
        FontDesc::new(&["Arial"], 13.0).weight(700),
        FontDesc::new(&["sans-serif"], 16.0).italic(true),
    ];
    let fonts: Vec<Font> = descs
        .iter()
        .map(|desc| Font::with_library(desc, &library).unwrap())
        .collect();
    let widths = fonts
        .iter()
        .map(|font| font.width("Hello, cache XXXX").unwrap())
        .collect();
    let mut surface = Surface::new(300, 120, 1.0).unwrap();
    let items: Vec<DisplayItem> = fonts
        .iter()
        .enumerate()
        .map(|(i, font)| DisplayItem::Text {
            font,
            text: "Hello, cache XXXX",
            x: 4.0,
            baseline: 20.0 * (i as f32 + 1.0),
            color: Color::BLACK,
        })
        .collect();
    surface.draw(&items).unwrap();
    surface.read_pixels().unwrap();
    widths
}

fn diff(after: &FontCacheStats, before: &FontCacheStats) -> FontCacheStats {
    FontCacheStats {
        file_hits: after.file_hits - before.file_hits,
        file_misses: after.file_misses - before.file_misses,
        face_hits: after.face_hits - before.face_hits,
        face_misses: after.face_misses - before.face_misses,
        format_hits: after.format_hits - before.format_hits,
        format_misses: after.format_misses - before.format_misses,
        unpacks: after.unpacks - before.unpacks,
        ..*after
    }
}

#[test]
fn a_second_page_reuses_the_font_cache() {
    let _one = one_at_a_time();
    // The viewer's thread keeps its context; so does this test.
    let _context = Context::acquire().unwrap();
    let ahem = font_file("Ahem.ttf");
    let woff2 = font_file("hasubi-mono/HasubiMono-Regular.woff2");

    let start = font_cache_stats();
    let first = page(&ahem, &woff2);
    let after_first = font_cache_stats();
    let one = diff(&after_first, &start);
    println!("first page: {one:?}");
    // Three files added, two of them alike: two files, one copy each.
    assert_eq!(one.file_misses, 2, "{one:?}");
    assert_eq!(one.file_hits, 1, "{one:?}");
    // The page's fonts are gone, its two files stay for the next page.
    assert!(after_first.unused_files >= 2, "{after_first:?}");

    let second = page(&ahem, &woff2);
    let two = diff(&font_cache_stats(), &after_first);
    println!("second page: {two:?}");
    assert_eq!(second, first, "the second page measures the same");
    assert_eq!(two.file_misses, 0, "no file loaded again: {two:?}");
    assert_eq!(two.file_hits, 3, "{two:?}");
    // Installed fonts: faces and text formats made for the first page are
    // found again (three descriptions name only installed fonts here).
    assert!(two.format_hits >= 3, "{two:?}");
    assert!(
        two.format_misses <= 2,
        "only the web fonts' formats are made again: {two:?}"
    );
    assert!(two.face_misses <= 2, "{two:?}");

    // A second page open at the same time shares the library's collection,
    // faces and formats outright.
    let mut a = FontLibrary::new().unwrap();
    let mut b = FontLibrary::new().unwrap();
    for library in [&mut a, &mut b] {
        library
            .add_bytes_as(&ahem, &FaceOverride::new("Ahem"))
            .unwrap();
    }
    let before = font_cache_stats();
    let font_a = Font::with_library(&FontDesc::new(&["Ahem"], 20.0), &a).unwrap();
    let font_b = Font::with_library(&FontDesc::new(&["Ahem"], 20.0), &b).unwrap();
    let shared = diff(&font_cache_stats(), &before);
    assert_eq!(font_cache_stats().snapshot_hits - before.snapshot_hits, 1);
    assert_eq!(shared.format_misses, 1, "{shared:?}");
    assert_eq!(shared.format_hits, 1, "{shared:?}");
    assert_eq!(font_a.width("XX").unwrap(), 40.0);
    assert_eq!(font_b.width("XX").unwrap(), 40.0);
    drop((font_a, font_b, a, b));
    trim_font_cache();
    assert_eq!(font_cache_stats().unused_files, 0);
}

#[test]
fn identical_bytes_are_held_once() {
    let _one = one_at_a_time();
    let _context = Context::acquire().unwrap();
    trim_font_cache();
    // 637 KiB: 50 copies would be 31 MiB.
    let lato = font_file("Lato-Medium.ttf");
    let before = font_cache_stats();
    let private_before = feather_gfx::process_private_bytes();
    let libraries: Vec<FontLibrary> = (0..50)
        .map(|_| {
            let mut library = FontLibrary::new().unwrap();
            library.add_bytes(&lato).unwrap();
            library
        })
        .collect();
    let fonts: Vec<Font> = libraries
        .iter()
        .map(|library| Font::with_library(&FontDesc::new(&["Lato"], 16.0), library).unwrap())
        .collect();
    let width = fonts[0].width("shared").unwrap();
    assert!(
        fonts
            .iter()
            .all(|font| font.width("shared").unwrap() == width)
    );
    let held = feather_gfx::process_private_bytes().saturating_sub(private_before);
    let stats = font_cache_stats();
    println!("50 libraries with the same 637 KiB font: {held} bytes, {stats:?}");
    assert_eq!(stats.files - before.files, 1);
    assert_eq!(stats.file_hits - before.file_hits, 49);
    assert!(held < 8 << 20, "{held} bytes held for one font file");
    drop(fonts);
    drop(libraries);
    trim_font_cache();
    assert_eq!(font_cache_stats().files, before.files);
}

#[test]
fn packed_fonts_stay_packed_until_text_is_shaped_with_them() {
    let _one = one_at_a_time();
    let _context = Context::acquire().unwrap();
    trim_font_cache();
    let woff2 = font_file("hasubi-mono/HasubiMono-Regular.woff2");
    let mut library = FontLibrary::new().unwrap();
    library
        .add_bytes_as(&woff2, &FaceOverride::new("Packed"))
        .unwrap();
    let added = font_cache_stats();
    assert_eq!(
        added.unpacked_bytes, 0,
        "checked, then let go of: {added:?}"
    );
    assert_eq!(added.file_bytes, woff2.len() as u64);

    let font = Font::with_library(&FontDesc::new(&["Packed"], 16.0), &library).unwrap();
    assert!(font.width("abc").unwrap() > 0.0);
    let used = font_cache_stats();
    assert!(used.unpacked_bytes > woff2.len() as u64, "{used:?}");
    // Measuring again does not unpack again.
    for _ in 0..20 {
        font.width("abc def").unwrap();
    }
    assert_eq!(font_cache_stats().unpacks, used.unpacks);

    // Once used, only the unpacked copy is held, never both.
    assert_eq!(used.file_bytes, used.unpacked_bytes, "{used:?}");

    drop(font);
    drop(library);
    // Unused, the file stays (unpacked) for the next page, within the budget.
    let unused = font_cache_stats();
    assert_eq!(unused.unused_files, 1, "{unused:?}");
    assert_eq!(unused.unused_file_bytes, used.unpacked_bytes);
    trim_font_cache();
    assert_eq!(font_cache_stats().files, 0);
}

#[test]
fn partitions_do_not_share_files() {
    let _one = one_at_a_time();
    let _context = Context::acquire().unwrap();
    trim_font_cache();
    let ahem = font_file("Ahem.ttf");
    let before = font_cache_stats();
    let mut a = FontLibrary::new().unwrap();
    a.set_partition("https://a.example").unwrap();
    a.add_bytes(&ahem).unwrap();
    let mut b = FontLibrary::new().unwrap();
    b.set_partition("https://b.example").unwrap();
    b.add_bytes(&ahem).unwrap();
    let mut c = FontLibrary::new().unwrap();
    c.set_partition("https://a.example").unwrap();
    c.add_bytes(&ahem).unwrap();
    let stats = font_cache_stats();
    assert_eq!(stats.file_misses - before.file_misses, 2);
    assert_eq!(stats.file_hits - before.file_hits, 1);
    assert!(b.set_partition(&"x".repeat(257)).is_err());
    for library in [&a, &b, &c] {
        let font = Font::with_library(&FontDesc::new(&["Ahem"], 10.0), library).unwrap();
        assert_eq!(font.width("XX").unwrap(), 20.0);
    }
    drop((a, b, c));
    trim_font_cache();
}

#[test]
fn threads_share_the_cache() {
    let _one = one_at_a_time();
    let ahem = font_file("Ahem.ttf");
    let woff2 = font_file("hasubi-mono/HasubiMono-Regular.woff2");
    let _context = Context::acquire().unwrap();
    // One library on this thread holds the files while the others come and go.
    let mut here = FontLibrary::new().unwrap();
    here.add_bytes_as(&ahem, &FaceOverride::new("Ahem"))
        .unwrap();
    here.add_bytes_as(&woff2, &FaceOverride::new("Mono"))
        .unwrap();
    let mono = Font::with_library(&FontDesc::new(&["Mono"], 16.0), &here).unwrap();
    let expected = mono.width("threads").unwrap();
    let before = font_cache_stats();
    std::thread::scope(|scope| {
        for t in 0..4 {
            let (ahem, woff2) = (&ahem, &woff2);
            scope.spawn(move || {
                for round in 0..25 {
                    let mut library = FontLibrary::new().unwrap();
                    library
                        .add_bytes_as(ahem, &FaceOverride::new("Ahem"))
                        .unwrap();
                    library
                        .add_bytes_as(woff2, &FaceOverride::new("Mono"))
                        .unwrap();
                    let size = 10.0 + ((t * 25 + round) % 7) as f32;
                    let ahem_font =
                        Font::with_library(&FontDesc::new(&["Ahem"], size), &library).unwrap();
                    assert_eq!(ahem_font.width("XXXX").unwrap(), 4.0 * size);
                    let mono =
                        Font::with_library(&FontDesc::new(&["Mono"], 16.0), &library).unwrap();
                    assert_eq!(mono.width("threads").unwrap(), expected);
                    let system = Font::new(&FontDesc::new(&["Arial"], size)).unwrap();
                    assert!(system.width("threads").unwrap() > 0.0);
                    let mut surface = Surface::new(64, 32, 1.0).unwrap();
                    surface
                        .draw_text(&mono, "abc", 2.0, 20.0, Color::BLACK)
                        .unwrap();
                    surface.read_pixels().unwrap();
                }
            });
        }
    });
    let after = font_cache_stats();
    assert_eq!(
        after.file_misses, before.file_misses,
        "every thread found the files: {after:?}"
    );
    assert_eq!(after.file_hits - before.file_hits, 200);
    drop(mono);
    drop(here);
    trim_font_cache();
}

#[test]
fn the_glyph_budget_keeps_the_glyph_cache_bounded() {
    let _one = one_at_a_time();
    let context = Context::acquire().unwrap();
    context.set_glyph_budget(1 << 20).unwrap();
    let ahem = font_file("Ahem.ttf");
    let mut library = FontLibrary::new().unwrap();
    library.add_bytes(&ahem).unwrap();
    let mut surface = Surface::new(800, 600, 1.0).unwrap();
    let start = context.glyph_stats().unwrap();
    let text = "The quick brown fox jumps over the lazy dog";
    // Many faces and sizes: a few megabytes of rasterised glyphs.
    let fonts: Vec<Font> = (0..120)
        .map(|i| {
            let family = ["Georgia", "Segoe UI", "Consolas", "Arial"][i % 4];
            Font::new(&FontDesc::new(&[family], 12.0 + (i / 4) as f32).italic(i % 3 == 0)).unwrap()
        })
        .collect();
    for chunk in fonts.chunks(20) {
        let items: Vec<DisplayItem> = chunk
            .iter()
            .enumerate()
            .map(|(i, font)| DisplayItem::Text {
                font,
                text,
                x: 0.0,
                baseline: 30.0 * (i as f32 + 1.0),
                color: Color::BLACK,
            })
            .collect();
        surface.draw(&items).unwrap();
        surface.read_pixels().unwrap();
        let stats = context.glyph_stats().unwrap();
        assert!(stats.estimate <= 4 * stats.budget, "{stats:?}");
    }
    let stats = context.glyph_stats().unwrap();
    println!("glyph cache after 120 fonts: {stats:?}");
    assert!(stats.generations > start.generations, "{stats:?}");

    // Drawing the same text again, as a page that scrolls does, keeps the
    // factory (it is given back once it is 2 seconds old).
    context.trim_glyph_cache().unwrap();
    let page: Vec<DisplayItem> = fonts[..10]
        .iter()
        .enumerate()
        .map(|(i, font)| DisplayItem::Text {
            font,
            text,
            x: 0.0,
            baseline: 30.0 * (i as f32 + 1.0),
            color: Color::BLACK,
        })
        .collect();
    surface.draw(&page).unwrap();
    surface.read_pixels().unwrap();
    let once = context.glyph_stats().unwrap();
    let started = std::time::Instant::now();
    for _ in 0..20 {
        surface.draw(&page).unwrap();
        surface.read_pixels().unwrap();
    }
    let again = context.glyph_stats().unwrap();
    if started.elapsed() < std::time::Duration::from_millis(1500) {
        assert_eq!(again.generations, once.generations, "{again:?}");
    }

    // Drawing after a new factory is as exact as before it.
    context.trim_glyph_cache().unwrap();
    let font = Font::with_library(&FontDesc::new(&["Ahem"], 20.0), &library).unwrap();
    let mut exact = Surface::new(40, 20, 1.0).unwrap();
    exact.clear(Color::WHITE).unwrap();
    exact
        .draw_text(&font, "XX", 0.0, 16.0, Color::BLACK)
        .unwrap();
    let rgba = exact.read_pixels().unwrap();
    assert!(
        rgba.chunks(4).all(|p| p == [0, 0, 0, 255]),
        "Ahem fills its em boxes exactly"
    );
    context
        .set_glyph_budget(feather_gfx::DEFAULT_GLYPH_BUDGET)
        .unwrap();
}
