#!/usr/bin/env python3
"""
Turns one round of tools/record-settings-demo.py into a side-by-side video.

All four settings play at once, lined up on the same step of the same session.
Opening the tabs and reading are sped up, and marked so on screen. Switching
back to a tab always plays in real time, because that is the part you can feel.
The memory figures move with the clip they belong to.

    python tools/render-settings-demo.py
    python tools/render-settings-demo.py --input target/settings-demo/settings.json --round 2
"""

from __future__ import annotations

import argparse
import importlib.util
import json
from pathlib import Path
import statistics
import subprocess

import cv2
import numpy as np
from PIL import Image, ImageDraw

ROOT = Path(__file__).resolve().parent.parent
_spec = importlib.util.spec_from_file_location("desktop_recorder", ROOT / "tools" / "record-desktop-30fps.py")
rec = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(rec)

RAW_DIR = ROOT / "target" / "settings-demo"
OUT_MP4 = ROOT / "docs" / "benchmarks" / "settings-demo.mp4"
OUT_GIF = ROOT / "docs" / "benchmarks" / "settings-demo-preview.gif"
ORDER = ("chrome", "live", "default", "saver")
TITLES = {
    "chrome": ("Chrome", "every tab stays loaded"),
    "live": ("Feather, keep all", "never freeze or unload"),
    "default": ("Feather, default", "freeze after 30 s"),
    "saver": ("Feather, max saving", "freeze 10 s, unload 30 s"),
}
OPEN_SECONDS, READ_SECONDS, CARD_SECONDS = 9.0, 9.0, 6.0
BEFORE_SWITCH, AFTER_SWITCH = 0.5, 4.3
CLIP_W, CLIP_H = 736, 460
HEADER, CELL_W, CELL_H = 88, 960, 496


def constant_rate(clip: Path) -> Path:
    """The screen grabber drops frames when busy. Fill the gaps by timestamp, so
    that a frame's number says when it was on screen."""
    even = clip.with_name(f"{clip.stem}-even.mp4")
    if not even.exists() or even.stat().st_mtime < clip.stat().st_mtime:
        subprocess.run(
            ["ffmpeg", "-v", "error", "-y", "-i", str(clip), "-vf", f"fps={rec.FPS}", "-c:v", "libx264", "-preset", "ultrafast", "-crf", "16", str(even)],
            check=True,
        )
    return even


class Pane:
    """One setting: its clip, its memory samples and when each step happened."""

    def __init__(self, name: str, number: int, result: dict) -> None:
        self.name = name
        self.result = result
        self.path = constant_rate(RAW_DIR / f"{name}-{number}.mp4")
        self.offset = self._clip_offset()
        self.clip = rec.FastClipReader(self.path, CLIP_W, CLIP_H)

    def _clip_offset(self) -> float:
        """Seconds to add to a recorded time to find it in the clip.

        ffmpeg starts a moment after the clock does, so look for the frame in
        which the tab strip changes and compare it with when the switch was made.
        """
        capture = cv2.VideoCapture(str(self.path))
        fps = capture.get(cv2.CAP_PROP_FPS)
        offsets = []
        for switch in self.result["switches"]:
            first = max(0, int((switch["at"] - 1.0) * fps))
            capture.set(cv2.CAP_PROP_POS_FRAMES, first)
            previous = None
            for index in range(first, first + int(2.0 * fps)):
                ok, frame = capture.read()
                if not ok:
                    break
                strip = cv2.cvtColor(frame[2:44], cv2.COLOR_BGR2GRAY).astype(np.int16)
                if previous is not None and np.mean(np.abs(strip - previous) > 6) > 0.02:
                    offsets.append(index / fps - switch["at"])
                    break
                previous = strip
        capture.release()
        if len(offsets) < 2 or max(offsets) - min(offsets) > 0.5:
            raise SystemExit(f"{self.path.name}: cannot line the clip up with its timings: {offsets}")
        return statistics.median(offsets)

    def memory(self, at: float) -> dict:
        """Median of the last second, so single samples do not flicker."""
        recent = [s for s in self.result["samples"] if at - 1.0 <= s["t"] <= at + 0.01]
        return rec.median_sample(recent or [rec.sample_at_time(self.result["samples"], at)])

    def recorded_time(self, kind: str, index: int, progress: float, into: float) -> float:
        opened, switches = self.result["marks"]["opened"], self.result["switches"]
        if kind == "open":
            return opened * progress
        if kind == "read":
            return opened + (switches[0]["at"] - BEFORE_SWITCH - opened) * progress
        return switches[index]["at"] - BEFORE_SWITCH + into


