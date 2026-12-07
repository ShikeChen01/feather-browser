# feather-net

Downloads web pages, stylesheets, fonts, media, event streams, and images over `http:` and `https:` using Windows WinHTTP. It sits at the very start of the engine pipeline ([`docs/ARCHITECTURE.md`](../../docs/ARCHITECTURE.md)), called by `crates/fetch`, `crates/viewer`, and `crates/reftest` to fetch raw response bytes, incremental streams, and headers before encoding detection and parsing.

This diagram shows how `crates/net` passes blocking and streaming HTTP/HTTPS requests (with thread-safe cancellation) from safe Rust across its C interface into Windows WinHTTP.

```mermaid
flowchart LR
    classDef win fill:#fde8e8,stroke:#c53030,color:#1a202c

    caller["Page loader / Fetcher<br/>crates/fetch & crates/viewer"] --> rust["Safe Rust Client, CancelToken<br/>& StreamingResponse (src/lib.rs)"]
    rust --> abi["C ABI: session, cancel,<br/>send & stream (native/feather_net.h)"]
    abi --> cpp["WinHTTP HTTP/stream driver<br/>native/winhttp_fetch.cpp"]
    cpp --> os["WinHTTP stack<br/>TLS, HTTP/2, proxy, gzip"]

    class cpp,os win
```

Fetches `http:` and `https:` URLs for the Feather engine through WinHTTP. The engine has no network stack of its own: the proxy settings, the certificate store, TLS, HTTP/2 (`WINHTTP_PROTOCOL_FLAG_HTTP2` enabled explicitly on the session), redirects (unless the caller follows them itself), and gzip/deflate decompression are Windows'.

```rust
use std::io::Read;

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

// Thread-safe cancellation:
let cancel = feather_net::CancelToken::new();
let resp = client.send_cancellable(
    &feather_net::Request::get("https://example.com/slow"),
    feather_net::Redirects::Manual,
    &cancel,
)?;

// Incremental streaming response (returns as soon as headers arrive):
let mut stream = client.send_stream(
    &feather_net::Request::get("https://example.com/events"),
    feather_net::Redirects::Manual,
    Some(&cancel),
)?;
stream.status(); stream.url(); stream.media_type(); stream.content_length();
let mut buf = [0u8; 4096];
let n = stream.read_chunk(&mut buf)?; // or use `std::io::Read` / `stream.read_all()`
```

