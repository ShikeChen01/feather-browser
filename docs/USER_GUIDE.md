# Feather Browser User Guide

Welcome to **Feather Browser** — an ultra-light, fast Windows web browser with **100% modern web compatibility** built so open tabs never eat your RAM.

---

## 1. Downloading & Installing Feather Browser

### Option A: Native Windows Installer (Recommended)
1. **[Download `FeatherSetup.exe` (5.83 MiB)](https://github.com/ShikeChen01/feather-browser/releases/latest/download/FeatherSetup.exe)** — per-user install, **no administrator privileges (UAC) required**.
2. Double-click `FeatherSetup.exe` and click **Install Feather Browser**.
3. Setup checks that the Microsoft Edge WebView2 Runtime is available (preinstalled on Windows 11 and updated Windows 10), installs into `%LOCALAPPDATA%\Programs\Feather`, creates Start Menu & Desktop shortcuts, and registers cleanly in **Windows Settings → Apps → Installed apps**.

### Automatic Updates & Clean Reinstall
Whenever you run a newer (or fresh) `FeatherSetup.exe`:
- Setup automatically inspects both your installed version (`DisplayVersion`) and the actual on-disk SHA-256 checksums of `feather.exe` and `feather-viewer.exe`.
- If an **older**, **mismatched**, or **incomplete** installation is detected, Setup automatically closes running Feather windows cleanly, removes stale files, installs fresh SHA-256-verified binaries, and preserves your profile, bookmarks, and custom settings.

#### Silent / Automated Setup Commands
```powershell
FeatherSetup.exe --check                 # Inspect installed version & integrity without modifying files
FeatherSetup.exe --silent                # Silent install (or auto-reinstall older/corrupted builds)
FeatherSetup.exe --silent --force        # Force clean reinstall even when already up to date
FeatherSetup.exe --uninstall --silent    # Silent clean uninstall
```

### Option B: Portable Bundle (`Feather-win64.zip`)
1. **[Download `Feather-win64.zip` (6.05 MiB)](https://github.com/ShikeChen01/feather-browser/releases/latest/download/Feather-win64.zip)** and unzip anywhere on your PC.
2. Double-click **`feather.exe`** (or **`Feather Browser.cmd`**).
3. Optional: set the environment variable `FEATHER_DATA_DIR` to a folder beside `feather.exe` for a completely self-contained portable profile.

### Verifying Downloads
Verify your downloads against **[`SHA256SUMS.txt`](https://github.com/ShikeChen01/feather-browser/releases/latest/download/SHA256SUMS.txt)** in PowerShell:
```powershell
Get-FileHash .\FeatherSetup.exe -Algorithm SHA256
Get-FileHash .\Feather-win64.zip -Algorithm SHA256
```

---

## 2. Navigating the Interface

| Control | What It Does |
| --- | --- |
| **Tab strip** | Click `+` for a new tab (instant 2.7 MiB Start Page), middle-click any tab to close it. Frozen tabs show `zz`; hibernated/unloaded tabs show `off` (click to reload with your saved scroll position restored). |
| **Address / Search bar** | Type a web address (`example.com`) or any search query. Inline autocomplete suggests matching bookmarks and visited URLs as you type. |
| **Bookmark star (`☆` / `★`)** | Click the star inside the address bar (or press `Ctrl+D`) to save or remove the current page from your bookmarks. |
| **Shield pill (`Shield` / `Ads N`)** | Green when the built-in 4,805-domain ad & tracker blocker is active and shows blocked count per tab. Click to toggle on/off. |
| **Memory pill (`78 MB`, `167 MB`)** | Live private RAM across Feather's entire OS process tree. **Click it anytime to hibernate all background tabs immediately** (preserving scroll position) and reclaim memory. |
| **`⚙` Settings button** | Opens the native Settings popover — change search engine, tracker blocking, session restore, and memory saving presets without editing files. |

---

## 3. Built-In Settings (`⚙`)

Click the **`⚙`** icon at the far right of the toolbar to customize Feather:
- **Search Engine:** Pick **DuckDuckGo** (default), **Bing**, **Google**, **Brave Search**, **Startpage**, or any custom URL containing `{}` (e.g., `https://kagi.com/search?q={}`).
- **Privacy & Session:** Toggle **Block ads & trackers** (4,805 curated domains) and **Restore previous tabs on startup** (restored tabs stay unloaded at 0 MB until clicked).
- **Memory Management Presets:** Choose **Balanced** (default: freeze after 30 s, unload after 10 min, 1,200 MB budget), **Aggressive**, or **Relaxed**, or click **Reset to Defaults**.

---

## 4. Keyboard & Mouse Shortcuts

| Shortcut | Action |
| --- | --- |
| `Ctrl+T` | Open a new tab |
| `Ctrl+W` or **Middle-click tab** | Close current tab |
| `Ctrl+Shift+T` | Reopen last closed tab |
| `Ctrl+Tab` / `Ctrl+Shift+Tab` | Switch to next / previous tab |
| `Ctrl+1` … `Ctrl+8` / `Ctrl+9` | Jump to tab 1–8 / last tab |
| `Ctrl+L`, `Alt+D`, `F6` | Focus address & search bar |
| `Ctrl+D` | Bookmark / unbookmark current page (`☆` / `★`) |
| `Ctrl+F` | Find in page |
| `Ctrl+=` / `Ctrl+-` / `Ctrl+0` / `Ctrl` + wheel | Zoom in / out / reset to 100% |
| `F5` / `Ctrl+R` | Reload current page |
| `Alt+Left` / `Alt+Right` | Navigate Back / Forward |
| `Esc` | Stop loading / close popover |
| `F11` / `F12` / `Ctrl+P` | Toggle fullscreen / Developer Tools / Print |

---

## 5. Profile Data, Extensions & Custom Blocklists

Profile files live in `%LOCALAPPDATA%\Feather\`:
- `config.json` — Settings saved by the `⚙` Settings popover (human-editable JSON).
- `bookmarks.json` & `history.json` — Saved bookmarks (`Ctrl+D`) and visited URL autocomplete history.
- `session.json` & `window.json` — Open tabs and last window size/position.
- `profile/` — Cookies, HTTP cache, and site storage.
- `blocklist.txt` *(optional)* — Add extra ad/tracker domains (one domain per line or hosts-file format) to extend Feather's built-in 4,805-domain blocklist.
- `extensions/` *(optional)* — Drop unpacked Chrome extension folders here (one subfolder per extension).

---

## 6. Uninstalling

1. Open **Windows Settings → Apps → Installed apps**, find **Feather Browser**, and click **Uninstall** — or run `%LOCALAPPDATA%\Programs\Feather\uninstall.exe --uninstall`.
2. Feather automatically closes any running Feather windows, removes binaries, Start Menu & Desktop shortcuts, and its Installed Apps registration.
3. Your user profile folder (`%LOCALAPPDATA%\Feather`) is preserved unless you delete it manually.
