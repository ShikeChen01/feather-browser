//! Reading an image's size without decoding it, and decoding it at the size
//! it will be shown instead of the size it is stored.

use std::path::{Path, PathBuf};

use feather_gfx::{Color, ErrorKind, Image, Rect, Surface};

fn fixture(name: &str) -> Vec<u8> {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/data")
        .join(name);
    std::fs::read(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

/// A PNG file of what `draw` painted on a surface of this size.
fn png(name: &str, width: u32, height: u32, draw: impl FnOnce(&mut Surface)) -> Vec<u8> {
    let mut surface = Surface::new(width, height, 1.0).unwrap();
    draw(&mut surface);
    let file = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    surface.save_png(&file).unwrap();
    std::fs::read(file).unwrap()
}

/// Red, green, blue, alpha of one pixel.
fn pixel(image: &Image, x: u32, y: u32) -> [u8; 4] {
    let rgba = image.to_rgba().unwrap();
    let at = (y * image.width() + x) as usize * 4;
    [rgba[at], rgba[at + 1], rgba[at + 2], rgba[at + 3]]
}

fn near(got: [u8; 4], wanted: [u8; 4], by: u8) -> bool {
    got.iter()
        .zip(&wanted)
        .all(|(got, wanted)| got.abs_diff(*wanted) <= by)
}

#[test]
fn the_size_is_read_without_decoding() {
    for name in [
        "quad.png",
        "quad.jpg",
        "quad.gif",
        "quad.bmp",
        "alpha.png",
        "anim.gif",
    ] {
        let bytes = fixture(name);
        let decoded = Image::decode(&bytes).unwrap();
        assert_eq!(
            Image::probe(&bytes).unwrap(),
            (decoded.width(), decoded.height()),
            "{name}"
        );
    }
    let large = png("probe-large.png", 1200, 900, |surface| {
        surface.clear(Color::rgb(10, 20, 30)).unwrap();
    });
    assert_eq!(Image::probe(&large).unwrap(), (1200, 900));

    // What is not an image is an error, as it is for decode.
    assert_eq!(
        Image::probe(&[]).unwrap_err().kind(),
        ErrorKind::UnsupportedImage
    );
    assert_eq!(
        Image::probe(b"not an image at all").unwrap_err().kind(),
        ErrorKind::UnsupportedImage
    );
    assert!(Image::probe(&[0u8; 4096]).is_err());
    // Cut short anywhere: an answer or an error, never a crash.
    for cut in [1, 8, 20, 33, 60, large.len() / 2, large.len() - 1] {
        let _ = Image::probe(&large[..cut]);
        let _ = Image::decode_scaled(&large[..cut], 100, 75);
    }
}

#[test]
fn an_image_is_decoded_at_the_size_asked_for() {
    // Left half red, right half blue.
    let bytes = png("scaled-halves.png", 400, 300, |surface| {
        surface.clear(Color::rgb(200, 0, 0)).unwrap();
        surface
            .fill_rect(Rect::new(200.0, 0.0, 200.0, 300.0), Color::rgb(0, 0, 200))
            .unwrap();
    });
    let small = Image::decode_scaled(&bytes, 100, 75).unwrap();
    assert_eq!((small.width(), small.height()), (100, 75));
    for y in [0, 37, 74] {
        assert!(
            near(pixel(&small, 10, y), [200, 0, 0, 255], 2),
            "{:?}",
            pixel(&small, 10, y)
        );
        assert!(
            near(pixel(&small, 90, y), [0, 0, 200, 255], 2),
            "{:?}",
            pixel(&small, 90, y)
        );
    }
    // Any shape may be asked for, not only the image's own.
    let squashed = Image::decode_scaled(&bytes, 40, 200).unwrap();
    assert_eq!((squashed.width(), squashed.height()), (40, 200));
    assert!(near(pixel(&squashed, 4, 100), [200, 0, 0, 255], 2));
    assert!(near(pixel(&squashed, 36, 100), [0, 0, 200, 255], 2));

    // Never larger than the file: at or above its size it is the plain decode.
    let whole = Image::decode(&bytes).unwrap();
    for (width, height) in [(400, 300), (4000, 3000), (u32::MAX, u32::MAX)] {
        let same = Image::decode_scaled(&bytes, width, height).unwrap();
        assert_eq!((same.width(), same.height()), (400, 300));
        assert_eq!(same.to_rgba().unwrap(), whole.to_rgba().unwrap());
    }
    // One side may stay as it is.
    let narrow = Image::decode_scaled(&bytes, 100, 5000).unwrap();
    assert_eq!((narrow.width(), narrow.height()), (100, 300));

    assert_eq!(
        Image::decode_scaled(&bytes, 0, 10).unwrap_err().kind(),
        ErrorKind::InvalidArgument
    );
    assert_eq!(
        Image::decode_scaled(&bytes, 10, 0).unwrap_err().kind(),
        ErrorKind::InvalidArgument
    );
    assert_eq!(
        Image::decode_scaled(b"not an image", 10, 10)
            .unwrap_err()
            .kind(),
        ErrorKind::UnsupportedImage
    );
}

#[test]
fn transparency_does_not_darken_the_edges() {
    // Left half opaque green, right half fully transparent.
    let bytes = png("scaled-edge.png", 202, 100, |surface| {
        surface.clear(Color::TRANSPARENT).unwrap();
        surface
            .fill_rect(Rect::new(0.0, 0.0, 101.0, 100.0), Color::rgb(0, 160, 0))
            .unwrap();
    });
    let whole = Image::decode(&bytes).unwrap();
    assert_eq!(pixel(&whole, 10, 50), [0, 160, 0, 255]);
    assert_eq!(
        pixel(&whole, 190, 50)[3],
        0,
        "the surface's transparency is kept in the file"
    );

    // Scaled by an odd amount, so that pixels along the edge mix both halves.
    let small = Image::decode_scaled(&bytes, 67, 33).unwrap();
    assert_eq!((small.width(), small.height()), (67, 33));
    assert!(near(pixel(&small, 5, 16), [0, 160, 0, 255], 2));
    assert_eq!(pixel(&small, 60, 16)[3], 0);
    let mut mixed = 0;
    for x in 0..67 {
        let [red, green, blue, alpha] = pixel(&small, x, 16);
        if alpha == 0 {
            continue;
        }
        // Whatever is visible is the green of the opaque half: a pixel mixed
        // with transparent ones is fainter, not darker.
        assert!(
            red <= 3 && blue <= 3,
            "x {x}: {:?}",
            [red, green, blue, alpha]
        );
        assert!(
            green.abs_diff(160) <= 6,
            "x {x}: {:?}",
            [red, green, blue, alpha]
        );
        mixed += usize::from(alpha < 255);
    }
    assert!(mixed >= 1, "the edge falls inside a pixel");
}

#[test]
fn a_jpeg_is_decoded_smaller() {
    let bytes = fixture("quad.jpg");
    let whole = Image::decode(&bytes).unwrap();
    assert_eq!((whole.width(), whole.height()), (16, 16));
    for (width, height) in [(8, 8), (4, 4), (2, 2), (6, 10)] {
        let small = Image::decode_scaled(&bytes, width, height).unwrap();
        assert_eq!((small.width(), small.height()), (width, height));
        // The four quadrants keep their colours (JPEG is not exact, and
        // the edges between them blur).
        for (qx, qy) in [(0u32, 0u32), (1, 0), (0, 1), (1, 1)] {
            let from = pixel(&whole, 4 + qx * 8, 4 + qy * 8);
            let x = if qx == 0 { 0 } else { width - 1 };
            let y = if qy == 0 { 0 } else { height - 1 };
            let got = pixel(&small, x, y);
            assert!(
                near(got, from, 40),
                "{width}x{height} quadrant {qx},{qy}: {got:?} for {from:?}"
            );
            assert_eq!(got[3], 255);
        }
    }
}

#[test]
fn a_scaled_image_draws_like_any_other() {
    let bytes = png("scaled-draw.png", 300, 300, |surface| {
        surface.clear(Color::rgb(0, 0, 200)).unwrap();
    });
    let small = Image::decode_scaled(&bytes, 30, 30).unwrap();
    let mut surface = Surface::new(60, 60, 1.0).unwrap();
    surface.clear(Color::WHITE).unwrap();
    surface
        .draw_image(&small, Rect::new(10.0, 10.0, 40.0, 40.0))
        .unwrap();
    let pixels = surface.read_pixels().unwrap();
    let at = |x: usize, y: usize| &pixels[(y * 60 + x) * 4..(y * 60 + x) * 4 + 3];
    assert_eq!(at(30, 30), [0, 0, 200]);
    assert_eq!(at(2, 2), [255, 255, 255]);
}
