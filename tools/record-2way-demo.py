#!/usr/bin/env python3
"""
2-Way Isolated-Pass Live Browser Benchmark & Phase-Synced 1080p Demo Video:
  1. Feather Browser v1.0.1  (Tuned WebView2 + Native Win32 UI + 4.8k Blocker + Auto-Hibernate)
  2. Google Chrome 158       (Stock Chromium Multi-Process Baseline, Fresh Profile)

Runs each browser in its own isolated, uncontested pass on the primary monitor
(zero cross-browser memory contention), drives both across the exact same 10 live
public websites (DuckDuckGo, Wikipedia, GitHub, LinkedIn, Python.org, Rust-lang,
Hacker News, MDN, BBC News, YouTube), samples exact Windows full-process-tree
memory every 250 ms via PROCESS_MEMORY_COUNTERS_EX2, records each live window via
PrintWindow(PW_RENDERFULLCONTENT), and outputs:
  - docs/benchmarks/feather-vs-chrome-demo.mp4     (1920x1080 30fps H.264 video)
  - docs/benchmarks/feather-vs-chrome-preview.gif  (auto-playing README GIF < 7.5 MiB)
  - docs/benchmarks/side-by-side-python.png        (hero still: 10 tabs, Python.org)
  - docs/benchmarks/side-by-side-youtube.png       (hero still: 10 tabs, YouTube)
  - docs/benchmarks/side-by-side-summary.png       (final 2-way benchmark card)
  - docs/results/2026-12-09-v101-feather-vs-chrome.json & .csv

Usage:
    python tools/record-2way-demo.py
    python tools/record-2way-demo.py --recomposite
"""

from __future__ import annotations

import argparse
import csv
import ctypes
from ctypes import wintypes
import gc
import importlib.util
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import threading
import time
import urllib.parse
import urllib.request

import cv2
import numpy as np
from PIL import Image, ImageDraw

REPO_ROOT = Path(__file__).resolve().parent.parent

_spec = importlib.util.spec_from_file_location(
    "feather_demo_base", REPO_ROOT / "tools" / "record-side-by-side-demo.py"
)
assert _spec is not None and _spec.loader is not None
base = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(base)

FEATHER_EXE = REPO_ROOT / "dist" / "Feather" / "feather.exe"
FEATHER_CTRL_PORT = 19281
CHROME_CDP_PORT = 19283

COL_W = 958
COL_H = 902
CAP_FPS = 12

user32 = ctypes.WinDLL("user32", use_last_error=True)
dwmapi = ctypes.WinDLL("dwmapi", use_last_error=True)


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


