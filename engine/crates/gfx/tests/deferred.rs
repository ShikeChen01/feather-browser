//! Deferred images, surfaces without pixels and nearest-neighbour sampling.

use std::cell::Cell;
use std::rc::Rc;

use feather_gfx::{Color, Image, Rect, Sampling, Surface};

/// A 2 by 1 picture: a red pixel and a blue one.
fn red_blue() -> feather_gfx::Result<Image> {
    Image::from_rgba(2, 1, &[255, 0, 0, 255, 0, 0, 255, 255])
}

fn pixel(rgba: &[u8], width: u32, x: u32, y: u32) -> [u8; 4] {
    let at = ((y * width + x) * 4) as usize;
    [rgba[at], rgba[at + 1], rgba[at + 2], rgba[at + 3]]
}

#[test]
fn deferred_image_decodes_only_when_drawn_on_a_surface_with_pixels() {
    let made = Rc::new(Cell::new(0u32));
    let counter = Rc::clone(&made);
    let image = Image::deferred(2, 1, move || {
        counter.set(counter.get() + 1);
        red_blue()
    })
    .unwrap();
    assert!(image.is_deferred());
    assert!(!image.has_pixels());
    assert_eq!((image.width(), image.height()), (2, 1));
    assert_eq!(image.pixel_bytes(), 0);

    // A probe surface only marks it as wanted.
    let mut probe = Surface::probe(100, 100, 1.0).unwrap();
    assert!(!probe.has_pixels());
    probe.push_clip(Rect::new(0.0, 0.0, 50.0, 50.0)).unwrap();
    probe
        .draw_image(&image, Rect::new(0.0, 0.0, 20.0, 10.0))
        .unwrap();
    probe
        .fill_rect(Rect::new(0.0, 0.0, 10.0, 10.0), Color::BLACK)
        .unwrap();
    probe.pop_clip().unwrap();
    assert!(probe.read_pixels().is_err());
    assert_eq!(made.get(), 0);
    assert!(image.take_drawn());
    assert!(!image.take_drawn());

    // Drawn for real: made once, then kept.
    let mut surface = Surface::new(20, 10, 1.0).unwrap();
    surface
        .draw_image(&image, Rect::new(0.0, 0.0, 20.0, 10.0))
        .unwrap();
    surface
        .draw_image(&image, Rect::new(0.0, 0.0, 20.0, 10.0))
        .unwrap();
    assert_eq!(made.get(), 1);
    assert!(image.has_pixels());
    assert_eq!(image.pixel_bytes(), 8);
    let rgba = surface.read_pixels().unwrap();
    assert_eq!(pixel(&rgba, 20, 1, 5), [255, 0, 0, 255]);
    assert_eq!(pixel(&rgba, 20, 18, 5), [0, 0, 255, 255]);

    // Released for every handle, made again when needed.
    let other = image.clone();
    assert_eq!(image.release_pixels(), 8);
    assert!(!other.has_pixels());
    assert_eq!(
        other.to_rgba().unwrap(),
        red_blue().unwrap().to_rgba().unwrap()
    );
    assert_eq!(made.get(), 2);

    // An image made with its pixels keeps them.
    let held = red_blue().unwrap();
    assert_eq!(held.release_pixels(), 0);
    assert!(held.has_pixels());
}

#[test]
fn a_deferred_image_that_cannot_be_made_draws_nothing() {
    let image = Image::deferred(4, 4, || Image::from_rgba(4, 4, &[0u8; 3])).unwrap();
    let mut surface = Surface::new(8, 8, 1.0).unwrap();
    surface.clear(Color::WHITE).unwrap();
    surface
        .draw_image(&image, Rect::new(0.0, 0.0, 8.0, 8.0))
        .unwrap();
    let rgba = surface.read_pixels().unwrap();
    assert_eq!(pixel(&rgba, 8, 4, 4), [255, 255, 255, 255]);
    assert!(!image.has_pixels());
    assert!(Image::deferred(0, 4, red_blue).is_err());
}

#[test]
fn surface_releases_and_restores_its_pixels() {
    let mut surface = Surface::new(64, 32, 1.0).unwrap();
    surface.clear(Color::WHITE).unwrap();
    assert_eq!(surface.release_pixels(), 64 * 32 * 4);
    assert!(!surface.has_pixels());
    assert_eq!((surface.width(), surface.height()), (64, 32));
    assert_eq!(surface.release_pixels(), 0);
    // Drawing on it and showing it are harmless.
    surface
        .fill_rect(Rect::new(0.0, 0.0, 10.0, 10.0), Color::BLACK)
        .unwrap();
    surface.restore_pixels().unwrap();
    assert!(surface.has_pixels());
    surface
        .fill_rect(Rect::new(0.0, 0.0, 10.0, 10.0), Color::BLACK)
        .unwrap();
    let rgba = surface.read_pixels().unwrap();
    assert_eq!(rgba.len(), 64 * 32 * 4);
    assert_eq!(pixel(&rgba, 64, 5, 5), [0, 0, 0, 255]);
    // Not while a clip is pushed.
    surface.push_clip(Rect::new(0.0, 0.0, 8.0, 8.0)).unwrap();
    assert_eq!(surface.release_pixels(), 0);
    surface.pop_clip().unwrap();
}

#[test]
fn nearest_sampling_keeps_enlarged_pixels_sharp() {
    let image = red_blue().unwrap();
    let mut linear = Surface::new(40, 4, 1.0).unwrap();
    linear
        .draw_image(&image, Rect::new(0.0, 0.0, 40.0, 4.0))
        .unwrap();
    let mut nearest = Surface::new(40, 4, 1.0).unwrap();
    nearest
        .draw_image_with(&image, Rect::new(0.0, 0.0, 40.0, 4.0), Sampling::Nearest)
        .unwrap();
    let smooth = linear.read_pixels().unwrap();
    let sharp = nearest.read_pixels().unwrap();
    // Next to the middle, bilinear filtering blends; nearest does not.
    assert_eq!(pixel(&sharp, 40, 19, 2), [255, 0, 0, 255]);
    assert_eq!(pixel(&sharp, 40, 20, 2), [0, 0, 255, 255]);
    let blended = pixel(&smooth, 40, 19, 2);
    assert!(blended[0] < 255 && blended[2] > 0, "{blended:?}");
}
