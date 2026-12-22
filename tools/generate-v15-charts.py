#!/usr/bin/env python3
"""
Generates 3 publication-quality, high-DPI (180 DPI) PNG charts from the JSON
report emitted by `tools/benchmark-suite.mjs` for unified Feather Browser v1.5.0
vs Google Chrome:

  1. v15-fleet-scaling.png        — Private RAM scaling across tab counts (line + bars)
                                    + RAM savings badges & Tabs-per-GB / binary footprint panel
  2. v15-agent-latency.png        — Horizontal grouped bar chart of Cold Start, First Page,
                                    Full 7-Step Agent Workflow, Screenshot, PDF Export,
                                    and Fetch Mock latencies (Feather Browser v1.5.0 vs Google Chrome)
  3. v15-capability-scorecard.png — Visual scorecard of Web Platform (12), CDP v1.5 Parity (16),
                                    Real-World Archetype Text Parity (5), and MCP Smoke checks

Usage:
  python tools/generate-v15-charts.py \
      --input target/benchmark-suite-report.json \
      --out-dir docs/benchmarks
"""

from __future__ import annotations

import argparse
import json
from pathlib import Path
from typing import Any

import matplotlib

matplotlib.use("Agg")
import matplotlib.pyplot as plt
import numpy as np

# Palette matching Feather Browser dark publication style
BG_DARK = "#0b111d"
CARD_DARK = "#111827"
BORDER_DARK = "#334155"
GRID_DARK = "#475569"
TEXT_LIGHT = "#f1f5f9"
TEXT_MUTED = "#94a3b8"
TEAL = "#2dd4bf"
SKY = "#38bdf8"
AMBER = "#fbbf24"
EMERALD = "#34d399"
EMERALD_BG = "#064e3b"
CORAL = "#f97316"
VIOLET = "#a78bfa"

FEATHER_LABEL = "Feather Browser v1.5.0"
CHROME_LABEL = "Google Chrome"
DPI = 180


def style_axes(ax: plt.Axes, grid_axis: str = "both") -> None:
    ax.set_facecolor(CARD_DARK)
    ax.tick_params(colors=TEXT_MUTED, labelsize=9.5)
    ax.grid(True, axis=grid_axis, linestyle="--", alpha=0.28, color=GRID_DARK)
    ax.set_axisbelow(True)
    for spine in ("top", "right"):
        ax.spines[spine].set_visible(False)
    for spine in ("left", "bottom"):
        ax.spines[spine].set_color(BORDER_DARK)


def add_badge(
    ax: plt.Axes,
    x: float,
    y: float,
    text: str,
    xytext: tuple[float, float] = (0, 18),
    color: str = EMERALD,
    bg: str = EMERALD_BG,
    edge: str = "#10b981",
    fontsize: float = 8.8,
) -> None:
    ax.annotate(
        text,
        (x, y),
        xytext=xytext,
        textcoords="offset points",
        ha="center",
        va="bottom",
        color=color,
        fontsize=fontsize,
        fontweight="bold",
        bbox=dict(boxstyle="round,pad=0.26", facecolor=bg, edgecolor=edge, linewidth=0.9),
    )


