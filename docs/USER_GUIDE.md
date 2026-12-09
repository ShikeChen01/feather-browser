# Feather Browser — User Guide

Are you tired of Chrome eating your RAM? Feather gives you a clean, fast Windows browser that stays out of your way and keeps your memory free.

---

## 1. Install or Run Portable

### Installer (Recommended)
1. **[Download `FeatherSetup.exe` (5.8 MB)](https://github.com/ShikeChen01/feather-browser/releases/latest/download/FeatherSetup.exe)** — clicks straight into a download; no admin password required.
2. Double-click `FeatherSetup.exe` and click **Install Feather Browser**.
   - *Note:* If Chrome says *"isn't commonly downloaded"* click **Keep**; if Windows SmartScreen pops up, click **More info → Run anyway** (Feather is an indie open-source build without a paid code-signing cert yet).
3. Updating later? Just run the newer `FeatherSetup.exe` — it detects your older version automatically, closes running Feather windows, replaces the binaries, and keeps all your bookmarks and settings.

### Portable ZIP (No Install)
1. **[Download `Feather-win64.zip` (6.1 MB)](https://github.com/ShikeChen01/feather-browser/releases/latest/download/Feather-win64.zip)** and unzip it anywhere.
2. Double-click **`feather.exe`** (or `Feather Browser.cmd`).
3. Optional: set `FEATHER_DATA_DIR` to store your profile inside the same folder.

### Silent Setup Commands (Optional)
```powershell
FeatherSetup.exe --check                 # Check installed version & file integrity
FeatherSetup.exe --silent                # Silent install or upgrade
FeatherSetup.exe --uninstall --silent    # Silent uninstall
```

---

## 2. Using Feather Day-to-Day

- **Tab bar:** Click `+` for a new tab (2.7 MB native Start Page). Middle-click any tab to close it.
  - `zz` means the background tab is **frozen** (zero CPU, instant resume).
  - `off` means the tab is **unloaded** (zero RAM; click it to reload right back to your scroll position).
- **Address bar:** Type a website or search query — bookmarks and past pages autocomplete as you type. Click **`☆` / `★`** (or press `Ctrl+D`) to bookmark a page.
- **Shield button:** Green when the 4,805-domain ad & tracker blocker is on (shows how many ads were blocked on the current tab). Click to pause or resume.
- **Memory pill (e.g., `167 MB`):** Shows Feather's live RAM across all processes. **Click it anytime to immediately sleep all background tabs** and free up memory.
- **Settings (`⚙`):** Pick your search engine (DuckDuckGo, Google, Bing, Brave, Startpage, or custom), toggle ad blocking or session restore, and switch between Balanced / Aggressive / Relaxed memory presets.

---

## 3. Shortcuts

| Shortcut | Action |
| --- | --- |
| `Ctrl+T` / `Ctrl+W` / `Ctrl+Shift+T` | New tab / close tab / reopen closed tab |
| `Ctrl+Tab` / `Ctrl+1`–`9` | Switch tabs |
| `Ctrl+L` or `Alt+D` | Jump to address bar |
| `Ctrl+D` | Bookmark current page |
| `Ctrl+F` | Find on page |
| `Ctrl+=` / `Ctrl+-` / `Ctrl+0` | Zoom in / out / reset |
| `F5`, `Alt+Left` / `Alt+Right` | Reload, Back, Forward |
| `F11` / `F12` / `Ctrl+P` | Fullscreen / DevTools / Print |

---

## 4. Profile & Uninstalling

- **Your data:** Stored in `%LOCALAPPDATA%\Feather\` (`config.json`, `bookmarks.json`, `history.json`, `session.json`, `profile/`). You can add extra blocked domains in `blocklist.txt` (one domain per line).
- **Unpacked extensions (experimental):** Drop unpacked Chrome extension folders in `%LOCALAPPDATA%\Feather\extensions\`. Background/content-script extensions work, though Chrome Web Store installs and toolbar popups aren't supported yet.
- **Uninstall:** Open **Windows Settings → Apps → Installed apps → Feather Browser → Uninstall**. Your profile folder is kept safe unless you delete it manually.
