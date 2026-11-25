//! How long a parse takes. Run it optimised:
//!
//!     cargo run --release -p feather-url --target-dir target/url --example speed

use std::hint::black_box;
use std::time::Instant;

use feather_url::Url;

fn time(what: &str, inputs: &[&str], base: Option<&Url>) {
    let rounds = 200_000 / inputs.len().max(1);
    let start = Instant::now();
    let mut bytes = 0;
    for _ in 0..rounds {
        for input in inputs {
            if let Ok(url) = Url::parse(black_box(input), base) {
                bytes += url.href().len();
            }
        }
    }
    let parses = rounds * inputs.len();
    let nanos = start.elapsed().as_nanos() as f64 / parses as f64;
    println!(
        "{what:<28} {nanos:7.0} ns per parse (average result {} bytes)",
        bytes / parses.max(1)
    );
}

fn main() {
    let base = Url::parse(
        "https://www.example.org/articles/2026/11/index.html?page=2",
        None,
    )
    .expect("the base parses");
    time(
        "absolute, ASCII host",
        &[
            "https://www.example.org/",
            "https://cdn.example.org/assets/app.4f3a9c.js",
            "http://example.com:8080/a/b/c/../d?x=1&y=2#top",
            "https://user:secret@example.org/path%20with/escapes?q=a+b",
            "https://192.168.0.1/admin",
            "https://[2001:db8::1]:8443/",
        ],
        None,
    );
    time(
        "relative against a base",
        &[
            "style.css",
            "../img/logo.png",
            "/favicon.ico",
            "?page=3",
            "#section-4",
            "//cdn.example.org/x.js",
        ],
        Some(&base),
    );
    time(
        "non-ASCII host (IDNA)",
        &[
            "https://b\u{FC}cher.example/",
            "https://\u{65E5}\u{672C}\u{8A9E}.jp/",
            "https://fa\u{DF}.de/",
        ],
        None,
    );
    time(
        "opaque paths",
        &[
            "mailto:someone@example.org",
            "data:text/plain;base64,SGVsbG8sIHdvcmxkIQ==",
            "javascript:void(0)",
        ],
        None,
    );
    time(
        "failures",
        &[
            "/no/base",
            "http://",
            "https://exa mple.org/",
            "http://[::1",
        ],
        None,
    );
}
