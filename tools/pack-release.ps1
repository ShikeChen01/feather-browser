<#
.SYNOPSIS
    Packages dual-edition Feather Browser v1.0.0 release artifacts into `dist\`:
      - dist\FeatherLite\            (portable Feather Lite folder: pure Rust, zero WebView2)
      - dist\FeatherLite-win64.zip   (portable Feather Lite ZIP archive)
      - dist\FeatherLiteSetup.exe    (native Windows LZMS installer/uninstaller for Feather Lite)
      - dist\FeatherFull\            (portable Feather Full folder: WebView2 + Blocker + Auto-Freeze + Rust Engine)
      - dist\FeatherFull-win64.zip   (portable Feather Full ZIP archive)
      - dist\FeatherFullSetup.exe    (native Windows LZMS installer/uninstaller for Feather Full)
      - dist\SHA256SUMS.txt          (GitHub Releases SHA-256 checksum manifest for all 4 archives)

.PARAMETER Build
    Rebuilds `feather-viewer.exe` and `feather.exe` in release mode before packaging.
    Omit `-Build` to package the already-built release binaries.

.PARAMETER OutDir
    Destination directory for packaged release artifacts (defaults to `<repo>\dist`).
#>
[CmdletBinding()]
param(
    [switch]$Build,
    [string]$OutDir = ""
)

Set-StrictMode -Version Latest
$ErrorActionPreference = "Stop"

$repoRoot = Split-Path -Parent $PSScriptRoot
if ([string]::IsNullOrWhiteSpace($OutDir)) {
    $OutDir = Join-Path $repoRoot "dist"
}

$lockPath = Join-Path $repoRoot "engine\target\.cargo_mutex.lock"
$shellExe = Join-Path $repoRoot "target\release\feather.exe"
$workerExe = Join-Path $repoRoot "engine\target\viewer\release\feather-viewer.exe"
$installerManifest = Join-Path $repoRoot "installer\Cargo.toml"
$installerLiteTargetDir = Join-Path $repoRoot "target\installer-lite"
$installerFullTargetDir = Join-Path $repoRoot "target\installer-full"

function Invoke-SerializedCargo {
    param(
        [Parameter(Mandatory = $true)]
        [string[]]$Arguments,
        [hashtable]$EnvVars = @{}
    )

    $lockDir = Split-Path -Parent $lockPath
    New-Item -ItemType Directory -Force -Path $lockDir | Out-Null

    $fs = $null
    while ($null -eq $fs) {
        try {
            $fs = [System.IO.File]::Open(
                $lockPath,
                [System.IO.FileMode]::OpenOrCreate,
                [System.IO.FileAccess]::ReadWrite,
                [System.IO.FileShare]::None
            )
        } catch {
            Start-Sleep -Milliseconds 500
        }
    }

    $savedEnv = @{}
    try {
        foreach ($key in $EnvVars.Keys) {
            $savedEnv[$key] = [Environment]::GetEnvironmentVariable($key, "Process")
            [Environment]::SetEnvironmentVariable($key, $EnvVars[$key], "Process")
        }

        Write-Host ">> cargo $($Arguments -join ' ')" -ForegroundColor Cyan
        & cargo @Arguments
        if ($LASTEXITCODE -ne 0) {
            throw "cargo failed with exit code $LASTEXITCODE"
        }
    } finally {
        foreach ($key in $savedEnv.Keys) {
            [Environment]::SetEnvironmentVariable($key, $savedEnv[$key], "Process")
        }
        $fs.Close()
        $fs.Dispose()
    }
}

function Reset-Directory {
    param(
        [Parameter(Mandatory = $true)]
        [string]$Path
    )
    if (Test-Path -LiteralPath $Path) {
        Remove-Item -LiteralPath $Path -Recurse -Force
    }
    New-Item -ItemType Directory -Force -Path $Path | Out-Null
}

function Build-EditionInstaller {
    param(
        [Parameter(Mandatory = $true)]
        [ValidateSet("lite", "full")]
        [string]$Edition,
        [Parameter(Mandatory = $true)]
        [string]$TargetDir,
        [Parameter(Mandatory = $true)]
        [string]$DestinationPath
    )

    Invoke-SerializedCargo -Arguments @(
        "build", "--release",
        "--manifest-path", $installerManifest,
        "--target-dir", $TargetDir,
        "-j", "1"
    ) -EnvVars @{
        "FEATHER_EDITION"        = $Edition
        "FEATHER_PAYLOAD_SHELL"  = $shellExe
        "FEATHER_PAYLOAD_WORKER" = $workerExe
    }

    $builtSetup = Join-Path $TargetDir "release\FeatherSetup.exe"
    if (-not (Test-Path -LiteralPath $builtSetup -PathType Leaf)) {
        throw "Installer binary for edition '$Edition' was not produced at $builtSetup"
    }
    Copy-Item -LiteralPath $builtSetup -Destination $DestinationPath -Force
}

if ($Build) {
    Write-Host "== Building release binaries (serialized, -j 1) ==" -ForegroundColor Yellow
    Invoke-SerializedCargo -Arguments @(
        "build", "--release",
        "--manifest-path", (Join-Path $repoRoot "engine\Cargo.toml"),
        "-p", "feather-viewer",
        "--target-dir", (Join-Path $repoRoot "engine\target\viewer"),
        "-j", "1"
    )
    Invoke-SerializedCargo -Arguments @(
        "build", "--release",
        "--manifest-path", (Join-Path $repoRoot "Cargo.toml"),
        "--target-dir", (Join-Path $repoRoot "target"),
        "-j", "1"
    )
}

if (-not (Test-Path -LiteralPath $shellExe -PathType Leaf)) {
    throw "Missing release shell binary: $shellExe (run with -Build or build release first)"
}
if (-not (Test-Path -LiteralPath $workerExe -PathType Leaf)) {
    throw "Missing release worker binary: $workerExe (run with -Build or build release first)"
}

New-Item -ItemType Directory -Force -Path $OutDir | Out-Null
$utf8NoBom = New-Object System.Text.UTF8Encoding($false)

# ---------------------------------------------------------------------------
# 1. Feather Browser Lite (Pure Rust, Zero WebView2)
# ---------------------------------------------------------------------------
$liteDir = Join-Path $OutDir "FeatherLite"
Write-Host "== Assembling Feather Lite portable bundle in $liteDir ==" -ForegroundColor Yellow
Reset-Directory -Path $liteDir

Copy-Item -LiteralPath $shellExe -Destination (Join-Path $liteDir "feather.exe") -Force
Copy-Item -LiteralPath $workerExe -Destination (Join-Path $liteDir "feather-viewer.exe") -Force

$liteLauncher = "@echo off`r`nstart `"`" `"%~dp0feather.exe`" --engine feather --native-ui %*`r`n"
[System.IO.File]::WriteAllText((Join-Path $liteDir "Feather Lite (Pure Rust).cmd"), $liteLauncher, $utf8NoBom)

