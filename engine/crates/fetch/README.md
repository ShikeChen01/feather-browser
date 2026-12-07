# `feather-fetch`

Pure-Rust (`#![forbid(unsafe_code)]`, zero third-party dependencies) web-platform HTTP fetch layer for the Feather browser engine, built directly on `feather-url`, `feather-net` and `feather-security` (referrer policy, mixed content).

## Modules

- **`cookies` (RFC 6265 & 6265bis):**
  - Full `Set-Cookie` parsing (`Expires`, `Max-Age`, `Domain`, `Path`, `Secure`, `HttpOnly`, `SameSite=Strict|Lax|None`, `__Secure-` and `__Host-` prefixes).
  - Leading-dot normalization, host-only vs domain matching, IP-literal matching, public-suffix (full Public Suffix List, below) and domain-suffix-spoofing rejection, a `Domain` never wider than the host's registrable domain (`sch.uk` for `shop.example.sch.uk` is refused although `*.sch.uk` leaves `sch.uk` itself off the list), RFC 6265 §5.1.4 default-path calculation and path matching.
  - `Cookie` header serialization sorted by path length descending, then creation time ascending; enforces `Secure` (`https:` and trustworthy local origins), `HttpOnly`, and `SameSiteContext` (`SameSite`, `CrossSiteTopLevelNav`, `CrossSiteSubresource`).
  - `document_cookie` / `set_document_cookie` API enforcing `HttpOnly` isolation from scripts.
  - Strict memory limits (default 4,096 bytes/cookie, 50 cookies/domain, 3,000 cookies global cap) with RFC 6265 eviction order (expired first, then oldest `last_access`), `purge_expired(now)`, `clear()`, and `shrink_to_fit()`.
  - **Atomic profile persistence** (`save_to_file(path, now)` / `load_from_file(path, now)` / `load_from_file_with_limits`): dependency-free length-prefixed binary format (`FCKJ` magic + version + IEEE CRC32 trailer) persisting only non-expired persistent cookies per RFC 6265 §5.3 (skipping session-only cookies), enforcing a 16 MiB file cap, count cap, and per-cookie RFC 6265 bounds on reload.

- **`cache` (RFC 9111):**
  - Stores `GET`/`HEAD` responses keyed by normalized URL (fragment stripped) with `Vary` header matching (`Vary: *` is never cached; `206`/`416` responses are never stored as full entries).
  - Full `Cache-Control` directive parser (`no-store`, `no-cache`, `max-age`, `s-maxage`, `must-revalidate`, `immutable`, `private`, `public`) plus `Expires`, `Date`, `Age`, and heuristic `Last-Modified` freshness lifetime calculation.
  - Conditional revalidation (`If-None-Match` / `If-Modified-Since`) with in-place `304 Not Modified` header merging and freshness refresh without duplicating response bodies.
  - Strict byte budget (default 32 MiB total, 4 MiB max entry) with arena-backed O(1) LRU eviction, exact `bytes_used()`, `trim_to(target_bytes)`, and `shrink_to_fit()`.
  - Automatic cache invalidation on unsafe methods (`POST`, `PUT`, `DELETE`, `PATCH`) per RFC 9111 §4.4 (including same-origin `Location` / `Content-Location`).
  - **Cache-backed `206`/`416` byte-range synthesis** (`lookup_range`, `lookup_range_force_cache`): satisfies single-range `GET` requests (`Range: bytes=...`) directly from fresh cached `200 OK` entries with zero network traffic, synthesizing exact slice bytes, `Content-Range`, `Content-Length`, and `Accept-Ranges: bytes` (or `416 Range Not Satisfiable` with `Content-Range: bytes */total`).
  - **Atomic streaming persistence** (`save_to_file` / `save_to_file_at` / `load_from_file(path, max_bytes)` / `load_from_file_with_limits`): streams entries in LRU -> MRU order (`FHTC` magic + version + CRC32) without duplicating bodies in RAM; reloading a larger file into a smaller `max_bytes` budget cleanly trims the oldest entries without OOM.

- **`range` (RFC 9110 §14):**
  - `ByteRangeSpec` (`FromTo`, `FromStart`, `Suffix`) with checked `resolve(total_len)` clamping to `total_len - 1`.
  - Strict `parse_range_header` (`bytes=` unit, rejecting inverted/malformed specs and > 32 range specs).
  - `ContentRange` (`bytes first-last/complete`, `bytes first-last/*`, `bytes */complete`) with `parse_content_range` and `to_header_value()`.