def plot_fleet_scaling(report: dict[str, Any], out_path: Path) -> None:
    p3 = report["pillar3_fleet_scaling"]
    feather = p3["feather"]
    chrome = p3.get("chrome")
    footprint = report.get("binary_footprint", {})

    f_pts = list(feather["points"])
    c_pts = list(chrome["points"]) if chrome else None

    tab_labels = [f"{p['tabs']} Tab" if p["tabs"] == 1 else f"{p['tabs']} Tabs" for p in f_pts]
    f_ram = [float(p["private_mb"]) for p in f_pts]
    c_ram = [float(p["private_mb"]) for p in c_pts] if c_pts else None

    # Include Feather's 1-click unloaded-background milestone if recorded
    unloaded = feather.get("after_unload_others")
    if unloaded and unloaded.get("private_mb") is not None:
        tab_labels.append(f"{unloaded['tabs']} Tabs\n(Hibernated BG)")
        f_ram.append(float(unloaded["private_mb"]))
        if c_ram is not None and len(c_ram) > 0:
            c_ram.append(c_ram[-1])

    fig, (ax1, ax2) = plt.subplots(
        1, 2, figsize=(14.6, 6.4), dpi=DPI, gridspec_kw={"width_ratios": [1.55, 1.0]}
    )
    fig.patch.set_facecolor(BG_DARK)

    # --- Left Panel: Grouped Bars + Trend Lines across Tab Counts ---
    style_axes(ax1, grid_axis="y")
    x = np.arange(len(tab_labels))

    if c_ram is not None:
        w = 0.34
        bars_f = ax1.bar(x - w / 2, f_ram, w, color=TEAL, alpha=0.88, label=FEATHER_LABEL)
        bars_c = ax1.bar(x + w / 2, c_ram, w, color=AMBER, alpha=0.85, label=CHROME_LABEL)

        # Draw scaling trend lines across the active tab points (excluding hibernated bar if appended)
        active_n = len(f_pts)
        ax1.plot(x[:active_n] - w / 2, f_ram[:active_n], color="#99f6e4", marker="o", linewidth=2.0, markersize=5.5, zorder=5)
        ax1.plot(x[:active_n] + w / 2, c_ram[:active_n], color="#fde68a", marker="s", linewidth=2.0, markersize=5.5, zorder=5)

        for idx, (bf, bc) in enumerate(zip(bars_f, bars_c)):
            hf, hc = bf.get_height(), bc.get_height()
            ax1.annotate(
                f"{hf:.1f} MB",
                (bf.get_x() + bf.get_width() / 2, hf),
                xytext=(0, 5),
                textcoords="offset points",
                ha="center",
                va="bottom",
                color=TEAL,
                fontsize=8.4,
                fontweight="bold",
            )
            ax1.annotate(
                f"{hc:.0f} MB",
                (bc.get_x() + bc.get_width() / 2, hc),
                xytext=(0, 5),
                textcoords="offset points",
                ha="center",
                va="bottom",
                color=AMBER,
                fontsize=8.4,
                fontweight="bold",
            )
            if hf > 0:
                ratio = hc / hf
                if ratio >= 1.05:
                    add_badge(ax1, x[idx], max(hf, hc), f"{ratio:.1f}x less RAM", xytext=(0, 22), fontsize=8.4)
                elif ratio <= 0.95:
                    add_badge(ax1, x[idx], max(hf, hc), f"{1/ratio:.1f}x", xytext=(0, 22), color=CORAL, bg="#431407", edge=CORAL, fontsize=8.4)
                else:
                    add_badge(ax1, x[idx], max(hf, hc), "~parity", xytext=(0, 22), color=SKY, bg="#0c4a6e", edge=SKY, fontsize=8.4)

        max_y = max(max(c_ram), max(f_ram), 1.0) * 1.30
    else:
        w = 0.45
        bars_f = ax1.bar(x, f_ram, w, color=TEAL, alpha=0.9, label=FEATHER_LABEL)
        active_n = len(f_pts)
        ax1.plot(x[:active_n], f_ram[:active_n], color="#99f6e4", marker="o", linewidth=2.2, markersize=6, zorder=5)
        for bf in bars_f:
            hf = bf.get_height()
            ax1.annotate(
                f"{hf:.1f} MB",
                (bf.get_x() + bf.get_width() / 2, hf),
                xytext=(0, 6),
                textcoords="offset points",
                ha="center",
                va="bottom",
                color=TEAL,
                fontsize=9.0,
                fontweight="bold",
            )
        max_y = max(f_ram + [1.0]) * 1.28

    ax1.set_xticks(x)
    ax1.set_xticklabels(tab_labels, color=TEXT_LIGHT, fontsize=9.6, fontweight="bold")
    ax1.set_ylabel("Full Process-Tree Private RAM (MB) — lower is better", color=TEXT_LIGHT, fontsize=10.5, fontweight="bold")
    ax1.set_title("Horizontal Tab Scaling: Private RAM Footprint", color=TEXT_LIGHT, fontsize=12.4, fontweight="bold", pad=12)
    ax1.set_ylim(0, max_y)
    ax1.legend(loc="upper left", facecolor=BG_DARK, edgecolor=BORDER_DARK, labelcolor=TEXT_LIGHT, fontsize=9.2)

    # --- Right Panel: Fleet Density (Tabs / GB RAM) + On-Disk Binary Size ---
    style_axes(ax2, grid_axis="x")
    f_tpg = feather.get("tabs_per_gb_ram") or 0
    f_marg = feather.get("marginal_mb_per_tab")
    f_bin = (footprint.get("feather") or {}).get("total_mb") or 0

    if chrome is not None:
        c_tpg = chrome.get("tabs_per_gb_ram") or 0
        c_marg = chrome.get("marginal_mb_per_tab")
        c_bin = (footprint.get("chrome") or {}).get("total_mb") or 0

        categories = ["Estimated Tabs\nper 1 GB RAM\n(higher is better)", "On-Disk Binary\nFootprint (MB)\n(lower is better)"]
        y = np.arange(len(categories))
        h = 0.32

        f_vals = [f_tpg, f_bin]
        c_vals = [c_tpg, c_bin]
        row_max = [max(f_tpg, c_tpg, 1), max(f_bin, c_bin, 1)]
        f_pct = [max(1.8, 100.0 * v / m) for v, m in zip(f_vals, row_max)]
        c_pct = [max(1.8, 100.0 * v / m) for v, m in zip(c_vals, row_max)]

        b_f = ax2.barh(y + h / 2, f_pct, h, color=TEAL, label=FEATHER_LABEL)
        b_c = ax2.barh(y - h / 2, c_pct, h, color=AMBER, label=CHROME_LABEL)

        f_texts = [f"{int(f_tpg)} tabs/GB", f"{f_bin:.2f} MB"]
        c_texts = [f"{int(c_tpg)} tabs/GB", f"{c_bin:.0f} MB"]
        for bar, txt in zip(b_f, f_texts):
            ax2.annotate(
                txt,
                (bar.get_width(), bar.get_y() + bar.get_height() / 2),
                xytext=(6, 0),
                textcoords="offset points",
                va="center",
                ha="left",
                color=TEAL,
                fontsize=9.4,
                fontweight="bold",
            )
        for bar, txt in zip(b_c, c_texts):
            ax2.annotate(
                txt,
                (bar.get_width(), bar.get_y() + bar.get_height() / 2),
                xytext=(6, 0),
                textcoords="offset points",
                va="center",
                ha="left",
                color=AMBER,
                fontsize=9.4,
                fontweight="bold",
            )

        ax2.set_yticks(y)
        ax2.set_yticklabels(categories, color=TEXT_LIGHT, fontsize=9.8, fontweight="bold")
        ax2.set_xlim(0, 148)
        ax2.set_xticks([])
        ax2.set_title("Fleet Density & Deployment Footprint", color=TEXT_LIGHT, fontsize=12.4, fontweight="bold", pad=12)

        tpg_ratio = (f_tpg / c_tpg) if c_tpg > 0 else 0
        bin_ratio = (c_bin / f_bin) if f_bin > 0 else 0
        summary_lines = []
        if f_marg is not None and c_marg is not None:
            summary_lines.append(f"Marginal RAM/tab: Feather {f_marg:.2f} MB vs Chrome {c_marg:.2f} MB")
        adv_parts = []
        if tpg_ratio > 0:
            adv_parts.append(f"Density: {tpg_ratio:.1f}x tabs/GB")
        if bin_ratio > 0:
            adv_parts.append(f"Binary: {bin_ratio:.0f}x smaller")
        if adv_parts:
            summary_lines.append("   |   ".join(adv_parts))
        summary_txt = "\n".join(summary_lines)
        if summary_txt:
            ax2.text(
                0.5,
                -0.16,
                summary_txt,
                transform=ax2.transAxes,
                ha="center",
                va="top",
                color=EMERALD,
                fontsize=8.6,
                fontweight="bold",
                bbox=dict(boxstyle="round,pad=0.35", facecolor=EMERALD_BG, edgecolor="#10b981", linewidth=0.9),
            )
    else:
        metrics = ["Tabs / 1 GB RAM", "Binary Size (MB)", "Marginal MB/Tab"]
        y = np.arange(len(metrics))
        bars = ax2.barh(y, [100, 100, 100], 0.45, color=[TEAL, SKY, VIOLET], alpha=0.85)
        labels_txt = [f"{int(f_tpg)} tabs/GB", f"{f_bin:.2f} MB", f"{(f_marg or 0):.2f} MB/tab"]
        for bar, txt in zip(bars, labels_txt):
            ax2.text(50, bar.get_y() + bar.get_height() / 2, txt, ha="center", va="center", color=BG_DARK, fontsize=10.5, fontweight="bold")
        ax2.set_yticks(y)
        ax2.set_yticklabels(metrics, color=TEXT_LIGHT, fontsize=9.8, fontweight="bold")
        ax2.set_xticks([])
        ax2.set_xlim(0, 108)
        ax2.set_title("Feather Fleet Density Metrics", color=TEXT_LIGHT, fontsize=12.4, fontweight="bold", pad=12)

    env = report.get("environment", {})
    fig.suptitle(
        f"{FEATHER_LABEL} vs {CHROME_LABEL} — Fleet Density & Tab Scaling ({env.get('platform', '')}-{env.get('arch', '')})",
        color=TEXT_LIGHT,
        fontsize=13.8,
        fontweight="bold",
        y=0.98,
    )
    plt.tight_layout(rect=[0, 0.05, 1, 0.93])
    fig.savefig(out_path, facecolor=BG_DARK, dpi=DPI)
    plt.close(fig)
    print(f"[chart] Saved {out_path}")


