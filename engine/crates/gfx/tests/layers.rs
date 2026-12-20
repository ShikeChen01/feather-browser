//! Opacity groups: what they cost (bitmaps only for groups with visible
//! content, sized to their bounds, within a budget) and that the pixels are
//! the ones a whole-group composite gives.

use feather_gfx::{Color, Context, Font, FontDesc, Rect, Surface};

const RED: Color = Color::rgb(255, 0, 0);
const BLUE: Color = Color::rgb(0, 0, 255);
const WHITE: Color = Color::WHITE;
const BLACK: Color = Color::BLACK;

fn white_surface(width: u32, height: u32, scale: f32) -> Surface {
    let mut surface = Surface::new(width, height, scale).unwrap();
    surface.clear(WHITE).unwrap();
    surface
}

fn at(rgba: &[u8], width: u32, x: u32, y: u32) -> Color {
    let i = (y as usize * width as usize + x as usize) * 4;
    Color::rgba(rgba[i], rgba[i + 1], rgba[i + 2], rgba[i + 3])
}

fn near(a: Color, b: Color, tolerance: u8) -> bool {
    a.r.abs_diff(b.r) <= tolerance
        && a.g.abs_diff(b.g) <= tolerance
        && a.b.abs_diff(b.b) <= tolerance
        && a.a.abs_diff(b.a) <= tolerance
}

/// Panics with the first pixel that differs by more than `tolerance` in a
/// channel, and how many do.
fn assert_same(a: &[u8], b: &[u8], width: u32, tolerance: u8, what: &str) {
    assert_eq!(a.len(), b.len());
    let differ: Vec<usize> = (0..a.len() / 4)
        .filter(|&i| (0..4).any(|c| a[i * 4 + c].abs_diff(b[i * 4 + c]) > tolerance))
        .collect();
    if let Some(&first) = differ.first() {
        let (x, y) = (first as u32 % width, first as u32 / width);
        panic!(
            "{what}: {} pixels differ, first at ({x}, {y}): {:?} against {:?}",
            differ.len(),
            &a[first * 4..first * 4 + 4],
            &b[first * 4..first * 4 + 4]
        );
    }
}

fn font() -> Font {
    Font::new(&FontDesc::new(&["Arial", "sans-serif"], 16.0)).unwrap()
}

/// A scene with overlapping rectangles and text, drawn the same way with or
/// without an opacity-1 group around it.
fn scene(surface: &mut Surface, font: &Font, grouped: bool) {
    if grouped {
        surface.push_opacity(1.0).unwrap();
    }
    surface
        .fill_rect(
            Rect::new(3.3, 4.6, 40.2, 20.7),
            Color::rgba(200, 30, 30, 180),
        )
        .unwrap();
    surface
        .fill_rect(
            Rect::new(20.5, 10.25, 40.0, 30.0),
            Color::rgba(30, 30, 200, 160),
        )
        .unwrap();
    surface
        .draw_text(font, "Opacity grouped text", 6.5, 30.0, BLACK)
        .unwrap();
    if grouped {
        surface.pop_opacity().unwrap();
    }
}

// Translucent pixels go through the group's 8-bit bitmap before they are
// composited, so they may round differently by one: a bitmap one pixel off
// would differ by far more along every edge.
#[test]
fn a_group_bitmap_lines_up_with_the_surface_at_every_scale() {
    let font = font();
    for scale in [1.0f32, 1.25, 1.5, 2.0, 3.0] {
        let w = (120.0 * scale) as u32;
        let h = (60.0 * scale) as u32;
        let bounds = Rect::new(2.7, 3.1, 110.0, 50.0);
        // Bounds away from the origin, so the group's bitmap is offset.
        let mut grouped = white_surface(w, h, scale);
        grouped.push_opacity(1.0).unwrap();
        grouped.push_clip(bounds).unwrap();
        scene(&mut grouped, &font, false);
        grouped.pop_clip().unwrap();
        grouped.pop_opacity().unwrap();
        // The plain surface needs the same clip for the same pixels.
        let mut plain = white_surface(w, h, scale);
        plain.push_clip(bounds).unwrap();
        scene(&mut plain, &font, false);
        plain.pop_clip().unwrap();
        // On Windows Direct2D's float pipeline stays within 1 LSB; on Unix
        // 8-bit premultiplied ARGB32 group bitmaps can accumulate up to 2 LSB
        // across three overlapping translucent/antialiased items.
        #[cfg(windows)]
        let tolerance = 1;
        #[cfg(unix)]
        let tolerance = 2;
        assert_same(
            &plain.read_pixels().unwrap(),
            &grouped.read_pixels().unwrap(),
            w,
            tolerance,
            &format!("scale {scale}"),
        );
        let stats = grouped.layer_stats();
        assert_eq!(stats.layers, 1, "scale {scale}: {stats:?}");
        assert_eq!(stats.layer_bytes, 0, "released after the pop");
    }
}