$liteReadme = @"
Feather Browser Lite (Windows x64 Portable Bundle)
==================================================
Pure Rust Engine | Zero WebView2 | Native Win32 Toolbar (~25 MiB/tab)

Quick Start
-----------
- Double-click "Feather Lite (Pure Rust).cmd" to launch with Feather's
  sandboxed pure-Rust browser engine and native Win32 toolbar (zero WebView2
  processes, AppContainer + Low-IL + ACG + Job Object memory cap).
- Keep "feather.exe" and "feather-viewer.exe" in the same folder: Feather
  automatically discovers the sibling content worker executable.
- Prefer a guided install with Start Menu / Desktop shortcuts, automatic
  older/wrong-version reinstall detection, and Windows Installed Apps
  uninstallation? Run FeatherLiteSetup.exe instead.
- Need 100% modern web compatibility (WebView2 + Tracker Blocker + Auto-Freeze)?
  Feather Browser Full can be installed side-by-side in its own folder without
  clobbering Feather Lite!

Command-Line Options
--------------------
  feather.exe --engine feather --native-ui [URL ...]
      Launch Feather Lite (pure-Rust engine + native Win32 toolbar).

  feather.exe --engine feather --webview-ui [URL ...]
      Launch pure-Rust engine with the HTML toolbar instead of native Win32 UI.

  feather.exe --remote-debugging-port <port>
      Expose the Chrome DevTools Protocol (CDP) endpoint on 127.0.0.1
      (pass 0 to bind an ephemeral loopback port).

  feather.exe --headless --remote-debugging-port 0 --close-after-ms <ms>
      Run headless for automated verification or scripting.

  feather.exe --worker-exe <path>
      Explicitly override the path to feather-viewer.exe.

Keyboard Shortcuts
------------------
  Ctrl+T              New tab
  Ctrl+W              Close current tab
  Ctrl+Shift+T        Reopen last closed tab
  Ctrl+L              Focus address bar
  Ctrl+Tab / Shift    Next / previous tab
  Ctrl+1..9           Jump to tab
  Alt+Left / Right    Back / Forward
  F5 / Ctrl+R         Reload
  Esc                 Stop loading
  F11                 Toggle fullscreen