- **`blocker` (Ad/Tracker `DomainBlocklist`):**
  - Parses Feather's `assets/blocklist.txt` plain-domain lists, hosts-file lines (`0.0.0.0`, `127.0.0.1`, `::1`, skipping loopback aliases), `#`/`!` comments, and `||domain^` AdBlock domain rules with lowercasing, IDN punycode normalization, and trailing-dot stripping.
  - Zero-allocation (for lowercase ASCII hosts) `O(label_count)` exact subdomain suffix matching (`sub.a.tracker.com` matches `tracker.com`; `nottracker.com` does not).
  - Lock-free atomic `blocked_count()`, `is_enabled()` / `set_enabled(bool)`, and `blocks_top_level()` / `set_block_top_level(bool)` so an `Arc<DomainBlocklist>` can be shared live between the shell UI and `Fetcher`.

- **`persist`:**
  - Shared `PersistError`, streaming CRC32 reader/writer with `try_reserve` allocation guards, bounded file loading, and atomic temp-file + `sync_all()` + rename writes (Windows overwrite-safe).

- **`cors` (WHATWG Fetch SOP & CORS):**
  - Tuple vs opaque (`"null"`) `Origin` parsing, serialization, and `is_same_origin` comparison (opaque origins are never same-origin with each other).
  - `is_potentially_trustworthy` (`https:`, `wss:`, `localhost`, `*.localhost`, `127.0.0.0/8`, `[::1]`, and `blob:` wrapping them).
  - CORS-safelisted methods/headers, forbidden methods (`CONNECT`, `TRACE`, `TRACK`), and forbidden request headers (`Cookie`, `Host`, `Origin`, `Referer`, `Sec-*`, `Proxy-*`, etc.).
  - `needs_preflight`, `OPTIONS` preflight builder, bounded `PreflightCache` honoring `Access-Control-Max-Age`, CORS response validation (disallowing `*` with `CredentialsMode::Include`, requiring exact `Access-Control-Allow-Credentials: true`), and `Access-Control-Expose-Headers` filtering (never exposing `Set-Cookie`/`Set-Cookie2`).

- **`psl` (Public Suffix List):**
  - The official list, both its ICANN and PRIVATE sections, compiled into `src/psl_data.rs`: 10,181 rules, 321 wildcard rules (`*.ck`), 8 exception rules (`!www.ck`), all in ASCII (punycode). **Version `2026-11-28_17-46-47_UTC`, commit `5138c39538e3a32be452e7b3cb0fe68d2ce3e40a`** (`PSL_VERSION`, `PSL_COMMIT`).
  - Data only: three sorted, newline-separated string tables (183 KB of source) that `public_suffix`, `is_public_suffix` and `registrable_domain` binary-search in place, with no allocation at start-up or per lookup. Exception rules win, then the longest normal or wildcard rule, then the implicit `*` rule.
  - Used for cookie `Domain` checks and for sites (`cookies::is_same_site`, `registrable_domain`, so `SameSite`).
  - Refresh with `node tools/psl-gen.mjs --download` (fetches only `https://publicsuffix.org/list/public_suffix_list.dat`) or `node tools/psl-gen.mjs path/to/public_suffix_list.dat`, from `engine/`.

- **`date` (RFC 9110 §5.6.7 & RFC 6265 §5.1.1):**
  - Parses IMF-fixdate, obsolete RFC 850, ANSI C `asctime()`, and RFC 6265 cookie dates; formats IMF-fixdate timestamps with overflow-safe proleptic Gregorian calendar math.

