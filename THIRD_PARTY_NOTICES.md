# Third-Party Notices & Attributions

Feather Browser includes or builds upon the following third-party open-source
software and curated filter lists. All respective copyrights and licenses remain
the property of their authors.

---

## Built-in Ad & Tracker Blocklist (`assets/blocklist.txt`)

- **Peter Lowe's Ad and Tracking Server List** (`https://pgl.yoyo.org/adservers/`)
  Used with attribution; compiled, deduplicated, and parent-pruned into
  `assets/blocklist.txt`.
- **Disconnect.me Simple Ad List** (`https://disconnect.me/trackerprotection`)
  Curated advertising domain list used alongside Feather's built-in baseline.

## Windows Runtime & Shell Dependencies

- **tao** (`https://github.com/tauri-apps/tao`) — Apache-2.0
- **wry** (`https://github.com/tauri-apps/wry`) — MIT / Apache-2.0
- **webview2-com** (`https://github.com/wravery/webview2-rs`) — MIT / Apache-2.0
- **windows-rs** (`https://github.com/microsoft/windows-rs`) — MIT / Apache-2.0
- **serde** / **serde_json** (`https://serde.rs`) — MIT / Apache-2.0
- **cc** (`https://github.com/rust-lang/cc-rs`) — MIT / Apache-2.0

## Microsoft Edge WebView2 Runtime (OS Component)

Feather's Windows Compatibility Host (`--engine webview2`) uses the Microsoft Edge WebView2
Runtime provided by Windows 10/11 (not redistributed inside Feather's binaries).
Feather's Pure-Rust Engine (`--engine feather`) runs exclusively on
Feather's clean-room Rust engine and spawns zero WebView2 processes.
