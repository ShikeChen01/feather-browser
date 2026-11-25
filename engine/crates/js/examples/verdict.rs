//! Batch verdicts, for comparing this parser with a reference engine.
//!
//! ```text
//! cargo run -p feather-js --release --example verdict --target-dir target/js -- cases.bin > verdicts.txt
//! ```
//!
//! The input is a sequence of records: a header line `S <bytes>` (script) or
//! `M <bytes>` (module), then that many bytes of UTF-8 source, then a line
//! feed. The output has one line per record: `1` if the source parses, `0`
//! if it is rejected.

use std::io::Write;

fn main() {
    let Some(path) = std::env::args().nth(1) else {
        eprintln!("usage: verdict <cases file>");
        std::process::exit(2);
    };
    let data = match std::fs::read(&path) {
        Ok(data) => data,
        Err(error) => {
            eprintln!("cannot read {path}: {error}");
            std::process::exit(2);
        }
    };
    let mut out = std::io::BufWriter::new(std::io::stdout().lock());
    let mut pos = 0;
    while pos < data.len() {
        let Some(line_len) = data[pos..].iter().position(|&b| b == b'\n') else {
            break;
        };
        let header = String::from_utf8_lossy(&data[pos..pos + line_len]);
        let (kind, len) = header.split_once(' ').unwrap_or(("", ""));
        let Ok(len) = len.trim().parse::<usize>() else {
            eprintln!("bad record header at byte {pos}: {header}");
            std::process::exit(2);
        };
        let start = pos + line_len + 1;
        let Some(bytes) = data.get(start..start + len) else {
            eprintln!("truncated record at byte {pos}");
            std::process::exit(2);
        };
        let source = String::from_utf8_lossy(bytes);
        let ok = if kind == "M" {
            feather_js::parse_module(&source).is_ok()
        } else {
            feather_js::parse_script(&source).is_ok()
        };
        if writeln!(out, "{}", u8::from(ok)).is_err() {
            return;
        }
        pos = start + len + 1;
    }
}