#[test]
fn an_opacity_one_group_changes_no_pixel() {
    let font = font();
    for scale in [1.0f32, 1.5, 2.0] {
        let w = (120.0 * scale) as u32;
        let h = (60.0 * scale) as u32;
        let mut plain = white_surface(w, h, scale);
        scene(&mut plain, &font, false);
        let mut grouped = white_surface(w, h, scale);
        scene(&mut grouped, &font, true);
        // On Windows Direct2D's float pipeline stays within 1 LSB; on Unix
        // 8-bit premultiplied ARGB32 group bitmaps can accumulate up to 2 LSB
        // across three overlapping translucent/antialiased items.
        #[cfg(windows)]
        let tolerance = 1;
        #[cfg(unix)]
        let tolerance = 2;
        assert_same(
            &plain.read_pixels().unwrap(),
            &grouped.read_pixels().unwrap(),
            w,
            tolerance,
            &format!("scale {scale}"),
        );
    }
}

#[test]
fn overlapping_items_composite_as_one() {
    let mut surface = white_surface(80, 40, 1.0);
    surface.push_opacity(0.5).unwrap();
    surface
        .fill_rect(Rect::new(10.0, 10.0, 40.0, 20.0), RED)
        .unwrap();
    surface
        .fill_rect(Rect::new(25.0, 10.0, 40.0, 20.0), BLUE)
        .unwrap();
    surface.pop_opacity().unwrap();
    let px = surface.read_pixels().unwrap();
    assert!(near(at(&px, 80, 15, 20), Color::rgb(255, 128, 128), 2));
    assert!(near(at(&px, 80, 35, 20), Color::rgb(128, 128, 255), 2));
    assert_eq!(at(&px, 80, 35, 20), at(&px, 80, 55, 20));
    let stats = surface.layer_stats();
    assert_eq!((stats.groups, stats.layers, stats.single_items), (1, 1, 0));
}

#[test]
fn a_group_of_one_item_gets_no_bitmap_and_the_same_pixels() {
    let font = font();
    // One rectangle, one text run, one border: each alone in its group.
    let mut direct = white_surface(200, 60, 1.0);
    direct.push_opacity(0.4).unwrap();
    direct
        .fill_rect(Rect::new(5.0, 5.0, 50.0, 50.0), RED)
        .unwrap();
    direct.pop_opacity().unwrap();
    direct.push_opacity(0.6).unwrap();
    direct.draw_text(&font, "Faded", 70.0, 30.0, BLACK).unwrap();
    direct.pop_opacity().unwrap();
    direct.push_opacity(0.3).unwrap();
    direct
        .stroke_rect(Rect::new(140.0, 5.0, 50.0, 50.0), 6.0, BLUE)
        .unwrap();
    direct.pop_opacity().unwrap();
    let stats = direct.layer_stats();
    assert_eq!(stats.layers, 0, "{stats:?}");
    assert_eq!(stats.single_items, 3, "{stats:?}");

    // The same pixels with two items in each group, which takes a bitmap.
    let mut layered = white_surface(200, 60, 1.0);
    layered.push_opacity(0.4).unwrap();
    layered
        .fill_rect(Rect::new(5.0, 5.0, 25.0, 50.0), RED)
        .unwrap();
    layered
        .fill_rect(Rect::new(30.0, 5.0, 25.0, 50.0), RED)
        .unwrap();
    layered.pop_opacity().unwrap();
    layered.push_opacity(0.6).unwrap();
    layered
        .draw_text(&font, "Faded", 70.0, 30.0, BLACK)
        .unwrap();
    layered
        .fill_rect(Rect::new(195.0, 55.0, 1.0, 1.0), WHITE)
        .unwrap();
    layered.pop_opacity().unwrap();
    layered.push_opacity(0.3).unwrap();
    layered
        .stroke_rect(Rect::new(140.0, 5.0, 50.0, 50.0), 6.0, BLUE)
        .unwrap();
    layered
        .fill_rect(Rect::new(196.0, 56.0, 1.0, 1.0), WHITE)
        .unwrap();
    layered.pop_opacity().unwrap();
    assert_eq!(layered.layer_stats().layers, 3);

    let a = direct.read_pixels().unwrap();
    let b = layered.read_pixels().unwrap();
    let mut worst = 0u8;
    for (x, y) in (0..200u32).flat_map(|x| (0..55u32).map(move |y| (x, y))) {
        let (p, q) = (at(&a, 200, x, y), at(&b, 200, x, y));
        worst = worst
            .max(p.r.abs_diff(q.r))
            .max(p.g.abs_diff(q.g))
            .max(p.b.abs_diff(q.b));
    }
    // Brush opacity against an 8-bit group bitmap: rounding only.
    assert!(worst <= 1, "largest channel difference {worst}");
}

