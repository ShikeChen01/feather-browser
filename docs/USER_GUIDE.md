# Feather Browser User Guide

Welcome to **Feather Browser** — a fast, lightweight Windows web browser built so open tabs do not consume gigabytes of RAM.

---

## 1. Installing & Updating Feather Browser

### Option A: Native Windows Installer (Recommended)
1. Download **`FeatherSetup.exe`** from the release page (about **5.7 MiB**).
2. Double-click **`FeatherSetup.exe`** — no administrator privileges (UAC) are required.
3. Choose your default engine:
   - **Feather Rust Engine (Recommended):** Feather's own sandboxed pure-Rust web engine using a fraction of Chrome's RAM (~15–25 MiB per tab).
   - **Windows WebView2 Engine:** Chromium-based compatibility mode with Feather's tracker blocker and automatic background tab freezing/unloading.
4. Feather installs into `%LOCALAPPDATA%\Programs\Feather`, creates Start Menu and Desktop shortcuts, and registers in **Windows Settings → Apps → Installed apps**.

### Automatic Updates & Clean Reinstall
Whenever you run a newer (or fresh) `FeatherSetup.exe`:
- Setup automatically checks both your installed version (`DisplayVersion`) and the actual on-disk SHA-256 checksums of `feather.exe` and `feather-viewer.exe`.
- If an **older**, **mismatched**, or **incomplete** installation is detected, Setup automatically:
  1. Closes any running Feather windows cleanly (flushing your settings and session).
  2. Removes older or mismatched binaries (including from any previous install folder).
  3. Reinstalls fresh SHA-256-verified binaries, refreshes shortcuts, and upgrades legacy defaults while keeping your custom settings intact.

#### Command-Line Setup Options (for Automation)
```powershell
FeatherSetup.exe --check                 # Inspect installed version & integrity without changing files
FeatherSetup.exe --silent                # Silent install (or auto-reinstall if older/wrong build detected)
FeatherSetup.exe --silent --force        # Force clean reinstall even when already up to date
FeatherSetup.exe --silent --engine webview2
FeatherSetup.exe --uninstall --silent    # Silent clean uninstall
```

### Option B: Portable Bundle (`Feather-win64.zip`)
1. Unzip `Feather-win64.zip` anywhere on your PC (keep `feather.exe` and `feather-viewer.exe` in the same folder).
2. Run **`feather.exe`** (or **`Feather (Rust Engine).cmd`**).
3. Optional: set the environment variable `FEATHER_DATA_DIR` to a folder next to `feather.exe` for a completely self-contained portable profile.

### Verifying Downloads
Verify downloaded files against `SHA256SUMS.txt` in PowerShell:
```powershell
Get-FileHash .\FeatherSetup.exe -Algorithm SHA256
Get-FileHash .\Feather-win64.zip -Algorithm SHA256
```

---

## 2. Navigating the Interface

| Control | What It Does |
| --- | --- |
| **Tab strip** | Click `+` for a new tab, middle-click a tab to close it. Frozen tabs show `zz`; unloaded tabs show `off` (click to reload). |
| **Address / Search bar** | Type a web address (`example.com`) or any search query (searches with **DuckDuckGo** by default). |
| **Shield icon** | Green when built-in ad & tracker blocking is active. Click to toggle on/off. |
| **Engine pill (`Rust` / `WebView2`)** | Shows which rendering engine is active in the current window. |
| **Memory pill (`112 MB`)** | Live private RAM across the entire browser process tree. **Click it anytime to unload all background tabs immediately** and reclaim memory. |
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

## 4. Choosing Between Rust Engine & WebView2 Mode

| Use Case | Recommended Mode | Why |
| --- | --- | --- |
| Everyday research, news, docs, Wikipedia, GitHub, Hacker News, LinkedIn, DuckDuckGo, multi-tab work | **Feather Rust Engine** (Default) | Uses **3x–6x less RAM** than Chrome across 5–10 live tabs while isolating every tab in a Windows AppContainer + ACG sandbox. |
| Video streaming (YouTube playback, Twitch), Google Docs/Meet, complex SPAs, or sites showing anti-bot checks (e.g. Google `/sorry`) | **WebView2 Compatibility Mode** | Full Chromium rendering compatibility while still benefiting from Feather's tracker blocker, automatic 30 s tab freezing, and tab unloading. |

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

1. Open **Windows Settings → Apps → Installed apps**, find **Feather Browser**, and click **Uninstall** — or run `%LOCALAPPDATA%\Programs\Feather\uninstall.exe --uninstall`.
2. Feather automatically closes any running Feather windows, removes the binaries, Start Menu/Desktop shortcuts, and registry entry.
3. Your user settings folder (`%LOCALAPPDATA%\Feather`) is preserved unless you delete it manually.
