# feather-net

Downloads web pages, stylesheets, fonts, and images over `http:` and `https:` using Windows WinHTTP. It sits at the very start of the engine pipeline ([`docs/ARCHITECTURE.md`](../../docs/ARCHITECTURE.md)), called by `crates/viewer` (and `crates/reftest`) to fetch raw response bytes and headers before encoding detection and parsing.

This diagram shows how `crates/net` passes blocking HTTP and HTTPS requests from safe Rust across its C interface into Windows WinHTTP, streaming response body chunks directly into the caller's Rust `Vec<u8>`.

```mermaid
flowchart LR
    classDef win fill:#fde8e8,stroke:#c53030,color:#1a202c

    caller["Page loader<br/>crates/viewer"] --> rust["Safe Rust Client & Request<br/>src/lib.rs"]
    rust --> abi["4-function C ABI + body sink<br/>native/feather_net.h"]
    abi --> cpp["Blocking HTTP driver<br/>native/winhttp_fetch.cpp"]
    cpp --> os["WinHTTP stack<br/>TLS, HTTP/2, proxy, gzip"]

    class cpp,os win
```

Fetches `http:` and `https:` URLs for the Feather engine through WinHTTP. The engine has no network stack of its own: the proxy settings, the certificate store, TLS, HTTP/2, redirects (unless the caller follows them itself) and gzip/deflate are Windows'.

```rust
let client = feather_net::Client::new("Feather/0.1")?;

// Simple GET:
let response = client.get("https://example.com/")?;   // blocks until complete
response.status; response.url; response.headers; response.body;
response.media_type(); response.charset(); response.text_lossy();

// Custom method, headers, and body:
let posted = client.send(
    &feather_net::Request::post("https://example.com/api")
        .header("Content-Type", "application/json")
        .header("Accept", "application/json")
        .body(br#"{"ok":true}"#),
)?;
```

- `Client` keeps a connection pool; make one and reuse it. It is `Send + Sync`.
- Redirects: `send` and `get` let WinHTTP follow them, which re-sends every caller header (a `Cookie` or `Authorization` included) to whatever host the redirect names; a test confirms it. A browser follows redirects itself, so `client.send_with_redirects(&request, Redirects::Manual)` turns WinHTTP's following off (`WINHTTP_DISABLE_REDIRECTS` and `WINHTTP_OPTION_REDIRECT_POLICY_NEVER`) and returns each 301/302/303/307/308 as the response, body and all, with `Response::is_redirect()` and `Response::location()` (resolve it against `response.url`, which is then the URL asked for). `feather-fetch` always sends this way.
- `Request` supports `GET`, `HEAD`, `POST`, `PUT`, `DELETE`, `PATCH`, `OPTIONS`, or any validated RFC 9110 HTTP method token, plus custom request headers and an optional request body. Supplying an `Accept` header replaces the default `Accept` header instead of duplicating it.
- Response body chunks stream straight from `WinHttpReadData` into the final Rust `Vec<u8>` via a C callback with fallible `try_reserve_exact`, keeping peak memory at ~1x the response size.
- A 404 or 500 is a `Response`. `Error` is for no response at all: `InvalidUrl`, `InvalidRequest`, `Connect`, `Insecure` (certificate not accepted), `Transfer`, `TooLarge`, `System`.
- Bodies are capped at 64 MB unless `with_max_body` (or `set_max_body`) says otherwise.
- `Response::status_text` is the reason phrase of the status line (`Not Found`; empty when the server sent none).
- **WebSockets** (`src/websocket.rs`, `native/winhttp_websocket.cpp`, RFC 6455 over WinHTTP's WebSocket API): `WebSocket::connect(url, protocols, origin, user_agent)` does the opening handshake (`ws:` / `wss:`, `Origin`, `Sec-WebSocket-Protocol`; `protocol()` is what the server chose); `send_text` / `send_binary` send whole messages; `receive()` blocks for the next whole message (`Text`, `Binary`, or the server's `Close { code, reason }`), joining fragments up to 16 MiB; `close(code, reason)` starts the closing handshake; `abort()` drops the connection from any thread and ends a blocked `receive`. One thread may receive while another sends.

The C++ is `native/winhttp_fetch.cpp` and `native/winhttp_websocket.cpp` behind the C interface in `native/feather_net.h`; `src/lib.rs` is the safe wrapper.

## Tests

```
cargo test -p feather-net --target-dir target/net -j 2 -- --test-threads=4   # 22 local server + 5 WebSocket + 4 unit tests
cargo test -p feather-net --target-dir target/net -- --ignored    # 2 tests that need the internet
cargo run  -p feather-net --target-dir target/net --example fetch -- https://example.com/
```

`tests/websocket.rs` runs a small RFC 6455 echo server in the test (its own SHA-1 for the handshake): protocol negotiation, text and a 70 KB binary message, the client's and the server's closing handshakes, `abort` ending a blocked receive, bad URLs and refused connections.

The local tests cover GET/HEAD/POST/PUT/DELETE/PATCH/OPTIONS and custom methods, request bodies (including binary and >1 MiB multi-chunk uploads), custom headers (including `Accept` replacement and CR/LF/NUL rejection), redirects followed and returned (`Redirects::Manual`, each 3xx status, POST not re-sent), the caller-header leak of followed redirects to another site, gzip, chunked bodies, error and 204 statuses, exact size caps, bad addresses, a dead port, and one client shared by several threads. One of them downloads 16 MiB, plain and gzipped, and prints the speed (about 400 MiB/s plain in a release build on this PC).

## Not there yet

No cookies, no cache, no incremental body streaming returned to the caller (the whole body is read into `Response::body` before `get`/`send` returns), no cancellation, no `file:` or `data:` URLs, no decoding of the body's character encoding.