#[test]
fn nested_single_item_groups_multiply() {
    let mut surface = white_surface(40, 40, 1.0);
    surface.push_opacity(0.5).unwrap();
    surface.push_opacity(0.5).unwrap();
    surface
        .fill_rect(Rect::new(0.0, 0.0, 40.0, 40.0), BLACK)
        .unwrap();
    surface.pop_opacity().unwrap();
    surface.pop_opacity().unwrap();
    let px = surface.read_pixels().unwrap();
    assert!(
        near(at(&px, 40, 20, 20), Color::rgb(191, 191, 191), 1),
        "{:?}",
        at(&px, 40, 20, 20)
    );
    let stats = surface.layer_stats();
    assert_eq!(stats.layers, 0, "{stats:?}");
}

#[test]
fn nested_groups_with_overlap_composite_inside_out() {
    let mut surface = white_surface(80, 40, 1.0);
    surface.push_opacity(0.5).unwrap();
    surface
        .fill_rect(Rect::new(0.0, 0.0, 40.0, 40.0), RED)
        .unwrap();
    surface.push_opacity(0.5).unwrap();
    surface
        .fill_rect(Rect::new(20.0, 0.0, 40.0, 40.0), BLUE)
        .unwrap();
    surface
        .fill_rect(Rect::new(30.0, 0.0, 40.0, 40.0), BLUE)
        .unwrap();
    surface.pop_opacity().unwrap();
    surface.pop_opacity().unwrap();
    let px = surface.read_pixels().unwrap();
    // Outer group: red, then blue at 50% over it -> (128, 0, 128), then 50% over white.
    assert!(
        near(at(&px, 80, 25, 20), Color::rgb(191, 128, 191), 2),
        "{:?}",
        at(&px, 80, 25, 20)
    );
    // Blue alone: 25% blue over white.
    assert!(
        near(at(&px, 80, 65, 20), Color::rgb(191, 191, 255), 2),
        "{:?}",
        at(&px, 80, 65, 20)
    );
    assert_eq!(surface.layer_stats().layers, 2);
}

#[test]
fn groups_outside_the_surface_cost_nothing() {
    let font = font();
    let mut surface = white_surface(200, 100, 1.0);
    for i in 0..500 {
        let y = 200.0 + i as f32 * 30.0;
        surface.push_opacity(0.5).unwrap();
        surface
            .fill_rect(Rect::new(0.0, y, 100.0, 20.0), RED)
            .unwrap();
        surface
            .draw_text(&font, "below the fold", 0.0, y + 15.0, BLACK)
            .unwrap();
        surface.pop_opacity().unwrap();
    }
    // Inside a clip that shows nothing.
    surface.push_clip(Rect::new(10.0, 10.0, 0.0, 0.0)).unwrap();
    surface.push_opacity(0.5).unwrap();
    surface
        .fill_rect(Rect::new(0.0, 0.0, 100.0, 100.0), RED)
        .unwrap();
    surface
        .fill_rect(Rect::new(0.0, 0.0, 50.0, 50.0), BLUE)
        .unwrap();
    surface.pop_opacity().unwrap();
    surface.pop_clip().unwrap();
    let stats = surface.layer_stats();
    assert_eq!(stats.layers, 0, "{stats:?}");
    assert_eq!(stats.empty, 501, "{stats:?}");
    assert!(stats.culled_items >= 1002, "{stats:?}");
    assert_eq!(stats.peak_layer_bytes, 0);
    let px = surface.read_pixels().unwrap();
    assert!(px.chunks(4).all(|p| p == [255, 255, 255, 255]));
}