def timeline(panes: list[Pane]) -> list[dict]:
    opened = statistics.median(p.result["marks"]["opened"] for p in panes)
    reading = statistics.median(p.result["switches"][0]["at"] for p in panes) - opened
    steps = [
        {"kind": "open", "index": 0, "seconds": OPEN_SECONDS, "text": "Opening 10 live websites", "speed": f"{opened / OPEN_SECONDS:.0f}x speed"},
        {"kind": "read", "index": 0, "seconds": READ_SECONDS, "text": "Reading BBC News, 9 tabs in the background", "speed": f"{reading / READ_SECONDS:.0f}x speed"},
    ]
    for index, switch in enumerate(panes[0].result["switches"]):
        steps.append({"kind": "switch", "index": index, "seconds": BEFORE_SWITCH + AFTER_SWITCH, "text": f"Switching back to {switch['site']}", "speed": "real time"})
    return steps


def draw_header(draw: ImageDraw.ImageDraw, step: dict) -> None:
    draw.rectangle([0, 0, rec.W, HEADER], fill=rec.C_HEADER)
    draw.text((28, 12), step["text"], font=rec.font("bold", 34), fill=rec.C_TEXT)
    real_time = step["speed"] == "real time"
    colour = rec.C_FEATHER_LT if real_time else rec.C_CHROME_LT
    font = rec.font("bold", 24)
    width = int(draw.textlength(step["speed"], font=font)) + 36
    rec.draw_round_rect(draw, [rec.W - 28 - width, 20, rec.W - 28, 66], 12, outline=colour, width=2)
    draw.text((rec.W - 10 - width, 27), step["speed"], font=font, fill=colour)


def draw_pane(canvas: Image.Image, draw: ImageDraw.ImageDraw, slot: int, pane: Pane, step: dict, at: float, into: float) -> None:
    left, top = slot % 2 * CELL_W, HEADER + slot // 2 * CELL_H
    canvas.paste(pane.clip.frame_at_time(at + pane.offset), (left + 12, top + 18))
    colour = rec.C_CHROME_LT if pane.name == "chrome" else rec.C_FEATHER_LT
    x, y = left + CLIP_W + 26, top + 18
    title, detail = TITLES[pane.name]
    draw.text((x, y), title, font=rec.font("bold", 20), fill=colour)
    draw.text((x, y + 28), detail, font=rec.font("regular", 15), fill=rec.C_MUTED)
    memory = pane.memory(at)
    for row, (label, key) in enumerate((("In RAM now", "private_ws_mb"), ("Reserved in total", "private_commit_mb"))):
        base = y + 78 + row * 104
        draw.text((x, base), label, font=rec.font("regular", 16), fill=rec.C_MUTED)
        number = f"{memory[key]:,.0f}"
        draw.text((x, base + 18), number, font=rec.font("bold", 44), fill=rec.C_TEXT)
        after = x + draw.textlength(number, font=rec.font("bold", 44)) + 6
        draw.text((after, base + 42), "MiB", font=rec.font("regular", 18), fill=rec.C_MUTED)
    if step["kind"] == "switch":
        took = pane.result["switches"][step["index"]]["ms"]
        so_far = (into - BEFORE_SWITCH) * 1000
        if so_far >= 0:
            done = so_far >= took
            draw.text((x, y + 296), "Page back after" if done else "Coming back…", font=rec.font("regular", 16), fill=rec.C_MUTED)
            draw.text((x, y + 314), f"{(took if done else so_far) / 1000:.1f} s", font=rec.font("bold", 44), fill=rec.C_FEATHER_LT if done else rec.C_CHROME_LT)


