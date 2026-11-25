//! What a picture costs to decode whole and at a reduced size.
//!
//!   cargo run --release -p feather-viewer --example picture --target-dir target/viewer -- <file or address> [800x600]
//!
//! Prints the picture's own size (read from its header), then the time and
//! the memory of decoding it whole and of decoding it to fit the given box.

use std::time::Instant;

use feather_gfx::Image;
use feather_viewer::{address_of_file, fetch, process_memory};

fn private_bytes() -> usize {
    process_memory().map_or(0, |memory| memory.private_bytes)
}

fn main() {
    let mut arguments = std::env::args().skip(1);
    let Some(named) = arguments.next() else {
        eprintln!("usage: picture <file or address> [800x600]");
        std::process::exit(2);
    };
    let (box_width, box_height) = arguments
        .next()
        .and_then(|size| {
            let (width, height) = size.split_once('x')?;
            Some((width.parse::<u32>().ok()?, height.parse::<u32>().ok()?))
        })
        .unwrap_or((800, 600));

    let address = address_of_file(std::path::Path::new(&named)).unwrap_or(named);
    let client = feather_net::Client::new("FeatherViewer/0.1").expect("a network client");
    let url = feather_url::Url::parse(&address, None).expect("an address");
    let file = fetch(&client, &url).unwrap_or_else(|reason| {
        eprintln!("{address}: {reason}");
        std::process::exit(1);
    });
    let bytes = file.body;

    let started = Instant::now();
    let (width, height) = Image::probe(&bytes).unwrap_or_else(|error| {
        eprintln!("{address}: {error}");
        std::process::exit(1);
    });
    println!(
        "{address}\n  {} KB as a file, {width}x{height} (read from the header in {:.2} ms)",
        bytes.len() / 1024,
        started.elapsed().as_secs_f64() * 1000.0
    );

    // To fit the box, keeping the picture's shape.
    let shrink = (box_width as f64 / width as f64)
        .min(box_height as f64 / height as f64)
        .min(1.0);
    let fitted = (
        ((width as f64 * shrink).round() as u32).max(1),
        ((height as f64 * shrink).round() as u32).max(1),
    );

    let mb = |bytes: usize| bytes as f64 / (1024.0 * 1024.0);
    let before = private_bytes();
    let started = Instant::now();
    let scaled = Image::decode_scaled(&bytes, fitted.0, fitted.1).expect("the picture decodes");
    let scaled_time = started.elapsed();
    let with_scaled = private_bytes();
    println!(
        "  decoded to fit {box_width}x{box_height}: {}x{} in {:.1} ms, {:.1} MB held",
        scaled.width(),
        scaled.height(),
        scaled_time.as_secs_f64() * 1000.0,
        mb(with_scaled.saturating_sub(before))
    );
    drop(scaled);

    let before = private_bytes();
    let started = Instant::now();
    let whole = Image::decode(&bytes).expect("the picture decodes");
    let whole_time = started.elapsed();
    let with_whole = private_bytes();
    println!(
        "  decoded whole: {}x{} in {:.1} ms, {:.1} MB held",
        whole.width(),
        whole.height(),
        whole_time.as_secs_f64() * 1000.0,
        mb(with_whole.saturating_sub(before))
    );
}
