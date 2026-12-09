# Memory of one open, idle page in the Feather engine's viewer, in a WebView2
# and in Chrome, with the same Windows counters for all three.
#
#   powershell -NoProfile -ExecutionPolicy Bypass -File tools\memory-baseline.ps1 `
#       [-Pages blank,hacker-news,...] [-Programs viewer,webview2-nojs,webview2,chrome-nojs,chrome] `
#       [-Runs 3] [-SettleMs 10000] [-Size 1280x800] [-WindowAt 2600,40] [-Csv out.csv]
#
# Run from engine/ after `node tools/memory-pages.mjs` (the page set) and
# building the viewer and tools/webview2-host (see docs/results/memory-baseline-2026-11-29.md).
#
# For each page, program and run: start the program with the page and
# nothing else, wait -SettleMs for it to load, paint and come to rest, then
# add up over every process the program started
#
#   private bytes        commit charge of the process alone (in RAM or not)
#   private working set  the part of that in RAM (Task Manager's "Memory")
#   working set          all of the process in RAM, shared DLL pages included
#   peak working set     the most working set each process ever had, summed
#
# and stop it. The tables print the median of -Runs runs.
#
# Programs:
#   viewer          feather-viewer --window (the engine), one process
#   viewer-min      the same, minimized after -SettleMs and read -MinimizedMs
#                   later (what a page in a background window holds)
#   webview2[-nojs] tools/webview2-host: one window with one WebView2, scripts
#                   on or off (ICoreWebView2Settings::IsScriptEnabled); the
#                   host and every msedgewebview2.exe of its data folder
#   chrome[-nojs]   Chrome, one normal window with one tab, a new empty
#                   profile in a temporary folder; scripts off through the
#                   profile's content setting; every chrome.exe of that profile
#
# The WebView2 and Chrome runs get a new temporary data folder each, removed
# afterwards; only processes whose command line names that folder are
# counted or stopped. Every network name is mapped to nothing
# (--host-resolver-rules), so the pages' scripts and the browsers' own
# background requests cannot leave the machine. Windows open at -WindowAt
# (by default on a display to the right of the main one; give a place on a
# display nobody is looking at).
param(
  [string[]]$Pages = @(),
  [string[]]$Programs = @("viewer", "webview2-nojs", "webview2", "chrome-nojs", "chrome"),
  [int]$Runs = 3,
  [int]$SettleMs = 10000,
  [int]$MinimizedMs = 4000,
  [string]$Size = "1280x800",
  [string]$WindowAt = "2600,40",
  [string]$Viewer = "target\membase\feather-viewer.exe",
  [string]$Host2 = "target\webview2-host\release\webview2-host.exe",
  [string]$Chrome = "C:\Program Files\Google\Chrome\Application\chrome.exe",
  [string]$Csv = ""
)
$ErrorActionPreference = "Stop"
$engine = (Resolve-Path (Join-Path $PSScriptRoot "..")).Path
Set-Location $engine
$manifest = Get-Content (Join-Path $engine "conformance-local\memory-pages\manifest.json") -Raw | ConvertFrom-Json
if ($Pages.Count -eq 0) { $Pages = @($manifest | ForEach-Object { $_.name }) }
$width, $height = $Size.Split("x") | ForEach-Object { [int]$_ }
$blockNetwork = '--host-resolver-rules="MAP * ~NOTFOUND"'

Add-Type @"
using System;
using System.Runtime.InteropServices;
public static class FeatherMemory {
  [StructLayout(LayoutKind.Sequential)]
  struct Counters {
    public uint cb; public uint PageFaultCount;
    public UIntPtr PeakWorkingSetSize, WorkingSetSize, QuotaPeakPagedPoolUsage, QuotaPagedPoolUsage,
      QuotaPeakNonPagedPoolUsage, QuotaNonPagedPoolUsage, PagefileUsage, PeakPagefileUsage, PrivateUsage,
      PrivateWorkingSetSize;
    public ulong SharedCommitUsage;
  }
  [DllImport("kernel32.dll")] static extern IntPtr OpenProcess(uint access, bool inherit, int pid);
  [DllImport("kernel32.dll")] static extern bool CloseHandle(IntPtr handle);
  [DllImport("user32.dll")] public static extern bool ShowWindow(IntPtr window, int command);
  [DllImport("psapi.dll")] static extern bool GetProcessMemoryInfo(IntPtr process, out Counters counters, uint size);
  // { private bytes, private working set, working set, peak working set, peak private } or null.
  public static long[] Read(int pid) {
    IntPtr process = OpenProcess(0x1000 /* PROCESS_QUERY_LIMITED_INFORMATION */, false, pid);
    if (process == IntPtr.Zero) return null;
    try {
      Counters counters = new Counters();
      counters.cb = (uint)Marshal.SizeOf(typeof(Counters));
      if (!GetProcessMemoryInfo(process, out counters, counters.cb)) return null;
      return new long[] { (long)counters.PrivateUsage, (long)counters.PrivateWorkingSetSize,
        (long)counters.WorkingSetSize, (long)counters.PeakWorkingSetSize, (long)counters.PeakPagefileUsage };
    } finally { CloseHandle(process); }
  }
}
"@

