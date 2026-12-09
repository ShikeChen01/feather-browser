#!/usr/bin/env python3
"""
Reproducible Multi-Website Memory Benchmark on 10 Real Public Websites:
  1. Feather v0.1.1 — Sandboxed Rust Engine (Headless pure-engine, zero WebView2 toolbar)
  2. Google Chrome 158 (Windowed, clean fresh profile)

Combined with `tools/record-side-by-side-demo.py` (which captures Windowed Feather Rust
Engine + WebView2 toolbar side-by-side against Chrome), this yields exact full-process-tree
Private Working Set, Private Commit, and Process Count via Windows PROCESS_MEMORY_COUNTERS_EX2.

Usage:
    python tools/multi-site-bench.py
"""

from __future__ import annotations

import ctypes
from ctypes import wintypes
import importlib.util
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time

REPO_ROOT = Path(__file__).resolve().parent.parent

# Reuse Win32 PROCESS_MEMORY_COUNTERS_EX2 & CdpClient helpers from record-side-by-side-demo.py
_spec = importlib.util.spec_from_file_location(
    "feather_demo_rec", REPO_ROOT / "tools" / "record-side-by-side-demo.py"
)
assert _spec is not None and _spec.loader is not None
rec = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(rec)

user32 = ctypes.WinDLL("user32", use_last_error=True)
KEYEVENTF_KEYUP = 0x0002
VK_CONTROL = 0x11
VK_TAB = 0x09
VK_W = 0x57


def send_ctrl_key(vk: int) -> None:
    user32.keybd_event(VK_CONTROL, 0, 0, 0)
    time.sleep(0.03)
    user32.keybd_event(vk, 0, 0, 0)
    time.sleep(0.03)
    user32.keybd_event(vk, 0, KEYEVENTF_KEYUP, 0)
    time.sleep(0.03)
    user32.keybd_event(VK_CONTROL, 0, KEYEVENTF_KEYUP, 0)


def snapshot(label: str, roots: list[int], profile_dir: Path) -> dict:
    all_roots = list(dict.fromkeys(roots + rec.discover_profile_pids(profile_dir)))
    roots[:] = all_roots
    m = rec.sample_process_tree_multi(roots)
    print(
        f"  [{label:22s}] Private WS={m['private_ws_mb']:7.2f} MiB | "
        f"Commit={m['private_commit_mb']:7.2f} MiB | Procs={m['procs']:2d} | {m['by_exe']}"
    )
    return {
        "private_ws_mb": m["private_ws_mb"],
        "private_commit_mb": m["private_commit_mb"],
        "working_set_mb": m["working_set_mb"],
        "procs": m["procs"],
        "by_exe": m["by_exe"],
    }


