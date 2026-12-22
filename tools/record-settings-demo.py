#!/usr/bin/env python3
"""
Records what each Feather memory setting feels like on Windows, on real websites.

Every setting gets the same scripted session in a real, visible window:
  1. open 10 live websites, scrolling two of them,
  2. read one page for a while, with the other nine in the background,
  3. switch back to four of those tabs.

It records the window at up to 30 fps, samples the memory of the whole process tree,
and times how long each tab takes to look finished after switching to it.
No DevTools client is connected, because Feather pauses recycling while one is.

Nothing here moves the mouse, and focus is handed back within milliseconds if a
test window takes it. A pass is thrown away and repeated if anything covers the
window. To keep the windows off your screen, pass the position of a second (or
virtual) display:

    python tools/record-settings-demo.py --origin 2560,0 --rounds 3
"""

from __future__ import annotations

import argparse
import ctypes
from ctypes import wintypes
import importlib.util
import json
from pathlib import Path
import platform
import shutil
import statistics
import subprocess
import tempfile
import threading
import time
import urllib.parse
import urllib.request

import cv2
import numpy as np
from PIL import ImageGrab

ROOT = Path(__file__).resolve().parent.parent
_spec = importlib.util.spec_from_file_location("desktop_recorder", ROOT / "tools" / "record-desktop-30fps.py")
rec = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(rec)
user32 = rec.user32

RAW_DIR = ROOT / "target" / "settings-demo"
CONTROL_PORT, CHROME_PORT = 19870, 19871
WINDOW = (1200, 750)
TOOLBAR_PX = 100
MAX_FOCUS_MS = 250
MAX_ATTEMPTS = 3
SITES = [
    ("DuckDuckGo", "https://duckduckgo.com/?q=rust+browser"),
    ("Wikipedia", "https://en.wikipedia.org/wiki/Rust_(programming_language)"),
    ("GitHub", "https://github.com/rust-lang/rust"),
    ("Python.org", "https://www.python.org/"),
    ("Rust", "https://www.rust-lang.org/"),
    ("Hacker News", "https://news.ycombinator.com/"),
    ("MDN", "https://developer.mozilla.org/en-US/docs/Web/CSS"),
    ("BBC News", "https://www.bbc.com/news"),
    ("YouTube", "https://www.youtube.com/results?search_query=rust"),
    ("LinkedIn", "https://www.linkedin.com/jobs/search?keywords=engineer"),
]
SCROLLED = (1, 6)
READING = 7
SWITCH_BACK = (1, 2, 8, 5)
SETTINGS = {
    "chrome": {"label": "Chrome", "config": None},
    "live": {
        "label": "Feather: keep every tab running",
        "config": {"suspend_after_secs": 0, "discard_after_secs": 0, "memory_budget_mb": 0},
    },
    "default": {
        "label": "Feather: default (freeze after 30 s)",
        "config": {"suspend_after_secs": 30, "discard_after_secs": 600, "memory_budget_mb": 1200},
    },
    "saver": {
        "label": "Feather: max saving (freeze 10 s, unload 30 s)",
        "config": {"suspend_after_secs": 10, "discard_after_secs": 30, "memory_budget_mb": 1200},
    },
}


class FocusGuard:
    """Hands keyboard focus straight back whenever a test window takes it."""

    def __init__(self) -> None:
        self.pids: set[int] = set()
        self.held_ms = 0.0
        self.takes = 0
        self.gave_up = False
        self._stop = threading.Event()
        self._thread = threading.Thread(target=self._watch, daemon=True)

    def __enter__(self) -> "FocusGuard":
        ctypes.windll.winmm.timeBeginPeriod(1)
        self._thread.start()
        return self

    def __exit__(self, *_: object) -> None:
        self._stop.set()
        self._thread.join()
        ctypes.windll.winmm.timeEndPeriod(1)

    def _watch(self) -> None:
        mine = ctypes.windll.kernel32.GetCurrentThreadId()
        user_window, last = user32.GetForegroundWindow(), time.perf_counter()
        while not self._stop.is_set():
            window, now = user32.GetForegroundWindow(), time.perf_counter()
            pid = wintypes.DWORD()
            thread = user32.GetWindowThreadProcessId(window, ctypes.byref(pid)) if window else 0
            if pid.value in self.pids:
                self.held_ms += (now - last) * 1000
                self.takes += 1
                # Sharing the test window's input state is what allows giving focus away.
                user32.AttachThreadInput(mine, thread, True)
                usable = user32.IsWindow(user_window) and user32.IsWindowVisible(user_window)
                user32.SetForegroundWindow(user_window if usable else user32.GetShellWindow())
                user32.AttachThreadInput(mine, thread, False)
            elif window:
                user_window = window
            if self.held_ms > MAX_FOCUS_MS:
                # Better no recording than someone's typing going to the wrong window.
                for held in self.pids:
                    rec.kill_browser_completely(held)
                self.gave_up = True
                return
            last = now
            time.sleep(0.002)


