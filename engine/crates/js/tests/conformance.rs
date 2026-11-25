//! The conformance suite as a regression test: the targets must be met and
//! the set of failing files must be exactly the documented one.

#[path = "../harness/suite.rs"]
mod suite;

#[test]
fn test262_parser_tests() {
    let scores = match suite::run(&suite::default_suite_dir()) {
        Ok(scores) => scores,
        Err(message) => panic!("{message}; fetch the suite with `node conformance/fetch.mjs`"),
    };
    let mut problems = Vec::new();
    for score in &scores {
        println!(
            "{:<22} {:>4}/{:<4} {:6.2}%",
            score.folder,
            score.passed,
            score.total,
            score.percent()
        );
        if !score.meets_target() {
            problems.push(format!(
                "{} is below its target of {}%",
                score.folder, score.target
            ));
        }
        for (name, detail) in &score.failures {
            if suite::known_reason(score.folder, name).is_none() {
                problems.push(format!(
                    "{}/{name} fails unexpectedly {detail}",
                    score.folder
                ));
            }
        }
    }
    // An entry on a known-failure list that no longer fails should be removed.
    for (folder, name, _) in suite::NOW_VALID {
        let fails = scores
            .iter()
            .any(|s| s.folder == *folder && s.failures.iter().any(|(n, _)| n == name));
        if !fails {
            problems.push(format!(
                "{folder}/{name} is listed as accepted on purpose but is rejected"
            ));
        }
    }
    for (name, _) in suite::NOT_EQUIVALENT_IN_SUITE {
        let differs = scores.iter().any(|s| {
            s.folder == "pass == pass-explicit" && s.failures.iter().any(|(n, _)| n == name)
        });
        if !differs {
            problems.push(format!(
                "{name} is listed as not equivalent but its trees are equal"
            ));
        }
    }
    assert!(problems.is_empty(), "\n{}", problems.join("\n"));
}
