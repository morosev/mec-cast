#!/usr/bin/env python3
"""Compare the time a frame spends in each section of the 5G path, as an SVG.

    python3 tools/ran_delays.py runs/<run_id>/trace-join/frames.csv --out delays.svg

`frames.csv` comes from trace-join, live or offline (ran/trace-join/README.md).
A section is the time between two neighbouring measuring points, taken from
the frame's last packet at each. So the sections of one frame add up to its
whole way, and the last two columns can say what share each one has.

The sections differ by five orders of magnitude, so each is a dot (the median)
on a line (p5 to p95) over a logarithmic axis: every step to the right is ten
times longer. A length on that axis is no amount of time, so the strip above
each panel shows the same sections to scale.

Only frames seen at every point count; a point no tap covered is left out, and
its neighbours make one section. Standard library only.
"""

from __future__ import annotations

import argparse
import csv
import math
import sys
from pathlib import Path

PATHS = {
    "uplink": ["app", "ue", "du_first", "du_done", "f1u", "cu_rx", "cu_out", "n3", "n6"],
    "downlink": ["app", "n6", "n3", "cu_rx", "cu_out", "f1u", "du_first", "ue"],
}
#: What happens between two points, and where: a key of COLOURS.
SECTIONS = {
    "uplink": {
        ("app", "ue"): ("App to the UE's 5G interface", "ends"),
        ("ue", "du_first"): ("Waiting in the UE for radio grants", "radio"),
        ("du_first", "du_done"): ("Arriving over the air, piece by piece", "radio"),
        ("du_done", "f1u"): ("DU sends it on", "ran"),
        ("f1u", "cu_rx"): ("F1-U link to the CU", "ran"),
        ("cu_rx", "cu_out"): ("CU: PDCP", "ran"),
        ("cu_out", "n3"): ("CU sends it on", "ran"),
        ("n3", "n6"): ("Core: UPF", "core"),
    },
    "downlink": {
        ("app", "n6"): ("Edge app to N6", "ends"),
        ("n6", "n3"): ("Core: UPF", "core"),
        ("n3", "cu_rx"): ("N3 link to the CU", "ran"),
        ("cu_rx", "cu_out"): ("CU: PDCP", "ran"),
        ("cu_out", "f1u"): ("CU sends it on", "ran"),
        ("f1u", "du_first"): ("F1-U link and the DU's queue", "radio"),
        ("du_first", "ue"): ("Over the air, to the UE's interface", "radio"),
    },
}
COLOURS = {
    "ends": ("#00a888", "end hosts"),
    "radio": ("#e2621b", "radio: queue and air"),
    "ran": ("#257de0", "inside DU and CU"),
    "core": ("#4a3aa7", "5G core"),
}
INK, INK_2, RULE = "#23201D", "#6A645C", "#E3DDD3"
NAMES = {
    "app": "app",
    "ue": "UE",
    "du_first": "DU first",
    "du_done": "DU done",
    "f1u": "F1-U",
    "cu_rx": "CU in",
    "cu_out": "CU out",
    "n3": "N3",
    "n6": "N6",
}


def quantile(values: list[float], q: float) -> float:
    """The nearest rank, as trace-join takes it."""
    v = sorted(values)
    return v[min(max(math.ceil(q * len(v)), 1), len(v)) - 1]


def sections(rows: list[dict], direction: str) -> tuple[list[dict], list[float]]:
    """Each section's delays in ns, and each counted frame's whole way."""
    rows = [r for r in rows if r["dir"] == direction]
    path = [s for s in PATHS[direction] if sum(bool(r[f"last_{s}"]) for r in rows) * 2 > len(rows)]
    rows = [r for r in rows if all(r[f"last_{s}"] for s in path)]
    if not rows or len(path) < 2:
        return [], []
    at = [{s: int(r[f"last_{s}"]) for s in path} for r in rows]
    out = []
    for a, b in zip(path, path[1:]):
        name, where = SECTIONS[direction].get((a, b), (f"{NAMES[a]} to {NAMES[b]}", "ran"))
        out.append(
            {"from": a, "to": b, "name": name, "where": where, "ns": [t[b] - t[a] for t in at]}
        )
    return out, [t[path[-1]] - t[path[0]] for t in at]


def human(ns: float) -> str:
    if abs(ns) < 999_500:
        us = ns / 1e3
        return f"{us:.1f} µs" if abs(us) < 9.95 else f"{us:.0f} µs"
    ms = ns / 1e6
    return f"{ms:.1f} ms" if abs(ms) < 99.95 else f"{ms:.0f} ms"


def percent(x: float) -> str:
    if x < 0.0001:
        return "<0.01 %"
    return f"{x:.2%}".replace("%", " %") if x < 0.01 else f"{x:.0%}".replace("%", " %")


def esc(s: str) -> str:
    return s.replace("&", "&amp;").replace("<", "&lt;")


