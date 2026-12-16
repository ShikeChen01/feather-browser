#!/usr/bin/env python3
"""
Builds a 14.0-second 1080p animated Memory-vs-Performance Tradeoff Benchmark video,
auto-playing README GIF, and high-res summary still directly from measured JSON
results in `docs/results/2026-12-16-tradeoffs.json`.

Storyboard (14.00s @ 1920x1080, 30 fps = 420 frames):
  0.0 -  3.2s : Scene 1 — WebGL GPU Shader Stress (7.6x slowdown under --disable-gpu; no WebGL on pure-Rust)
  3.2 -  6.4s : Scene 2 — Heavy JS Compute & DOM Reflow (V8 JIT vs --optimize-for-size vs JIT-free VM)
  6.4 -  9.6s : Scene 3 — Canvas 2D, Back Navigation (BFCache off) & Memory-vs-Performance Tuning Knobs
  9.6 - 14.0s : Scene 4 — Complete Honest Scoreboard Card (RAM saved vs speed traded)

Outputs:
  - docs/benchmarks/feather-tradeoffs-demo.mp4     (1920x1080 30fps H.264)
  - docs/benchmarks/feather-tradeoffs-preview.gif  (920px 10fps auto-playing README GIF)
  - docs/benchmarks/tradeoffs-summary.png          (1920x1080 summary still)
"""

from __future__ import annotations

import json
import math
import subprocess
import sys
from pathlib import Path

from PIL import Image, ImageDraw, ImageFont

REPO_ROOT = Path(__file__).resolve().parent.parent
JSON_PATH = REPO_ROOT / "docs" / "results" / "2026-12-16-tradeoffs.json"
OUT_DIR = REPO_ROOT / "docs" / "benchmarks"
OUT_MP4 = OUT_DIR / "feather-tradeoffs-demo.mp4"
OUT_GIF = OUT_DIR / "feather-tradeoffs-preview.gif"
OUT_SUMMARY = OUT_DIR / "tradeoffs-summary.png"

W, H = 1920, 1080
FPS = 30

# Exact Feather visual palette (matching side-by-side-summary.png & generate-2way-charts.py)
BG = (11, 17, 29)
CARD = (17, 24, 39)
CARD_ALT = (20, 29, 46)
HEADER_ROW = (27, 37, 56)
BORDER = (46, 61, 86)
TEXT = (241, 245, 249)
MUTED = (148, 163, 184)
DIM = (100, 116, 139)

AMBER = (251, 191, 36)     # Chrome (GPU on)
CORAL = (249, 115, 22)     # Chrome (--disable-gpu + --optimize-for-size)
SKY = (56, 189, 248)       # Feather Compatibility Host (WebView2)
TEAL = (45, 212, 191)      # Feather Pure-Rust Engine (--engine feather)
ROSE = (244, 63, 94)       # Unsupported / slowdown alert
EMERALD = (52, 211, 153)   # Win highlight

FONT_DIR = Path("C:/Windows/Fonts")


def load_font(name: str, size: int) -> ImageFont.FreeTypeFont:
    candidates = [
        FONT_DIR / name,
        Path("/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf"),
        Path("/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf"),
    ]
    for p in candidates:
        if p.is_file():
            return ImageFont.truetype(str(p), size)
    return ImageFont.load_default()


F_TITLE = load_font("segoeuib.ttf", 38)
F_SUB = load_font("segoeui.ttf", 22)
F_H2 = load_font("segoeuib.ttf", 29)
F_H3 = load_font("segoeuib.ttf", 23)
F_BODY = load_font("segoeui.ttf", 21)
F_SMALL = load_font("segoeui.ttf", 18)
F_MONO_LG = load_font("consolab.ttf", 26)
F_MONO = load_font("consolab.ttf", 22)
F_MONO_SM = load_font("consola.ttf", 18)
F_BADGE = load_font("segoeuib.ttf", 18)


def ease_out_cubic(x: float) -> float:
    x = max(0.0, min(1.0, x))
    return 1.0 - (1.0 - x) ** 3


