#!/usr/bin/env python3
"""
Builds a punchy, exact 15.0-second highlight demo (both 1080p 30fps MP4 and
smooth auto-playing README GIF) from the full 78.5s side-by-side recording
`docs/benchmarks/feather-vs-chrome-demo.mp4`.

Storyboard (15.00 seconds total):
  0.0 -  2.0s : 1 Tab -> 5 Tabs ramp (DuckDuckGo + Python.org 5 tabs: 3.2x less RAM)
  2.0 -  4.0s : 10 Tabs Open — Python.org live side-by-side (166 MiB vs 1,403 MiB: 8.4x less)
  4.0 -  6.0s : 10 Tabs Open — YouTube live side-by-side (94 MiB + Ads blocked vs 1,407 MiB: 14.9x less)
  6.0 -  8.5s : Auto-Hibernate (zz) sped up ~4.5x (107 MiB vs 1,283 MiB: 11.9x less)
  8.5 - 11.0s : 1-Click Background Unload (off) drop (63 MiB vs 1,284 MiB: 20.3x less)
 11.0 - 15.0s : Crisp 2-way Benchmark Summary Card (4.0s hold)

Outputs:
  - docs/benchmarks/feather-vs-chrome-15s-demo.mp4   (1920x1080 30fps H.264)
  - docs/benchmarks/feather-vs-chrome-preview.gif    (880px 10fps auto-playing README GIF < 5 MiB)
"""

from __future__ import annotations

from pathlib import Path
import subprocess

REPO_ROOT = Path(__file__).resolve().parent.parent
SRC_MP4 = REPO_ROOT / "docs" / "benchmarks" / "feather-vs-chrome-demo.mp4"
OUT_MP4 = REPO_ROOT / "docs" / "benchmarks" / "feather-vs-chrome-15s-demo.mp4"
OUT_GIF = REPO_ROOT / "docs" / "benchmarks" / "feather-vs-chrome-preview.gif"

# Segment offsets in docs/benchmarks/feather-vs-chrome-demo.mp4 (78.5s total):
#   tab1: 0..3 | tab2: 3..7 | tab3: 7..11 | tab4: 11..15 | tab5: 15..19
#   tab6..tab10: 19..39 | tour_4(Python): 39..41.5 | tour_2(GitHub): 41.5..44
#   tour_3(LinkedIn): 44..46.5 | tour_1(Wiki): 46.5..49 | tour_9(YouTube): 49..51.5
#   settle(Auto-Freeze): 51.5..63.5 | unload: 63.5..68.5 | close: 68.5..73.5 | summary: 73.5..78.5
#
# Each tuple: (start_sec, end_sec, speed_factor) -> output_sec = (end - start) / speed
CLIPS: list[tuple[float, float, float]] = [
    (1.2, 2.4, 1.0),      # 1.2s: 1 Tab (DuckDuckGo: 78 vs 167 MiB)
    (39.6, 41.2, 1.0),    # 1.6s: 10 Tabs Open — Python.org (165 vs 1,418 MiB, 8.6x less)
    (42.0, 43.6, 1.0),    # 1.6s: 10 Tabs Open — GitHub (100% compat vs Chrome)
    (49.5, 51.3, 1.0),    # 1.8s: 10 Tabs Open — YouTube (94 vs 1,407 MiB, 14.9x less + Ads blocked)
    (52.1, 63.14, 4.8),   # 2.3s: Auto-Hibernate zz idle (107 vs 1,283 MiB, 11.9x less)
    (63.6, 68.6, 2.0),    # 2.5s: 1-Click Unload drop (62 vs 1,284 MiB, 20.7x less)
    (74.0, 78.0, 1.0),    # 4.0s: End Benchmark Summary Card
]  # Total = 1.2 + 1.6 + 1.6 + 1.8 + 2.3 + 2.5 + 4.0 = 15.00 seconds!


def build_15s_mp4() -> None:
    parts = []
    inputs = []
    for idx, (t0, t1, speed) in enumerate(CLIPS):
        parts.append(
            f"[0:v]trim=start={t0:.2f}:end={t1:.2f},setpts=(PTS-STARTPTS)/{speed:.4f},fps=30[v{idx}]"
        )
        inputs.append(f"[v{idx}]")
    chain = ";".join(parts) + f";{''.join(inputs)}concat=n={len(CLIPS)}:v=1:a=0,format=yuv420p[out]"

    subprocess.run(
        [
            "ffmpeg", "-hide_banner", "-loglevel", "error", "-y",
            "-i", str(SRC_MP4),
            "-filter_complex", chain,
            "-map", "[out]",
            "-c:v", "libx264", "-preset", "medium", "-crf", "22",
            "-pix_fmt", "yuv420p", "-movflags", "+faststart",
            str(OUT_MP4),
        ],
        check=True,
    )
    print(f"[mp4] Saved {OUT_MP4.name} ({OUT_MP4.stat().st_size / (1024*1024):.2f} MiB)")


def build_15s_gif() -> None:
    for width, fps, colors in [(920, 10, 192), (880, 8, 160), (800, 7, 128)]:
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
        if size_mb <= 5.5:
            return


def probe_duration(path: Path) -> str:
    out = subprocess.check_output(
        [
            "ffprobe", "-v", "error", "-show_entries", "format=duration",
            "-of", "default=noprint_wrappers=1:nokey=1", str(path),
        ],
        text=True,
    ).strip()
    return f"{float(out):.2f}s"


def main() -> None:
    if not SRC_MP4.is_file():
        raise FileNotFoundError(f"Missing source recording: {SRC_MP4}")
    build_15s_mp4()
    build_15s_gif()
    print(f"[verify] MP4 duration: {probe_duration(OUT_MP4)} | GIF duration: {probe_duration(OUT_GIF)}")


if __name__ == "__main__":
    main()
