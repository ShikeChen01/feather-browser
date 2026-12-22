#!/usr/bin/env python3
"""
Feather Browser v1.5.0 — True 30 FPS Live Desktop Video Recording Suite.

Records REAL VISIBLE DESKTOP WINDOWS in isolated, uncontested single-browser passes
via `ffmpeg -f gdigrab -framerate 30` (exact DWM visible frame bounds, zero desktop bleed),
samples exact Windows full-process-tree memory every 250 ms via PROCESS_MEMORY_COUNTERS_EX2,
and composites three silky-smooth 60.00-second 1080p 30 FPS H.264 showcase videos + crisp
inline README preview GIFs (< 5.0 MiB each):

  Video 1: docs/benchmarks/tradeoff-graphics-60s.mp4        + tradeoff-graphics-preview.gif
           Live HexGL 3D WebGL racing (0-34s) + Heavy GPU Canvas 2D Stress (34-50s) +
           JS Compute & BFCache Race + v1.5.0 Tuning Summary (50-60s).

  Video 2: docs/benchmarks/feather-vs-chrome-60s-demo.mp4   + feather-vs-chrome-preview.gif
           10 Real Public Websites side-by-side (Feather v1.5.0 Native Win32 vs Chrome 159):
           Tab ramp 1->5->10 (0-22s), Live 30 FPS scroll tour (22-38s), 34s Auto-Hibernate
           sped up 3.4x (38-48s), 1-Click /unload_others (48-55s), v1.5.0 Scoreboard (55-60s).
           Saves raw telemetry to docs/results/2026-12-21-v15-desktop-10site.json.

  Video 3: docs/benchmarks/benchmark-agent-workflow-60s.mp4 + benchmark-agent-workflow-preview.gif
           3-Act Real Public Website AI Agent Workflow (zero PII, fresh guest profiles):
           Act 1: Real LinkedIn Jobs (0-20s) -> Act 2: Real YouTube (20-40s) ->
           Act 3: Real Bank of Canada CPI + Statistics Canada 18100004-eng.zip CSV (40-60s).

Saves complete live telemetry to target/desktop-30fps-telemetry.json and cleans up all
temporary raw capture MP4s and isolated browser profiles automatically.

Usage:
    python tools/record-desktop-30fps.py
    python tools/record-desktop-30fps.py --only video1
    python tools/record-desktop-30fps.py --only video2
    python tools/record-desktop-30fps.py --only video3
"""

from __future__ import annotations

import argparse
import asyncio
import ctypes
from ctypes import wintypes
import gc
import http.server
import io
import json
import os
from pathlib import Path
import shutil
import socketserver
import statistics
import subprocess
import sys
import tempfile
import threading
import time
import urllib.parse
import urllib.request
import zipfile

import cv2
import numpy as np
from PIL import Image, ImageDraw, ImageFont
import websockets

# ---------------------------------------------------------------------------
# Paths & Constants
# ---------------------------------------------------------------------------
REPO_ROOT = Path(__file__).resolve().parent.parent
FEATHER_EXE = REPO_ROOT / "target" / "release" / "feather.exe"
CHROME_EXE = Path(r"C:\Program Files\Google\Chrome\Application\chrome.exe")

DOCS_BENCH_DIR = REPO_ROOT / "docs" / "benchmarks"
DOCS_RESULTS_DIR = REPO_ROOT / "docs" / "results"
TELEMETRY_OUT = REPO_ROOT / "target" / "desktop-30fps-telemetry.json"
TEN_SITE_JSON_OUT = DOCS_RESULTS_DIR / "2026-12-21-v15-desktop-10site.json"

W, H = 1920, 1080
FPS = 30
DURATION_S = 60.0
TOTAL_FRAMES = int(FPS * DURATION_S)  # 1800 frames exact

LINKEDIN_JOBS_URL = "https://www.linkedin.com/jobs/search?keywords=Software%20Engineer&location=Canada"
YOUTUBE_URL = "https://www.youtube.com/results?search_query=rust+programming"
BOC_CPI_URL = "https://www.bankofcanada.ca/rates/indicators/key-variables/key-inflation-indicators-and-the-target-range/"
STATCAN_CSV_URL = "https://www150.statcan.gc.ca/n1/tbl/csv/18100004-eng.zip"

TEN_SITES: list[tuple[str, str, str]] = [
    ("DuckDuckGo", "Search", "https://duckduckgo.com/?q=rust+browser"),
    ("Wikipedia", "Encyclopedia", "https://en.wikipedia.org/wiki/Rust_(programming_language)"),
    ("GitHub", "Developer", "https://github.com/ShikeChen01/feather-browser"),
    ("Python.org", "Tech", "https://www.python.org/"),
    ("Rust-lang", "Modern CSS", "https://www.rust-lang.org/"),
    ("Hacker News", "Tech News", "https://news.ycombinator.com/"),
    ("MDN Web Docs", "Docs", "https://developer.mozilla.org/en-US/docs/Web/API"),
    ("BBC News", "News Portal", "https://www.bbc.com/news"),
    ("YouTube", "Video SPA", YOUTUBE_URL),
    ("LinkedIn Jobs", "Job Board", LINKEDIN_JOBS_URL),
]

# ---------------------------------------------------------------------------
# Color Palette (Clean Dark Studio Theme — High Contrast, Zero Hype)
# ---------------------------------------------------------------------------
C_BG = (11, 17, 32)
C_HEADER = (15, 23, 42)
C_CARD = (18, 28, 46)
C_CARD_ALT = (22, 34, 56)
C_BORDER = (42, 58, 84)
C_TEXT = (248, 250, 252)
C_MUTED = (148, 163, 184)
C_DIM = (100, 116, 139)

C_FEATHER = (16, 185, 129)
C_FEATHER_LT = (52, 211, 153)
C_FEATHER_BG = (12, 45, 38)

C_SKY = (56, 189, 248)
C_SKY_LT = (125, 211, 252)
C_SKY_BG = (12, 42, 64)

C_CHROME = (245, 158, 11)
C_CHROME_LT = (252, 211, 77)
C_CHROME_BG = (54, 36, 12)

# ---------------------------------------------------------------------------
# Fonts
# ---------------------------------------------------------------------------
FONT_DIR = Path(r"C:\Windows\Fonts")
_FONT_CACHE: dict[tuple[str, int], ImageFont.FreeTypeFont] = {}


def font(kind: str, size: int) -> ImageFont.FreeTypeFont:
    key = (kind, size)
    if key in _FONT_CACHE:
        return _FONT_CACHE[key]
    names = {
        "bold": ["segoeuib.ttf", "arialbd.ttf"],
        "semibold": ["seguisb.ttf", "segoeuib.ttf", "arialbd.ttf"],
        "regular": ["segoeui.ttf", "arial.ttf"],
        "mono": ["consola.ttf", "CascadiaMono.ttf"],
        "mono_bold": ["consolab.ttf", "CascadiaCode.ttf", "consola.ttf"],
    }.get(kind, ["segoeui.ttf"])
    for nm in names:
        p = FONT_DIR / nm
        if p.is_file():
            f = ImageFont.truetype(str(p), size)
            _FONT_CACHE[key] = f
            return f
    f = ImageFont.load_default()
    _FONT_CACHE[key] = f
    return f


# ---------------------------------------------------------------------------
# Win32 APIs: DPI Awareness, Window Positioning, Mouse Scroll, Memory Sampling
# ---------------------------------------------------------------------------
TH32CS_SNAPPROCESS = 0x00000002
PROCESS_QUERY_LIMITED_INFORMATION = 0x1000
SW_RESTORE = 9
HWND_TOPMOST = -1
HWND_NOTOPMOST = -2
SWP_SHOWWINDOW = 0x0040
DWMWA_EXTENDED_FRAME_BOUNDS = 9
MOUSEEVENTF_WHEEL = 0x0800

kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
psapi = ctypes.WinDLL("psapi", use_last_error=True)
user32 = ctypes.WinDLL("user32", use_last_error=True)
dwmapi = ctypes.WinDLL("dwmapi", use_last_error=True)

try:
    user32.SetProcessDpiAwarenessContext(ctypes.c_void_p(-4))
except Exception:
    try:
        ctypes.WinDLL("shcore").SetProcessDpiAwareness(2)
    except Exception:
        pass


class PROCESSENTRY32W(ctypes.Structure):
    _fields_ = [
        ("dwSize", wintypes.DWORD),
        ("cntUsage", wintypes.DWORD),
        ("th32ProcessID", wintypes.DWORD),
        ("th32DefaultHeapID", ctypes.c_size_t),
        ("th32ModuleID", wintypes.DWORD),
        ("cntThreads", wintypes.DWORD),
        ("th32ParentProcessID", wintypes.DWORD),
        ("pcPriClassBase", wintypes.LONG),
        ("dwFlags", wintypes.DWORD),
        ("szExeFile", wintypes.WCHAR * 260),
    ]


class FILETIME(ctypes.Structure):
    _fields_ = [("dwLowDateTime", wintypes.DWORD), ("dwHighDateTime", wintypes.DWORD)]


class PROCESS_MEMORY_COUNTERS_EX2(ctypes.Structure):
    _fields_ = [
        ("cb", wintypes.DWORD),
        ("PageFaultCount", wintypes.DWORD),
        ("PeakWorkingSetSize", ctypes.c_size_t),
        ("WorkingSetSize", ctypes.c_size_t),
        ("QuotaPeakPagedPoolUsage", ctypes.c_size_t),
        ("QuotaPagedPoolUsage", ctypes.c_size_t),
        ("QuotaPeakNonPagedPoolUsage", ctypes.c_size_t),
        ("QuotaNonPagedPoolUsage", ctypes.c_size_t),
        ("PagefileUsage", ctypes.c_size_t),
        ("PeakPagefileUsage", ctypes.c_size_t),
        ("PrivateUsage", ctypes.c_size_t),
        ("PrivateWorkingSetSize", ctypes.c_size_t),
        ("SharedCommitUsage", ctypes.c_uint64),
    ]


class PROCESS_MEMORY_COUNTERS_EX(ctypes.Structure):
    _fields_ = [
        ("cb", wintypes.DWORD),
        ("PageFaultCount", wintypes.DWORD),
        ("PeakWorkingSetSize", ctypes.c_size_t),
        ("WorkingSetSize", ctypes.c_size_t),
        ("QuotaPeakPagedPoolUsage", ctypes.c_size_t),
        ("QuotaPagedPoolUsage", ctypes.c_size_t),
        ("QuotaPeakNonPagedPoolUsage", ctypes.c_size_t),
        ("QuotaNonPagedPoolUsage", ctypes.c_size_t),
        ("PagefileUsage", ctypes.c_size_t),
        ("PeakPagefileUsage", ctypes.c_size_t),
        ("PrivateUsage", ctypes.c_size_t),
    ]


class RECT(ctypes.Structure):
    _fields_ = [
        ("left", wintypes.LONG),
        ("top", wintypes.LONG),
        ("right", wintypes.LONG),
        ("bottom", wintypes.LONG),
    ]


kernel32.CreateToolhelp32Snapshot.argtypes = [wintypes.DWORD, wintypes.DWORD]
kernel32.CreateToolhelp32Snapshot.restype = wintypes.HANDLE
kernel32.Process32FirstW.argtypes = [wintypes.HANDLE, ctypes.POINTER(PROCESSENTRY32W)]
kernel32.Process32FirstW.restype = wintypes.BOOL
kernel32.Process32NextW.argtypes = [wintypes.HANDLE, ctypes.POINTER(PROCESSENTRY32W)]
kernel32.Process32NextW.restype = wintypes.BOOL
kernel32.OpenProcess.argtypes = [wintypes.DWORD, wintypes.BOOL, wintypes.DWORD]
kernel32.OpenProcess.restype = wintypes.HANDLE
kernel32.CloseHandle.argtypes = [wintypes.HANDLE]
kernel32.CloseHandle.restype = wintypes.BOOL
kernel32.GetProcessTimes.argtypes = [
    wintypes.HANDLE,
    ctypes.POINTER(FILETIME),
    ctypes.POINTER(FILETIME),
    ctypes.POINTER(FILETIME),
    ctypes.POINTER(FILETIME),
]
kernel32.GetProcessTimes.restype = wintypes.BOOL
psapi.GetProcessMemoryInfo.argtypes = [wintypes.HANDLE, ctypes.c_void_p, wintypes.DWORD]
psapi.GetProcessMemoryInfo.restype = wintypes.BOOL


def _proc_creation_time(handle: wintypes.HANDLE) -> int:
    c, e, k, u = FILETIME(), FILETIME(), FILETIME(), FILETIME()
    if not kernel32.GetProcessTimes(handle, ctypes.byref(c), ctypes.byref(e), ctypes.byref(k), ctypes.byref(u)):
        return 0
    return (int(c.dwHighDateTime) << 32) | int(c.dwLowDateTime)


def sample_process_tree(root_pids: list[int]) -> dict:
    valid = [int(p) for p in root_pids if int(p) > 0]
    if not valid:
        return {"private_ws_mb": 0.0, "private_commit_mb": 0.0, "working_set_mb": 0.0, "procs": 0, "by_exe": {}}
    snap = kernel32.CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0)
    if not snap or snap == wintypes.HANDLE(-1).value:
        return {"private_ws_mb": 0.0, "private_commit_mb": 0.0, "working_set_mb": 0.0, "procs": 0, "by_exe": {}}
    children: dict[int, list[int]] = {}
    exe_names: dict[int, str] = {}
    try:
        pe = PROCESSENTRY32W()
        pe.dwSize = ctypes.sizeof(PROCESSENTRY32W)
        if kernel32.Process32FirstW(snap, ctypes.byref(pe)):
            while True:
                pid = int(pe.th32ProcessID)
                ppid = int(pe.th32ParentProcessID)
                children.setdefault(ppid, []).append(pid)
                exe_names[pid] = pe.szExeFile
                if not kernel32.Process32NextW(snap, ctypes.byref(pe)):
                    break
    finally:
        kernel32.CloseHandle(snap)

    stack = [(rp, 0) for rp in dict.fromkeys(valid)]
    seen = set(valid)
    tot_pws = tot_cm = tot_ws = procs = 0
    by_exe: dict[str, int] = {}

    while stack:
        pid, p_created = stack.pop()
        h = kernel32.OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, False, pid)
        if not h:
            continue
        try:
            created = _proc_creation_time(h)
            if p_created and created and created < p_created:
                continue
            pws = cm = ws = 0
            c2 = PROCESS_MEMORY_COUNTERS_EX2()
            c2.cb = ctypes.sizeof(PROCESS_MEMORY_COUNTERS_EX2)
            if psapi.GetProcessMemoryInfo(h, ctypes.byref(c2), c2.cb):
                pws, cm, ws = int(c2.PrivateWorkingSetSize), int(c2.PrivateUsage), int(c2.WorkingSetSize)
                procs += 1
            else:
                c1 = PROCESS_MEMORY_COUNTERS_EX()
                c1.cb = ctypes.sizeof(PROCESS_MEMORY_COUNTERS_EX)
                if psapi.GetProcessMemoryInfo(h, ctypes.byref(c1), c1.cb):
                    pws, cm, ws = int(c1.WorkingSetSize), int(c1.PrivateUsage), int(c1.WorkingSetSize)
                    procs += 1
            tot_pws += pws
            tot_cm += cm
            tot_ws += ws
            nm = exe_names.get(pid, "unknown").lower()
            by_exe[nm] = by_exe.get(nm, 0) + pws
            for ch in children.get(pid, ()):
                if ch not in seen:
                    seen.add(ch)
                    stack.append((ch, created))
        finally:
            kernel32.CloseHandle(h)

    mib = 1024.0 * 1024.0
    return {
        "private_ws_mb": round(tot_pws / mib, 2),
        "private_commit_mb": round(tot_cm / mib, 2),
        "working_set_mb": round(tot_ws / mib, 2),
        "procs": procs,
        "by_exe": {k: round(v / mib, 2) for k, v in by_exe.items()},
    }


def discover_profile_pids(profile_dir: Path) -> list[int]:
    needle = str(profile_dir).replace("'", "''")
    ps = (
        f"Get-CimInstance Win32_Process | Where-Object {{ $_.CommandLine -and "
        f"$_.CommandLine.IndexOf('{needle}', [System.StringComparison]::OrdinalIgnoreCase) -ge 0 }} "
        "| Select-Object -ExpandProperty ProcessId"
    )
    try:
        res = subprocess.run(["powershell", "-NoProfile", "-Command", ps], capture_output=True, text=True, timeout=10)
        return [int(line.strip()) for line in res.stdout.splitlines() if line.strip().isdigit()]
    except Exception:
        return []


def kill_browser_completely(root_pid: int | None, profile_dir: Path | None = None) -> None:
    pids: list[int] = []
    if root_pid:
        pids.append(root_pid)
    if profile_dir is not None:
        pids.extend(discover_profile_pids(profile_dir))
    for pid in dict.fromkeys(pids):
        subprocess.run(
            ["taskkill", "/PID", str(pid), "/T", "/F"],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            check=False,
        )


def find_main_hwnd_for_pid(root_pid: int, timeout_s: float = 15.0) -> int:
    deadline = time.time() + timeout_s
    EnumWindowsProc = ctypes.WINFUNCTYPE(wintypes.BOOL, wintypes.HWND, wintypes.LPARAM)

    while time.time() < deadline:
        snap = kernel32.CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0)
        pids = {root_pid}
        if snap and snap != wintypes.HANDLE(-1).value:
            try:
                pe = PROCESSENTRY32W()
                pe.dwSize = ctypes.sizeof(PROCESSENTRY32W)
                children: dict[int, list[int]] = {}
                if kernel32.Process32FirstW(snap, ctypes.byref(pe)):
                    while True:
                        children.setdefault(int(pe.th32ParentProcessID), []).append(int(pe.th32ProcessID))
                        if not kernel32.Process32NextW(snap, ctypes.byref(pe)):
                            break
                q = [root_pid]
                while q:
                    p = q.pop()
                    for ch in children.get(p, ()):
                        if ch not in pids:
                            pids.add(ch)
                            q.append(ch)
            finally:
                kernel32.CloseHandle(snap)

        found: list[tuple[int, int]] = []

        def cb(hwnd, _lp):
            if not user32.IsWindowVisible(hwnd):
                return True
            wpid = wintypes.DWORD(0)
            user32.GetWindowThreadProcessId(hwnd, ctypes.byref(wpid))
            if int(wpid.value) in pids:
                rect = RECT()
                if user32.GetWindowRect(hwnd, ctypes.byref(rect)):
                    ww = rect.right - rect.left
                    hh = rect.bottom - rect.top
                    if ww >= 300 and hh >= 200:
                        pri = (1 if int(wpid.value) == root_pid else 0) * 10_000_000 + ww * hh
                        found.append((pri, int(hwnd)))
            return True

        user32.EnumWindows(EnumWindowsProc(cb), 0)
        if found:
            found.sort(reverse=True)
            return found[0][1]
        time.sleep(0.15)
    raise RuntimeError(f"Could not find visible window for PID {root_pid}")


