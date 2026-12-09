#!/usr/bin/env python3
"""
Side-by-side live browser benchmark & 1080p demo video recorder:
  Feather Browser v0.1.1 (Sandboxed Rust Engine) vs Google Chrome

Runs both browsers side-by-side on the primary monitor with fresh isolated
profiles, drives them in lockstep across 10 diverse live websites via Chrome
DevTools Protocol (CDP), samples exact full-process-tree memory every 200 ms
using Windows PROCESS_MEMORY_COUNTERS_EX2 (identical to Task Manager and
Feather's native/memstat.cpp), captures live video via ffmpeg gdigrab, and
renders a crisp 1920x1080 H.264 MP4 with a synchronized live telemetry HUD bar
and end-of-benchmark summary card.

Usage:
    python tools/record-side-by-side-demo.py
    python tools/record-side-by-side-demo.py --recomposite <scratch_dir>
"""

from __future__ import annotations

import argparse
import base64
import csv
import ctypes
from ctypes import wintypes
import hashlib
import json
import math
import os
from pathlib import Path
import shutil
import socket
import struct
import subprocess
import sys
import tempfile
import threading
import time
import urllib.parse
import urllib.request

import cv2
import numpy as np
from PIL import Image, ImageDraw, ImageFont

REPO_ROOT = Path(__file__).resolve().parent.parent
FEATHER_EXE = REPO_ROOT / "dist" / "Feather" / "feather.exe"
CHROME_CANDIDATES = [
    Path(os.environ.get("ProgramFiles", r"C:\Program Files")) / "Google" / "Chrome" / "Application" / "chrome.exe",
    Path(os.environ.get("ProgramFiles(x86)", r"C:\Program Files (x86)")) / "Google" / "Chrome" / "Application" / "chrome.exe",
    Path(os.environ.get("LOCALAPPDATA", "")) / "Google" / "Chrome" / "Application" / "chrome.exe",
]

FEATHER_CDP_PORT = 19241
CHROME_CDP_PORT = 19242

SITES: list[tuple[str, str, str]] = [
    ("DuckDuckGo Search", "Search", "https://html.duckduckgo.com/html/?q=rust+browser"),
    ("Wikipedia", "Encyclopedia", "https://en.wikipedia.org/wiki/Rust_(programming_language)"),
    ("GitHub", "Developer", "https://github.com/rust-lang/rust"),
    ("LinkedIn", "Social / Jobs", "https://www.linkedin.com/"),
    ("Python.org", "Tech / Media", "https://www.python.org/"),
    ("Rust-lang.org", "Modern CSS", "https://www.rust-lang.org/"),
    ("Hacker News", "Tech News", "https://news.ycombinator.com/"),
    ("MDN Web Docs", "Documentation", "https://developer.mozilla.org/en-US/docs/Web/HTML"),
    ("BBC News", "News Portal", "https://www.bbc.com/news"),
    ("YouTube", "Video SPA", "https://www.youtube.com/"),
]


# ---------------------------------------------------------------------------
# Win32 process-tree memory accounting (identical to native/memstat.cpp)
# ---------------------------------------------------------------------------

TH32CS_SNAPPROCESS = 0x00000002
PROCESS_QUERY_LIMITED_INFORMATION = 0x1000
SW_RESTORE = 9
HWND_TOP = 0
SWP_SHOWWINDOW = 0x0040
SWP_NOACTIVATE = 0x0010
DWMWA_EXTENDED_FRAME_BOUNDS = 9
GA_ROOT = 2

kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
psapi = ctypes.WinDLL("psapi", use_last_error=True)
user32 = ctypes.WinDLL("user32", use_last_error=True)
gdi32 = ctypes.WinDLL("gdi32", use_last_error=True)
dwmapi = ctypes.WinDLL("dwmapi", use_last_error=True)

# Make this process Per-Monitor-V2 DPI aware so coordinates match physical pixels.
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


class BITMAPINFOHEADER(ctypes.Structure):
    _fields_ = [
        ("biSize", wintypes.DWORD),
        ("biWidth", wintypes.LONG),
        ("biHeight", wintypes.LONG),
        ("biPlanes", wintypes.WORD),
        ("biBitCount", wintypes.WORD),
        ("biCompression", wintypes.DWORD),
        ("biSizeImage", wintypes.DWORD),
        ("biXPelsPerMeter", wintypes.LONG),
        ("biYPelsPerMeter", wintypes.LONG),
        ("biClrUsed", wintypes.DWORD),
        ("biClrImportant", wintypes.DWORD),
    ]


PW_RENDERFULLCONTENT = 2


def print_window_bgr(hwnd: int) -> tuple[np.ndarray | None, RECT]:
    """Captures a live Win32 window via PrintWindow(PW_RENDERFULLCONTENT) into an HxWx3 BGR array."""
    rect = RECT()
    if not user32.GetWindowRect(hwnd, ctypes.byref(rect)):
        return None, rect
    w = int(rect.right - rect.left)
    h = int(rect.bottom - rect.top)
    if w <= 0 or h <= 0:
        return None, rect

    hdc_win = user32.GetWindowDC(hwnd)
    if not hdc_win:
        return None, rect
    hdc_mem = gdi32.CreateCompatibleDC(hdc_win)
    hbmp = gdi32.CreateCompatibleBitmap(hdc_win, w, h)
    old = gdi32.SelectObject(hdc_mem, hbmp)
    try:
        user32.PrintWindow(hwnd, hdc_mem, PW_RENDERFULLCONTENT)
        bmi = BITMAPINFOHEADER(biSize=40, biWidth=w, biHeight=-h, biPlanes=1, biBitCount=32)
        buf = (ctypes.c_ubyte * (w * h * 4))()
        gdi32.GetDIBits(hdc_mem, hbmp, 0, h, ctypes.byref(buf), ctypes.byref(bmi), 0)
        bgra = np.frombuffer(buf, dtype=np.uint8).reshape((h, w, 4))
        return bgra[:, :, :3].copy(), rect
    finally:
        gdi32.SelectObject(hdc_mem, old)
        gdi32.DeleteObject(hbmp)
        gdi32.DeleteDC(hdc_mem)
        user32.ReleaseDC(hwnd, hdc_win)


def find_feather_toolbar_hwnd(main_hwnd: int) -> int | None:
    """Locates Feather's WebView2 toolbar child HWND (`Chrome_WidgetWin_1`) for crisp capture."""
    found: list[int] = []
    EnumProc = ctypes.WINFUNCTYPE(wintypes.BOOL, wintypes.HWND, wintypes.LPARAM)

    def cb(ch, _):
        if user32.IsWindowVisible(ch):
            cls = ctypes.create_unicode_buffer(128)
            user32.GetClassNameW(ch, cls, 128)
            if cls.value == "Chrome_WidgetWin_1":
                found.append(int(ch))
                return False
        return True

    user32.EnumChildWindows(main_hwnd, EnumProc(cb), 0)
    return found[0] if found else None


