# Third-Party Notices & Attributions

Feather Browser includes or builds upon the following third-party open-source
software and curated filter lists. All respective copyrights and licenses remain
the property of their authors.

---

## Built-in Ad & Tracker Blocklist (`assets/blocklist.txt`)

Built by `tools/build-blocklist.py` from Feather's own domain list and **Anudeep's
Blacklist** (`https://github.com/anudeepND/blacklist`), which is used under this
license:

```text
MIT License

Copyright (c) 2018 Anudeep ND <anudeep@protonmail.com>

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
```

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
