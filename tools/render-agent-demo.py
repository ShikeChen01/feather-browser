#!/usr/bin/env python3
"""
Turns a session saved by tools/record-agent-demo.mjs into a video.

Left: the agent's page. Right: the MCP calls from the session log, with the
arguments sent, the time each took and the first lines of its reply that are not
page headers or local paths. Nothing on screen
is written by hand except the headings, and playback is in real time.

    python tools/render-agent-demo.py [session folder]
"""

from __future__ import annotations

import importlib.util
import json
from pathlib import Path
import sys

from PIL import Image, ImageDraw

ROOT = Path(__file__).resolve().parent.parent
_spec = importlib.util.spec_from_file_location("desktop_recorder", ROOT / "tools" / "record-desktop-30fps.py")
rec = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(rec)

OUT_MP4 = ROOT / "docs" / "benchmarks" / "agent-session.mp4"
OUT_GIF = ROOT / "docs" / "benchmarks" / "agent-session-preview.gif"
HEADER = 92
PAGE_W, PAGE_H = 1220, 801
LOG_X, LOG_W, LOG_TOP = 1290, 602, HEADER + 24
TAIL_SECONDS = 2.5
SKIPPED = ("Page:", "URL:", "Tab t", "Showing ", "Executable:", "Profile:", "CDP endpoint:")


def clip(draw: ImageDraw.ImageDraw, text: str, font, width: int) -> str:
    if draw.textlength(text, font=font) <= width:
        return text
    while text and draw.textlength(text + "…", font=font) > width:
        text = text[:-1]
    return text + "…"


def reply_lines(call: dict, count: int = 2) -> list[str]:
    """The first lines that say something new. Local paths and the page header,
    which most replies repeat, are left out."""
    lines = [" ".join(line.split()) for line in call["reply"].splitlines()]
    return [line for line in lines if line and not line.startswith(SKIPPED)][:count]


def draw_log(draw: ImageDraw.ImageDraw, calls: list[dict], now: float) -> None:
    mono, bold, small = rec.font("mono", 17), rec.font("mono_bold", 19), rec.font("mono", 15)
    row_height, rows = 112, (rec.H - LOG_TOP - 20) // 112
    begun = [c for c in calls if c["at"] <= now]
    for row, call in enumerate(begun[-rows:]):
        y = LOG_TOP + row * row_height
        done = now >= call["at"] + call["ms"]
        latest = call is begun[-1]
        rec.draw_round_rect(draw, [LOG_X, y, LOG_X + LOG_W, y + row_height - 10], 10, fill=rec.C_CARD_ALT if latest else rec.C_CARD, outline=rec.C_FEATHER if latest else rec.C_BORDER)
        draw.text((LOG_X + 14, y + 8), call["tool"], font=bold, fill=rec.C_FEATHER_LT)
        took = f"{call['ms']:,} ms" if done else "running"
        draw.text((LOG_X + LOG_W - 14 - draw.textlength(took, font=mono), y + 10), took, font=mono, fill=rec.C_TEXT if done else rec.C_CHROME_LT)
        arguments = json.dumps(call["args"], ensure_ascii=False)
        draw.text((LOG_X + 14, y + 34), clip(draw, arguments, mono, LOG_W - 28), font=mono, fill=rec.C_SKY_LT)
        for line, text in enumerate(reply_lines(call) if done else []):
            draw.text((LOG_X + 14, y + 58 + line * 19), clip(draw, text, small, LOG_W - 28), font=small, fill=rec.C_MUTED)


def main() -> None:
    folder = Path(sys.argv[1]) if len(sys.argv) > 1 else ROOT / "target" / "agent-demo"
    session = json.loads((folder / "session.json").read_text(encoding="utf-8"))
    calls, frames = session["calls"], session["frames"]
    # Skip the two set-up calls made before the page was being watched.
    begin = next(c["at"] for c in calls if c["args"].get("url", "").startswith("http")) - 500
    end = max(c["at"] + c["ms"] for c in calls) + TAIL_SECONDS * 1000
    shown_calls = [c for c in calls if c["at"] >= begin]
    pages: dict[str, Image.Image] = {}

    def page_at(now: float, tab: int) -> Image.Image | None:
        seen = [f for f in frames if f["at"] <= now and f["tab"] == tab]
        if not seen:
            return None
        name = seen[-1]["file"]
        if name not in pages:
            pages.clear()
            pages[name] = Image.open(folder / "frames" / name).convert("RGB").resize((PAGE_W, PAGE_H), Image.LANCZOS)
        return pages[name]

    system = "Linux" if session["platform"].startswith("Linux") else session["platform"].split()[0].replace("Windows_NT", "Windows")
    writer = rec.VideoPipeWriter(OUT_MP4, crf=23, maxrate="3000k")
    total = int((end - begin) / 1000 * rec.FPS)
    for number in range(total):
        now = begin + number * 1000 / rec.FPS
        canvas = Image.new("RGB", (rec.W, rec.H), rec.C_BG)
        draw = ImageDraw.Draw(canvas)
        draw.rectangle([0, 0, rec.W, HEADER], fill=rec.C_HEADER)
        draw.text((28, 12), "An MCP session on live websites", font=rec.font("bold", 32), fill=rec.C_TEXT)
        note = f"Headless Feather on {system}. Real time, with a {session['pause_ms'] / 1000:.1f} s pause after each call."
        draw.text((28, 54), note, font=rec.font("regular", 20), fill=rec.C_MUTED)
        begun = [c for c in calls if c["at"] <= now]
        tab = begun[-1]["tab"] if begun else 0
        page = page_at(now, tab)
        x, y = 34, HEADER + 74
        draw.text((x, HEADER + 34), f"Tab {tab + 1}", font=rec.font("semibold", 22), fill=rec.C_MUTED)
        draw.rectangle([x - 1, y - 1, x + PAGE_W, y + PAGE_H], outline=rec.C_BORDER, fill=(255, 255, 255))
        if page is not None:
            canvas.paste(page, (x, y))
        draw_log(draw, shown_calls, now)
        writer.write(canvas)
    writer.close()
    length = total / rec.FPS
    print(f"{OUT_MP4.name}: {length:.1f} s, {OUT_MP4.stat().st_size / 1048576:.1f} MiB")
    slices = [(length * part, length * part + 2.6) for part in (0.02, 0.17, 0.38, 0.55, 0.76)] + [(length - 2.5, length - 0.1)]
    rec.build_preview_gif(OUT_MP4, OUT_GIF, slices)


if __name__ == "__main__":
    main()