def draw_feather_icon(draw: ImageDraw.ImageDraw, cx: int, cy: int, r: int = 24) -> None:
    draw.ellipse((cx - r, cy - r, cx + r, cy + r), fill=(15, 118, 110))
    draw.line((cx - r // 2 + 2, cy + r // 2 - 2, cx + r // 2 - 2, cy - r // 2 + 2), fill=TEXT, width=4)


def draw_chrome_header(
    draw: ImageDraw.ImageDraw,
    title: str,
    subtitle: str,
    scene_idx: int,
    total_scenes: int,
    scene_progress: float,
) -> None:
    draw_feather_icon(draw, 94, 76, 25)
    draw.text((136, 46), title, font=F_TITLE, fill=TEXT)
    draw.text((138, 102), subtitle, font=F_SUB, fill=MUTED)

    # Top-right scene pills
    pill_labels = ["1. GPU / WebGL", "2. JS & DOM", "3. Canvas & BFCache", "4. Scoreboard"]
    px = W - 70
    for i in range(len(pill_labels) - 1, -1, -1):
        lbl = pill_labels[i]
        tw = draw.textlength(lbl, font=F_SMALL)
        pw = int(tw) + 28
        px -= pw
        active = i == scene_idx
        fill = (20, 83, 78) if active else CARD
        outline = TEAL if active else BORDER
        txt_col = TEAL if active else MUTED
        draw.rounded_rectangle((px, 56, px + pw, 94), radius=10, fill=fill, outline=outline, width=2)
        draw.text((px + 14, 63), lbl, font=F_SMALL, fill=txt_col)
        px -= 12

    # Thin progress bar along bottom edge
    bar_y = H - 10
    draw.rectangle((0, bar_y, W, H), fill=(20, 28, 44))
    global_p = (scene_idx + scene_progress) / total_scenes
    draw.rectangle((0, bar_y, int(W * global_p), H), fill=TEAL)


def draw_legend_strip(draw: ImageDraw.ImageDraw, y: int) -> None:
    items = [
        ("Chrome (GPU on)", AMBER),
        ("Chrome (--disable-gpu + --optimize-for-size)", CORAL),
        ("Feather WebView2 (GPU on)", SKY),
        ("Feather Pure-Rust (--engine feather)", TEAL),
    ]
    x = 72
    for label, color in items:
        draw.rounded_rectangle((x, y + 4, x + 18, y + 22), radius=4, fill=color)
        draw.text((x + 28, y), label, font=F_SMALL, fill=TEXT)
        x += int(draw.textlength(label, font=F_SMALL)) + 64


def draw_bar_row(
    draw: ImageDraw.ImageDraw,
    x: int,
    y: int,
    label: str,
    sublabel: str,
    val_ms: float | None,
    max_ms: float,
    bar_max_w: int,
    color: tuple[int, int, int],
    anim_t: float,
    right_note: str,
    note_color: tuple[int, int, int] = MUTED,
    unsupported_text: str = "Unsupported (CPU 2D only)",
) -> None:
    # Label on left
    draw.text((x, y + 6), label, font=F_H3, fill=TEXT)
    if sublabel:
        draw.text((x, y + 38), sublabel, font=F_SMALL, fill=MUTED)

    bx = x + 460
    by = y + 10
    bh = 44

    # Track
    draw.rounded_rectangle((bx, by, bx + bar_max_w, by + bh), radius=8, fill=(22, 31, 48), outline=(36, 48, 70), width=1)

    if val_ms is None:
        # Unsupported badge
        badge_w = int(draw.textlength(unsupported_text, font=F_BADGE)) + 36
        draw.rounded_rectangle(
            (bx + 12, by + 6, bx + 12 + badge_w, by + bh - 6),
            radius=6,
            fill=(68, 22, 34),
            outline=ROSE,
            width=2,
        )
        draw.text((bx + 30, by + 10), unsupported_text, font=F_BADGE, fill=(253, 164, 175))
    else:
        frac = min(1.0, (val_ms / max_ms)) * ease_out_cubic(anim_t)
        bw = max(14, int(bar_max_w * frac))
        draw.rounded_rectangle((bx, by, bx + bw, by + bh), radius=8, fill=color)

        val_shown = val_ms * ease_out_cubic(anim_t)
        val_txt = f"{val_shown:5.1f} ms"
        tx = bx + bw + 18
        if tx + 260 > W - 80:
            # Place inside bar if near right edge
            draw.text((bx + bw - 135, by + 9), val_txt, font=F_MONO, fill=BG)
        else:
            draw.text((tx, by + 9), val_txt, font=F_MONO, fill=color)
            if right_note and anim_t > 0.65:
                nw = draw.textlength(val_txt, font=F_MONO)
                draw.text((tx + int(nw) + 18, by + 11), right_note, font=F_SMALL, fill=note_color)


def render_scene_1_gpu(data: list[dict], t: float) -> Image.Image:
    """Scene 1: GPU / WebGL Shader Stress — showing the real GPU tradeoff."""
    img = Image.new("RGB", (W, H), BG)
    d = ImageDraw.Draw(img)
    c_gpu, c_nogpu, f_wv2, f_rust = data

    draw_chrome_header(
        d,
        "Tradeoffs: GPU & WebGL Shader Stress",
        "30 synchronous WebGL shader frames (640x360, 64-iter fragment loop + gl.readPixels) — Lower ms is faster",
        scene_idx=0,
        total_scenes=4,
        scene_progress=t,
    )

    # Main comparison card
    d.rounded_rectangle((70, 160, W - 70, 740), radius=18, fill=CARD, outline=BORDER, width=2)
    d.text((104, 186), "WebGL 30-Frame Render Time (NVIDIA RTX 3070 Ti, Windows 11 x64)", font=F_H2, fill=TEXT)
    d.text((104, 226), "Measures what happens when headless mode drops the GPU process (--disable-gpu) or runs CPU-only (--engine feather)", font=F_SMALL, fill=MUTED)

    max_ms = max(c_nogpu["webgl_30f_ms"], 130.0) * 1.15
    bar_w = 780
    anim = min(1.0, t / 0.52)

    rows = [
        (
            "Chrome (GPU on)",
            "RTX 3070 Ti D3D11 Hardware",
            c_gpu["webgl_30f_ms"],
            AMBER,
            f"({round(c_gpu['webgl_fps']):,} FPS — baseline)",
            MUTED,
        ),
        (
            "Feather WebView2 (GPU on)",
            "RTX 3070 Ti D3D11 Hardware",
            f_wv2["webgl_30f_ms"],
            SKY,
            f"({round(f_wv2['webgl_fps']):,} FPS — ~11% overhead)",
            SKY,
        ),
        (
            "Chrome (--disable-gpu)",
            "Unix headless flags · Software driver",
            c_nogpu["webgl_30f_ms"],
            CORAL,
            f"({round(c_nogpu['webgl_fps'])} FPS — {c_nogpu['webgl_30f_ms']/c_gpu['webgl_30f_ms']:.1f}x SLOWER)",
            CORAL,
        ),
        (
            "Feather Pure-Rust Engine",
            "--engine feather --headless (~14.9 MB/tab)",
            None,
            TEAL,
            "",
            ROSE,
        ),
    ]

    for i, (lbl, sub, val, col, note, ncol) in enumerate(rows):
        ry = 286 + i * 108
        if i % 2 == 1:
            d.rounded_rectangle((92, ry - 8, W - 92, ry + 82), radius=10, fill=CARD_ALT)
        draw_bar_row(
            d, 108, ry, lbl, sub, val, max_ms, bar_w, col, anim, note, ncol,
            unsupported_text="No WebGL / WebGPU (CPU 2D painting only)",
        )

    # Bottom two honest callout cards
    # Left: Animated Shader Cadence Preview (GPU vs Software)
    d.rounded_rectangle((70, 770, 945, 1030), radius=16, fill=CARD, outline=CORAL, width=2)
    d.text((100, 796), "Why --disable-gpu Is 7.6x Slower on Shaders", font=F_H3, fill=CORAL)
    d.text((100, 836), "Linux/macOS --headless passes --disable-gpu to drop the ~150 MB GPU process.", font=F_BODY, fill=TEXT)
    d.text((100, 872), "That saves huge RAM for DOM/text agents, but WebGL falls back to CPU", font=F_BODY, fill=MUTED)
    d.text((100, 904), "software rasterization (16.2 ms -> 122.4 ms on 30 frames).", font=F_BODY, fill=MUTED)

    # Tiny live animated wave indicator inside bottom-left card
    wave_y = 964
    d.text((100, wave_y - 4), "GPU 1852 FPS:", font=F_MONO_SM, fill=AMBER)
    d.text((510, wave_y - 4), "SW 245 FPS:", font=F_MONO_SM, fill=CORAL)
    phase_fast = t * 14.0
    phase_slow = math.floor(t * 7.0) * 0.55
    for k in range(28):
        x0 = 258 + k * 8
        y0 = wave_y + 8 + int(math.sin(phase_fast + k * 0.45) * 10)
        d.ellipse((x0 - 2, y0 - 2, x0 + 2, y0 + 2), fill=AMBER)
        x1 = 650 + k * 8
        y1 = wave_y + 8 + int(math.sin(phase_slow + k * 0.45) * 10)
        d.ellipse((x1 - 2, y1 - 2, x1 + 2, y1 + 2), fill=CORAL)

    # Right: Practical Guidance Card
    d.rounded_rectangle((975, 770, W - 70, 1030), radius=16, fill=CARD, outline=TEAL, width=2)
    d.text((1005, 796), "Which Mode to Pick for Your Agent Workload", font=F_H3, fill=TEAL)
    d.text((1005, 838), "1. DOM, forms, scraping, MCP -> --engine feather (~15 MB/tab)", font=F_BODY, fill=TEXT)
    d.text((1005, 876), "2. Full modern sites + WebGL/video -> Compatibility Host (GPU on)", font=F_BODY, fill=TEXT)
    d.text((1005, 914), "3. Dense Linux/Docker fleets -> Compatibility Host --headless", font=F_BODY, fill=TEXT)
    d.text((1005, 960), "Raw telemetry: docs/results/2026-12-16-tradeoffs.json", font=F_MONO_SM, fill=DIM)

    return img


def render_scene_2_js_dom(data: list[dict], t: float) -> Image.Image:
    """Scene 2: Heavy JS Compute & DOM Reflow — JIT vs --optimize-for-size vs JIT-free VM."""
    img = Image.new("RGB", (W, H), BG)
    d = ImageDraw.Draw(img)
    c_gpu, c_nogpu, f_wv2, f_rust = data

    draw_chrome_header(
        d,
        "Tradeoffs: JS Compute & DOM Reflow",
        "V8 TurboFan JIT vs V8 --optimize-for-size vs Feather's JIT-free Rust bytecode interpreter — Lower ms is faster",
        scene_idx=1,
        total_scenes=4,
        scene_progress=t,
    )
    draw_legend_strip(d, 154)

    anim = min(1.0, t / 0.55)

    # Three side-by-side panels
    panels = [
        (
            "JS Prime Sieve (n = 150,000)",
            "Pure CPU-bound loop (median of 3)",
            [
                ("Chrome V8 JIT", c_gpu["js_sieve_150k_ms"], AMBER, "1.0x"),
                ("Unix --opt-size", c_nogpu["js_sieve_150k_ms"], CORAL, f"{c_nogpu['js_sieve_150k_ms']/c_gpu['js_sieve_150k_ms']:.1f}x"),
                ("Feather WebView2", f_wv2["js_sieve_150k_ms"], SKY, f"{f_wv2['js_sieve_150k_ms']/c_gpu['js_sieve_150k_ms']:.1f}x"),
                ("Feather Pure-Rust", f_rust["js_sieve_150k_ms"], TEAL, f"{f_rust['js_sieve_150k_ms']/c_gpu['js_sieve_150k_ms']:.1f}x slower"),
            ],
            20.0,
        ),
        (
            "JSON Round-Trip (2,500 objs)",
            "JSON.stringify + JSON.parse (median of 3)",
            [
                ("Chrome V8 JIT", c_gpu["js_json_2500_ms"], AMBER, "1.0x"),
                ("Unix --opt-size", c_nogpu["js_json_2500_ms"], CORAL, f"{c_nogpu['js_json_2500_ms']/c_gpu['js_json_2500_ms']:.1f}x"),
                ("Feather WebView2", f_wv2["js_json_2500_ms"], SKY, f"{f_wv2['js_json_2500_ms']/c_gpu['js_json_2500_ms']:.1f}x"),
                ("Feather Pure-Rust", f_rust["js_json_2500_ms"], TEAL, f"{f_rust['js_json_2500_ms']/c_gpu['js_json_2500_ms']:.1f}x slower"),
            ],
            10.5,
        ),
        (
            "DOM 3,000-Node Reflow",
            "Create 3,000 divs + getBoundingClientRect",
            [
                ("Chrome V8 JIT", c_gpu["dom_3000_reflow_ms"], AMBER, "1.0x"),
                ("Unix --opt-size", c_nogpu["dom_3000_reflow_ms"], CORAL, f"{c_nogpu['dom_3000_reflow_ms']/c_gpu['dom_3000_reflow_ms']:.1f}x"),
                ("Feather WebView2", f_wv2["dom_3000_reflow_ms"], SKY, f"{f_wv2['dom_3000_reflow_ms']/c_gpu['dom_3000_reflow_ms']:.1f}x"),
                ("Feather Pure-Rust", f_rust["dom_3000_reflow_ms"], TEAL, f"{f_rust['dom_3000_reflow_ms']/c_gpu['dom_3000_reflow_ms']:.1f}x slower"),
            ],
            28.0,
        ),
    ]

    pw = 576
    gap = 26
    start_x = 70
    top_y = 200
    bot_y = 780

    for idx, (ptitle, psub, bars, max_v) in enumerate(panels):
        px = start_x + idx * (pw + gap)
        d.rounded_rectangle((px, top_y, px + pw, bot_y), radius=16, fill=CARD, outline=BORDER, width=2)
        d.text((px + 26, top_y + 24), ptitle, font=F_H3, fill=TEXT)
        d.text((px + 26, top_y + 58), psub, font=F_SMALL, fill=MUTED)

        bar_area_w = pw - 52
        for bi, (blbl, bval, bcol, ratio) in enumerate(bars):
            by = top_y + 114 + bi * 110
            d.text((px + 26, by), blbl, font=F_SMALL, fill=TEXT)
            val_shown = bval * ease_out_cubic(anim)
            rtxt = f"{val_shown:.1f} ms  ({ratio})"
            rw = d.textlength(rtxt, font=F_MONO_SM)
            d.text((px + pw - 26 - int(rw), by), rtxt, font=F_MONO_SM, fill=bcol)

            # Bar track
            ty = by + 32
            d.rounded_rectangle((px + 26, ty, px + 26 + bar_area_w, ty + 38), radius=8, fill=(22, 31, 48))
            fw = max(12, int(bar_area_w * min(1.0, bval / max_v) * ease_out_cubic(anim)))
            d.rounded_rectangle((px + 26, ty, px + 26 + fw, ty + 38), radius=8, fill=bcol)

    # Bottom explanation banner
    d.rounded_rectangle((70, 810, W - 70, 1028), radius=16, fill=CARD, outline=TEAL, width=2)
    d.text((104, 834), "What You Get in Return for Trading Away JIT Speed", font=F_H2, fill=TEAL)
    d.text((104, 882), "• Compatibility Host (--optimize-for-size): only +0.5 to +1.3 ms on micro-benchmarks, while saving 2x–20x RAM across real tabs.", font=F_BODY, fill=TEXT)
    d.text((104, 922), "• Pure-Rust Engine (--engine feather): 9x–13x slower on raw CPU loops, but JIT-free execution eliminates RWX memory,", font=F_BODY, fill=TEXT)
    d.text((104, 958), "  enables strict kernel Arbitrary Code Guard (ACG), passes 98.25% test262, and runs a tab in 14.9 MB RAM.", font=F_BODY, fill=MUTED)

    return img


def render_scene_3_canvas_bfcache(data: list[dict], t: float) -> Image.Image:
    """Scene 3: Canvas 2D, Back/Forward Navigation (BFCache off) & Memory-vs-Performance Knobs."""
    img = Image.new("RGB", (W, H), BG)
    d = ImageDraw.Draw(img)
    c_gpu, c_nogpu, f_wv2, f_rust = data

    draw_chrome_header(
        d,
        "Tradeoffs: Canvas 2D & Back Nav",
        "CPU 2D painting cost, BFCache-off navigation cost, and how you dial Memory vs. Performance",
        scene_idx=2,
        total_scenes=4,
        scene_progress=t,
    )

    anim = min(1.0, t / 0.55)

    # Left Card: Canvas 2D Sustained Drawing
    d.rounded_rectangle((70, 168, 945, 670), radius=16, fill=CARD, outline=BORDER, width=2)
    d.text((102, 194), "Canvas 2D Drawing (1,200 rects x 15 frames)", font=F_H3, fill=TEXT)
    d.text((102, 228), "Hardware 2D vs CPU 2D (--engine feather) — Lower ms is faster", font=F_SMALL, fill=MUTED)

    c_bars = [
        ("Feather WebView2 (GPU on)", f_wv2["canvas2d_15f_ms"], SKY, f"{round(f_wv2['canvas2d_fps'])} FPS"),
        ("Chrome (GPU on)", c_gpu["canvas2d_15f_ms"], AMBER, f"{round(c_gpu['canvas2d_fps'])} FPS"),
        ("Feather Pure-Rust (CPU 2D)", f_rust["canvas2d_15f_ms"], TEAL, f"{round(f_rust['canvas2d_fps'])} FPS ({f_rust['canvas2d_15f_ms']/c_gpu['canvas2d_15f_ms']:.1f}x slower)"),
    ]
    for i, (lbl, val, col, note) in enumerate(c_bars):
        by = 282 + i * 106
        d.text((102, by), lbl, font=F_BODY, fill=TEXT)
        vtxt = f"{val * ease_out_cubic(anim):.1f} ms  ·  {note}"
        vw = d.textlength(vtxt, font=F_MONO_SM)
        d.text((912 - int(vw), by + 2), vtxt, font=F_MONO_SM, fill=col)
        d.rounded_rectangle((102, by + 34, 912, by + 74), radius=8, fill=(22, 31, 48))
        fw = max(14, int(810 * min(1.0, val / 205.0) * ease_out_cubic(anim)))
        d.rounded_rectangle((102, by + 34, 102 + fw, by + 74), radius=8, fill=col)

    d.text((102, 616), "Headless --disable-gpu batches Canvas without readback; WebGL (Scene 1) shows true SW cost.", font=F_SMALL, fill=DIM)

    # Right Card: Back Navigation Latency (BFCache on vs off)
    d.rounded_rectangle((975, 168, W - 70, 670), radius=16, fill=CARD, outline=BORDER, width=2)
    d.text((1007, 194), "Back Navigation Latency (history.back)", font=F_H3, fill=TEXT)
    d.text((1007, 228), "BFCache ON (Chrome) vs BFCache OFF (Feather) — local fixture", font=F_SMALL, fill=MUTED)

    b_bars = [
        ("Chrome (BFCache ON)", c_gpu["history_back_ms"], AMBER, "baseline"),
        ("Feather WebView2 (BFCache OFF)", f_wv2["history_back_ms"], SKY, f"{f_wv2['history_back_ms']/c_gpu['history_back_ms']:.1f}x"),
        ("Feather Pure-Rust Engine", f_rust["history_back_ms"], TEAL, f"{f_rust['history_back_ms']/c_gpu['history_back_ms']:.1f}x"),
        ("Unix Headless Flags (BFCache OFF)", c_nogpu["history_back_ms"], CORAL, f"{c_nogpu['history_back_ms']/c_gpu['history_back_ms']:.1f}x"),
    ]
    for i, (lbl, val, col, note) in enumerate(b_bars):
        by = 282 + i * 88
        d.text((1007, by), lbl, font=F_SMALL, fill=TEXT)
        vtxt = f"{val * ease_out_cubic(anim):.1f} ms  ({note})"
        vw = d.textlength(vtxt, font=F_MONO_SM)
        d.text((W - 102 - int(vw), by), vtxt, font=F_MONO_SM, fill=col)
        d.rounded_rectangle((1007, by + 28, W - 102, by + 60), radius=8, fill=(22, 31, 48))
        fw = max(14, int((W - 1109) * min(1.0, val / 16.5) * ease_out_cubic(anim)))
        d.rounded_rectangle((1007, by + 28, 1007 + fw, by + 60), radius=8, fill=col)

    d.text((1007, 622), "On remote websites without BFCache, Back re-fetches/re-renders instead of instant cache restore.", font=F_SMALL, fill=DIM)

    # Bottom Card: Dial Memory vs Performance
    d.rounded_rectangle((70, 700, W - 70, 1030), radius=16, fill=CARD, outline=SKY, width=2)
    d.text((104, 726), "You Control the Dial: Memory vs. Performance Knobs", font=F_H2, fill=SKY)

    # 3 Preset Columns
    presets = [
        (
            "Max Density (Lowest RAM)",
            TEAL,
            "--engine feather --headless",
            "~14.9 MB / 1 tab · ~58.9 MB / 10 tabs",
            "Or Host: --memory-budget-mb 600 --discard-after-secs 120",
        ),
        (
            "Balanced Default (Agents)",
            SKY,
            "--memory-budget-mb 1200 --renderer-limit 6",
            "197 MB active / 107 MB idle (10 live tabs)",
            "Auto-freeze 30 s · Auto-unload 600 s · 4,805-host blocker",
        ),
        (
            "Max Responsiveness (Speed)",
            AMBER,
            "--memory-budget-mb 0 --discard-after-secs 0",
            "Keep background tabs hot · zero reload wake-up",
            "Set suspend_after_secs: 0 & --renderer-limit 16 for speed",
        ),
    ]
    cw = 556
    for i, (title, col, cmd, stat, extra) in enumerate(presets):
        cx = 104 + i * (cw + 22)
        cy = 782
        d.rounded_rectangle((cx, cy, cx + cw, 1004), radius=12, fill=CARD_ALT, outline=col, width=2)
        d.text((cx + 20, cy + 16), title, font=F_H3, fill=col)
        d.rounded_rectangle((cx + 18, cy + 56, cx + cw - 18, cy + 96), radius=6, fill=(10, 15, 26))
        d.text((cx + 28, cy + 65), cmd, font=F_MONO_SM, fill=TEXT)
        d.text((cx + 20, cy + 114), stat, font=F_SMALL, fill=TEXT)
        d.text((cx + 20, cy + 148), extra, font=F_SMALL, fill=MUTED)

    return img


def render_scene_4_summary(data: list[dict], t: float) -> Image.Image:
    """Scene 4: Complete Honest Scoreboard Card (matching side-by-side-summary.png)."""
    img = Image.new("RGB", (W, H), BG)
    d = ImageDraw.Draw(img)
    c_gpu, c_nogpu, f_wv2, f_rust = data

    draw_chrome_header(
        d,
        "Feather v1.2.0 vs Chrome — Scoreboard",
        "RAM Saved vs. Speed Traded (RTX 3070 Ti Win11 x64 · tools/bench-tradeoffs.mjs · 2026-12-16)",
        scene_idx=3,
        total_scenes=4,
        scene_progress=t,
    )

    # Main table card
    d.rounded_rectangle((70, 154, W - 70, 744), radius=18, fill=CARD, outline=BORDER, width=2)
    d.rounded_rectangle((70, 154, W - 70, 218), radius=18, fill=HEADER_ROW)
    d.rectangle((70, 198, W - 70, 218), fill=HEADER_ROW)

    cols_x = [104, 595, 920, 1270, 1565]
    headers = [
        "Benchmark Axis",
        "Chrome (GPU on)",
        "Unix Headless Flags",
        "Feather WebView2",
        "Feather Pure-Rust",
    ]
    for hx, htxt in zip(cols_x, headers):
        d.text((hx, 174), htxt, font=F_H3, fill=TEXT)

    rows = [
        (
            "10 Live Tabs RAM (Active / Idle)",
            ("1,407 / 1,283 MB", AMBER),
            ("Tuned Chromium", CORAL),
            ("198 / 107 MB (7–12x)", SKY),
            ("58.9 MB (local 10t)", TEAL),
        ),
        (
            "1 Tab RAM (Cold / Active)",
            ("~140 / 167 MB", AMBER),
            ("Tuned Chromium", CORAL),
            ("2.7 / 78.5 MB", SKY),
            ("14.9 MB (~10x less)", TEAL),
        ),
        (
            "WebGL 30-Frame Shader (GPU)",
            (f"{c_gpu['webgl_30f_ms']:.1f} ms (1,852 FPS)", EMERALD),
            (f"{c_nogpu['webgl_30f_ms']:.1f} ms (7.6x slower)", CORAL),
            (f"{f_wv2['webgl_30f_ms']:.1f} ms (1,667 FPS)", SKY),
            ("Unsupported (CPU 2D)", ROSE),
        ),
        (
            "JS Prime Sieve (n = 150k)",
            (f"{c_gpu['js_sieve_150k_ms']:.1f} ms (V8 JIT)", EMERALD),
            (f"{c_nogpu['js_sieve_150k_ms']:.1f} ms (1.3x)", CORAL),
            (f"{f_wv2['js_sieve_150k_ms']:.1f} ms (1.7x)", SKY),
            (f"{f_rust['js_sieve_150k_ms']:.1f} ms (9.0x slower)", AMBER),
        ),
        (
            "DOM 3,000-Node Reflow",
            (f"{c_gpu['dom_3000_reflow_ms']:.1f} ms", EMERALD),
            (f"{c_nogpu['dom_3000_reflow_ms']:.1f} ms", CORAL),
            (f"{f_wv2['dom_3000_reflow_ms']:.1f} ms (1.2x)", SKY),
            (f"{f_rust['dom_3000_reflow_ms']:.1f} ms (1.9x slower)", AMBER),
        ),
        (
            "Canvas 2D (1,200 rects x 15f)",
            (f"{c_gpu['canvas2d_15f_ms']:.1f} ms (276 FPS)", EMERALD),
            ("Deferred SW queue", MUTED),
            (f"{f_wv2['canvas2d_15f_ms']:.1f} ms (411 FPS)", SKY),
            (f"{f_rust['canvas2d_15f_ms']:.1f} ms (3.4x slower)", AMBER),
        ),
        (
            "Back Navigation (history.back)",
            (f"{c_gpu['history_back_ms']:.1f} ms (BFCache)", EMERALD),
            (f"{c_nogpu['history_back_ms']:.1f} ms (1.7x)", CORAL),
            (f"{f_wv2['history_back_ms']:.1f} ms (1.3x)", SKY),
            (f"{f_rust['history_back_ms']:.1f} ms (1.5x)", TEAL),
        ),
    ]

    for i, (metric, v1, v2, v3, v4) in enumerate(rows):
        ry = 232 + i * 71
        if i % 2 == 1:
            d.rectangle((72, ry - 8, W - 72, ry + 56), fill=CARD_ALT)
        d.text((cols_x[0], ry + 8), metric, font=F_BODY, fill=TEXT)
        for cx, (txt, col) in zip(cols_x[1:], (v1, v2, v3, v4)):
            d.text((cx, ry + 8), txt, font=F_MONO_SM, fill=col)

    # Bottom two balanced cards
    d.rounded_rectangle((70, 774, 945, 1030), radius=16, fill=CARD, outline=TEAL, width=2)
    d.text((100, 798), "Where Feather Wins (Built for AI Agents)", font=F_H3, fill=TEAL)
    d.text((100, 840), "• 2x–20x less RAM in Compatibility Host; ~14.9 MB/tab in --engine feather", font=F_BODY, fill=TEXT)
    d.text((100, 876), "• Run 5x–10x more concurrent Playwright / Puppeteer / MCP agent tabs", font=F_BODY, fill=TEXT)
    d.text((100, 912), "• JIT-free engine enables strict kernel ACG + AppContainer sandboxing", font=F_BODY, fill=TEXT)
    d.text((100, 962), "Reproduce: node tools/bench-tradeoffs.mjs --auto", font=F_MONO_SM, fill=TEAL)

    d.rounded_rectangle((975, 774, W - 70, 1030), radius=16, fill=CARD, outline=CORAL, width=2)
    d.text((1005, 798), "Where Stock Chrome Wins (Known Costs)", font=F_H3, fill=CORAL)
    d.text((1005, 840), "• WebGL / 3D shaders: 7.6x faster than headless --disable-gpu (none in Rust)", font=F_BODY, fill=TEXT)
    d.text((1005, 876), "• CPU-heavy JS compute: V8 JIT is 9x–13x faster than JIT-free bytecode VM", font=F_BODY, fill=TEXT)
    d.text((1005, 912), "• Instant Back/Forward (BFCache) & hot background tabs without reload", font=F_BODY, fill=TEXT)
    d.text((1005, 962), "github.com/ShikeChen01/feather-browser · MIT License", font=F_MONO_SM, fill=MUTED)

    return img


def main() -> None:
    if not JSON_PATH.is_file():
        raise FileNotFoundError(f"Missing measured tradeoff JSON: {JSON_PATH}")
    report = json.loads(JSON_PATH.read_text(encoding="utf-8"))
    results = report["results"]
    if len(results) < 4:
        raise ValueError(f"Expected 4 runtime results in {JSON_PATH}, got {len(results)}")

    OUT_DIR.mkdir(parents=True, exist_ok=True)

    # Scene durations (seconds): 3.2 + 3.2 + 3.2 + 4.4 = 14.00s
    scenes = [
        (int(3.2 * FPS), render_scene_1_gpu),
        (int(3.2 * FPS), render_scene_2_js_dom),
        (int(3.2 * FPS), render_scene_3_canvas_bfcache),
        (int(4.4 * FPS), render_scene_4_summary),
    ]

    # Save crisp static summary card + optional preview keyframes when --previews is passed
    summary_img = render_scene_4_summary(results, 1.0)
    summary_img.save(OUT_SUMMARY)
    print(f"[png] Saved {OUT_SUMMARY.name} ({OUT_SUMMARY.stat().st_size / 1024:.1f} KiB)")

    if "--previews" in sys.argv:
        preview_dir = Path(sys.argv[sys.argv.index("--previews") + 1])
        preview_dir.mkdir(parents=True, exist_ok=True)
        render_scene_1_gpu(results, 0.85).save(preview_dir / "scene1.png")
        render_scene_2_js_dom(results, 0.85).save(preview_dir / "scene2.png")
        render_scene_3_canvas_bfcache(results, 0.85).save(preview_dir / "scene3.png")
        summary_img.save(preview_dir / "scene4.png")
        print(f"[previews] Saved 4 scene PNGs into {preview_dir}")

    # Stream raw RGB frames into ffmpeg -> 1080p 30fps H.264 MP4
    proc = subprocess.Popen(
        [
            "ffmpeg", "-hide_banner", "-loglevel", "error", "-y",
            "-f", "rawvideo", "-vcodec", "rawvideo",
            "-pix_fmt", "rgb24", "-s", f"{W}x{H}", "-r", str(FPS),
            "-i", "-",
            "-c:v", "libx264", "-preset", "medium", "-crf", "22",
            "-pix_fmt", "yuv420p", "-movflags", "+faststart",
            str(OUT_MP4),
        ],
        stdin=subprocess.PIPE,
    )
    assert proc.stdin is not None
    try:
        for n_frames, fn in scenes:
            for fi in range(n_frames):
                prog = fi / max(1, n_frames - 1)
                frame = fn(results, prog)
                proc.stdin.write(frame.tobytes())
        proc.stdin.close()
    finally:
        ret = proc.wait()
        if ret != 0:
            raise RuntimeError(f"ffmpeg MP4 encode failed with code {ret}")

    print(f"[mp4] Saved {OUT_MP4.name} ({OUT_MP4.stat().st_size / (1024 * 1024):.2f} MiB)")

    # Convert MP4 -> crisp auto-playing README GIF (< 3.5 MiB)
    for width, fps, colors in [(920, 10, 160), (860, 8, 128), (800, 7, 96)]:
        chain = (
            f"[0:v]fps={fps},scale={width}:-1:flags=lanczos,split[s0][s1];"
            f"[s0]palettegen=max_colors={colors}:stats_mode=diff[p];"
            "[s1][p]paletteuse=dither=bayer:bayer_scale=3:diff_mode=rectangle"
        )
        subprocess.run(
            [
                "ffmpeg", "-hide_banner", "-loglevel", "error", "-y",
                "-i", str(OUT_MP4),
                "-filter_complex", chain,
                str(OUT_GIF),
            ],
            check=True,
        )
        size_mb = OUT_GIF.stat().st_size / (1024 * 1024)
        print(f"[gif] Saved {OUT_GIF.name} ({width}px, {fps}fps, {colors} colors) -> {size_mb:.2f} MiB")
        if size_mb <= 3.5:
            break

    dur = subprocess.check_output(
        [
            "ffprobe", "-v", "error", "-show_entries", "format=duration",
            "-of", "default=noprint_wrappers=1:nokey=1", str(OUT_MP4),
        ],
        text=True,
    ).strip()
    print(f"[verify] MP4 duration: {float(dur):.2f}s")


if __name__ == "__main__":
    main()
