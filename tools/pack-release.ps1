<#
.SYNOPSIS
    Packages Feather Browser release artifacts into `dist\`:
      - dist\Feather\                (portable folder with launchers + README.txt)
      - dist\Feather-win64.zip       (portable ZIP archive)
      - dist\FeatherSetup.exe        (native Windows LZMS self-extracting installer/uninstaller)
      - dist\SHA256SUMS.txt          (GitHub Releases SHA-256 checksum manifest)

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
$installerTargetDir = Join-Path $repoRoot "target\installer"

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

Write-Host "== Assembling portable bundle in $OutDir\Feather ==" -ForegroundColor Yellow
New-Item -ItemType Directory -Force -Path $OutDir | Out-Null

$portableDir = Join-Path $OutDir "Feather"
if (Test-Path -LiteralPath $portableDir) {
    Remove-Item -LiteralPath $portableDir -Recurse -Force
}
New-Item -ItemType Directory -Force -Path $portableDir | Out-Null

Copy-Item -LiteralPath $shellExe -Destination (Join-Path $portableDir "feather.exe") -Force
Copy-Item -LiteralPath $workerExe -Destination (Join-Path $portableDir "feather-viewer.exe") -Force

$rustLauncher = "@echo off`r`nstart `"`" `"%~dp0feather.exe`" --engine feather %*`r`n"
$wv2Launcher = "@echo off`r`nstart `"`" `"%~dp0feather.exe`" --engine webview2 %*`r`n"

$utf8NoBom = New-Object System.Text.UTF8Encoding($false)
[System.IO.File]::WriteAllText((Join-Path $portableDir "Feather (Rust Engine).cmd"), $rustLauncher, $utf8NoBom)
[System.IO.File]::WriteAllText((Join-Path $portableDir "Feather (WebView2).cmd"), $wv2Launcher, $utf8NoBom)

$readmeText = @"
Feather Browser (Windows x64 Portable Bundle)
=============================================

Quick Start
-----------
- Run "feather.exe" (or "Feather (Rust Engine).cmd") to launch with Feather's
  sandboxed pure-Rust browser engine (~15 MiB per tab, AppContainer + Low-IL
  + ACG + Job Object memory cap).
- Click the gear icon (⚙) in the toolbar at any time to change your Search
  Engine (DuckDuckGo, Bing, Google, Brave, Startpage), toggle Tracker Blocking,
  tune Memory Management, or switch to Windows WebView2 Compatibility Mode.
- Double-click "Feather (WebView2).cmd" to launch directly with WebView2.
- Keep "feather.exe" and "feather-viewer.exe" in the same folder: Feather
  automatically discovers the sibling content worker executable.
- Prefer a guided install with Start Menu / Desktop shortcuts, automatic
  update & reinstall detection, and Windows Installed Apps uninstallation?
  Run FeatherSetup.exe instead.

Command-Line Options
--------------------
  feather.exe --engine feather [URL ...]
      Launch using Feather's sandboxed Rust engine (default).

  feather.exe --engine webview2 [URL ...]
      Launch using Windows WebView2 compatibility mode.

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
- Settings live in: %LOCALAPPDATA%\Feather\config.json
  (override with the FEATHER_DATA_DIR environment variable for a fully
  self-contained portable profile).
- Default search engine is DuckDuckGo HTML; change anytime from the toolbar
  gear icon (⚙) or config.json.
- Tune "suspend_after_secs", "discard_after_secs", and "memory_budget_mb"
  to control how aggressively background tabs are frozen or unloaded.
"@
[System.IO.File]::WriteAllText((Join-Path $portableDir "README.txt"), $readmeText, $utf8NoBom)

Write-Host "== Creating portable archive dist\Feather-win64.zip ==" -ForegroundColor Yellow
$zipPath = Join-Path $OutDir "Feather-win64.zip"
if (Test-Path -LiteralPath $zipPath) {
    Remove-Item -LiteralPath $zipPath -Force
}
Compress-Archive -Path $portableDir -DestinationPath $zipPath -Force

Write-Host "== Building native Windows installer dist\FeatherSetup.exe ==" -ForegroundColor Yellow
Invoke-SerializedCargo -Arguments @(
    "build", "--release",
    "--manifest-path", $installerManifest,
    "--target-dir", $installerTargetDir,
    "-j", "1"
) -EnvVars @{
    "FEATHER_PAYLOAD_SHELL"  = $shellExe
    "FEATHER_PAYLOAD_WORKER" = $workerExe
}

$builtSetup = Join-Path $installerTargetDir "release\FeatherSetup.exe"
if (-not (Test-Path -LiteralPath $builtSetup -PathType Leaf)) {
    throw "Installer binary was not produced at $builtSetup"
}
$setupOut = Join-Path $OutDir "FeatherSetup.exe"
Copy-Item -LiteralPath $builtSetup -Destination $setupOut -Force

Write-Host "== Writing SHA-256 release checksums to dist\SHA256SUMS.txt ==" -ForegroundColor Yellow
$checksumFiles = @($setupOut, $zipPath)
$checksumLines = foreach ($file in $checksumFiles) {
    $hash = (Get-FileHash -LiteralPath $file -Algorithm SHA256).Hash.ToLowerInvariant()
    $name = [System.IO.Path]::GetFileName($file)
    "$hash  $name"
}
$sumsPath = Join-Path $OutDir "SHA256SUMS.txt"
[System.IO.File]::WriteAllText($sumsPath, (($checksumLines -join "`n") + "`n"), $utf8NoBom)

Write-Host ""
Write-Host "== Release Artifacts Summary ==" -ForegroundColor Green
$artifacts = @(
    $setupOut,
    $zipPath,
    $sumsPath,
    (Join-Path $portableDir "feather.exe"),
    (Join-Path $portableDir "feather-viewer.exe"),
    (Join-Path $portableDir "Feather (Rust Engine).cmd"),
    (Join-Path $portableDir "Feather (WebView2).cmd"),
    (Join-Path $portableDir "README.txt")
)

$rows = foreach ($file in $artifacts) {
    $item = Get-Item -LiteralPath $file
    $hash = (Get-FileHash -LiteralPath $file -Algorithm SHA256).Hash
    $rel = $item.FullName.Substring($repoRoot.Length + 1)
    [PSCustomObject]@{
        Artifact = $rel
        Bytes    = $item.Length
        MiB      = [Math]::Round($item.Length / 1MB, 2)
        SHA256   = $hash
    }
}
$rows | Format-Table -AutoSize
