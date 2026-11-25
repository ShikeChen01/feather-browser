//! `cargo run -p feather-net --example fetch -- <url>...` prints what came back.

fn main() {
    let client = match feather_net::Client::new("Feather/0.1") {
        Ok(client) => client,
        Err(error) => return eprintln!("{error}"),
    };
    for url in std::env::args().skip(1) {
        let started = std::time::Instant::now();
        match client.get(&url) {
            Ok(response) => println!(
                "{} {} | {} bytes | {} | charset {} | {} ms | {}",
                response.status,
                response.url,
                response.body.len(),
                response.media_type().unwrap_or_default(),
                response.charset().unwrap_or_else(|| "-".into()),
                started.elapsed().as_millis(),
                response
                    .header("content-encoding")
                    .unwrap_or("no content-encoding header"),
            ),
            Err(error) => println!("FAILED {url}: {error}"),
        }
    }
}
