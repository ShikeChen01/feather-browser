//! Prints the pass rate of every web-platform-tests URL data file, and what
//! failed.
//!
//!     cargo run -p feather-url --target-dir target/url --example conformance
//!
//! More files can be added on the command line: `--urls FILE` for one in the
//! format of urltestdata.json and `--setters FILE` for one in the format of
//! setters_tests.json (see `tools/node_reference.mjs`).

#[path = "../tests/suites/mod.rs"]
mod suites;

fn main() {
    println!(
        "feather-url conformance (Unicode {} tables, size_of::<Url>() = {})",
        feather_url::UNICODE_VERSION,
        std::mem::size_of::<feather_url::Url>()
    );
    let mut reports = suites::all();
    let arguments: Vec<String> = std::env::args().skip(1).collect();
    for pair in arguments.chunks(2) {
        match pair {
            [flag, file] if flag == "--urls" => reports.push(suites::url_file_at(file.as_ref())),
            [flag, file] if flag == "--setters" => {
                reports.push(suites::setters_file_at(file.as_ref()));
            }
            _ => {
                eprintln!("usage: conformance [--urls FILE] [--setters FILE]...");
                std::process::exit(2);
            }
        }
    }
    for report in &reports {
        println!("{}", report.summary());
    }
    for report in &reports {
        if report.failures.is_empty() {
            continue;
        }
        println!("\n{}: {} failing", report.name, report.failures.len());
        for failure in &report.failures {
            println!("  {failure}");
        }
    }
}
