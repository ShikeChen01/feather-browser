#!/usr/bin/env python3
"""
Generates publication-grade matplotlib PNG charts from real measured Feather vs Chrome
benchmark JSON files under `docs/results/`.

Outputs:
  - docs/benchmarks/ram-timeline.png           (Live side-by-side 10-site recording timeline)
  - docs/benchmarks/ram-comparison-bars.png    (3-way multi-site RAM comparison)
  - docs/benchmarks/process-footprint.png      (Process count & commit comparison)
"""

from __future__ import annotations

import json
from pathlib import Path

import matplotlib
matplotlib.use("Agg")
import matplotlib.pyplot as plt
import numpy as np

REPO_ROOT = Path(__file__).resolve().parent.parent
SIDE_BY_SIDE_JSON = REPO_ROOT / "docs" / "results" / "2026-12-08-side-by-side-demo.json"
THREE_WAY_JSON = REPO_ROOT / "docs" / "results" / "2026-12-08-multi-site-3way.json"
OUT_DIR = REPO_ROOT / "docs" / "benchmarks"

BG_DARK = "#0b111d"
CARD_DARK = "#111827"
GRID_COLOR = "#1e293b"
TEXT_LIGHT = "#f1f5f9"
TEXT_MUTED = "#94a3b8"
TEAL = "#14b8a6"
TEAL_BRIGHT = "#2dd4bf"
SKY = "#38bdf8"
AMBER = "#f59e0b"
CORAL = "#f97316"


def style_axes(ax) -> None:
    ax.set_facecolor(CARD_DARK)
    ax.tick_params(colors=TEXT_MUTED, labelsize=10)
    ax.grid(True, linestyle="--", alpha=0.35, color="#475569")
    for spine in ("top", "right"):
        ax.spines[spine].set_visible(False)
    for spine in ("left", "bottom"):
        ax.spines[spine].set_color("#334155")


def plot_timeline() -> None:
    data = json.loads(SIDE_BY_SIDE_JSON.read_text(encoding="utf-8"))
    samples = data["samples"]
    t = [s["t"] for s in samples]
    f_ws = [s["feather"]["private_ws_mb"] for s in samples]
    c_ws = [s["chrome"]["private_ws_mb"] for s in samples]
    f_cm = [s["feather"]["private_commit_mb"] for s in samples]
    c_cm = [s["chrome"]["private_commit_mb"] for s in samples]

    fig, (ax1, ax2) = plt.subplots(2, 1, figsize=(12.5, 7.2), dpi=160, sharex=True)
    fig.patch.set_facecolor(BG_DARK)

    # Top panel: Private Working Set (Task Manager RAM)
    style_axes(ax1)
    ax1.plot(t, c_ws, color=AMBER, linewidth=2.4, label="Google Chrome 158 (Windowed)")
    ax1.fill_between(t, c_ws, color=AMBER, alpha=0.10)
    ax1.plot(t, f_ws, color=TEAL_BRIGHT, linewidth=2.8, label="Feather v0.1.1 — Sandboxed Rust Engine (Windowed)")
    ax1.fill_between(t, f_ws, color=TEAL_BRIGHT, alpha=0.16)

    ax1.set_ylim(0, max(c_ws) * 1.18)
    for idx_m, m in enumerate(data["summary"]["milestones"]):
        mt = m["t"]
        ax1.axvline(mt, color="#475569", linestyle=":", linewidth=1.0, alpha=0.8)
        y_pos = max(c_ws) * (0.72 if idx_m == 0 else 0.96)
        ax1.text(
            mt + 0.6,
            y_pos,
            m["label"].replace(" (Peak)", ""),
            color=TEXT_MUTED,
            fontsize=8.5,
            rotation=90,
            va="top",
        )

    ax1.set_ylabel("Private Working Set (MiB)", color=TEXT_LIGHT, fontsize=11, fontweight="bold")
    ax1.set_title(
        "Live Side-by-Side 10-Website Benchmark — Real-Time RAM & Commit (200 ms Sampling)",
        color=TEXT_LIGHT,
        fontsize=13.5,
        fontweight="bold",
        pad=12,
    )
    ax1.legend(loc="upper left", facecolor=BG_DARK, edgecolor="#334155", labelcolor=TEXT_LIGHT, fontsize=10)

    # Bottom panel: Private Commit
    style_axes(ax2)
    ax2.plot(t, c_cm, color=CORAL, linewidth=2.2, linestyle="-", label="Google Chrome 158 — Private Commit")
    ax2.plot(t, f_cm, color=SKY, linewidth=2.4, linestyle="-", label="Feather v0.1.1 (Rust Engine) — Private Commit")
    ax2.set_xlabel("Elapsed Time (seconds)", color=TEXT_LIGHT, fontsize=11, fontweight="bold")
    ax2.set_ylabel("Private Commit (MiB)", color=TEXT_LIGHT, fontsize=11, fontweight="bold")
    ax2.legend(loc="upper left", facecolor=BG_DARK, edgecolor="#334155", labelcolor=TEXT_LIGHT, fontsize=10)

    plt.tight_layout()
    out = OUT_DIR / "ram-timeline.png"
    fig.savefig(out, facecolor=BG_DARK)
    plt.close(fig)
    print(f"[chart] Saved {out}")


