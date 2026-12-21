#!/usr/bin/env python3
"""
Builds an exact 60.0-second 1080p 30fps demo video and inline README preview GIF
from the full 78.5s side-by-side recording `docs/benchmarks/feather-vs-chrome-demo.mp4`.

Storyboard (60.00 seconds total):
   0.0 -  3.0s : Tab 1 (DuckDuckGo live load)                                  [1.00x]
   3.0 - 15.5s : Tabs 2 -> 5 (Wikipedia, GitHub, LinkedIn, Python.org)         [1.28x]
  15.5 - 28.0s : Tabs 6 -> 10 (Rust, HN, MDN, BBC News, YouTube)               [1.60x]
  28.0 - 40.5s : 10-Tab Live Tour (Python, GitHub, LinkedIn, Wiki, YouTube)    [1.00x]
  40.5 - 46.5s : Auto-Hibernate (zz) idle RAM drop                             [2.00x]
  46.5 - 51.5s : 1-Click Background Unload (20x less RAM)                      [1.00x]
  51.5 - 55.5s : Tab Close Recovery                                            [1.25x]
  55.5 - 60.0s : Final Benchmark Scoreboard                                    [1.00x]

Outputs:
  - docs/benchmarks/feather-vs-chrome-60s-demo.mp4  (1920x1080 30fps H.264)
  - docs/benchmarks/feather-vs-chrome-preview.gif   (880px inline GIF < 5.0 MiB)
"""

from __future__ import annotations

from pathlib import Path
import subprocess

REPO_ROOT = Path(__file__).resolve().parent.parent
SRC_MP4 = REPO_ROOT / "docs" / "benchmarks" / "feather-vs-chrome-demo.mp4"
OUT_MP4 = REPO_ROOT / "docs" / "benchmarks" / "feather-vs-chrome-60s-demo.mp4"
OUT_GIF = REPO_ROOT / "docs" / "benchmarks" / "feather-vs-chrome-preview.gif"

# Each tuple: (start_sec, end_sec, speed_factor) -> output_sec = (end - start) / speed
CLIPS: list[tuple[float, float, float]] = [
    (0.0, 3.0, 1.0),       #  3.00s: Tab 1 (DuckDuckGo)
    (3.0, 19.0, 1.28),     # 12.50s: Tabs 2..5 (Wiki, GitHub, LinkedIn, Python.org)
    (19.0, 39.0, 1.60),    # 12.50s: Tabs 6..10 (Rust, HN, MDN, BBC, YouTube)
    (39.0, 51.5, 1.0),     # 12.50s: 10-Tab Live Tour (Python, GitHub, LinkedIn, Wiki, YouTube w/ ads blocked)
    (51.5, 63.5, 2.0),     #  6.00s: Auto-Hibernate (zz) RAM drop
    (63.5, 68.5, 1.0),     #  5.00s: 1-Click Background Unload (20x less RAM)
    (68.5, 73.5, 1.25),    #  4.00s: Tab Close Recovery
    (73.8, 78.3, 1.0),     #  4.50s: End Benchmark Scoreboard
]  # Exact total: 3.00 + 12.50 + 12.50 + 12.50 + 6.00 + 5.00 + 4.00 + 4.50 = 60.00s


def build_60s_mp4() -> None:
    parts: list[str] = []
    inputs: list[str] = []
    for idx, (t0, t1, speed) in enumerate(CLIPS):
        parts.append(
            f"[0:v]trim=start={t0:.3f}:end={t1:.3f},setpts=(PTS-STARTPTS)/{speed:.6f},fps=30[v{idx}]"
        )
        inputs.append(f"[v{idx}]")
    chain = (
        ";".join(parts)
        + f";{''.join(inputs)}concat=n={len(CLIPS)}:v=1:a=0,scale=1920:1080:flags=lanczos,format=yuv420p[out]"
    )

    subprocess.run(
        [
            "ffmpeg", "-hide_banner", "-loglevel", "error", "-y",
            "-i", str(SRC_MP4),
            "-filter_complex", chain,
            "-map", "[out]",
            "-t", "60.000",
            "-c:v", "libx264", "-preset", "medium", "-crf", "24",
            "-pix_fmt", "yuv420p", "-movflags", "+faststart",
            str(OUT_MP4),
        ],
        check=True,
    )
    print(f"[mp4] Saved {OUT_MP4.name} ({OUT_MP4.stat().st_size / (1024 * 1024):.2f} MiB)")


def build_preview_gif() -> None:
    # Build an 880px smooth inline preview GIF (< 5.0 MiB) at 2.5x pacing (24s loop)
    # so the full 60s story plays smoothly inline in GitHub READMEs.
    presets = [
        (880, 7, 160, 2.5),
        (880, 6, 128, 2.5),
        (880, 5, 112, 3.0),
        (800, 5, 96, 3.0),
    ]
    for width, fps, colors, speedup in presets:
        chain = (
            f"[0:v]setpts=PTS/{speedup:.3f},fps={fps},scale={width}:-1:flags=lanczos,split[s0][s1];"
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
        print(
            f"[gif] Saved {OUT_GIF.name} ({width}px, {fps}fps, {colors} colors, {speedup}x) -> {size_mb:.2f} MiB"
        )
        if size_mb < 4.95:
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
    build_60s_mp4()
    build_preview_gif()
    print(f"[verify] MP4 duration: {probe_duration(OUT_MP4)} | GIF duration: {probe_duration(OUT_GIF)}")


if __name__ == "__main__":
    main()
