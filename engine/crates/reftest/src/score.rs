//! The `run` and `show` commands: scoring the engine on the reference
//! tests of a suite (CSS2 unless `--suite` names another), and looking at
//! one test.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use feather_reftest::{
    Engine, Fuzzy, Manifest, NotRun, Outcome, Renderer, Run, Server, Session, Suite, Test,
    TestResult, address, compare, conformance_dir, scan, take_suite,
};

/// Where results are written: `engine/target/reftest`.
fn results_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/reftest")
}

struct Served {
    manifest: Manifest,
    server: Server,
    /// The scanned folder on the server, ending in a slash.
    prefix: String,
}

fn serve(suite: &Suite) -> Served {
    let checkout = conformance_dir(suite.checkout);
    let manifest = scan(&suite.root());
    if manifest.tests.is_empty() {
        eprintln!(
            "no reference tests in {}: fetch them with `node conformance/fetch.mjs {}`",
            suite.folder, suite.checkout
        );
        std::process::exit(1);
    }
    let server = match Server::start(&checkout) {
        Ok(server) => server,
        Err(error) => {
            eprintln!("cannot serve {}: {error}", checkout.display());
            std::process::exit(1);
        }
    };
    let prefix = format!("{}{}", server.origin(), suite.server_prefix());
    Served {
        manifest,
        server,
        prefix,
    }
}

fn usage() -> ! {
    eprintln!(
        "usage: feather-reftest run [path filter] [--suite NAME] [--threads N] [--compare status-file] [--name NAME] [--list]\n\
         \x20      feather-reftest show <test path> [--suite NAME] [folder for the pictures]"
    );
    std::process::exit(2);
}

/// The suite named by `--suite` and the other arguments; a wrong name ends
/// the program.
pub fn suite_and_arguments(arguments: &[String]) -> (Suite, Vec<String>) {
    take_suite(arguments).unwrap_or_else(|message| {
        eprintln!("{message}");
        std::process::exit(2);
    })
}