def plot_agent_latency(report: dict[str, Any], out_path: Path) -> None:
    p2 = report["pillar2_latency"]
    f = p2["feather"]
    c = p2.get("chrome")
    runs = p2.get("runs", 1)

    metrics = [
        ("Cold Start\n(CDP Ready)", "cold_start_cdp_ready_ms"),
        ("First Page\nLoad (Cold)", "cold_start_first_page_ms"),
        ("Full 7-Step\nAgent Workflow", "agent_e2e_workflow_ms"),
        ("Viewport PNG\nScreenshot", "op_screenshot_ms"),
        ("PDF Export\n(printToPDF)", "op_pdf_export_ms"),
        ("Fetch Intercept\nMock (CDP)", "op_fetch_mock_ms"),
    ]

    labels = [m[0] for m in metrics]
    f_vals = [float(f.get(m[1]) or 0.0) for m in metrics]
    c_vals = [float(c.get(m[1]) or 0.0) for m in metrics] if c else None

    fig, ax = plt.subplots(figsize=(13.8, 6.9), dpi=DPI)
    fig.patch.set_facecolor(BG_DARK)
    style_axes(ax, grid_axis="x")

    y = np.arange(len(labels))[::-1]

    if c_vals is not None:
        h = 0.35
        bars_f = ax.barh(y + h / 2, f_vals, h, color=TEAL, label=FEATHER_LABEL)
        bars_c = ax.barh(y - h / 2, c_vals, h, color=AMBER, label=CHROME_LABEL)
        max_x = max(max(f_vals), max(c_vals), 1.0)

        for idx, (bf, bc) in enumerate(zip(bars_f, bars_c)):
            wf, wc = bf.get_width(), bc.get_width()
            ax.annotate(
                f"{wf:.1f} ms",
                (wf, bf.get_y() + bf.get_height() / 2),
                xytext=(6, 0),
                textcoords="offset points",
                va="center",
                ha="left",
                color=TEAL,
                fontsize=9.2,
                fontweight="bold",
            )
            ax.annotate(
                f"{wc:.1f} ms",
                (wc, bc.get_y() + bc.get_height() / 2),
                xytext=(6, 0),
                textcoords="offset points",
                va="center",
                ha="left",
                color=AMBER,
                fontsize=9.2,
                fontweight="bold",
            )
            if wf > 0 and wc > 0:
                ratio = wc / wf
                badge_txt = f"{ratio:.2f}x faster" if ratio >= 1.05 else (f"{1/ratio:.2f}x slower" if ratio <= 0.95 else "~parity")
                badge_col = EMERALD if ratio >= 1.05 else (CORAL if ratio <= 0.95 else SKY)
                badge_bg = EMERALD_BG if ratio >= 1.05 else ("#431407" if ratio <= 0.95 else "#0c4a6e")
                ax.text(
                    max_x * 1.25,
                    y[idx],
                    badge_txt,
                    ha="center",
                    va="center",
                    color=badge_col,
                    fontsize=8.8,
                    fontweight="bold",
                    bbox=dict(boxstyle="round,pad=0.25", facecolor=badge_bg, edgecolor=badge_col, linewidth=0.8),
                )
        ax.set_xlim(0, max_x * 1.38)
    else:
        h = 0.5
        bars_f = ax.barh(y, f_vals, h, color=TEAL, label=FEATHER_LABEL)
        max_x = max(f_vals + [1.0])
        for bf in bars_f:
            wf = bf.get_width()
            ax.annotate(
                f"{wf:.1f} ms",
                (wf, bf.get_y() + bf.get_height() / 2),
                xytext=(6, 0),
                textcoords="offset points",
                va="center",
                ha="left",
                color=TEAL,
                fontsize=9.5,
                fontweight="bold",
            )
        ax.set_xlim(0, max_x * 1.24)

    ax.set_yticks(y)
    ax.set_yticklabels(labels, color=TEXT_LIGHT, fontsize=10, fontweight="bold")
    ax.set_xlabel("Median Latency (ms) — lower is better", color=TEXT_LIGHT, fontsize=10.5, fontweight="bold")
    ax.set_title(
        f"{FEATHER_LABEL} vs {CHROME_LABEL} — AI Agent Operations & Cold-Start Latency (Median of {runs} Run{'s' if runs != 1 else ''})",
        color=TEXT_LIGHT,
        fontsize=12.6,
        fontweight="bold",
        pad=32,
    )
    ax.legend(
        loc="upper center",
        bbox_to_anchor=(0.5, 1.075),
        ncol=2,
        facecolor=BG_DARK,
        edgecolor=BORDER_DARK,
        labelcolor=TEXT_LIGHT,
        fontsize=9.6,
        frameon=True,
    )

    foot_parts = [f"Warm Navigate: Feather {f.get('op_navigate_ms')} ms"]
    if c:
        foot_parts[0] += f" vs Chrome {c.get('op_navigate_ms')} ms"
    dom_part = f"DOM Extract: Feather {f.get('op_dom_extract_ms')} ms"
    if c:
        dom_part += f" vs Chrome {c.get('op_dom_extract_ms')} ms"
    foot_parts.append(dom_part)
    fig.text(0.5, 0.015, "   |   ".join(foot_parts), ha="center", color=TEXT_MUTED, fontsize=9.0)

    plt.tight_layout(rect=[0, 0.04, 1, 1])
    fig.savefig(out_path, facecolor=BG_DARK, dpi=DPI)
    plt.close(fig)
    print(f"[chart] Saved {out_path}")


