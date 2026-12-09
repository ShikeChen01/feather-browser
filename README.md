# Feather Browser

**Are you tired of Chrome eating your RAM? I am.**

Feather is a lightweight Windows browser that loads the exact same websites as Chrome (YouTube, Google, GitHub, LinkedIn, Figma, Netflix) while using **2x to 20x less memory**.

[![Download Feather Browser for Windows](https://img.shields.io/badge/Download_FeatherSetup.exe-Windows_10%2F11_(5.8_MB)-0f766e?style=for-the-badge&logo=windows)](https://github.com/ShikeChen01/feather-browser/releases/latest/download/FeatherSetup.exe)
[![Portable ZIP](https://img.shields.io/badge/Portable_ZIP-6.1_MB-1e293b?style=for-the-badge)](https://github.com/ShikeChen01/feather-browser/releases/latest/download/Feather-win64.zip)
[![License: MIT](https://img.shields.io/badge/License-MIT-334155?style=for-the-badge)](LICENSE)

[![Feather Browser vs Google Chrome — 15-Second Demo (click for 1080p MP4)](docs/benchmarks/feather-vs-chrome-preview.gif)](https://github.com/ShikeChen01/feather-browser/releases/latest/download/feather-vs-chrome-15s-demo.mp4)

*15-second side-by-side demo ([1080p MP4](https://github.com/ShikeChen01/feather-browser/releases/latest/download/feather-vs-chrome-15s-demo.mp4)) · [Full 78s uncut recording](https://github.com/ShikeChen01/feather-browser/releases/latest/download/feather-vs-chrome-demo.mp4)*

---

## Download (Windows 10 / 11)

Click to download directly — no admin password needed:

- **[Download FeatherSetup.exe (Installer — 5.8 MB, Recommended)](https://github.com/ShikeChen01/feather-browser/releases/latest/download/FeatherSetup.exe)**
- **[Download Feather-win64.zip (Portable — 6.1 MB)](https://github.com/ShikeChen01/feather-browser/releases/latest/download/Feather-win64.zip)**
- [Checksums (`SHA256SUMS.txt`)](https://github.com/ShikeChen01/feather-browser/releases/latest/download/SHA256SUMS.txt) · [All Releases](https://github.com/ShikeChen01/feather-browser/releases)

Double-click **`FeatherSetup.exe`** to install (and uninstall anytime from Windows **Installed apps**). Because this is an indie open-source app without a paid signing certificate yet, Chrome or Windows SmartScreen may ask you to click **Keep** / **More info → Run anyway** on the first run.

---

## Real Numbers (10 Everyday Websites vs Chrome)

Same 10 live sites (**DuckDuckGo, Wikipedia, GitHub, LinkedIn, Python.org, Rust-lang, Hacker News, MDN, BBC News, YouTube**), measured across the full Windows process tree (zero extensions in Chrome):

| What's Open | Feather Browser | Google Chrome 158 | Memory Saved |
| --- | ---: | ---: | ---: |
| **Start Page (empty)** | **2.7 MB** | ~140 MB | **~50x less** |
| **1 Tab** (DuckDuckGo) | **78.5 MB** | 166.6 MB | **2.1x less (-53%)** |
| **5 Tabs Open** | **224.5 MB** | 723.4 MB | **3.2x less (-69%)** |
| **10 Tabs Open (browsing)** | **197.5 MB** | 1,407.2 MB | **7.1x less (-86%)** |
| **10 Tabs Idle (+35 s)** | **107.4 MB** | 1,283.3 MB | **11.9x less (-92%)** |
| **1-Click Sleep Background Tabs** | **63.1 MB** | 1,284.1 MB | **20.3x less (-95%)** |

![Feather Browser vs Google Chrome RAM comparison](docs/benchmarks/ram-comparison-bars.png)

---

## How It Keeps RAM Low

- **Instant 2.7 MB Start Page:** The toolbar and Start Page are pure native Windows UI, so zero browser engine processes start until you actually open a site.
- **Built-In Ad & Tracker Blocker:** Blocks 4,805 ad and tracking domains in C++ before they load — stopping ad iframes from spawning dozens of extra background processes.
- **Auto-Sleeping Tabs:** Background tabs quiet down right away, freeze after 30 seconds (`zz`), and never touch tabs playing audio.
- **1-Click RAM Cleanup:** Click the memory number in the toolbar anytime to unload background tabs (`off`) and reclaim RAM immediately — Feather saves your scroll spot and puts you right back where you left off when you click the tab again.
- **100% Site Compatibility:** Powered by a memory-tuned Windows WebView2 runtime, so modern web apps, video, and DRM work out of the box.

## Everyday Features & Honest Trade-Offs

- **Included:** Bookmarks (`Ctrl+D`), address-bar history autocomplete, built-in `⚙` Settings (search engine, ad-blocker toggle, memory presets), single-instance link opening, and standard browser shortcuts (`Ctrl+T/W/L/D/F/Shift+T`, middle-click to close).
- **Not included yet:** No cloud sync, no Chrome Web Store 1-click extensions (experimental unpacked extensions only, no toolbar popups yet), and Windows only.

## Docs & Source

- **[User Guide](docs/USER_GUIDE.md)** — Install, settings, shortcuts, uninstall
- **[Benchmarks & Video](docs/BENCHMARKS.md)** — Full charts, stills, and raw telemetry
- **[Architecture](docs/ARCHITECTURE.md)** — How Feather is built under the hood
- **[Developer Guide](docs/DEVELOPER.md)** — Build from source (`.\tools\pack-release.ps1 -Build`)

MIT License — see [`LICENSE`](LICENSE) and [`THIRD_PARTY_NOTICES.md`](THIRD_PARTY_NOTICES.md).