/// `run [path filter] [--suite NAME] [--threads N] [--compare FILE] [--name NAME] [--list]`
pub fn run_command(arguments: &[String]) {
    let (chosen, arguments) = suite_and_arguments(arguments);
    let mut filter: Option<&str> = None;
    let mut threads = std::thread::available_parallelism().map_or(4, |count| count.get().min(16));
    let mut earlier: Option<&str> = None;
    let mut name: Option<&str> = None;
    let mut list = false;
    let mut rest = arguments.iter();
    while let Some(argument) = rest.next() {
        match argument.as_str() {
            "--threads" => match rest.next().and_then(|count| count.parse().ok()) {
                Some(count @ 1..=64) => threads = count,
                _ => usage(),
            },
            "--compare" => earlier = Some(rest.next().unwrap_or_else(|| usage())),
            "--name" => name = Some(rest.next().unwrap_or_else(|| usage())),
            "--list" => list = true,
            option if option.starts_with("--") => usage(),
            _ if filter.is_none() => filter = Some(argument),
            _ => usage(),
        }
    }
    // A filtered run is a different list of tests: it gets its own file
    // unless the caller named one.
    let name = match (name, filter) {
        (Some(name), _) => name.to_string(),
        (None, Some(_)) if chosen.name == "css2" => "filtered".to_string(),
        (None, Some(_)) => format!("{}-filtered", chosen.name),
        (None, None) => chosen.name.to_string(),
    };
    if !name
        .chars()
        .all(|character| character.is_ascii_alphanumeric() || "-_".contains(character))
    {
        usage();
    }
    let earlier = earlier.map(|path| match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) => {
            eprintln!("cannot read {path}: {error}");
            std::process::exit(1);
        }
    });

    let suite = serve(&chosen);
    let found: Vec<&Test> = suite
        .manifest
        .tests
        .iter()
        .filter(|test| filter.is_none_or(|filter| test.path.contains(filter)))
        .collect();
    let not_run: Vec<(String, NotRun)> = found
        .iter()
        .filter_map(|test| NotRun::of(test).map(|why| (test.path.clone(), why)))
        .collect();
    let tests: Vec<&Test> = found
        .into_iter()
        .filter(|test| NotRun::of(test).is_none())
        .collect();
    if tests.is_empty() {
        eprintln!(
            "no scorable test has {:?} in its path",
            filter.unwrap_or("")
        );
        std::process::exit(1);
    }

    // The engine's panics are counted by the run; their default report on
    // the terminal would bury the results.
    std::panic::set_hook(Box::new(|_| {}));

    let started = Instant::now();
    let next = AtomicUsize::new(0);
    let finished: Mutex<Vec<(usize, TestResult)>> = Mutex::new(Vec::with_capacity(tests.len()));
    let failed_to_start = Mutex::new(None);
    std::thread::scope(|scope| {
        for _ in 0..threads.min(tests.len()) {
            scope.spawn(|| {
                let mut engine = match Engine::new() {
                    Ok(engine) => engine,
                    Err(error) => {
                        *failed_to_start.lock().unwrap() = Some(error);
                        return;
                    }
                };
                let mut session = Session::new(
                    &suite.manifest,
                    suite.server.origin(),
                    &suite.prefix,
                    &mut engine,
                );
                loop {
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    let Some(test) = tests.get(index) else {
                        break;
                    };
                    let result = session.test(test);
                    finished.lock().unwrap().push((index, result));
                }
            });
        }
    });
    let _ = std::panic::take_hook();
    let mut finished = finished.into_inner().unwrap();
    if finished.len() != tests.len() {
        let reason = failed_to_start.into_inner().unwrap();
        eprintln!(
            "only {} of {} tests were run: {}",
            finished.len(),
            tests.len(),
            reason.unwrap_or_else(|| "a worker stopped".into())
        );
        std::process::exit(1);
    }
    finished.sort_by_key(|(index, _)| *index);
    let run = Run {
        results: finished.into_iter().map(|(_, result)| result).collect(),
        not_run,
    };

    let total = run.results.len();
    let passed = run.passed();
    let crashes = run.crashes();
    let errors = run
        .results
        .iter()
        .filter(|result| matches!(result.outcome, Outcome::Error(_)))
        .count();
    let label = if chosen.name == "css2" {
        "CSS2"
    } else {
        chosen.name
    };
    println!(
        "{label} reference tests{}: {passed}/{total} pass ({:.2}%); {:.1} s on {threads} threads",
        filter.map_or(String::new(), |filter| format!(
            " with {filter:?} in the path"
        )),
        100.0 * passed as f64 / total as f64,
        started.elapsed().as_secs_f64()
    );
    println!(
        "  not counted as passing: {} whose picture is one flat colour like its reference (nothing was drawn)",
        run.flat_matches()
    );
    println!("  could not be drawn: {errors}; crashes: {}", crashes.len());
    println!(
        "  not run: {} need JavaScript (a script or reftest-wait), {} flagged as unsuitable (svg, interact, paged and the like)",
        run.not_run(NotRun::NeedsScript),
        run.not_run(NotRun::Unsuitable)
    );
    println!("\n{:<28} {:>6} {:>6}", "folder", "pass", "tests");
    for (group, (passed, total)) in run.by_group() {
        println!("{group:<28} {passed:>6} {total:>6}");
    }
    for result in crashes.iter().take(20) {
        if let Outcome::Error(reason) = &result.outcome {
            println!("crash  {reason}");
        }
    }
    if list {
        println!();
        for result in &run.results {
            match &result.outcome {
                Outcome::Pass if result.flat => println!("FLAT   {}", result.path),
                Outcome::Pass => println!("PASS   {}", result.path),
                Outcome::Fail {
                    reference,
                    mismatch,
                    difference,
                } => println!(
                    "FAIL   {}  {} {reference}: {}",
                    result.path,
                    if *mismatch { "same as" } else { "differs from" },
                    describe(difference)
                ),
                Outcome::Error(reason) => println!("ERROR  {}  {reason}", result.path),
            }
        }
    }

    let folder = results_dir();
    let file = folder.join(format!("{name}.status.txt"));
    match std::fs::create_dir_all(&folder).and_then(|()| std::fs::write(&file, run.status_text())) {
        Ok(()) => println!("\nstatus of every test written to {}", file.display()),
        Err(error) => println!("\nstatus NOT written to {}: {error}", file.display()),
    }
    if let Some(earlier) = earlier {
        let regressions = run.regressions(&earlier);
        let gained = {
            let before: std::collections::HashSet<&str> = earlier
                .lines()
                .filter_map(|line| line.strip_prefix("PASS "))
                .collect();
            run.results
                .iter()
                .filter(|result| result.counts() && !before.contains(result.path.as_str()))
                .count()
        };
        println!(
            "against the earlier run: {gained} newly passing, {} no longer passing",
            regressions.len()
        );
        for result in regressions.iter().take(40) {
            println!("  no longer passing: {}", result.path);
        }
        if !regressions.is_empty() {
            std::process::exit(3);
        }
    }
}

