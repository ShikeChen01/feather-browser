# Feather Browser User Guide

Welcome to **Feather Browser** — a fast, lightweight Windows web browser built so open tabs do not consume gigabytes of RAM.

---

## 1. Choosing & Installing Feather Browser (v0.2.0)

Feather Browser ships in **two standalone editions** — you can install either one, or **both side-by-side** (they use separate folders, separate shortcuts, and separate Windows Installed Apps entries):

| Edition | Installer / Portable ZIP | Default Install Folder | Best For |
| --- | --- | --- | --- |
| **Feather Browser Lite** | `FeatherLiteSetup.exe` (~5.8 MiB) / `FeatherLite-win64.zip` | `%LOCALAPPDATA%\Programs\Feather Lite` | **Ultra-low RAM** (**25 MiB** 1-tab, **178 MiB** 10-tab, **0 WebView2 processes**, Kernel ACG sandbox). Ideal for research, documentation, GitHub, Wikipedia, news, and low-RAM laptops. |
| **Feather Browser Full** | `FeatherFullSetup.exe` (~5.8 MiB) / `FeatherFull-win64.zip` | `%LOCALAPPDATA%\Programs\Feather Full` | **100% web compatibility** (YouTube 4K, Netflix/Spotify DRM, Figma, Google Docs/Meet, LinkedIn) via Windows WebView2 + Feather's tracker blocker, automatic 30 s tab freezing (`zz`), and 1-click unload (`off`). |

### Option A: Native Windows Installer (Recommended)
1. Download **`FeatherLiteSetup.exe`** and/or **`FeatherFullSetup.exe`** from the release page (~5.8 MiB each).
2. Double-click the installer — no administrator privileges (UAC) are required.
3. Setup installs cleanly into its edition folder, creates Start Menu and Desktop shortcuts (**Feather Browser Lite** / **Feather Browser Full**), and registers independently in **Windows Settings → Apps → Installed apps**.

### Automatic Updates & Clean Reinstall
Whenever you run a newer (or fresh) `FeatherLiteSetup.exe` or `FeatherFullSetup.exe`:
- Setup automatically checks both that edition's installed version (`DisplayVersion`) and the actual on-disk SHA-256 checksums of `feather.exe` and `feather-viewer.exe`.
- If an **older**, **mismatched**, or **incomplete** installation is detected, Setup automatically:
  1. Closes only running Feather windows belonging to that edition (flushing your settings and session).
  2. Removes older or mismatched binaries (including from any previous install folder).
  3. Reinstalls fresh SHA-256-verified binaries, refreshes shortcuts, and upgrades legacy defaults while keeping your custom settings intact.

#### Command-Line Setup Options (for Automation)
```powershell
FeatherLiteSetup.exe --check                 # Inspect installed version & integrity without changing files
FeatherLiteSetup.exe --silent                # Silent install (or auto-reinstall if older/wrong build detected)
FeatherLiteSetup.exe --silent --force        # Force clean reinstall even when already up to date
FeatherLiteSetup.exe --uninstall --silent    # Silent clean uninstall
# All flags work identically for FeatherFullSetup.exe
```

### Option B: Portable Bundles (`FeatherLite-win64.zip` / `FeatherFull-win64.zip`)
1. Unzip the archive anywhere on your PC (keep `feather.exe` and `feather-viewer.exe` in the same folder).
2. Run **`Feather Lite.cmd`** (launches with `--engine feather --native-ui`) or **`Feather Full.cmd`** (launches with `--engine webview2`).
3. Optional: set the environment variable `FEATHER_DATA_DIR` to a folder next to `feather.exe` for a completely self-contained portable profile.

### Verifying Downloads
Verify downloaded files against `SHA256SUMS.txt` in PowerShell:
```powershell
Get-FileHash .\FeatherLiteSetup.exe -Algorithm SHA256
Get-FileHash .\FeatherFullSetup.exe -Algorithm SHA256
Get-FileHash .\FeatherLite-win64.zip -Algorithm SHA256
Get-FileHash .\FeatherFull-win64.zip -Algorithm SHA256
```

---

## 2. Navigating the Interface