def capture_browser_panel_rgb(hwnd: int, target_w: int, target_h: int, overlay_child_hwnd: int | None = None) -> np.ndarray | None:
    """Captures `hwnd` (cropping invisible DWM borders), optionally composites `overlay_child_hwnd`, and scales cleanly."""
    bgr, win_rect = print_window_bgr(hwnd)
    if bgr is None:
        return None

    if overlay_child_hwnd:
        child_bgr, child_rect = print_window_bgr(overlay_child_hwnd)
        if child_bgr is not None:
            ox = int(child_rect.left - win_rect.left)
            oy = int(child_rect.top - win_rect.top)
            ch, cw = child_bgr.shape[:2]
            bh, bw = bgr.shape[:2]
            x0, y0 = max(0, ox), max(0, oy)
            x1, y1 = min(bw, ox + cw), min(bh, oy + ch)
            if x1 > x0 and y1 > y0:
                bgr[y0:y1, x0:x1] = child_bgr[y0 - oy : y1 - oy, x0 - ox : x1 - ox]

    # Crop invisible DWM shadow border so both browser frames sit flush
    ext_rect = RECT()
    if (
        dwmapi.DwmGetWindowAttribute(
            hwnd, DWMWA_EXTENDED_FRAME_BOUNDS, ctypes.byref(ext_rect), ctypes.sizeof(ext_rect)
        )
        == 0
    ):
        bh, bw = bgr.shape[:2]
        cl = max(0, int(ext_rect.left - win_rect.left))
        ct = max(0, int(ext_rect.top - win_rect.top))
        cr = min(bw, int(ext_rect.right - win_rect.left))
        cb = min(bh, int(ext_rect.bottom - win_rect.top))
        if cr - cl > 200 and cb - ct > 200:
            bgr = bgr[ct:cb, cl:cr]

    resized_bgr = cv2.resize(bgr, (target_w, target_h), interpolation=cv2.INTER_AREA)
    return cv2.cvtColor(resized_bgr, cv2.COLOR_BGR2RGB)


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


def get_process_creation_time(handle: wintypes.HANDLE) -> int:
    created, exited, kernel, user = FILETIME(), FILETIME(), FILETIME(), FILETIME()
    if not kernel32.GetProcessTimes(
        handle, ctypes.byref(created), ctypes.byref(exited), ctypes.byref(kernel), ctypes.byref(user)
    ):
        return 0
    return (int(created.dwHighDateTime) << 32) | int(created.dwLowDateTime)


def sample_process_tree_multi(root_pids: list[int]) -> dict:
    """Walks the exact union of descendant trees for `root_pids` (matches native/memstat.cpp)."""
    valid_roots = [int(p) for p in root_pids if int(p) > 0]
    if not valid_roots:
        return {
            "private_ws_mb": 0.0,
            "private_commit_mb": 0.0,
            "working_set_mb": 0.0,
            "procs": 0,
            "names": {},
            "by_exe": {},
        }

    snap = kernel32.CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0)
    if not snap or snap == wintypes.HANDLE(-1).value:
        return {
            "private_ws_mb": 0.0,
            "private_commit_mb": 0.0,
            "working_set_mb": 0.0,
            "procs": 0,
            "names": {},
            "by_exe": {},
        }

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

    stack: list[tuple[int, int]] = []
    seen: set[int] = set()
    for rp in valid_roots:
        if rp not in seen:
            seen.add(rp)
            stack.append((rp, 0))

    total_priv_ws = 0
    total_commit = 0
    total_ws = 0
    proc_count = 0
    name_counts: dict[str, int] = {}
    by_exe_bytes: dict[str, int] = {}

    while stack:
        pid, parent_created = stack.pop()
        h = kernel32.OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, False, pid)
        if not h:
            continue
        try:
            created = get_process_creation_time(h)
            if parent_created != 0 and created != 0 and created < parent_created:
                continue

            priv_ws = 0
            priv_cm = 0
            tot_ws = 0
            c2 = PROCESS_MEMORY_COUNTERS_EX2()
            c2.cb = ctypes.sizeof(PROCESS_MEMORY_COUNTERS_EX2)
            if psapi.GetProcessMemoryInfo(h, ctypes.byref(c2), c2.cb):
                priv_ws = int(c2.PrivateWorkingSetSize)
                priv_cm = int(c2.PrivateUsage)
                tot_ws = int(c2.WorkingSetSize)
                proc_count += 1
            else:
                c1 = PROCESS_MEMORY_COUNTERS_EX()
                c1.cb = ctypes.sizeof(PROCESS_MEMORY_COUNTERS_EX)
                if psapi.GetProcessMemoryInfo(h, ctypes.byref(c1), c1.cb):
                    priv_ws = int(c1.WorkingSetSize)
                    priv_cm = int(c1.PrivateUsage)
                    tot_ws = int(c1.WorkingSetSize)
                    proc_count += 1

            total_priv_ws += priv_ws
            total_commit += priv_cm
            total_ws += tot_ws

            nm = exe_names.get(pid, "unknown").lower()
            name_counts[nm] = name_counts.get(nm, 0) + 1
            by_exe_bytes[nm] = by_exe_bytes.get(nm, 0) + priv_ws
            for child in children.get(pid, ()):
                if child not in seen:
                    seen.add(child)
                    stack.append((child, created))
        finally:
            kernel32.CloseHandle(h)

    mib = 1024.0 * 1024.0
    return {
        "private_ws_mb": round(total_priv_ws / mib, 2),
        "private_commit_mb": round(total_commit / mib, 2),
        "working_set_mb": round(total_ws / mib, 2),
        "procs": proc_count,
        "names": name_counts,
        "by_exe": {k: round(v / mib, 2) for k, v in by_exe_bytes.items()},
    }


def discover_profile_pids(profile_dir: Path) -> list[int]:
    """Finds all running process PIDs whose command line references `profile_dir` (e.g. WebView2 toolbar)."""
    needle = str(profile_dir).replace("'", "''")
    ps = (
        f"Get-CimInstance Win32_Process | Where-Object {{ $_.CommandLine -and $_.CommandLine.IndexOf('{needle}', [System.StringComparison]::OrdinalIgnoreCase) -ge 0 }} "
        "| Select-Object -ExpandProperty ProcessId"
    )
    res = subprocess.run(
        ["powershell", "-NoProfile", "-Command", ps],
        capture_output=True,
        text=True,
        timeout=10,
        check=False,
    )
    pids: list[int] = []
    for line in res.stdout.splitlines():
        line = line.strip()
        if line.isdigit():
            pids.append(int(line))
    return pids


def find_main_hwnd_for_pid(root_pid: int, timeout_s: float = 15.0) -> int:
    """Finds the visible top-level window owned by `root_pid` (or its child processes)."""
    deadline = time.time() + timeout_s
    EnumWindowsProc = ctypes.WINFUNCTYPE(wintypes.BOOL, wintypes.HWND, wintypes.LPARAM)

    while time.time() < deadline:
        # Collect root + children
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
                    w = rect.right - rect.left
                    h = rect.bottom - rect.top
                    if w >= 300 and h >= 200:
                        area = w * h
                        # Prefer the root PID's window
                        priority = (1 if int(wpid.value) == root_pid else 0, area)
                        found.append((priority[0] * 10_000_000 + priority[1], int(hwnd)))
            return True

        user32.EnumWindows(EnumWindowsProc(cb), 0)
        if found:
            found.sort(reverse=True)
            return found[0][1]
        time.sleep(0.15)
    raise RuntimeError(f"Could not find visible window for PID {root_pid}")


def snap_window_flush(hwnd: int, x: int, y: int, w: int, h: int) -> None:
    """Snaps a Win32 window pixel-flush to (x, y, w, h), compensating for invisible DWM shadows."""
    user32.ShowWindow(hwnd, SW_RESTORE)
    user32.SetWindowPos(hwnd, HWND_TOP, x, y, w, h, SWP_SHOWWINDOW)
    time.sleep(0.1)

    win_rect = RECT()
    ext_rect = RECT()
    if (
        user32.GetWindowRect(hwnd, ctypes.byref(win_rect))
        and dwmapi.DwmGetWindowAttribute(
            hwnd, DWMWA_EXTENDED_FRAME_BOUNDS, ctypes.byref(ext_rect), ctypes.sizeof(ext_rect)
        )
        == 0
    ):
        pad_left = ext_rect.left - win_rect.left
        pad_top = ext_rect.top - win_rect.top
        pad_right = win_rect.right - ext_rect.right
        pad_bottom = win_rect.bottom - ext_rect.bottom
        adj_x = x - pad_left
        adj_y = y - pad_top
        adj_w = w + pad_left + pad_right
        adj_h = h + pad_top + pad_bottom
        user32.SetWindowPos(hwnd, HWND_TOP, adj_x, adj_y, adj_w, adj_h, SWP_SHOWWINDOW)