def bench_feather_rust_headless() -> dict:
    print("\n=== 1/3: Feather v0.1.1 — Sandboxed Rust Engine (Headless, 10 Live Websites) ===")
    tmp = Path(tempfile.mkdtemp(prefix="feather-bench-rust-"))
    port = 19251
    env = os.environ.copy()
    env["FEATHER_DATA_DIR"] = str(tmp)
    proc = subprocess.Popen(
        [str(rec.FEATHER_EXE), "--engine", "feather", "--headless", "--remote-debugging-port", str(port)],
        env=env,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    cdp = None
    roots = [proc.pid]
    results: dict[str, dict] = {}
    try:
        ws = rec.wait_for_cdp(port, timeout_s=20.0)
        cdp = rec.CdpClient(ws)
        tab_ids: list[str] = []

        for idx, (name, _, url) in enumerate(rec.SITES):
            try:
                r = cdp.call("Target.createTarget", {"url": url}, timeout=18.0)
                tid = r.get("result", {}).get("targetId")
                if tid:
                    tab_ids.append(tid)
                    try:
                        cdp.call("Target.activateTarget", {"targetId": tid}, timeout=5.0)
                    except Exception:
                        pass
            except Exception as exc:
                print(f"  [warn] tab {idx+1} ({name}): {exc}")
            time.sleep(1.2)
            if idx == 0:
                results["tabs_1"] = snapshot("1 tab", roots, tmp)
            elif idx == 4:
                results["tabs_5"] = snapshot("5 tabs", roots, tmp)
            elif idx == 9:
                results["tabs_10"] = snapshot("10 tabs", roots, tmp)

        print("  ... settling 35s with 10 tabs open ...")
        time.sleep(35.0)
        results["tabs_10_settled_35s"] = snapshot("10 tabs settled 35s", roots, tmp)

        for tid in reversed(tab_ids[1:]):
            try:
                cdp.call("Target.closeTarget", {"targetId": tid}, timeout=5.0)
            except Exception:
                pass
        time.sleep(4.0)
        results["after_close_9_to_1"] = snapshot("close 9 -> 1 tab", roots, tmp)
    finally:
        if cdp:
            try:
                cdp.call("Browser.close", {}, timeout=2.0)
            except Exception:
                pass
            cdp.close()
        time.sleep(0.5)
        rec.kill_process_tree(proc.pid)
        for p in rec.discover_profile_pids(tmp):
            rec.kill_process_tree(p)
        time.sleep(0.4)
        shutil.rmtree(tmp, ignore_errors=True)
    return results


def bench_feather_webview2() -> dict:
    print("\n=== 2/3: Feather v0.1.1 — WebView2 Compatibility Mode (Windowed, 10 Live Websites) ===")
    tmp = Path(tempfile.mkdtemp(prefix="feather-bench-wv2-"))
    (tmp / "config.json").write_text(
        json.dumps(
            {
                "engine": "webview2",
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
    (tmp / "window.json").write_text(
        json.dumps({"x": 120, "y": 100, "width": 1280, "height": 900, "maximized": False}),
        encoding="utf-8",
    )
    urls = [u for _, _, u in rec.SITES]
    env = os.environ.copy()
    env["FEATHER_DATA_DIR"] = str(tmp)
    # Launch with all 10 URLs; Feather only loads the active tab on startup, so we cycle
    # Ctrl+Tab across all 10 tabs so all 10 actually load & render in WebView2.
    proc = subprocess.Popen(
        [str(rec.FEATHER_EXE), "--engine", "webview2", *urls],
        env=env,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    roots = [proc.pid]
    results: dict[str, dict] = {}
    try:
        hwnd = rec.find_main_hwnd_for_pid(proc.pid, timeout_s=20.0)
        rec.snap_window_flush(hwnd, 120, 100, 1280, 900)
        user32.SetForegroundWindow(hwnd)
        time.sleep(5.0)
        results["tabs_1"] = snapshot("1 tab loaded", roots, tmp)

        # Cycle through Tabs 2..10 so every tab loads genuinely in WebView2
        for tab_num in range(2, len(urls) + 1):
            user32.SetForegroundWindow(hwnd)
            send_ctrl_key(VK_TAB)
            time.sleep(4.0)
            if tab_num == 5:
                results["tabs_5"] = snapshot("5 tabs loaded", roots, tmp)
            elif tab_num == 10:
                results["tabs_10"] = snapshot("10 tabs loaded", roots, tmp)

        print("  ... settling 35s (Feather auto-freezes background tabs at 30s) ...")
        time.sleep(35.0)
        results["tabs_10_settled_35s"] = snapshot("10 tabs settled 35s", roots, tmp)

        # Close 9 tabs via Ctrl+W -> 1 tab remaining
        user32.SetForegroundWindow(hwnd)
        for _ in range(9):
            send_ctrl_key(VK_W)
            time.sleep(0.35)
        time.sleep(5.0)
        results["after_close_9_to_1"] = snapshot("close 9 -> 1 tab", roots, tmp)
    finally:
        rec.kill_process_tree(proc.pid)
        for p in rec.discover_profile_pids(tmp):
            rec.kill_process_tree(p)
        time.sleep(0.5)
        shutil.rmtree(tmp, ignore_errors=True)
    return results


def bench_chrome_windowed() -> dict:
    print("\n=== 3/3: Google Chrome 158 (Windowed, Clean Profile, 10 Live Websites) ===")
    chrome_exe = rec.find_chrome_exe()
    tmp = Path(tempfile.mkdtemp(prefix="feather-bench-chrome-"))
    port = 19253
    proc = subprocess.Popen(
        [
            str(chrome_exe),
            f"--user-data-dir={tmp}",
            f"--remote-debugging-port={port}",
            "--no-first-run",
            "--no-default-browser-check",
            "--disable-background-networking",
            "--disable-sync",
            "--window-position=120,100",
            "--window-size=1280,900",
            rec.SITES[0][2],
        ],
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    cdp = None
    roots = [proc.pid]
    results: dict[str, dict] = {}
    try:
        ws = rec.wait_for_cdp(port, timeout_s=20.0)
        cdp = rec.CdpClient(ws)
        time.sleep(4.5)
        results["tabs_1"] = snapshot("1 tab", roots, tmp)

        tab_ids: list[str] = []
        init_id = rec.get_initial_page_target_id(port)
        if init_id:
            tab_ids.append(init_id)

        for idx in range(1, len(rec.SITES)):
            name, _, url = rec.SITES[idx]
            try:
                r = cdp.call("Target.createTarget", {"url": url}, timeout=16.0)
                tid = r.get("result", {}).get("targetId")
                if tid:
                    tab_ids.append(tid)
                    cdp.call("Target.activateTarget", {"targetId": tid}, timeout=5.0)
            except Exception as exc:
                print(f"  [warn] Chrome tab {idx+1} ({name}): {exc}")
            time.sleep(4.0)
            if idx == 4:
                results["tabs_5"] = snapshot("5 tabs", roots, tmp)
            elif idx == 9:
                results["tabs_10"] = snapshot("10 tabs", roots, tmp)

        print("  ... settling 35s with 10 tabs open ...")
        time.sleep(35.0)
        results["tabs_10_settled_35s"] = snapshot("10 tabs settled 35s", roots, tmp)

        for tid in reversed(tab_ids[1:]):
            try:
                cdp.call("Target.closeTarget", {"targetId": tid}, timeout=5.0)
            except Exception:
                pass
        time.sleep(5.0)
        results["after_close_9_to_1"] = snapshot("close 9 -> 1 tab", roots, tmp)
    finally:
        if cdp:
            try:
                cdp.call("Browser.close", {}, timeout=2.0)
            except Exception:
                pass
            cdp.close()
        time.sleep(0.5)
        rec.kill_process_tree(proc.pid)
        for p in rec.discover_profile_pids(tmp):
            rec.kill_process_tree(p)
        time.sleep(0.5)
        shutil.rmtree(tmp, ignore_errors=True)
    return results


def main() -> None:
    out_path = REPO_ROOT / "docs" / "results" / "2026-12-08-multi-site-3way.json"
    out_path.parent.mkdir(parents=True, exist_ok=True)

    payload = {
        "recorded_at": time.strftime("%Y-%m-%dT%H:%M:%S%z"),
        "sites": [{"name": n, "category": c, "url": u} for n, c, u in rec.SITES],
        "feather_rust_headless": bench_feather_rust_headless(),
        "chrome_windowed": bench_chrome_windowed(),
    }

    out_path.write_text(json.dumps(payload, indent=2), encoding="utf-8")
    print(f"\n[done] Saved multi-site benchmark -> {out_path}")


if __name__ == "__main__":
    main()
