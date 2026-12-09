#!/usr/bin/env python3
"""
Generates 3 publication-grade matplotlib PNG charts for the 3-way comparison:
  Feather Lite v0.2.0 (Pure Rust, Zero WebView2)
    vs
  Feather Full v0.2.0 (WebView2 + Tracker Blocker + Auto-Freeze + Unload)
    vs
  Google Chrome 158

Outputs:
  - docs/benchmarks/3way-timeline.png
  - docs/benchmarks/3way-ram-bars.png
  - docs/benchmarks/3way-process-commit.png
"""

from __future__ import annotations

import json
from pathlib import Path

import matplotlib
matplotlib.use("Agg")
import matplotlib.pyplot as plt
import numpy as np

REPO_ROOT = Path(__file__).resolve().parent.parent
JSON_PATH = REPO_ROOT / "docs" / "results" / "2026-12-09-v100-3way-comparison.json"
V020_JSON_PATH = REPO_ROOT / "docs" / "results" / "2026-12-08-3way-comparison.json"
OUT_DIR = REPO_ROOT / "docs" / "benchmarks"

BG_DARK = "#0b111d"
CARD_DARK = "#111827"
TEXT_LIGHT = "#f1f5f9"
TEXT_MUTED = "#94a3b8"
TEAL = "#2dd4bf"
SKY = "#38bdf8"
AMBER = "#fbbf24"
CORAL = "#f97316"


def style_axes(ax) -> None:
    ax.set_facecolor(CARD_DARK)
    ax.tick_params(colors=TEXT_MUTED, labelsize=10)
    ax.grid(True, linestyle="--", alpha=0.32, color="#475569")
    for s in ("top", "right"):
        ax.spines[s].set_visible(False)
    for s in ("left", "bottom"):
        ax.spines[s].set_color("#334155")