def summary_card(report: dict) -> Image.Image:
    summary, method = report["summary"], report["method"]
    canvas = Image.new("RGB", (rec.W, rec.H), rec.C_BG)
    draw = ImageDraw.Draw(canvas)
    draw.text((100, 90), "Same 10 websites, same steps", font=rec.font("bold", 50), fill=rec.C_TEXT)
    draw.text((100, 160), f"Median of {method['rounds']} rounds, while reading one tab with nine in the background", font=rec.font("regular", 26), fill=rec.C_MUTED)
    columns = (100, 860, 1160, 1480)
    for x, text in zip(columns, ("", "In RAM", "Reserved", "Tab back after")):
        draw.text((x, 260), text, font=rec.font("semibold", 26), fill=rec.C_MUTED)
    for row, name in enumerate(ORDER):
        y, values = 330 + row * 130, summary[name]
        colour = rec.C_CHROME_LT if name == "chrome" else rec.C_FEATHER_LT
        draw.line([100, y - 22, rec.W - 100, y - 22], fill=rec.C_BORDER, width=1)
        draw.text((columns[0], y), TITLES[name][0], font=rec.font("bold", 38), fill=colour)
        draw.text((columns[0], y + 48), TITLES[name][1], font=rec.font("regular", 24), fill=rec.C_MUTED)
        cells = (
            f"{values['reading']['private_ws_mib']:,} MiB",
            f"{values['reading']['commit_mib']:,} MiB",
            f"{values['switch_ms_median'] / 1000:.1f} s",
        )
        for x, text in zip(columns[1:], cells):
            draw.text((x, y), text, font=rec.font("bold", 40), fill=rec.C_TEXT)
        draw.text((columns[3], y + 50), f"slowest {values['switch_ms_max'] / 1000:.1f} s", font=rec.font("regular", 24), fill=rec.C_MUTED)
    draw.text((100, 900), "Windows 11. No agent connected: Feather keeps every tab running while one is.", font=rec.font("regular", 24), fill=rec.C_MUTED)
    return canvas


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("--input", type=Path, default=RAW_DIR / "settings.json")
    parser.add_argument("--round", type=int, default=1)
    args = parser.parse_args()
    report = json.loads(args.input.read_text(encoding="utf-8"))
    panes = [Pane(name, args.round, report["rounds"][args.round - 1][name]) for name in ORDER]
    print("clip offsets:", {p.name: round(p.offset, 2) for p in panes})
    steps = timeline(panes)
    writer = rec.VideoPipeWriter(OUT_MP4, crf=24, maxrate="3200k")
    switch_slices, clock = [], 0.0
    for step in steps:
        frames = round(step["seconds"] * rec.FPS)
        if step["kind"] == "switch":
            switch_slices.append((clock + 0.2, clock + 3.0))
        for number in range(frames):
            into = number / rec.FPS
            canvas = Image.new("RGB", (rec.W, rec.H), rec.C_BG)
            draw = ImageDraw.Draw(canvas)
            draw_header(draw, step)
            for slot, pane in enumerate(panes):
                at = pane.recorded_time(step["kind"], step["index"], number / frames, into)
                draw_pane(canvas, draw, slot, pane, step, at, into)
            writer.write(canvas)
        clock += frames / rec.FPS
    card = summary_card(report)
    for _ in range(round(CARD_SECONDS * rec.FPS)):
        writer.write(card)
    writer.close()
    for pane in panes:
        pane.clip.close()
    total = clock + CARD_SECONDS
    print(f"{OUT_MP4.name}: {total:.1f} s, {OUT_MP4.stat().st_size / 1048576:.1f} MiB")
    rec.build_preview_gif(OUT_MP4, OUT_GIF, [(OPEN_SECONDS + 5.0, OPEN_SECONDS + 7.0), *switch_slices, (total - 3.0, total - 0.1)])


if __name__ == "__main__":
    main()