def plot_three_way_bars() -> None:
    d3 = json.loads(THREE_WAY_JSON.read_text(encoding="utf-8"))
    sbs = json.loads(SIDE_BY_SIDE_JSON.read_text(encoding="utf-8"))

    labels = [
        "1 Tab\n(DuckDuckGo)",
        "5 Tabs\n(+Wiki/GH/LI/Py)",
        "10 Tabs\n(+Rust/HN/MDN/BBC/YT)",
        "10 Tabs\n(Settled)",
        "Close 9 -> 1 Tab",
    ]
    keys = ["tabs_1", "tabs_5", "tabs_10", "tabs_10_settled_35s", "after_close_9_to_1"]

    rust_hl = [d3["feather_rust_headless"][k]["private_ws_mb"] for k in keys]
    sbs_ms = sbs["summary"]["milestones"]
    rust_win = [m["feather_ws_mb"] for m in sbs_ms[:5]]
    chrome_sbs = [m["chrome_ws_mb"] for m in sbs_ms[:5]]
    chrome_iso = [d3["chrome_windowed"][k]["private_ws_mb"] for k in keys]

    x = np.arange(len(labels))
    w = 0.20

    fig, ax = plt.subplots(figsize=(13.2, 6.4), dpi=160)
    fig.patch.set_facecolor(BG_DARK)
    style_axes(ax)

    b1 = ax.bar(x - 1.5 * w, rust_hl, w, label="Feather v0.1.1 — Rust Engine (Pure Engine / Headless)", color=TEAL_BRIGHT)
    b2 = ax.bar(x - 0.5 * w, rust_win, w, label="Feather v0.1.1 — Rust Engine (Windowed GUI + Toolbar)", color=TEAL)
    b3 = ax.bar(x + 0.5 * w, chrome_iso, w, label="Google Chrome 158 (Standalone Run, 35s Settled)", color=CORAL)
    b4 = ax.bar(x + 1.5 * w, chrome_sbs, w, label="Google Chrome 158 (Live Side-by-Side Video Run)", color=AMBER)

    for bars in (b1, b2, b3, b4):
        for bar in bars:
            h = bar.get_height()
            ax.annotate(
                f"{h:.0f}",
                xy=(bar.get_x() + bar.get_width() / 2, h),
                xytext=(0, 3),
                textcoords="offset points",
                ha="center",
                va="bottom",
                color=TEXT_LIGHT,
                fontsize=8.5,
                fontweight="bold",
            )

    ax.set_xticks(x)
    ax.set_xticklabels(labels, color=TEXT_LIGHT, fontsize=10)
    ax.set_ylabel("Private Working Set (MiB) — lower is better", color=TEXT_LIGHT, fontsize=11, fontweight="bold")
    ax.set_title(
        "Multi-Website Memory Comparison Across 10 Live Public Websites (Private Working Set, MiB)",
        color=TEXT_LIGHT,
        fontsize=13.5,
        fontweight="bold",
        pad=14,
    )
    ax.set_ylim(0, max(chrome_sbs + chrome_iso) * 1.16)
    ax.legend(loc="upper left", facecolor=BG_DARK, edgecolor="#334155", labelcolor=TEXT_LIGHT, fontsize=9.5)

    plt.tight_layout()
    out = OUT_DIR / "ram-comparison-bars.png"
    fig.savefig(out, facecolor=BG_DARK)
    plt.close(fig)
    print(f"[chart] Saved {out}")