def svg(panels: list[tuple[str, list[dict], list[float]]], title: str) -> str:
    left, plot_w, row_h, width = 392, 560, 34, 1180
    right = left + plot_w
    # Whole decades around every range; a delay of 0 or less sits on the edge.
    ranges = [(quantile(s["ns"], 0.05), quantile(s["ns"], 0.95)) for _, ss, _ in panels for s in ss]
    lo = math.floor(math.log10(max(min(a for a, _ in ranges), 1000)))
    hi = math.ceil(math.log10(max(max(b for _, b in ranges), 10_000)))

    def x(ns: float) -> float:
        return left + plot_w * (math.log10(min(max(ns, 10**lo), 10**hi)) - lo) / (hi - lo)

    out: list[str] = []

    def text(tx: float, ty: float, s: str, size: int = 12, fill: str = INK, **kw: str) -> None:
        attrs = "".join(f' {k.replace("_", "-")}="{v}"' for k, v in kw.items())
        out.append(f'<text x="{tx:.1f}" y="{ty:.1f}" font-size="{size}" fill="{fill}"{attrs}>{esc(s)}</text>')

    text(24, 36, title, 20, font_weight="bold")
    text(24, 58, "Dot: median. Line: p5 to p95. Each step to the right is ten times longer.", 13, INK_2)
    lx = 24.0
    for colour, name in COLOURS.values():
        out.append(f'<circle cx="{lx + 5}" cy="78" r="5" fill="{colour}"/>')
        text(lx + 15, 82, name, 12, INK_2)
        lx += 34 + 6.6 * len(name)
    y = 108.0
    for direction, ss, total in panels:
        mean_total = sum(total) / len(total)
        shares = [sum(s["ns"]) / len(total) / mean_total for s in ss]
        top = max(range(len(ss)), key=shares.__getitem__)
        text(24, y + 14, direction.capitalize(), 16, font_weight="bold")
        text(
            24 + 11 * len(direction),
            y + 14,
            f"{human(quantile(total, 0.5))} per frame (median of {len(total):,}); "
            f"{percent(shares[top])} of it: {ss[top]['name']}",
            13,
            INK_2,
        )
        # To scale, across the whole width: what the log axis cannot show.
        y += 28
        sx, full = 24.0, width - 48
        for s, share in zip(ss, shares):
            w = max(share, 0) * full
            out.append(
                f'<rect x="{sx:.2f}" y="{y}" width="{max(w - (1 if w > 4 else 0), 0):.2f}" height="14" '
                f'fill="{COLOURS[s["where"]][0]}"><title>{esc(s["name"] + ": " + percent(share))}</title></rect>'
            )
            sx += w
        text(24, y + 28, "the same time, to scale", 11, INK_2)
        text(right + 70, y + 28, "median", 11, INK_2, text_anchor="end")
        text(width - 24, y + 28, "share of the time", 11, INK_2, text_anchor="end")
        y += 36
        bottom = y + row_h * len(ss)
        for e in range(lo, hi + 1):
            gx = x(10**e)
            out.append(f'<line x1="{gx:.1f}" y1="{y}" x2="{gx:.1f}" y2="{bottom}" stroke="{RULE}"/>')
            unit = f"{10 ** (e - 3)} µs" if e < 6 else f"{10 ** (e - 6)} ms" if e < 9 else f"{10 ** (e - 9)} s"
            text(gx, bottom + 16, unit, 11, INK_2, text_anchor="middle")
        for i, (s, share) in enumerate(zip(ss, shares)):
            cy = y + row_h * i + row_h / 2
            p5, p50, p95 = (quantile(s["ns"], q) for q in (0.05, 0.5, 0.95))
            colour = COLOURS[s["where"]][0]
            points = f"{NAMES[s['from']]} → {NAMES[s['to']]}"
            text(24, cy + 1, s["name"], 13)
            text(24, cy + 14, points, 10, INK_2)
            out.append(
                f"<g><title>{esc(s['name'])} ({points}): p5 {human(p5)}, median {human(p50)}, "
                f'p95 {human(p95)}</title><rect x="{left}" y="{cy - row_h / 2:.1f}" width="{plot_w}" '
                f'height="{row_h}" fill="white" fill-opacity="0"/>'
                f'<line x1="{x(p5):.1f}" y1="{cy:.1f}" x2="{x(p95):.1f}" y2="{cy:.1f}" stroke="{colour}" '
                f'stroke-width="5" stroke-opacity="0.35" stroke-linecap="round"/>'
                f'<circle cx="{x(p50):.1f}" cy="{cy:.1f}" r="7" fill="{colour}" stroke="white" '
                'stroke-width="2"/></g>'
            )
            weight = "bold" if i == top else "normal"
            text(right + 70, cy + 4, human(p50), 13, text_anchor="end", font_weight=weight)
            text(width - 24, cy + 4, percent(share), 13, text_anchor="end", font_weight=weight)
        y = bottom + 48
    head = (
        f'<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="{y - 16:.0f}" '
        f'viewBox="0 0 {width} {y - 16:.0f}" font-family="Arial, sans-serif">'
        f'<rect width="{width}" height="{y - 16:.0f}" fill="white"/>'
    )
    return "\n".join([head, *out, "</svg>"])


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("frames_csv", type=Path)
    ap.add_argument("--title", default="Where a frame's time goes on the 5G path")
    ap.add_argument("--out", type=Path, default=Path("delays.svg"))
    a = ap.parse_args(argv)
    with a.frames_csv.open(newline="") as f:
        rows = list(csv.DictReader(f))
    panels = [(d, *sections(rows, d)) for d in PATHS]
    panels = [p for p in panels if p[1]]
    if not panels:
        ap.error(f"{a.frames_csv} has no frame seen at every measuring point")
    a.out.write_text(svg(panels, a.title))
    for direction, ss, total in panels:
        print(f"{direction}: {len(total)} frames, median {human(quantile(total, 0.5))}")
        for s in ss:
            share = sum(s["ns"]) / sum(total)
            print(f"  {s['name']:<40} {human(quantile(s['ns'], 0.5)):>9} {percent(share):>9}")
    print(f"wrote {a.out}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
