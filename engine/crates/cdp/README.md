# `feather-cdp`

Chrome DevTools Protocol (CDP) HTTP discovery and RFC 6455 WebSocket server
for the Feather browser engine (`#![forbid(unsafe_code)]`, no third-party
crates). Its only dependency is `feather-wincrypto`: the SHA-1 for
`Sec-WebSocket-Accept` and the random browser id come from Windows CNG, never
from code written here.

## What it does

- **Strict RFC 8259 JSON codec (`src/json.rs`):**
  - Iterative (explicit-stack) parser and serializer for `JsonValue`
    (`Null`, `Bool`, `Number`, `String`, `Array`, `Object`) with no recursion on
    nested containers.
  - Strict nesting cap (`MAX_DEPTH = 128`) and input byte cap (`MAX_INPUT_BYTES = 32 MiB`).
  - Full escape handling including UTF-16 surrogate-pair unescaping and
    rejection of lone surrogates, unescaped control characters, leading zeros,
    trailing commas, and non-finite numbers.
- **RFC 6455 WebSocket server (`src/ws.rs`):**
  - `Sec-WebSocket-Accept` token: SHA-1 from Windows CNG (`BCryptHash` via
    `feather-wincrypto`), RFC 4648 Base64 encoded here. Should CNG fail, the
    upgrade is refused rather than answered with a bad token.
  - HTTP/1.1 `Upgrade: websocket` validation (`Sec-WebSocket-Version: 13`,
    `Sec-WebSocket-Key`, `101 Switching Protocols` / `426 Upgrade Required`).
  - Full frame codec: client masking validation & unmasking, 7-bit / 16-bit /
    64-bit payload lengths with pre-allocation bounds checking
    (`DEFAULT_MAX_FRAME_BYTES = 16 MiB`, `DEFAULT_MAX_MESSAGE_BYTES = 16 MiB`),
    fragmented message reassembly with interleaved control frames, automatic
    `Ping` → `Pong`, `Pong` handling, and RFC 6455 `Close` handshake.
- **CDP HTTP discovery endpoints (`src/http.rs`):**
  - Strictly bound to `127.0.0.1:<port>` (including port `0` for ephemeral OS
    assignment); never binds to `0.0.0.0`.
  - Rejects non-loopback `Host` headers (`403 Forbidden`) and missing/duplicate
    `Host` headers (`400 Bad Request`) on both HTTP and WebSocket upgrade
    requests to block DNS-rebinding attacks.
  - Cross-site defence like Chrome's `--remote-allow-origins`: any request
    (WebSocket upgrade or HTTP `/json*`) whose `Origin` header is present and
    not in `CdpServerConfig::allowed_origins` gets `403 Forbidden`; two
    `Origin` headers get `400`. The list is empty by default, so no web page in
    any local browser can open `/devtools/page/<id>` and send
    `Runtime.evaluate` or `Input.*`. Requests without `Origin` (CLI tools,
    Playwright, Node) are accepted. Entries match ASCII case-insensitively, a
    trailing `/` in an entry is ignored, and `"*"` allows every origin.
  - Serves `GET /json/version`, `GET /json`, `GET /json/list`,
    `PUT /json/new[?<url>]`, `GET|PUT|DELETE /json/close/<id>`, and
    `GET /json/protocol` with `Content-Type: application/json; charset=UTF-8`
    and `Cache-Control: no-cache`. `/json/new` by any other method (a page
    can make a GET with no `Origin`, e.g. `<img src>`) gets `405` with
    `Allow: PUT`, as in Chrome.
  - The browser id in `/devtools/browser/<id>` is a version-4 UUID from
    `BCryptGenRandom` (system-preferred RNG), so it cannot be guessed; if the
    RNG fails, `CdpServer::start` returns the error.
  - Strictly hides internal browser UI/toolbar targets (`!target.is_exposed()`)
    across every HTTP endpoint, `Target.*` command, and `/devtools/page/<id>`
    upgrade route.
- **CDP JSON-RPC multiplexer & `CdpBackend` (`src/protocol.rs`, `src/server.rs`):**
  - Thread-safe `CdpBackend: Send + Sync` trait (`browser_version`,
    `list_targets`, `create_target`, `close_target`, `dispatch_command`,
    `on_browser_close`).
  - Supports both browser-level WebSockets (`/devtools/browser/<id>`) with
    flattened session multiplexing (`Target.getTargets`, `Target.createTarget`,
    `Target.closeTarget`, `Target.attachToTarget { flatten: true }`,
    `Target.detachFromTarget`, `Browser.getVersion`, `Browser.close`) and direct
    page-level WebSockets (`/devtools/page/<targetId>`).
  - Thread-safe asynchronous event emission (`ServerHandle::emit_event` and
    cloneable `EventSink::emit_event`), delivering `{ method, params, sessionId }`
    to attached flattened sessions and `{ method, params }` to direct page
    sockets.
  - Graceful `ServerHandle::shutdown()` (also run on `Drop`) that wakes the
    accept loop, half-closes/unblocks active client sockets, and joins all
    server threads cleanly with zero orphan threads or open sockets.
  - Built-in [`MockBackend`] for Rust integration tests and external Node.js /
    Playwright transport verification (`examples/mock_server.rs`).