function Find-Processes([string]$Text, [string]$Name) {
  @(Get-CimInstance Win32_Process -Filter "Name='$Name'" | Where-Object { $_.CommandLine -and $_.CommandLine.Contains($Text) })
}

function Measure-Processes($Found) {
  $total = [ordered]@{ Processes = 0; Private = 0L; PrivateWS = 0L; WS = 0L; PeakWS = 0L; PeakPrivate = 0L; Kinds = "" }
  $kinds = @()
  foreach ($one in $Found) {
    $read = [FeatherMemory]::Read([int]$one.ProcessId)
    if ($null -eq $read) { continue }
    $total.Processes++
    $total.Private += $read[0]; $total.PrivateWS += $read[1]; $total.WS += $read[2]
    $total.PeakWS += $read[3]; $total.PeakPrivate += $read[4]
    $kind = if ($one.CommandLine -match "--type=([a-z-]+)") { $Matches[1] } else { "browser" }
    if ($one.CommandLine -match "--utility-sub-type=([A-Za-z_.]+)") { $kind += ":" + ($Matches[1] -replace "^.*\.", "") }
    $kinds += ("{0}={1:N1}" -f $kind, ($read[0] / 1MB))
  }
  $total.Kinds = $kinds -join " "
  $total
}

function New-DataFolder {
  $folder = Join-Path ([IO.Path]::GetTempPath()) ("feather-membase-" + [Guid]::NewGuid().ToString("N"))
  New-Item -ItemType Directory -Path $folder | Out-Null
  $folder
}

function Stop-Folder([string]$Folder, [string[]]$Names) {
  foreach ($attempt in 1..5) {
    $left = @(foreach ($name in $Names) { Find-Processes $Folder $name })
    if ($left.Count -eq 0) { break }
    $left | ForEach-Object { Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }
    Start-Sleep -Milliseconds 700
  }
  foreach ($attempt in 1..5) {
    Remove-Item -LiteralPath $Folder -Recurse -Force -ErrorAction SilentlyContinue
    if (-not (Test-Path -LiteralPath $Folder)) { break }
    Start-Sleep -Milliseconds 700
  }
}

function Measure-Viewer([string]$File, [bool]$Minimize = $false) {
  $before = $env:FEATHER_TEST_WINDOW
  $env:FEATHER_TEST_WINDOW = $WindowAt
  try {
    $extra = if ($Minimize) { $MinimizedMs } else { 0 }
    $process = Start-Process -FilePath $Viewer -PassThru -ArgumentList @(
      "--window", "--size", $Size, "--close-after-ms", ($SettleMs + $extra + 6000), "`"$File`"")
    Start-Sleep -Milliseconds $SettleMs
    if ($Minimize) {
      $process.Refresh()
      # SW_MINIMIZE
      [FeatherMemory]::ShowWindow($process.MainWindowHandle, 6) | Out-Null
      Start-Sleep -Milliseconds $MinimizedMs
    }
    $found = @(Get-CimInstance Win32_Process -Filter "ProcessId=$($process.Id)")
    $total = Measure-Processes $found
    if (-not $process.HasExited) { Stop-Process -Id $process.Id -Force -ErrorAction SilentlyContinue }
    $total
  } finally { $env:FEATHER_TEST_WINDOW = $before }
}

function Measure-WebView2([string]$Url, [bool]$Scripts) {
  $folder = New-DataFolder
  try {
    $arguments = @("--url", "`"$Url`"", "--data-dir", "`"$folder`"", "--size", $Size,
      "--position", $WindowAt, "--close-after-ms", ($SettleMs + 6000),
      "--browser-args", "`"--force-device-scale-factor=1 --host-resolver-rules=\`"MAP * ~NOTFOUND\`"`"")
    if (-not $Scripts) { $arguments += "--no-js" }
    $process = Start-Process -FilePath $Host2 -PassThru -ArgumentList $arguments
    Start-Sleep -Milliseconds $SettleMs
    $found = @(Get-CimInstance Win32_Process -Filter "ProcessId=$($process.Id)") + (Find-Processes $folder "msedgewebview2.exe")
    $total = Measure-Processes $found
    if (-not $process.HasExited) { Stop-Process -Id $process.Id -Force -ErrorAction SilentlyContinue }
    $total
  } finally { Stop-Folder $folder @("msedgewebview2.exe") }
}