| Control | What It Does |
| --- | --- |
| **Tab strip** | Click `+` for a new tab, middle-click a tab to close it. Frozen tabs show `zz`; unloaded tabs show `off` (click to reload). |
| **Address / Search bar** | Type a web address (`example.com`) or any search query (searches with **DuckDuckGo** by default). |
| **Shield icon** | Green when built-in ad & tracker blocking is active. Click to toggle on/off. |
| **Engine pill (`Rust Lite` / `Compat`)** | Shows which edition / rendering engine is active in the current window. |
| **Memory pill (`25 MB` / `112 MB`)** | Live private RAM across the entire browser process tree. **Click it anytime to unload all background tabs immediately** and reclaim memory (`off` badge). |
| **`⚙` Settings button** | Opens the built-in Settings drawer — no config file editing required. |

---

## 3. Built-In Settings (`⚙`)

Click the **`⚙`** icon at the far right of the toolbar to customize Feather:

- **Search Engine:** Pick **DuckDuckGo** (default, fast & privacy-friendly), **Bing**, **Google**, **Brave Search**, **Startpage**, or enter any custom URL template containing `{}` (for example `https://kagi.com/search?q={}`).
- **Rendering Engine:**
  - **Feather Rust Engine (Default):** Sandboxed pure-Rust engine for ultra-low memory usage and fast everyday browsing.
  - **WebView2 Compatibility Mode:** One-click switch to Microsoft's Chromium-based WebView2 engine for heavy web apps or streaming video sites (applies on next launch or new window).
- **Privacy & Session:** Toggle **Block ads & trackers** and **Restore previous tabs on startup**.
- **Memory Management Presets:** Choose **Balanced** (default: freeze after 30 s, unload after 10 min, 1,200 MB budget), **Aggressive**, or **Relaxed**, or click **Reset to Defaults**.

---

## 4. Choosing Between Feather Lite & Feather Full

| Use Case | Recommended Edition | Why |
| --- | --- | --- |
| Everyday research, news, docs, Wikipedia, GitHub, Hacker News, LinkedIn, DuckDuckGo, multi-tab work on 4–8 GB laptops | **Feather Browser Lite** (`FeatherLiteSetup.exe`) | Uses **5.8x–26.2x less RAM** than Chrome (**25 MiB** 1-tab, **178 MiB** 10-tab, **0 WebView2 processes**) while isolating every tab in a Windows AppContainer + Kernel ACG sandbox. |
| Video streaming (YouTube 4K playback, Twitch, Netflix/Spotify DRM), Figma, WebGL apps, Google Docs/Meet, or anti-bot-gated sites | **Feather Browser Full** (`FeatherFullSetup.exe`) | **100% Chromium rendering compatibility** while still cutting Chrome's RAM by **1.5x–4.4x** through Feather's tracker blocker, automatic 30 s tab freezing (`zz`), and 1-click background unload (`off`). |

---

## 5. Keyboard & Mouse Shortcuts

| Shortcut | Action |
| --- | --- |
| `Ctrl+T` | Open a new tab |
| `Ctrl+W` or **Middle-click tab** | Close current tab |
| `Ctrl+Shift+T` | Reopen last closed tab |
| `Ctrl+Tab` / `Ctrl+Shift+Tab` | Switch to next / previous tab |
| `Ctrl+1` … `Ctrl+8` / `Ctrl+9` | Jump to tab 1–8 / last tab |
| `Ctrl+L`, `Alt+D`, `F6` | Focus the address & search bar |
| `F5` / `Ctrl+R` | Reload current page |
| `Alt+Left` / `Alt+Right` | Navigate Back / Forward |
| `Esc` | Stop loading |
| `F11` | Toggle fullscreen |

---

## 6. Profile Data & Custom Blocklists

Your configuration and profile live in `%LOCALAPPDATA%\Feather\`:
- `config.json` — Settings saved by the `⚙` drawer (also human-editable JSON).
- `session.json` & `window.json` — Open tabs and last window size/position.
- `feather-profile/` — On-disk cookies, HTTP cache, and `localStorage` for the Rust engine.
- `blocklist.txt` *(optional)* — Add extra ad/tracker domains here (one domain per line or standard hosts-file format) to extend Feather's built-in blocklist.

---

## 7. Uninstalling

1. Open **Windows Settings → Apps → Installed apps**, find **Feather Browser Lite** or **Feather Browser Full**, and click **Uninstall** — or run `%LOCALAPPDATA%\Programs\Feather Lite\uninstall.exe --uninstall` (or `Feather Full\uninstall.exe --uninstall`).
2. Feather automatically closes any running windows of that edition, removes its binaries, Start Menu/Desktop shortcuts, and registry entry (leaving the other edition untouched if both are installed).
3. Your user settings folder (`%LOCALAPPDATA%\Feather`) is preserved unless you delete it manually.