def plot_capability_scorecard(report: dict[str, Any], out_path: Path) -> None:
    p1 = report["pillar1_capability"]
    p4 = report["pillar4_archetypes"]
    mcp = report.get("mcp_smoke") or {}

    f1 = p1["feather"]
    c1 = p1.get("chrome")
    f4 = p4["feather"]
    c4 = p4.get("chrome")

    fig, (ax1, ax2) = plt.subplots(
        1, 2, figsize=(14.6, 6.4), dpi=DPI, gridspec_kw={"width_ratios": [1.08, 1.12]}
    )
    fig.patch.set_facecolor(BG_DARK)

    # --- Left Panel: Suite Pass Rates (Web Platform, CDP v1.5, Archetype PNGs, MCP Suites) ---
    style_axes(ax1, grid_axis="x")
    web_f = f1["web_platform"]
    cdp_f = f1["cdp_v15"]

    rows = [
        ("Web Platform\n(12 Checks)", web_f["passed"], web_f["total"], c1["web_platform"]["passed"] if c1 else None, c1["web_platform"]["total"] if c1 else None, "browser"),
        ("CDP v1.5 Parity\n(16 Checks)", cdp_f["passed"], cdp_f["total"], c1["cdp_v15"]["passed"] if c1 else None, c1["cdp_v15"]["total"] if c1 else None, "browser"),
        ("Archetype PNGs\n(5 Sites)", f4["screenshots_valid"], f4["total"], c4["screenshots_valid"] if c4 else None, c4["total"] if c4 else None, "browser"),
    ]
    if mcp.get("ran"):
        t_cnt = mcp.get("tools_count", 46)
        c_pass = mcp.get("checks_passed", 0)
        c_tot = mcp.get("checks_total", max(c_pass, 1))
        rows.append((f"MCP Native\n({t_cnt} Tools)", c_pass, c_tot, None, None, "mcp"))
        compat = mcp.get("compat") or {}
        if compat.get("ran"):
            cm_pass = compat.get("checks_passed", 0)
            cm_tot = compat.get("checks_total", max(cm_pass, 1))
            rows.append(("MCP Playwright\n(57 Tools)", cm_pass, cm_tot, None, None, "mcp"))
        devtools = mcp.get("devtools") or {}
        if devtools.get("ran"):
            dt_pass = devtools.get("checks_passed", 0)
            dt_tot = devtools.get("checks_total", max(dt_pass, 1))
            rows.append(("MCP DevTools\n(32 Tools)", dt_pass, dt_tot, None, None, "mcp"))

    y = np.arange(len(rows))[::-1]
    h = 0.34
    seen_mcp_legend = False

    for idx, (label, fp, ft, cp, ct, kind) in enumerate(rows):
        f_pct = (100.0 * fp / ft) if ft else 0.0
        if cp is not None and ct:
            c_pct = 100.0 * cp / ct
            ax1.barh(y[idx] + h / 2, f_pct, h, color=TEAL, label=FEATHER_LABEL if idx == 0 else "")
            ax1.barh(y[idx] - h / 2, c_pct, h, color=AMBER, label=CHROME_LABEL if idx == 0 else "")
            ax1.annotate(
                f"{fp}/{ft} ({f_pct:.0f}%)",
                (f_pct, y[idx] + h / 2),
                xytext=(6, 0),
                textcoords="offset points",
                va="center",
                color=TEAL,
                fontsize=8.9,
                fontweight="bold",
            )
            ax1.annotate(
                f"{cp}/{ct} ({c_pct:.0f}%)",
                (c_pct, y[idx] - h / 2),
                xytext=(6, 0),
                textcoords="offset points",
                va="center",
                color=AMBER,
                fontsize=8.9,
                fontweight="bold",
            )
        else:
            is_mcp = kind == "mcp"
            lbl = ""
            if is_mcp and not seen_mcp_legend:
                lbl = "Feather MCP Suite"
                seen_mcp_legend = True
            elif not is_mcp and idx == 0:
                lbl = FEATHER_LABEL
            bar_color = SKY if is_mcp else TEAL
            ax1.barh(y[idx], f_pct, 0.44, color=bar_color, label=lbl)
            ax1.annotate(
                f"{fp}/{ft} ({f_pct:.0f}%)",
                (f_pct, y[idx]),
                xytext=(6, 0),
                textcoords="offset points",
                va="center",
                color=bar_color,
                fontsize=9.0,
                fontweight="bold",
            )

    ax1.set_yticks(y)
    ax1.set_yticklabels([r[0] for r in rows], color=TEXT_LIGHT, fontsize=9.6, fontweight="bold")
    ax1.set_xlim(0, 144)
    ax1.set_xticks([0, 25, 50, 75, 100])
    ax1.set_xticklabels(["0%", "25%", "50%", "75%", "100%"], color=TEXT_MUTED)
    ax1.set_xlabel("Pass Rate (%)", color=TEXT_LIGHT, fontsize=10, fontweight="bold")
    ax1.set_title("Protocol & Platform Verification Matrix", color=TEXT_LIGHT, fontsize=12.2, fontweight="bold", pad=12)
    ax1.legend(
        loc="upper center",
        bbox_to_anchor=(0.5, -0.15),
        ncol=3,
        facecolor=BG_DARK,
        edgecolor=BORDER_DARK,
        labelcolor=TEXT_LIGHT,
        fontsize=8.5,
        frameon=True,
    )

    # --- Right Panel: 5 Real-World Archetype Text Parity & Load Latency ---
    style_axes(ax2, grid_axis="x")
    archs = f4["archetypes"]
    a_labels = [a["label"] for a in archs]
    y2 = np.arange(len(a_labels))[::-1]

    has_parity = any(a.get("text_parity_pct") is not None for a in archs)
    if has_parity:
        parities = [float(a.get("text_parity_pct") or 0.0) for a in archs]
        bars = ax2.barh(y2, parities, 0.52, color=EMERALD, alpha=0.88)
        for bar, a in zip(bars, archs):
            p_val = bar.get_width()
            l_ms = a.get("load_ms")
            ax2.annotate(
                f"{p_val:.1f}%  ({l_ms:.0f} ms)",
                (p_val, bar.get_y() + bar.get_height() / 2),
                xytext=(6, 0),
                textcoords="offset points",
                va="center",
                ha="left",
                color=TEXT_LIGHT,
                fontsize=9.0,
                fontweight="bold",
            )
        ax2.set_xlim(0, 142)
        ax2.set_xticks([0, 25, 50, 75, 100])
        ax2.set_xticklabels(["0%", "25%", "50%", "75%", "100%"], color=TEXT_MUTED)
        ax2.set_xlabel(f"Normalized Visible Text Parity vs {CHROME_LABEL} (%)", color=TEXT_LIGHT, fontsize=10, fontweight="bold")
        avg_p = f4.get("avg_text_parity_pct")
        ax2.set_title(
            f"Real-World Archetype Parity (Avg: {avg_p:.1f}%)" if avg_p is not None else "Real-World Archetype Parity",
            color=TEXT_LIGHT,
            fontsize=12.2,
            fontweight="bold",
            pad=12,
        )
    else:
        loads = [float(a.get("load_ms") or 0.0) for a in archs]
        bars = ax2.barh(y2, loads, 0.52, color=TEAL, alpha=0.9)
        max_l = max(loads + [1.0])
        for bar, a in zip(bars, archs):
            ax2.annotate(
                f"{bar.get_width():.1f} ms ({a.get('extracted_chars', 0)} chars)",
                (bar.get_width(), bar.get_y() + bar.get_height() / 2),
                xytext=(6, 0),
                textcoords="offset points",
                va="center",
                ha="left",
                color=TEXT_LIGHT,
                fontsize=8.8,
                fontweight="bold",
            )
        ax2.set_xlim(0, max_l * 1.48)
        ax2.set_xlabel("Page Load Time (ms)", color=TEXT_LIGHT, fontsize=10, fontweight="bold")
        ax2.set_title("Real-World Archetype Load Performance", color=TEXT_LIGHT, fontsize=12.2, fontweight="bold", pad=12)

    ax2.set_yticks(y2)
    ax2.set_yticklabels(a_labels, color=TEXT_LIGHT, fontsize=9.8, fontweight="bold")

    fig.suptitle(
        f"{FEATHER_LABEL} — Functional Capability & Real-World Parity Scorecard",
        color=TEXT_LIGHT,
        fontsize=13.8,
        fontweight="bold",
        y=0.98,
    )
    plt.tight_layout(rect=[0, 0.08, 1, 0.93])
    fig.savefig(out_path, facecolor=BG_DARK, dpi=DPI)
    plt.close(fig)
    print(f"[chart] Saved {out_path}")


def main() -> None:
    parser = argparse.ArgumentParser(description="Generate Feather Browser v1.5.0 benchmark charts.")
    parser.add_argument(
        "--input",
        default="target/benchmark-suite-report.json",
        help="Path to benchmark-suite.mjs JSON report",
    )
    parser.add_argument(
        "--out-dir",
        default="docs/benchmarks",
        help="Output directory for PNG charts",
    )
    args = parser.parse_args()

    in_path = Path(args.input).resolve()
    out_dir = Path(args.out_dir).resolve()
    if not in_path.is_file():
        raise SystemExit(f"ERROR: Input JSON not found: {in_path}")

    report = json.loads(in_path.read_text(encoding="utf-8"))
    out_dir.mkdir(parents=True, exist_ok=True)

    plot_fleet_scaling(report, out_dir / "v15-fleet-scaling.png")
    plot_agent_latency(report, out_dir / "v15-agent-latency.png")
    plot_capability_scorecard(report, out_dir / "v15-capability-scorecard.png")


if __name__ == "__main__":
    main()