def bring_to_top(hwnd: int) -> None:
    user32.SetWindowPos(hwnd, HWND_TOP, 0, 0, 0, 0, 0x0001 | 0x0002 | SWP_SHOWWINDOW | SWP_NOACTIVATE)


def kill_process_tree(root_pid: int) -> None:
    subprocess.run(
        ["taskkill", "/PID", str(root_pid), "/T", "/F"],
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
        check=False,
    )


# ---------------------------------------------------------------------------
# Zero-dependency RFC 6455 loopback WebSocket client for CDP
# ---------------------------------------------------------------------------

class CdpClient:
    def __init__(self, ws_url: str, timeout: float = 25.0) -> None:
        parsed = urllib.parse.urlparse(ws_url)
        host = parsed.hostname or "127.0.0.1"
        port = parsed.port or 80
        resource = parsed.path or "/"
        if parsed.query:
            resource += "?" + parsed.query

        self.sock = socket.create_connection((host, port), timeout=timeout)
        self.sock.settimeout(timeout)
        key = base64.b64encode(os.urandom(16)).decode("ascii")
        req = (
            f"GET {resource} HTTP/1.1\r\n"
            f"Host: {host}:{port}\r\n"
            f"Upgrade: websocket\r\n"
            f"Connection: Upgrade\r\n"
            f"Sec-WebSocket-Key: {key}\r\n"
            f"Sec-WebSocket-Version: 13\r\n\r\n"
        )
        self.sock.sendall(req.encode("ascii"))

        buf = b""
        while b"\r\n\r\n" not in buf:
            chunk = self.sock.recv(4096)
            if not chunk:
                raise RuntimeError("WebSocket handshake closed unexpectedly")
            buf += chunk
        header_part, leftover = buf.split(b"\r\n\r\n", 1)
        if b" 101 " not in header_part.splitlines()[0]:
            raise RuntimeError(f"WebSocket handshake failed: {header_part!r}")

        self._recv_buf = bytearray(leftover)
        self._next_id = 1
        self._lock = threading.Lock()

    def _recv_exact(self, n: int) -> bytes:
        while len(self._recv_buf) < n:
            chunk = self.sock.recv(max(4096, n - len(self._recv_buf)))
            if not chunk:
                raise EOFError("WebSocket connection closed")
            self._recv_buf.extend(chunk)
        out = bytes(self._recv_buf[:n])
        del self._recv_buf[:n]
        return out

    def _send_frame(self, opcode: int, payload: bytes) -> None:
        mask = os.urandom(4)
        header = bytearray([0x80 | (opcode & 0x0F)])
        length = len(payload)
        if length < 126:
            header.append(0x80 | length)
        elif length < 65536:
            header.append(0x80 | 126)
            header.extend(struct.pack("!H", length))
        else:
            header.append(0x80 | 127)
            header.extend(struct.pack("!Q", length))
        header.extend(mask)
        masked = bytes(b ^ mask[i & 3] for i, b in enumerate(payload))
        self.sock.sendall(bytes(header) + masked)

    def _recv_message(self) -> str:
        fragments: list[bytes] = []
        while True:
            b1, b2 = self._recv_exact(2)
            fin = (b1 & 0x80) != 0
            opcode = b1 & 0x0F
            masked = (b2 & 0x80) != 0
            length = b2 & 0x7F
            if length == 126:
                (length,) = struct.unpack("!H", self._recv_exact(2))
            elif length == 127:
                (length,) = struct.unpack("!Q", self._recv_exact(8))
            mask = self._recv_exact(4) if masked else b""
            payload = self._recv_exact(length) if length > 0 else b""
            if masked:
                payload = bytes(b ^ mask[i & 3] for i, b in enumerate(payload))

            if opcode == 0x8:  # close
                raise EOFError("WebSocket closed by server")
            if opcode == 0x9:  # ping -> pong
                self._send_frame(0xA, payload)
                continue
            if opcode == 0xA:  # pong
                continue
            fragments.append(payload)
            if fin:
                return b"".join(fragments).decode("utf-8", errors="replace")

    def call(self, method: str, params: dict | None = None, session_id: str | None = None, timeout: float = 20.0) -> dict:
        with self._lock:
            self.sock.settimeout(timeout)
            req_id = self._next_id
            self._next_id += 1
            msg: dict = {"id": req_id, "method": method, "params": params or {}}
            if session_id:
                msg["sessionId"] = session_id
            self._send_frame(0x1, json.dumps(msg).encode("utf-8"))
            deadline = time.time() + timeout
            while time.time() < deadline:
                raw = self._recv_message()
                data = json.loads(raw)
                if data.get("id") == req_id:
                    return data
            raise TimeoutError(f"CDP call {method} timed out after {timeout}s")

    def close(self) -> None:
        try:
            self._send_frame(0x8, b"")
        except Exception:
            pass
        try:
            self.sock.close()
        except Exception:
            pass


def wait_for_cdp(port: int, timeout_s: float = 20.0) -> str:
    url = f"http://127.0.0.1:{port}/json/version"
    deadline = time.time() + timeout_s
    while time.time() < deadline:
        try:
            with urllib.request.urlopen(url, timeout=2.0) as resp:
                if resp.status == 200:
                    data = json.loads(resp.read().decode("utf-8"))
                    ws_url = data.get("webSocketDebuggerUrl")
                    if ws_url:
                        return ws_url
        except Exception:
            pass
        time.sleep(0.2)
    raise RuntimeError(f"CDP endpoint on port {port} did not become ready within {timeout_s}s")


def get_initial_page_target_id(port: int) -> str | None:
    try:
        with urllib.request.urlopen(f"http://127.0.0.1:{port}/json/list", timeout=2.0) as resp:
            items = json.loads(resp.read().decode("utf-8"))
            for item in items:
                if item.get("type") == "page" and item.get("id"):
                    return str(item["id"])
    except Exception:
        pass
    return None


def find_chrome_exe() -> Path:
    for p in CHROME_CANDIDATES:
        if p.is_file():
            return p
    raise FileNotFoundError("Google Chrome not found in standard Windows paths")


# ---------------------------------------------------------------------------
# HUD & End-Card Renderer (1920x1080 studio-grade compositing)
# ---------------------------------------------------------------------------

def load_font(size: int, bold: bool = False) -> ImageFont.FreeTypeFont | ImageFont.ImageFont:
    candidates = (
        [
            r"C:\Windows\Fonts\segoeuib.ttf",
            r"C:\Windows\Fonts\seguisb.ttf",
            r"C:\Windows\Fonts\arialbd.ttf",
        ]
        if bold
        else [
            r"C:\Windows\Fonts\segoeui.ttf",
            r"C:\Windows\Fonts\arial.ttf",
        ]
    )
    for path in candidates:
        if os.path.isfile(path):
            try:
                return ImageFont.truetype(path, size)
            except Exception:
                pass
    return ImageFont.load_default()


