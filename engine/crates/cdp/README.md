# `feather-cdp`

Chrome DevTools Protocol (CDP) HTTP discovery and RFC 6455 WebSocket server
for the Feather browser engine (`#![forbid(unsafe_code)]`, no third-party
crates). Its only dependency is `feather-wincrypto`: the SHA-1 for
`Sec-WebSocket-Accept` and the random browser, target, and session IDs come
from Windows CNG, never from code written here.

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
    `list_targets`, `create_target`, `close_target`, optional default
    `activate_target`, `dispatch_command`, `on_browser_close`).
  - Cryptographic target and session ID helpers (`random_target_id()`,
    `random_session_id()`): 16 bytes from Windows CNG (`BCryptGenRandom`)
    formatted as 32 uppercase hex characters matching Chromium's format; used
    by `MockBackend::create_target` and flattened CDP sessions.
  - Full Playwright `connectOverCDP` browser-level and session-level handshake
    on `/devtools/browser/<id>` and `/devtools/page/<targetId>`:
    - `Browser.getVersion`, `Browser.close`
    - `Target.getBrowserContexts` (`{ browserContextIds: [] }`)
    - `Target.getTargets`, `Target.getTargetInfo { targetId? }` (defaults to
      current session/page target when omitted on a session or page socket),
      `Target.activateTarget { targetId }`
    - `Target.setDiscoverTargets { discover, filter? }` (per-connection
      discovery state emitting `Target.targetCreated` for exposed targets on
      `false -> true`, deduplicated via per-connection known-target tracking)
    - `Target.setAutoAttach { autoAttach, waitForDebuggerOnStart, flatten?, filter? }`
      (per-connection auto-attach on browser sockets and clean `{}` no-op on
      page/flattened sessions; rejects explicit `flatten: false` with `-32602`)
    - `Target.createTarget`, `Target.closeTarget`, `Target.attachToTarget`,
      `Target.detachFromTarget` (emitting `Target.attachedToTarget` /
      `Target.detachedFromTarget` before the RPC response, matching Chromium)
  - Automatic target lifecycle fan-out (`Target.targetCreated`,
    `Target.targetDestroyed`, `Target.attachedToTarget`,
    `Target.detachedFromTarget`, `Target.targetInfoChanged`) across
    `Target.createTarget`, `Target.closeTarget`, `PUT /json/new`,
    `/json/close/<id>`, and backend notifications on `EventSink` /
    `ServerHandle` (`notify_target_created`, `notify_target_info_changed`,
    `notify_target_destroyed`), strictly skipping internal UI targets
    (`!target.is_exposed()`).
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
    random_target_id,
};

let backend = Arc::new(MockBackend::new());
let server: ServerHandle = CdpServer::start(backend, CdpServerConfig::with_port(0))?;
// To let one web origin in (Chrome's --remote-allow-origins):
// CdpServerConfig { allowed_origins: vec!["http://localhost:3000".into()], ..CdpServerConfig::with_port(0) }
let target_id = random_target_id()?;
let sink: EventSink = server.event_sink();
sink.emit_event(
    Some("page-1"),
    "Page.loadEventFired",
    JsonValue::obj([("timestamp", JsonValue::Number(1.0))]),
);
server.shutdown();
```

## Checks & verified results

Run from `engine/` (serialized through `target/.cargo_mutex.lock` at `-j 1`):

```sh
cargo clippy -p feather-cdp --all-targets --target-dir target/cdp -j 1 -- -D warnings
cargo test -p feather-cdp --target-dir target/cdp -j 1 -- --test-threads=2
```

Observed results (2026-12-07):
- **`cargo clippy -p feather-cdp --all-targets -- -D warnings`**: **0 warnings, 0 errors**.
- **Static audit (`src/*.rs`)**: `#![forbid(unsafe_code)]`, **0** non-test `.unwrap()` / `.expect()` / `panic!()` / `todo!()`.
- **Unit tests (`src/`)**: **20 / 20 passed** (JSON codec, surrogate pairs, depth limit, SHA-1 FIPS 180-4 and RFC 6455 §1.3 `Sec-WebSocket-Accept` vectors through CNG, Base64, WS handshake, 7/16/64-bit frames, fragmentation + interleaved Ping/Pong, hostile/oversize frame rejection, Host DNS-rebinding protection, internal target filtering, CNG 32-uppercase-hex `random_target_id()` / `random_session_id()`, `Origin` allow-list semantics, foreign `Origin` refused on page/browser upgrades and `/json/list`, `GET /json/new` refused with 405 while `PUT` opens a target).
- **Live TCP/WebSocket integration tests (`tests/server.rs`)**: **13 / 13 passed** (all 9 baseline HTTP/WS/security/framing/shutdown tests plus `random_target_ids_are_32_upper_hex_and_unique`, `playwright_connect_over_cdp_handshake_and_target_lifecycle`, `event_sink_target_lifecycle_fanout_and_internal_ui_isolation`, and `target_discovery_and_auto_attach_toggle_and_dedup_semantics`).
- **Node.js `v24.15.0` live interop (`fetch` + built-in `WebSocket` against `examples/mock_server`)**: passed before the `Origin` check was added (`/json/version`, `/json/list`, `PUT /json/new`, `/json/close/<id>`, browser WS + `Target.attachToTarget { flatten: true }`, direct page WS, server-pushed `Page.loadEventFired` events); not re-run since.

## Not done

- **`GET /json/close/<id>`** is still accepted without `Origin` (as in Chrome),
  so a page that knows a target id could close it with `<img src>`; target ids
  must be unguessable. `feather_cdp::random_target_id()` now provides
  128-bit Windows CNG uppercase-hex target IDs (used by `MockBackend`);
  downstream `crates/viewer` should switch from `RandomState` to
  `feather_cdp::random_target_id()`.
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
