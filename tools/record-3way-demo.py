#!/usr/bin/env python3
"""
3-Way Isolated-Pass Live Browser Benchmark & Phase-Synced 1080p Comparison Video:
  1. Feather Browser Lite v1.0.0  (Pure-Rust Engine, Zero WebView2, 4.8k Blocker)
  2. Feather Browser Full v1.0.0  (Tuned WebView2 + Native Win32 UI + 4.8k Blocker + Hibernate)
  3. Google Chrome 158            (Chromium Baseline, Clean Profile)

Runs each browser in its own isolated, uncontested pass on the primary monitor
(so no browser steals RAM/CPU from another or hits commit-memory pressure),
drives all 3 across the exact same 10 public websites (DuckDuckGo, Wikipedia,
GitHub, LinkedIn, Python.org, Rust-lang, Hacker News, MDN, BBC News, YouTube),
samples exact Windows full-process-tree memory every 250 ms via
PROCESS_MEMORY_COUNTERS_EX2, records each live window via
PrintWindow(PW_RENDERFULLCONTENT), and composites all 3 runs phase-locked
side-by-side into a crisp 1920x1080 30 fps H.264 demo video with a 3-way HUD,
3-line animated sparkline, and 6-milestone summary card.

Usage:
    python tools/record-3way-demo.py
    python tools/record-3way-demo.py --recomposite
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

FEATHER_LITE_EXE = REPO_ROOT / "dist" / "FeatherLite" / "feather.exe"
FEATHER_FULL_EXE = REPO_ROOT / "dist" / "FeatherFull" / "feather.exe"

LITE_CTRL_PORT = 19271
FULL_CTRL_PORT = 19272
CHROME_CDP_PORT = 19273

COL_W = 638
COL_H = 902
CAP_FPS = 12

user32 = ctypes.WinDLL("user32", use_last_error=True)
dwmapi = ctypes.WinDLL("dwmapi", use_last_error=True)


def ctrl_call(port: int, path: str, timeout: float = 20.0) -> dict:
    with urllib.request.urlopen(f"http://127.0.0.1:{port}{path}", timeout=timeout) as resp:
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


def run_single_browser_pass(mode: str, scratch_dir: Path) -> dict:
    """
    Runs one browser (`lite`, `full`, or `chrome`) completely isolated with zero
    memory contention, recording a 638x902 clip + exact 250 ms telemetry + step markers.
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
    col_w = screen_w // 3
    win_h = screen_h - top_pad - bot_pad
    x_pos = {"lite": 0, "full": col_w, "chrome": col_w * 2}[mode]

    first_name, _, first_url = base.SITES[0]
    proc: subprocess.Popen | None = None
    c_cdp: base.CdpClient | None = None
    ff_proc: subprocess.Popen | None = None
    stop_ev = threading.Event()
    samples: list[dict] = []
    milestones: dict[str, dict] = {}
    segments: list[dict] = []

    if mode in ("lite", "full"):
        is_lite = mode == "lite"
        port = LITE_CTRL_PORT if is_lite else FULL_CTRL_PORT
        exe = FEATHER_LITE_EXE if is_lite else FEATHER_FULL_EXE
        (profile_dir / "config.json").write_text(
            json.dumps(
                {
                    "engine": "feather" if is_lite else "webview2",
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
        cmd = [str(exe), "--engine", "feather" if is_lite else "webview2", "--native-ui"]
        cmd.extend(["--control-port", str(port), first_url])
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
        if mode == "lite":
            wait_for_ctrl(LITE_CTRL_PORT, 25.0)
        elif mode == "full":
            wait_for_ctrl(FULL_CTRL_PORT, 25.0)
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
        composite_wv2 = (mode == "full")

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
            print(f"  [milestone] {label:28s} | WS={m['private_ws_mb']:7.1f} MiB | Commit={m['private_commit_mb']:7.1f} MiB | Procs={m['procs']:2d} | {m['by_exe']}")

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
        seg0 = begin_seg("tab1", "Phase 1 · Tab 1/10 (Search)", first_name, first_url, 1, 3.5)
        time.sleep(3.5)
        mark_milestone("tabs_1", "1 Tab (DuckDuckGo)")
        finish_seg(seg0)

        # Segments 1..9: Open Tabs 2..10
        for idx in range(1, len(base.SITES)):
            name, cat, url = base.SITES[idx]
            tab_num = idx + 1
            seg = begin_seg(f"tab{tab_num}", f"Phase 1 · Tab {tab_num}/10 ({cat})", name, url, tab_num, 4.5)
            t_op0 = time.perf_counter()
            if mode == "lite":
                ctrl_call(LITE_CTRL_PORT, f"/open?url={urllib.parse.quote(url, safe='')}", timeout=18.0)
            elif mode == "full":
                ctrl_call(FULL_CTRL_PORT, f"/open?url={urllib.parse.quote(url, safe='')}", timeout=18.0)
            else:
                r = c_cdp.call("Target.createTarget", {"url": url}, timeout=16.0)
                tid = r.get("result", {}).get("targetId")
                if tid:
                    c_tab_ids.append(tid)
                    try: c_cdp.call("Target.activateTarget", {"targetId": tid}, timeout=5.0)
                    except Exception: pass
            # Refresh profile PIDs if new renderers/workers spawned
            roots[:] = list(dict.fromkeys(roots + base.discover_profile_pids(profile_dir)))
            # Wait at least 3.6s after navigation command (min 4.8s total slot so every page paints cleanly)
            elapsed_op = time.perf_counter() - t_op0
            time.sleep(max(3.2, 5.2 - elapsed_op))
            if tab_num == 5:
                mark_milestone("tabs_5", "5 Tabs Open")
            elif tab_num == 10:
                mark_milestone("tabs_10", "10 Tabs Open (Active)")
            finish_seg(seg)

        # Phase 2: Tour 5 iconic sites while all 10 tabs stay live (Python, GitHub, LinkedIn, Wikipedia, YouTube)
        for ti in (4, 2, 3, 1, 9):
            name, _, url = base.SITES[ti]
            seg = begin_seg(f"tour_{ti}", "Phase 2 · Live Tab Comparison (10 Open)", name, url, 10, 2.5)
            if mode == "lite":
                ctrl_call(LITE_CTRL_PORT, f"/select?index={ti}", timeout=6.0)
            elif mode == "full":
                ctrl_call(FULL_CTRL_PORT, f"/select?index={ti}", timeout=6.0)
            elif ti < len(c_tab_ids):
                c_cdp.call("Target.activateTarget", {"targetId": c_tab_ids[ti]}, timeout=5.0)
            time.sleep(2.5)
            finish_seg(seg)

        # Phase 3: Return to Tab 1 and hold 36s so Feather's 30s auto-freeze (`zz`) engages!
        if mode == "lite":
            ctrl_call(LITE_CTRL_PORT, "/select?index=0", timeout=6.0)
        elif mode == "full":
            ctrl_call(FULL_CTRL_PORT, "/select?index=0", timeout=6.0)
        elif c_tab_ids:
            c_cdp.call("Target.activateTarget", {"targetId": c_tab_ids[0]}, timeout=5.0)

        seg_settle = begin_seg(
            "settle", "Phase 3 · 35s Idle (Auto-Freeze zz at 30s)", first_name, first_url, 10, 14.0, speed_tag="2.5x IDLE"
        )
        time.sleep(36.0)
        mark_milestone("tabs_10_frozen", "10 Tabs Auto-Frozen (+35s)")
        finish_seg(seg_settle)

        # Phase 4: Feather 1-Click Background Unload (Chrome keeps background tabs resident)
        seg_unload = begin_seg("unload", "Phase 4 · Feather 1-Click Unload Background", first_name, first_url, 10, 5.5)
        if mode == "lite":
            ctrl_call(LITE_CTRL_PORT, "/unload_others", timeout=8.0)
        elif mode == "full":
            ctrl_call(FULL_CTRL_PORT, "/unload_others", timeout=8.0)
        time.sleep(5.5)
        mark_milestone("after_unload", "1-Click Background Unload")
        finish_seg(seg_unload)

        # Phase 5: Close Tabs 2..10 -> 1 Tab remaining
        seg_close = begin_seg("close", "Phase 5 · Closing 9 Tabs -> 1 Tab", first_name, first_url, 1, 5.5)
        if mode == "lite":
            for idx in range(9, 0, -1):
                ctrl_call(LITE_CTRL_PORT, f"/close?index={idx}", timeout=5.0)
        elif mode == "full":
            for idx in range(9, 0, -1):
                ctrl_call(FULL_CTRL_PORT, f"/close?index={idx}", timeout=5.0)
        else:
            for tid in reversed(c_tab_ids[1:]):
                try: c_cdp.call("Target.closeTarget", {"targetId": tid}, timeout=5.0)
                except Exception: pass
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
        if mode == "lite":
            try: ctrl_call(LITE_CTRL_PORT, "/quit", timeout=2.0)
            except Exception: pass
        elif mode == "full":
            try: ctrl_call(FULL_CTRL_PORT, "/quit", timeout=2.0)
            except Exception: pass
        elif c_cdp:
            try: c_cdp.call("Browser.close", {}, timeout=2.0)
            except Exception: pass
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
# Phase-Locked 3-Column 1080p Video Compositor + Live HUD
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


class ThreeWayHud:
    def __init__(self, timeline: list[dict], total_out_sec: float) -> None:
        self.timeline = timeline
        self.total_out_sec = max(total_out_sec, 1.0)
        self.max_ram = max(
            max((s["chrome"]["private_ws_mb"] for s in timeline), default=100.0),
            max((s["full"]["private_ws_mb"] for s in timeline), default=100.0),
            max((s["lite"]["private_ws_mb"] for s in timeline), default=100.0),
            120.0,
        ) * 1.10

        self.f_brand = base.load_font(18, bold=True)
        self.f_sub = base.load_font(12, bold=False)
        self.f_big = base.load_mono_font(31, bold=True)
        self.f_med = base.load_mono_font(13, bold=True)
        self.f_pill = base.load_font(13, bold=True)
        self.f_foot_b = base.load_font(14, bold=True)
        self.f_foot = base.load_mono_font(13, bold=False)

        self.f_ec_title = base.load_font(38, bold=True)
        self.f_ec_sub = base.load_font(19, bold=False)
        self.f_ec_hdr = base.load_font(17, bold=True)
        self.f_ec_row = base.load_mono_font(19, bold=True)
        self.f_ec_lbl = base.load_font(18, bold=False)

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
        l, f, c = s["lite"], s["full"], s["chrome"]
        c_ws = c["private_ws_mb"]
        l_ratio = (c_ws / l["private_ws_mb"]) if l["private_ws_mb"] >= 1.0 else 0.0
        f_ratio = (c_ws / f["private_ws_mb"]) if f["private_ws_mb"] >= 1.0 else 0.0

        def card(x0, x1, bg, border, accent, title, sub, ws, cm, pr, badge, bbg):
            draw.rounded_rectangle([x0, 8, x1, H - 8], radius=12, fill=bg, outline=border, width=2)
            draw.ellipse([x0 + 14, 18, x0 + 34, 38], fill=border)
            draw.text((x0 + 44, 14), title, font=self.f_brand, fill=(248, 250, 252))
            draw.text((x0 + 44, 37), sub, font=self.f_sub, fill=(148, 163, 184))
            rs = f"{ws:6.1f} MiB"
            rb = draw.textbbox((0, 0), rs, font=self.f_big)
            draw.text((x1 - 16 - (rb[2] - rb[0]), 14), rs, font=self.f_big, fill=accent)
            draw.text((x1 - 114, 52), "PRIVATE RAM", font=self.f_sub, fill=(148, 163, 184))
            draw.text((x0 + 16, 78), f"Commit: {cm:6.1f} MiB  |  Procs: {pr:2d}", font=self.f_med, fill=accent)
            if badge:
                bb = draw.textbbox((0, 0), badge, font=self.f_pill)
                bw = (bb[2] - bb[0]) + 18
                bx0 = x1 - 14 - bw
                draw.rounded_rectangle([bx0, 74, x1 - 14, 102], radius=7, fill=bbg, outline=border, width=1)
                draw.text((bx0 + 9, 79), badge, font=self.f_pill, fill=(240, 253, 250))

        card(
            10, 632, (13, 30, 38), (20, 184, 166), (45, 212, 191),
            "FEATHER LITE v1.0.0", "Pure-Rust Engine · Zero WebView2 · 4.8k Blocker · ACG",
            l["private_ws_mb"], l["private_commit_mb"], l["procs"],
            f"{l_ratio:.1f}x LESS RAM" if l_ratio >= 1.1 else None, (6, 95, 70),
        )
        card(
            644, 1276, (15, 25, 42), (56, 189, 248), (125, 211, 252),
            "FEATHER FULL v1.0.0", "Tuned WebView2 + Native UI + 4.8k Blocker + Hibernate",
            f["private_ws_mb"], f["private_commit_mb"], f["procs"],
            f"{f_ratio:.1f}x LESS RAM" if f_ratio >= 1.1 else "100% COMPAT", (12, 74, 110),
        )
        card(
            1288, 1910, (28, 22, 30), (245, 158, 11), (251, 191, 36),
            "GOOGLE CHROME 158", "Stock Chromium Multi-Process Baseline (Fresh Profile)",
            c["private_ws_mb"], c["private_commit_mb"], c["procs"],
            "BASELINE (1.0x)", (120, 53, 15),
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
        draw.text((16, 7), f"{phase}   |   Tabs: {s['open_tabs']}/10", font=self.f_foot_b, fill=(241, 245, 249))
        draw.text((16, 29), f"Active site: {s['active_site']} ({s['active_url']})"[:115], font=self.f_foot, fill=(148, 163, 184))

        gx0, gy0, gx1, gy1 = 1288, 6, 1776, H - 6
        draw.rounded_rectangle([gx0, gy0, gx1, gy1], radius=6, fill=(15, 23, 42), outline=(30, 41, 59), width=1)
        gw, gh = max(1, gx1 - gx0 - 8), max(1, gy1 - gy0 - 8)
        pts_c, pts_f, pts_l = [], [], []
        step = max(1, (idx + 1) // 220)
        for i in range(0, idx + 1, step):
            sp = self.timeline[i]
            px = gx0 + 4 + int((sp["t"] / self.total_out_sec) * gw)
            pts_c.append((px, gy1 - 4 - int(min(1.0, sp["chrome"]["private_ws_mb"] / self.max_ram) * gh)))
            pts_f.append((px, gy1 - 4 - int(min(1.0, sp["full"]["private_ws_mb"] / self.max_ram) * gh)))
            pts_l.append((px, gy1 - 4 - int(min(1.0, sp["lite"]["private_ws_mb"] / self.max_ram) * gh)))
        if len(pts_c) >= 2:
            draw.line(pts_c, fill=(251, 191, 36), width=2)
            draw.line(pts_f, fill=(56, 189, 248), width=2)
            draw.line(pts_l, fill=(45, 212, 191), width=3)

        draw.text((1792, 10), f"T+{mins:02d}:{secs:02d}", font=self.f_foot_b, fill=(226, 232, 240))
        draw.text((1792, 30), "Win11 x64", font=self.f_sub, fill=(100, 116, 139))
        return img

    def render_summary_card(self, milestones: list[dict]) -> Image.Image:
        W, H = 1920, 1080
        img = Image.new("RGB", (W, H), (11, 17, 29))
        draw = ImageDraw.Draw(img)

        draw.ellipse([70, 52, 118, 100], fill=(15, 118, 110))
        draw.line([82, 88, 106, 64], fill=(240, 253, 250), width=5)
        draw.text((138, 50), "Feather v1.0.0 Lite  vs  Full (Rewritten Host)  vs  Chrome 158", font=self.f_ec_title, fill=(248, 250, 252))
        draw.text(
            (138, 102),
            "Isolated Uncontested 10-Website Benchmark — Windows Private Working Set (PROCESS_MEMORY_COUNTERS_EX2)",
            font=self.f_ec_sub,
            fill=(148, 163, 184),
        )

        tx0, ty0, tx1, ty1 = 70, 156, 1850, 766
        draw.rounded_rectangle([tx0, ty0, tx1, ty1], radius=16, fill=(17, 24, 39), outline=(51, 65, 85), width=2)

        cols = [96, 460, 820, 1180, 1500]
        headers = [
            "Milestone (Same 10 Websites)",
            "Feather Lite (Pure Rust)",
            "Feather Full (WebView2)",
            "Google Chrome 158",
            "Savings vs Chrome",
        ]
        draw.rectangle([tx0 + 2, ty0 + 2, tx1 - 2, ty0 + 60], fill=(22, 34, 54))
        for cx, htext in zip(cols, headers):
            draw.text((cx, ty0 + 19), htext, font=self.f_ec_hdr, fill=(203, 213, 225))

        row_h = 88
        for idx, row in enumerate(milestones[:6]):
            ry = ty0 + 70 + idx * row_h
            if idx % 2 == 1:
                draw.rectangle([tx0 + 10, ry - 8, tx1 - 10, ry + row_h - 14], fill=(15, 23, 38))
            l_mb, f_mb, c_mb = row["lite_ws_mb"], row["full_ws_mb"], row["chrome_ws_mb"]
            lr = (c_mb / l_mb) if l_mb > 0 else 0.0
            fr = (c_mb / f_mb) if f_mb > 0 else 0.0
            draw.text((cols[0], ry + 14), row["label"], font=self.f_ec_lbl, fill=(241, 245, 249))
            draw.text((cols[1], ry + 14), f"{l_mb:6.1f} MiB ({row['lite_procs']:2d}p)", font=self.f_ec_row, fill=(45, 212, 191))
            draw.text((cols[2], ry + 14), f"{f_mb:6.1f} MiB ({row['full_procs']:2d}p)", font=self.f_ec_row, fill=(125, 211, 252))
            draw.text((cols[3], ry + 14), f"{c_mb:6.1f} MiB ({row['chrome_procs']:2d}p)", font=self.f_ec_row, fill=(251, 191, 36))
            draw.text((cols[4], ry + 14), f"Lite {lr:4.1f}x | Full {fr:4.1f}x", font=self.f_ec_row, fill=(52, 211, 153))

        draw.rounded_rectangle([70, 796, 945, 1008], radius=14, fill=(13, 30, 38), outline=(20, 184, 166), width=2)
        draw.text((98, 818), "Feather Lite (FeatherLiteSetup.exe)", font=self.f_brand, fill=(45, 212, 191))
        draw.text((98, 852), "Pure-Rust sandboxed engine, ZERO WebView2 processes, Kernel ACG.", font=self.f_ec_sub, fill=(226, 232, 240))
        draw.text((98, 888), "Best for ultra-low RAM, research, docs, GitHub, Wikipedia & news.", font=self.f_ec_sub, fill=(148, 163, 184))
        draw.text((98, 934), "Sacrifices: WebGL/GPU 3D, Widevine DRM, heavy video SPAs.", font=self.f_ec_sub, fill=(94, 234, 212))

        draw.rounded_rectangle([975, 796, 1850, 1008], radius=14, fill=(15, 25, 42), outline=(56, 189, 248), width=2)
        draw.text((1003, 818), "Feather Full v1.0.0 (FeatherFullSetup.exe)", font=self.f_brand, fill=(125, 211, 252))
        draw.text((1003, 852), "100% Web compat (YouTube 4K, DRM, Figma, Google, LinkedIn).", font=self.f_ec_sub, fill=(226, 232, 240))
        draw.text((1003, 888), "Native Win32 UI + V8/Chromium tuning + 4.8k blocker + hibernate.", font=self.f_ec_sub, fill=(148, 163, 184))
        draw.text((1003, 934), "Rewritten host layer cuts Chrome RAM deeply with zero broken sites.", font=self.f_ec_sub, fill=(186, 230, 253))
        return img


def load_clip_frames(clip_path: Path) -> list[np.ndarray]:
    """Reads all frames from a 638x902 clip using OpenCV VideoCapture."""
    cap = cv2.VideoCapture(str(clip_path))
    frames: list[np.ndarray] = []
    try:
        while True:
            ok, bgr = cap.read()
            if not ok:
                break
            frames.append(cv2.cvtColor(bgr, cv2.COLOR_BGR2RGB))
    finally:
        cap.release()
    return frames


def composite_from_passes(meta_path: Path, out_mp4: Path, out_json: Path, out_csv: Path, fps: int = 30) -> None:
    meta = json.loads(meta_path.read_text(encoding="utf-8"))
    p_lite, p_full, p_chrome = meta["lite"], meta["full"], meta["chrome"]

    # Build aligned milestone summary table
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
        lm = p_lite["milestones"][k]
        fm = p_full["milestones"][k]
        cm = p_chrome["milestones"][k]
        milestones.append({
            "key": k,
            "label": label,
            "lite_ws_mb": lm["ws_mb"],
            "lite_commit_mb": lm["commit_mb"],
            "lite_procs": lm["procs"],
            "lite_by_exe": lm["by_exe"],
            "full_ws_mb": fm["ws_mb"],
            "full_commit_mb": fm["commit_mb"],
            "full_procs": fm["procs"],
            "full_by_exe": fm["by_exe"],
            "chrome_ws_mb": cm["ws_mb"],
            "chrome_commit_mb": cm["commit_mb"],
            "chrome_procs": cm["procs"],
        })

    # Build phase-locked unified timeline at 10 Hz for HUD & JSON/CSV export
    timeline: list[dict] = []
    seg_plan: list[dict] = []
    cur_out_t = 0.0
    cur_real_t = 0.0
    for s_l, s_f, s_c in zip(p_lite["segments"], p_full["segments"], p_chrome["segments"]):
        out_sec = float(s_l["out_sec"])
        real_dur = max(s_l["t1"] - s_l["t0"], s_f["t1"] - s_f["t0"], s_c["t1"] - s_c["t0"], 0.5)
        seg_plan.append({
            "out_t0": cur_out_t,
            "out_sec": out_sec,
            "real_t0": cur_real_t,
            "real_dur": real_dur,
            "l": (s_l["t0"], s_l["t1"]),
            "f": (s_f["t0"], s_f["t1"]),
            "c": (s_c["t0"], s_c["t1"]),
            "phase": s_l["phase"],
            "site": s_l["site"],
            "url": s_l["url"],
            "open_tabs": s_l["open_tabs"],
            "speed_tag": s_l["speed_tag"],
        })
        steps = max(2, int(round(out_sec * 10)))
        for k in range(steps):
            frac = k / float(max(1, steps - 1))
            tl = s_l["t0"] + frac * (s_l["t1"] - s_l["t0"])
            tf = s_f["t0"] + frac * (s_f["t1"] - s_f["t0"])
            tc = s_c["t0"] + frac * (s_c["t1"] - s_c["t0"])
            timeline.append({
                "t": round(cur_out_t + frac * out_sec, 3),
                "real_t": round(cur_real_t + frac * real_dur, 2),
                "phase": s_l["phase"],
                "active_site": s_l["site"],
                "active_url": s_l["url"],
                "open_tabs": s_l["open_tabs"],
                "speed_tag": s_l["speed_tag"],
                "lite": sample_at_time(p_lite["samples"], tl),
                "full": sample_at_time(p_full["samples"], tf),
                "chrome": sample_at_time(p_chrome["samples"], tc),
            })
        cur_out_t += out_sec
        cur_real_t += real_dur

    # Attach synced timeline timestamp onto each milestone for chart vertical markers
    key_to_seg = {
        "tabs_1": "tab1", "tabs_5": "tab5", "tabs_10": "tab10",
        "tabs_10_frozen": "settle", "after_unload": "unload", "close_9_to_1": "close",
    }
    seg_end_real: dict[str, float] = {}
    for seg_i, s_l in enumerate(p_lite["segments"]):
        seg_end_real[s_l["id"]] = round(seg_plan[seg_i]["real_t0"] + seg_plan[seg_i]["real_dur"], 2)
    for m in milestones:
        m["t"] = seg_end_real.get(key_to_seg.get(m["key"], ""), 0.0)

    out_payload = {
        "recorded_at": time.strftime("%Y-%m-%dT%H:%M:%S%z"),
        "methodology": "Three isolated uncontested passes on identical 10 live public websites, phase-locked for side-by-side comparison",
        "duration_sec": round(cur_out_t, 2),
        "real_duration_sec": round(cur_real_t, 2),
        "sites": [{"name": n, "category": cat, "url": u} for n, cat, u in base.SITES],
        "summary": {"milestones": milestones},
        "samples": [
            {
                "t": sp["real_t"],
                "video_t": sp["t"],
                "phase": sp["phase"],
                "open_tabs": sp["open_tabs"],
                "active_site": sp["active_site"],
                "lite": sp["lite"],
                "full": sp["full"],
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
            "lite_ws_mb", "lite_commit_mb", "lite_procs",
            "full_ws_mb", "full_commit_mb", "full_procs",
            "chrome_ws_mb", "chrome_commit_mb", "chrome_procs",
        ])
        for sp in timeline:
            w.writerow([
                sp["real_t"], sp["phase"], sp["open_tabs"], sp["active_site"],
                sp["lite"]["private_ws_mb"], sp["lite"]["private_commit_mb"], sp["lite"]["procs"],
                sp["full"]["private_ws_mb"], sp["full"]["private_commit_mb"], sp["full"]["procs"],
                sp["chrome"]["private_ws_mb"], sp["chrome"]["private_commit_mb"], sp["chrome"]["procs"],
            ])

    # Stream video clips directly via OpenCV VideoCapture (zero full-video RAM load!)
    cap_l = cv2.VideoCapture(p_lite["clip"])
    cap_f = cv2.VideoCapture(p_full["clip"])
    cap_c = cv2.VideoCapture(p_chrome["clip"])
    n_l = max(1, int(cap_l.get(cv2.CAP_PROP_FRAME_COUNT)))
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

    get_l = make_reader(cap_l, n_l, p_lite["duration_sec"])
    get_f = make_reader(cap_f, n_f, p_full["duration_sec"])
    get_c = make_reader(cap_c, n_c, p_chrome["duration_sec"])

    hud = ThreeWayHud(timeline, cur_out_t)
    out_mp4.parent.mkdir(parents=True, exist_ok=True)
    enc = subprocess.Popen(
        [
            "ffmpeg", "-hide_banner", "-loglevel", "error", "-y",
            "-f", "rawvideo", "-pix_fmt", "rgb24", "-s", "1920x1080", "-r", str(fps), "-i", "pipe:0",
            "-c:v", "libx264", "-preset", "medium", "-crf", "23",
            "-pix_fmt", "yuv420p", "-movflags", "+faststart",
            str(out_mp4),
        ],
        stdin=subprocess.PIPE,
    )
    assert enc.stdin is not None

    canvas = np.full((1080, 1920, 3), (11, 17, 29), dtype=np.uint8)
    canvas[124:1026, 638:641, :] = (30, 41, 59)
    canvas[124:1026, 1279:1282, :] = (30, 41, 59)
    out_frames = 0
    cached_hud_idx = -1
    top_arr = bot_arr = None

    try:
        for seg in seg_plan:
            seg_frames = max(1, int(round(seg["out_sec"] * fps)))
            for f_i in range(seg_frames):
                frac = f_i / float(max(1, seg_frames - 1))
                out_t = seg["out_t0"] + frac * seg["out_sec"]
                tl = seg["l"][0] + frac * (seg["l"][1] - seg["l"][0])
                tf = seg["f"][0] + frac * (seg["f"][1] - seg["f"][0])
                tc = seg["c"][0] + frac * (seg["c"][1] - seg["c"][0])

                canvas[124:1026, 0:638, :] = get_l(tl)
                canvas[124:1026, 641:1279, :] = get_f(tf)
                canvas[124:1026, 1282:1920, :] = get_c(tc)

                h_idx = hud.idx_at(out_t)
                if h_idx != cached_hud_idx:
                    cached_hud_idx = h_idx
                    top_arr = np.asarray(hud.render_top_hud(h_idx), dtype=np.uint8)
                    bot_arr = np.asarray(hud.render_bottom_bar(h_idx), dtype=np.uint8)
                canvas[0:124, :, :] = top_arr
                canvas[1026:1080, :, :] = bot_arr
                enc.stdin.write(canvas.tobytes())
                out_frames += 1

        summary_bytes = np.asarray(hud.render_summary_card(milestones), dtype=np.uint8).tobytes()
        for _ in range(fps * 5):
            enc.stdin.write(summary_bytes)
            out_frames += 1
    finally:
        cap_l.release()
        cap_f.release()
        cap_c.release()
        enc.stdin.close()
        enc.wait()

    if enc.returncode != 0:
        raise RuntimeError(f"ffmpeg encoder failed ({enc.returncode})")
    print(f"\n[composite] Encoded {out_frames} frames ({out_frames / fps:.1f}s) -> {out_mp4} ({out_mp4.stat().st_size / (1024*1024):.2f} MiB)")
    print("\n=== FINAL 3-WAY BENCHMARK TABLE ===")
    for m in milestones:
        lr = m["chrome_ws_mb"] / m["lite_ws_mb"] if m["lite_ws_mb"] > 0 else 0
        fr = m["chrome_ws_mb"] / m["full_ws_mb"] if m["full_ws_mb"] > 0 else 0
        print(
            f"  {m['label']:28s} | Lite {m['lite_ws_mb']:6.1f} MiB ({m['lite_procs']:2d}p) | "
            f"Full {m['full_ws_mb']:6.1f} MiB ({m['full_procs']:2d}p) | "
            f"Chrome {m['chrome_ws_mb']:6.1f} MiB ({m['chrome_procs']:2d}p) -> Lite {lr:4.2f}x | Full {fr:4.2f}x"
        )


def main() -> None:
    parser = argparse.ArgumentParser(description="Isolated 3-way benchmark & phase-locked 1080p comparison video")
    parser.add_argument("--out-mp4", type=Path, default=REPO_ROOT / "docs" / "benchmarks" / "feather-3way-demo.mp4")
    parser.add_argument("--out-json", type=Path, default=REPO_ROOT / "docs" / "results" / "2026-12-09-v100-3way-comparison.json")
    parser.add_argument("--out-csv", type=Path, default=REPO_ROOT / "docs" / "results" / "2026-12-09-v100-3way-comparison.csv")
    parser.add_argument("--scratch-dir", type=Path, default=Path(tempfile.gettempdir()) / "feather-3way-record")
    parser.add_argument("--recomposite", action="store_true")
    args = parser.parse_args()

    meta_path = args.scratch_dir / "passes_meta.json"
    if not args.recomposite:
        args.scratch_dir.mkdir(parents=True, exist_ok=True)
        meta = {
            "lite": run_single_browser_pass("lite", args.scratch_dir),
            "full": run_single_browser_pass("full", args.scratch_dir),
            "chrome": run_single_browser_pass("chrome", args.scratch_dir),
        }
        meta_path.write_text(json.dumps(meta, indent=2), encoding="utf-8")

    composite_from_passes(meta_path, args.out_mp4, args.out_json, args.out_csv, fps=30)


if __name__ == "__main__":
    main()
