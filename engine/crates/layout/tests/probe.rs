//! A tool more than a test: lays out the page named by `FEATHER_PROBE`
//! (a path under the engine folder, or an address) and prints its boxes.
//! Does nothing without it.

mod common;

#[test]
fn probe() {
    let Ok(target) = std::env::var("FEATHER_PROBE") else {
        return;
    };
    for target in target.split(';').filter(|target| !target.is_empty()) {
        let address = if target.contains("://") {
            target.to_string()
        } else {
            common::file_address(&common::engine_root().join(target))
        };
        match common::load(&address) {
            Ok(laid) => {
                println!("{address}\n{}", laid.dump());
                println!("memory: {:?}", laid.rendered.layout.memory());
            }
            Err(error) => println!("{address}: {error}"),
        }
    }
}