function Measure-Chrome([string]$Url, [bool]$Scripts) {
  $folder = New-DataFolder
  try {
    if (-not $Scripts) {
      # The profile's own content setting: JavaScript blocked on every site.
      New-Item -ItemType Directory -Path (Join-Path $folder "Default") | Out-Null
      '{"profile":{"default_content_setting_values":{"javascript":2}}}' |
        Set-Content -LiteralPath (Join-Path $folder "Default\Preferences") -Encoding ascii
    }
    # The outer window is made taller by Chrome's tab strip and toolbar
    # (87 px at 100 %), so the page gets about the same viewport.
    $arguments = @(
      "--user-data-dir=`"$folder`"", "--no-first-run", "--no-default-browser-check",
      "--disable-background-networking", "--disable-component-update", "--disable-sync",
      "--disable-default-apps", "--disable-extensions", "--disable-features=Translate,OptimizationHints,MediaRouter",
      "--metrics-recording-only", "--force-device-scale-factor=1", $blockNetwork,
      "--window-position=$WindowAt", "--window-size=$width,$($height + 87)", "`"$Url`"")
    Start-Process -FilePath $Chrome -ArgumentList $arguments | Out-Null
    Start-Sleep -Milliseconds $SettleMs
    Measure-Processes (Find-Processes $folder "chrome.exe")
  } finally { Stop-Folder $folder @("chrome.exe") }
}

function Median([double[]]$Values) {
  $sorted = @($Values | Sort-Object)
  if ($sorted.Count -eq 0) { return 0 }
  if ($sorted.Count % 2 -eq 1) { return $sorted[($sorted.Count - 1) / 2] }
  ($sorted[$sorted.Count / 2 - 1] + $sorted[$sorted.Count / 2]) / 2
}

$rows = @()
foreach ($name in $Pages) {
  $entry = $manifest | Where-Object { $_.name -eq $name }
  if (-not $entry) { Write-Warning "no page $name"; continue }
  $file = (Resolve-Path (Join-Path $engine $entry.path)).Path
  $url = ([Uri]$file).AbsoluteUri
  foreach ($program in $Programs) {
    foreach ($run in 1..$Runs) {
      $reading = switch ($program) {
        "viewer" { Measure-Viewer $file }
        "viewer-min" { Measure-Viewer $file $true }
        "webview2" { Measure-WebView2 $url $true }
        "webview2-nojs" { Measure-WebView2 $url $false }
        "chrome" { Measure-Chrome $url $true }
        "chrome-nojs" { Measure-Chrome $url $false }
        default { throw "unknown program $program" }
      }
      $row = [pscustomobject]@{
        page = $name; program = $program; run = $run; processes = $reading.Processes
        private_mb = [Math]::Round($reading.Private / 1MB, 2); private_ws_mb = [Math]::Round($reading.PrivateWS / 1MB, 2)
        ws_mb = [Math]::Round($reading.WS / 1MB, 2); peak_ws_mb = [Math]::Round($reading.PeakWS / 1MB, 2)
        peak_private_mb = [Math]::Round($reading.PeakPrivate / 1MB, 2); kinds = $reading.Kinds
      }
      $rows += $row
      Write-Host ("{0,-26} {1,-14} run {2}: {3,2} processes, {4,8:N1} MB private, {5,8:N1} MB private WS, {6,8:N1} MB peak WS   {7}" -f `
          $name, $program, $run, $row.processes, $row.private_mb, $row.private_ws_mb, $row.peak_ws_mb, $row.kinds)
      if ($Csv) { $rows | Export-Csv -NoTypeInformation -Path $Csv }
      Start-Sleep -Milliseconds 1500
    }
  }
}

""
"| Page | Program | Processes | Private bytes (MB) | Private working set (MB) | Working set (MB) | Peak working set (MB) |"
"| --- | --- | ---: | ---: | ---: | ---: | ---: |"
foreach ($name in $Pages) {
  foreach ($program in $Programs) {
    $mine = @($rows | Where-Object { $_.page -eq $name -and $_.program -eq $program -and $_.processes -gt 0 })
    if ($mine.Count -eq 0) { "| $name | $program | 0 | not measured | | | |"; continue }
    "| {0} | {1} | {2} | {3:N1} | {4:N1} | {5:N1} | {6:N1} |" -f $name, $program, (Median ($mine | ForEach-Object { $_.processes })),
      (Median ($mine | ForEach-Object { $_.private_mb })), (Median ($mine | ForEach-Object { $_.private_ws_mb })),
      (Median ($mine | ForEach-Object { $_.ws_mb })), (Median ($mine | ForEach-Object { $_.peak_ws_mb }))
  }
}
