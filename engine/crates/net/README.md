# feather-net

Downloads web pages, stylesheets, fonts, and images over `http:` and `https:` using Windows WinHTTP. It sits at the very start of the engine pipeline ([`docs/ARCHITECTURE.md`](../../docs/ARCHITECTURE.md)), called by `crates/viewer` (and `crates/reftest`) to fetch raw response bytes and headers before encoding detection and parsing.

This diagram shows how `crates/net` passes blocking HTTP and HTTPS requests from safe Rust across its C interface into Windows WinHTTP.

```mermaid
flowchart LR
    classDef win fill:#fde8e8,stroke:#c53030,color:#1a202c

    caller["Page loader<br/>crates/viewer"] --> rust["Safe Rust Client<br/>src/lib.rs"]
    rust --> abi["4-function C ABI<br/>native/feather_net.h"]
    abi --> cpp["Blocking GET driver<br/>native/winhttp_fetch.cpp"]
    cpp --> os["WinHTTP stack<br/>TLS, HTTP/2, proxy, gzip"]

    class cpp,os win
```

Fetches `http:` and `https:` URLs for the Feather engine through WinHTTP. The engine has no network stack of its own: the proxy settings, the certificate store, TLS, HTTP/2, redirects and gzip/deflate are Windows'.

```rust
let client = feather_net::Client::new("Feather/0.1")?;
let response = client.get("https://example.com/")?;   // blocks until complete
response.status; response.url; response.headers; response.body;
response.media_type(); response.charset(); response.text_lossy();
```

- `Client` keeps a connection pool; make one and reuse it. It is `Send`.
- A 404 or 500 is a `Response`. `Error` is for no response at all: `InvalidUrl`, `Connect`, `Insecure` (certificate not accepted), `Transfer`, `TooLarge`, `System`.
- Bodies are capped at 64 MB unless `with_max_body` says otherwise.

The C++ is `native/winhttp_fetch.cpp` behind the C interface in `native/feather_net.h`; `src/lib.rs` is the safe wrapper.

## Tests

```
cargo test -p feather-net --target-dir target/net                 # 12 tests, local server only
cargo test -p feather-net --target-dir target/net -- --ignored    # 2 tests that need the internet
cargo run  -p feather-net --target-dir target/net --example fetch -- https://example.com/
```

The local tests cover headers, redirects, gzip, chunked bodies, error statuses, the size cap, bad addresses, a dead port, and one client shared by several threads. One of them downloads 16 MiB, plain and gzipped, and prints the speed (about 400 MiB/s plain in a release build on this PC).

## Not there yet

GET only. No request headers from the caller, no cookies, no cache, no streaming (the whole body is read before `get` returns), no cancellation, no `file:` or `data:` URLs, no decoding of the body's character encoding.