def http(method: str, url: str) -> dict | list | None:
    with urllib.request.urlopen(urllib.request.Request(url, method=method), timeout=20) as reply:
        body = reply.read().decode("utf-8", errors="replace")
    try:
        return json.loads(body)
    except ValueError:
        return None


def launch_without_focus(command: list[str]) -> int:
    """Starts a program through WMI and returns its process id.

    Windows lets a program take keyboard focus if the active program started it.
    WMI is never the active program, so windows started this way open behind.
    """
    line = subprocess.list2cmdline(command).replace("'", "''")
    script = (
        "$show = New-CimInstance -ClassName Win32_ProcessStartup -ClientOnly -Property @{ShowWindow=[uint16]4};"
        f"(Invoke-CimMethod Win32_Process Create -Arguments @{{CommandLine='{line}'; ProcessStartupInformation=$show}}).ProcessId"
    )
    shell = subprocess.run(["powershell", "-NoProfile", "-Command", script], capture_output=True, text=True, check=True)
    return int(shell.stdout.strip())


class ScreenWatch:
    """Notes any time the test window is not what the screen shows, such as after Win+D."""

    def __init__(self, hwnd: int, rect: tuple[int, int, int, int]) -> None:
        left, top, width, height = rect
        self.hwnd = hwnd
        self.points = [(left + width * fx // 4, top + height * fy // 4) for fx in (1, 2, 3) for fy in (1, 2, 3)]
        self.hidden_seconds = 0.0
        self._stop = threading.Event()
        self._thread = threading.Thread(target=self._watch, daemon=True)
        self._thread.start()

    def _on_screen(self) -> bool:
        root = 2  # GA_ROOT
        return all(user32.GetAncestor(user32.WindowFromPoint(wintypes.POINT(x, y)), root) == self.hwnd for x, y in self.points)

    def _watch(self) -> None:
        while not self._stop.wait(0.05):
            if not self._on_screen():
                self.hidden_seconds += 0.05

    def stop(self) -> float:
        self._stop.set()
        self._thread.join()
        return round(self.hidden_seconds, 2)


class Browser:
    """One browser window, driven only through plain HTTP so no debugger is attached."""

    def __init__(self, setting: str, origin: tuple[int, int], guard: FocusGuard) -> None:
        self.guard = guard
        self.config = SETTINGS[setting]["config"]
        self.origin = origin
        self.profile = Path(tempfile.mkdtemp(prefix="feather-settings-"))
        self.chrome_tabs: list[str] = []
        self.pid = 0
        self.hwnd = 0
        self.rect = (0, 0, 0, 0)

    def start(self) -> None:
        (x, y), (w, h) = self.origin, WINDOW
        if self.config is None:
            command = [
                str(rec.CHROME_EXE), f"--user-data-dir={self.profile}", "--no-first-run",
                "--no-default-browser-check", "--disable-background-networking", "--disable-sync",
                "--disable-extensions", f"--remote-debugging-port={CHROME_PORT}",
                f"--window-position={x},{y}", f"--window-size={w},{h}", "about:blank",
            ]
            ready = f"http://127.0.0.1:{CHROME_PORT}/json/version"
        else:
            config = {"restore_session": False, "remote_debugging_port": 0, **self.config}
            (self.profile / "config.json").write_text(json.dumps(config), encoding="utf-8")
            place = {"x": x, "y": y, "width": w, "height": h, "maximized": False}
            (self.profile / "window.json").write_text(json.dumps(place), encoding="utf-8")
            command = [str(rec.FEATHER_EXE), "--data-dir", str(self.profile), "--control-port", str(CONTROL_PORT)]
            ready = f"http://127.0.0.1:{CONTROL_PORT}/state"
        self.pid = launch_without_focus(command)
        self.guard.pids.add(self.pid)
        for attempt in range(150):
            try:
                http("GET", ready)
                break
            except OSError:
                if attempt == 149:
                    raise
                time.sleep(0.1)
        self.hwnd = rec.find_main_hwnd_for_pid(self.pid)
        # Keeps Windows from choosing this window when the user closes another one.
        style, ws_ex_noactivate = -20, 0x08000000
        user32.SetWindowLongW(self.hwnd, style, user32.GetWindowLongW(self.hwnd, style) | ws_ex_noactivate)
        no_activate, no_zorder = 0x0010, 0x0004
        user32.SetWindowPos(self.hwnd, 0, x, y, w, h, no_activate | no_zorder)
        time.sleep(0.3)
        bounds = rec.RECT()
        rec.dwmapi.DwmGetWindowAttribute(self.hwnd, rec.DWMWA_EXTENDED_FRAME_BOUNDS, ctypes.byref(bounds), ctypes.sizeof(bounds))
        self.rect = (bounds.left, bounds.top, (bounds.right - bounds.left) & ~1, (bounds.bottom - bounds.top) & ~1)

    def open(self, url: str) -> None:
        if self.config is None:
            tab = http("PUT", f"http://127.0.0.1:{CHROME_PORT}/json/new?{urllib.parse.quote(url, safe='')}")
            self.chrome_tabs.append(tab["id"])
            self.select(len(self.chrome_tabs) - 1)
        else:
            http("POST", f"http://127.0.0.1:{CONTROL_PORT}/open?url={urllib.parse.quote(url, safe='')}")

    def select(self, index: int) -> None:
        if self.config is None:
            http("GET", f"http://127.0.0.1:{CHROME_PORT}/json/activate/{self.chrome_tabs[index]}")
        else:
            http("POST", f"http://127.0.0.1:{CONTROL_PORT}/select?index={index + self.first_tab}")

    first_tab = 0

    def find_first_tab(self) -> None:
        """Feather may keep its start page as tab 0; the sites come after it."""
        if self.config is not None:
            state = http("GET", f"http://127.0.0.1:{CONTROL_PORT}/state")
            self.first_tab = len(state["tabs"]) - len(SITES) if isinstance(state.get("tabs"), list) else state["tab_count"] - len(SITES)

    def scroll(self, notches: int, seconds: float) -> None:
        left, top, width, height = self.rect
        x, y = left + width // 2, top + height * 2 // 3
        point = wintypes.LPARAM((y & 0xFFFF) << 16 | (x & 0xFFFF))
        target = user32.WindowFromPoint(wintypes.POINT(x, y))
        for _ in range(notches):
            user32.PostMessageW(target, 0x020A, wintypes.WPARAM((-60 & 0xFFFF) << 16), point)
            time.sleep(seconds / notches)

    def stop(self) -> None:
        rec.kill_browser_completely(self.pid or None, self.profile)
        time.sleep(1.0)
        shutil.rmtree(self.profile, ignore_errors=True)


def look(rect: tuple[int, int, int, int]) -> np.ndarray:
    left, top, width, height = rect
    shot = ImageGrab.grab((left, top + TOOLBAR_PX, left + width - 20, top + height), all_screens=True)
    return cv2.resize(cv2.cvtColor(np.asarray(shot), cv2.COLOR_RGB2GRAY), (240, 130), interpolation=cv2.INTER_AREA)


def time_switch(browser: Browser, index: int, watch_seconds: float) -> int:
    """Milliseconds from asking for a tab until it looks the way it does once settled."""
    frames: list[tuple[float, np.ndarray]] = []
    started = time.perf_counter()
    switcher = threading.Thread(target=browser.select, args=(index,))
    switcher.start()
    while (now := time.perf_counter() - started) < watch_seconds:
        frames.append((now, look(browser.rect)))
    switcher.join()
    settled = frames[-1][1].astype(np.int16)
    done = 0.0
    for at, frame in frames:
        # Under 5% of the picture still differing (a playing ad, say) counts as finished.
        if np.mean(np.abs(frame.astype(np.int16) - settled) > 24) > 0.05:
            done = at
    return round(next((at for at, _ in frames if at > done), watch_seconds) * 1000)


def run_pass(setting: str, origin: tuple[int, int], guard: FocusGuard, video: Path, reading_seconds: float) -> dict:
    browser = Browser(setting, origin, guard)
    recorder = watch = None
    marks: dict[str, float] = {}
    try:
        browser.start()
        recorder = rec.GdiGrabRecorder(browser.rect, video, browser.pid, browser.profile)
        recorder.start()
        watch = ScreenWatch(browser.hwnd, browser.rect)
        for index, (_, url) in enumerate(SITES):
            browser.open(url)
            time.sleep(1.8)
            if index in SCROLLED:
                browser.scroll(8, 1.0)
            else:
                time.sleep(0.7)
        browser.find_first_tab()
        marks["opened"] = recorder.elapsed()
        browser.select(READING)
        reading_until = time.perf_counter() + reading_seconds
        while time.perf_counter() < reading_until:
            browser.scroll(4, 1.6)
            time.sleep(1.4)
        marks["read"] = recorder.elapsed()
        switches = []
        for index in SWITCH_BACK:
            at = recorder.elapsed()
            took = time_switch(browser, index, 4.0)
            switches.append({"site": SITES[index][0], "at": at, "ms": took})
            browser.scroll(6, 1.0)
        marks["end"] = recorder.elapsed()
    finally:
        hidden = watch.stop() if watch is not None else 0.0
        if recorder is not None:
            samples, _ = recorder.stop()
        browser.stop()

    def memory(start: float, end: float) -> dict:
        window = [s for s in samples if start <= s["t"] <= end]
        middle = lambda key: round(statistics.median(s[key] for s in window))
        return {"private_ws_mib": middle("private_ws_mb"), "commit_mib": middle("private_commit_mb"), "procs": middle("procs")}

    return {
        "all_open": memory(marks["opened"] - 1.5, marks["opened"]),
        "reading": memory(marks["read"] - 8, marks["read"]),
        "switches": switches,
        "hidden_seconds": hidden,
        "marks": marks,
        "samples": [{k: s[k] for k in ("t", "private_ws_mb", "private_commit_mb", "procs")} for s in samples],
    }


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--origin", default="0,0", help="screen position of the test window, as x,y")
    parser.add_argument("--rounds", type=int, default=3)
    parser.add_argument("--only", choices=SETTINGS, action="append")
    parser.add_argument("--reading-seconds", type=float, default=38)
    parser.add_argument("--out", type=Path, default=RAW_DIR / "settings.json")
    args = parser.parse_args()
    x, y = (int(v) for v in args.origin.split(","))
    names = args.only or list(SETTINGS)
    RAW_DIR.mkdir(parents=True, exist_ok=True)
    rounds: list[dict] = []
    with FocusGuard() as guard:
        for number in range(args.rounds):
            results = {}
            for name in names[number % len(names):] + names[: number % len(names)]:
                for attempt in range(1, MAX_ATTEMPTS + 1):
                    result = run_pass(name, (x, y), guard, RAW_DIR / f"{name}-{number + 1}.mp4", args.reading_seconds)
                    if guard.gave_up or result["hidden_seconds"] == 0:
                        break
                    print(f"round {number + 1} {name}: window was covered for {result['hidden_seconds']} s, attempt {attempt} thrown away", flush=True)
                else:
                    raise SystemExit("stopped: something keeps covering the test window")
                if guard.gave_up:
                    raise SystemExit("stopped: a test window would not give keyboard focus back")
                results[name] = result
                brief = {k: v for k, v in result.items() if k != "samples"}
                print(f"round {number + 1} {name}: {json.dumps(brief)}", flush=True)
            rounds.append(results)
    print(f"test windows held focus for {guard.held_ms:.0f} ms in total ({guard.takes} times)")
    summary = {}
    for name in names:
        passes = [r[name] for r in rounds]
        times = [s["ms"] for p in passes for s in p["switches"]]
        summary[name] = {
            "label": SETTINGS[name]["label"],
            **{phase: {k: round(statistics.median(p[phase][k] for p in passes)) for k in passes[0][phase]} for phase in ("all_open", "reading")},
            "switch_ms_median": round(statistics.median(times)),
            "switch_ms_max": max(times),
        }
    print(json.dumps(summary, indent=1))
    report = {
        "recorded_at": time.strftime("%Y-%m-%dT%H:%M:%S%z"),
        "environment": {"os": platform.platform(), "window": WINDOW, "chrome": str(rec.CHROME_EXE.name)},
        "method": {"sites": SITES, "rounds": args.rounds, "reading_seconds": args.reading_seconds, "settings": SETTINGS},
        "summary": summary,
        "rounds": rounds,
    }
    args.out.write_text(json.dumps(report, indent=1) + "\n", encoding="utf-8")


if __name__ == "__main__":
    main()