#[test]
fn a_bounding_clip_sizes_the_bitmap() {
    let mut surface = white_surface(1280, 800, 1.0);
    surface.push_opacity(0.5).unwrap();
    surface
        .push_clip(Rect::new(100.0, 200.0, 50.0, 30.0))
        .unwrap();
    surface
        .fill_rect(Rect::new(100.0, 200.0, 50.0, 30.0), RED)
        .unwrap();
    surface
        .fill_rect(Rect::new(110.0, 205.0, 20.0, 20.0), BLUE)
        .unwrap();
    surface.pop_clip().unwrap();
    surface.pop_opacity().unwrap();
    let stats = surface.layer_stats();
    assert_eq!(stats.layers, 1);
    assert_eq!(stats.largest_layer_bytes, 50 * 30 * 4, "{stats:?}");
    // Without one, the group gets the part of the surface its clips leave.
    surface
        .push_clip(Rect::new(0.0, 0.0, 300.0, 100.0))
        .unwrap();
    surface.push_opacity(0.5).unwrap();
    surface
        .fill_rect(Rect::new(10.0, 10.0, 20.0, 20.0), RED)
        .unwrap();
    surface
        .fill_rect(Rect::new(15.0, 15.0, 20.0, 20.0), BLUE)
        .unwrap();
    surface.pop_opacity().unwrap();
    surface.pop_clip().unwrap();
    assert_eq!(surface.layer_stats().largest_layer_bytes, 300 * 100 * 4);
    // At scale 2 the bitmap is in device pixels, partly off the surface here.
    let mut surface = white_surface(200, 200, 2.0);
    surface.push_opacity(0.5).unwrap();
    surface
        .push_clip(Rect::new(80.0, 10.0, 40.0, 20.0))
        .unwrap();
    surface
        .fill_rect(Rect::new(80.0, 10.0, 40.0, 20.0), RED)
        .unwrap();
    surface
        .fill_rect(Rect::new(85.0, 15.0, 10.0, 10.0), BLUE)
        .unwrap();
    surface.pop_clip().unwrap();
    surface.pop_opacity().unwrap();
    assert_eq!(surface.layer_stats().largest_layer_bytes, 40 * 40 * 4);
}

#[test]
fn content_after_the_bounding_clip_still_shows() {
    let mut surface = white_surface(100, 50, 1.0);
    surface.push_opacity(0.5).unwrap();
    surface.push_clip(Rect::new(0.0, 0.0, 40.0, 50.0)).unwrap();
    surface
        .fill_rect(Rect::new(0.0, 0.0, 40.0, 50.0), RED)
        .unwrap();
    surface
        .fill_rect(Rect::new(10.0, 0.0, 10.0, 50.0), BLUE)
        .unwrap();
    surface.pop_clip().unwrap();
    surface
        .fill_rect(Rect::new(60.0, 0.0, 40.0, 50.0), BLUE)
        .unwrap();
    surface.pop_opacity().unwrap();
    let px = surface.read_pixels().unwrap();
    assert!(near(at(&px, 100, 5, 25), Color::rgb(255, 128, 128), 2));
    assert!(near(at(&px, 100, 15, 25), Color::rgb(128, 128, 255), 2));
    assert!(
        near(at(&px, 100, 80, 25), Color::rgb(128, 128, 255), 2),
        "{:?}",
        at(&px, 100, 80, 25)
    );
}

#[test]
fn a_group_survives_a_read_in_the_middle() {
    let mut surface = white_surface(80, 40, 1.0);
    surface.push_opacity(0.5).unwrap();
    surface
        .fill_rect(Rect::new(0.0, 0.0, 40.0, 40.0), RED)
        .unwrap();
    surface
        .fill_rect(Rect::new(10.0, 0.0, 10.0, 40.0), RED)
        .unwrap();
    let first = surface.read_pixels().unwrap();
    assert!(near(at(&first, 80, 5, 20), Color::rgb(255, 128, 128), 2));
    surface
        .fill_rect(Rect::new(40.0, 0.0, 40.0, 40.0), BLUE)
        .unwrap();
    surface.pop_opacity().unwrap();
    let px = surface.read_pixels().unwrap();
    assert!(
        near(at(&px, 80, 5, 20), Color::rgb(255, 128, 128), 2),
        "{:?}",
        at(&px, 80, 5, 20)
    );
    assert!(
        near(at(&px, 80, 60, 20), Color::rgb(128, 128, 255), 2),
        "{:?}",
        at(&px, 80, 60, 20)
    );
    assert_eq!(surface.layer_stats().layer_bytes, 0);
}