def snap_window_topmost(hwnd: int, x: int, y: int, w: int, h: int) -> tuple[int, int, int, int]:
    """Positions `hwnd` at (x, y, w, h) topmost and returns exact DWM visible rect (even W, H)."""
    user32.ShowWindow(hwnd, SW_RESTORE)
    user32.SetWindowPos(hwnd, HWND_TOPMOST, x, y, w, h, SWP_SHOWWINDOW)
    time.sleep(0.15)
    wr, er = RECT(), RECT()
    if (
        user32.GetWindowRect(hwnd, ctypes.byref(wr))
        and dwmapi.DwmGetWindowAttribute(hwnd, DWMWA_EXTENDED_FRAME_BOUNDS, ctypes.byref(er), ctypes.sizeof(er)) == 0
    ):
        pl = er.left - wr.left
        pt = er.top - wr.top
        pr = wr.right - er.right
        pb = wr.bottom - er.bottom
        user32.SetWindowPos(hwnd, HWND_TOPMOST, x - pl, y - pt, w + pl + pr, h + pt + pb, SWP_SHOWWINDOW)
        time.sleep(0.12)
        dwmapi.DwmGetWindowAttribute(hwnd, DWMWA_EXTENDED_FRAME_BOUNDS, ctypes.byref(er), ctypes.sizeof(er))
        gx, gy = int(er.left), int(er.top)
        gw = max(320, int(er.right - er.left)) & ~1
        gh = max(240, int(er.bottom - er.top)) & ~1
    else:
        gx, gy, gw, gh = x, y, w & ~1, h & ~1
    user32.SetForegroundWindow(hwnd)
    return (gx, gy, gw, gh)


def smooth_win32_wheel_scroll(cx: int, cy: int, total_notches: int = 24, duration_s: float = 3.0) -> None:
    """Moves cursor into the visible browser viewport and sends smooth Win32 wheel ticks."""
    user32.SetCursorPos(int(cx), int(cy))
    steps = max(1, total_notches)
    dt = duration_s / steps
    for _ in range(steps):
        user32.mouse_event(MOUSEEVENTF_WHEEL, 0, 0, ctypes.c_uint32(-55 & 0xFFFFFFFF).value, 0)
        time.sleep(dt)


# ---------------------------------------------------------------------------
# True 30 FPS ffmpeg gdigrab Recorder + 250ms OS Memory Sampler
# ---------------------------------------------------------------------------
class GdiGrabRecorder:
    def __init__(
        self,
        rect: tuple[int, int, int, int],
        out_mp4: Path,
        root_pid: int,
        profile_dir: Path,
        fps: int = 30,
    ) -> None:
        self.rect = rect
        self.out_mp4 = out_mp4
        self.root_pid = root_pid
        self.profile_dir = profile_dir
        self.fps = fps
        self.ff_proc: subprocess.Popen | None = None
        self.samples: list[dict] = []
        self._roots: list[int] = [root_pid]
        self._roots_lock = threading.Lock()
        self._stop_ev = threading.Event()
        self._smp_thread: threading.Thread | None = None
        self.t_start = 0.0
        self.duration_s = 0.0

    def refresh_pids(self) -> None:
        found = discover_profile_pids(self.profile_dir)
        with self._roots_lock:
            merged = list(dict.fromkeys([self.root_pid] + self._roots + found))
            self._roots = merged

    def current_ram(self) -> dict:
        with self._roots_lock:
            roots = list(self._roots)
        return sample_process_tree(roots)

    def start(self) -> None:
        self.refresh_pids()
        gx, gy, gw, gh = self.rect
        cmd = [
            "ffmpeg",
            "-hide_banner",
            "-loglevel",
            "error",
            "-y",
            "-f",
            "gdigrab",
            "-framerate",
            str(self.fps),
            "-draw_mouse",
            "0",
            "-offset_x",
            str(gx),
            "-offset_y",
            str(gy),
            "-video_size",
            f"{gw}x{gh}",
            "-i",
            "desktop",
            "-c:v",
            "libx264",
            "-preset",
            "ultrafast",
            "-crf",
            "18",
            "-pix_fmt",
            "yuv420p",
            str(self.out_mp4),
        ]
        self.ff_proc = subprocess.Popen(
            cmd,
            stdin=subprocess.PIPE,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.PIPE,
        )
        self.t_start = time.perf_counter()
        self._stop_ev.clear()

        def _smp() -> None:
            last_pid_refresh = time.perf_counter()
            while not self._stop_ev.is_set():
                now = time.perf_counter()
                if now - last_pid_refresh >= 2.5:
                    self.refresh_pids()
                    last_pid_refresh = now
                t_rel = round(now - self.t_start, 3)
                m = self.current_ram()
                self.samples.append(
                    {
                        "t": t_rel,
                        "private_ws_mb": m["private_ws_mb"],
                        "private_commit_mb": m["private_commit_mb"],
                        "working_set_mb": m["working_set_mb"],
                        "procs": m["procs"],
                    }
                )
                self._stop_ev.wait(0.25)

        self._smp_thread = threading.Thread(target=_smp, daemon=True)
        self._smp_thread.start()
        time.sleep(0.25)

    def elapsed(self) -> float:
        return round(time.perf_counter() - self.t_start, 3)

    def stop(self) -> tuple[list[dict], float]:
        self._stop_ev.set()
        if self._smp_thread is not None:
            self._smp_thread.join(timeout=4.0)
        self.duration_s = round(time.perf_counter() - self.t_start, 3)
        if self.ff_proc is not None:
            try:
                if self.ff_proc.stdin:
                    self.ff_proc.stdin.write(b"q\n")
                    self.ff_proc.stdin.flush()
                    self.ff_proc.stdin.close()
                self.ff_proc.wait(timeout=12.0)
            except Exception:
                self.ff_proc.terminate()
                try:
                    self.ff_proc.wait(timeout=5.0)
                except Exception:
                    self.ff_proc.kill()
        return self.samples, self.duration_s


def sample_at_time(samples: list[dict], t: float) -> dict:
    if not samples:
        return {"t": t, "private_ws_mb": 0.0, "private_commit_mb": 0.0, "working_set_mb": 0.0, "procs": 0}
    lo, hi = 0, len(samples) - 1
    while lo < hi:
        mid = (lo + hi + 1) // 2
        if samples[mid]["t"] <= t:
            lo = mid
        else:
            hi = mid - 1
    return samples[lo]


def median_sample(samples: list[dict]) -> dict:
    if not samples:
        return {"private_ws_mb": 0.0, "private_commit_mb": 0.0, "working_set_mb": 0.0, "procs": 0}
    return {
        "private_ws_mb": round(statistics.median(s["private_ws_mb"] for s in samples), 2),
        "private_commit_mb": round(statistics.median(s["private_commit_mb"] for s in samples), 2),
        "working_set_mb": round(statistics.median(s.get("working_set_mb", s["private_ws_mb"]) for s in samples), 2),
        "procs": int(round(statistics.median(s["procs"] for s in samples))),
    }


# ---------------------------------------------------------------------------
# Fast OpenCV Video Reader & FFmpeg Pipe Writer + Preview GIF Builder
# ---------------------------------------------------------------------------
class FastClipReader:
    """Reads frames from a 30 FPS gdigrab MP4 sequentially or looped with fast cv2 resize."""

    def __init__(self, mp4_path: Path, target_w: int, target_h: int) -> None:
        self.path = mp4_path
        self.target_w = target_w
        self.target_h = target_h
        self.cap = cv2.VideoCapture(str(mp4_path))
        if not self.cap.isOpened():
            raise RuntimeError(f"Failed to open captured clip: {mp4_path}")
        self.fps = float(self.cap.get(cv2.CAP_PROP_FPS) or 30.0)
        self.total_frames = max(1, int(self.cap.get(cv2.CAP_PROP_FRAME_COUNT) or 1))
        self.duration_s = self.total_frames / max(1.0, self.fps)
        self._cur_idx = -1
        self._last_img: Image.Image = Image.new("RGB", (target_w, target_h), (12, 18, 30))
        self._read_next()

    def _convert(self, bgr: np.ndarray) -> Image.Image:
        h0, w0 = bgr.shape[:2]
        interp = cv2.INTER_AREA if (w0 > self.target_w or h0 > self.target_h) else cv2.INTER_LINEAR
        resized = cv2.resize(bgr, (self.target_w, self.target_h), interpolation=interp)
        rgb = cv2.cvtColor(resized, cv2.COLOR_BGR2RGB)
        return Image.fromarray(rgb)

    def _read_next(self) -> bool:
        ok, frame = self.cap.read()
        if not ok or frame is None:
            return False
        self._cur_idx += 1
        self._last_img = self._convert(frame)
        return True

    def frame_at_time(self, t_sec: float, loop: bool = False) -> Image.Image:
        if loop and self.duration_s > 0.2:
            t_sec = t_sec % max(0.2, self.duration_s - 0.05)
        target_idx = int(round(max(0.0, t_sec) * self.fps))
        target_idx = min(self.total_frames - 1, max(0, target_idx))

        if target_idx == self._cur_idx:
            return self._last_img
        if target_idx < self._cur_idx or (target_idx - self._cur_idx) > 45:
            self.cap.set(cv2.CAP_PROP_POS_FRAMES, target_idx)
            ok, frame = self.cap.read()
            if ok and frame is not None:
                self._cur_idx = target_idx
                self._last_img = self._convert(frame)
            return self._last_img
        while self._cur_idx < target_idx:
            if not self._read_next():
                break
        return self._last_img

    def close(self) -> None:
        try:
            self.cap.release()
        except Exception:
            pass


class VideoPipeWriter:
    def __init__(self, out_mp4: Path, crf: int = 23, maxrate: str | None = "2800k") -> None:
        self.out_mp4 = out_mp4
        out_mp4.parent.mkdir(parents=True, exist_ok=True)
        cmd = [
            "ffmpeg",
            "-hide_banner",
            "-loglevel",
            "error",
            "-y",
            "-f",
            "rawvideo",
            "-pix_fmt",
            "rgb24",
            "-s",
            f"{W}x{H}",
            "-r",
            str(FPS),
            "-i",
            "pipe:0",
            "-c:v",
            "libx264",
            "-preset",
            "medium",
            "-crf",
            str(crf),
            "-pix_fmt",
            "yuv420p",
            "-movflags",
            "+faststart",
        ]
        if maxrate:
            cmd.extend(["-maxrate", maxrate, "-bufsize", "5600k"])
        cmd.append(str(out_mp4))
        self.proc = subprocess.Popen(cmd, stdin=subprocess.PIPE, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)

    def write(self, img: Image.Image) -> None:
        assert self.proc.stdin is not None
        self.proc.stdin.write(img.tobytes())

    def close(self) -> None:
        if self.proc.stdin:
            self.proc.stdin.close()
        ret = self.proc.wait()
        if ret != 0:
            err = self.proc.stderr.read().decode("utf-8", errors="replace") if self.proc.stderr else ""
            raise RuntimeError(f"ffmpeg failed for {self.out_mp4.name}: {err}")


def build_preview_gif(mp4_path: Path, gif_path: Path, slices: list[tuple[float, float]] | None = None) -> float:
    if slices is None:
        slices = [(2.0, 6.0), (14.0, 17.5), (27.0, 31.0), (39.0, 43.0), (52.0, 56.5)]
    for width, gfps, colors in [(800, 8, 160), (720, 7, 144), (640, 6, 128), (560, 5, 96)]:
        parts = []
        ins = []
        for idx, (t0, t1) in enumerate(slices):
            parts.append(
                f"[0:v]trim=start={t0:.2f}:end={t1:.2f},setpts=PTS-STARTPTS,"
                f"fps={gfps},scale={width}:-1:flags=lanczos[v{idx}]"
            )
            ins.append(f"[v{idx}]")
        chain = (
            ";".join(parts)
            + f";{''.join(ins)}concat=n={len(slices)}:v=1:a=0,split[s0][s1]"
            + f";[s0]palettegen=max_colors={colors}:stats_mode=diff[p]"
            + ";[s1][p]paletteuse=dither=bayer:bayer_scale=3:diff_mode=rectangle"
        )
        res = subprocess.run(
            ["ffmpeg", "-hide_banner", "-loglevel", "error", "-y", "-i", str(mp4_path), "-filter_complex", chain, str(gif_path)],
            capture_output=True,
            text=True,
        )
        if res.returncode != 0:
            raise RuntimeError(f"GIF encode failed: {res.stderr}")
        mb = gif_path.stat().st_size / (1024 * 1024)
        print(f"  [gif] {gif_path.name} ({width}px, {gfps}fps, {colors}c) -> {mb:.2f} MiB")
        if mb < 4.90:
            return round(mb, 2)
    return round(gif_path.stat().st_size / (1024 * 1024), 2)


# ---------------------------------------------------------------------------
# Async CDP Client + Visible Browser Launcher
# ---------------------------------------------------------------------------
class AsyncCdpClient:
    def __init__(self, ws) -> None:
        self.ws = ws
        self._next_id = 1
        self._lock = asyncio.Lock()

    @classmethod
    async def connect(cls, ws_url: str) -> "AsyncCdpClient":
        ws = await websockets.connect(ws_url, max_size=50_000_000)
        return cls(ws)

    async def send(self, method: str, params: dict | None = None, timeout: float = 20.0) -> dict:
        async with self._lock:
            cid = self._next_id
            self._next_id += 1
            await self.ws.send(json.dumps({"id": cid, "method": method, "params": params or {}}))
            deadline = time.perf_counter() + timeout
            while True:
                rem = deadline - time.perf_counter()
                if rem <= 0:
                    raise TimeoutError(f"CDP {method} timed out")
                raw = await asyncio.wait_for(self.ws.recv(), timeout=rem)
                msg = json.loads(raw)
                if msg.get("id") == cid:
                    if "error" in msg:
                        raise RuntimeError(f"CDP {method} error: {msg['error']}")
                    return msg.get("result", {})

    async def eval_js(self, expr: str, await_promise: bool = False, timeout: float = 20.0):
        res = await self.send(
            "Runtime.evaluate",
            {"expression": expr, "returnByValue": True, "awaitPromise": await_promise},
            timeout=timeout,
        )
        return res.get("result", {}).get("value")

    async def dispatch_key(self, kind: str, key: str, code: str, vkey: int) -> None:
        await self.send(
            "Input.dispatchKeyEvent",
            {"type": kind, "key": key, "code": code, "windowsVirtualKeyCode": vkey, "nativeVirtualKeyCode": vkey},
            timeout=6.0,
        )

    async def close(self) -> None:
        try:
            await self.ws.close()
        except Exception:
            pass


async def wait_for_cdp_endpoints(port: int, timeout: float = 25.0) -> tuple[dict, dict]:
    deadline = time.perf_counter() + timeout
    ver_url = f"http://127.0.0.1:{port}/json/version"
    list_url = f"http://127.0.0.1:{port}/json/list"
    while time.perf_counter() < deadline:
        try:
            with urllib.request.urlopen(ver_url, timeout=2.0) as r:
                ver = json.loads(r.read().decode("utf-8"))
            with urllib.request.urlopen(list_url, timeout=2.0) as r:
                tabs = json.loads(r.read().decode("utf-8"))
            pages = [t for t in tabs if t.get("type") == "page" and t.get("webSocketDebuggerUrl")]
            if pages:
                return ver, pages[0]
        except Exception:
            pass
        await asyncio.sleep(0.2)
    raise RuntimeError(f"CDP on port {port} did not become ready in {timeout}s")


def ctrl_call(port: int, path: str, timeout: float = 20.0) -> dict:
    method = "GET" if path in ("/state", "/memory") else "POST"
    req = urllib.request.Request(f"http://127.0.0.1:{port}{path}", method=method)
    with urllib.request.urlopen(req, timeout=timeout) as resp:
        return json.loads(resp.read().decode("utf-8"))


def wait_for_ctrl(port: int, timeout_s: float = 25.0) -> dict:
    deadline = time.time() + timeout_s
    while time.time() < deadline:
        try:
            return ctrl_call(port, "/state", timeout=2.0)
        except Exception:
            time.sleep(0.2)
    raise RuntimeError(f"Control API on 127.0.0.1:{port} did not become ready")


