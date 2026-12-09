# feather-viewer

Orchestrates the full page pipeline from URL to rendered pixels, driving fetching, decoding, HTML/XML parsing, stylesheet and font loading, style calculation, image decoding, layout, and painting to a PNG or a scrolling Win32 window. In the engine architecture ([`docs/ARCHITECTURE.md`](../../docs/ARCHITECTURE.md)), it sits on top of all ten page-pipeline library crates and is also the engine entry point driven by `crates/reftest`. Pages run their scripts through `crates/runtime` (on in the command line, the window and CDP; off in the library's plain `load`).

Loads a page and draws it with the engine: address in, picture or window out.
This is where the other crates meet.

```text
cargo run --release -p feather-viewer --target-dir target/viewer -- https://example.com/
cargo run --release -p feather-viewer --target-dir target/viewer -- --size 800x600 --png page.png https://example.com/
cargo run --release -p feather-viewer --target-dir target/viewer -- --window --profile-dir ./profile --block-trackers hosts.txt https://example.com/
cargo run --release -p feather-viewer --target-dir target/viewer -- --remote-debugging-port 9222 --remote-allow-origins http://localhost:3000 https://example.com/
cargo run --release -p feather-viewer --target-dir target/viewer -- --png page.png some-folder/page.html
cargo run --release -p feather-viewer --target-dir target/viewer -- --no-script --png page.png some-folder/page.html
```

Additional CLI options:
- `--profile-dir <dir>`: loads and atomically persists `cookies.bin`, `cache.bin`, and `storage.bin` (`localStorage`) across runs via `BrowserSession::load_profile` / `save_profile`.
- `--block-trackers <file>`: loads a `feather_fetch::DomainBlocklist` (plain domain list, hosts file, or `||domain^` AdBlock rules) and attaches it via `BrowserSession::set_blocklist`.
- `--remote-allow-origins <origins>`: comma-separated (or repeated) `Origin` allowlist forwarded to `feather_cdp::CdpServerConfig::allowed_origins`.
- `--content-worker`: launches the broker-driven sandboxed renderer process (`run_content_worker`) attached to an inherited `feather_sandbox::IpcChannel` and `SharedFrameSlot`.

Without `--window` it prints what was found (bytes, encoding, nodes,
stylesheets, fonts, pictures, the time of each step) and with `--png` saves
the picture. With `--window` it shows the page in a window that can be
used: `:hover` and `:active` follow the pointer, a click follows a link,
focuses a field, ticks a checkbox or radio button (or the one a `<label>`
names), chooses the next option of a drop-down or a row of a list box, and
sends or resets a form; Tab and Shift+Tab move focus in the order
`feather-forms` gives; typed text goes into the focused text field or
textarea (Backspace, Delete, Left, Right, Home, End with Shift to select,
Ctrl+A); Space presses the focused button or checkbox, Enter follows a
focused link or sends the form of a focused field, arrows change a focused
`<select>` or `range`; Escape lets go of focus, or closes when nothing has
it. Otherwise the wheel, the arrow keys, Page Up, Page Down, Home, End and
the space bar scroll, F5 loads the page again, Alt+Left and Alt+Right go
back and forward. Resizing lays the page out again.

On a page with scripts (the default) the same input goes to the page as
DOM events first, through `feather-runtime`: the window and CDP's
`Input.dispatchMouseEvent` / `Input.dispatchKeyEvent` call
`Interaction::pointer`, `wheel`, `key`, `key_up` and `typed`, which give
the runtime the element hit-tested, the viewport point, the button (all
five, from `WM_*BUTTON*` and CDP's `button`), the modifiers (Shift, Ctrl,
Alt, the Windows key) and, for keys, `key` / `code` / `location` /
auto-repeat (from CDP, or from the virtual-key code by `key_names`). The
default actions above run in the runtime then, after dispatch and only if
no listener canceled them; a canceled `wheel` does not scroll, and the
page gets `scroll` when the window or a container scrolls. The page's
scripts and the user share one form state, kept by the runtime;
`Interaction::sync` copies it for painting, so a value, checkedness or
selection set by script is what the control shows. Links followed and
forms sent by the page come back as the same `Action`s. With
`--remote-debugging-port <port>` it starts a live Chrome DevTools Protocol
(CDP) server on `127.0.0.1:<port>` backed by a dedicated single-threaded
engine worker.

What a page's script draws on a `<canvas>` is painted: before layout,
`render_state` takes `PageScript::bitmaps` (each canvas with a context, as
straight RGBA from `Runtime::canvas_frame`, and each video's latest frame)
into `PageImages`, whose `canvas_bitmap` makes the `feather-gfx` image only
for a canvas that is painted. `PageScript::changed` also watches the
runtime's paint epoch, which moves when a canvas is drawn on, resized or
freed, or a video shows a new frame, so the window redraws only then; a
`requestAnimationFrame` loop drives a canvas animation.

## What happens to an address

| Step | Where | Notes |
| --- | --- | --- |
| Fetch | `lib.rs`, `resource.rs` | `http:`, `https:` (through `feather-net` or `feather-fetch` via `BrowserSession`), `data:`, and files of this machine (`file:///C:/...`, or a path on the command line; the kind of a file is told by its name). Any status is shown as a page. Only a page or stylesheet that is itself a file may read files; files on other machines (`file://server/...`) are never read. |
| Decode and parse | `parse_page` | HTML or XML by the media type the server sent, never by content. Encoding from the byte-order mark, the header, the `<meta>` or XML declaration. A malformed XML page keeps what came before the error (`Page::xml_error`). |
| Scripts | `script.rs` | With scripting on (`load_scripted`, `BrowserSession`, the command line and the window unless `--no-script`), an HTML page whose text has a `<script>`, an `on...=` handler attribute or a `javascript:` address is parsed by `feather_runtime::Runtime::parse_document`: each script runs at its end tag (external ones fetched through the session's `Fetcher`, so with its cookies and cache, when the page came through a `BrowserSession`; else through a connection pool of the page's own, made on the first), then `defer` scripts, `DOMContentLoaded` and `load`, then timers due within `Scripting::settle` (250 ms), all before stylesheets are gathered. The page keeps its runtime in `Page::script` (`PageScript`): the window wakes for script's next timer or animation frame (`wakeup`), runs what is due (`run_due`) and styles, lays out and paints again when the tree or form state changed; `location.href = ...` navigates. Every script, task and callback is stopped after 2 s (`SCRIPT_TIME`); the error goes to the page's console. When script adds, removes or changes a `<style>` or `<link rel=stylesheet>` element, the window and CDP fetch and parse the page's sheets again before drawing (`BrowserSession::refresh_sheets`, decided by `sheets_signature`: a hash of the style elements' text and the links' `rel`, `href` and `media`). Script reads geometry (CSSOM View) from `ScriptLayout`, the runtime's `PageLayout`: the page laid out with the runtime's own styles and the machine's fonts, made only when script asks and again only after a change; `window.scrollTo` and the like scroll the window (`take_scroll_request`). When the window goes idle (1.5 s) it also drops the compiled scripts' re-parse state (`PageScript::release_compile_state`). The runtime gets the page's network (`page_network`): the session's `Fetcher` for `fetch()`, `XMLHttpRequest`, `EventSource` and `document.cookie`; the `Content-Security-Policy` / `-Report-Only` and `Referrer-Policy` headers of the document's response; one in-memory `localStorage` for every page of the process (`socket::local_storage`); and WebSockets over `feather-net`'s WinHTTP sockets (`socket.rs`: the handshake and each socket's reading on a thread of its own, at most 64 sockets in the process, dropped with their page). XML pages run no scripts. A page with none of those gets no runtime (it would cost 1.1 MB for nothing; it is parsed with the scripting flag on all the same, so `<noscript>` stays text) until DevTools' `Runtime.evaluate` asks for one (`PageScript::attach`). |
| Security policies | `security.rs` | Extracts `Content-Security-Policy`, `Content-Security-Policy-Report-Only`, `<meta http-equiv="Content-Security-Policy">`, `Referrer-Policy`, and `<meta name="referrer">` into `Page::security` (`PageSecurity`) via `feather-security`. Enforces `upgrade-insecure-requests`, Mixed Content Level 2, CSP3 (`style-src`/`style-src-elem` with nonce & SHA-256/384/512 inline hashes, `font-src`, `img-src`, `base-uri`), Subresource Integrity (`integrity="..."` on `<link rel=stylesheet>`), and W3C `Referer` header computation across subresource fetches. |
| Stylesheets | `SheetLoader` | `<style>`, `<link rel=stylesheet>`, `<?xml-stylesheet?>`, and `@import` (imported sheets come before the sheet that imports them, with their media and layer; a sheet met again on the way down is not taken twice). At most 64 sheets, imports 8 deep. |
| Fonts | `fonts.rs` | `@font-face` rules at the top level of a sheet. A file is fetched if the rule's `unicode-range` covers a block of characters the page's text has; the first source in a format the engine reads is taken. At most 32 files. |
| Styles | `render.rs` | `feather_style::compute_with`: the page's fonts are measured for `ex` and `ch`, a `url()` starts from the sheet it is written in (from the page's base address in a `<style>` or a `style` attribute), and a sheet reached through `<link media>` or `@import ... media` applies only where every one of those conditions holds. |
| Pictures | `images.rs` | Known only once styles are: `img`, `embed`, `input type=image`, `object`, `<video poster="...">`, and `url()` in `background-image`, `list-style-image` and `content`. Fetched once each and header-probed (`Image::probe` / `SvgDocument::parse`); pixels are decoded on demand at the painted device-pixel size via `Image::decode_scaled`, so hidden or unpainted pictures are never decoded. At most 256. SVG: an SVG file used as a picture (`<img>`, CSS `url()`) is its own document, styled by its own sheets only, with the system fonts, and loads nothing by URL (only `data:` images), as SVG's secure animated mode wants. An inline `<svg>` (and the root of a page that is an SVG file) is parsed with `SvgDocument::parse_with_stylesheets`: the page's author sheets that hold in the window (`<link media>`, `@import ... media`, `@media`, `@supports` opened up here), each selector matched against the page first so that one matching nothing in the `<svg>` (`:root > g`) is left out and one that leans on elements outside it (`.wrap rect`) goes over as `:is(rect, .wrap rect)`, the same elements with the same specificity; and before them a `:where(:root)` rule with what the `<svg>` inherits from the element around it (`color`, the font, `visibility`; not for a property the root sets as an attribute). Its `<image href>`s (`SvgDocument::image_hrefs`) are fetched with the page's pictures, through the same fetcher, cache and `img-src` / mixed-content checks, and drawn by `render_rgba_with` through an `ImageSource` (`PagePictures`) that hands over a fetched SVG as a vector and a raster decoded for that drawing only (at most 16M pixels); a refused or failed picture is reported in `PageImages::failed` and not drawn. `<text>` gets the page's `@font-face` fonts (`RenderOptions::fonts`). Layout draws the `<svg>`'s box with its CSS `transform` and `opacity`, so a last rule (`:root:not(#a#b#c#d#e) {...!important}`) leaves the SVG engine only the root's `transform` and `opacity` attributes, and only where CSS does not override them; `RenderOptions::viewport` (the box's CSS size) makes a root without a `viewBox` use CSS pixels as user units in its box, applies the root's `transform` attribute to the box about its centre, and strokes `non-scaling-stroke` in the box's CSS pixels. A drawn inline `<svg>` is reused across resizes under a key that hashes its markup, the CSS it was given and the device scale. |
| Layout and paint | `render.rs` | `feather_layout::layout_scaled`, then `Page::paint` into a `feather_gfx::Surface` |
| Interaction | `interact.rs` | `Interaction` (a `feather-forms` `FormState`, the hovered and pressed elements, keyboard focus) takes pointer, key and text input (`pointer_move`, `pointer_down`, `pointer_up`, `key_down`, `text`) and says what changed and what the page asked for (`Action::Navigate`, `Action::Submit`). `BrowserSession::refresh` styles again with `compute_with_state` only if the change can show (`Styles::state_dependencies`: a hover on a page with no `:hover` rule costs nothing), and lays out and paints only if the styles differ (`Styles::same_as`) or form state or focus changed. `BrowserSession::submit` sends a form: `GET` as a navigation, `POST` with its body and media type through the session's `Fetcher`. A link or form may lead to `http:`, `https:`, `data:`, or `file:` from a `file:` page only; an invalid form is not sent and its first invalid control takes focus. |
| Sandboxed content process | `broker.rs`, `worker.rs` | `SandboxedTab::spawn(worker_exe, config, session)` launches `feather-viewer --content-worker` via `feather-sandbox` (`SandboxedProcess::spawn_with_options`) with a brokered `SharedFrameSlot` and length-prefixed JSON `IpcChannel`. Every `http:`/`https:`/`file:` document, stylesheet, font, image, and external `<script src>` request proxies across `IpcChannel` to the broker's `BrowserSession` (`CookieJar`, `HttpCache`, `DomainBlocklist`, CSP/Referrer); painted RGBA8888 frames are written directly into `SharedFrameSlot` (zero pixel bytes over IPC) and borrowed zero-copy via `SandboxedTab::read_frame()`. Supports `navigate`, `reload`, `go_back`, `go_forward`, `resize`, `pointer`, `wheel`, `key`, `text_input`, `evaluate_js`, `compact_memory`, `tick`, `shutdown`, and clean crash isolation (`Err(BrokerError::WorkerCrashed)`). Empirically on Windows 11, because `feather-gfx` and `feather-viewer` statically link `user32.dll` and `gdi32.dll`, `win32k_lockdown = true` fails `user32.dll` init before `main()` with NTSTATUS `0xC0000142` (`STATUS_DLL_INIT_FAILED`); `SandboxedTabConfig::default_policy` therefore sets `.with_win32k_lockdown(false)` while keeping per-process zero-capability **AppContainer**, **Low-IL**, **private desktop**, **Kernel ACG**, **child-process restriction**, **strict handle checks**, and **Job Object memory cap + kill-on-close** all kernel-enforced. |
| Remote debugging (CDP) | `cdp.rs` | `start_cdp_server(port, initial_url)` and `start_cdp_server_with_options(options, initial_url)` expose `feather-cdp` HTTP discovery (`/json/version`, `/json/list`) and WebSocket JSON-RPC over `ViewerCdpBackend` (`Target.*` including `activateTarget` and `Target.targetInfoChanged` notifications, `Page.enable/navigate/reload/getNavigationHistory/getFrameTree/setLifecycleEventsEnabled/setBypassCSP/addScriptToEvaluateOnNewDocument/removeScriptToEvaluateOnNewDocument/captureScreenshot`, `Runtime.enable` emitting `Runtime.executionContextCreated` + `Runtime.runIfWaitingForDebugger` + `Runtime.evaluate`, `Network.enable/disable/clearBrowserCookies`, `Emulation.setDeviceMetricsOverride/setFocusEmulationEnabled`, `Log.enable`, `Security.enable`, `DOM.*`, `Input.dispatchMouseEvent/dispatchKeyEvent`). Target IDs are generated via Windows CNG (`feather_cdp::random_target_id()`), and `Page.captureScreenshot` encodes PNGs directly in memory via `Surface::encode_png()` with zero disk I/O. |

`load` does the first four steps and returns a `Page`; `render` does the
rest and returns the surface, the styles and the laid-out page.
`render_with_cache` takes a `RenderCache` (used by the window loop on resize
and DPI changes) to reuse the built `FontLibrary`, fetched picture bytes, and
unchanged decoded bitmaps without touching the network again.

The cache also holds the page's CSS animation timeline
(`feather_style::Animations`, styled through `compute_animated`). A new
cache keeps it at time 0, so `render` and the reftests draw the first frame
of every animation. The window starts its clock when it shows a page
(`start_animation_clock`), and each pass of its loop moves it on
(`View::run_animations`). It draws again only when some element's animated
style changed, and it waits for `animation_wakeup()`: about 16 ms while
something runs, the end of a delay while one waits, and never on an idle
page. After each pass the timeline's events go to script as
`AnimationEvent`s and `TransitionEvent`s (`PageScript::dispatch_animation_events`;
the runtime's own timeline then serves only `getComputedStyle`). A page
hidden by its window (minimized, hidden, or cloaked on another virtual
desktop: `Window::is_hidden`) is told so (`PageScript::set_hidden`), and its
videos stop decoding. What script does to the sheets through the CSSOM
(`insertRule`, `disabled`, `replaceSync`, `adoptedStyleSheets`) reaches the
drawing: `BrowserSession::refresh_sheets` takes `PageScript::script_sheets`
into the sheets and their signature.

Stylesheets, fonts and pictures are fetched six at a time (one network
client shared by the fetching threads); parsing and decoding stay on the
calling thread.

## Memory

The report ends with what the process holds while the page is open (private
bytes, the part of them in RAM, and the working set), read from Windows by
`process_memory()`.

`tools/page_memory.ps1` compares one open page in Chrome and in the viewer's
window with those same counters, added up over every process each program
starts:

```text
powershell -NoProfile -ExecutionPolicy Bypass -File crates\viewer\tools\page_memory.ps1 `
    -Viewer target\viewer\release\feather-viewer.exe -Chrome <chrome.exe> -Pages https://example.com/ -Detail
```

Chrome gets a new, empty profile in a temporary folder that is removed
afterwards, and only the processes of that profile are counted or stopped.

The window gives back what an idle page can do without once nothing has
happened for 1.5 s: Direct2D's glyph cache (`Context::trim_glyph_cache`),
font files no page uses (`feather_gfx::trim_font_cache`), and the free pages
of the process's heaps (`HeapSetInformation(HeapOptimizeResources)`). A
page's web fonts go into the process-wide font cache under the page's
origin (`FontLibrary::set_partition`), so one site cannot see what another
loaded.

`FEATHER_MEM_REPORT=1 feather-viewer --window --close-after-ms 10000 <page>`
prints (to standard error) what the process holds after each step of
showing the page, and when the window closes by itself what the open page
is made of (DOM, styles, layout, pictures, the render cache, web fonts, the
font and glyph caches, the session's HTTP cache, the script runtime) and
what letting go of each part gives back, in private bytes and process-heap
bytes.

`examples/memory_breakdown.rs`, built only with the `mem-breakdown` feature
(so normal builds are unchanged), installs a counting allocator and reports
what each part of an open page costs (DOM, stylesheets, styles, layout,
pictures, fonts, the surface, heap overhead, the paint flush) by letting go
of the parts one at a time:

```text
cargo run --release -p feather-viewer --features mem-breakdown --example memory_breakdown --target-dir target/viewer -- page.html
```

With `--session` it takes the window's path instead (`BrowserSession`,
the page's scripts, `Interaction`, `render_interactive`) and reports the
script runtime, the interaction state and the render cache too;
`--no-script` turns the scripts off. `FEATHER_MEM_COMPILE=1` compiles each
`.js` file in the page's `res/` folder and prints what the compiled script
keeps against its source size.

The page set, the comparison with WebView2 and Chrome, and the results are in
`docs/results/memory-baseline-2026-11-29.md` (`tools/memory-*.mjs`,
`tools/memory-baseline.ps1`).

## Tests

`cargo test -p feather-viewer --target-dir target/viewer`: a server inside the
test serves pages that exercise each step (an ISO-8859-2 page with a base
address, XHTML against the same bytes sent as HTML, malformed XML, imports
that go in circles, fonts split by `unicode-range`, pictures named several
ways, `data:` addresses), `tests/files.rs` does the same for a site in a
folder on disk, with the refusals, and `tests/cdp_and_security.rs` exercises
CSP Level 3, SRI, Referrer-Policy, and live end-to-end CDP over real TCP and
WebSocket connections (including typing into a form, Tab, Space, Enter
and the submission it sends, hover redraws, and target ids), and
`tests/interactive_svg.rs` checks SVG as pictures and inline (an inline `<svg>` styled by the page's CSS through an ancestor selector, `:root` kept out, `color` inherited; `<image href>` SVG and PNG fetched through the page, refused by `img-src 'none'` without a request, and an SVG picture's own `<image>` never fetched), and
`tests/interaction.rs` drives `Interaction` without a window, through the
page's scripts as the window does: restyling only when a selector cares,
clicks on release, typing, Tab order, labels, checkboxes, radio buttons,
selects, Escape, `GET` and `POST` submission to a local server, and invalid
forms; `tests/scripts.rs` checks that what a page's inline script, external script and timer do to the tree is what the PNG shows, that timers go on after load, that an endless loop is stopped, that pointer and key input reach the page's listeners in order, that canceled events stop the default actions (a link, a checkbox), that values set by script are what the controls show, and that a page loaded through a `BrowserSession` sends the session's cookies with its synchronous `XMLHttpRequest` while `document.cookie` leaves out the `HttpOnly` one. `tests/sandbox_broker.rs` verifies the live AppContainer-sandboxed content worker (`SandboxedTab` + `feather-viewer --content-worker`), brokered IPC fetching, zero-copy `SharedFrameSlot` pixels, Declarative Shadow DOM, interactive click repaints, `compact_memory`, crash isolation (`BrokerError::WorkerCrashed`), `BrokerTransport` JS `fetch()`, profile persistence (`cookies.bin` / `cache.bin` / `storage.bin`), tracker `DomainBlocklist` enforcement, Playwright-compatible CDP handshake + zero-disk screenshots, and `<video poster="...">` rendering. `feather-reftest load` (see `crates/reftest`) runs
the loader over all 7,768 pages of the CSS2 reference tests.

The WPT `svg/` reference tests through the viewer (`bash target/cargo-locked.sh run --release -p feather-reftest --target-dir target/reftest -j 2 -- run --suite svg --threads 4`): **312 of 554** (2026-11-30), from 283 before inline `<svg>` got the page's CSS, fonts and pictures; 2 earlier passes lost, both only passing because page CSS reached neither side before: `styling/use-element-animations.html` (needs CSS animations) and `coordinate-systems/outer-svg-transform-attribute-001.html` (now drawn right; the reference's transformed `<svg>` is a bitmap scaled by layout, the test's is drawn as vectors, 420 edge pixels differ).

## Not done

- Scripts: `sessionStorage` is per page; pages loaded with the plain `load_scripted(client, ...)` (without `BrowserSession`) have no session fetcher, so their scripts' `fetch()` fails and `document.cookie` is the page's own. Inside a zero-capability AppContainer content worker, in-page JS `fetch()` / `XMLHttpRequest` currently awaits a `Fetcher::from_transport(...)` constructor in `feather-fetch` that avoids calling `WinHttpOpen` (document/CSS/font/image/external `<script src>` fetches all proxy over `IpcChannel` today, and `BrokerTransport` is wired and verified under Low-IL + ACG).

- Interaction: no menu for a drop-down `<select>`, no caret placement by
  pointer or text selection by dragging, no clipboard, no IME composition
  window; a `POST` result reloaded or reached by Back is asked for again
  with `GET`; no touch, pen or drag and drop events, no IME composition
  events.
- A window covered by other windows (but not minimized) counts as visible.
  `Element.animate()` animations run on the runtime's timeline only
  (`getComputedStyle`, events), not in the window's drawing.
- A canvas or video that changed redraws the whole page (layout bakes
  pictures into its display list); there is no compositor layer for it.

- `@font-face` inside `@media`, `@supports` or `@layer` blocks; `local()` sources.
- Inline `<svg>`: SVG-only inherited properties (`fill`, `stroke`, ...) set by page rules on HTML ancestors do not reach it (only `color`, the font and `visibility` are carried over); `:hover` and the like are matched as on a static page; `<use>` and paint servers in other files are not fetched.
- Cookies, caching, `<meta http-equiv=refresh>`, frames.
- A late `<meta charset>` (beyond the part of the page that is scanned) does
  not restart the parse.