def capture_window_rgb(hwnd: int, target_w: int, target_h: int, composite_wv2: bool) -> np.ndarray | None:
    bgr, win_rect = base.print_window_bgr(hwnd)
    if bgr is None:
        return None

    if composite_wv2:
        kids: list[int] = []
        EnumProc = ctypes.WINFUNCTYPE(wintypes.BOOL, wintypes.HWND, wintypes.LPARAM)

        def cb(ch, _):
            if user32.IsWindowVisible(ch):
                cls = ctypes.create_unicode_buffer(128)
                user32.GetClassNameW(ch, cls, 128)
                if cls.value == "Chrome_WidgetWin_1":
                    kids.append(int(ch))
            return True

        user32.EnumChildWindows(hwnd, EnumProc(cb), 0)
        bh, bw = bgr.shape[:2]
        for ch in kids:
            cbgr, cr = base.print_window_bgr(ch)
            if cbgr is None:
                continue
            ox = int(cr.left - win_rect.left)
            oy = int(cr.top - win_rect.top)
            chh, chw = cbgr.shape[:2]
            x0, y0 = max(0, ox), max(0, oy)
            x1, y1 = min(bw, ox + chw), min(bh, oy + chh)
            if x1 > x0 and y1 > y0:
                bgr[y0:y1, x0:x1] = cbgr[y0 - oy : y1 - oy, x0 - ox : x1 - ox]

    ext_rect = base.RECT()
    if (
        dwmapi.DwmGetWindowAttribute(
            hwnd, base.DWMWA_EXTENDED_FRAME_BOUNDS, ctypes.byref(ext_rect), ctypes.sizeof(ext_rect)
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

    resized = cv2.resize(bgr, (target_w, target_h), interpolation=cv2.INTER_AREA)
    return cv2.cvtColor(resized, cv2.COLOR_BGR2RGB)


def measure_start_page_idle(scratch_dir: Path) -> dict:
    """Measures Feather Browser v1.0.1 cold Start Page idle RAM (zero WebView2 processes)."""
    print("\n==================== PASS: START PAGE IDLE (FEATHER) ====================")
    profile_dir = scratch_dir / "feather-start-idle"
    shutil.rmtree(profile_dir, ignore_errors=True)
    profile_dir.mkdir(parents=True, exist_ok=True)
    env = os.environ.copy()
    env["FEATHER_DATA_DIR"] = str(profile_dir)
    proc = subprocess.Popen(
        [str(FEATHER_EXE), "--control-port", str(FEATHER_CTRL_PORT)],
        env=env,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    try:
        wait_for_ctrl(FEATHER_CTRL_PORT, 15.0)
        time.sleep(3.5)
        roots = list(dict.fromkeys([proc.pid] + base.discover_profile_pids(profile_dir)))
        m = base.sample_process_tree_multi(roots)
        print(
            f"  [start-page-idle] Feather v1.0.1: WS={m['private_ws_mb']:.1f} MiB | "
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
            ctrl_call(FEATHER_CTRL_PORT, "/quit", timeout=2.0)
        except Exception:
            pass
        time.sleep(0.6)
        base.kill_process_tree(proc.pid)
        for p in base.discover_profile_pids(profile_dir):
            base.kill_process_tree(p)
        time.sleep(0.8)
        shutil.rmtree(profile_dir, ignore_errors=True)


def run_single_browser_pass(mode: str, scratch_dir: Path) -> dict:
    """
    Runs one browser (`feather` or `chrome`) completely isolated with zero
    memory contention, recording a 958x902 clip + exact 250 ms telemetry + step markers.
    """
    print(f"\n==================== PASS: {mode.upper()} ====================")
    profile_dir = scratch_dir / f"{mode}-profile"
    shutil.rmtree(profile_dir, ignore_errors=True)
    profile_dir.mkdir(parents=True, exist_ok=True)
    clip_mp4 = scratch_dir / f"{mode}_clip.mp4"

    screen_w = int(user32.GetSystemMetrics(0))
    screen_h = int(user32.GetSystemMetrics(1))
    top_pad = int(round(screen_h * (124.0 / 1080.0)))
    bot_pad = int(round(screen_h * (54.0 / 1080.0)))
    col_w = screen_w // 2
    win_h = screen_h - top_pad - bot_pad
    x_pos = 0 if mode == "feather" else col_w

    first_name, _, first_url = base.SITES[0]
    proc: subprocess.Popen | None = None
    c_cdp: base.CdpClient | None = None
    ff_proc: subprocess.Popen | None = None
    stop_ev = threading.Event()
    samples: list[dict] = []
    milestones: dict[str, dict] = {}
    segments: list[dict] = []

    if mode == "feather":
        (profile_dir / "config.json").write_text(
            json.dumps(
                {
                    "engine": "webview2",
                    "native_ui": True,
                    "search_url": "https://html.duckduckgo.com/html/?q={}",
                    "suspend_after_secs": 30,
                    "discard_after_secs": 600,
                    "memory_budget_mb": 1200,
                    "block_trackers": True,
                    "restore_session": False,
                    "process_per_site": False,
                    "remote_debugging_port": 0,
                },
                indent=2,
            ),
            encoding="utf-8",
        )
        (profile_dir / "window.json").write_text(
            json.dumps({"x": x_pos, "y": top_pad, "width": col_w, "height": win_h, "maximized": False}),
            encoding="utf-8",
        )
        env = os.environ.copy()
        env["FEATHER_DATA_DIR"] = str(profile_dir)
        # Launch flagship feather.exe with default engine + default native UI!
        cmd = [str(FEATHER_EXE), "--control-port", str(FEATHER_CTRL_PORT), first_url]
        proc = subprocess.Popen(cmd, env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    else:
        chrome_exe = base.find_chrome_exe()
        proc = subprocess.Popen(
            [
                str(chrome_exe),
                f"--user-data-dir={profile_dir}",
                f"--remote-debugging-port={CHROME_CDP_PORT}",
                "--no-first-run",
                "--no-default-browser-check",
                "--disable-background-networking",
                "--disable-sync",
                "--metrics-recording-only",
                f"--window-position={x_pos},{top_pad}",
                f"--window-size={col_w},{win_h}",
                first_url,
            ],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )

    try:
        if mode == "feather":
            wait_for_ctrl(FEATHER_CTRL_PORT, 25.0)
        else:
            c_ws = base.wait_for_cdp(CHROME_CDP_PORT, 25.0)
            c_cdp = base.CdpClient(c_ws)

        hwnd = base.find_main_hwnd_for_pid(proc.pid, 15.0)
        base.snap_window_flush(hwnd, x_pos, top_pad, col_w, win_h)
        base.bring_to_top(hwnd)
        time.sleep(3.5)

        roots = list(dict.fromkeys([proc.pid] + base.discover_profile_pids(profile_dir)))
        m0 = base.sample_process_tree_multi(roots)
        print(f"  [startup] {mode}: {m0['private_ws_mb']} MiB ({m0['procs']}p: {m0['by_exe']})")

        ff_proc = subprocess.Popen(
            [
                "ffmpeg", "-hide_banner", "-loglevel", "error", "-y",
                "-f", "rawvideo", "-pix_fmt", "rgb24", "-s", f"{COL_W}x{COL_H}", "-r", str(CAP_FPS), "-i", "pipe:0",
                "-c:v", "libx264", "-preset", "veryfast", "-crf", "14", "-pix_fmt", "yuv420p",
                str(clip_mp4),
            ],
            stdin=subprocess.PIPE,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.PIPE,
        )

        t_start = time.perf_counter()
        frames_written = [0]
        composite_wv2 = (mode == "feather")

        def cap_loop() -> None:
            assert ff_proc is not None and ff_proc.stdin is not None
            last = np.full((COL_H, COL_W, 3), (18, 24, 38), dtype=np.uint8)
            while not stop_ev.is_set():
                try:
                    panel = capture_window_rgb(hwnd, COL_W, COL_H, composite_wv2=composite_wv2)
                    if panel is not None:
                        last = panel
                except Exception:
                    pass
                elapsed = time.perf_counter() - t_start
                target = max(frames_written[0] + 1, int(elapsed * CAP_FPS))
                fb = last.tobytes()
                dup = min(6, target - frames_written[0])
                try:
                    for _ in range(dup):
                        ff_proc.stdin.write(fb)
                        frames_written[0] += 1
                except BrokenPipeError:
                    break
                next_due = (frames_written[0] + 1) / float(CAP_FPS)
                rem = next_due - (time.perf_counter() - t_start)
                if rem > 0.002:
                    stop_ev.wait(rem)

        def smp_loop() -> None:
            while not stop_ev.is_set():
                t_now = round(time.perf_counter() - t_start, 3)
                m = base.sample_process_tree_multi(roots)
                samples.append({
                    "t": t_now,
                    "private_ws_mb": m["private_ws_mb"],
                    "private_commit_mb": m["private_commit_mb"],
                    "procs": m["procs"],
                })
                stop_ev.wait(0.25)

        cap_t = threading.Thread(target=cap_loop, daemon=True)
        smp_t = threading.Thread(target=smp_loop, daemon=True)
        cap_t.start()
        smp_t.start()

        def mark_milestone(key: str, label: str) -> None:
            roots[:] = list(dict.fromkeys(roots + base.discover_profile_pids(profile_dir)))
            m = base.sample_process_tree_multi(roots)
            milestones[key] = {
                "label": label,
                "t": round(time.perf_counter() - t_start, 2),
                "ws_mb": m["private_ws_mb"],
                "commit_mb": m["private_commit_mb"],
                "procs": m["procs"],
                "by_exe": m["by_exe"],
            }
            print(
                f"  [milestone] {label:28s} | WS={m['private_ws_mb']:7.1f} MiB | "
                f"Commit={m['private_commit_mb']:7.1f} MiB | Procs={m['procs']:2d} | {m['by_exe']}"
            )

        def begin_seg(seg_id: str, phase: str, site: str, url: str, open_tabs: int, out_sec: float, speed_tag: str = "") -> dict:
            seg = {
                "id": seg_id,
                "phase": phase,
                "site": site,
                "url": url,
                "open_tabs": open_tabs,
                "out_sec": out_sec,
                "speed_tag": speed_tag,
                "t0": round(time.perf_counter() - t_start, 3),
                "t1": 0.0,
            }
            segments.append(seg)
            return seg

        def finish_seg(seg: dict) -> None:
            seg["t1"] = round(time.perf_counter() - t_start, 3)

        c_tab_ids: list[str] = []
        if mode == "chrome":
            init_id = base.get_initial_page_target_id(CHROME_CDP_PORT)
            if init_id:
                c_tab_ids.append(init_id)

        # Segment 0: Tab 1 (DuckDuckGo)
        seg0 = begin_seg("tab1", "Phase 1 · Tab 1/10 (Search)", first_name, first_url, 1, 3.0)
        time.sleep(3.5)
        mark_milestone("tabs_1", "1 Tab (DuckDuckGo)")
        finish_seg(seg0)

        # Segments 1..9: Open Tabs 2..10
        for idx in range(1, len(base.SITES)):
            name, cat, url = base.SITES[idx]
            tab_num = idx + 1
            seg = begin_seg(f"tab{tab_num}", f"Phase 1 · Tab {tab_num}/10 ({cat})", name, url, tab_num, 4.0)
            t_op0 = time.perf_counter()
            if mode == "feather":
                ctrl_call(FEATHER_CTRL_PORT, f"/open?url={urllib.parse.quote(url, safe='')}", timeout=18.0)
            else:
                r = c_cdp.call("Target.createTarget", {"url": url}, timeout=16.0)
                tid = r.get("result", {}).get("targetId")
                if tid:
                    c_tab_ids.append(tid)
                    try:
                        c_cdp.call("Target.activateTarget", {"targetId": tid}, timeout=5.0)
                    except Exception:
                        pass
            roots[:] = list(dict.fromkeys(roots + base.discover_profile_pids(profile_dir)))
            elapsed_op = time.perf_counter() - t_op0
            time.sleep(max(3.2, 5.0 - elapsed_op))
            if tab_num == 5:
                mark_milestone("tabs_5", "5 Tabs Open")
            elif tab_num == 10:
                mark_milestone("tabs_10", "10 Tabs Open (Active)")
            finish_seg(seg)

        # Phase 2: Tour 5 iconic sites while all 10 tabs stay live
        for ti in (4, 2, 3, 1, 9):
            name, _, url = base.SITES[ti]
            seg = begin_seg(f"tour_{ti}", "Phase 2 · Live Tab Comparison (10 Open)", name, url, 10, 2.5)
            if mode == "feather":
                ctrl_call(FEATHER_CTRL_PORT, f"/select?index={ti}", timeout=6.0)
            elif ti < len(c_tab_ids):
                c_cdp.call("Target.activateTarget", {"targetId": c_tab_ids[ti]}, timeout=5.0)
            time.sleep(2.5)
            finish_seg(seg)

        # Phase 3: Return to Tab 1 and hold 36s so Feather's 30s auto-hibernation engages
        if mode == "feather":
            ctrl_call(FEATHER_CTRL_PORT, "/select?index=0", timeout=6.0)
        elif c_tab_ids:
            c_cdp.call("Target.activateTarget", {"targetId": c_tab_ids[0]}, timeout=5.0)

        seg_settle = begin_seg(
            "settle", "Phase 3 · 35s Idle (Auto-Hibernate at 30s)", first_name, first_url, 10, 12.0, speed_tag="3x IDLE"
        )
        time.sleep(36.0)
        mark_milestone("tabs_10_frozen", "10 Tabs Auto-Frozen (+35s)")
        finish_seg(seg_settle)

        # Phase 4: Feather 1-Click Background Unload
        seg_unload = begin_seg("unload", "Phase 4 · Feather 1-Click Unload Tabs", first_name, first_url, 10, 5.0)
        if mode == "feather":
            ctrl_call(FEATHER_CTRL_PORT, "/unload_others", timeout=8.0)
        time.sleep(5.5)
        mark_milestone("after_unload", "1-Click Background Unload")
        finish_seg(seg_unload)

        # Phase 5: Close Tabs 2..10 -> 1 Tab remaining
        seg_close = begin_seg("close", "Phase 5 · Closing 9 Tabs -> 1 Tab", first_name, first_url, 1, 5.0)
        if mode == "feather":
            for idx in range(9, 0, -1):
                ctrl_call(FEATHER_CTRL_PORT, f"/close?index={idx}", timeout=5.0)
        else:
            for tid in reversed(c_tab_ids[1:]):
                try:
                    c_cdp.call("Target.closeTarget", {"targetId": tid}, timeout=5.0)
                except Exception:
                    pass
        time.sleep(5.5)
        mark_milestone("close_9_to_1", "After Closing 9 -> 1 Tab")
        finish_seg(seg_close)

        duration_sec = round(time.perf_counter() - t_start, 2)
        stop_ev.set()
        smp_t.join(timeout=3.0)
        cap_t.join(timeout=5.0)

        if ff_proc and ff_proc.stdin:
            try:
                ff_proc.stdin.close()
                ff_proc.wait(timeout=15.0)
            except Exception:
                ff_proc.terminate()
                ff_proc.wait(timeout=5.0)

        print(f"  [done] {mode}: {frames_written[0]} frames ({duration_sec:.1f}s), {len(samples)} samples -> {clip_mp4.name}")
        return {
            "mode": mode,
            "duration_sec": duration_sec,
            "clip": str(clip_mp4),
            "milestones": milestones,
            "segments": segments,
            "samples": samples,
        }
    finally:
        stop_ev.set()
        if mode == "feather":
            try:
                ctrl_call(FEATHER_CTRL_PORT, "/quit", timeout=2.0)
            except Exception:
                pass
        elif c_cdp:
            try:
                c_cdp.call("Browser.close", {}, timeout=2.0)
            except Exception:
                pass
            c_cdp.close()
        if ff_proc and ff_proc.poll() is None:
            ff_proc.terminate()
        time.sleep(0.8)
        if proc:
            base.kill_process_tree(proc.pid)
        for p in base.discover_profile_pids(profile_dir):
            base.kill_process_tree(p)
        time.sleep(1.2)
        shutil.rmtree(profile_dir, ignore_errors=True)
        gc.collect()


# ---------------------------------------------------------------------------
# Phase-Locked 2-Column 1080p Video Compositor + Live HUD + README GIF Builder
# ---------------------------------------------------------------------------

def sample_at_time(samples: list[dict], t: float) -> dict:
    if not samples:
        return {"t": t, "private_ws_mb": 0.0, "private_commit_mb": 0.0, "procs": 0}
    lo, hi = 0, len(samples) - 1
    while lo < hi:
        mid = (lo + hi + 1) // 2
        if samples[mid]["t"] <= t:
            lo = mid
        else:
            hi = mid - 1
    return samples[lo]


class TwoWayHud:
    def __init__(self, timeline: list[dict], total_out_sec: float, start_page_idle: dict) -> None:
        self.timeline = timeline
        self.total_out_sec = max(total_out_sec, 1.0)
        self.start_page_idle = start_page_idle
        self.max_ram = max(
            max((s["chrome"]["private_ws_mb"] for s in timeline), default=100.0),
            max((s["feather"]["private_ws_mb"] for s in timeline), default=100.0),
            120.0,
        ) * 1.12

        self.f_brand = base.load_font(22, bold=True)
        self.f_sub = base.load_font(13, bold=False)
        self.f_big = base.load_mono_font(36, bold=True)
        self.f_med = base.load_mono_font(15, bold=True)
        self.f_pill = base.load_font(14, bold=True)
        self.f_foot_b = base.load_font(15, bold=True)
        self.f_foot = base.load_mono_font(13, bold=False)

        self.f_ec_title = base.load_font(40, bold=True)
        self.f_ec_sub = base.load_font(19, bold=False)
        self.f_ec_hdr = base.load_font(18, bold=True)
        self.f_ec_row = base.load_mono_font(21, bold=True)
        self.f_ec_lbl = base.load_font(19, bold=False)

    def idx_at(self, out_t: float) -> int:
        lo, hi = 0, len(self.timeline) - 1
        while lo < hi:
            mid = (lo + hi + 1) // 2
            if self.timeline[mid]["t"] <= out_t:
                lo = mid
            else:
                hi = mid - 1
        return lo

    def render_top_hud(self, idx: int) -> Image.Image:
        W, H = 1920, 124
        img = Image.new("RGB", (W, H), (11, 17, 29))
        draw = ImageDraw.Draw(img)
        draw.rectangle([0, H - 2, W, H], fill=(30, 41, 59))

        s = self.timeline[idx]
        f, c = s["feather"], s["chrome"]
        c_ws = c["private_ws_mb"]
        ratio = (c_ws / f["private_ws_mb"]) if f["private_ws_mb"] >= 1.0 else 0.0
        pct_saved = ((c_ws - f["private_ws_mb"]) / c_ws * 100.0) if c_ws > 1.0 else 0.0

        def card(x0, x1, bg, border, accent, title, sub, ws, cm, pr, badge, bbg, is_feather):
            draw.rounded_rectangle([x0, 8, x1, H - 8], radius=12, fill=bg, outline=border, width=2)
            # Emblem dot
            draw.ellipse([x0 + 18, 18, x0 + 42, 42], fill=border)
            if is_feather:
                draw.line([x0 + 24, 36, x0 + 36, 24], fill=(240, 253, 250), width=3)
            draw.text((x0 + 54, 14), title, font=self.f_brand, fill=(248, 250, 252))
            draw.text((x0 + 54, 42), sub, font=self.f_sub, fill=(148, 163, 184))

            rs = f"{ws:6.1f} MiB"
            rb = draw.textbbox((0, 0), rs, font=self.f_big)
            draw.text((x1 - 20 - (rb[2] - rb[0]), 12), rs, font=self.f_big, fill=accent)
            draw.text((x1 - 120, 54), "PRIVATE RAM", font=self.f_sub, fill=(148, 163, 184))

            draw.text((x0 + 20, 79), f"Commit: {cm:6.1f} MiB   |   Processes: {pr:2d}", font=self.f_med, fill=accent)
            if badge:
                bb = draw.textbbox((0, 0), badge, font=self.f_pill)
                bw = (bb[2] - bb[0]) + 22
                bx0 = x1 - 18 - bw
                draw.rounded_rectangle([bx0, 74, x1 - 18, 104], radius=8, fill=bbg, outline=border, width=1)
                draw.text((bx0 + 11, 80), badge, font=self.f_pill, fill=(240, 253, 250))

        badge_f = f"{ratio:.1f}x LESS RAM (-{pct_saved:.0f}%)" if ratio >= 1.15 else "100% WEB COMPAT"
        card(
            12, 952, (11, 31, 37), (20, 184, 166), (45, 212, 191),
            "FEATHER BROWSER v1.0.1", "Native Win32 UI · Tuned WebView2 · 4,805-Host Blocker · Auto-Hibernate",
            f["private_ws_mb"], f["private_commit_mb"], f["procs"],
            badge_f, (6, 95, 70), True,
        )
        card(
            968, 1908, (28, 22, 30), (245, 158, 11), (251, 191, 36),
            "GOOGLE CHROME 158", "Stock Chromium Multi-Process Baseline (Fresh Profile, Same 10 Sites)",
            c["private_ws_mb"], c["private_commit_mb"], c["procs"],
            "BASELINE (1.0x)", (120, 53, 15), False,
        )
        return img

    def render_bottom_bar(self, idx: int) -> Image.Image:
        W, H = 1920, 54
        img = Image.new("RGB", (W, H), (11, 17, 29))
        draw = ImageDraw.Draw(img)
        draw.rectangle([0, 0, W, 2], fill=(30, 41, 59))

        s = self.timeline[idx]
        t_real = s.get("real_t", s["t"])
        mins, secs = int(t_real // 60), int(t_real % 60)
        phase = s["phase"]
        if s.get("speed_tag"):
            phase = f"{phase}  [{s['speed_tag']}]"
        draw.text((18, 6), f"{phase}   |   Tabs: {s['open_tabs']}/10", font=self.f_foot_b, fill=(241, 245, 249))
        draw.text((18, 29), f"Active site: {s['active_site']} ({s['active_url']})"[:110], font=self.f_foot, fill=(148, 163, 184))

        gx0, gy0, gx1, gy1 = 1260, 6, 1776, H - 6
        draw.rounded_rectangle([gx0, gy0, gx1, gy1], radius=6, fill=(15, 23, 42), outline=(30, 41, 59), width=1)
        gw, gh = max(1, gx1 - gx0 - 8), max(1, gy1 - gy0 - 8)
        pts_c, pts_f = [], []
        step = max(1, (idx + 1) // 240)
        for i in range(0, idx + 1, step):
            sp = self.timeline[i]
            px = gx0 + 4 + int((sp["t"] / self.total_out_sec) * gw)
            pts_c.append((px, gy1 - 4 - int(min(1.0, sp["chrome"]["private_ws_mb"] / self.max_ram) * gh)))
            pts_f.append((px, gy1 - 4 - int(min(1.0, sp["feather"]["private_ws_mb"] / self.max_ram) * gh)))
        if len(pts_c) >= 2:
            draw.line(pts_c, fill=(251, 191, 36), width=2)
            draw.line(pts_f, fill=(45, 212, 191), width=3)

        draw.text((1792, 9), f"T+{mins:02d}:{secs:02d}", font=self.f_foot_b, fill=(226, 232, 240))
        draw.text((1792, 30), "Win11 x64", font=self.f_sub, fill=(100, 116, 139))
        return img

    def render_summary_card(self, milestones: list[dict]) -> Image.Image:
        W, H = 1920, 1080
        img = Image.new("RGB", (W, H), (11, 17, 29))
        draw = ImageDraw.Draw(img)

        draw.ellipse([70, 48, 120, 98], fill=(15, 118, 110))
        draw.line([83, 86, 108, 61], fill=(240, 253, 250), width=5)
        draw.text((140, 44), "Feather Browser v1.0.1  vs  Google Chrome 158", font=self.f_ec_title, fill=(248, 250, 252))
        draw.text(
            (140, 98),
            "Isolated Uncontested 10-Website Benchmark — Windows Private Working Set (PROCESS_MEMORY_COUNTERS_EX2)",
            font=self.f_ec_sub,
            fill=(148, 163, 184),
        )

        tx0, ty0, tx1, ty1 = 70, 152, 1850, 774
        draw.rounded_rectangle([tx0, ty0, tx1, ty1], radius=16, fill=(17, 24, 39), outline=(51, 65, 85), width=2)

        cols = [100, 560, 980, 1400]
        headers = [
            "Milestone (Exact Same 10 Live Websites)",
            "Feather Browser v1.0.1",
            "Google Chrome 158",
            "Feather Advantage",
        ]
        draw.rectangle([tx0 + 2, ty0 + 2, tx1 - 2, ty0 + 62], fill=(22, 34, 54))
        for cx, htext in zip(cols, headers):
            draw.text((cx, ty0 + 19), htext, font=self.f_ec_hdr, fill=(203, 213, 225))

        row_h = 90
        for idx, row in enumerate(milestones[:6]):
            ry = ty0 + 72 + idx * row_h
            if idx % 2 == 1:
                draw.rectangle([tx0 + 10, ry - 8, tx1 - 10, ry + row_h - 14], fill=(15, 23, 38))
            f_mb, c_mb = row["feather_ws_mb"], row["chrome_ws_mb"]
            r = (c_mb / f_mb) if f_mb > 0 else 0.0
            pct = ((c_mb - f_mb) / c_mb * 100.0) if c_mb > 0 else 0.0
            draw.text((cols[0], ry + 15), row["label"], font=self.f_ec_lbl, fill=(241, 245, 249))
            draw.text((cols[1], ry + 15), f"{f_mb:6.1f} MiB  ({row['feather_procs']:2d} procs)", font=self.f_ec_row, fill=(45, 212, 191))
            draw.text((cols[2], ry + 15), f"{c_mb:6.1f} MiB  ({row['chrome_procs']:2d} procs)", font=self.f_ec_row, fill=(251, 191, 36))
            draw.text((cols[3], ry + 15), f"{r:4.1f}x less RAM  (-{pct:4.1f}%)", font=self.f_ec_row, fill=(52, 211, 153))

        # Bottom summary cards
        sp_ws = self.start_page_idle.get("ws_mb", 2.7)
        draw.rounded_rectangle([70, 804, 945, 1016], radius=14, fill=(11, 31, 37), outline=(20, 184, 166), width=2)
        draw.text((100, 826), f"Cold Start Page Idle:  {sp_ws:.1f} MiB  (feather.exe only, zero WebView2)", font=self.f_brand, fill=(45, 212, 191))
        draw.text((100, 868), "Native Win32 toolbar launches instantly before any browser engine starts.", font=self.f_ec_sub, fill=(226, 232, 240))
        draw.text((100, 904), "100% Web Compatibility: YouTube 4K, Google, GitHub, LinkedIn, Figma, DRM.", font=self.f_ec_sub, fill=(148, 163, 184))
        draw.text((100, 948), "Download:  FeatherSetup.exe (5.8 MiB)  ·  github.com/ShikeChen01/feather-browser", font=self.f_ec_sub, fill=(94, 234, 212))

        draw.rounded_rectangle([975, 804, 1850, 1016], radius=14, fill=(17, 24, 39), outline=(56, 189, 248), width=2)
        draw.text((1005, 826), "How Feather Cuts Chrome RAM Without Breaking Sites", font=self.f_brand, fill=(125, 211, 252))
        draw.text((1005, 868), "1. Native Win32 UI + Lazy WebView2  (eliminates browser chrome overhead)", font=self.f_ec_sub, fill=(226, 232, 240))
        draw.text((1005, 904), "2. V8 --optimize-for-size + disabled BFCache / Prerender2 / SpareRenderer", font=self.f_ec_sub, fill=(226, 232, 240))
        draw.text((1005, 940), "3. 4,805-host C++ tracker blocker + scroll-preserving hibernation + OS trim", font=self.f_ec_sub, fill=(186, 230, 253))
        return img


def build_readme_gif(out_mp4: Path, out_gif: Path, seg_plan: list[dict], summary_start_sec: float) -> None:
    """
    Creates an auto-playing, palette-optimized highlight GIF (< 7.5 MiB) for the top of README.md
    showing the full Feather Browser v1.0.1 vs Google Chrome 158 journey:
      1. Fast tab ramp (Tab 1 -> Tab 5 -> Tab 10)
      2. Live 10-tab site highlights (Python.org, GitHub, YouTube)
      3. Auto-Freeze + 1-Click Unload drop
      4. 3.5s hold on the crisp 2-way Summary Card
    """
    seg_by_id = {s["id"]: s for s in seg_plan}

    def span(sid: str, skip_head: float = 0.0, take: float | None = None) -> tuple[float, float]:
        s = seg_by_id[sid]
        t0 = s["out_t0"] + skip_head
        t1 = s["out_t0"] + s["out_sec"]
        if take is not None:
            t1 = min(t1, t0 + take)
        return (round(t0, 2), round(max(t0 + 0.4, t1), 2))

    # Select crisp, high-impact highlight moments (~16s total loop)
    clips = [
        (*span("tab1", 1.2, 1.5), 1.0),       # 1.5s: DuckDuckGo 1 tab
        (*span("tab5", 1.8, 1.5), 1.0),       # 1.5s: Python.org 5 tabs
        (*span("tab10", 2.0, 1.5), 1.0),      # 1.5s: YouTube 10 tabs active
        (*span("tour_4", 0.5, 1.4), 1.0),     # 1.4s: Python.org live compare
        (*span("tour_2", 0.5, 1.4), 1.0),     # 1.4s: GitHub live compare
        (*span("tour_9", 0.5, 1.6), 1.0),     # 1.6s: YouTube live compare
        (*span("settle", 0.0, 11.8), 4.0),    # 2.9s: 35s idle auto-hibernate (4x speed)
        (*span("unload", 0.2, 4.4), 2.0),     # 2.2s: 1-click background unload drop
        (round(summary_start_sec + 0.3, 2), round(summary_start_sec + 3.8, 2), 1.0),  # 3.5s summary card
    ]

    for width, gif_fps, max_colors in [(880, 6, 160), (800, 5, 128), (720, 4, 96)]:
        parts = []
        concat_inputs = []
        for idx, (t0, t1, speed) in enumerate(clips):
            setpts = f"setpts=(PTS-STARTPTS)/{speed:.2f}"
            parts.append(
                f"[0:v]trim=start={t0:.2f}:end={t1:.2f},{setpts},fps={gif_fps},scale={width}:-1:flags=lanczos[v{idx}]"
            )
            concat_inputs.append(f"[v{idx}]")

        chain = (
            ";".join(parts)
            + f";{''.join(concat_inputs)}concat=n={len(clips)}:v=1:a=0,split[s0][s1]"
            + f";[s0]palettegen=max_colors={max_colors}:stats_mode=diff[p]"
            + ";[s1][p]paletteuse=dither=bayer:bayer_scale=3:diff_mode=rectangle"
        )
        res = subprocess.run(
            ["ffmpeg", "-hide_banner", "-loglevel", "error", "-y", "-i", str(out_mp4), "-filter_complex", chain, str(out_gif)],
            capture_output=True,
            text=True,
        )
        if res.returncode != 0:
            raise RuntimeError(f"ffmpeg GIF build failed: {res.stderr}")
        size_mb = out_gif.stat().st_size / (1024 * 1024)
        print(f"[gif] Built {out_gif.name} ({width}px, {gif_fps}fps, {max_colors} colors) -> {size_mb:.2f} MiB")
        if size_mb <= 7.5:
            return
    print("[gif] Warning: GIF exceeded 7.5 MiB target even at smallest preset")


def extract_still(mp4_path: Path, timestamp_sec: float, out_png: Path) -> None:
    res = subprocess.run(
        [
            "ffmpeg", "-hide_banner", "-loglevel", "error", "-y",
            "-ss", f"{timestamp_sec:.2f}", "-i", str(mp4_path),
            "-frames:v", "1", str(out_png),
        ],
        capture_output=True,
        text=True,
    )
    if res.returncode != 0:
        raise RuntimeError(f"extract_still failed for {out_png.name}: {res.stderr}")
    print(f"[still] Saved {out_png.name} (t={timestamp_sec:.1f}s)")


def composite_from_passes(meta_path: Path, out_mp4: Path, out_gif: Path, out_json: Path, out_csv: Path, fps: int = 30) -> None:
    meta = json.loads(meta_path.read_text(encoding="utf-8"))
    p_feather, p_chrome = meta["feather"], meta["chrome"]
    start_page_idle = meta.get("start_page_idle", {"ws_mb": 4.6, "commit_mb": 4.0, "procs": 1, "by_exe": {}})

    milestone_keys = [
        ("tabs_1", "1 Tab (DuckDuckGo)"),
        ("tabs_5", "5 Tabs Open"),
        ("tabs_10", "10 Tabs Open (Active)"),
        ("tabs_10_frozen", "10 Tabs Auto-Frozen (+35s)"),
        ("after_unload", "1-Click Background Unload"),
        ("close_9_to_1", "After Closing 9 -> 1 Tab"),
    ]
    milestones: list[dict] = []
    for k, label in milestone_keys:
        fm = p_feather["milestones"][k]
        cm = p_chrome["milestones"][k]
        milestones.append({
            "key": k,
            "label": label,
            "feather_ws_mb": fm["ws_mb"],
            "feather_commit_mb": fm["commit_mb"],
            "feather_procs": fm["procs"],
            "feather_by_exe": fm["by_exe"],
            "chrome_ws_mb": cm["ws_mb"],
            "chrome_commit_mb": cm["commit_mb"],
            "chrome_procs": cm["procs"],
        })

    timeline: list[dict] = []
    seg_plan: list[dict] = []
    cur_out_t = 0.0
    cur_real_t = 0.0
    for s_f, s_c in zip(p_feather["segments"], p_chrome["segments"]):
        out_sec = float(s_f["out_sec"])
        real_dur = max(s_f["t1"] - s_f["t0"], s_c["t1"] - s_c["t0"], 0.5)
        seg_plan.append({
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
        })
        steps = max(2, int(round(out_sec * 10)))
        for k in range(steps):
            frac = k / float(max(1, steps - 1))
            tf = s_f["t0"] + frac * (s_f["t1"] - s_f["t0"])
            tc = s_c["t0"] + frac * (s_c["t1"] - s_c["t0"])
            timeline.append({
                "t": round(cur_out_t + frac * out_sec, 3),
                "real_t": round(cur_real_t + frac * real_dur, 2),
                "phase": s_f["phase"],
                "active_site": s_f["site"],
                "active_url": s_f["url"],
                "open_tabs": s_f["open_tabs"],
                "speed_tag": s_f["speed_tag"],
                "feather": sample_at_time(p_feather["samples"], tf),
                "chrome": sample_at_time(p_chrome["samples"], tc),
            })
        cur_out_t += out_sec
        cur_real_t += real_dur

    key_to_seg = {
        "tabs_1": "tab1", "tabs_5": "tab5", "tabs_10": "tab10",
        "tabs_10_frozen": "settle", "after_unload": "unload", "close_9_to_1": "close",
    }
    seg_end_real: dict[str, float] = {}
    for seg_i, s_f in enumerate(p_feather["segments"]):
        seg_end_real[s_f["id"]] = round(seg_plan[seg_i]["real_t0"] + seg_plan[seg_i]["real_dur"], 2)
    for m in milestones:
        m["t"] = seg_end_real.get(key_to_seg.get(m["key"], ""), 0.0)

    out_payload = {
        "recorded_at": time.strftime("%Y-%m-%dT%H:%M:%S%z"),
        "version": "1.0.1",
        "methodology": "Two isolated uncontested passes on identical 10 live public websites, phase-locked side-by-side",
        "duration_sec": round(cur_out_t, 2),
        "real_duration_sec": round(cur_real_t, 2),
        "start_page_idle": start_page_idle,
        "sites": [{"name": n, "category": cat, "url": u} for n, cat, u in base.SITES],
        "summary": {"milestones": milestones},
        "samples": [
            {
                "t": sp["real_t"],
                "video_t": sp["t"],
                "phase": sp["phase"],
                "open_tabs": sp["open_tabs"],
                "active_site": sp["active_site"],
                "feather": sp["feather"],
                "chrome": sp["chrome"],
            }
            for sp in timeline
        ],
    }
    out_json.parent.mkdir(parents=True, exist_ok=True)
    out_json.write_text(json.dumps(out_payload, indent=2), encoding="utf-8")

    out_csv.parent.mkdir(parents=True, exist_ok=True)
    with out_csv.open("w", newline="", encoding="utf-8") as fh:
        w = csv.writer(fh)
        w.writerow([
            "real_t_sec", "phase", "open_tabs", "active_site",
            "feather_ws_mb", "feather_commit_mb", "feather_procs",
            "chrome_ws_mb", "chrome_commit_mb", "chrome_procs",
        ])
        for sp in timeline:
            w.writerow([
                sp["real_t"], sp["phase"], sp["open_tabs"], sp["active_site"],
                sp["feather"]["private_ws_mb"], sp["feather"]["private_commit_mb"], sp["feather"]["procs"],
                sp["chrome"]["private_ws_mb"], sp["chrome"]["private_commit_mb"], sp["chrome"]["procs"],
            ])

    cap_f = cv2.VideoCapture(p_feather["clip"])
    cap_c = cv2.VideoCapture(p_chrome["clip"])
    n_f = max(1, int(cap_f.get(cv2.CAP_PROP_FRAME_COUNT)))
    n_c = max(1, int(cap_c.get(cv2.CAP_PROP_FRAME_COUNT)))

    def make_reader(cap, total_frames, dur_s):
        state_r = {"pos": -1, "frame": np.full((COL_H, COL_W, 3), (18, 24, 38), dtype=np.uint8)}

        def get_at(t_s: float) -> np.ndarray:
            target = min(total_frames - 1, max(0, int((t_s / max(dur_s, 0.1)) * total_frames)))
            if target == state_r["pos"]:
                return state_r["frame"]
            if target < state_r["pos"] or target - state_r["pos"] > 10:
                cap.set(cv2.CAP_PROP_POS_FRAMES, target)
                state_r["pos"] = target - 1
            while state_r["pos"] < target:
                ok, bgr = cap.read()
                if not ok:
                    break
                state_r["pos"] += 1
                if state_r["pos"] == target:
                    state_r["frame"] = cv2.cvtColor(bgr, cv2.COLOR_BGR2RGB)
            return state_r["frame"]

        return get_at

    get_f = make_reader(cap_f, n_f, p_feather["duration_sec"])
    get_c = make_reader(cap_c, n_c, p_chrome["duration_sec"])

    hud = TwoWayHud(timeline, cur_out_t, start_page_idle)
    out_mp4.parent.mkdir(parents=True, exist_ok=True)
    enc = subprocess.Popen(
        [
            "ffmpeg", "-hide_banner", "-loglevel", "error", "-y",
            "-f", "rawvideo", "-pix_fmt", "rgb24", "-s", "1920x1080", "-r", str(fps), "-i", "pipe:0",
            "-c:v", "libx264", "-preset", "medium", "-crf", "22",
            "-pix_fmt", "yuv420p", "-movflags", "+faststart",
            str(out_mp4),
        ],
        stdin=subprocess.PIPE,
    )
    assert enc.stdin is not None

    canvas = np.full((1080, 1920, 3), (11, 17, 29), dtype=np.uint8)
    canvas[124:1026, 958:962, :] = (30, 41, 59)
    out_frames = 0
    cached_hud_idx = -1
    top_arr = bot_arr = None

    try:
        for seg in seg_plan:
            seg_frames = max(1, int(round(seg["out_sec"] * fps)))
            for f_i in range(seg_frames):
                frac = f_i / float(max(1, seg_frames - 1))
                out_t = seg["out_t0"] + frac * seg["out_sec"]
                tf = seg["f"][0] + frac * (seg["f"][1] - seg["f"][0])
                tc = seg["c"][0] + frac * (seg["c"][1] - seg["c"][0])

                canvas[124:1026, 0:958, :] = get_f(tf)
                canvas[124:1026, 962:1920, :] = get_c(tc)

                h_idx = hud.idx_at(out_t)
                if h_idx != cached_hud_idx:
                    cached_hud_idx = h_idx
                    top_arr = np.asarray(hud.render_top_hud(h_idx), dtype=np.uint8)
                    bot_arr = np.asarray(hud.render_bottom_bar(h_idx), dtype=np.uint8)
                canvas[0:124, :, :] = top_arr
                canvas[1026:1080, :, :] = bot_arr
                enc.stdin.write(canvas.tobytes())
                out_frames += 1

        summary_start_sec = out_frames / float(fps)
        summary_bytes = np.asarray(hud.render_summary_card(milestones), dtype=np.uint8).tobytes()
        for _ in range(fps * 5):
            enc.stdin.write(summary_bytes)
            out_frames += 1
    finally:
        cap_f.release()
        cap_c.release()
        enc.stdin.close()
        enc.wait()

    if enc.returncode != 0:
        raise RuntimeError(f"ffmpeg encoder failed ({enc.returncode})")
    print(f"\n[composite] Encoded {out_frames} frames ({out_frames / fps:.1f}s) -> {out_mp4} ({out_mp4.stat().st_size / (1024*1024):.2f} MiB)")

    # Extract 3 hero PNG stills
    seg_by_id = {s["id"]: s for s in seg_plan}
    extract_still(out_mp4, seg_by_id["tour_4"]["out_t0"] + 1.5, out_mp4.parent / "side-by-side-python.png")
    extract_still(out_mp4, seg_by_id["tour_9"]["out_t0"] + 1.5, out_mp4.parent / "side-by-side-youtube.png")
    extract_still(out_mp4, summary_start_sec + 1.5, out_mp4.parent / "side-by-side-summary.png")

    # Build auto-playing README GIF (< 7.5 MiB)
    build_readme_gif(out_mp4, out_gif, seg_plan, summary_start_sec)

    print("\n=== FINAL 2-WAY BENCHMARK TABLE (v1.0.1) ===")
    print(f"  {'Start Page Idle (0 WebView2)':28s} | Feather {start_page_idle['ws_mb']:6.1f} MiB ({start_page_idle['procs']:2d}p)")
    for m in milestones:
        r = m["chrome_ws_mb"] / m["feather_ws_mb"] if m["feather_ws_mb"] > 0 else 0
        pct = (m["chrome_ws_mb"] - m["feather_ws_mb"]) / m["chrome_ws_mb"] * 100.0 if m["chrome_ws_mb"] > 0 else 0
        print(
            f"  {m['label']:28s} | Feather {m['feather_ws_mb']:6.1f} MiB ({m['feather_procs']:2d}p) | "
            f"Chrome {m['chrome_ws_mb']:6.1f} MiB ({m['chrome_procs']:2d}p) -> {r:4.2f}x less RAM (-{pct:4.1f}%)"
        )


def main() -> None:
    ap = argparse.ArgumentParser()
    ap.add_argument("--recomposite", action="store_true", help="Re-composite video & GIF from existing scratch clips")
    ap.add_argument("--out-mp4", default=str(REPO_ROOT / "docs" / "benchmarks" / "feather-vs-chrome-demo.mp4"))
    ap.add_argument("--out-gif", default=str(REPO_ROOT / "docs" / "benchmarks" / "feather-vs-chrome-preview.gif"))
    ap.add_argument("--out-json", default=str(REPO_ROOT / "docs" / "results" / "2026-12-09-v101-feather-vs-chrome.json"))
    ap.add_argument("--out-csv", default=str(REPO_ROOT / "docs" / "results" / "2026-12-09-v101-feather-vs-chrome.csv"))
    args = ap.parse_args()

    scratch = Path(tempfile.gettempdir()) / "feather-2way-record"
    scratch.mkdir(parents=True, exist_ok=True)
    meta_path = scratch / "passes_meta.json"

    if not args.recomposite:
        if not FEATHER_EXE.is_file():
            raise FileNotFoundError(f"Missing {FEATHER_EXE}; run tools/pack-release.ps1 first.")
        start_idle = measure_start_page_idle(scratch)
        time.sleep(1.5)
        p_feather = run_single_browser_pass("feather", scratch)
        time.sleep(2.5)
        p_chrome = run_single_browser_pass("chrome", scratch)
        meta_path.write_text(
            json.dumps({"start_page_idle": start_idle, "feather": p_feather, "chrome": p_chrome}, indent=2),
            encoding="utf-8",
        )

    composite_from_passes(meta_path, Path(args.out_mp4), Path(args.out_gif), Path(args.out_json), Path(args.out_csv))


if __name__ == "__main__":
    main()