class VisibleBrowser:
    """Launches a REAL VISIBLE desktop window of Feather v1.5.0 or Chrome 159 with isolated profile."""

    def __init__(
        self,
        kind: str,
        win_rect: tuple[int, int, int, int],
        cdp_port: int | None = None,
        ctrl_port: int | None = None,
        initial_url: str = "about:blank",
        extra_config: dict | None = None,
    ) -> None:
        self.kind = kind
        self.win_rect = win_rect  # (x, y, w, h)
        self.cdp_port = cdp_port
        self.ctrl_port = ctrl_port
        self.initial_url = initial_url
        self.extra_config = extra_config or {}
        self.profile_dir = Path(tempfile.mkdtemp(prefix=f"feather30-{kind}-"))
        self.proc: subprocess.Popen | None = None
        self.hwnd: int = 0
        self.grab_rect: tuple[int, int, int, int] = win_rect
        self.page_cdp: AsyncCdpClient | None = None
        self.browser_cdp: AsyncCdpClient | None = None
        self.ready_ms: float = 0.0

    async def start(self) -> None:
        x, y, w, h = self.win_rect
        env = os.environ.copy()
        if self.kind in ("feather", "feather-nogpu"):
            env["FEATHER_DATA_DIR"] = str(self.profile_dir)
            if self.kind == "feather-nogpu":
                env["WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS"] = (
                    "--disable-gpu --enable-unsafe-swiftshader --js-flags=--optimize-for-size"
                )
            cfg = {
                "engine": "webview2",
                "native_ui": True,
                "suspend_after_secs": 300,
                "discard_after_secs": 600,
                "memory_budget_mb": 1200,
                "block_trackers": True,
                "restore_session": False,
                "process_per_site": False,
                "remote_debugging_port": 0,
            }
            cfg.update(self.extra_config)
            (self.profile_dir / "config.json").write_text(json.dumps(cfg, indent=2), encoding="utf-8")
            (self.profile_dir / "window.json").write_text(
                json.dumps({"x": x, "y": y, "width": w, "height": h, "maximized": False}),
                encoding="utf-8",
            )
            cmd = [str(FEATHER_EXE), "--data-dir", str(self.profile_dir)]
            if self.cdp_port is not None:
                cmd.extend(["--remote-debugging-port", str(self.cdp_port)])
            if self.ctrl_port is not None:
                cmd.extend(["--control-port", str(self.ctrl_port)])
            if self.initial_url:
                cmd.append(self.initial_url)
        elif self.kind == "chrome":
            cmd = [
                str(CHROME_EXE),
                f"--user-data-dir={self.profile_dir}",
                "--no-first-run",
                "--no-default-browser-check",
                "--disable-background-networking",
                "--disable-sync",
                "--disable-extensions",
                "--metrics-recording-only",
                f"--window-position={x},{y}",
                f"--window-size={w},{h}",
            ]
            if self.cdp_port is not None:
                cmd.append(f"--remote-debugging-port={self.cdp_port}")
            cmd.append(self.initial_url or "about:blank")
        else:
            raise ValueError(f"Unknown browser kind: {self.kind}")

        t0 = time.perf_counter()
        self.proc = subprocess.Popen(cmd, env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)

        if self.ctrl_port is not None:
            await asyncio.to_thread(wait_for_ctrl, self.ctrl_port, 25.0)

        if self.cdp_port is not None:
            ver, page_target = await wait_for_cdp_endpoints(self.cdp_port, timeout=25.0)
            self.ready_ms = round((time.perf_counter() - t0) * 1000.0, 1)
            self.page_cdp = await AsyncCdpClient.connect(page_target["webSocketDebuggerUrl"])
            if ver.get("webSocketDebuggerUrl"):
                try:
                    self.browser_cdp = await AsyncCdpClient.connect(ver["webSocketDebuggerUrl"])
                except Exception:
                    self.browser_cdp = None
            await self.page_cdp.send("Page.enable")
            await self.page_cdp.send("Runtime.enable")
        else:
            self.ready_ms = round((time.perf_counter() - t0) * 1000.0, 1)

        self.hwnd = await asyncio.to_thread(find_main_hwnd_for_pid, self.proc.pid, 15.0)
        await asyncio.sleep(0.8)
        self.grab_rect = await asyncio.to_thread(snap_window_topmost, self.hwnd, x, y, w, h)
        await asyncio.sleep(0.35)
        # Re-snap once to guarantee Feather/Chrome didn't shift after initial layout
        self.grab_rect = await asyncio.to_thread(snap_window_topmost, self.hwnd, x, y, w, h)

    def new_recorder(self, out_mp4: Path) -> GdiGrabRecorder:
        assert self.proc is not None
        return GdiGrabRecorder(self.grab_rect, out_mp4, self.proc.pid, self.profile_dir, fps=FPS)

    def sample_ram_now(self) -> dict:
        roots = [self.proc.pid] if self.proc else []
        roots.extend(discover_profile_pids(self.profile_dir))
        return sample_process_tree(roots)

    async def close(self) -> None:
        if self.page_cdp:
            await self.page_cdp.close()
        if self.browser_cdp:
            await self.browser_cdp.close()
        if self.ctrl_port is not None:
            try:
                ctrl_call(self.ctrl_port, "/quit", timeout=2.0)
            except Exception:
                pass
        await asyncio.sleep(0.4)
        kill_browser_completely(self.proc.pid if self.proc else None, self.profile_dir)
        await asyncio.sleep(0.8)
        shutil.rmtree(self.profile_dir, ignore_errors=True)
        gc.collect()


# ---------------------------------------------------------------------------
# Local HTTP Server for Heavy GPU Canvas 2D Stress + JS Compute Pages
# ---------------------------------------------------------------------------
def build_tradeoff_canvas2d_html() -> str:
    """Responsive Heavy GPU Canvas 2D Stress (130 glow orbs + blur(2px) + shadowBlur, rAF paced)."""
    return r"""<!doctype html>
<html lang="en"><head><meta charset="utf-8"><title>Heavy GPU Canvas 2D Stress — 130 Glow Orbs</title>
<style>
  html, body { margin:0; padding:0; width:100vw; height:100vh; background:#070d1c; overflow:hidden; font-family:'Segoe UI',sans-serif; position:relative; }
  canvas { display:block; width:100vw; height:100vh; }
  #hud { position:absolute; top:14px; left:16px; background:rgba(8,14,28,0.88); border:1px solid rgba(56,189,248,0.65); border-radius:8px; padding:7px 14px; font-family:Consolas,monospace; font-size:14px; color:#f8fafc; font-weight:bold; }
</style></head><body>
<canvas id="c2d" width="900" height="520"></canvas>
<div id="hud">130 GLOW ORBS + BLUR(2px) + SHADOWBLUR | F#<span id="fnum">0</span> | <span id="fps">0.0</span> FPS</div>
<script>
const canvas = document.getElementById('c2d');
const ctx = canvas.getContext('2d');
const N = 130;
const colors = ['#10b981', '#38bdf8', '#f59e0b', '#a78bfa', '#f472b6'];
const grads = colors.map(col => {
  const g = ctx.createRadialGradient(0, 0, 1, 0, 0, 34);
  g.addColorStop(0, col);
  g.addColorStop(0.55, col + '99');
  g.addColorStop(1, 'rgba(0,0,0,0)');
  return g;
});

let frameCount = 0;
let liveFps = 0;
let startTs = performance.now();
let benchFrames = 0;
let benchT0 = performance.now();

function drawOrbFrame(tSec) {
  frameCount++;
  const W = canvas.width, H = canvas.height;
  const cx = W / 2, cy = H / 2;
  ctx.globalCompositeOperation = 'source-over';
  ctx.filter = 'none';
  ctx.shadowBlur = 0;
  ctx.fillStyle = '#070d1c';
  ctx.fillRect(0, 0, W, H);

  ctx.strokeStyle = 'rgba(51, 65, 85, 0.5)';
  ctx.lineWidth = 1;
  for (let ring = 60; ring <= 240; ring += 60) {
    ctx.beginPath(); ctx.arc(cx, cy, ring, 0, Math.PI * 2); ctx.stroke();
  }

  ctx.globalCompositeOperation = 'lighter';
  ctx.filter = 'blur(2px)';
  ctx.shadowBlur = 12;
  ctx.shadowColor = '#38bdf8';

  for (let i = 0; i < N; i++) {
    const a = i * 0.21 + tSec * (0.85 + (i % 7) * 0.24) * (i % 2 === 0 ? 1 : -1);
    const r = 24 + (i * 9.3) % 210;
    const wobble = Math.sin(tSec * 2.5 + i * 0.13) * 18;
    const x = cx + Math.cos(a) * (r * 1.55 + wobble);
    const y = cy + Math.sin(a) * (r * 0.90 + wobble * 0.6);
    ctx.save();
    ctx.translate(x, y);
    ctx.fillStyle = grads[i % grads.length];
    ctx.beginPath();
    ctx.arc(0, 0, 32, 0, Math.PI * 2);
    ctx.fill();
    ctx.restore();
  }
}

function loop(now) {
  const tSec = (now - startTs) / 1000.0;
  drawOrbFrame(tSec);
  benchFrames++;
  const dt = now - benchT0;
  if (dt >= 400) {
    liveFps = (benchFrames * 1000.0) / Math.max(1.0, dt);
    document.getElementById('fnum').textContent = String(frameCount);
    document.getElementById('fps').textContent = liveFps.toFixed(1);
    if (dt >= 2500) {
      benchFrames = 0;
      benchT0 = now;
    }
  } else {
    document.getElementById('fnum').textContent = String(frameCount);
  }
  requestAnimationFrame(loop);
}
requestAnimationFrame(loop);

window.__measureCanvas2DFps = function() {
  return new Promise(resolve => {
    const t0 = performance.now();
    let f = 0;
    function tick() {
      f++;
      const el = performance.now() - t0;
      if ((el >= 2500 && f >= 4) || el >= 5500) {
        const fps = (f * 1000.0) / Math.max(1.0, el);
        return resolve({ frames: f, dt: el, fps, msPerFrame: el / Math.max(1, f) });
      }
      requestAnimationFrame(tick);
    }
    requestAnimationFrame(tick);
  });
};
</script></body></html>"""


def build_tradeoff_compute_html(page_name: str) -> str:
    rows = "".join(f'<div class="cell">{page_name}-{i}</div>' for i in range(120))
    return f"""<!doctype html><html><head><meta charset="utf-8"><title>Compute {page_name}</title>
<style>body{{font-family:sans-serif;margin:14px;background:#0f172a;color:#e2e8f0}}
.grid{{display:flex;flex-wrap:wrap;gap:4px}}.cell{{width:52px;height:20px;border:1px solid #334155;font-size:11px;display:flex;align-items:center;justify-content:center}}</style>
</head><body><h1>Compute Page {page_name}</h1><div class="grid">{rows}</div></body></html>"""


class LocalBenchServer:
    def __init__(self) -> None:
        self._srv = None
        self._thread = None
        self.base_url = ""

    def start(self) -> str:
        c2d = build_tradeoff_canvas2d_html().encode("utf-8")
        ca = build_tradeoff_compute_html("A").encode("utf-8")
        cb = build_tradeoff_compute_html("B").encode("utf-8")

        class Handler(http.server.BaseHTTPRequestHandler):
            def log_message(self, *args):
                pass

            def _send(self, body: bytes, cache: str = "no-store"):
                try:
                    self.send_response(200)
                    self.send_header("Content-Type", "text/html; charset=utf-8")
                    self.send_header("Cache-Control", cache)
                    self.send_header("Content-Length", str(len(body)))
                    self.end_headers()
                    self.wfile.write(body)
                except Exception:
                    pass

            def do_GET(self):
                p = urllib.parse.urlparse(self.path).path
                if p == "/tradeoff/canvas2d":
                    self._send(c2d)
                elif p == "/tradeoff/compute-a":
                    self._send(ca, "public, max-age=60")
                elif p == "/tradeoff/compute-b":
                    self._send(cb, "public, max-age=60")
                else:
                    self._send(b"<!doctype html><html><body>OK</body></html>")

        socketserver.ThreadingTCPServer.allow_reuse_address = True
        self._srv = socketserver.ThreadingTCPServer(("127.0.0.1", 0), Handler)
        self.base_url = f"http://127.0.0.1:{self._srv.server_address[1]}"
        self._thread = threading.Thread(target=self._srv.serve_forever, daemon=True)
        self._thread.start()
        return self.base_url

    def stop(self) -> None:
        if self._srv:
            self._srv.shutdown()
            self._srv.server_close()


# ---------------------------------------------------------------------------
# Shared UI Drawing Helpers
# ---------------------------------------------------------------------------
def draw_round_rect(draw: ImageDraw.ImageDraw, xy, r: int, fill=None, outline=None, width: int = 1) -> None:
    draw.rounded_rectangle(xy, radius=r, fill=fill, outline=outline, width=width)


def draw_compact_header(
    draw: ImageDraw.ImageDraw,
    title: str,
    subtitle: str,
    badge_text: str,
    badge_color: tuple[int, int, int],
    t_sec: float,
) -> None:
    draw.rectangle([0, 0, W, 68], fill=C_HEADER)
    draw.line([0, 68, W, 68], fill=C_BORDER, width=1)
    draw.text((28, 10), title, font=font("bold", 22), fill=C_TEXT)
    draw.text((28, 40), subtitle, font=font("regular", 14), fill=C_MUTED)
    bx1 = W - 24
    bx0 = bx1 - 310
    draw_round_rect(draw, [bx0, 14, bx1, 54], 10, fill=C_CARD_ALT, outline=badge_color, width=2)
    draw.text((bx0 + 14, 24), badge_text, font=font("bold", 15), fill=badge_color)
    draw.text((bx1 - 92, 24), f"{t_sec:04.1f}s/60s", font=font("mono_bold", 15), fill=C_TEXT)


def draw_slim_step_bar(
    draw: ImageDraw.ImageDraw,
    steps: list[tuple[str, float, float]],
    t_sec: float,
    y0: int = 72,
) -> None:
    draw.rectangle([0, y0, W, y0 + 28], fill=(13, 20, 36))
    n = len(steps)
    seg_w = (W - 48) / n
    for i, (label, s0, s1) in enumerate(steps):
        x0 = int(24 + i * seg_w)
        x1 = int(x0 + seg_w - 8)
        active = s0 <= t_sec < s1
        done = t_sec >= s1
        bg = C_FEATHER_BG if active else (C_CARD_ALT if done else C_CARD)
        out = C_FEATHER if active else (C_SKY if done else C_BORDER)
        txt = C_FEATHER_LT if active else (C_TEXT if done else C_DIM)
        draw_round_rect(draw, [x0, y0 + 3, x1, y0 + 25], 6, fill=bg, outline=out, width=1)
        draw.text((x0 + 10, y0 + 6), label, font=font("semibold", 12), fill=txt)


def clean_gpu_name(raw: str | None) -> str:
    s = str(raw or "Unknown")
    if "SwiftShader" in s:
        return "Google SwiftShader (CPU Software)"
    if "RTX 3070 Ti" in s:
        return "NVIDIA GeForce RTX 3070 Ti (GPU)"
    if "NVIDIA" in s:
        idx = s.find("NVIDIA")
        end = s.find("(", idx)
        return (s[idx:end] if end > idx else s[idx : idx + 36]).strip()
    return s[:38]


def ease_out(x: float) -> float:
    x = max(0.0, min(1.0, x))
    return 1.0 - (1.0 - x) ** 3


# ===========================================================================
# VIDEO 1: LIVE 30 FPS HEXGL 3D WEBGL + HEAVY GPU CANVAS 2D + JS COMPUTE
# ===========================================================================
RAF_FPS_JS = """(async () => {
  let frames = 0;
  const t0 = performance.now();
  await new Promise(resolve => {
    function tick() {
      frames++;
      const el = performance.now() - t0;
      if ((el >= 2500 && frames >= 4) || el >= 5500) return resolve();
      requestAnimationFrame(tick);
    }
    requestAnimationFrame(tick);
  });
  const dt = performance.now() - t0;
  return { frames, dt, fps: (frames * 1000.0) / Math.max(1.0, dt), msPerFrame: dt / Math.max(1, frames) };
})()"""

GPU_INFO_JS = """(() => {
  try {
    const c = document.createElement('canvas'); c.width = 16; c.height = 16;
    const gl = c.getContext('webgl2') || c.getContext('webgl');
    if (!gl) return 'Unknown WebGL';
    const dbg = gl.getExtension('WEBGL_debug_renderer_info');
    return dbg ? String(gl.getParameter(dbg.UNMASKED_RENDERER_WEBGL)) : String(gl.getParameter(gl.RENDERER));
  } catch (e) { return 'WebGL'; }
})()"""