Configuration & Memory Tips
---------------------------
- Settings live in: %LOCALAPPDATA%\Feather Lite\config.json
  (override with the FEATHER_DATA_DIR environment variable for a fully
  self-contained portable profile).
- Default search engine is DuckDuckGo HTML ("https://html.duckduckgo.com/html/?q={}").
- Tune "suspend_after_secs", "discard_after_secs", and "memory_budget_mb"
  to control how aggressively background tabs are frozen or unloaded.
"@
[System.IO.File]::WriteAllText((Join-Path $liteDir "README.txt"), $liteReadme, $utf8NoBom)

$liteZip = Join-Path $OutDir "FeatherLite-win64.zip"
Write-Host "== Creating portable archive $liteZip ==" -ForegroundColor Yellow
if (Test-Path -LiteralPath $liteZip) {
    Remove-Item -LiteralPath $liteZip -Force
}
Compress-Archive -Path $liteDir -DestinationPath $liteZip -Force

# ---------------------------------------------------------------------------
# 2. Feather Browser Full (100% Web Compatibility — WebView2 + Blocker + Auto-Freeze)
# ---------------------------------------------------------------------------
$fullDir = Join-Path $OutDir "FeatherFull"
Write-Host "== Assembling Feather Full portable bundle in $fullDir ==" -ForegroundColor Yellow
Reset-Directory -Path $fullDir

Copy-Item -LiteralPath $shellExe -Destination (Join-Path $fullDir "feather.exe") -Force
Copy-Item -LiteralPath $workerExe -Destination (Join-Path $fullDir "feather-viewer.exe") -Force

$fullWv2Launcher = "@echo off`r`nstart `"`" `"%~dp0feather.exe`" --engine webview2 --native-ui %*`r`n"
$fullRustLauncher = "@echo off`r`nstart `"`" `"%~dp0feather.exe`" --engine feather --native-ui %*`r`n"
[System.IO.File]::WriteAllText((Join-Path $fullDir "Feather Full (WebView2).cmd"), $fullWv2Launcher, $utf8NoBom)
[System.IO.File]::WriteAllText((Join-Path $fullDir "Feather (Rust Engine).cmd"), $fullRustLauncher, $utf8NoBom)

$fullReadme = @"
Feather Browser Full (Windows x64 Portable Bundle)
==================================================
100% Web Compatibility (WebView2 + Tracker Blocker + Auto-Freeze) + Sandboxed Rust Engine

Quick Start
-----------
- Double-click "Feather Full (WebView2).cmd" to launch with Windows WebView2
  for 100% modern web compatibility, paired with Feather's built-in tracker
  blocker and automatic background tab freezing/unloading.
- Double-click "Feather (Rust Engine).cmd" to launch with Feather's sandboxed
  pure-Rust browser engine (AppContainer + Low-IL + ACG + Job Object memory cap).
- Click the gear icon in the toolbar at any time to change your Search Engine
  (DuckDuckGo, Bing, Google, Brave, Startpage), toggle Tracker Blocking, tune
  Memory Management, or switch rendering engines.
- Keep "feather.exe" and "feather-viewer.exe" in the same folder: Feather
  automatically discovers the sibling content worker executable.
- Prefer a guided install with Start Menu / Desktop shortcuts, automatic
  older/wrong-version reinstall detection, and Windows Installed Apps
  uninstallation? Run FeatherFullSetup.exe instead.
- Feather Full and Feather Lite use separate install directories, shortcuts,
  and Windows Installed Apps entries, so both can be installed side-by-side.

Command-Line Options
--------------------
  feather.exe --engine webview2 [URL ...]
      Launch Feather Full with Windows WebView2 compatibility mode (default).

  feather.exe --engine feather [URL ...]
      Launch using Feather's sandboxed pure-Rust browser engine.

  feather.exe --engine feather --native-ui [URL ...]
      Launch pure-Rust engine with the zero-WebView2 native Win32 toolbar.

  feather.exe --remote-debugging-port <port>
      Expose the Chrome DevTools Protocol (CDP) endpoint on 127.0.0.1
      (pass 0 to bind an ephemeral loopback port).

  feather.exe --headless --remote-debugging-port 0 --close-after-ms <ms>
      Run headless for automated verification or scripting.

  feather.exe --worker-exe <path>
      Explicitly override the path to feather-viewer.exe.