fn describe(difference: &feather_reftest::Difference) -> String {
    if difference.size_differs {
        "the pictures have different sizes".into()
    } else {
        format!(
            "{} pixels differ, by up to {}",
            difference.pixels, difference.largest
        )
    }
}

/// `show <test path> [folder]`: draws one test and its references, saves
/// the pictures and prints how they compare and what layout made of them.
pub fn show_command(arguments: &[String]) {
    let (chosen, arguments) = suite_and_arguments(arguments);
    let Some(wanted) = arguments.first() else {
        usage();
    };
    let folder = arguments
        .get(1)
        .map_or_else(|| results_dir().join("show"), PathBuf::from);
    let suite = serve(&chosen);
    let Some(test) = suite
        .manifest
        .tests
        .iter()
        .find(|test| test.path == *wanted)
        .or_else(|| {
            suite
                .manifest
                .tests
                .iter()
                .find(|test| test.path.contains(wanted.as_str()))
        })
    else {
        eprintln!("no reference test has {wanted:?} in its path");
        std::process::exit(1);
    };
    if let Err(error) = std::fs::create_dir_all(&folder) {
        eprintln!("cannot make {}: {error}", folder.display());
        std::process::exit(1);
    }
    let mut engine = match Engine::new() {
        Ok(engine) => engine,
        Err(error) => {
            eprintln!("{error}");
            std::process::exit(1);
        }
    };
    println!(
        "{}  flags: {}{}",
        test.path,
        test.flags.join(" "),
        if test.is_static() {
            ""
        } else {
            "  (not scorable: needs a script or a person)"
        }
    );

    let mut draw = |role: &str, path: &str| -> Option<feather_reftest::Picture> {
        let url = address(suite.server.origin(), &suite.prefix, path);
        let stem: String = path
            .rsplit('/')
            .next()
            .unwrap_or("page")
            .chars()
            .map(|character| {
                if character.is_ascii_alphanumeric() || "-_.".contains(character) {
                    character
                } else {
                    '_'
                }
            })
            .collect();
        println!("\n{role}: {url}");
        if url == "about:blank" {
            return engine.render(&url).ok();
        }
        match engine.draw(&url) {
            Ok(drawn) => {
                let picture = folder.join(format!("{role}-{stem}.png"));
                match drawn.surface.save_png(&picture) {
                    Ok(()) => println!("  picture: {}", picture.display()),
                    Err(error) => println!("  picture not saved: {error}"),
                }
                let boxes = folder.join(format!("{role}-{stem}.boxes.txt"));
                match std::fs::write(&boxes, drawn.layout.dump()) {
                    Ok(()) => println!("  boxes:   {}", boxes.display()),
                    Err(error) => println!("  boxes not saved: {error}"),
                }
                let (width, height) = feather_reftest::VIEWPORT;
                drawn
                    .surface
                    .read_pixels()
                    .ok()
                    .map(|rgba| feather_reftest::Picture {
                        width,
                        height,
                        rgba,
                    })
            }
            Err(reason) => {
                println!("  NOT DRAWN: {reason}");
                None
            }
        }
    };

    let Some(picture) = draw("test", &test.path) else {
        std::process::exit(1);
    };
    let fuzzy = test.fuzzy.as_deref().and_then(Fuzzy::parse);
    if let Some(fuzzy) = &test.fuzzy {
        println!("  allowed difference: {fuzzy}");
    }
    let references = test
        .matches
        .iter()
        .map(|reference| (reference, false))
        .chain(test.mismatches.iter().map(|reference| (reference, true)));
    for (number, (reference, mismatch)) in references.enumerate() {
        let role = format!("reference{}", number + 1);
        let Some(drawn) = draw(&role, reference) else {
            continue;
        };
        let difference = compare(&picture, &drawn);
        let same = match fuzzy {
            Some(fuzzy) => fuzzy.allows(&difference),
            None => difference.is_identical(),
        };
        println!(
            "  must {}: {} -> {}",
            if mismatch { "differ" } else { "match" },
            if difference.is_identical() {
                "identical".to_string()
            } else {
                describe(&difference)
            },
            if same != mismatch {
                "holds"
            } else {
                "does NOT hold"
            }
        );
    }
}