def plot_process_footprint() -> None:
    d3 = json.loads(THREE_WAY_JSON.read_text(encoding="utf-8"))
    sbs = json.loads(SIDE_BY_SIDE_JSON.read_text(encoding="utf-8"))
    sbs_ms = sbs["summary"]["milestones"]

    labels = ["1 Tab", "5 Tabs", "10 Tabs", "Close 9 -> 1"]
    keys = ["tabs_1", "tabs_5", "tabs_10", "after_close_9_to_1"]

    fig, (ax1, ax2) = plt.subplots(1, 2, figsize=(13.0, 5.2), dpi=160)
    fig.patch.set_facecolor(BG_DARK)

    # Left: Commit Memory (MiB)
    style_axes(ax1)
    x = np.arange(len(labels))
    w = 0.26
    f_hl_cm = [d3["feather_rust_headless"][k]["private_commit_mb"] for k in keys]
    f_rust_cm = [sbs_ms[0]["feather_commit_mb"], sbs_ms[1]["feather_commit_mb"], sbs_ms[2]["feather_commit_mb"], sbs_ms[4]["feather_commit_mb"]]
    c_cm = [sbs_ms[0]["chrome_commit_mb"], sbs_ms[1]["chrome_commit_mb"], sbs_ms[2]["chrome_commit_mb"], sbs_ms[4]["chrome_commit_mb"]]

    for bars in (
        ax1.bar(x - w, f_hl_cm, w, label="Feather Rust (Pure Engine)", color=TEAL_BRIGHT),
        ax1.bar(x, f_rust_cm, w, label="Feather Rust (Windowed GUI)", color=SKY),
        ax1.bar(x + w, c_cm, w, label="Google Chrome 158", color=AMBER),
    ):
        for bar in bars:
            h = bar.get_height()
            ax1.annotate(f"{h:.0f}", (bar.get_x() + bar.get_width() / 2, h), xytext=(0, 3), textcoords="offset points", ha="center", va="bottom", color=TEXT_LIGHT, fontsize=8.5, fontweight="bold")

    ax1.set_xticks(x)
    ax1.set_xticklabels(labels, color=TEXT_LIGHT, fontsize=10)
    ax1.set_ylabel("Private Commit (MiB)", color=TEXT_LIGHT, fontsize=11, fontweight="bold")
    ax1.set_title("Private Commit Memory (Virtual Allocation)", color=TEXT_LIGHT, fontsize=12, fontweight="bold")
    ax1.set_ylim(0, max(c_cm) * 1.18)
    ax1.legend(loc="upper left", facecolor=BG_DARK, edgecolor="#334155", labelcolor=TEXT_LIGHT, fontsize=9)

    # Right: Process Count
    style_axes(ax2)
    f_hl_p = [d3["feather_rust_headless"][k]["procs"] for k in keys]
    f_rust_p = [sbs_ms[0]["feather_procs"], sbs_ms[1]["feather_procs"], sbs_ms[2]["feather_procs"], sbs_ms[4]["feather_procs"]]
    c_p = [sbs_ms[0]["chrome_procs"], sbs_ms[1]["chrome_procs"], sbs_ms[2]["chrome_procs"], sbs_ms[4]["chrome_procs"]]

    for bars in (
        ax2.bar(x - w, f_hl_p, w, label="Feather Rust (Pure Engine)", color=TEAL_BRIGHT),
        ax2.bar(x, f_rust_p, w, label="Feather Rust (Windowed GUI)", color=SKY),
        ax2.bar(x + w, c_p, w, label="Google Chrome 158", color=AMBER),
    ):
        for bar in bars:
            h = bar.get_height()
            ax2.annotate(f"{int(h)}", (bar.get_x() + bar.get_width() / 2, h), xytext=(0, 3), textcoords="offset points", ha="center", va="bottom", color=TEXT_LIGHT, fontsize=9, fontweight="bold")

    ax2.set_xticks(x)
    ax2.set_xticklabels(labels, color=TEXT_LIGHT, fontsize=10)
    ax2.set_ylabel("OS Process Count", color=TEXT_LIGHT, fontsize=11, fontweight="bold")
    ax2.set_title("OS Process Tree Count (Same 10 Websites)", color=TEXT_LIGHT, fontsize=12, fontweight="bold")
    ax2.set_ylim(0, max(c_p) * 1.2)
    ax2.legend(loc="upper left", facecolor=BG_DARK, edgecolor="#334155", labelcolor=TEXT_LIGHT, fontsize=9)

    plt.tight_layout()
    out = OUT_DIR / "process-footprint.png"
    fig.savefig(out, facecolor=BG_DARK)
    plt.close(fig)
    print(f"[chart] Saved {out}")


def main() -> None:
    OUT_DIR.mkdir(parents=True, exist_ok=True)
    plot_timeline()
    plot_three_way_bars()
    plot_process_footprint()


if __name__ == "__main__":
    main()