Keyboard Shortcuts
------------------
  Ctrl+T              New tab
  Ctrl+W              Close current tab
  Ctrl+Shift+T        Reopen last closed tab
  Ctrl+L              Focus address bar
  Ctrl+Tab / Shift    Next / previous tab
  Ctrl+1..9           Jump to tab
  Alt+Left / Right    Back / Forward
  F5 / Ctrl+R         Reload
  Esc                 Stop loading
  F11                 Toggle fullscreen

Configuration & Memory Tips
---------------------------
- Settings live in: %LOCALAPPDATA%\Feather Lite\config.json
  (override with the FEATHER_DATA_DIR environment variable for a fully
  self-contained portable profile).
- Default search engine is DuckDuckGo HTML; change anytime from the toolbar
  gear icon or config.json.
- Tune "suspend_after_secs", "discard_after_secs", and "memory_budget_mb"
  to control how aggressively background tabs are frozen or unloaded.
"@
[System.IO.File]::WriteAllText((Join-Path $fullDir "README.txt"), $fullReadme, $utf8NoBom)

$fullZip = Join-Path $OutDir "FeatherFull-win64.zip"
Write-Host "== Creating portable archive $fullZip ==" -ForegroundColor Yellow
if (Test-Path -LiteralPath $fullZip) {
    Remove-Item -LiteralPath $fullZip -Force
}
Compress-Archive -Path $fullDir -DestinationPath $fullZip -Force

# ---------------------------------------------------------------------------
# 3. Native Windows LZMS Installers (both editions)
# ---------------------------------------------------------------------------
$liteSetupOut = Join-Path $OutDir "FeatherLiteSetup.exe"
Write-Host "== Building Feather Lite installer $liteSetupOut ==" -ForegroundColor Yellow
Build-EditionInstaller -Edition "lite" -TargetDir $installerLiteTargetDir -DestinationPath $liteSetupOut

$fullSetupOut = Join-Path $OutDir "FeatherFullSetup.exe"
Write-Host "== Building Feather Full installer $fullSetupOut ==" -ForegroundColor Yellow
Build-EditionInstaller -Edition "full" -TargetDir $installerFullTargetDir -DestinationPath $fullSetupOut

# ---------------------------------------------------------------------------
# 4. SHA-256 Release Checksums
# ---------------------------------------------------------------------------
$sumsPath = Join-Path $OutDir "SHA256SUMS.txt"
Write-Host "== Writing SHA-256 release checksums to $sumsPath ==" -ForegroundColor Yellow
$checksumFiles = @(
    $liteSetupOut,
    $liteZip,
    $fullSetupOut,
    $fullZip
)
$checksumLines = foreach ($file in $checksumFiles) {
    $hash = (Get-FileHash -LiteralPath $file -Algorithm SHA256).Hash.ToLowerInvariant()
    $name = [System.IO.Path]::GetFileName($file)
    "$hash  $name"
}
[System.IO.File]::WriteAllText($sumsPath, (($checksumLines -join "`n") + "`n"), $utf8NoBom)

# ---------------------------------------------------------------------------
# 5. Summary Table
# ---------------------------------------------------------------------------
Write-Host ""
Write-Host "== Release Artifacts Summary ==" -ForegroundColor Green
$artifacts = @(
    $liteSetupOut,
    $liteZip,
    $fullSetupOut,
    $fullZip,
    $sumsPath,
    (Join-Path $liteDir "feather.exe"),
    (Join-Path $liteDir "feather-viewer.exe"),
    (Join-Path $liteDir "Feather Lite (Pure Rust).cmd"),
    (Join-Path $liteDir "README.txt"),
    (Join-Path $fullDir "feather.exe"),
    (Join-Path $fullDir "feather-viewer.exe"),
    (Join-Path $fullDir "Feather Full (WebView2).cmd"),
    (Join-Path $fullDir "Feather (Rust Engine).cmd"),
    (Join-Path $fullDir "README.txt")
)

$repoPrefix = $repoRoot.TrimEnd('\') + '\'
$rows = foreach ($file in $artifacts) {
    $item = Get-Item -LiteralPath $file
    $hash = (Get-FileHash -LiteralPath $file -Algorithm SHA256).Hash
    $rel = if ($item.FullName.StartsWith($repoPrefix, [System.StringComparison]::OrdinalIgnoreCase)) {
        $item.FullName.Substring($repoPrefix.Length)
    } else {
        $item.FullName
    }
    [PSCustomObject]@{
        Artifact = $rel
        Bytes    = $item.Length
        MiB      = [Math]::Round($item.Length / 1MB, 2)
        SHA256   = $hash
    }
}
$rows | Format-Table -AutoSize