- **`Fetcher` (`src/lib.rs`):**
  - High-level orchestrator combining `feather_net::Client`, `CookieJar`, `HttpCache`, optional `Arc<DomainBlocklist>` (`with_blocklist`, `set_blocklist`, `blocklist`), and CORS policy across `RequestMode::{Navigate, NoCors, Cors, SameOrigin}`, `CredentialsMode::{Omit, SameOrigin, Include}`, `CacheMode::{Default, NoStore, Reload, NoCache, ForceCache}` and `RedirectMode::{Follow, Error, Manual}`.
  - **Cancellation (`CancelToken` re-exported from `feather-net`):** `fetch_cancellable` / `fetch_cancellable_at` check `cancel.is_canceled()` before every hop, CORS preflight, and network call and pass `cancel` into `Client::send_cancellable`, mapping `feather_net::Error::Canceled` to `FetchError::Canceled` so stalled requests abort promptly.
  - **Incremental streaming (`StreamingFetchResponse` & `ResponseType`):** `fetch_stream` / `fetch_stream_at` run the exact same security, `DomainBlocklist`, mixed-content, cookie, CORS preflight/response validation, and manual hop-by-hop redirect loop as `fetch`, returning a `Send + std::io::Read` `StreamingFetchResponse` (`status`, `status_text`, `url`, `url_list`, `headers`, `header`, `internal_headers`, `internal_header`, `from_cache`, `revalidated`, `cors_type() -> ResponseType`, `media_type`, `charset`, `content_length`, `bytes_read`, `read_chunk`, `read_all`):
    - Fresh `HttpCache` hits, cache-synthesized `206`/`416` responses, and `304 Not Modified` revalidations are served from an in-memory `std::io::Cursor<Vec<u8>>` with zero network body transfer.
    - Live network responses open `Client::send_stream(..., Redirects::Manual, cancel)`, cleanly dropping intermediate `3xx` redirect body streams while honoring `Set-Cookie`, CORS, and `DomainBlocklist` on every hop, and deliver final chunks before EOF. Cacheable `GET` streams use a bounded `HttpCache` tee (`<= max_entry_bytes`) that commits only on clean EOF and drops without poisoning the cache on early drop, cancel, or overflow.
    - `std::io::Read` maps `FetchError::Canceled` to `io::ErrorKind::ConnectionAborted` (never `Interrupted`) with the `FetchError` preserved as payload.

### A shared handle

A `Fetcher` is a cheap `Clone`: every clone shares one client, cookie jar, cache, preflight cache and optional blocklist (each behind a mutex; a poisoned lock is taken over, never a panic), and `fetch` / `fetch_at` / `fetch_cancellable` / `fetch_stream` take `&self`, so the viewer hands clones to a page's scripts, which fetch on worker threads while the page goes on. `cookies()`, `cache()` and `preflight_cache()` return guards; `with_cache` / `with_cookies` / `with_blocklist` / `with_max_body` copy the state when the handle is shared, while `set_blocklist(Option<Arc<DomainBlocklist>>)` updates all clones live. `document_cookie(url, now)` / `set_document_cookie(url, value, now)` are `document.cookie` over the session's jar (`HttpOnly` cookies hidden and kept).

- **`Transport`** (`with_transport(Arc<dyn Transport>)`): what sends each request (with a defaulted `send_cancellable` hook). The default is the `feather_net::Client` (`Redirects::Manual`); the WPT runner puts its in-process test server here, so cookies, CORS, preflights, redirects and the cache are the real ones against canned answers.
- `FetchResponse` carries `status_text` (the reason phrase the server sent; `reason_phrase(status)` for answers from the cache), `cors` (the response tainting was `cors`), and `cors_type() -> ResponseType`. An opaque response keeps its internal headers in `internal_headers` (`internal_header(name)` looks in both), for the caller's own CORP, ORB and nosniff checks; script never sees them.

### Redirects (Fetch §4.4 HTTP-redirect fetch)

`feather-net` is asked never to follow a redirect (`Redirects::Manual`); `Fetcher::fetch_at` follows them in a loop, and each URL goes through the whole of main fetch again (`fetch_hop`):