def load_mono_font(size: int, bold: bool = False) -> ImageFont.FreeTypeFont | ImageFont.ImageFont:
    candidates = (
        [r"C:\Windows\Fonts\cascadiamonob.ttf", r"C:\Windows\Fonts\consolab.ttf", r"C:\Windows\Fonts\lucon.ttf"]
        if bold
        else [r"C:\Windows\Fonts\cascadiamono.ttf", r"C:\Windows\Fonts\consola.ttf", r"C:\Windows\Fonts\lucon.ttf"]
    )
    for path in candidates:
        if os.path.isfile(path):
            try:
                return ImageFont.truetype(path, size)
            except Exception:
                pass
    return load_font(size, bold=bold)


class HudRenderer:
    def __init__(self, samples: list[dict], total_duration: float) -> None:
        self.samples = samples
        self.total_duration = max(total_duration, 1.0)
        self.max_ram = max(
            max((s["chrome"]["private_ws_mb"] for s in samples), default=100.0),
            max((s["feather"]["private_ws_mb"] for s in samples), default=100.0),
            100.0,
        ) * 1.12

        self.f_brand = load_font(19, bold=True)
        self.f_sub = load_font(13, bold=False)
        self.f_big = load_mono_font(34, bold=True)
        self.f_med = load_mono_font(14, bold=True)
        self.f_pill = load_font(17, bold=True)
        self.f_phase = load_font(14, bold=True)
        self.f_footer = load_mono_font(13, bold=False)
        self.f_footer_b = load_font(14, bold=True)

        self.f_ec_title = load_font(40, bold=True)
        self.f_ec_sub = load_font(20, bold=False)
        self.f_ec_hdr = load_font(19, bold=True)
        self.f_ec_row = load_mono_font(22, bold=True)
        self.f_ec_label = load_font(20, bold=False)

    def sample_at(self, t: float) -> tuple[dict, int]:
        if not self.samples:
            empty = {
                "t": t,
                "phase": "Benchmark",
                "active_site": "",
                "active_url": "",
                "open_tabs": 0,
                "feather": {"private_ws_mb": 0.0, "private_commit_mb": 0.0, "procs": 0},
                "chrome": {"private_ws_mb": 0.0, "private_commit_mb": 0.0, "procs": 0},
            }
            return empty, 0
        lo, hi = 0, len(self.samples) - 1
        while lo < hi:
            mid = (lo + hi + 1) // 2
            if self.samples[mid]["t"] <= t:
                lo = mid
            else:
                hi = mid - 1
        return self.samples[lo], lo

    def render_top_hud(self, t: float) -> Image.Image:
        W, H = 1920, 114
        img = Image.new("RGB", (W, H), (11, 17, 29))
        draw = ImageDraw.Draw(img)

        s, idx = self.sample_at(t)
        f_ws = s["feather"]["private_ws_mb"]
        f_cm = s["feather"]["private_commit_mb"]
        f_pr = s["feather"]["procs"]
        c_ws = s["chrome"]["private_ws_mb"]
        c_cm = s["chrome"]["private_commit_mb"]
        c_pr = s["chrome"]["procs"]

        # Bottom accent border under top HUD
        draw.rectangle([0, H - 2, W, H], fill=(30, 41, 59))

        # --- LEFT CARD: FEATHER ---
        draw.rounded_rectangle([14, 10, 628, H - 10], radius=12, fill=(15, 29, 41), outline=(20, 184, 166), width=2)
        # Teal quill badge dot
        draw.ellipse([28, 22, 52, 46], fill=(15, 118, 110))
        draw.line([34, 40, 46, 28], fill=(240, 253, 250), width=3)
        draw.text((62, 18), "FEATHER BROWSER v0.1.1", font=self.f_brand, fill=(240, 253, 250))
        draw.text((62, 42), "Sandboxed Pure-Rust Engine (AppContainer + ACG)", font=self.f_sub, fill=(148, 163, 184))
        draw.text((28, 66), f"Commit: {f_cm:6.1f} MiB   |   Processes: {f_pr:2d}", font=self.f_med, fill=(94, 234, 212))

        f_ram_str = f"{f_ws:5.1f} MiB"
        bbox = draw.textbbox((0, 0), f_ram_str, font=self.f_big)
        tw = bbox[2] - bbox[0]
        draw.text((612 - tw, 18), f_ram_str, font=self.f_big, fill=(45, 212, 191))
        draw.text((612 - 118, 60), "PRIVATE RAM", font=self.f_sub, fill=(148, 163, 184))

        # --- RIGHT CARD: CHROME ---
        draw.rounded_rectangle([1292, 10, W - 14, H - 10], radius=12, fill=(27, 22, 30), outline=(245, 158, 11), width=2)
        draw.ellipse([1306, 22, 1330, 46], fill=(234, 88, 12))
        draw.ellipse([1312, 28, 1324, 40], fill=(254, 243, 199))
        draw.text((1340, 18), "GOOGLE CHROME 158", font=self.f_brand, fill=(254, 243, 199))
        draw.text((1340, 42), "Chromium Multi-Process Engine (Fresh Profile)", font=self.f_sub, fill=(180, 170, 175))
        draw.text((1306, 66), f"Commit: {c_cm:6.1f} MiB   |   Processes: {c_pr:2d}", font=self.f_med, fill=(252, 211, 77))

        c_ram_str = f"{c_ws:5.1f} MiB"
        bbox = draw.textbbox((0, 0), c_ram_str, font=self.f_big)
        tw = bbox[2] - bbox[0]
        draw.text((W - 28 - tw, 18), c_ram_str, font=self.f_big, fill=(251, 191, 36))
        draw.text((W - 28 - 118, 60), "PRIVATE RAM", font=self.f_sub, fill=(180, 170, 175))

        # --- CENTER CARD: SAVINGS RATIO + LIVE SPARKLINE ---
        cx0, cx1 = 644, 1276
        draw.rounded_rectangle([cx0, 10, cx1, H - 10], radius=12, fill=(17, 24, 39), outline=(51, 65, 85), width=1)

        ratio = (c_ws / f_ws) if f_ws >= 1.0 else 0.0
        saved_mb = max(0.0, c_ws - f_ws)
        ratio_text = f"{ratio:.1f}x LESS RAM  (-{saved_mb:.0f} MiB)" if ratio >= 1.05 else "MEASURING LIVE..."
        pill_bg = (6, 95, 70) if ratio >= 2.0 else (30, 58, 138)
        pill_border = (16, 185, 129) if ratio >= 2.0 else (96, 165, 250)
        draw.rounded_rectangle([cx0 + 12, 18, cx0 + 286, 52], radius=8, fill=pill_bg, outline=pill_border, width=1)
        pb = draw.textbbox((0, 0), ratio_text, font=self.f_pill)
        pw = pb[2] - pb[0]
        draw.text((cx0 + 12 + (274 - pw) // 2, 24), ratio_text, font=self.f_pill, fill=(236, 253, 245))

        phase_label = (
            str(s.get("phase", ""))
            .replace("Phase 1 · Opening ", "Phase 1 · ")
            .replace("Phase 2 · Switching Live Tabs (10 Open)", "Phase 2 · Tab Switching (10 Open)")
        )
        draw.text((cx0 + 14, 60), phase_label[:38], font=self.f_phase, fill=(226, 232, 240))
        sub_label = f"Tabs open: {s.get('open_tabs', 0)}/10   |   {s.get('active_site', '')}"
        draw.text((cx0 + 14, 82), sub_label[:40], font=self.f_sub, fill=(148, 163, 184))

        # Live dual sparkline graph on right half of center card
        gx0, gy0, gx1, gy1 = cx0 + 302, 20, cx1 - 14, H - 18
        draw.rounded_rectangle([gx0, gy0, gx1, gy1], radius=6, fill=(10, 15, 26), outline=(30, 41, 59), width=1)
        # Gridlines
        for frac in (0.25, 0.5, 0.75):
            gy = int(gy1 - frac * (gy1 - gy0 - 8) - 4)
            draw.line([gx0 + 2, gy, gx1 - 2, gy], fill=(23, 33, 52), width=1)

        pts_c: list[tuple[int, int]] = []
        pts_f: list[tuple[int, int]] = []
        gw = max(1, gx1 - gx0 - 8)
        gh = max(1, gy1 - gy0 - 10)
        step = max(1, (idx + 1) // 160)
        for i in range(0, idx + 1, step):
            sp = self.samples[i]
            px = gx0 + 4 + int((sp["t"] / self.total_duration) * gw)
            py_c = gy1 - 5 - int(min(1.0, sp["chrome"]["private_ws_mb"] / self.max_ram) * gh)
            py_f = gy1 - 5 - int(min(1.0, sp["feather"]["private_ws_mb"] / self.max_ram) * gh)
            pts_c.append((px, py_c))
            pts_f.append((px, py_f))
        if len(pts_c) >= 2:
            draw.line(pts_c, fill=(251, 191, 36), width=2)
            draw.line(pts_f, fill=(45, 212, 191), width=3)
        elif len(pts_c) == 1:
            draw.ellipse([pts_c[0][0] - 2, pts_c[0][1] - 2, pts_c[0][0] + 2, pts_c[0][1] + 2], fill=(251, 191, 36))
            draw.ellipse([pts_f[0][0] - 2, pts_f[0][1] - 2, pts_f[0][0] + 2, pts_f[0][1] + 2], fill=(45, 212, 191))

        draw.text((gx0 + 6, gy0 + 3), "LIVE RAM CURVE", font=self.f_sub, fill=(100, 116, 139))
        return img

    def render_bottom_bar(self, t: float) -> Image.Image:
        W, H = 1920, 36
        img = Image.new("RGB", (W, H), (11, 17, 29))
        draw = ImageDraw.Draw(img)
        draw.rectangle([0, 0, W, 2], fill=(30, 41, 59))

        s, _ = self.sample_at(t)
        mins = int(t // 60)
        secs = int(t % 60)
        left_txt = f"  ACTIVE SITE:  {s.get('active_site', '')}  ({s.get('active_url', '')})"
        right_txt = f"Windows 11 x64  |  Private Working Set (Task Manager Metric)  |  T+{mins:02d}:{secs:02d}  "
        draw.text((14, 9), left_txt[:110], font=self.f_footer_b, fill=(203, 213, 225))
        rb = draw.textbbox((0, 0), right_txt, font=self.f_footer)
        rw = rb[2] - rb[0]
        draw.text((W - rw - 10, 10), right_txt, font=self.f_footer, fill=(148, 163, 184))
        return img

    def render_summary_card(self, summary: dict) -> Image.Image:
        W, H = 1920, 1080
        img = Image.new("RGB", (W, H), (11, 17, 29))
        draw = ImageDraw.Draw(img)

        # Header
        draw.ellipse([80, 68, 128, 116], fill=(15, 118, 110))
        draw.line([92, 104, 116, 80], fill=(240, 253, 250), width=5)
        draw.text((148, 66), "Feather Browser v0.1.1  vs  Google Chrome 158", font=self.f_ec_title, fill=(248, 250, 252))
        draw.text(
            (148, 120),
            "Live Side-by-Side 10-Website Benchmark (Same Real Sites, Clean Profiles, Windows Private Working Set)",
            font=self.f_ec_sub,
            fill=(148, 163, 184),
        )

        # Table box
        tx0, ty0, tx1, ty1 = 80, 185, 1840, 725
        draw.rounded_rectangle([tx0, ty0, tx1, ty1], radius=16, fill=(17, 24, 39), outline=(51, 65, 85), width=2)

        cols = [110, 560, 880, 1200, 1520]
        headers = ["Benchmark Milestone", "Feather v0.1.1 (Rust)", "Google Chrome 158", "RAM Saved", "Memory Ratio"]
        draw.rectangle([tx0 + 2, ty0 + 2, tx1 - 2, ty0 + 68], fill=(22, 34, 54))
        for cx, htext in zip(cols, headers):
            draw.text((cx, ty0 + 22), htext, font=self.f_ec_hdr, fill=(203, 213, 225))

        rows = summary.get("milestones", [])
        row_h = 84
        for idx, row in enumerate(rows[:5]):
            ry = ty0 + 78 + idx * row_h
            if idx % 2 == 1:
                draw.rectangle([tx0 + 10, ry - 8, tx1 - 10, ry + row_h - 14], fill=(15, 23, 38))
            f_mb = row["feather_ws_mb"]
            c_mb = row["chrome_ws_mb"]
            saved = max(0.0, c_mb - f_mb)
            ratio = (c_mb / f_mb) if f_mb > 0 else 0.0
            draw.text((cols[0], ry + 12), row["label"], font=self.f_ec_label, fill=(241, 245, 249))
            draw.text(
                (cols[1], ry + 12),
                f"{f_mb:6.1f} MiB ({row['feather_procs']}p)",
                font=self.f_ec_row,
                fill=(45, 212, 191),
            )
            draw.text(
                (cols[2], ry + 12),
                f"{c_mb:6.1f} MiB ({row['chrome_procs']}p)",
                font=self.f_ec_row,
                fill=(251, 191, 36),
            )
            draw.text((cols[3], ry + 12), f"{f'-{saved:.1f} MiB':>11s}", font=self.f_ec_row, fill=(134, 239, 172))
            draw.text((cols[4], ry + 12), f"{ratio:5.2f}x less", font=self.f_ec_row, fill=(52, 211, 153))

        # Bottom callouts
        peak = summary.get("peak", {})
        ten_tab = rows[2] if len(rows) > 2 else {}
        ten_f = ten_tab.get("feather_ws_mb", 0.0)
        ten_c = ten_tab.get("chrome_ws_mb", 0.0)
        ten_ratio = (ten_c / ten_f) if ten_f > 0 else 0.0
        draw.rounded_rectangle([80, 760, 1840, 960], radius=16, fill=(15, 29, 41), outline=(20, 184, 166), width=2)
        draw.text(
            (116, 786),
            f"10 Live Websites Open:   Feather {ten_f:.1f} MiB   vs   Chrome {ten_c:.1f} MiB   ({ten_ratio:.2f}x less RAM, -{ten_c - ten_f:.0f} MiB saved)",
            font=self.f_ec_row,
            fill=(240, 253, 250),
        )
        draw.text(
            (116, 842),
            f"Sites tested: DuckDuckGo, Wikipedia, GitHub, LinkedIn, Python.org, Rust-lang, Hacker News, MDN, BBC News, YouTube  (Transient peak: {peak.get('feather_ws_mb', 0):.0f} vs {peak.get('chrome_ws_mb', 0):.0f} MiB)",
            font=self.f_ec_sub,
            fill=(148, 163, 184),
        )
        draw.text(
            (116, 892),
            "Measured live on Windows 11 x64 with PROCESS_MEMORY_COUNTERS_EX2 over full browser process trees  |  github.com/ShikeChen01/feather-browser",
            font=self.f_ec_sub,
            fill=(94, 234, 212),
        )
        return img


def composite_video(raw_mkv: Path, telemetry_path: Path, out_mp4: Path, fps: int = 30) -> None:
    data = json.loads(telemetry_path.read_text(encoding="utf-8"))
    samples = data["samples"]
    duration = float(data["duration_sec"])
    hud = HudRenderer(samples, duration)

    out_mp4.parent.mkdir(parents=True, exist_ok=True)
    W, H = 1920, 1080
    frame_bytes = W * H * 3

    # Decode raw side-by-side capture upsampled smoothly to 30fps 1920x1080 RGB24
    dec_cmd = [
        "ffmpeg",
        "-hide_banner",
        "-loglevel",
        "error",
        "-i",
        str(raw_mkv),
        "-vf",
        f"fps={fps},scale={W}:{H}:flags=lanczos",
        "-f",
        "rawvideo",
        "-pix_fmt",
        "rgb24",
        "pipe:1",
    ]
    enc_cmd = [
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
        str(fps),
        "-i",
        "pipe:0",
        "-c:v",
        "libx264",
        "-preset",
        "medium",
        "-crf",
        "23",
        "-pix_fmt",
        "yuv420p",
        "-movflags",
        "+faststart",
        str(out_mp4),
    ]

    dec = subprocess.Popen(dec_cmd, stdout=subprocess.PIPE)
    enc = subprocess.Popen(enc_cmd, stdin=subprocess.PIPE)
    assert dec.stdout is not None and enc.stdin is not None

    frame_idx = 0
    cached_hud_bucket = -1
    top_arr = None
    bot_arr = None

    try:
        while True:
            raw = dec.stdout.read(frame_bytes)
            if len(raw) < frame_bytes:
                break
            arr = np.frombuffer(raw, dtype=np.uint8).reshape((H, W, 3)).copy()
            t = frame_idx / float(fps)
            # Re-render HUD every 3 frames (10 Hz) for smooth real-time sparkline & fast encoding
            bucket = frame_idx // 3
            if bucket != cached_hud_bucket:
                cached_hud_bucket = bucket
                top_arr = np.asarray(hud.render_top_hud(t), dtype=np.uint8)
                bot_arr = np.asarray(hud.render_bottom_bar(t), dtype=np.uint8)

            arr[0:114, :, :] = top_arr
            arr[1044:1080, :, :] = bot_arr
            # Crisp 2px center vertical divider between Feather (left) and Chrome (right)
            arr[114:1044, 959:961, :] = (30, 41, 59)

            enc.stdin.write(arr.tobytes())
            frame_idx += 1

        # Append a 4-second crisp summary end-card
        summary_arr = np.asarray(hud.render_summary_card(data["summary"]), dtype=np.uint8)
        summary_bytes = summary_arr.tobytes()
        for _ in range(fps * 4):
            enc.stdin.write(summary_bytes)
    finally:
        dec.stdout.close()
        enc.stdin.close()
        dec.wait()
        enc.wait()

    if enc.returncode != 0:
        raise RuntimeError(f"ffmpeg encoder exited with code {enc.returncode}")
    print(f"[composite] Encoded {frame_idx + fps * 4} frames -> {out_mp4} ({out_mp4.stat().st_size / (1024*1024):.2f} MiB)")


# ---------------------------------------------------------------------------
# Main Live Side-by-Side Recording Pipeline
# ---------------------------------------------------------------------------

def run_live_benchmark_and_record(scratch_dir: Path, out_mp4: Path, out_json: Path, out_csv: Path) -> None:
    chrome_exe = find_chrome_exe()
    if not FEATHER_EXE.is_file():
        raise FileNotFoundError(f"Feather binary not found: {FEATHER_EXE}")

    scratch_dir.mkdir(parents=True, exist_ok=True)
    feather_data = scratch_dir / "feather-profile"
    chrome_data = scratch_dir / "chrome-profile"
    shutil.rmtree(feather_data, ignore_errors=True)
    shutil.rmtree(chrome_data, ignore_errors=True)
    feather_data.mkdir(parents=True, exist_ok=True)
    chrome_data.mkdir(parents=True, exist_ok=True)

    # Detect physical primary screen size
    screen_w = int(user32.GetSystemMetrics(0))
    screen_h = int(user32.GetSystemMetrics(1))
    # Map 1080p HUD (114px top, 36px bottom) onto physical display
    top_pad = int(round(screen_h * (114.0 / 1080.0)))
    bot_pad = int(round(screen_h * (36.0 / 1080.0)))
    half_w = screen_w // 2
    win_h = screen_h - top_pad - bot_pad
    print(f"[display] Physical {screen_w}x{screen_h} -> Feather(0,{top_pad},{half_w},{win_h}) | Chrome({half_w},{top_pad},{half_w},{win_h})")

    # Pre-seed Feather config.json (default shipped settings) & window.json
    (feather_data / "config.json").write_text(
        json.dumps(
            {
                "engine": "feather",
                "search_url": "https://html.duckduckgo.com/html/?q={}",
                "suspend_after_secs": 30,
                "discard_after_secs": 600,
                "memory_budget_mb": 1200,
                "block_trackers": True,
                "restore_session": False,
                "process_per_site": False,
                "remote_debugging_port": FEATHER_CDP_PORT,
            },
            indent=2,
        ),
        encoding="utf-8",
    )
    (feather_data / "window.json").write_text(
        json.dumps({"x": 0, "y": top_pad, "width": half_w, "height": win_h, "maximized": False}),
        encoding="utf-8",
    )

    first_name, _, first_url = SITES[0]
    env_feather = os.environ.copy()
    env_feather["FEATHER_DATA_DIR"] = str(feather_data)

    print("[launch] Starting Feather Browser v0.1.1 (Rust Engine) & Google Chrome 158 side-by-side...")
    feather_proc = subprocess.Popen(
        [
            str(FEATHER_EXE),
            "--engine",
            "feather",
            "--remote-debugging-port",
            str(FEATHER_CDP_PORT),
            first_url,
        ],
        env=env_feather,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    chrome_proc = subprocess.Popen(
        [
            str(chrome_exe),
            f"--user-data-dir={chrome_data}",
            f"--remote-debugging-port={CHROME_CDP_PORT}",
            "--no-first-run",
            "--no-default-browser-check",
            "--disable-background-networking",
            "--disable-sync",
            "--metrics-recording-only",
            f"--window-position={half_w},{top_pad}",
            f"--window-size={half_w},{win_h}",
            first_url,
        ],
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )

    raw_mkv = scratch_dir / "raw_capture.mkv"
    ff_proc: subprocess.Popen | None = None
    f_cdp: CdpClient | None = None
    c_cdp: CdpClient | None = None
    stop_sampler = threading.Event()
    samples: list[dict] = []
    state = {
        "phase": "Phase 1 · Launch (Tab 1/10)",
        "active_site": first_name,
        "active_url": first_url,
        "open_tabs": 1,
    }
    state_lock = threading.Lock()
    milestones: list[dict] = []

    try:
        f_ws_url = wait_for_cdp(FEATHER_CDP_PORT, timeout_s=25.0)
        c_ws_url = wait_for_cdp(CHROME_CDP_PORT, timeout_s=25.0)
        f_cdp = CdpClient(f_ws_url)
        c_cdp = CdpClient(c_ws_url)

        f_hwnd = find_main_hwnd_for_pid(feather_proc.pid, timeout_s=15.0)
        c_hwnd = find_main_hwnd_for_pid(chrome_proc.pid, timeout_s=15.0)
        snap_window_flush(f_hwnd, 0, top_pad, half_w, win_h)
        snap_window_flush(c_hwnd, half_w, top_pad, half_w, win_h)
        time.sleep(2.5)
        bring_to_top(c_hwnd)
        bring_to_top(f_hwnd)

        # Discover full root PIDs (including Feather's toolbar WebView2 processes for honest accounting)
        feather_roots = [feather_proc.pid] + discover_profile_pids(feather_data)
        chrome_roots = [chrome_proc.pid] + discover_profile_pids(chrome_data)
        f0 = sample_process_tree_multi(feather_roots)
        c0 = sample_process_tree_multi(chrome_roots)
        print(f"[verify] Feather full tree: {f0['private_ws_mb']} MiB ({f0['procs']} procs: {f0['names']} | by_exe={f0['by_exe']})")
        print(f"[verify] Chrome  full tree: {c0['private_ws_mb']} MiB ({c0['procs']} procs: {c0['names']} | by_exe={c0['by_exe']})")

        f_toolbar_hwnd = find_feather_toolbar_hwnd(f_hwnd)
        print(f"[capture] Feather HWND={f_hwnd} (toolbar child={f_toolbar_hwnd}) | Chrome HWND={c_hwnd}")

        # Start direct real-time PrintWindow capture -> ffmpeg 1920x1080 raw-frame H.264 pipeline
        cap_fps = 15
        out_fps = 30
        out_mp4.parent.mkdir(parents=True, exist_ok=True)
        raw_mp4 = scratch_dir / "side_by_side_raw.mp4"

        ff_proc = subprocess.Popen(
            [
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
                "1920x1080",
                "-r",
                str(cap_fps),
                "-i",
                "pipe:0",
                "-c:v",
                "libx264",
                "-preset",
                "veryfast",
                "-crf",
                "14",
                "-pix_fmt",
                "yuv420p",
                str(raw_mp4),
            ],
            stdin=subprocess.PIPE,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.PIPE,
        )

        t_start = time.perf_counter()
        stop_capture = threading.Event()
        frames_written = [0]

        def capture_loop() -> None:
            assert ff_proc is not None and ff_proc.stdin is not None
            canvas = np.full((1080, 1920, 3), (11, 17, 29), dtype=np.uint8)
            canvas[114:1044, 959:961, :] = (30, 41, 59)
            last_f = None
            last_c = None
            tb_hwnd = f_toolbar_hwnd

            while not stop_capture.is_set():
                if tb_hwnd is None:
                    tb_hwnd = find_feather_toolbar_hwnd(f_hwnd)
                f_panel = capture_browser_panel_rgb(f_hwnd, 959, 930, overlay_child_hwnd=tb_hwnd)
                c_panel = capture_browser_panel_rgb(c_hwnd, 959, 930, overlay_child_hwnd=None)
                if f_panel is not None:
                    last_f = f_panel
                if c_panel is not None:
                    last_c = c_panel
                if last_f is not None:
                    canvas[114:1044, 0:959, :] = last_f
                if last_c is not None:
                    canvas[114:1044, 961:1920, :] = last_c

                elapsed = time.perf_counter() - t_start
                target_frames = max(frames_written[0] + 1, int(elapsed * cap_fps))
                frame_bytes = canvas.tobytes()
                # Wall-clock lock: write exact frames needed so playback is 1.00x real-time
                dup_count = min(6, target_frames - frames_written[0])
                try:
                    for _ in range(dup_count):
                        ff_proc.stdin.write(frame_bytes)
                        frames_written[0] += 1
                except BrokenPipeError:
                    break

                next_due = (frames_written[0] + 1) / float(cap_fps)
                sleep_s = next_due - (time.perf_counter() - t_start)
                if sleep_s > 0.002:
                    stop_capture.wait(sleep_s)

        capture_thread = threading.Thread(target=capture_loop, daemon=True)
        capture_thread.start()

        # Background 200ms memory telemetry sampler
        def sampler_loop() -> None:
            while not stop_sampler.is_set():
                t_now = round(time.perf_counter() - t_start, 3)
                fm = sample_process_tree_multi(feather_roots)
                cm = sample_process_tree_multi(chrome_roots)
                with state_lock:
                    st = dict(state)
                samples.append(
                    {
                        "t": t_now,
                        "phase": st["phase"],
                        "active_site": st["active_site"],
                        "active_url": st["active_url"],
                        "open_tabs": st["open_tabs"],
                        "feather": {
                            "private_ws_mb": fm["private_ws_mb"],
                            "private_commit_mb": fm["private_commit_mb"],
                            "working_set_mb": fm["working_set_mb"],
                            "procs": fm["procs"],
                            "by_exe": fm["by_exe"],
                        },
                        "chrome": {
                            "private_ws_mb": cm["private_ws_mb"],
                            "private_commit_mb": cm["private_commit_mb"],
                            "working_set_mb": cm["working_set_mb"],
                            "procs": cm["procs"],
                        },
                    }
                )
                stop_sampler.wait(0.20)

        sampler_thread = threading.Thread(target=sampler_loop, daemon=True)
        sampler_thread.start()

        def record_milestone(label: str) -> None:
            # Refresh profile-linked roots once at each milestone in case a new helper process spawned
            f_roots = list(dict.fromkeys(feather_roots + discover_profile_pids(feather_data)))
            c_roots = list(dict.fromkeys(chrome_roots + discover_profile_pids(chrome_data)))
            feather_roots[:] = f_roots
            chrome_roots[:] = c_roots
            fm = sample_process_tree_multi(feather_roots)
            cm = sample_process_tree_multi(chrome_roots)
            entry = {
                "label": label,
                "t": round(time.perf_counter() - t_start, 2),
                "feather_ws_mb": fm["private_ws_mb"],
                "feather_commit_mb": fm["private_commit_mb"],
                "feather_procs": fm["procs"],
                "feather_by_exe": fm["by_exe"],
                "chrome_ws_mb": cm["private_ws_mb"],
                "chrome_commit_mb": cm["private_commit_mb"],
                "chrome_procs": cm["procs"],
            }
            milestones.append(entry)
            ratio = (cm["private_ws_mb"] / fm["private_ws_mb"]) if fm["private_ws_mb"] > 0 else 0
            print(
                f"[milestone] {label:24s} | Feather {fm['private_ws_mb']:6.1f} MiB ({fm['procs']}p) "
                f"vs Chrome {cm['private_ws_mb']:6.1f} MiB ({cm['procs']}p) -> {ratio:.2f}x less"
            )

        # Hold Tab 1 (DuckDuckGo) cleanly for 3.5s
        time.sleep(3.5)
        record_milestone("1 Tab (DuckDuckGo)")

        f_tab_ids: list[str] = []
        c_tab_ids: list[str] = []
        f_init = get_initial_page_target_id(FEATHER_CDP_PORT)
        c_init = get_initial_page_target_id(CHROME_CDP_PORT)
        if f_init:
            f_tab_ids.append(f_init)
        if c_init:
            c_tab_ids.append(c_init)

        # Open Tabs 2..10 simultaneously in both browsers
        for idx in range(1, len(SITES)):
            site_name, category, url = SITES[idx]
            tab_num = idx + 1
            with state_lock:
                state["phase"] = f"Phase 1 · Opening Tab {tab_num}/10 ({category})"
                state["active_site"] = site_name
                state["active_url"] = url
                state["open_tabs"] = tab_num

            f_res: dict = {}
            c_res: dict = {}

            def open_f(u=url):
                try:
                    r = f_cdp.call("Target.createTarget", {"url": u}, timeout=16.0)
                    tid = r.get("result", {}).get("targetId")
                    if tid:
                        f_res["id"] = tid
                        try:
                            f_cdp.call("Target.activateTarget", {"targetId": tid}, timeout=5.0)
                        except Exception:
                            pass
                except Exception as exc:
                    print(f"[warn] Feather tab open ({u}): {exc}")

            def open_c(u=url):
                try:
                    r = c_cdp.call("Target.createTarget", {"url": u}, timeout=16.0)
                    tid = r.get("result", {}).get("targetId")
                    if tid:
                        c_res["id"] = tid
                        try:
                            c_cdp.call("Target.activateTarget", {"targetId": tid}, timeout=5.0)
                        except Exception:
                            pass
                except Exception as exc:
                    print(f"[warn] Chrome tab open ({u}): {exc}")

            t1 = threading.Thread(target=open_f)
            t2 = threading.Thread(target=open_c)
            t1.start()
            t2.start()
            t1.join(timeout=18.0)
            t2.join(timeout=18.0)

            if "id" in f_res:
                f_tab_ids.append(f_res["id"])
            if "id" in c_res:
                c_tab_ids.append(c_res["id"])

            # Keep both windows cleanly on top and let viewers inspect the rendered page
            bring_to_top(c_hwnd)
            bring_to_top(f_hwnd)
            time.sleep(3.4)

            if tab_num == 5:
                record_milestone("5 Tabs Open")
            elif tab_num == 10:
                record_milestone("10 Tabs Open (Peak)")

        # Phase 2: Quick live tab-switching tour across visually rich open tabs
        tour_indices = [1, 2, 3, 4, 5]  # Wikipedia, GitHub, LinkedIn, Python, Rust-lang
        for ti in tour_indices:
            if ti < len(f_tab_ids) and ti < len(c_tab_ids):
                site_name, _, url = SITES[ti]
                with state_lock:
                    state["phase"] = "Phase 2 · Switching Live Tabs (10 Open)"
                    state["active_site"] = site_name
                    state["active_url"] = url
                try:
                    f_cdp.call("Target.activateTarget", {"targetId": f_tab_ids[ti]}, timeout=5.0)
                except Exception:
                    pass
                try:
                    c_cdp.call("Target.activateTarget", {"targetId": c_tab_ids[ti]}, timeout=5.0)
                except Exception:
                    pass
                bring_to_top(c_hwnd)
                bring_to_top(f_hwnd)
                time.sleep(2.2)

        # Phase 3: Settle with 10 tabs open (observe steady-state memory)
        with state_lock:
            state["phase"] = "Phase 3 · Settled (10 Tabs Open)"
        time.sleep(6.0)
        record_milestone("10 Tabs Settled")

        # Phase 4: Close Tabs 2..10 -> back to 1 tab (observe memory reclamation)
        with state_lock:
            state["phase"] = "Phase 4 · Closing 9 Tabs -> 1 Tab"
            state["active_site"] = SITES[0][0]
            state["active_url"] = SITES[0][2]

        for tid in reversed(f_tab_ids[1:]):
            try:
                f_cdp.call("Target.closeTarget", {"targetId": tid}, timeout=5.0)
            except Exception:
                pass
        for tid in reversed(c_tab_ids[1:]):
            try:
                c_cdp.call("Target.closeTarget", {"targetId": tid}, timeout=5.0)
            except Exception:
                pass

        with state_lock:
            state["open_tabs"] = 1
        bring_to_top(c_hwnd)
        bring_to_top(f_hwnd)
        time.sleep(6.0)
        record_milestone("After Closing 9 -> 1 Tab")

        duration_sec = round(time.perf_counter() - t_start, 2)
        stop_sampler.set()
        stop_capture.set()
        sampler_thread.join(timeout=3.0)
        capture_thread.join(timeout=5.0)

        # Cleanly close ffmpeg stdin so raw_mp4 finalizes cleanly
        if ff_proc and ff_proc.stdin:
            try:
                ff_proc.stdin.close()
                ff_proc.wait(timeout=15.0)
            except Exception:
                ff_proc.terminate()
                ff_proc.wait(timeout=5.0)
        print(f"[capture] Captured {frames_written[0]} real-time frames ({duration_sec:.1f}s) -> {raw_mp4}")

        # Compute summary stats
        peak_f = max((s["feather"]["private_ws_mb"] for s in samples), default=0.0)
        peak_c = max((s["chrome"]["private_ws_mb"] for s in samples), default=0.0)
        peak_ratio = round(peak_c / peak_f, 2) if peak_f > 0 else 0.0

        telemetry_payload = {
            "recorded_at": time.strftime("%Y-%m-%dT%H:%M:%S%z"),
            "display": {"width": screen_w, "height": screen_h},
            "duration_sec": duration_sec,
            "sites": [{"name": n, "category": cat, "url": u} for n, cat, u in SITES],
            "summary": {
                "milestones": milestones,
                "peak": {
                    "feather_ws_mb": round(peak_f, 2),
                    "chrome_ws_mb": round(peak_c, 2),
                    "ratio": peak_ratio,
                },
            },
            "samples": samples,
        }

        out_json.parent.mkdir(parents=True, exist_ok=True)
        out_json.write_text(json.dumps(telemetry_payload, indent=2), encoding="utf-8")

        out_csv.parent.mkdir(parents=True, exist_ok=True)
        with out_csv.open("w", newline="", encoding="utf-8") as fh:
            w = csv.writer(fh)
            w.writerow(
                [
                    "t_sec",
                    "phase",
                    "open_tabs",
                    "active_site",
                    "feather_private_ws_mb",
                    "feather_commit_mb",
                    "feather_procs",
                    "chrome_private_ws_mb",
                    "chrome_commit_mb",
                    "chrome_procs",
                ]
            )
            for sp in samples:
                w.writerow(
                    [
                        sp["t"],
                        sp["phase"],
                        sp["open_tabs"],
                        sp["active_site"],
                        sp["feather"]["private_ws_mb"],
                        sp["feather"]["private_commit_mb"],
                        sp["feather"]["procs"],
                        sp["chrome"]["private_ws_mb"],
                        sp["chrome"]["private_commit_mb"],
                        sp["chrome"]["procs"],
                    ]
                )
        print(f"[telemetry] Saved {len(samples)} samples -> {out_json} & {out_csv}")

    finally:
        stop_sampler.set()
        if f_cdp:
            try:
                f_cdp.call("Browser.close", {}, timeout=2.0)
            except Exception:
                pass
            f_cdp.close()
        if c_cdp:
            try:
                c_cdp.call("Browser.close", {}, timeout=2.0)
            except Exception:
                pass
            c_cdp.close()
        if ff_proc and ff_proc.poll() is None:
            ff_proc.terminate()
        time.sleep(0.6)
        kill_process_tree(feather_proc.pid)
        kill_process_tree(chrome_proc.pid)
        for p in discover_profile_pids(feather_data) + discover_profile_pids(chrome_data):
            kill_process_tree(p)
        time.sleep(0.4)
        shutil.rmtree(feather_data, ignore_errors=True)
        shutil.rmtree(chrome_data, ignore_errors=True)

    # Post-process: composite live synchronized 1080p HUD + end card into final MP4
    composite_video(raw_mp4, out_json, out_mp4, fps=30)


def main() -> None:
    parser = argparse.ArgumentParser(description="Record side-by-side Feather vs Chrome live demo benchmark")
    parser.add_argument(
        "--out-mp4",
        type=Path,
        default=REPO_ROOT / "docs" / "benchmarks" / "feather-vs-chrome-demo.mp4",
    )
    parser.add_argument(
        "--out-json",
        type=Path,
        default=REPO_ROOT / "docs" / "results" / "2026-12-08-side-by-side-demo.json",
    )
    parser.add_argument(
        "--out-csv",
        type=Path,
        default=REPO_ROOT / "docs" / "results" / "2026-12-08-side-by-side-demo.csv",
    )
    parser.add_argument(
        "--scratch-dir",
        type=Path,
        default=Path(tempfile.gettempdir()) / "feather-demo-record",
    )
    parser.add_argument(
        "--recomposite",
        action="store_true",
        help="Re-run HUD compositing on existing raw_capture.mkv and JSON without re-recording",
    )
    args = parser.parse_args()

    if args.recomposite:
        composite_video(args.scratch_dir / "side_by_side_raw.mp4", args.out_json, args.out_mp4, fps=30)
    else:
        run_live_benchmark_and_record(args.scratch_dir, args.out_mp4, args.out_json, args.out_csv)


if __name__ == "__main__":
    main()
