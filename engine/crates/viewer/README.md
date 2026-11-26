# feather-viewer

Orchestrates the full page pipeline from URL to rendered pixels, driving fetching, decoding, HTML/XML parsing, stylesheet and font loading, style calculation, image decoding, layout, and painting to a PNG or a scrolling Win32 window. In the engine architecture ([`docs/ARCHITECTURE.md`](../../docs/ARCHITECTURE.md)), it sits on top of all ten page-pipeline library crates and is also the engine entry point driven by `crates/reftest` (JavaScript in `crates/js` is not wired in yet).

Loads a page and draws it with the engine: address in, picture or window out.
This is where the other crates meet.

```text
cargo run --release -p feather-viewer --target-dir target/viewer -- https://example.com/
cargo run --release -p feather-viewer --target-dir target/viewer -- --size 800x600 --png page.png https://example.com/
cargo run --release -p feather-viewer --target-dir target/viewer -- --window https://example.com/
cargo run --release -p feather-viewer --target-dir target/viewer -- --png page.png some-folder/page.html
```

Without `--window` it prints what was found (bytes, encoding, nodes,
stylesheets, fonts, pictures, the time of each step) and with `--png` saves
the picture. With `--window` it shows the page in a window: the wheel, the
arrow keys, Page Up, Page Down, Home, End and the space bar scroll, F5 loads
the page again, Escape closes. Resizing lays the page out again.

## What happens to an address

| Step | Where | Notes |
| --- | --- | --- |
| Fetch | `lib.rs`, `resource.rs` | `http:`, `https:` (through `feather-net`), `data:`, and files of this machine (`file:///C:/...`, or a path on the command line; the kind of a file is told by its name). Any status is shown as a page. Only a page or stylesheet that is itself a file may read files; files on other machines (`file://server/...`) are never read. |
| Decode and parse | `parse_page` | HTML or XML by the media type the server sent, never by content. Encoding from the byte-order mark, the header, the `<meta>` or XML declaration. A malformed XML page keeps what came before the error (`Page::xml_error`). |
| Stylesheets | `SheetLoader` | `<style>`, `<link rel=stylesheet>`, `<?xml-stylesheet?>`, and `@import` (imported sheets come before the sheet that imports them, with their media and layer; a sheet met again on the way down is not taken twice). At most 64 sheets, imports 8 deep. |
| Fonts | `fonts.rs` | `@font-face` rules at the top level of a sheet. A file is fetched if the rule's `unicode-range` covers a block of characters the page's text has; the first source in a format the engine reads is taken. At most 32 files. |
| Styles | `render.rs` | `feather_style::compute_with`: the page's fonts are measured for `ex` and `ch`, a `url()` starts from the sheet it is written in (from the page's base address in a `<style>` or a `style` attribute), and a sheet reached through `<link media>` or `@import ... media` applies only where every one of those conditions holds. |
| Pictures | `images.rs` | Known only once styles are: `img`, `embed`, `input type=image`, `object`, and `url()` in `background-image`, `list-style-image` and `content`. Fetched once each, decoded by Windows (PNG, JPEG, GIF, BMP, ICO and what else is installed; not SVG). At most 256. |
| Layout and paint | `render.rs` | `feather_layout::layout`, then `Page::paint` into a `feather_gfx::Surface` |

`load` does the first four steps and returns a `Page`; `render` does the
rest and returns the surface, the styles and the laid-out page.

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

## Tests

`cargo test -p feather-viewer --target-dir target/viewer`: a server inside the
test serves pages that exercise each step (an ISO-8859-2 page with a base
address, XHTML against the same bytes sent as HTML, malformed XML, imports
that go in circles, fonts split by `unicode-range`, pictures named several
ways, `data:` addresses), and `tests/files.rs` does the same for a site in a
folder on disk, with the refusals. `feather-reftest load` (see `crates/reftest`) runs
the loader over all 7,768 pages of the CSS2 reference tests.

## Not done

- `@font-face` inside `@media`, `@supports` or `@layer` blocks; `local()` sources.
- Resizing the window fetches the page's pictures again.
- Cookies, caching, `<meta http-equiv=refresh>`, frames.
- A late `<meta charset>` (beyond the part of the page that is scanned) does
  not restart the parse.
