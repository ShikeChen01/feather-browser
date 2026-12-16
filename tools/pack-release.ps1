<#
.SYNOPSIS
    Packages flagship Feather Browser release artifacts into `dist\`:
      - dist\Feather\            (portable Feather Browser folder)
      - dist\Feather-win64.zip   (portable Feather Browser ZIP archive)
      - dist\FeatherSetup.exe    (native Windows LZMS installer/uninstaller)
      - dist\SHA256SUMS.txt      (GitHub Releases SHA-256 checksum manifest)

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

# Clean any legacy dual-edition artifacts so dist\ stays clean and unambiguous.
foreach ($legacy in @(
    "FeatherLite", "FeatherLite-win64.zip", "FeatherLiteSetup.exe",
    "FeatherFull", "FeatherFull-win64.zip", "FeatherFullSetup.exe"
)) {
    $legacyPath = Join-Path $OutDir $legacy
    if (Test-Path -LiteralPath $legacyPath) {
        Remove-Item -LiteralPath $legacyPath -Recurse -Force
    }
}

# ---------------------------------------------------------------------------
# 1. Portable Feather Browser Bundle
# ---------------------------------------------------------------------------
$portableDir = Join-Path $OutDir "Feather"
Write-Host "== Assembling Feather Browser portable bundle in $portableDir ==" -ForegroundColor Yellow
Reset-Directory -Path $portableDir

Copy-Item -LiteralPath $shellExe -Destination (Join-Path $portableDir "feather.exe") -Force
Copy-Item -LiteralPath $workerExe -Destination (Join-Path $portableDir "feather-viewer.exe") -Force

$launcher = "@echo off`r`nstart `"`" `"%~dp0feather.exe`" %*`r`n"
[System.IO.File]::WriteAllText((Join-Path $portableDir "Feather Browser.cmd"), $launcher, $utf8NoBom)

$portableReadme = @"
Feather Browser (Windows x64 Portable Bundle)
=============================================
Low-RAM Browser & Pure-Rust Headless Engine Built for AI Agents

Quick Start
-----------
- Double-click "feather.exe" (or "Feather Browser.cmd") to launch Feather
  Browser in Compatibility Host mode (tuned WebView2 + native Win32 toolbar,
  4,805-domain ad/tracker blocker, automatic idle-tab hibernation, and
  1-click Unload Tabs).
- Click the gear icon in the toolbar at any time to choose your Search Engine
  (Google, DuckDuckGo, Bing, Brave, Startpage), toggle Ad & Tracker Blocking,
  or tune Auto-Freeze and Auto-Unload timings.
- Prefer a guided install with Start Menu / Desktop shortcuts, automatic
  update/repair detection, and Windows Installed Apps uninstallation? Run
  FeatherSetup.exe instead.

Command-Line Options
--------------------
  feather.exe [URL ...]
      Launch Feather Browser (tuned WebView2 + native Win32 toolbar).

  feather.exe --webview-ui [URL ...]
      Launch with the classic HTML toolbar instead of the native Win32 toolbar.

  feather.exe --engine feather --headless --remote-debugging-port <port>
      Launch Feather's sandboxed pure-Rust headless engine (~15 MB / tab,
      zero WebView2) for AI agent automation and MCP.

  feather.exe --engine feather [URL ...]
      Launch a windowed session using Feather's sandboxed pure-Rust engine.

  feather.exe --remote-debugging-port <port>
      Expose the Chrome DevTools Protocol (CDP) endpoint on 127.0.0.1
      (pass 0 to bind an ephemeral loopback port).

Keyboard Shortcuts
------------------
  Ctrl+T              New tab (instant 4.6 MiB native Start Page)
  Ctrl+W              Close current tab
  Ctrl+Shift+T        Reopen last closed tab
  Ctrl+L              Focus address bar (with inline history autocomplete)
  Ctrl+D              Bookmark / unbookmark current page
  Ctrl+F              Find in page
  Ctrl+Tab / Shift    Next / previous tab
  Ctrl+1..9           Jump to tab
  Alt+Left / Right    Back / Forward
  F5 / Ctrl+R         Reload
  Esc                 Stop loading / dismiss overlays
  F11                 Toggle fullscreen

Configuration & Profile
-----------------------
- Settings, bookmarks, and history live in: %LOCALAPPDATA%\Feather\
  (set the FEATHER_DATA_DIR environment variable for a self-contained portable
  profile).
- Tune "suspend_after_secs", "discard_after_secs", and "memory_budget_mb"
  in config.json or the Settings popover.
"@
[System.IO.File]::WriteAllText((Join-Path $portableDir "README.txt"), $portableReadme, $utf8NoBom)

$portableZip = Join-Path $OutDir "Feather-win64.zip"
Write-Host "== Creating portable archive $portableZip ==" -ForegroundColor Yellow
if (Test-Path -LiteralPath $portableZip) {
    Remove-Item -LiteralPath $portableZip -Force
}
Compress-Archive -Path $portableDir -DestinationPath $portableZip -Force

# ---------------------------------------------------------------------------
# 2. Native Windows LZMS Installer (FeatherSetup.exe)
# ---------------------------------------------------------------------------
$setupOut = Join-Path $OutDir "FeatherSetup.exe"
Write-Host "== Building Feather Browser installer $setupOut ==" -ForegroundColor Yellow

Invoke-SerializedCargo -Arguments @(
    "build", "--release",
    "--manifest-path", $installerManifest,
    "--target-dir", $installerTargetDir,
    "-j", "1"
) -EnvVars @{
    "FEATHER_EDITION"        = "full"
    "FEATHER_PAYLOAD_SHELL"  = $shellExe
    "FEATHER_PAYLOAD_WORKER" = $workerExe
}

$builtSetup = Join-Path $installerTargetDir "release\FeatherSetup.exe"
if (-not (Test-Path -LiteralPath $builtSetup -PathType Leaf)) {
    throw "Installer binary was not produced at $builtSetup"
}
Copy-Item -LiteralPath $builtSetup -Destination $setupOut -Force

# ---------------------------------------------------------------------------
# 3. SHA-256 Release Checksums
# ---------------------------------------------------------------------------
$sumsPath = Join-Path $OutDir "SHA256SUMS.txt"
Write-Host "== Writing SHA-256 release checksums to $sumsPath ==" -ForegroundColor Yellow
$checksumFiles = @(
    $setupOut,
    $portableZip
)
$checksumLines = foreach ($file in $checksumFiles) {
    $hash = (Get-FileHash -LiteralPath $file -Algorithm SHA256).Hash.ToLowerInvariant()
    $name = [System.IO.Path]::GetFileName($file)
    "$hash  $name"
}
[System.IO.File]::WriteAllText($sumsPath, (($checksumLines -join "`n") + "`n"), $utf8NoBom)

# ---------------------------------------------------------------------------
# 4. Summary Table
# ---------------------------------------------------------------------------
Write-Host ""
Write-Host "== Release Artifacts Summary ==" -ForegroundColor Green
$artifacts = @(
    $setupOut,
    $portableZip,
    $sumsPath,
    (Join-Path $portableDir "feather.exe"),
    (Join-Path $portableDir "feather-viewer.exe"),
    (Join-Path $portableDir "Feather Browser.cmd"),
    (Join-Path $portableDir "README.txt")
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
