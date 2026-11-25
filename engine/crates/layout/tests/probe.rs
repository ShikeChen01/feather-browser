//! A tool more than a test: lays out pages and prints their boxes.
//! `FEATHER_PROBE` names paths under the engine folder or addresses,
//! `FEATHER_PROBE_HTTP` paths on the conformance suite's server (such as
//! `/css/CSS2/floats/float-001.xht`); several are separated by `;`.
//! Does nothing without them.

mod common;

fn show(address: &str) {
    match common::load(address) {
        Ok(laid) => {
            println!("{address}\n{}", laid.dump());
            println!("memory: {:?}", laid.rendered.layout.memory());
            println!("timing: {:?}", laid.rendered.layout.timing());
            println!("render: {:?}", laid.rendered.timing);
            let document = &laid.page.document;
            println!(
                "nodes: {}, elements: {}",
                document.node_count(),
                feather_viewer::elements(document).count()
            );
        }
        Err(error) => println!("{address}: {error}"),
    }
}

#[test]
fn probe() {
    if let Ok(targets) = std::env::var("FEATHER_PROBE") {
        for target in targets.split(';').filter(|target| !target.is_empty()) {
            if target.contains("://") {
                show(target);
            } else {
                show(&common::file_address(&common::engine_root().join(target)));
            }
        }
    }
    if let Ok(targets) = std::env::var("FEATHER_PROBE_HTTP") {
        let root = common::engine_root().join("conformance").join("wpt-css2");
        let server = feather_reftest::Server::start(&root).expect("the suite server");
        for target in targets.split(';').filter(|target| !target.is_empty()) {
            show(&format!(
                "{}/css/CSS2/{}",
                server.origin(),
                target.trim_start_matches('/')
            ));
        }
    }
}
