# Measures what one open page costs in memory, in Chrome and in the engine's
# viewer, with the same Windows counters for both.
#
#   powershell -NoProfile -ExecutionPolicy Bypass -File page_memory.ps1 `
#       -Viewer <feather-viewer.exe> -Chrome <chrome.exe> -Pages <address>,<address> `
#       [-WindowAt x,y] [-Size 1024x768] [-SettleMs 4000] [-Runs 3] [-Detail]
#
# For each page and each program: start it with nothing else open, give the
# page -SettleMs to load and come to rest, then add up, over every process
# the program started,
#
#   private bytes        memory committed to the process alone (in RAM or not)
#   private working set  the part of that which is in RAM (Task Manager's "Memory")
#
# and stop it again. Each figure is the median of -Runs runs.
#
# Chrome is started with a new, empty profile in a temporary folder, removed
# afterwards; it is found again by that folder's name on its processes'
# command lines, so no other Chrome on the machine is counted or touched.
# With -WindowAt both programs open a real window at that place on the
# desktop (use a display nobody is looking at); without it Chrome runs
# without a window (--headless=new) and the viewer's window opens where
# Windows puts it.
param(
  [Parameter(Mandatory = $true)][string]$Viewer,
  [Parameter(Mandatory = $true)][string]$Chrome,
  [Parameter(Mandatory = $true)][string[]]$Pages,
  [string]$WindowAt = "",
  [string]$Size = "1024x768",
  [int]$SettleMs = 4000,
  [int]$Runs = 3,
  # Also list each Chrome process with its kind and private bytes.
  [switch]$Detail
)
$ErrorActionPreference = "Stop"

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
  [DllImport("psapi.dll")] static extern bool GetProcessMemoryInfo(IntPtr process, out Counters counters, uint size);
  // { private bytes, private working set, working set } or null if the process cannot be read.
  public static long[] Read(int pid) {
    IntPtr process = OpenProcess(0x1000 /* PROCESS_QUERY_LIMITED_INFORMATION */, false, pid);
    if (process == IntPtr.Zero) return null;
    try {
      Counters counters = new Counters();
      counters.cb = (uint)Marshal.SizeOf(typeof(Counters));
      if (!GetProcessMemoryInfo(process, out counters, counters.cb)) return null;
      return new long[] { (long)counters.PrivateUsage, (long)counters.PrivateWorkingSetSize, (long)counters.WorkingSetSize };
    } finally { CloseHandle(process); }
  }
}
"@

# The processes whose command line has $Text in it.
function Find-Processes([string]$Text, [string]$Name) {
  @(Get-CimInstance Win32_Process -Filter "Name='$Name'" | Where-Object { $_.CommandLine -and $_.CommandLine.Contains($Text) })
}

# Adds up the counters of a list of process ids.
function Measure-Processes([int[]]$Ids) {
  $total = @{ Processes = 0; Private = 0L; PrivateWorkingSet = 0L; WorkingSet = 0L; Unread = 0 }
  foreach ($id in $Ids) {
    $read = [FeatherMemory]::Read($id)
    if ($null -eq $read) { $total.Unread++; continue }
    $total.Processes++
    $total.Private += $read[0]; $total.PrivateWorkingSet += $read[1]; $total.WorkingSet += $read[2]
  }
  $total
}

function Measure-Chrome([string]$Page) {
  $folder = Join-Path ([IO.Path]::GetTempPath()) ("feather-memory-" + [Guid]::NewGuid().ToString("N"))
  New-Item -ItemType Directory -Path $folder | Out-Null
  $arguments = @(
    "--user-data-dir=$folder", "--no-first-run", "--no-default-browser-check",
    "--disable-background-networking", "--disable-component-update", "--disable-sync",
    "--disable-default-apps", "--disable-extensions", "--disable-features=Translate,OptimizationHints,MediaRouter",
    "--metrics-recording-only", "--force-device-scale-factor=1", "--window-size=$($Size.Replace('x', ','))"
  )
  if ($WindowAt) { $arguments += "--window-position=$WindowAt" }
  else { $arguments += @("--headless=new", "--remote-debugging-port=0") }
  $arguments += $Page
  try {
    Start-Process -FilePath $Chrome -ArgumentList $arguments | Out-Null
    Start-Sleep -Milliseconds $SettleMs
    $found = Find-Processes $folder "chrome.exe"
    if ($Detail) {
      foreach ($one in $found) {
        $kind = if ($one.CommandLine -match "--type=([a-z-]+)") { $Matches[1] } else { "browser" }
        if ($one.CommandLine -match "--utility-sub-type=([A-Za-z_.]+)") { $kind += " " + $Matches[1] }
        $read = [FeatherMemory]::Read([int]$one.ProcessId)
        if ($null -ne $read) { Write-Host ("    {0,8:N1} MB private  {1}" -f ($read[0] / 1MB), $kind) }
      }
    }
    Measure-Processes ($found | ForEach-Object { [int]$_.ProcessId })
  } finally {
    # Only the processes of this profile.
    foreach ($attempt in 1..3) {
      $left = Find-Processes $folder "chrome.exe"
      if ($left.Count -eq 0) { break }
      $left | ForEach-Object { Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }
      Start-Sleep -Milliseconds 500
    }
    Remove-Item -LiteralPath $folder -Recurse -Force -ErrorAction SilentlyContinue
  }
}

function Measure-Viewer([string]$Page) {
  $before = $env:FEATHER_TEST_WINDOW
  if ($WindowAt) { $env:FEATHER_TEST_WINDOW = $WindowAt }
  try {
    # The viewer closes by itself a little after the measurement.
    $process = Start-Process -FilePath $Viewer -PassThru -WindowStyle Hidden -ArgumentList @(
      "--window", "--size", $Size, "--close-after-ms", ($SettleMs + 4000), $Page)
    Start-Sleep -Milliseconds $SettleMs
    $total = Measure-Processes @([int]$process.Id)
    if (-not $process.HasExited) { Stop-Process -Id $process.Id -Force -ErrorAction SilentlyContinue }
    $total
  } finally { $env:FEATHER_TEST_WINDOW = $before }
}

function Median([long[]]$Values) { ($Values | Sort-Object)[[int][Math]::Floor(($Values.Count - 1) / 2)] }
function Megabytes([long]$Bytes) { "{0:N1}" -f ($Bytes / 1MB) }

"| Page | Program | Processes | Private bytes (MB) | Private working set (MB) |"
"| --- | --- | ---: | ---: | ---: |"
foreach ($page in $Pages) {
  foreach ($program in "Chrome", "Feather viewer") {
    $readings = @(foreach ($attempt in 1..$Runs) {
        if ($program -eq "Chrome") { Measure-Chrome $page } else { Measure-Viewer $page }
      })
    $usable = @($readings | Where-Object { $_.Processes -gt 0 })
    if ($usable.Count -eq 0) { "| $page | $program | 0 | not measured | not measured |"; continue }
    $unread = ($usable | ForEach-Object { $_.Unread } | Measure-Object -Maximum).Maximum
    $note = if ($unread -gt 0) { " ($unread not readable)" } else { "" }
    "| $page | $program | $(Median ($usable | ForEach-Object { [long]$_.Processes }))$note | $(Megabytes (Median ($usable | ForEach-Object { $_.Private }))) | $(Megabytes (Median ($usable | ForEach-Object { $_.PrivateWorkingSet }))) |"
  }
}