1. **Mixed content** per hop: when the initiator origin is `https:`, a hop to a URL that is not potentially trustworthy is blocked (`FetchError::MixedContent`), or upgraded for `MixedContentKind::{Image, Audio, Video}`. The kind is `FetchRequest::mixed_content`; by default `Fetch` for the `Cors`/`NoCors`/`SameOrigin` modes and no check for `Navigate`.
2. **Response tainting** per hop: a cross-origin hop fails `SameOrigin` mode, makes `Cors` mode a CORS request (tainting `cors`) and `NoCors` mode opaque (which needs redirect mode `follow`); once tainted it stays so. **Tainted origin**: a cross-origin redirect from a URL already cross-origin with the initiator makes the `Origin` header (and the CORS check) `null`.
3. **Credentials** per hop: `SameOrigin` credentials stop for good at the first cross-origin URL. **Cookies** come from the jar for that hop's URL only, with a `SameSite` context that is cross-site once any URL of the chain was (RFC 6265bis redirect chains). **`Set-Cookie` on every response, redirects included**, is stored for the URL that sent it.
4. **Cache** lookup and store per URL (a cacheable 301 is replayed from the cache and followed again).
5. **CORS preflight** per cross-origin URL (the preflight itself never follows a redirect), and the **CORS check on every response, redirects included**.
6. **`Referer`** per hop, from `FetchRequest::referrer` under the current `ReferrerPolicy` (a caller's own `Referer` header is sent as given to the first URL and recomputed from its value afterwards); a redirect's `Referrer-Policy` header changes the policy for the hops after it.

Then, for a 301/302/303/307/308: redirect mode `error` fails (`RedirectError::Disallowed`); `manual` returns the 3xx itself for `Navigate`, an opaque-redirect response (status 0, `opaque_redirect`) otherwise; `follow` returns it as an ordinary response if it has no `Location`, else parses the `Location` against the current URL and checks the scheme (`http`/`https`), the count (**20**, `MAX_REDIRECTS`; the 21st is `RedirectError::TooMany`) and credentials in a CORS target URL, rewrites the method (**301/302 POST → GET, 303 anything but GET/HEAD → GET**, dropping the body and `Content-Type`/`Content-Encoding`/`Content-Language`/`Content-Location`), drops the caller's `Authorization` and `Cookie` headers on a cross-origin hop, inherits the fragment, and appends the URL to `FetchResponse::url_list` (`redirected()` is `url_list.len() > 1`).

`feather-net`'s own redirect following re-sends every caller header, `Cookie` included, to the next host: `crates/net/tests/local.rs` confirms it on a 302 from `127.0.0.1` to `localhost`, and `crates/fetch/tests/redirects.rs` checks the fetcher does not.

## Verification

Run from `engine/`:

```powershell
cargo clippy -p feather-fetch --all-targets --target-dir target/fetch -j 1 -- -D warnings
cargo test -p feather-fetch --target-dir target/fetch -j 1 -- --test-threads=2
```

41 unit tests (cookies + persistence, cache + persistence + range synthesis, RFC 9110 byte ranges, ad/tracker blocklist, CORS, dates, PSL, streaming/cancel traits & error mapping), 13 integration tests (`tests/integration.rs`: cookies, cache, CORS, cache-backed `206`/`416` and live `206` ranges, live `DomainBlocklist` blocking & redirect-hop blocking, full profile persistence reload over HTTP, incremental `fetch_stream` chunk-before-EOF across a `302` cookie-setting redirect, `fetch_stream` cache/range/`304` zero-hit serving, `< 250 ms` `CancelToken` abort on stalled `fetch_cancellable`/`OPTIONS` preflight/`fetch_stream` headers & mid-body reads, `DomainBlocklist` + `ResponseType` on `fetch_stream`, and mid-stream drop / custom `Transport` edge cases) and 8 redirect tests (`tests/redirects.rs`, two local servers as two sites, `127.0.0.1` and `localhost`): every redirect status with GET/POST/PUT/HEAD, 20 hops and the 21st, loops, bad and non-HTTP `Location`s, cookies isolated per origin across redirects (jar and caller-supplied), cookies set on intermediate hops, CORS failing on the redirect and on the target, tainted `Origin: null`, same-origin mode, credentials in a CORS target, `manual` and `error` modes, no-cors with `manual`, referrer and `Referrer-Policy` per hop, mixed content on a hop, and `SameSite=Strict` across a cross-site bounce. PSL cases (github.io, `*.ck` with `!www.ck`, co.uk and its siblings, `*.sch.uk`, blogspot.com, punycode) are unit tests in `psl.rs` and `cookies.rs`.

## Not done / Caveats

- **Redirect details not modelled:** request bodies are always bytes, so the "body source is null" network error (§4.4 step 10) cannot happen; no redirect timing info; the opaque filtered response of a no-cors fetch keeps its status and body (only headers are hidden), as before.
- **`Origin` header:** sent for CORS-tainted requests and for methods other than GET/HEAD (with the referrer-policy `null` rules), per Fetch §3.1; a cross-origin `Navigate` GET no longer carries one.
- **Public Suffix List** is compiled in, not fetched at run time: refresh it with `tools/psl-gen.mjs` and rebuild.
- **Multi-range / partial-response assembly:** single-range `GET` requests against a cached `200 OK` synthesize `206`/`416` locally; multi-range `multipart/byteranges` requests and uncached `Range` requests are forwarded directly to the origin server without storing `206` bodies as full cache entries.
