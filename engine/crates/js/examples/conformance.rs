//! Conformance harness over `engine/conformance/test262-parser-tests`.
//!
//! ```text
//! cargo run -p feather-js --release --example conformance --target-dir target/js [-- <suite dir>]
//! ```
//!
//! Prints passed/total for each folder and every failing file with the
//! reason, when the failure is a known and intended one. Exits with status 1
//! if a target is missed or a failure is not on the known list.

#[path = "../harness/suite.rs"]
mod suite;

fn main() {
    let dir = std::env::args()
        .nth(1)
        .map(std::path::PathBuf::from)
        .unwrap_or_else(suite::default_suite_dir);
    let scores = match suite::run(&dir) {
        Ok(scores) => scores,
        Err(message) => {
            eprintln!("{message}");
            eprintln!(
                "fetch the suite with `node conformance/fetch.mjs`, or pass its directory as an argument"
            );
            std::process::exit(2);
        }
    };

    let mut ok = true;
    for score in &scores {
        print!(
            "{:<22} {:>4}/{:<4} {:6.2}%",
            score.folder,
            score.passed,
            score.total,
            score.percent()
        );
        if score.target > 0.0 {
            print!("   target {}%", score.target);
            if !score.meets_target() {
                ok = false;
                print!("   BELOW TARGET");
            }
        }
        println!();
    }

    for score in &scores {
        if score.failures.is_empty() {
            continue;
        }
        let unexpected = score
            .failures
            .iter()
            .filter(|(name, _)| suite::known_reason(score.folder, name).is_none())
            .count();
        println!(
            "\n{}: {} failing, {} of them expected, {} unexpected",
            score.folder,
            score.failures.len(),
            score.failures.len() - unexpected,
            unexpected
        );
        for (name, detail) in &score.failures {
            match suite::known_reason(score.folder, name) {
                Some(reason) => println!("    {name}  expected: {reason}"),
                None => {
                    ok = false;
                    println!("    {name}  UNEXPECTED {detail}");
                }
            }
        }
    }

    if !ok {
        std::process::exit(1);
    }
}