## Public interface

```rust
use std::sync::Arc;
use feather_cdp::{
    BrowserVersion, CdpBackend, CdpError, CdpServer, CdpServerConfig,
    EventSink, JsonValue, MockBackend, ServerHandle, TargetInfo,
};

let backend = Arc::new(MockBackend::new());
let server: ServerHandle = CdpServer::start(backend, CdpServerConfig::with_port(0))?;
// To let one web origin in (Chrome's --remote-allow-origins):
// CdpServerConfig { allowed_origins: vec!["http://localhost:3000".into()], ..CdpServerConfig::with_port(0) }
let sink: EventSink = server.event_sink();
sink.emit_event(
    Some("page-1"),
    "Page.loadEventFired",
    JsonValue::obj([("timestamp", JsonValue::Number(1.0))]),
);
server.shutdown();
```

## Checks & verified results

Run from `engine/`:

```sh
bash target/cargo-locked.sh clippy -p feather-cdp --all-targets --target-dir target/cdp -j 2 -- -D warnings
bash target/cargo-locked.sh test -p feather-cdp --target-dir target/cdp -j 2 -- --test-threads=4
```

Observed results (2026-11-29):
- **`cargo clippy --all-targets -- -D warnings`**: **0 warnings, 0 errors**.
- **Unit tests (`src/`)**: **19 / 19 passed** (JSON codec, surrogate pairs, depth limit, SHA-1 FIPS 180-4 and RFC 6455 §1.3 `Sec-WebSocket-Accept` vectors through CNG, Base64, WS handshake, 7/16/64-bit frames, fragmentation + interleaved Ping/Pong, hostile/oversize frame rejection, Host DNS-rebinding protection, internal target filtering, `Origin` allow-list semantics, foreign `Origin` refused on page/browser upgrades and `/json/list`, `GET /json/new` refused with 405 while `PUT` opens a target).
- **Live TCP/WebSocket integration tests (`tests/server.rs`)**: **9 / 9 passed** (HTTP discovery endpoints, `GET`/`POST /json/new` 405 without opening a target, DNS-rebinding 403 on HTTP & WS, foreign `Origin` 403 on every `/json*` endpoint and both WebSocket upgrades with nothing opened or closed, allow-listed and `*` origins accepted, random UUID-v4 browser ids, internal UI isolation, browser WS flattened session multiplexing, multi-session/direct-page event broadcast, JSON-RPC error codes `-32700`/`-32600`/`-32601`/`-32602`/`-32000`, oversize frame `1009` close, `max_connections` `503` enforcement, and graceful shutdown with idle WS clients).
- **Node.js `v24.15.0` live interop (`fetch` + built-in `WebSocket` against `examples/mock_server`)**: passed before the `Origin` check was added (`/json/version`, `/json/list`, `PUT /json/new`, `/json/close/<id>`, browser WS + `Target.attachToTarget { flatten: true }`, direct page WS, server-pushed `Page.loadEventFired` events); not re-run since.

## Not done

- **`GET /json/close/<id>`** is still accepted without `Origin` (as in Chrome),
  so a page that knows a target id could close it with `<img src>`; target ids
  should be unguessable. The viewer derives its 32-hex ids from std's
  `RandomState`, which is not a cryptographic generator; it could use
  `feather_wincrypto::random_bytes` instead.
- **No command-line flag** for `allowed_origins`; whoever starts the server
  sets it in `CdpServerConfig`.
- **Real browser/engine `CdpBackend` implementation:** Domain handlers for
  `Page`, `Runtime`, `DOM`, `DOMSnapshot`, `Accessibility`, `Input`, `Network`,
  `Emulation`, and `Performance` live in downstream engine/browser integration
  nodes (`crates/viewer` / browser controller) that implement `CdpBackend`.
- **`DevToolsActivePort` file emission:** Writing `<port>\n/devtools/browser/<id>`
  into a user-data-dir for `--remote-debugging-port=0` discovery (used by
  `chrome_boxes.mjs`) is left to the browser launcher calling `CdpServer::start`.
- **Legacy non-flattened `Target.sendMessageToTarget` / `Target.receivedMessageFromTarget`:**
  `Target.attachToTarget` currently targets modern flattened sessions
  (`flatten: true`), which Playwright, `chrome_boxes.mjs`, and modern CDP
  clients use exclusively.
- **WebSocket `permessage-deflate` compression extension:** Intentionally
  omitted (`Sec-WebSocket-Extensions` is not negotiated; uncompressed loopback
  frames avoid compression overhead and extra dependency code).
- **HTTP/1.1 persistent keep-alive on discovery endpoints:** HTTP discovery
  responses use `Connection: close` for simplicity and deterministic socket
  teardown.