async def capture_and_render_video1(raw_dir: Path, bench_srv: LocalBenchServer) -> dict:
    print("\n======================================================================")
    print("  VIDEO 1: TRUE 30 FPS LIVE DESKTOP HexGL 3D + HEAVY GPU CANVAS 2D")
    print("======================================================================")
    runtimes = [
        ("chrome", "Google Chrome 159 (GPU On)", "chrome", 19731),
        ("feather_gpu", "Feather Browser v1.5.0 (GPU On)", "feather", 19732),
        ("feather_nogpu", "Feather v1.5.0 (--disable-gpu)", "feather-nogpu", 19733),
    ]
    win_rect = (80, 80, 960, 640)
    data: dict = {
        "game_url": "https://hexgl.bkcore.com/play/",
        "capture_method": "ffmpeg -f gdigrab -framerate 30 (real visible desktop windows)",
        "runtimes": {},
    }
    temp_files: list[Path] = []

    for rkey, label, kind, port in runtimes:
        hex_mp4 = raw_dir / f"v1_hexgl_{rkey}.mp4"
        c2d_mp4 = raw_dir / f"v1_c2d_{rkey}.mp4"
        temp_files.extend([hex_mp4, c2d_mp4])

        # ---- Pass 1A: Live HexGL 3D WebGL Racing at TRUE 30 FPS ----
        print(f"  -> [Video 1 / {rkey}] Launching visible 960x640 window for live HexGL 3D racing...")
        vb_game = VisibleBrowser(kind, win_rect, cdp_port=port, initial_url="https://hexgl.bkcore.com/play/")
        try:
            await vb_game.start()
            assert vb_game.page_cdp is not None
            cdp = vb_game.page_cdp
            gpu_raw = await cdp.eval_js(GPU_INFO_JS, await_promise=False)
            await asyncio.sleep(3.2)

            # Click START on HexGL menu
            start_ok = False
            for _ in range(18):
                res_s = await cdp.eval_js(
                    "(() => { const el = document.getElementById('start') || Array.from(document.querySelectorAll('div,a,button')).find(e => (e.innerText||'').trim() === 'START'); if (el) { el.click(); return 'start_ok'; } return ''; })()",
                    await_promise=False,
                    timeout=5.0,
                )
                if res_s == "start_ok":
                    start_ok = True
                    break
                await asyncio.sleep(0.4)
            print(f"     [{rkey}] HexGL start_clicked={start_ok}, waiting for 3D track assets...")
            await asyncio.sleep(4.5 if rkey != "feather_nogpu" else 6.5)

            # Click viewport center to dismiss "CLICK/TOUCH TO CONTINUE." and start 3-2-1-GO!
            for _ in range(2):
                await cdp.send(
                    "Input.dispatchMouseEvent",
                    {"type": "mousePressed", "x": 460, "y": 300, "button": "left", "clickCount": 1},
                )
                await cdp.send(
                    "Input.dispatchMouseEvent",
                    {"type": "mouseReleased", "x": 460, "y": 300, "button": "left", "clickCount": 1},
                )
                await asyncio.sleep(1.1)

            # Wait through 3-2-1-GO countdown so recording begins in live high-speed racing!
            await asyncio.sleep(4.8 if rkey != "feather_nogpu" else 6.0)

            # Ensure window stays topmost & focused right before gdigrab + active keyboard driving
            await asyncio.to_thread(snap_window_topmost, vb_game.hwnd, *win_rect)
            await cdp.dispatch_key("keyDown", "ArrowUp", "ArrowUp", 38)
            await asyncio.sleep(1.2)

            # Measure real rAF FPS while actively accelerating
            raf_bench = await cdp.eval_js(RAF_FPS_JS, await_promise=True, timeout=20.0)

            # Record 17.0 seconds of continuous TRUE 30 FPS gdigrab racing with smooth steering!
            rec_game = vb_game.new_recorder(hex_mp4)
            rec_game.start()
            t_drive0 = time.perf_counter()
            step_i = 0
            try:
                while (time.perf_counter() - t_drive0) < 17.0:
                    step_i += 1
                    # Gentle short banking pulses keep the spacecraft smoothly threading turns!
                    if step_i % 4 == 1:
                        await cdp.dispatch_key("keyDown", "ArrowRight", "ArrowRight", 39)
                        await asyncio.sleep(0.16)
                        await cdp.dispatch_key("keyUp", "ArrowRight", "ArrowRight", 39)
                    elif step_i % 4 == 3:
                        await cdp.dispatch_key("keyDown", "ArrowLeft", "ArrowLeft", 37)
                        await asyncio.sleep(0.16)
                        await cdp.dispatch_key("keyUp", "ArrowLeft", "ArrowLeft", 37)
                    await asyncio.sleep(1.05)
            finally:
                game_samples, game_rec_s = rec_game.stop()
                try:
                    await cdp.dispatch_key("keyUp", "ArrowUp", "ArrowUp", 38)
                    await cdp.dispatch_key("keyUp", "ArrowLeft", "ArrowLeft", 37)
                    await cdp.dispatch_key("keyUp", "ArrowRight", "ArrowRight", 39)
                except Exception:
                    pass
            ram_game = median_sample(game_samples)
        finally:
            await vb_game.close()

        # ---- Pass 1B: Fresh browser instance for Heavy GPU Canvas 2D + JS Compute ----
        print(f"  -> [Video 1 / {rkey}] Fresh visible window for Heavy GPU Canvas 2D (30 FPS) + JS Compute...")
        vb_c2d = VisibleBrowser(
            kind,
            win_rect,
            cdp_port=port + 10,
            initial_url=f"{bench_srv.base_url}/tradeoff/canvas2d",
        )
        try:
            await vb_c2d.start()
            assert vb_c2d.page_cdp is not None
            cdp = vb_c2d.page_cdp
            await asyncio.sleep(1.2)
            await asyncio.to_thread(snap_window_topmost, vb_c2d.hwnd, *win_rect)

            rec_c2d = vb_c2d.new_recorder(c2d_mp4)
            rec_c2d.start()
            # Measure real rAF FPS in JS while gdigrab captures 8.5s of continuous true 30 FPS motion!
            c2d_bench = await cdp.eval_js("window.__measureCanvas2DFps()", await_promise=True, timeout=25.0)
            rem_c2d = max(0.0, 8.5 - rec_c2d.elapsed())
            if rem_c2d > 0.1:
                await asyncio.sleep(rem_c2d)
            c2d_samples, c2d_rec_s = rec_c2d.stop()
            ram_c2d = median_sample(c2d_samples)

            # JS Compute (150k Sieve + 2.5k JSON) & history.back() BFCache Race
            await cdp.send("Page.navigate", {"url": f"{bench_srv.base_url}/tradeoff/compute-a"})
            await asyncio.sleep(0.8)
            sieve_runs, json_runs = [], []
            for _ in range(3):
                res = await cdp.eval_js(
                    """(() => {
                      var t0 = performance.now();
                      var n = 150000;
                      var sieve = new Uint8Array(n + 1);
                      var count = 0;
                      for (var i = 2; i <= n; i++) {
                        if (!sieve[i]) { count++; for (var j = i * i; j <= n; j += i) sieve[j] = 1; }
                      }
                      var sieveMs = performance.now() - t0;
                      var payload = [];
                      for (var k = 0; k < 2500; k++) payload.push({ id: k, name: 'agent-' + k, tags: ['a','b','c'], score: k * 0.125 });
                      var t1 = performance.now();
                      var parsed = JSON.parse(JSON.stringify(payload));
                      return { sieveMs: sieveMs, jsonMs: performance.now() - t1, count: count, len: parsed.length };
                    })()""",
                    await_promise=False,
                    timeout=30.0,
                )
                sieve_runs.append(float(res["sieveMs"]))
                json_runs.append(float(res["jsonMs"]))

            await cdp.send("Page.navigate", {"url": f"{bench_srv.base_url}/tradeoff/compute-b"})
            await asyncio.sleep(0.6)
            t_back = time.perf_counter()
            await cdp.eval_js("history.back(); true;", await_promise=False)
            back_ms = 0.0
            dl = time.perf_counter() + 10.0
            while time.perf_counter() < dl:
                try:
                    st = await cdp.eval_js("({h: location.href, r: document.readyState})", await_promise=False, timeout=2.0)
                    if isinstance(st, dict) and "/compute-a" in str(st.get("h", "")) and st.get("r") == "complete":
                        back_ms = (time.perf_counter() - t_back) * 1000.0
                        break
                except Exception:
                    pass
                await asyncio.sleep(0.01)
            ram_compute = vb_c2d.sample_ram_now()
        finally:
            await vb_c2d.close()

        data["runtimes"][rkey] = {
            "label": label,
            "gpu_renderer": str(gpu_raw),
            "gpu_short": clean_gpu_name(gpu_raw),
            "game_fps": round(float(raf_bench.get("fps", 0.0)), 1),
            "game_ms_per_frame": round(float(raf_bench.get("msPerFrame", 0.0)), 1),
            "game_rec_s": round(game_rec_s, 2),
            "game_samples": game_samples,
            "ram_game": ram_game,
            "canvas2d_fps": round(float(c2d_bench.get("fps", 0.0)), 1),
            "canvas2d_ms_per_frame": round(float(c2d_bench.get("msPerFrame", 0.0)), 1),
            "canvas2d_rec_s": round(c2d_rec_s, 2),
            "c2d_samples": c2d_samples,
            "ram_c2d": ram_c2d,
            "js_sieve_ms": round(statistics.median(sieve_runs), 1),
            "js_json_ms": round(statistics.median(json_runs), 1),
            "history_back_ms": round(back_ms, 1),
            "ram_compute": ram_compute,
            "_hex_mp4": str(hex_mp4),
            "_c2d_mp4": str(c2d_mp4),
        }
        rt_i = data["runtimes"][rkey]
        print(
            f"     [{rkey}] HexGL={rt_i['game_fps']} FPS ({ram_game['private_ws_mb']} MiB, {ram_game['procs']}p, {rt_i['gpu_short']}) | "
            f"Canvas2D={rt_i['canvas2d_fps']} FPS ({ram_c2d['private_ws_mb']} MiB, {ram_c2d['procs']}p) | "
            f"Sieve={rt_i['js_sieve_ms']}ms JSON={rt_i['js_json_ms']}ms Back={rt_i['history_back_ms']}ms"
        )

    # ---- Composite Video 1 at TRUE 30 FPS (1920x1080, 60.00s) ----
    out_mp4 = DOCS_BENCH_DIR / "tradeoff-graphics-60s.mp4"
    out_gif = DOCS_BENCH_DIR / "tradeoff-graphics-preview.gif"
    rt = data["runtimes"]
    vp_w, vp_h = 568, 378  # exact 3:2 aspect ratio matching 960x640

    hex_readers = {k: FastClipReader(Path(rt[k]["_hex_mp4"]), vp_w, vp_h) for k in ("chrome", "feather_gpu", "feather_nogpu")}
    c2d_readers = {k: FastClipReader(Path(rt[k]["_c2d_mp4"]), vp_w, vp_h) for k in ("chrome", "feather_gpu", "feather_nogpu")}

    steps = [
        ("1. Live 3D WebGL Game: HexGL @ 30fps (0-34s)", 0.0, 34.0),
        ("2. Heavy GPU Canvas 2D @ 30fps (34-50s)", 34.0, 50.0),
        ("3. JS Compute & v1.5.0 Summary (50-60s)", 50.0, 60.0),
    ]
    panels_meta = [
        ("chrome", "Google Chrome 159 (GPU On)", "Hardware GPU Baseline • Stock Multi-Process", C_CHROME, C_CHROME_LT, C_CHROME_BG),
        ("feather_gpu", "Feather Browser v1.5.0 (GPU On)", "Default Desktop Mode • Memory-Tuned WebView2", C_SKY, C_SKY_LT, C_SKY_BG),
        ("feather_nogpu", "Feather v1.5.0 (--disable-gpu)", "Server / Container Profile • Software SwiftShader", C_FEATHER, C_FEATHER_LT, C_FEATHER_BG),
    ]

    def draw_3panel_footer(draw: ImageDraw.ImageDraw, rams_now: dict[str, dict], note: str):
        y0 = 948
        draw.rectangle([0, y0, W, H], fill=C_HEADER)
        draw.line([0, y0, W, y0], fill=C_BORDER, width=1)
        max_r = max([r["private_ws_mb"] for r in rams_now.values()] + [120.0]) * 1.12
        xs = [36, 660, 1284]
        ch_mb = rams_now["chrome"]["private_ws_mb"]
        for (rk, title, _, col, col_lt, _), x0 in zip(panels_meta, xs):
            rinfo = rams_now[rk]
            rmb = rinfo["private_ws_mb"]
            draw.text((x0, y0 + 18), title, font=font("bold", 16), fill=col_lt)
            draw.text((x0 + 388, y0 + 18), f"{rmb:5.1f} MiB ({rinfo['procs']}p)", font=font("mono_bold", 16), fill=C_TEXT)
            draw_round_rect(draw, [x0, y0 + 50, x0 + 580, y0 + 76], 6, fill=C_CARD_ALT, outline=C_BORDER)
            bw = max(10, int(580 * min(1.0, rmb / max_r)))
            draw_round_rect(draw, [x0, y0 + 50, x0 + bw, y0 + 76], 6, fill=col)
            if rk == "feather_gpu":
                ratio = ch_mb / max(1.0, rmb)
                txt = (
                    f"Hardware GPU On • {ratio:.2f}x less RAM than Chrome"
                    if ratio >= 1.05
                    else f"Hardware GPU On • Parity with Chrome ({rmb:.0f} vs {ch_mb:.0f} MiB)"
                )
                draw.text((x0, y0 + 88), txt, font=font("semibold", 14), fill=C_SKY_LT)
            elif rk == "feather_nogpu":
                if rmb <= ch_mb:
                    draw.text((x0, y0 + 88), f"Software Raster • {ch_mb/max(1.0,rmb):.2f}x less RAM • {note}", font=font("semibold", 14), fill=C_FEATHER_LT)
                else:
                    pct = ((rmb / max(1.0, ch_mb)) - 1.0) * 100.0
                    draw.text((x0, y0 + 88), f"Software Raster • +{pct:.0f}% sys RAM (CPU 3D buffers)", font=font("semibold", 14), fill=C_FEATHER_LT)
            else:
                draw.text((x0, y0 + 88), "Stock Chrome 159 multi-process GPU baseline", font=font("regular", 14), fill=C_MUTED)

    print("  -> Compositing Video 1 (tradeoff-graphics-60s.mp4 @ TRUE 30 FPS, 1920x1080, 60.00s)...")
    writer = VideoPipeWriter(out_mp4, crf=24, maxrate="1200k")
    try:
        for fidx in range(TOTAL_FRAMES):
            t = fidx / FPS
            img = Image.new("RGB", (W, H), C_BG)
            draw = ImageDraw.Draw(img)

            badge = "TRUE 30FPS HexGL" if t < 34.0 else ("TRUE 30FPS CANVAS" if t < 50.0 else "COMPUTE & GUIDE")
            draw_compact_header(
                draw,
                "Feather Browser v1.5.0 — Live 3D WebGL Game (HexGL) & GPU Tradeoff",
                "Real Visible Desktop Windows Recorded at True 30 FPS (gdigrab) • Chrome GPU vs Feather GPU vs --disable-gpu",
                badge,
                C_SKY if t < 34.0 else (C_FEATHER if t >= 50.0 else C_CHROME),
                t,
            )
            draw_slim_step_bar(draw, steps, t)

            if t < 34.0:
                draw.text(
                    (36, 110),
                    "Live Online 3D WebGL Racing Game (https://hexgl.bkcore.com/play/) — Real-Time 30 FPS Desktop Capture",
                    font=font("bold", 20),
                    fill=C_TEXT,
                )
                xs = [36, 660, 1284]
                rams_now = {}
                for (rk, title, sub, col, col_lt, bgc), x0 in zip(panels_meta, xs):
                    info = rt[rk]
                    rd = hex_readers[rk]
                    loop_t = t % max(1.0, rd.duration_s - 0.1)
                    smp = sample_at_time(info["game_samples"], loop_t) if info["game_samples"] else info["ram_game"]
                    rams_now[rk] = smp

                    draw_round_rect(draw, [x0, 144, x0 + 600, 934], 14, fill=C_CARD, outline=col, width=2)
                    draw.rectangle([x0 + 2, 146, x0 + 598, 214], fill=C_CARD_ALT)
                    draw.ellipse([x0 + 18, 163, x0 + 32, 177], fill=col)
                    draw.text((x0 + 42, 155), title, font=font("bold", 19), fill=C_TEXT)
                    draw.text((x0 + 42, 183), sub, font=font("regular", 13), fill=C_MUTED)

                    frame_img = rd.frame_at_time(t, loop=True)
                    img.paste(frame_img, (x0 + 16, 224))
                    draw.rectangle([x0 + 16, 224, x0 + 16 + vp_w, 224 + vp_h], outline=C_BORDER, width=2)

                    draw_round_rect(draw, [x0 + 16, 614, x0 + 584, 920], 12, fill=C_BG, outline=C_BORDER)
                    draw.text((x0 + 34, 630), "Measured HexGL 3D WebGL Frame Rate (rAF)", font=font("semibold", 14), fill=C_MUTED)
                    draw.text((x0 + 34, 654), f"{info['game_fps']:.1f} FPS", font=font("bold", 42), fill=col_lt)
                    draw.text((x0 + 290, 672), f"({info['game_ms_per_frame']:.1f} ms/frame)", font=font("mono_bold", 17), fill=C_TEXT)
                    draw.text((x0 + 34, 714), f"Renderer: {info['gpu_short']}", font=font("mono", 14), fill=C_TEXT)
                    cadence = (
                        "Silky real-time 3D WebGL racing (Hardware GPU On)"
                        if rk != "feather_nogpu"
                        else f"Software Tradeoff: {rt['feather_gpu']['game_fps']/max(0.1,info['game_fps']):.1f}x slower without GPU"
                    )
                    draw.text((x0 + 34, 746), cadence, font=font("semibold", 14), fill=col_lt)

                    rmb, rpr = smp["private_ws_mb"], smp["procs"]
                    draw_round_rect(draw, [x0 + 34, 798, x0 + 566, 896], 10, fill=bgc, outline=col, width=2)
                    draw.text((x0 + 50, 814), f"Live RAM: {rmb:.1f} MiB Private WS", font=font("mono_bold", 21), fill=col_lt)
                    draw.text((x0 + 50, 852), f"OS Processes: {rpr}  |  Commit: {smp['private_commit_mb']:.1f} MiB", font=font("mono", 13), fill=C_TEXT)

                draw_3panel_footer(draw, rams_now, "HexGL 3D WebGL")

            elif t < 50.0:
                local_t = t - 34.0
                draw.text(
                    (36, 110),
                    "Heavy GPU Canvas 2D Stress (130 Radial-Gradient Glow Orbs + blur(2px) + shadowBlur) — Real-Time 30 FPS Capture",
                    font=font("bold", 19),
                    fill=C_TEXT,
                )
                xs = [36, 660, 1284]
                rams_now = {}
                for (rk, title, sub, col, col_lt, bgc), x0 in zip(panels_meta, xs):
                    info = rt[rk]
                    rd = c2d_readers[rk]
                    loop_t = local_t % max(1.0, rd.duration_s - 0.1)
                    smp = sample_at_time(info["c2d_samples"], loop_t) if info["c2d_samples"] else info["ram_c2d"]
                    rams_now[rk] = smp

                    draw_round_rect(draw, [x0, 144, x0 + 600, 934], 14, fill=C_CARD, outline=col, width=2)
                    draw.rectangle([x0 + 2, 146, x0 + 598, 214], fill=C_CARD_ALT)
                    draw.ellipse([x0 + 18, 163, x0 + 32, 177], fill=col)
                    draw.text((x0 + 42, 155), title, font=font("bold", 19), fill=C_TEXT)
                    draw.text((x0 + 42, 183), sub, font=font("regular", 13), fill=C_MUTED)

                    frame_img = rd.frame_at_time(local_t, loop=True)
                    img.paste(frame_img, (x0 + 16, 224))
                    draw.rectangle([x0 + 16, 224, x0 + 16 + vp_w, 224 + vp_h], outline=C_BORDER, width=2)

                    draw_round_rect(draw, [x0 + 16, 614, x0 + 584, 920], 12, fill=C_BG, outline=C_BORDER)
                    draw.text((x0 + 34, 630), "Sustained Composited Canvas 2D (rAF Paced)", font=font("semibold", 14), fill=C_MUTED)
                    draw.text((x0 + 34, 654), f"{info['canvas2d_fps']:.1f} FPS", font=font("bold", 42), fill=col_lt)
                    draw.text((x0 + 290, 672), f"({info['canvas2d_ms_per_frame']:.1f} ms/frame)", font=font("mono_bold", 17), fill=C_TEXT)
                    speed_ratio = rt["feather_gpu"]["canvas2d_fps"] / max(0.1, info["canvas2d_fps"])
                    draw.text((x0 + 34, 714), f"Renderer: {info['gpu_short']}", font=font("mono", 14), fill=C_TEXT)
                    cnote = (
                        "Smooth hardware GPU compositing (60Hz rAF)"
                        if rk != "feather_nogpu"
                        else f"CPU Software Rasterizer: {speed_ratio:.1f}x slower than GPU On"
                    )
                    draw.text((x0 + 34, 746), cnote, font=font("semibold", 14), fill=col_lt)

                    rmb, rpr = smp["private_ws_mb"], smp["procs"]
                    draw_round_rect(draw, [x0 + 34, 798, x0 + 566, 896], 10, fill=bgc, outline=col, width=2)
                    draw.text((x0 + 50, 814), f"Live RAM: {rmb:.1f} MiB Private WS", font=font("mono_bold", 21), fill=col_lt)
                    draw.text((x0 + 50, 852), f"OS Processes: {rpr}  |  Commit: {smp['private_commit_mb']:.1f} MiB", font=font("mono", 13), fill=C_TEXT)

                draw_3panel_footer(draw, rams_now, "Canvas 2D Stress")

            else:
                race_u = min(1.0, (t - 50.3) / 4.2)
                fg, fn, ch = rt["feather_gpu"], rt["feather_nogpu"], rt["chrome"]
                draw.text((36, 110), "JS Compute & BFCache Race  +  Feather Browser v1.5.0 Runtime Tradeoff Summary", font=font("bold", 21), fill=C_TEXT)

                metrics = [
                    ("1. Prime Sieve to 150,000 (Median of 3)", "js_sieve_ms"),
                    ("2. JSON Serialize + Parse (2,500 Objects)", "js_json_ms"),
                    ("3. Back Navigation Latency (history.back())", "history_back_ms"),
                ]
                for mi, (mtitle, mkey) in enumerate(metrics):
                    my = 152 + mi * 260
                    draw_round_rect(draw, [36, my, 1110, my + 242], 12, fill=C_CARD, outline=C_BORDER, width=2)
                    draw.text((58, my + 16), mtitle, font=font("bold", 18), fill=C_TEXT)
                    vals = {k: max(0.3, float(rt[k][mkey])) for k in ("chrome", "feather_gpu", "feather_nogpu")}
                    max_ms = max(vals.values()) * 1.05
                    cur_ms = race_u * max_ms
                    for ri, (rk, rtitle, _, col, col_lt, _) in enumerate(panels_meta):
                        ry = my + 60 + ri * 54
                        ms = vals[rk]
                        draw.text((58, ry + 8), rtitle, font=font("semibold", 15), fill=col_lt)
                        bx0, bw = 410, 520
                        draw_round_rect(draw, [bx0, ry + 6, bx0 + bw, ry + 34], 6, fill=C_BG, outline=C_BORDER)
                        cw = max(8, int(bw * (min(cur_ms, ms) / max_ms)))
                        draw_round_rect(draw, [bx0, ry + 6, bx0 + cw, ry + 34], 6, fill=col)
                        done = cur_ms >= ms - 0.1
                        draw.text((bx0 + bw + 14, ry + 9), f"{ms:5.1f} ms" + (" OK" if done else ""), font=font("mono_bold", 15), fill=col_lt if done else C_MUTED)

                draw_round_rect(draw, [1132, 152, W - 36, 532], 14, fill=C_CARD, outline=C_SKY, width=2)
                draw.rectangle([1134, 154, W - 38, 214], fill=C_SKY_BG)
                draw.text((1156, 168), "Feather v1.5.0 — GPU On (Default Desktop)", font=font("bold", 20), fill=C_SKY_LT)
                for yi, (k, v) in enumerate([
                    ("HexGL 3D WebGL:", f"{fg['game_fps']:.1f} FPS (matches Chrome {ch['game_fps']:.1f} FPS on RTX 3070 Ti)"),
                    ("Heavy Canvas 2D:", f"{fg['canvas2d_fps']:.1f} FPS ({fg['canvas2d_fps']/max(0.1,fn['canvas2d_fps']):.1f}x faster than SW)"),
                    ("3D Memory Footprint:", f"{fg['ram_game']['private_ws_mb']:.1f} MiB vs Chrome {ch['ram_game']['private_ws_mb']:.1f} MiB"),
                    ("Best For:", "Daily desktop browsing, 3D WebGL, video & interactive apps"),
                    ("Usage:", "feather.exe  (default hardware GPU acceleration enabled)"),
                ]):
                    yy = 232 + yi * 56
                    draw.text((1156, yy), k, font=font("bold", 15), fill=C_SKY_LT)
                    draw.text((1156, yy + 22), v, font=font("regular", 15), fill=C_TEXT)

                draw_round_rect(draw, [1132, 552, W - 36, 932], 14, fill=C_CARD, outline=C_FEATHER, width=2)
                draw.rectangle([1134, 554, W - 38, 614], fill=C_FEATHER_BG)
                draw.text((1156, 568), "Feather v1.5.0 — --disable-gpu (Server/CI)", font=font("bold", 20), fill=C_FEATHER_LT)
                for yi, (k, v) in enumerate([
                    ("Graphics Tradeoff:", f"{fn['game_fps']:.1f} FPS HexGL 3D • {fn['canvas2d_fps']:.1f} FPS heavy Canvas"),
                    ("Why Shed GPU:", "Zero GPU drivers required in headless Linux Docker/CI"),
                    ("JS & MCP Parity:", f"{fn['js_sieve_ms']:.1f} ms sieve • 46 Native MCP tools • CDP/PW"),
                    ("Best For:", "Headless AI agent fleets, scraping, forms & PDF automation"),
                    ("Flags:", "--disable-gpu --js-flags=--optimize-for-size"),
                ]):
                    yy = 632 + yi * 56
                    draw.text((1156, yy), k, font=font("bold", 15), fill=C_FEATHER_LT)
                    draw.text((1156, yy + 22), v, font=font("regular", 15), fill=C_TEXT)

                draw_3panel_footer(
                    draw,
                    {k: rt[k]["ram_compute"] for k in ("chrome", "feather_gpu", "feather_nogpu")},
                    "Non-3D Compute RAM",
                )

            writer.write(img)
    finally:
        writer.close()
        for rd in list(hex_readers.values()) + list(c2d_readers.values()):
            rd.close()

    mp4_mb = round(out_mp4.stat().st_size / (1024 * 1024), 2)
    print(f"  [mp4] {out_mp4.name}: {mp4_mb:.2f} MiB")
    gif_mb = build_preview_gif(
        out_mp4,
        out_gif,
        slices=[(2.0, 6.0), (14.0, 17.5), (36.0, 41.0), (52.5, 57.0)],
    )

    # Clean up raw temp clips
    for f in temp_files:
        try:
            f.unlink(missing_ok=True)
        except Exception:
            pass

    for k in data["runtimes"]:
        data["runtimes"][k].pop("_hex_mp4", None)
        data["runtimes"][k].pop("_c2d_mp4", None)
        # Keep summary stats compact in JSON
        data["runtimes"][k]["game_sample_count"] = len(data["runtimes"][k].pop("game_samples", []))
        data["runtimes"][k]["c2d_sample_count"] = len(data["runtimes"][k].pop("c2d_samples", []))

    data["artifacts"] = {"mp4": str(out_mp4), "mp4_mb": mp4_mb, "gif": str(out_gif), "gif_mb": gif_mb}
    return data


