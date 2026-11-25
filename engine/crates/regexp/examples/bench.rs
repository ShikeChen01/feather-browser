//! Microbenchmark on a few ordinary JavaScript regular expressions.
//!
//! Run from `engine/`:
//!   cargo run --release -p feather-regexp --target-dir target/regexp -j 4 --example bench

use std::hint::black_box;
use std::time::Instant;

use feather_regexp::{Flags, compile_str};

fn main() {
    let text = concat!(
        "From: alice.smith@example.org\n",
        "To: bob_jones42@sub.domain.co.uk\n",
        "Date: 2026-11-25 14:30:00\n",
        "Subject: Feather browser engine status (HTTP/2 + UTF-16)\n\n",
        "Visit https://feather.example/docs/regexp?mode=v&unicode=17.0 for details.\n",
        "Also check Greek \u{03B1}\u{03B2}\u{03B3}\u{03B4} and emoji \u{1F468}\u{200D}\u{1F469}\u{200D}\u{1F467}!\n"
    )
    .repeat(10); // ~3,100 UTF-16 code units
    let input: Vec<u16> = text.encode_utf16().collect();

    let benches: &[(&str, &str, &str, usize)] = &[
        ("literal scan (all)", "https://feather\\.example", "g", 300),
        ("word scan (all)", "\\w+", "g", 200),
        ("email match (all)", "[a-zA-Z0-9._%+-]+@[a-zA-Z0-9.-]+\\.[a-zA-Z]{2,}", "g", 200),
        ("multiline header (all)", "^(From|To|Date|Subject): (.+)$", "gm", 300),
        ("unicode \\p{Letter}+ (all)", "\\p{Letter}+", "gu", 200),
        ("lookbehind (?<=https://)\\w+", "(?<=https://)\\w+", "g", 300),
        ("v-mode \\p{RGI_Emoji} (all)", "\\p{RGI_Emoji}", "gv", 200),
    ];

    println!("Input length: {} UTF-16 code units", input.len());
    println!(
        "{:<30} {:>10} {:>12} {:>12}",
        "Benchmark", "Matches", "us / scan", "MB / s"
    );
    println!("{}", "-".repeat(68));

    for &(name, pat, flg, iters) in benches {
        let flags = Flags::parse(flg).unwrap();
        let re = compile_str(pat, flags).unwrap();
        let is_global = flags.global;

        // Warmup
        let mut last_count = 0usize;
        for _ in 0..5 {
            last_count = run_once(&re, &input, is_global);
        }

        let start = Instant::now();
        let mut total_matches = 0usize;
        for _ in 0..iters {
            total_matches += run_once(&re, black_box(&input), is_global);
        }
        let elapsed = start.elapsed();
        black_box(total_matches);

        let us_per_scan = elapsed.as_secs_f64() * 1e6 / (iters as f64);
        let bytes_per_scan = (input.len() * 2) as f64;
        let mb_per_sec = bytes_per_scan / (us_per_scan * 1e-6) / (1024.0 * 1024.0);
        println!(
            "{:<30} {:>10} {:>12.1} {:>12.1}",
            name, last_count, us_per_scan, mb_per_sec
        );
    }
}

fn run_once(re: &feather_regexp::Regex, input: &[u16], global: bool) -> usize {
    let mut budget = 10_000_000u64;
    if !global {
        return usize::from(re.exec_from(input, 0, &mut budget).unwrap().is_some());
    }
    let mut count = 0;
    let mut idx = 0;
    while idx <= input.len() {
        let Some(caps) = re.exec_from(input, idx, &mut budget).unwrap() else {
            break;
        };
        count += 1;
        let (s, e) = caps.full_match();
        idx = if e > s { e } else { e + 1 };
    }
    count
}