def plot_all() -> None:
    data = json.loads(JSON_PATH.read_text(encoding="utf-8"))
    samples = data["samples"]
    ms = data["summary"]["milestones"]
    OUT_DIR.mkdir(parents=True, exist_ok=True)

    # 1. Live 3-Way Timeline (Private WS + Private Commit)
    t = [s["t"] for s in samples]
    l_ws = [s["lite"]["private_ws_mb"] for s in samples]
    f_ws = [s["full"]["private_ws_mb"] for s in samples]
    c_ws = [s["chrome"]["private_ws_mb"] for s in samples]
    l_cm = [s["lite"]["private_commit_mb"] for s in samples]
    f_cm = [s["full"]["private_commit_mb"] for s in samples]
    c_cm = [s["chrome"]["private_commit_mb"] for s in samples]

    fig, (ax1, ax2) = plt.subplots(2, 1, figsize=(13.2, 7.6), dpi=160, sharex=True)
    fig.patch.set_facecolor(BG_DARK)

    style_axes(ax1)
    ax1.plot(t, c_ws, color=AMBER, linewidth=2.3, label="Google Chrome 158 (Baseline)")
    ax1.fill_between(t, c_ws, color=AMBER, alpha=0.08)
    ax1.plot(t, f_ws, color=SKY, linewidth=2.4, label="Feather Full v1.0.0 (Tuned WebView2 + Native UI + Hibernate)")
    ax1.fill_between(t, f_ws, color=SKY, alpha=0.10)
    ax1.plot(t, l_ws, color=TEAL, linewidth=2.8, label="Feather Lite v1.0.0 (Pure Rust · Zero WebView2)")
    ax1.fill_between(t, l_ws, color=TEAL, alpha=0.16)

    top_y = max(c_ws + f_ws + l_ws) * 1.20
    ax1.set_ylim(0, top_y)
    for i, m in enumerate(ms):
        mt = m["t"]
        ax1.axvline(mt, color="#475569", linestyle=":", linewidth=1.0, alpha=0.8)
        yp = top_y * (0.62 if i in (0, 1) else 0.96)
        ax1.text(mt + 0.7, yp, m["label"], color=TEXT_MUTED, fontsize=8.3, rotation=90, va="top")

    ax1.set_ylabel("Private Working Set (MiB)", color=TEXT_LIGHT, fontsize=11, fontweight="bold")
    ax1.set_title(
        "v1.0.0 3-Way Live 10-Website Benchmark: Feather Lite vs Feather Full (Rewritten Host) vs Chrome 158",
        color=TEXT_LIGHT,
        fontsize=13.0,
        fontweight="bold",
        pad=12,
    )
    ax1.legend(loc="upper left", facecolor=BG_DARK, edgecolor="#334155", labelcolor=TEXT_LIGHT, fontsize=9.8)

    style_axes(ax2)
    ax2.plot(t, c_cm, color=CORAL, linewidth=2.2, label="Google Chrome 158 — Private Commit")
    ax2.plot(t, f_cm, color=SKY, linewidth=2.2, label="Feather Full v1.0.0 — Private Commit")
    ax2.plot(t, l_cm, color=TEAL, linewidth=2.5, label="Feather Lite v1.0.0 — Private Commit")
    ax2.set_xlabel("Elapsed Time (seconds)", color=TEXT_LIGHT, fontsize=11, fontweight="bold")
    ax2.set_ylabel("Private Commit (MiB)", color=TEXT_LIGHT, fontsize=11, fontweight="bold")
    ax2.legend(loc="upper left", facecolor=BG_DARK, edgecolor="#334155", labelcolor=TEXT_LIGHT, fontsize=9.5)

    plt.tight_layout()
    fig.savefig(OUT_DIR / "3way-timeline.png", facecolor=BG_DARK)
    plt.close(fig)
    print("[chart] Saved 3way-timeline.png")

    # 2. 3-Way Milestone Bar Chart (Private Working Set)
    labels = [
        "1 Tab\n(DuckDuckGo)",
        "5 Tabs\n(+Wiki/GH/LI/Py)",
        "10 Tabs\n(Active)",
        "10 Tabs\n(Auto-Frozen 35s)",
        "1-Click Unload\nBackground",
        "Close 9 -> 1\nTab",
    ][: len(ms)]
    lv = [m["lite_ws_mb"] for m in ms]
    fv = [m["full_ws_mb"] for m in ms]
    cv = [m["chrome_ws_mb"] for m in ms]

    x = np.arange(len(labels))
    w = 0.26
    fig, ax = plt.subplots(figsize=(13.5, 6.4), dpi=160)
    fig.patch.set_facecolor(BG_DARK)
    style_axes(ax)

    for bars in (
        ax.bar(x - w, lv, w, label="Feather Lite v1.0.0 (Pure Rust · Zero WebView2)", color=TEAL),
        ax.bar(x, fv, w, label="Feather Full v1.0.0 (Tuned WebView2 + Native UI + Hibernate)", color=SKY),
        ax.bar(x + w, cv, w, label="Google Chrome 158 (Baseline)", color=AMBER),
    ):
        for bar in bars:
            h = bar.get_height()
            ax.annotate(
                f"{h:.0f}",
                (bar.get_x() + bar.get_width() / 2, h),
                xytext=(0, 3),
                textcoords="offset points",
                ha="center",
                va="bottom",
                color=TEXT_LIGHT,
                fontsize=9,
                fontweight="bold",
            )

    ax.set_xticks(x)
    ax.set_xticklabels(labels, color=TEXT_LIGHT, fontsize=10)
    ax.set_ylabel("Private Working Set (MiB) — lower is better", color=TEXT_LIGHT, fontsize=11, fontweight="bold")
    ax.set_title(
        "3-Way RAM Comparison Across 10 Real Public Websites (Private Working Set, MiB)",
        color=TEXT_LIGHT,
        fontsize=13.5,
        fontweight="bold",
        pad=14,
    )
    ax.set_ylim(0, max(cv + fv + lv) * 1.18)
    ax.legend(loc="upper left", facecolor=BG_DARK, edgecolor="#334155", labelcolor=TEXT_LIGHT, fontsize=10)
    plt.tight_layout()
    fig.savefig(OUT_DIR / "3way-ram-bars.png", facecolor=BG_DARK)
    plt.close(fig)
    print("[chart] Saved 3way-ram-bars.png")

    # 3. Private Commit & OS Process Count Comparison
    pick = [0, 1, 2, 3, 4, 5] if len(ms) >= 6 else list(range(len(ms)))
    p_labels = ["1 Tab", "5 Tabs", "10 Active", "10 Frozen", "Unload", "Close 9->1"][: len(pick)]
    x2 = np.arange(len(pick))
    w2 = 0.26

    fig, (ax1, ax2) = plt.subplots(1, 2, figsize=(13.4, 5.4), dpi=160)
    fig.patch.set_facecolor(BG_DARK)

    style_axes(ax1)
    for bars in (
        ax1.bar(x2 - w2, [ms[i]["lite_commit_mb"] for i in pick], w2, label="Feather Lite", color=TEAL),
        ax1.bar(x2, [ms[i]["full_commit_mb"] for i in pick], w2, label="Feather Full", color=SKY),
        ax1.bar(x2 + w2, [ms[i]["chrome_commit_mb"] for i in pick], w2, label="Chrome 158", color=AMBER),
    ):
        for bar in bars:
            h = bar.get_height()
            ax1.annotate(f"{h:.0f}", (bar.get_x() + bar.get_width() / 2, h), xytext=(0, 3), textcoords="offset points", ha="center", va="bottom", color=TEXT_LIGHT, fontsize=8.5, fontweight="bold")
    ax1.set_xticks(x2)
    ax1.set_xticklabels(p_labels, color=TEXT_LIGHT, fontsize=10)
    ax1.set_ylabel("Private Commit (MiB)", color=TEXT_LIGHT, fontsize=11, fontweight="bold")
    ax1.set_title("Private Commit Memory (Virtual Allocation)", color=TEXT_LIGHT, fontsize=12, fontweight="bold")
    ax1.set_ylim(0, max(ms[i]["chrome_commit_mb"] for i in pick) * 1.18)
    ax1.legend(loc="upper left", facecolor=BG_DARK, edgecolor="#334155", labelcolor=TEXT_LIGHT, fontsize=9.5)

    style_axes(ax2)
    for bars in (
        ax2.bar(x2 - w2, [ms[i]["lite_procs"] for i in pick], w2, label="Feather Lite", color=TEAL),
        ax2.bar(x2, [ms[i]["full_procs"] for i in pick], w2, label="Feather Full", color=SKY),
        ax2.bar(x2 + w2, [ms[i]["chrome_procs"] for i in pick], w2, label="Chrome 158", color=AMBER),
    ):
        for bar in bars:
            h = bar.get_height()
            ax2.annotate(f"{int(h)}", (bar.get_x() + bar.get_width() / 2, h), xytext=(0, 3), textcoords="offset points", ha="center", va="bottom", color=TEXT_LIGHT, fontsize=9, fontweight="bold")
    ax2.set_xticks(x2)
    ax2.set_xticklabels(p_labels, color=TEXT_LIGHT, fontsize=10)
    ax2.set_ylabel("OS Process Count", color=TEXT_LIGHT, fontsize=11, fontweight="bold")
    ax2.set_title("OS Process Tree Count (Same 10 Websites)", color=TEXT_LIGHT, fontsize=12, fontweight="bold")
    ax2.set_ylim(0, max(max(ms[i]["chrome_procs"], ms[i]["full_procs"]) for i in pick) * 1.2)
    ax2.legend(loc="upper left", facecolor=BG_DARK, edgecolor="#334155", labelcolor=TEXT_LIGHT, fontsize=9.5)

    plt.tight_layout()
    fig.savefig(OUT_DIR / "3way-process-commit.png", facecolor=BG_DARK)
    plt.close(fig)
    print("[chart] Saved 3way-process-commit.png")

    # 4. Before/After Chart: Feather Full v0.2.0 -> v0.3.0 (WebView2 Host Rewrite Impact)
    if V020_JSON_PATH.is_file():
        old_data = json.loads(V020_JSON_PATH.read_text(encoding="utf-8"))
        old_ms = old_data["summary"]["milestones"]
        if len(old_ms) == len(ms):
            x3 = np.arange(len(labels))
            w3 = 0.25
            fig, (b1, b2) = plt.subplots(1, 2, figsize=(14.2, 5.8), dpi=160)
            fig.patch.set_facecolor(BG_DARK)

            style_axes(b1)
            old_ws = [m["full_ws_mb"] for m in old_ms]
            new_ws = [m["full_ws_mb"] for m in ms]
            chr_ws = [m["chrome_ws_mb"] for m in ms]
            for bars in (
                b1.bar(x3 - w3, old_ws, w3, label="Feather Full v0.2.0 (Before)", color="#64748b"),
                b1.bar(x3, new_ws, w3, label="Feather Full v1.0.0 (Rewritten Host)", color=SKY),
                b1.bar(x3 + w3, chr_ws, w3, label="Chrome 158", color=AMBER),
            ):
                for bar in bars:
                    h = bar.get_height()
                    b1.annotate(f"{h:.0f}", (bar.get_x() + bar.get_width() / 2, h), xytext=(0, 3), textcoords="offset points", ha="center", va="bottom", color=TEXT_LIGHT, fontsize=8.2, fontweight="bold")
            b1.set_xticks(x3)
            b1.set_xticklabels(["1 Tab", "5 Tabs", "10 Active", "10 Frozen", "Unload", "Close 9->1"][: len(ms)], color=TEXT_LIGHT, fontsize=9.5)
            b1.set_ylabel("Private Working Set (MiB)", color=TEXT_LIGHT, fontsize=11, fontweight="bold")
            b1.set_title("Feather Full v0.2.0 -> v1.0.0: Private Working Set", color=TEXT_LIGHT, fontsize=12, fontweight="bold")
            b1.set_ylim(0, max(chr_ws + old_ws + new_ws) * 1.28)
            b1.legend(loc="upper left", facecolor=BG_DARK, edgecolor="#334155", labelcolor=TEXT_LIGHT, fontsize=9.2)

            style_axes(b2)
            old_cm = [m["full_commit_mb"] for m in old_ms]
            new_cm = [m["full_commit_mb"] for m in ms]
            chr_cm = [m["chrome_commit_mb"] for m in ms]
            for bars in (
                b2.bar(x3 - w3, old_cm, w3, label="Feather Full v0.2.0 (Before)", color="#64748b"),
                b2.bar(x3, new_cm, w3, label="Feather Full v1.0.0 (Rewritten Host)", color=SKY),
                b2.bar(x3 + w3, chr_cm, w3, label="Chrome 158", color=AMBER),
            ):
                for bar in bars:
                    h = bar.get_height()
                    b2.annotate(f"{h:.0f}", (bar.get_x() + bar.get_width() / 2, h), xytext=(0, 3), textcoords="offset points", ha="center", va="bottom", color=TEXT_LIGHT, fontsize=8.2, fontweight="bold")
            b2.set_xticks(x3)
            b2.set_xticklabels(["1 Tab", "5 Tabs", "10 Active", "10 Frozen", "Unload", "Close 9->1"][: len(ms)], color=TEXT_LIGHT, fontsize=9.5)
            b2.set_ylabel("Private Commit (MiB)", color=TEXT_LIGHT, fontsize=11, fontweight="bold")
            b2.set_title("Feather Full v0.2.0 -> v1.0.0: Private Commit", color=TEXT_LIGHT, fontsize=12, fontweight="bold")
            b2.set_ylim(0, max(chr_cm + old_cm + new_cm) * 1.28)
            b2.legend(loc="upper left", facecolor=BG_DARK, edgecolor="#334155", labelcolor=TEXT_LIGHT, fontsize=9.2)

            plt.tight_layout()
            fig.savefig(OUT_DIR / "v100-vs-v020-improvement.png", facecolor=BG_DARK)
            plt.close(fig)
            print("[chart] Saved v100-vs-v020-improvement.png")


if __name__ == "__main__":
    plot_all()