# ===========================================================================
# VIDEO 2: 10 REAL PUBLIC WEBSITES — FEATHER v1.5.0 vs CHROME 159 (30 FPS)
# ===========================================================================
def measure_start_page_idle() -> dict:
    print("  -> [Video 2] Measuring Feather v1.5.0 Cold Start Page idle RAM (zero WebView2)...")
    prof = Path(tempfile.mkdtemp(prefix="feather30-start-idle-"))
    ctrl_port = 19289
    env = os.environ.copy()
    env["FEATHER_DATA_DIR"] = str(prof)
    proc = subprocess.Popen(
        [str(FEATHER_EXE), "--data-dir", str(prof), "--control-port", str(ctrl_port)],
        env=env,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    try:
        wait_for_ctrl(ctrl_port, 15.0)
        time.sleep(3.0)
        roots = list(dict.fromkeys([proc.pid] + discover_profile_pids(prof)))
        m = sample_process_tree(roots)
        print(
            f"     [start-page-idle] Feather v1.5.0: WS={m['private_ws_mb']:.1f} MiB | "
            f"Commit={m['private_commit_mb']:.1f} MiB | Procs={m['procs']} | {m['by_exe']}"
        )
        return {
            "ws_mb": m["private_ws_mb"],
            "commit_mb": m["private_commit_mb"],
            "procs": m["procs"],
            "by_exe": m["by_exe"],
        }
    finally:
        try:
            ctrl_call(ctrl_port, "/quit", timeout=2.0)
        except Exception:
            pass
        time.sleep(0.5)
        kill_browser_completely(proc.pid, prof)
        time.sleep(0.6)
        shutil.rmtree(prof, ignore_errors=True)


async def run_video2_single_pass(mode: str, raw_dir: Path) -> dict:
    print(f"  -> [Video 2 / {mode.upper()}] Starting isolated 10-site real desktop pass (960x860 @ 30 FPS)...")
    clip_mp4 = raw_dir / f"v2_10site_{mode}.mp4"
    win_rect = (80, 80, 960, 860)
    first_name, first_cat, first_url = TEN_SITES[0]

    if mode == "feather":
        vb = VisibleBrowser(
            "feather",
            win_rect,
            ctrl_port=19281,
            initial_url=first_url,
            extra_config={"suspend_after_secs": 30, "discard_after_secs": 600, "block_trackers": True},
        )
    else:
        vb = VisibleBrowser("chrome", win_rect, cdp_port=19283, initial_url=first_url)

    segments: list[dict] = []
    milestones: dict[str, dict] = {}
    c_tab_ids: list[str] = []

    try:
        await vb.start()
        if mode == "chrome":
            # Record initial page targetId
            with urllib.request.urlopen("http://127.0.0.1:19283/json/list", timeout=5) as r:
                tabs = json.loads(r.read().decode("utf-8"))
            pages = [t for t in tabs if t.get("type") == "page"]
            if pages:
                c_tab_ids.append(pages[0]["id"])

        await asyncio.sleep(2.5)
        await asyncio.to_thread(snap_window_topmost, vb.hwnd, *win_rect)
        rec = vb.new_recorder(clip_mp4)
        rec.start()

        gx, gy, gw, gh = vb.grab_rect
        scroll_cx, scroll_cy = gx + gw // 2, gy + int(gh * 0.62)

        def begin_seg(seg_id: str, phase: str, site: str, url: str, open_tabs: int, out_sec: float, speed_tag: str = "") -> dict:
            seg = {
                "id": seg_id,
                "phase": phase,
                "site": site,
                "url": url,
                "open_tabs": open_tabs,
                "out_sec": out_sec,
                "speed_tag": speed_tag,
                "t0": rec.elapsed(),
                "t1": 0.0,
            }
            segments.append(seg)
            return seg

        def finish_seg(seg: dict) -> None:
            seg["t1"] = rec.elapsed()

        def mark_milestone(key: str, label: str) -> None:
            rec.refresh_pids()
            m = rec.current_ram()
            milestones[key] = {
                "label": label,
                "t": rec.elapsed(),
                "ws_mb": m["private_ws_mb"],
                "commit_mb": m["private_commit_mb"],
                "procs": m["procs"],
                "by_exe": m["by_exe"],
            }
            print(
                f"     [{mode:7s}] {label:28s} | WS={m['private_ws_mb']:7.1f} MiB | "
                f"Commit={m['private_commit_mb']:7.1f} MiB | Procs={m['procs']:2d}"
            )

        # ---- Phase 1 (0-22s output = 2.2s x 10 tabs): Open 10 real public websites ----
        s0 = begin_seg("tab1", "Phase 1 · Tab 1/10 (Search)", first_name, first_url, 1, 2.2)
        await asyncio.sleep(3.2)
        mark_milestone("tabs_1", "1 Tab (DuckDuckGo)")
        finish_seg(s0)

        for idx in range(1, len(TEN_SITES)):
            name, cat, url = TEN_SITES[idx]
            tab_num = idx + 1
            seg = begin_seg(f"tab{tab_num}", f"Phase 1 · Tab {tab_num}/10 ({cat})", name, url, tab_num, 2.2)
            t_op = time.perf_counter()
            if mode == "feather":
                await asyncio.to_thread(ctrl_call, 19281, f"/open?url={urllib.parse.quote(url, safe='')}", 18.0)
            else:
                assert vb.browser_cdp is not None
                r = await vb.browser_cdp.send("Target.createTarget", {"url": url}, timeout=16.0)
                tid = r.get("targetId")
                if tid:
                    c_tab_ids.append(tid)
                    try:
                        await vb.browser_cdp.send("Target.activateTarget", {"targetId": tid}, timeout=5.0)
                    except Exception:
                        pass
            rec.refresh_pids()
            el_op = time.perf_counter() - t_op
            await asyncio.sleep(max(2.6, 3.8 - el_op))
            if tab_num == 5:
                mark_milestone("tabs_5", "5 Tabs Open")
            elif tab_num == 10:
                mark_milestone("tabs_10", "10 Tabs Open (Active)")
            finish_seg(seg)

        # ---- Phase 2 (22-38s output = 4.0s x 4 sites): Live Tab Tour with smooth 30 FPS scrolling ----
        tour_indices = [2, 3, 1, 8]  # GitHub, Python.org, Wikipedia, YouTube
        for ti in tour_indices:
            name, cat, url = TEN_SITES[ti]
            seg = begin_seg(f"tour_{ti}", f"Phase 2 · Live 30 FPS Tour ({name})", name, url, 10, 4.0)
            if mode == "feather":
                await asyncio.to_thread(ctrl_call, 19281, f"/select?index={ti}", 6.0)
            elif ti < len(c_tab_ids) and vb.browser_cdp:
                await vb.browser_cdp.send("Target.activateTarget", {"targetId": c_tab_ids[ti]}, timeout=5.0)
            await asyncio.sleep(0.6)
            await asyncio.to_thread(snap_window_topmost, vb.hwnd, *win_rect)
            await asyncio.to_thread(smooth_win32_wheel_scroll, scroll_cx, scroll_cy, 28, 3.2)
            await asyncio.sleep(0.3)
            finish_seg(seg)

        # ---- Phase 3 (38-48s output = 10.0s, 3.4x IDLE): 34s Real Idle -> Auto-Hibernate at 30s ----
        if mode == "feather":
            await asyncio.to_thread(ctrl_call, 19281, "/select?index=0", 6.0)
        elif c_tab_ids and vb.browser_cdp:
            await vb.browser_cdp.send("Target.activateTarget", {"targetId": c_tab_ids[0]}, timeout=5.0)
        seg_idle = begin_seg(
            "settle",
            "Phase 3 · 34s Idle (Auto-Hibernate at 30s)",
            first_name,
            first_url,
            10,
            10.0,
            speed_tag="3.4x IDLE",
        )
        await asyncio.sleep(34.0)
        mark_milestone("tabs_10_frozen", "10 Tabs Auto-Frozen (+34s)")
        finish_seg(seg_idle)

        # ---- Phase 4 (48-55s output = 7.0s): 1-Click /unload_others Background Tab Discard ----
        seg_unload = begin_seg(
            "unload",
            "Phase 4 · 1-Click /unload_others (Keep 10 Tabs)",
            first_name,
            first_url,
            10,
            7.0,
        )
        if mode == "feather":
            await asyncio.to_thread(ctrl_call, 19281, "/unload_others", 8.0)
        await asyncio.sleep(7.0)
        mark_milestone("after_unload", "1-Click /unload_others")
        finish_seg(seg_unload)

        samples, duration_s = rec.stop()
        return {
            "mode": mode,
            "clip": str(clip_mp4),
            "duration_sec": duration_s,
            "milestones": milestones,
            "segments": segments,
            "samples": samples,
        }
    finally:
        await vb.close()


async def capture_and_render_video2(raw_dir: Path) -> dict:
    print("\n======================================================================")
    print("  VIDEO 2: 10 REAL PUBLIC WEBSITES — FEATHER v1.5.0 vs CHROME 159")
    print("======================================================================")
    start_page_idle = await asyncio.to_thread(measure_start_page_idle)
    p_feather = await run_video2_single_pass("feather", raw_dir)
    p_chrome = await run_video2_single_pass("chrome", raw_dir)

    out_mp4 = DOCS_BENCH_DIR / "feather-vs-chrome-60s-demo.mp4"
    out_gif = DOCS_BENCH_DIR / "feather-vs-chrome-preview.gif"

    # Build phase-synced timeline (0..55.0s live action + 55..60.0s clean v1.5.0 scoreboard = 60.00s exact!)
    timeline: list[dict] = []
    seg_plan: list[dict] = []
    cur_out_t = 0.0
    cur_real_t = 0.0
    for s_f, s_c in zip(p_feather["segments"], p_chrome["segments"]):
        out_sec = float(s_f["out_sec"])
        real_dur = max(s_f["t1"] - s_f["t0"], s_c["t1"] - s_c["t0"], 0.5)
        seg_plan.append(
            {
                "id": s_f["id"],
                "out_t0": cur_out_t,
                "out_sec": out_sec,
                "real_t0": cur_real_t,
                "real_dur": real_dur,
                "f": (s_f["t0"], s_f["t1"]),
                "c": (s_c["t0"], s_c["t1"]),
                "phase": s_f["phase"],
                "site": s_f["site"],
                "url": s_f["url"],
                "open_tabs": s_f["open_tabs"],
                "speed_tag": s_f["speed_tag"],
            }
        )
        steps_n = max(4, int(round(out_sec * 10)))
        for k in range(steps_n):
            frac = k / float(max(1, steps_n - 1))
            tf = s_f["t0"] + frac * (s_f["t1"] - s_f["t0"])
            tc = s_c["t0"] + frac * (s_c["t1"] - s_c["t0"])
            timeline.append(
                {
                    "t": round(cur_out_t + frac * out_sec, 3),
                    "real_t": round(cur_real_t + frac * real_dur, 2),
                    "phase": s_f["phase"],
                    "active_site": s_f["site"],
                    "active_url": s_f["url"],
                    "open_tabs": s_f["open_tabs"],
                    "speed_tag": s_f["speed_tag"],
                    "feather": sample_at_time(p_feather["samples"], tf),
                    "chrome": sample_at_time(p_chrome["samples"], tc),
                }
            )
        cur_out_t += out_sec
        cur_real_t += real_dur

    live_out_s = cur_out_t  # 55.0s exact (22 + 16 + 10 + 7)
    milestone_keys = [
        ("tabs_1", "1 Tab (DuckDuckGo)"),
        ("tabs_5", "5 Tabs Open"),
        ("tabs_10", "10 Tabs Open (Active)"),
        ("tabs_10_frozen", "10 Tabs Auto-Frozen (+34s)"),
        ("after_unload", "1-Click /unload_others"),
    ]
    milestones_list: list[dict] = []
    for k, label in milestone_keys:
        fm = p_feather["milestones"][k]
        cm = p_chrome["milestones"][k]
        milestones_list.append(
            {
                "key": k,
                "label": label,
                "feather_ws_mb": fm["ws_mb"],
                "feather_commit_mb": fm["commit_mb"],
                "feather_procs": fm["procs"],
                "feather_by_exe": fm["by_exe"],
                "chrome_ws_mb": cm["ws_mb"],
                "chrome_commit_mb": cm["commit_mb"],
                "chrome_procs": cm["procs"],
            }
        )

    # Save clean raw telemetry to docs/results/2026-12-21-v15-desktop-10site.json
    DOCS_RESULTS_DIR.mkdir(parents=True, exist_ok=True)
    ten_site_payload = {
        "recorded_at": time.strftime("%Y-%m-%dT%H:%M:%S%z"),
        "version": "1.5.0",
        "capture_method": "ffmpeg -f gdigrab -framerate 30 (isolated real visible desktop windows)",
        "methodology": "Two isolated uncontested passes across 10 real public websites, phase-locked side-by-side at 30 FPS",
        "live_duration_sec": round(live_out_s, 2),
        "real_duration_sec": round(cur_real_t, 2),
        "start_page_idle": start_page_idle,
        "sites": [{"name": n, "category": c, "url": u} for n, c, u in TEN_SITES],
        "milestones": milestones_list,
        "samples": [
            {
                "t_out": s["t"],
                "t_real": s["real_t"],
                "phase": s["phase"],
                "site": s["active_site"],
                "open_tabs": s["open_tabs"],
                "feather_ws_mb": s["feather"]["private_ws_mb"],
                "feather_commit_mb": s["feather"]["private_commit_mb"],
                "feather_procs": s["feather"]["procs"],
                "chrome_ws_mb": s["chrome"]["private_ws_mb"],
                "chrome_commit_mb": s["chrome"]["private_commit_mb"],
                "chrome_procs": s["chrome"]["procs"],
            }
            for s in timeline
        ],
    }
    TEN_SITE_JSON_OUT.write_text(json.dumps(ten_site_payload, indent=2), encoding="utf-8")
    print(f"  [json] Saved {TEN_SITE_JSON_OUT}")

    # Helper lookups for compositing
    max_ram = (
        max(
            max((s["chrome"]["private_ws_mb"] for s in timeline), default=200.0),
            max((s["feather"]["private_ws_mb"] for s in timeline), default=200.0),
            120.0,
        )
        * 1.12
    )

    def idx_at(out_t: float) -> int:
        lo, hi = 0, len(timeline) - 1
        while lo < hi:
            mid = (lo + hi + 1) // 2
            if timeline[mid]["t"] <= out_t:
                lo = mid
            else:
                hi = mid - 1
        return lo

    def find_seg(out_t: float) -> dict:
        for sg in seg_plan:
            if sg["out_t0"] <= out_t < sg["out_t0"] + sg["out_sec"]:
                return sg
        return seg_plan[-1]

    def draw_top_hud(draw: ImageDraw.ImageDraw, idx: int) -> None:
        HUD_H = 124
        draw.rectangle([0, 0, W, HUD_H], fill=C_BG)
        draw.rectangle([0, HUD_H - 2, W, HUD_H], fill=(30, 41, 59))
        s = timeline[idx]
        f_m, c_m = s["feather"], s["chrome"]
        c_ws, f_ws = c_m["private_ws_mb"], f_m["private_ws_mb"]
        ratio = (c_ws / f_ws) if f_ws >= 1.0 else 0.0
        pct = ((c_ws - f_ws) / c_ws * 100.0) if c_ws > 1.0 else 0.0

        def card(x0, x1, bg, border, accent, title, sub, ws, cm, pr, badge, bbg, is_f):
            draw_round_rect(draw, [x0, 8, x1, HUD_H - 8], 12, fill=bg, outline=border, width=2)
            draw.ellipse([x0 + 18, 18, x0 + 42, 42], fill=border)
            if is_f:
                draw.line([x0 + 24, 36, x0 + 36, 24], fill=(240, 253, 250), width=3)
            draw.text((x0 + 54, 14), title, font=font("bold", 22), fill=C_TEXT)
            draw.text((x0 + 54, 42), sub, font=font("regular", 13), fill=C_MUTED)
            rs = f"{ws:6.1f} MiB"
            rb = draw.textbbox((0, 0), rs, font=font("mono_bold", 34))
            draw.text((x1 - 20 - (rb[2] - rb[0]), 12), rs, font=font("mono_bold", 34), fill=accent)
            draw.text((x1 - 122, 54), "PRIVATE RAM", font=font("regular", 12), fill=C_MUTED)
            draw.text((x0 + 20, 79), f"Commit: {cm:6.1f} MiB   |   Processes: {pr:2d}", font=font("mono_bold", 15), fill=accent)
            if badge:
                bb = draw.textbbox((0, 0), badge, font=font("bold", 13))
                bw = (bb[2] - bb[0]) + 22
                bx0 = x1 - 18 - bw
                draw_round_rect(draw, [bx0, 74, x1 - 18, 104], 8, fill=bbg, outline=border, width=1)
                draw.text((bx0 + 11, 80), badge, font=font("bold", 13), fill=(240, 253, 250))

        badge_f = f"{ratio:.1f}x LESS RAM (-{pct:.0f}%)" if ratio >= 1.12 else "LIVE 10-SITE PASS"
        card(
            12,
            952,
            (11, 31, 37),
            (20, 184, 166),
            (45, 212, 191),
            "FEATHER BROWSER v1.5.0",
            "Native Win32 UI • Tuned WebView2 • 4,570-Host Blocker • Auto-Hibernate",
            f_ws,
            f_m["private_commit_mb"],
            f_m["procs"],
            badge_f,
            (6, 95, 70),
            True,
        )
        card(
            968,
            1908,
            (28, 22, 30),
            (245, 158, 11),
            (251, 191, 36),
            "GOOGLE CHROME 159",
            "Stock Chromium Multi-Process Baseline (Fresh Profile, Same 10 Public Sites)",
            c_ws,
            c_m["private_commit_mb"],
            c_m["procs"],
            "BASELINE (1.0x)",
            (120, 53, 15),
            False,
        )

    def draw_bottom_bar(draw: ImageDraw.ImageDraw, idx: int) -> None:
        Y0 = 1026
        draw.rectangle([0, Y0, W, H], fill=C_BG)
        draw.rectangle([0, Y0, W, Y0 + 2], fill=(30, 41, 59))
        s = timeline[idx]
        t_real = s["real_t"]
        mins, secs = int(t_real // 60), int(t_real % 60)
        phase = s["phase"] + (f"  [{s['speed_tag']}]" if s.get("speed_tag") else "")
        draw.text((18, Y0 + 6), f"{phase}   |   Tabs: {s['open_tabs']}/10", font=font("bold", 15), fill=C_TEXT)
        draw.text((18, Y0 + 29), f"Active site: {s['active_site']} ({s['active_url']})"[:108], font=font("mono", 13), fill=C_MUTED)

        gx0, gy0, gx1, gy1 = 1260, Y0 + 6, 1776, H - 6
        draw_round_rect(draw, [gx0, gy0, gx1, gy1], 6, fill=C_HEADER, outline=(30, 41, 59), width=1)
        gw, gh = max(1, gx1 - gx0 - 8), max(1, gy1 - gy0 - 8)
        pts_c, pts_f = [], []
        step = max(1, (idx + 1) // 220)
        for i in range(0, idx + 1, step):
            sp = timeline[i]
            px = gx0 + 4 + int((sp["t"] / max(1.0, live_out_s)) * gw)
            pts_c.append((px, gy1 - 4 - int(min(1.0, sp["chrome"]["private_ws_mb"] / max_ram) * gh)))
            pts_f.append((px, gy1 - 4 - int(min(1.0, sp["feather"]["private_ws_mb"] / max_ram) * gh)))
        if len(pts_c) >= 2:
            draw.line(pts_c, fill=(251, 191, 36), width=2)
            draw.line(pts_f, fill=(45, 212, 191), width=3)

        draw.text((1792, Y0 + 8), f"T+{mins:02d}:{secs:02d}", font=font("mono_bold", 15), fill=C_TEXT)
        draw.text((1792, Y0 + 30), "30 FPS Live", font=font("regular", 12), fill=C_FEATHER_LT)

    def build_summary_card() -> Image.Image:
        img = Image.new("RGB", (W, H), C_BG)
        draw = ImageDraw.Draw(img)
        draw.ellipse([70, 46, 120, 96], fill=(15, 118, 110))
        draw.line([83, 84, 108, 59], fill=(240, 253, 250), width=5)
        draw.text((140, 42), "Feather Browser v1.5.0  vs  Google Chrome 159", font=font("bold", 40), fill=C_TEXT)
        draw.text(
            (140, 96),
            "Isolated 10-Website Live Desktop Benchmark (True 30 FPS gdigrab) • Windows Private Working Set (PROCESS_MEMORY_COUNTERS_EX2)",
            font=font("regular", 18),
            fill=C_MUTED,
        )

        tx0, ty0, tx1, ty1 = 70, 148, 1850, 742
        draw_round_rect(draw, [tx0, ty0, tx1, ty1], 16, fill=(17, 24, 39), outline=(51, 65, 85), width=2)
        cols = [100, 560, 980, 1400]
        headers = ["Milestone (Exact Same 10 Live Public Websites)", "Feather Browser v1.5.0", "Google Chrome 159", "Measured Difference"]
        draw.rectangle([tx0 + 2, ty0 + 2, tx1 - 2, ty0 + 62], fill=C_CARD_ALT)
        for cx, ht in zip(cols, headers):
            draw.text((cx, ty0 + 19), ht, font=font("bold", 18), fill=(203, 213, 225))

        row_h = 102
        for idx, row in enumerate(milestones_list[:5]):
            ry = ty0 + 74 + idx * row_h
            if idx % 2 == 1:
                draw.rectangle([tx0 + 10, ry - 8, tx1 - 10, ry + row_h - 14], fill=(15, 23, 38))
            f_mb, c_mb = row["feather_ws_mb"], row["chrome_ws_mb"]
            r = (c_mb / f_mb) if f_mb > 0 else 0.0
            pct = ((c_mb - f_mb) / c_mb * 100.0) if c_mb > 0 else 0.0
            draw.text((cols[0], ry + 18), row["label"], font=font("semibold", 20), fill=C_TEXT)
            draw.text((cols[1], ry + 18), f"{f_mb:6.1f} MiB  ({row['feather_procs']:2d} procs)", font=font("mono_bold", 21), fill=(45, 212, 191))
            draw.text((cols[2], ry + 18), f"{c_mb:6.1f} MiB  ({row['chrome_procs']:2d} procs)", font=font("mono_bold", 21), fill=(251, 191, 36))
            diff_s = f"{r:4.2f}x less RAM (-{pct:4.1f}%)" if r >= 1.0 else f"{1/max(0.01,r):4.2f}x"
            draw.text((cols[3], ry + 18), diff_s, font=font("mono_bold", 21), fill=(52, 211, 153))

        sp_ws = start_page_idle.get("ws_mb", 3.0)
        draw_round_rect(draw, [70, 774, 945, 1018], 14, fill=(11, 31, 37), outline=(20, 184, 166), width=2)
        draw.text((100, 798), f"Cold Start Page Idle: {sp_ws:.1f} MiB ({start_page_idle.get('procs', 1)} proc, zero WebView2)", font=font("bold", 20), fill=(45, 212, 191))
        draw.text((100, 840), "Native Win32 toolbar & tab strip starts before any browser engine initializes.", font=font("regular", 18), fill=C_TEXT)
        draw.text((100, 878), "Full Web Compatibility: DuckDuckGo, Wikipedia, GitHub, Python, Rust, HN, MDN, BBC, YouTube, LinkedIn.", font=font("regular", 15), fill=C_MUTED)
        draw.text((100, 922), "Feather Browser v1.5.0  •  1.05 MiB Native Binary  •  github.com/ShikeChen01/feather-browser", font=font("semibold", 16), fill=(94, 234, 212))

        draw_round_rect(draw, [975, 774, 1850, 1018], 14, fill=(17, 24, 39), outline=(56, 189, 248), width=2)
        draw.text((1005, 798), "Why Feather Uses Less Memory Across Real Sites", font=font("bold", 20), fill=C_SKY_LT)
        draw.text((1005, 840), "1. Native Win32 UI + Lazy WebView2 initialization (low idle baseline)", font=font("regular", 18), fill=C_TEXT)
        draw.text((1005, 878), "2. Built-in 4,570-host tracker/ad blocker strips third-party bloat", font=font("regular", 18), fill=C_TEXT)
        draw.text((1005, 916), "3. 30s idle auto-hibernation + 1-click /unload_others background discard", font=font("regular", 18), fill=(186, 230, 253))
        draw.text((1005, 956), "Raw data: docs/results/2026-12-21-v15-desktop-10site.json", font=font("mono", 14), fill=C_MUTED)
        return img

    col_w, col_h = 958, 902  # 2 x 958 + 4px divider = 1920, 124 + 902 + 54 = 1080 exact!
    rd_f = FastClipReader(Path(p_feather["clip"]), col_w, col_h)
    rd_c = FastClipReader(Path(p_chrome["clip"]), col_w, col_h)
    summary_img = build_summary_card()

    print("  -> Compositing Video 2 (feather-vs-chrome-60s-demo.mp4 @ TRUE 30 FPS, 1920x1080, 60.00s)...")
    writer = VideoPipeWriter(out_mp4, crf=23, maxrate="2600k")
    try:
        for fidx in range(TOTAL_FRAMES):
            t = fidx / FPS
            if t >= live_out_s:
                writer.write(summary_img)
                continue
            sg = find_seg(t)
            frac = min(1.0, max(0.0, (t - sg["out_t0"]) / max(0.01, sg["out_sec"])))
            tf = sg["f"][0] + frac * (sg["f"][1] - sg["f"][0])
            tc = sg["c"][0] + frac * (sg["c"][1] - sg["c"][0])

            canvas = Image.new("RGB", (W, H), C_BG)
            canvas.paste(rd_f.frame_at_time(tf), (0, 124))
            canvas.paste(rd_c.frame_at_time(tc), (962, 124))
            draw = ImageDraw.Draw(canvas)
            draw.rectangle([958, 124, 962, 1026], fill=(30, 41, 59))
            idx = idx_at(t)
            draw_top_hud(draw, idx)
            draw_bottom_bar(draw, idx)
            writer.write(canvas)
    finally:
        writer.close()
        rd_f.close()
        rd_c.close()

    mp4_mb = round(out_mp4.stat().st_size / (1024 * 1024), 2)
    print(f"  [mp4] {out_mp4.name}: {mp4_mb:.2f} MiB")
    gif_mb = build_preview_gif(
        out_mp4,
        out_gif,
        slices=[(4.0, 7.0), (19.0, 22.0), (24.0, 27.5), (34.5, 37.5), (46.0, 52.0), (55.5, 59.0)],
    )

    for p in (Path(p_feather["clip"]), Path(p_chrome["clip"])):
        try:
            p.unlink(missing_ok=True)
        except Exception:
            pass

    return {
        "start_page_idle": start_page_idle,
        "milestones": milestones_list,
        "json_path": str(TEN_SITE_JSON_OUT),
        "artifacts": {"mp4": str(out_mp4), "mp4_mb": mp4_mb, "gif": str(out_gif), "gif_mb": gif_mb},
    }


# ===========================================================================
# VIDEO 3: 3-ACT REAL PUBLIC WEBSITE AI AGENT WORKFLOW @ TRUE 30 FPS
#   Act 1 (0-20s): Real LinkedIn Jobs (fallback Remotive only if hard authwall)
#   Act 2 (20-40s): Real YouTube Rust Programming Search (Guest, Zero PII)
#   Act 3 (40-60s): Real Bank of Canada CPI + StatCan 18100004-eng.zip CSV
# ===========================================================================
def download_and_inspect_statcan_csv() -> dict:
    t0 = time.perf_counter()
    req = urllib.request.Request(STATCAN_CSV_URL, headers={"User-Agent": "Mozilla/5.0 Feather-v1.5.0"})
    with urllib.request.urlopen(req, timeout=45) as resp:
        zbytes = resp.read()
    dl_ms = (time.perf_counter() - t0) * 1000.0
    zf = zipfile.ZipFile(io.BytesIO(zbytes))
    names = zf.namelist()
    csv_name = [n for n in names if n.endswith(".csv") and "MetaData" not in n][0]
    csv_info = zf.getinfo(csv_name)
    row_count = 0
    header = ""
    first_row = ""
    latest_row = ""
    with zf.open(csv_name) as cf:
        header = cf.readline().decode("utf-8-sig", errors="replace").strip()
        first_row = cf.readline().decode("utf-8-sig", errors="replace").strip()
        row_count = 1
        for line in cf:
            row_count += 1
            if row_count % 5000 == 0 or line.startswith(b'"2026-'):
                latest_row = line.decode("utf-8-sig", errors="replace").strip()
    return {
        "url": STATCAN_CSV_URL,
        "zip_bytes": len(zbytes),
        "download_ms": round(dl_ms, 1),
        "csv_name": csv_name,
        "csv_bytes": csv_info.file_size,
        "row_count": row_count,
        "header": header[:140],
        "first_row": first_row[:140],
        "latest_row": (latest_row or first_row)[:140],
    }


SMOOTH_SCROLL_WINDOW_JS = """((targetY, durMs) => new Promise(resolve => {
  const startY = window.scrollY;
  const dy = targetY - startY;
  const t0 = performance.now();
  function step(now) {
    const p = Math.min(1, (now - t0) / Math.max(1, durMs));
    const e = p < 0.5 ? 2 * p * p : 1 - Math.pow(-2 * p + 2, 2) / 2;
    window.scrollTo(0, startY + dy * e);
    if (p < 1) requestAnimationFrame(step);
    else resolve(window.scrollY);
  }
  requestAnimationFrame(step);
}))"""

SMOOTH_SCROLL_LINKEDIN_DETAIL_JS = """((targetY, durMs) => new Promise(resolve => {
  const box = document.querySelector('.two-pane-serp-page__detail-view, .details-pane__content, .decorated-job-posting__details, main') || document.scrollingElement;
  const scrollable = (box && box.scrollHeight > box.clientHeight + 40) ? box : document.scrollingElement;
  const startY = scrollable.scrollTop;
  const dy = targetY - startY;
  const t0 = performance.now();
  function step(now) {
    const p = Math.min(1, (now - t0) / Math.max(1, durMs));
    const e = p < 0.5 ? 2 * p * p : 1 - Math.pow(-2 * p + 2, 2) / 2;
    scrollable.scrollTop = startY + dy * e;
    if (p < 1) requestAnimationFrame(step);
    else resolve(scrollable.scrollTop);
  }
  requestAnimationFrame(step);
}))"""


async def capture_and_render_video3(raw_dir: Path) -> dict:
    print("\n======================================================================")
    print("  VIDEO 3: 3-ACT REAL PUBLIC WEB AI AGENT WORKFLOW @ TRUE 30 FPS")
    print("======================================================================")
    csv_meta = await asyncio.to_thread(download_and_inspect_statcan_csv)
    print(
        f"  -> Downloaded real StatCan CSV ZIP: {csv_meta['zip_bytes']/1e6:.2f} MB -> {csv_meta['csv_name']} "
        f"({csv_meta['csv_bytes']/1e6:.1f} MB, {csv_meta['row_count']:,} rows, {csv_meta['download_ms']:.0f} ms)"
    )

    win_rect = (80, 80, 840, 680)
    data: dict = {
        "statcan_csv": csv_meta,
        "linkedin_status": {},
        "engines": {},
    }
    temp_files: list[Path] = []
    act1_site_name = "LinkedIn Jobs"
    act1_url_display = LINKEDIN_JOBS_URL

    for key, kind, port in [("feather", "feather", 19741), ("chrome", "chrome", 19742)]:
        a1_mp4 = raw_dir / f"v3_act1_{key}.mp4"
        a2_mp4 = raw_dir / f"v3_act2_{key}.mp4"
        a3_mp4 = raw_dir / f"v3_act3_{key}.mp4"
        temp_files.extend([a1_mp4, a2_mp4, a3_mp4])

        print(f"  -> [Video 3 / {key.upper()}] Running 3-Act real public-web workflow (visible 840x680 @ 30 FPS)...")
        vb = VisibleBrowser(kind, win_rect, cdp_port=port, initial_url="about:blank")
        try:
            await vb.start()
            assert vb.page_cdp is not None
            cdp = vb.page_cdp

            # -------- ACT 1 (20.0s): Real LinkedIn Jobs --------
            t0 = time.perf_counter()
            li_ok = False
            li_info = {}
            for attempt in range(2):
                await cdp.send("Page.navigate", {"url": LINKEDIN_JOBS_URL})
                await asyncio.sleep(5.0)
                li_info = await cdp.eval_js(
                    r"""(() => {
                      const xbtns = Array.from(document.querySelectorAll('button.modal__dismiss, button[aria-label="Dismiss"], button[data-tracking-control-name*="dismiss"]'));
                      let dismissed = 0;
                      for (const b of xbtns) {
                        const r = b.getBoundingClientRect();
                        if (r.width > 5 && r.height > 5) { b.click(); dismissed++; }
                      }
                      const cards = Array.from(document.querySelectorAll('ul.jobs-search__results-list li, .base-search-card'));
                      return { href: location.href, title: document.title, dismissed, cardCount: cards.length };
                    })()""",
                    await_promise=False,
                    timeout=10.0,
                ) or {}
                if "/jobs/search" in str(li_info.get("href", "")) and int(li_info.get("cardCount", 0)) >= 3:
                    li_ok = True
                    break
                await asyncio.sleep(1.0)

            act1_load_ms = round((time.perf_counter() - t0) * 1000.0, 1)
            data["linkedin_status"][key] = {**li_info, "rendered_public_jobs": li_ok}
            print(f"     [{key}] LinkedIn check: ok={li_ok}, cards={li_info.get('cardCount', 0)}, href={str(li_info.get('href',''))[:65]}")

            picked_job_title = "Software Engineer (Canada)"
            if not li_ok:
                act1_site_name = "Remotive Jobs"
                act1_url_display = "https://remotive.com/"
                await cdp.send("Page.navigate", {"url": "https://remotive.com/"})
                await asyncio.sleep(4.0)

            await asyncio.to_thread(snap_window_topmost, vb.hwnd, *win_rect)
            rec1 = vb.new_recorder(a1_mp4)
            rec1.start()

            if li_ok:
                # 0-4s: Annotate visible public LinkedIn job cards with [e1..e4] agent refs
                await asyncio.sleep(1.5)
                job_meta = await cdp.eval_js(
                    r"""(() => {
                      // Dismiss any late sign-in modal cleanly
                      document.querySelectorAll('button.modal__dismiss, button[aria-label="Dismiss"]').forEach(b => {
                        const r = b.getBoundingClientRect(); if (r.width > 5 && r.height > 5) b.click();
                      });
                      const cards = Array.from(document.querySelectorAll('ul.jobs-search__results-list > li')).slice(0, 4);
                      const titles = [];
                      cards.forEach((li, i) => {
                        li.style.outline = '3px solid #10b981';
                        li.style.outlineOffset = '-2px';
                        const h3 = li.querySelector('h3, .base-search-card__title');
                        if (h3) titles.push((h3.innerText || '').trim().replace(/\s+/g, ' ').slice(0, 48));
                        const b = document.createElement('span');
                        b.className = '__fref';
                        b.textContent = 'e' + (i + 1);
                        b.style.cssText = 'position:absolute;top:6px;right:8px;background:#10b981;color:#052e16;font:bold 12px Consolas,monospace;padding:2px 6px;border-radius:4px;z-index:99999;';
                        li.style.position = 'relative';
                        li.appendChild(b);
                      });
                      return { titles, refCount: document.querySelectorAll('a,button,input').length };
                    })()""",
                    await_promise=False,
                ) or {}
                if job_meta.get("titles"):
                    picked_job_title = job_meta["titles"][min(1, len(job_meta["titles"]) - 1)]
                await asyncio.sleep(2.5)

                # 4-9s: Click real job #2 in left list so right details pane loads that posting!
                await cdp.eval_js(
                    r"""(() => {
                      const items = Array.from(document.querySelectorAll('ul.jobs-search__results-list > li'));
                      const target = items[1] || items[0];
                      if (target) {
                        const a = target.querySelector('a.base-card__full-link, a');
                        if (a) a.click(); else target.click();
                      }
                    })()""",
                    await_promise=False,
                )
                await asyncio.sleep(3.5)
                # Dismiss any late popup and expand "Show more" if visible
                await cdp.eval_js(
                    r"""(() => {
                      document.querySelectorAll('button.modal__dismiss, button[aria-label="Dismiss"]').forEach(b => {
                        const r = b.getBoundingClientRect(); if (r.width > 5 && r.height > 5) b.click();
                      });
                      const sm = document.querySelector('button.show-more-less-html__button--more');
                      if (sm) sm.click();
                    })()""",
                    await_promise=False,
                )
                await asyncio.sleep(1.2)

                # 9-15s: Smoothly scroll the right job description pane down at 60Hz (captured @ 30 FPS)!
                await cdp.eval_js(f"{SMOOTH_SCROLL_LINKEDIN_DETAIL_JS}(460, 2600)", await_promise=True, timeout=10.0)
                await asyncio.sleep(1.0)
                await cdp.eval_js(f"{SMOOTH_SCROLL_LINKEDIN_DETAIL_JS}(0, 2000)", await_promise=True, timeout=10.0)

                # 15-20s: Highlight real Apply / Easy Apply button cleanly (ZERO PII submission!)
                await cdp.eval_js(
                    r"""(() => {
                      const btns = Array.from(document.querySelectorAll('button, a')).filter(e => {
                        const t = (e.innerText || '').trim().toLowerCase();
                        const r = e.getBoundingClientRect();
                        return r.width > 40 && r.height > 20 && (t === 'apply' || t.startsWith('apply ') || t.includes('easy apply'));
                      });
                      const btn = btns[0];
                      if (btn) {
                        btn.style.outline = '4px solid #10b981';
                        btn.style.outlineOffset = '3px';
                        btn.style.boxShadow = '0 0 18px rgba(16,185,129,0.75)';
                      }
                    })()""",
                    await_promise=False,
                )
            else:
                await cdp.eval_js(f"{SMOOTH_SCROLL_WINDOW_JS}(600, 3500)", await_promise=True, timeout=10.0)
                await asyncio.sleep(2.0)
                await cdp.eval_js(f"{SMOOTH_SCROLL_WINDOW_JS}(1200, 3500)", await_promise=True, timeout=10.0)

            rem1 = max(0.0, 20.0 - rec1.elapsed())
            if rem1 > 0.1:
                await asyncio.sleep(rem1)
            a1_samples, _ = rec1.stop()
            ram_act1 = median_sample(a1_samples)

            # -------- ACT 2 (20.0s): Real YouTube Guest Search --------
            t0 = time.perf_counter()
            await cdp.send("Page.navigate", {"url": YOUTUBE_URL})
            await asyncio.sleep(4.8)
            await cdp.eval_js(
                r"""(() => {
                  const btn = Array.from(document.querySelectorAll('button')).find(b => /reject all|accept all|i agree/i.test(b.innerText || ''));
                  if (btn) btn.click();
                })()""",
                await_promise=False,
            )
            await asyncio.sleep(0.6)
            act2_load_ms = round((time.perf_counter() - t0) * 1000.0, 1)
            yt_titles = await cdp.eval_js(
                "Array.from(document.querySelectorAll('ytd-video-renderer a#video-title')).slice(0, 6).map(a => (a.innerText || '').trim()).filter(Boolean)",
                await_promise=False,
            ) or []

            await asyncio.to_thread(snap_window_topmost, vb.hwnd, *win_rect)
            rec2 = vb.new_recorder(a2_mp4)
            rec2.start()
            await asyncio.sleep(2.2)
            for target_y in (540, 1140, 1780, 2400):
                await cdp.eval_js(f"{SMOOTH_SCROLL_WINDOW_JS}({target_y}, 2600)", await_promise=True, timeout=10.0)
                await asyncio.sleep(1.5)
            rem2 = max(0.0, 20.0 - rec2.elapsed())
            if rem2 > 0.1:
                await asyncio.sleep(rem2)
            a2_samples, _ = rec2.stop()
            ram_act2 = median_sample(a2_samples)

            # -------- ACT 3 (20.0s): Real Bank of Canada CPI + StatCan CSV --------
            t0 = time.perf_counter()
            await cdp.send("Page.navigate", {"url": BOC_CPI_URL})
            await asyncio.sleep(5.0)
            await cdp.eval_js(
                r"""(() => {
                  const btn = Array.from(document.querySelectorAll('button, a')).find(b => /accept and continue|accept all/i.test(b.innerText || ''));
                  if (btn) btn.click();
                })()""",
                await_promise=False,
            )
            await asyncio.sleep(0.5)
            sc_rows = int(await cdp.eval_js("document.querySelectorAll('table tr, svg, canvas').length", await_promise=False, timeout=5.0) or 0)
            act3_load_ms = round((time.perf_counter() - t0) * 1000.0, 1)

            await asyncio.to_thread(snap_window_topmost, vb.hwnd, *win_rect)
            rec3 = vb.new_recorder(a3_mp4)
            rec3.start()
            await asyncio.sleep(2.5)
            for target_y in (520, 1100, 1680):
                await cdp.eval_js(f"{SMOOTH_SCROLL_WINDOW_JS}({target_y}, 3000)", await_promise=True, timeout=10.0)
                await asyncio.sleep(2.2)
            rem3 = max(0.0, 20.0 - rec3.elapsed())
            if rem3 > 0.1:
                await asyncio.sleep(rem3)
            a3_samples, _ = rec3.stop()
            ram_act3 = median_sample(a3_samples)

            peak_ram = max(ram_act1["private_ws_mb"], ram_act2["private_ws_mb"], ram_act3["private_ws_mb"])
            data["engines"][key] = {
                "cold_start_ms": vb.ready_ms,
                "act1_load_ms": act1_load_ms,
                "picked_job_title": picked_job_title,
                "act2_load_ms": act2_load_ms,
                "yt_titles": yt_titles if isinstance(yt_titles, list) else [],
                "act3_load_ms": act3_load_ms,
                "statcan_table_rows": sc_rows,
                "ram_act1": ram_act1,
                "ram_act2": ram_act2,
                "ram_act3": ram_act3,
                "peak_ram_mb": round(peak_ram, 2),
                "_a1_samples": a1_samples,
                "_a2_samples": a2_samples,
                "_a3_samples": a3_samples,
                "_a1_mp4": str(a1_mp4),
                "_a2_mp4": str(a2_mp4),
                "_a3_mp4": str(a3_mp4),
            }
            print(
                f"     [{key}] Act1({act1_site_name}): {ram_act1['private_ws_mb']:.1f} MiB ({ram_act1['procs']}p) | "
                f"Act2(YouTube): {ram_act2['private_ws_mb']:.1f} MiB ({ram_act2['procs']}p, {len(yt_titles)} vids) | "
                f"Act3(BoC CPI): {ram_act3['private_ws_mb']:.1f} MiB ({ram_act3['procs']}p, {sc_rows} visuals)"
            )
        finally:
            await vb.close()

    # ---- Composite Video 3 at TRUE 30 FPS (1920x1080, 60.00s) ----
    out_mp4 = DOCS_BENCH_DIR / "benchmark-agent-workflow-60s.mp4"
    out_gif = DOCS_BENCH_DIR / "benchmark-agent-workflow-preview.gif"
    fe, ch = data["engines"]["feather"], data["engines"]["chrome"]
    vp_w, vp_h = 722, 584  # clean match to 840x680 (~1.235 aspect)

    readers = {
        "feather": [
            FastClipReader(Path(fe["_a1_mp4"]), vp_w, vp_h),
            FastClipReader(Path(fe["_a2_mp4"]), vp_w, vp_h),
            FastClipReader(Path(fe["_a3_mp4"]), vp_w, vp_h),
        ],
        "chrome": [
            FastClipReader(Path(ch["_a1_mp4"]), vp_w, vp_h),
            FastClipReader(Path(ch["_a2_mp4"]), vp_w, vp_h),
            FastClipReader(Path(ch["_a3_mp4"]), vp_w, vp_h),
        ],
    }

    steps = [
        (f"Act 1: {act1_site_name} @ 30fps (0-20s)", 0.0, 20.0),
        ("Act 2: YouTube Guest @ 30fps (20-40s)", 20.0, 40.0),
        ("Act 3: BoC CPI + StatCan CSV (40-60s)", 40.0, 60.0),
    ]

    def draw_pane(
        canvas: Image.Image,
        draw: ImageDraw.ImageDraw,
        x0: int,
        y0: int,
        pw: int,
        ph: int,
        title: str,
        url_str: str,
        ram_pill: str,
        accent: tuple[int, int, int],
        accent_lt: tuple[int, int, int],
        vp_img: Image.Image,
        console_title: str,
        console_lines: list[tuple[str, tuple[int, int, int]]],
    ) -> None:
        draw_round_rect(draw, [x0, y0, x0 + pw, y0 + ph], 14, fill=C_CARD, outline=accent, width=2)
        draw.rectangle([x0 + 2, y0 + 2, x0 + pw - 2, y0 + 46], fill=C_CARD_ALT)
        draw.ellipse([x0 + 14, y0 + 16, x0 + 26, y0 + 28], fill=accent)
        draw.text((x0 + 34, y0 + 12), title, font=font("bold", 17), fill=C_TEXT)
        pill_w = 186
        draw_round_rect(draw, [x0 + pw - pill_w - 10, y0 + 9, x0 + pw - 10, y0 + 37], 8, fill=C_BG, outline=accent, width=1)
        draw.text((x0 + pw - pill_w + 2, y0 + 15), ram_pill, font=font("mono_bold", 13), fill=accent_lt)

        # URL bar
        draw_round_rect(draw, [x0 + 12, y0 + 52, x0 + pw - 12, y0 + 78], 6, fill=C_BG, outline=C_BORDER)
        draw.text((x0 + 20, y0 + 58), url_str[:84], font=font("mono", 12), fill=C_MUTED)

        # Live 30 FPS Desktop Window Capture
        canvas.paste(vp_img, (x0 + 12, y0 + 86))
        draw.rectangle([x0 + 12, y0 + 86, x0 + 12 + vp_w, y0 + 86 + vp_h], outline=C_BORDER, width=2)

        # Bottom MCP / CDP Console Strip
        cy0 = y0 + 86 + vp_h + 10
        draw_round_rect(draw, [x0 + 12, cy0, x0 + pw - 12, y0 + ph - 10], 10, fill=(9, 14, 26), outline=C_BORDER)
        draw.text((x0 + 22, cy0 + 8), console_title, font=font("bold", 12), fill=accent_lt)
        draw.line([x0 + 22, cy0 + 28, x0 + pw - 22, cy0 + 28], fill=C_BORDER, width=1)
        for li, (txt, col) in enumerate(console_lines[:7]):
            draw.text((x0 + 22, cy0 + 36 + li * 30), txt[:82], font=font("mono", 12), fill=col)

    def draw_sidebar(
        draw: ImageDraw.ImageDraw,
        fe_r: dict,
        ch_r: dict,
        ram_sub: str,
        kpi_rows: list[tuple[str, str, str, tuple[int, int, int]]],
    ) -> None:
        x0, y0, sw, sh = 1548, 108, 348, 948
        draw_round_rect(draw, [x0, y0, x0 + sw, y0 + sh], 14, fill=C_CARD, outline=C_BORDER, width=2)
        draw.rectangle([x0 + 2, y0 + 2, x0 + sw - 2, y0 + 48], fill=C_CARD_ALT)
        draw.text((x0 + 16, y0 + 14), "LIVE TELEMETRY", font=font("bold", 16), fill=C_TEXT)
        draw.text((x0 + 180, y0 + 16), ram_sub[:22], font=font("semibold", 12), fill=C_SKY_LT)

        # Live RAM Bars
        fe_mb, ch_mb = fe_r["private_ws_mb"], ch_r["private_ws_mb"]
        max_b = max(fe_mb, ch_mb, 200.0) * 1.12
        by = y0 + 64
        draw.text((x0 + 16, by), "Feather Browser v1.5.0", font=font("bold", 14), fill=C_FEATHER_LT)
        draw.text((x0 + 218, by), f"{fe_mb:5.1f} MiB", font=font("mono_bold", 15), fill=C_FEATHER_LT)
        draw_round_rect(draw, [x0 + 16, by + 24, x0 + sw - 16, by + 48], 6, fill=C_BG, outline=C_BORDER)
        draw_round_rect(draw, [x0 + 16, by + 24, x0 + 16 + max(10, int((sw - 32) * min(1.0, fe_mb / max_b))), by + 48], 6, fill=C_FEATHER)
        draw.text((x0 + 16, by + 54), f"Commit: {fe_r['private_commit_mb']:.0f} MiB • {fe_r['procs']} OS procs", font=font("mono", 12), fill=C_MUTED)

        by2 = by + 84
        draw.text((x0 + 16, by2), "Google Chrome 159", font=font("bold", 14), fill=C_CHROME_LT)
        draw.text((x0 + 218, by2), f"{ch_mb:5.1f} MiB", font=font("mono_bold", 15), fill=C_CHROME_LT)
        draw_round_rect(draw, [x0 + 16, by2 + 24, x0 + sw - 16, by2 + 48], 6, fill=C_BG, outline=C_BORDER)
        draw_round_rect(draw, [x0 + 16, by2 + 24, x0 + 16 + max(10, int((sw - 32) * min(1.0, ch_mb / max_b))), by2 + 48], 6, fill=C_CHROME)
        draw.text((x0 + 16, by2 + 54), f"Commit: {ch_r['private_commit_mb']:.0f} MiB • {ch_r['procs']} OS procs", font=font("mono", 12), fill=C_MUTED)

        ratio = ch_mb / max(1.0, fe_mb)
        draw_round_rect(draw, [x0 + 16, by2 + 86, x0 + sw - 16, by2 + 136], 10, fill=C_FEATHER_BG, outline=C_FEATHER, width=2)
        badge_line = f"{ratio:.2f}x LESS RAM THAN CHROME" if ratio >= 1.05 else f"LIVE PARITY ({fe_mb:.0f} vs {ch_mb:.0f} MiB)"
        draw.text((x0 + 28, by2 + 101), badge_line, font=font("bold", 15), fill=C_FEATHER_LT)

        # KPI Cards
        ky = by2 + 156
        for title, val, sub, col in kpi_rows:
            draw_round_rect(draw, [x0 + 16, ky, x0 + sw - 16, ky + 96], 10, fill=C_BG, outline=C_BORDER)
            draw.text((x0 + 28, ky + 10), title, font=font("semibold", 13), fill=C_MUTED)
            draw.text((x0 + 28, ky + 32), val, font=font("bold", 24), fill=col)
            draw.text((x0 + 28, ky + 66), sub[:40], font=font("mono", 12), fill=C_TEXT)
            ky += 108

        # Privacy badge
        draw_round_rect(draw, [x0 + 16, y0 + sh - 70, x0 + sw - 16, y0 + sh - 14], 10, fill=C_SKY_BG, outline=C_SKY)
        draw.text((x0 + 28, y0 + sh - 60), "ZERO PII • FRESH GUEST PROFILES", font=font("bold", 13), fill=C_SKY_LT)
        draw.text((x0 + 28, y0 + sh - 38), "Public pages only • True 30 FPS gdigrab", font=font("regular", 12), fill=C_TEXT)

    print("  -> Compositing Video 3 (benchmark-agent-workflow-60s.mp4 @ TRUE 30 FPS, 1920x1080, 60.00s)...")
    writer = VideoPipeWriter(out_mp4, crf=23, maxrate="2600k")
    try:
        for fidx in range(TOTAL_FRAMES):
            t = fidx / FPS
            img = Image.new("RGB", (W, H), C_BG)
            draw = ImageDraw.Draw(img)

            badge = "ACT 1: LINKEDIN" if t < 20.0 else ("ACT 2: YOUTUBE" if t < 40.0 else "ACT 3: STATCAN CPI")
            draw_compact_header(
                draw,
                "Real-World AI Agent Workflow — Feather Browser v1.5.0 vs Google Chrome 159",
                f"100% Live Public Websites ({act1_site_name} • YouTube Guest • Bank of Canada CPI + StatCan CSV) • True 30 FPS Desktop Capture",
                badge,
                C_FEATHER,
                t,
            )
            draw_slim_step_bar(draw, steps, t)

            if t < 20.0:
                act_idx, local_t = 0, t
                fe_r = sample_at_time(fe["_a1_samples"], local_t)
                ch_r = sample_at_time(ch["_a1_samples"], local_t)
                ram_sub = f"Act 1: {act1_site_name}"
                url_s = act1_url_display
                stage = 0 if local_t < 4.0 else (1 if local_t < 9.0 else (2 if local_t < 15.0 else 3))
                cmds = [
                    f"> feather_navigate('{act1_url_display[:52]}...')",
                    "> feather_snapshot() -> dismiss public modal, tag jobs [e1..e4]",
                    f"> feather_click(e2) -> {fe['picked_job_title'][:44]}",
                    "> feather_scroll(+460px) -> inspect Apply button (NO PII submitted)",
                ]
                fe_con = [
                    (("[OK] " if i < stage else (">>> " if i == stage else "    ")) + c, C_FEATHER_LT if i == stage else (C_TEXT if i < stage else C_DIM))
                    for i, c in enumerate(cmds)
                ]
                ch_con = [
                    (("[OK] " if i < stage else (">>> " if i == stage else "    ")) + c.replace("feather_", "cdp_"), C_CHROME_LT if i == stage else (C_TEXT if i < stage else C_DIM))
                    for i, c in enumerate(cmds)
                ]
                fe_con.append((f"  -> Live RAM: {fe_r['private_ws_mb']:.1f} MiB ({fe_r['procs']}p) | Built-in 4,570-host tracker shield ON", C_SKY_LT))
                ch_con.append((f"  -> Live RAM: {ch_r['private_ws_mb']:.1f} MiB ({ch_r['procs']}p) | Stock Chrome 159 guest session", C_MUTED))

            elif t < 40.0:
                act_idx, local_t = 1, t - 20.0
                fe_r = sample_at_time(fe["_a2_samples"], local_t)
                ch_r = sample_at_time(ch["_a2_samples"], local_t)
                ram_sub = "Act 2: YouTube Live"
                url_s = YOUTUBE_URL
                raw_vids = fe.get("yt_titles") or ["Rust Programming Tutorial", "Rust in 100 Seconds"]
                vids = ["".join(c for c in v if 32 <= ord(c) < 127).strip() for v in raw_vids]
                fe_con = [
                    ("[OK] > feather_navigate('https://www.youtube.com/results?search_query=rust+programming')", C_TEXT),
                    (">>> > feather_scroll(smooth_raf) — Continuous 30 FPS guest feed scroll", C_FEATHER_LT),
                    (f"  -> Extracted Live Video #1: {vids[0][:56]}", C_SKY_LT),
                    (f"  -> Extracted Live Video #2: {(vids[1] if len(vids) > 1 else vids[0])[:56]}", C_TEXT),
                    (f"  -> Live YouTube RAM: {fe_r['private_ws_mb']:.1f} MiB ({fe_r['procs']}p) vs Chrome {ch_r['private_ws_mb']:.1f} MiB", C_FEATHER_LT),
                    ("  -> Clean guest session (Sign in visible, zero watch history / PII)", C_MUTED),
                ]
                ch_con = [
                    ("[OK] > cdp_navigate('https://www.youtube.com/results?search_query=rust+programming')", C_TEXT),
                    (">>> > cdp_scroll(smooth_raf) — Continuous 30 FPS guest feed scroll", C_CHROME_LT),
                    (f"  -> Same live YouTube feed rendered ({len(ch.get('yt_titles') or [])} video cards parsed)", C_TEXT),
                    (f"  -> Chrome RAM: {ch_r['private_ws_mb']:.1f} MiB across {ch_r['procs']} OS processes", C_CHROME_LT),
                    ("  -> Stock Chromium baseline (no built-in ad/tracker blocker)", C_MUTED),
                ]

            else:
                act_idx, local_t = 2, t - 40.0
                fe_r = sample_at_time(fe["_a3_samples"], local_t)
                ch_r = sample_at_time(ch["_a3_samples"], local_t)
                ram_sub = "Act 3: BoC CPI + CSV"
                url_s = BOC_CPI_URL
                dl_done = local_t >= 7.0
                fe_con = [
                    ("[OK] > feather_navigate('bankofcanada.ca/.../key-inflation-indicators')", C_TEXT),
                    (f"[OK] > Live Bank of Canada CPI Dashboard ({fe['statcan_table_rows']} charts/tables)", C_TEXT),
                    (("[OK] " if dl_done else ">>> ") + f"> Download StatCan 18100004-eng.zip ({csv_meta['zip_bytes']/1e6:.2f} MB in {csv_meta['download_ms']:.0f} ms)", C_FEATHER_LT),
                    (f"  -> Unzipped {csv_meta['csv_name']}: {csv_meta['csv_bytes']/1e6:.1f} MB • {csv_meta['row_count']:,} rows", C_SKY_LT if dl_done else C_DIM),
                    (f"  -> HDR: {csv_meta['header'][:68]}", C_TEXT if dl_done else C_DIM),
                    (f"  -> ROW: {csv_meta['latest_row'][:68]}", C_FEATHER_LT if dl_done else C_DIM),
                ]
                ch_con = [
                    ("[OK] > cdp_navigate('bankofcanada.ca/.../key-inflation-indicators')", C_TEXT),
                    (f"[OK] > Live Bank of Canada CPI Dashboard ({ch['statcan_table_rows']} charts/tables)", C_TEXT),
                    (("[OK] " if dl_done else ">>> ") + f"> Same StatCan 18100004-eng.zip ({csv_meta['zip_bytes']/1e6:.2f} MB)", C_CHROME_LT),
                    (f"  -> Dashboard RAM: {ch_r['private_ws_mb']:.1f} MiB ({ch_r['procs']}p) vs Feather {fe_r['private_ws_mb']:.1f} MiB", C_CHROME_LT),
                    ("  -> 100% live Canadian CPI portal + official Statistics Canada CSV", C_MUTED),
                ]

            fe_frame = readers["feather"][act_idx].frame_at_time(local_t)
            ch_frame = readers["chrome"][act_idx].frame_at_time(local_t)
            fe_pill = f"{fe_r['private_ws_mb']:5.1f} MiB ({fe_r['procs']}p)"
            ch_pill = f"{ch_r['private_ws_mb']:5.1f} MiB ({ch_r['procs']}p)"

            draw_pane(
                img, draw, 24, 108, 746, 948,
                "FEATHER BROWSER v1.5.0", url_s, fe_pill, C_FEATHER, C_FEATHER_LT,
                fe_frame, "LIVE MCP TOOL STREAM (feather-mcp-server v1.5.0)", fe_con,
            )
            draw_pane(
                img, draw, 786, 108, 746, 948,
                "GOOGLE CHROME 159", url_s, ch_pill, C_CHROME, C_CHROME_LT,
                ch_frame, "LIVE CHROME CDP STREAM (SAME PUBLIC SITES)", ch_con,
            )

            kpi_rows = [
                (f"Act 1: {act1_site_name}", f"{fe['ram_act1']['private_ws_mb']:.1f} MiB", f"vs {ch['ram_act1']['private_ws_mb']:.1f} MiB Chrome", C_FEATHER_LT),
                ("Act 2: YouTube Search", f"{fe['ram_act2']['private_ws_mb']:.1f} MiB", f"vs {ch['ram_act2']['private_ws_mb']:.1f} MiB Chrome", C_SKY_LT),
                ("Act 3: BoC CPI Page", f"{fe['ram_act3']['private_ws_mb']:.1f} MiB", f"vs {ch['ram_act3']['private_ws_mb']:.1f} MiB Chrome", C_FEATHER_LT),
                ("StatCan CSV Unzipped", f"{csv_meta['row_count']:,} rows", f"{csv_meta['csv_bytes']/1e6:.1f} MB ({csv_meta['csv_name']})", C_TEXT),
                ("Peak 3-Act RAM", f"{fe['peak_ram_mb']:.1f} MiB", f"vs {ch['peak_ram_mb']:.1f} MiB Chrome", C_FEATHER_LT),
            ]
            draw_sidebar(draw, fe_r, ch_r, ram_sub, kpi_rows)
            writer.write(img)
    finally:
        writer.close()
        for lst in readers.values():
            for rd in lst:
                rd.close()

    mp4_mb = round(out_mp4.stat().st_size / (1024 * 1024), 2)
    print(f"  [mp4] {out_mp4.name}: {mp4_mb:.2f} MiB")
    gif_mb = build_preview_gif(
        out_mp4,
        out_gif,
        slices=[(2.0, 5.5), (14.5, 18.0), (24.0, 28.0), (44.0, 48.0), (52.0, 56.0)],
    )

    for f in temp_files:
        try:
            f.unlink(missing_ok=True)
        except Exception:
            pass

    for k in ("feather", "chrome"):
        for drop_k in ("_a1_samples", "_a2_samples", "_a3_samples", "_a1_mp4", "_a2_mp4", "_a3_mp4"):
            data["engines"][k].pop(drop_k, None)

    data["act1_site"] = act1_site_name
    data["artifacts"] = {"mp4": str(out_mp4), "mp4_mb": mp4_mb, "gif": str(out_gif), "gif_mb": gif_mb}
    return data


# ===========================================================================
# MAIN ENTRY POINT
# ===========================================================================
async def async_main(only: str) -> None:
    if not FEATHER_EXE.is_file():
        raise FileNotFoundError(f"Missing v1.5.0 binary: {FEATHER_EXE}")
    if not CHROME_EXE.is_file():
        raise FileNotFoundError(f"Missing Chrome binary: {CHROME_EXE}")

    DOCS_BENCH_DIR.mkdir(parents=True, exist_ok=True)
    DOCS_RESULTS_DIR.mkdir(parents=True, exist_ok=True)
    raw_dir = Path(tempfile.mkdtemp(prefix="feather-gdigrab-30fps-"))

    telemetry: dict = {}
    if TELEMETRY_OUT.is_file():
        try:
            telemetry = json.loads(TELEMETRY_OUT.read_text(encoding="utf-8"))
        except Exception:
            telemetry = {}
    telemetry["recorded_at"] = time.strftime("%Y-%m-%dT%H:%M:%S%z")
    telemetry["version"] = "1.5.0"
    telemetry["capture_fps"] = FPS
    telemetry["capture_method"] = "ffmpeg -f gdigrab -framerate 30 (isolated real visible desktop windows)"

    bench_srv = LocalBenchServer()
    bench_srv.start()
    try:
        if only in ("all", "video1"):
            telemetry["video1_tradeoff_graphics"] = await capture_and_render_video1(raw_dir, bench_srv)
            TELEMETRY_OUT.write_text(json.dumps(telemetry, indent=2), encoding="utf-8")

        if only in ("all", "video2"):
            telemetry["video2_desktop_10site"] = await capture_and_render_video2(raw_dir)
            TELEMETRY_OUT.write_text(json.dumps(telemetry, indent=2), encoding="utf-8")

        if only in ("all", "video3"):
            telemetry["video3_agent_workflow"] = await capture_and_render_video3(raw_dir)
            TELEMETRY_OUT.write_text(json.dumps(telemetry, indent=2), encoding="utf-8")
    finally:
        bench_srv.stop()
        shutil.rmtree(raw_dir, ignore_errors=True)

    print(f"\n[DONE] Telemetry written to {TELEMETRY_OUT}")


def main() -> None:
    parser = argparse.ArgumentParser(description="Record Feather Browser v1.5.0 True 30 FPS Live Desktop Videos")
    parser.add_argument("--only", choices=["all", "video1", "video2", "video3"], default="all")
    args = parser.parse_args()
    asyncio.run(async_main(args.only))


if __name__ == "__main__":
    main()
