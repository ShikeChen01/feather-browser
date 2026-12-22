# Third-Party Notices & Attributions

Feather Browser includes or builds upon the following third-party open-source
software and curated filter lists. All respective copyrights and licenses remain
the property of their authors.

---

## Built-in Ad & Tracker Blocklist (`assets/blocklist.txt`)

- **Peter Lowe's Ad and Tracking Server List** (`https://pgl.yoyo.org/adservers/`)
  License: McRae General Public License (`https://pgl.yoyo.org/license/`), which
  forbids redistribution or use that makes money. Compiled, deduplicated, and
  parent-pruned into `assets/blocklist.txt`.
- **Disconnect.me Simple Ad List** (`https://disconnect.me/trackerprotection`)
  License: GPLv3 (stated in `simple_ad.txt`). Compiled into `assets/blocklist.txt`.

These lists keep their own licenses. Feather's MIT license covers its code, not
`assets/blocklist.txt`.

## Linux & macOS Dependencies

- **signal-hook** (`https://github.com/vorner/signal-hook`) — MIT / Apache-2.0
- **serde_json** (`https://github.com/serde-rs/json`) — MIT / Apache-2.0

## Windows Runtime & Shell Dependencies

- **tao** (`https://github.com/tauri-apps/tao`) — Apache-2.0
- **wry** (`https://github.com/tauri-apps/wry`) — MIT / Apache-2.0
- **webview2-com** (`https://github.com/wravery/webview2-rs`) — MIT / Apache-2.0
- **windows-rs** (`https://github.com/microsoft/windows-rs`) — MIT / Apache-2.0
- **serde** / **serde_json** (`https://serde.rs`) — MIT / Apache-2.0
- **cc** (`https://github.com/rust-lang/cc-rs`) — MIT / Apache-2.0

## Microsoft Edge WebView2 Runtime (OS Component)

On Windows, Feather uses the Microsoft Edge WebView2 Runtime provided by
Windows 10/11. It is not redistributed inside Feather's binaries.