- `Client` keeps a connection pool (`Arc`-backed WinHTTP session); make one and reuse it. It is `Send + Sync`, and any [`StreamingResponse`] safely outlives the `Client` that created it.
- **HTTP/2:** `feather_net_session_new` explicitly enables `WINHTTP_PROTOCOL_FLAG_HTTP2` via `WinHttpSetOption(WINHTTP_OPTION_ENABLE_HTTP_PROTOCOL, ...)` (guarded with `#ifdef` and ignoring failure gracefully on OS builds without it).
- **Redirects:** `send` and `get` let WinHTTP follow them, which re-sends every caller header (a `Cookie` or `Authorization` included) to whatever host the redirect names; a test confirms it. A browser follows redirects itself, so `send_with_redirects`, `send_cancellable`, and `send_stream` with `Redirects::Manual` turn WinHTTP's following off (`WINHTTP_DISABLE_REDIRECTS` and `WINHTTP_OPTION_REDIRECT_POLICY_NEVER`) and return each 301/302/303/307/308 as the response, with `is_redirect()` and `location()` (resolve against `url`, which is then the URL asked for). `feather-fetch` always sends this way.
- **Cancellation (`CancelToken`):** `CancelToken` is `Clone + Send + Sync` and wraps a reference-counted, mutex-synchronized C++ `FeatherNetCancel`. One token may be shared across one or many concurrent `send_cancellable` and `send_stream` operations; calling `cancel()` from any thread is idempotent and closes each active WinHTTP request/connection handle at most once, immediately unblocking `WinHttpSendRequest`, `WinHttpWriteData`, `WinHttpReceiveResponse`, `WinHttpQueryDataAvailable`, and `WinHttpReadData` with `Error::Canceled`.
- **Incremental streaming (`StreamingResponse`):** `Client::send_stream` opens the request and returns `StreamingResponse` (`Send`) as soon as response status and headers arrive, without waiting for the body. `read_chunk(&mut [u8])` queries available data via `WinHttpQueryDataAvailable` + `WinHttpReadData` so chunked responses (SSE, `fetch().body`, streaming media) deliver each chunk as soon as it arrives while enforcing the client's `max_body` cap (`Error::TooLarge`) and cancellation (`Error::Canceled`). `StreamingResponse` implements `std::io::Read` (mapping `Error::Canceled` to `ErrorKind::ConnectionAborted`, never `Interrupted`) and provides `read_all(self)` using fallible `try_reserve` allocation; dropping mid-stream cleanly detaches and closes its WinHTTP handles.
- `Request` supports `GET`, `HEAD`, `POST`, `PUT`, `DELETE`, `PATCH`, `OPTIONS`, or any validated RFC 9110 HTTP method token, plus custom request headers and an optional request body. Supplying an `Accept` header replaces the default `Accept` header instead of duplicating it.
- Whole-body responses (`get`/`send`/`send_with_redirects`/`send_cancellable`) stream body chunks straight from `WinHttpReadData` into the final Rust `Vec<u8>` via a C callback with fallible `try_reserve_exact`, keeping peak memory at ~1x the response size.
- A 404 or 500 is a `Response` / `StreamingResponse`. `Error` is for transport/policy failures: `InvalidUrl`, `InvalidRequest`, `Connect`, `Insecure` (certificate not accepted), `Transfer`, `TooLarge`, `System`, `Canceled`.
- Bodies are capped at 64 MB unless `with_max_body` (or `set_max_body`) says otherwise.
- `Response::status_text` / `StreamingResponse::status_text()` is the reason phrase of the status line (`Not Found`; empty when the server sent none).
- **WebSockets** (`src/websocket.rs`, `native/winhttp_websocket.cpp`, RFC 6455 over WinHTTP's WebSocket API): `WebSocket::connect(url, protocols, origin, user_agent)` does the opening handshake (`ws:` / `wss:`, `Origin`, `Sec-WebSocket-Protocol`; `protocol()` is what the server chose); `send_text` / `send_binary` send whole messages; `receive()` blocks for the next whole message (`Text`, `Binary`, or the server's `Close { code, reason }`), joining fragments up to 16 MiB; `close(code, reason)` starts the closing handshake; `abort()` drops the connection from any thread and ends a blocked `receive`. One thread may receive while another sends.

The C++ is `native/winhttp_fetch.cpp` and `native/winhttp_websocket.cpp` behind the C interface in `native/feather_net.h`; `src/lib.rs` and `src/websocket.rs` are the safe wrappers.

## Tests

```
cargo clippy -p feather-net --all-targets --target-dir target/net -j 1 -- -D warnings
cargo test -p feather-net --target-dir target/net -j 1 -- --test-threads=2   # 30 local server + 5 WebSocket + 7 unit tests + 1 doctest
cargo test -p feather-net --target-dir target/net -j 1 -- --ignored          # 2 tests that need the internet
cargo run  -p feather-net --target-dir target/net --example fetch -- https://example.com/
```

`tests/websocket.rs` runs a small RFC 6455 echo server in the test (its own SHA-1 for the handshake): protocol negotiation, text and a 70 KB binary message, the client's and the server's closing handshakes, `abort` ending a blocked receive, bad URLs and refused connections.

The local tests cover GET/HEAD/POST/PUT/DELETE/PATCH/OPTIONS and custom methods, request bodies (including binary and >1 MiB multi-chunk uploads), custom headers (including `Accept` replacement and CR/LF/NUL rejection), redirects followed and returned (`Redirects::Manual`, each 3xx status, POST not re-sent), the caller-header leak of followed redirects to another site, gzip, chunked bodies, error and 204 statuses, exact size caps, bad addresses, a dead port, one client shared by several threads, true incremental chunk-before-EOF streaming, `std::io::Read` / `BufReader` / `read_all`, gzip & 1-byte streaming edge cases, mid-stream drop cleanup, `StreamingResponse` outliving `Client`, and cross-thread cancellation (pre-canceled, stalled headers, stalled body, blocked stream read, shared multi-request cancel, client isolation, and cancel-vs-complete race stress). One test downloads 16 MiB, plain and gzipped, and prints the speed (about 400 MiB/s plain in a release build on this PC).

## Not there yet

No cookies, no cache, no `file:` or `data:` URLs, no decoding of the body's character encoding (all handled in higher layers such as `feather-fetch` and `feather-viewer`).
