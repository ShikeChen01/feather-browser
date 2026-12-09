//! Runs test262, the official ECMAScript conformance suite.
//!
//! ```text
//! node conformance/fetch.mjs test262
//! cargo run -p feather-js --release --example test262 --target-dir target/js -- [options] [path ...]
//! ```
//!
//! A `path` selects the tests below it, relative to the suite's `test/`
//! folder: `language/expressions`, `built-ins/Array/prototype/map`.
//!
//! ```text
//! --grep <text>          only tests whose path contains <text> (repeatable: all must match)
//! --feature <name>       only tests tagged with the feature (repeatable: any)
//! --skip-feature <name>  skip tests tagged with the feature (repeatable)
//! --show <n|all|none>    failing tests listed per feature (default 5)
//! --compare <file>       a .status.txt of an earlier run: list what changed
//! --out <file>           result file (default target/js/test262/<engine>.json)
//! --suite <dir>          the test262 checkout (default engine/conformance/test262)
//! --threads <n>          worker threads (default: one per processor)
//! ```
//!
//! Prints passed/total overall, per top-level folder and per directory, and
//! the failures grouped by `features` tag. Writes `<engine>.json` (totals,
//! tables, every failure with its reason) and `<engine>.status.txt` (one
//! line per test) under `target/js/test262/`.
//!
//! Exit status: 0 when the run finished, 1 when an engine crashed or
//! `--compare` found a test that passed before and fails now, 2 when the
//! suite or an argument is unusable.

#[path = "../harness/test262/mod.rs"]
mod test262;

use std::path::{Path, PathBuf};
use test262::report::{self, Listing};
use test262::runner;
use test262::{Engine, Interp, Options, ParseOnly, Suite};

struct Args {
    suite: PathBuf,
    engine: String,
    out: Option<PathBuf>,
    compare: Option<PathBuf>,
    listing: Listing,
    options: Options,
}

fn usage(problem: &str) -> ! {
    eprintln!("{problem}");
    eprintln!(
        "usage: test262 [--engine <parse-only|interp|interp-stress|interp-istress>] [--grep <text>] [--feature <name>] [--skip-feature <name>] \
         [--show <n|all|none>] [--compare <status file>] [--out <file>] [--suite <dir>] \
         [--threads <n>] [path ...]"
    );
    std::process::exit(2);
}

fn parse_args() -> Args {
    let mut args = Args {
        suite: Suite::default_dir(),
        engine: "parse-only".to_string(),
        out: None,
        compare: None,
        listing: Listing::Some(5),
        options: Options::default(),
    };
    let mut words = std::env::args().skip(1);
    while let Some(word) = words.next() {
        let mut value = |name: &str| {
            words
                .next()
                .unwrap_or_else(|| usage(&format!("{name} needs a value")))
        };
        match word.as_str() {
            "--grep" => args.options.grep.push(value("--grep")),
            "--feature" => args.options.features.push(value("--feature")),
            "--skip-feature" => args.options.skip_features.push(value("--skip-feature")),
            "--suite" => args.suite = PathBuf::from(value("--suite")),
            "--engine" => args.engine = value("--engine"),
            "--out" => args.out = Some(PathBuf::from(value("--out"))),
            "--compare" => args.compare = Some(PathBuf::from(value("--compare"))),
            "--threads" => match value("--threads").parse() {
                Ok(n) => args.options.threads = n,
                Err(_) => usage("--threads needs a number"),
            },
            "--show" => {
                let text = value("--show");
                args.listing = match text.as_str() {
                    "all" => Listing::All,
                    "none" => Listing::None,
                    n => match n.parse() {
                        Ok(n) => Listing::Some(n),
                        Err(_) => usage("--show needs a number, 'all' or 'none'"),
                    },
                };
            }
            "--help" | "-h" => usage("Runs test262 on the Feather JavaScript engine."),
            option if option.starts_with("--") => usage(&format!("unknown option {option}")),
            path => {
                // Accept `test/language/...` and Windows separators as well.
                let path = path.replace('\\', "/");
                let path = path.strip_prefix("test/").unwrap_or(&path);
                args.options.paths.push(path.to_string());
            }
        }
    }
    args
}

fn write_file(path: &Path, content: &str) {
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    match std::fs::write(path, content) {
        Ok(()) => println!("wrote {}", path.display()),
        Err(error) => eprintln!("cannot write {}: {error}", path.display()),
    }
}

fn main() {
    let args = parse_args();
    let suite = match Suite::open(&args.suite) {
        Ok(suite) => suite,
        Err(message) => {
            eprintln!("{message}");
            eprintln!(
                "fetch the suite with `node conformance/fetch.mjs test262`, or pass --suite <dir>"
            );
            std::process::exit(2);
        }
    };
    let engine: &dyn Engine = match args.engine.as_str() {
        "parse-only" => &ParseOnly,
        "interp" => &Interp { stress: false, incremental: false },
        "interp-stress" => &Interp { stress: true, incremental: false },
        "interp-istress" => &Interp { stress: true, incremental: true },
        other => usage(&format!(
            "unknown engine {other}: parse-only, interp, interp-stress or interp-istress"
        )),
    };

    let run = match runner::run(&suite, engine, &args.options) {
        Ok(run) => run,
        Err(message) => {
            eprintln!("{message}");
            std::process::exit(2);
        }
    };
    let summary = report::summarize(&run);
    print!("{}", report::render(&run, &summary, args.listing));
    println!();

    let mut failed = summary.crashes > 0;
    if let Some(path) = &args.compare {
        match std::fs::read_to_string(path) {
            Ok(earlier) => {
                let (regressions, progressions) = report::compare(&earlier, &run);
                println!(
                    "compared with {}: {} newly failing, {} newly passing",
                    path.display(),
                    regressions.len(),
                    progressions.len()
                );
                for name in &regressions {
                    println!("  now fails  {name}");
                }
                for name in &progressions {
                    println!("  now passes {name}");
                }
                failed |= !regressions.is_empty();
            }
            Err(error) => {
                eprintln!("cannot read {}: {error}", path.display());
                std::process::exit(2);
            }
        }
    }

    let out = args.out.unwrap_or_else(|| {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/js/test262")
            .join(format!("{}.json", run.engine))
    });
    write_file(&out, &report::to_json(&run, &summary));
    write_file(
        &out.with_extension("status.txt"),
        &report::status_file(&run),
    );
    if failed {
        std::process::exit(1);
    }
}