#[test]
fn over_budget_groups_still_draw() {
    let mut surface = white_surface(100, 100, 1.0);
    surface.set_layer_budget(100 * 100 * 4).unwrap();
    surface.push_opacity(0.5).unwrap();
    surface
        .fill_rect(Rect::new(0.0, 0.0, 100.0, 50.0), RED)
        .unwrap();
    surface.push_opacity(0.5).unwrap();
    surface
        .fill_rect(Rect::new(0.0, 50.0, 100.0, 50.0), BLUE)
        .unwrap();
    surface
        .fill_rect(Rect::new(0.0, 75.0, 100.0, 25.0), BLUE)
        .unwrap();
    surface.pop_opacity().unwrap();
    surface.pop_opacity().unwrap();
    let stats = surface.layer_stats();
    assert_eq!((stats.layers, stats.over_budget), (1, 1), "{stats:?}");
    assert!(stats.peak_layer_bytes <= stats.layer_budget);
    let px = surface.read_pixels().unwrap();
    assert!(near(at(&px, 100, 50, 25), Color::rgb(255, 128, 128), 2));
    // Inner over-budget group: 50% * 50% blue, items not overlapping exactly.
    assert!(
        near(at(&px, 100, 50, 60), Color::rgb(191, 191, 255), 2),
        "{:?}",
        at(&px, 100, 50, 60)
    );
    // Where its two items overlap, the approximation is darker.
    assert!(at(&px, 100, 50, 90).r < 191);
}

#[test]
fn three_thousand_nested_and_sibling_groups_stay_within_the_budget() {
    let _context = Context::acquire().unwrap();
    let font = font();
    let budget: u64 = 32 << 20;
    let draw = |surface: &mut Surface| {
        // 3,000 nested groups, each with two overlapping items, all visible.
        for i in 0..3000 {
            let d = (i % 300) as f32;
            surface.push_opacity(0.99).unwrap();
            surface
                .fill_rect(Rect::new(d, d, 400.0, 300.0), RED)
                .unwrap();
            surface
                .draw_text(&font, "nested", d, d + 20.0, BLACK)
                .unwrap();
        }
        let grown = feather_gfx::process_private_bytes();
        for _ in 0..3000 {
            surface.pop_opacity().unwrap();
        }
        // 3,000 siblings.
        for i in 0..3000 {
            let x = (i % 60) as f32 * 20.0;
            let y = (i / 60) as f32 * 15.0;
            surface.push_opacity(0.5).unwrap();
            surface
                .fill_rect(Rect::new(x, y, 18.0, 12.0), BLUE)
                .unwrap();
            surface
                .fill_rect(Rect::new(x + 4.0, y + 4.0, 18.0, 12.0), RED)
                .unwrap();
            surface.pop_opacity().unwrap();
        }
        grown
    };
    let before = feather_gfx::process_private_bytes();
    let mut surface = white_surface(1280, 800, 1.0);
    surface.set_layer_budget(budget).unwrap();
    let deepest = draw(&mut surface);
    let px = surface.read_pixels().unwrap();
    assert_eq!(px.len(), 1280 * 800 * 4);
    let after = feather_gfx::process_private_bytes();
    let stats = surface.layer_stats();
    println!(
        "6,000 groups: {stats:?}; private bytes +{} MB at the deepest nesting, +{} MB after",
        deepest.saturating_sub(before) >> 20,
        after.saturating_sub(before) >> 20
    );
    assert_eq!(stats.groups, 6000);
    assert!(stats.peak_layer_bytes <= budget, "{stats:?}");
    assert!(stats.over_budget > 0, "{stats:?}");
    assert_eq!(stats.layer_bytes, 0);
    // The surface (4 MB), the budget, and Direct2D's own working memory.
    let limit = budget + (64 << 20);
    assert!(
        deepest.saturating_sub(before) < limit,
        "{} bytes at the deepest nesting",
        deepest.saturating_sub(before)
    );
    assert!(after.saturating_sub(before) < limit);
}
