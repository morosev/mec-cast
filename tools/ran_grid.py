#!/usr/bin/env python3
"""Draw the DU's PRB x slot grid from tbs.csv, as an SVG.

    python3 tools/ran_grid.py runs/<run_id>/trace-join/tbs.csv --at 12.5 --slots 200 --out grid.svg
    python3 tools/ran_grid.py runs/<run_id>/trace-join/tbs.csv --colour frame --out frames.svg

`tbs.csv` comes from the offline trace-join, or `ran-collector tbs`
(ran/collector/README.md). Each transmission is a box: its slot across, its
PRBs up, uplink above and downlink below. By default the colour says what
happened (`--colour outcome`):

- new data, decoded or acknowledged;
- a HARQ retransmission that got through;
- a transmission that failed (CRC KO or NACK);
- no outcome in the trace.

With `--colour frame` it says which application frame (point cloud, video
frame) the transmission carried, from the columns only trace-join adds. The
colours repeat, so they only tell neighbours apart: the number above a frame's
first box names it, its `env_seq` where it has one. A frame and the result
sent back for it share both. A box that carried several frames is split, the
oldest at the left; the split is not to scale. A red outline is a failed
transmission; grey carried no known frame.

A box's label is its MCS and, where the trace has them, its RNTI's last hex
digit when the window holds more than one UE. `--at` is seconds after the
first grant in the file; the window starts at the first grant at or after it.
The slot axis counts across SFN wraps (10.24 s). Standard library only.
"""

from __future__ import annotations

import argparse
import csv
import sys
from pathlib import Path

SFN_PERIOD = 1024
COLOURS = {
    "new": "#7A9E7E",
    "retx": "#C48F2C",
    "fail": "#B5483B",
    "none": "#B8B8B8",
}
LEGEND = [
    ("new", "new data, through"),
    ("retx", "retransmission, through"),
    ("fail", "failed (CRC KO / NACK)"),
    ("none", "no outcome traced"),
]
FRAME_COLOURS = ["#2a78d6", "#1baf7a", "#eda100", "#4a3aa7"]
FRAME_LEGEND = [
    ("none", "no known frame"),
    ("fail", "red outline: failed"),
]


def frames(r: dict) -> list[str]:
    """The frames a row carried, by the name to show: the `env_seq`s, or for
    frames without one (video) the frame's last part, its RTP timestamp."""
    ids, seqs = r["frame"].split(), r["env_seq"].split()
    return seqs if len(seqs) == len(ids) else [i.rsplit(":", 1)[-1] for i in ids]


def frame_colours(rows: list[dict]) -> dict[str, str]:
    """Each frame's colour, by its first appearance in the whole file, so that
    it keeps it in every window."""
    order = dict.fromkeys(f for r in rows for f in frames(r))
    return {f: FRAME_COLOURS[i % len(FRAME_COLOURS)] for i, f in enumerate(order)}


def load(path: Path) -> list[dict]:
    """The rows in grant order, each with `abs_slot` counted across SFN wraps."""
    with path.open(newline="") as f:
        rows = list(csv.DictReader(f))
    rows.sort(key=lambda r: int(r["t_ns"]))
    wraps, last_sfn, top_slot = 0, None, 0
    for r in rows:
        sfn = int(r["sfn"])
        if last_sfn is not None and sfn + SFN_PERIOD // 2 < last_sfn:
            wraps += 1
        last_sfn = sfn
        top_slot = max(top_slot, int(r["slot"]))
        r["_wraps"] = wraps
    # Slots per frame from the largest slot index: 10 at 15 kHz, 20 at 30 kHz...
    spf = next(n for n in (10, 20, 40, 80, 160) if n > top_slot)
    for r in rows:
        r["abs_slot"] = (r["_wraps"] * SFN_PERIOD + int(r["sfn"])) * spf + int(r["slot"])
    return rows


def kind(r: dict) -> str:
    if r["ok"] == "":
        return "none"
    if r["ok"] == "0":
        return "fail"
    return "new" if r["new_data"] == "1" else "retx"


def window(rows: list[dict], at_s: float, n_slots: int) -> list[dict]:
    if not rows:
        return []
    t0 = int(rows[0]["t_ns"]) + int(at_s * 1e9)
    start = next((r["abs_slot"] for r in rows if int(r["t_ns"]) >= t0), None)
    if start is None:
        return []
    return [r for r in rows if start <= r["abs_slot"] < start + n_slots]


def esc(s: str) -> str:
    return s.replace("&", "&amp;").replace("<", "&lt;")


def svg(rows: list[dict], n_slots: int, title: str, by_frame: dict[str, str] | None = None) -> str:
    """Two panels, uplink over downlink; PRBs up, slots across. `by_frame`:
    `frame_colours`' answer, to colour by frame instead of by outcome."""
    if not rows:
        return '<svg xmlns="http://www.w3.org/2000/svg" width="400" height="40"><text x="10" y="25">no transmissions in the window</text></svg>'
    start = min(r["abs_slot"] for r in rows)
    nprb = max(int(r["prb_start"]) + int(r["prb_len"]) for r in rows)
    multi_ue = len({r["rnti"] for r in rows}) > 1
    cell_w, prb_h = 9, max(1.0, 160 / nprb)
    left, top, gap = 60, 40, 40
    panel_h = nprb * prb_h
    width = left + n_slots * cell_w + 20
    height = top + 2 * panel_h + gap + 70
    out = [
        f'<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="{height:.0f}" '
        'font-family="Arial" font-size="10">',
        f'<rect width="{width}" height="{height:.0f}" fill="white"/>',
        f'<text x="{left}" y="20" font-size="13">{esc(title)}</text>',
    ]
    by_slot = {r["abs_slot"]: r for r in rows}
    for p, (name, d) in enumerate((("uplink (PUSCH)", "0"), ("downlink (PDSCH)", "1"))):
        y0 = top + p * (panel_h + gap)
        out.append(
            f'<rect x="{left}" y="{y0:.1f}" width="{n_slots * cell_w}" height="{panel_h:.1f}" '
            'fill="none" stroke="#999" stroke-width="0.5"/>'
        )
        out.append(
            f'<text x="{left - 6}" y="{y0 + panel_h / 2:.1f}" text-anchor="end" '
            f'transform="rotate(-90 {left - 30} {y0 + panel_h / 2:.1f})">{name}</text>'
        )
        out.append(f'<text x="{left - 4}" y="{y0 + panel_h:.1f}" text-anchor="end">0</text>')
        out.append(f'<text x="{left - 4}" y="{y0 + 8:.1f}" text-anchor="end">{nprb}</text>')
        named, label_end = set(), 0.0
        for r in rows:
            if r["dir"] != d:
                continue
            x = left + (r["abs_slot"] - start) * cell_w
            ps, pl = int(r["prb_start"]), int(r["prb_len"])
            y = y0 + panel_h - (ps + pl) * prb_h
            h = pl * prb_h
            tip = (
                f'{r["sfn"]}.{r["slot"]} rnti 0x{int(r["rnti"]):04x} h{r["harq_id"]} '
                f'PRB {ps}+{pl} MCS {r["mcs"]} TBS {r["tbs"]} retx {r["nof_retx"]} '
                f'ok {r["ok"] or "?"} SDUs {r["sdus"]} ({r["sdu_bytes"]} B)'
            )
            carried = frames(r) if by_frame else []
            if by_frame:
                tip += f' frame {", ".join(carried) or "?"}'
                fills = [by_frame[f] for f in carried] or [COLOURS["none"]]
            else:
                fills = [COLOURS[kind(r)]]
            w = (cell_w - 1) / len(fills)
            for i, fill in enumerate(fills):
                out.append(
                    f'<rect x="{x + 0.5 + i * w:.1f}" y="{y:.1f}" width="{w:g}" height="{h:.1f}" '
                    f'fill="{fill}"><title>{esc(tip)}</title></rect>'
                )
            if by_frame and kind(r) == "fail":
                out.append(
                    f'<rect x="{x + 1:.1f}" y="{y + 0.5:.1f}" width="{cell_w - 2}" '
                    f'height="{max(h - 1, 0.5):.1f}" fill="none" stroke="{COLOURS["fail"]}" '
                    'stroke-width="1.5" pointer-events="none"/>'
                )
            for f in carried:
                # Named where it starts, unless the last name is in the way.
                if f not in named and x >= label_end:
                    out.append(f'<text x="{x + 0.5:.1f}" y="{y0 - 4:.1f}" font-size="8">{esc(f)}</text>')
                    label_end = x + 5 * len(f) + 4
                    named.add(f)
            if h >= 12:
                label = r["mcs"] + (f'/{int(r["rnti"]) & 0xF:x}' if multi_ue else "")
                out.append(
                    f'<text x="{x + cell_w / 2:.1f}" y="{y + h / 2 + 3:.1f}" text-anchor="middle" '
                    f'font-size="6" fill="white">{esc(label)}</text>'
                )
    # Slot ticks: every 10 slots, labelled sfn.slot where a row says it.
    ty = top + 2 * panel_h + gap + 14
    for i in range(0, n_slots, 10):
        x = left + i * cell_w
        r = by_slot.get(start + i)
        label = f'{r["sfn"]}.{r["slot"]}' if r else f"+{i}"
        out.append(f'<line x1="{x}" y1="{top}" x2="{x}" y2="{ty - 10}" stroke="#eee" stroke-width="0.5"/>')
        out.append(f'<text x="{x}" y="{ty}" text-anchor="middle" font-size="8">{label}</text>')
    lx = left
    if by_frame:
        text = "number above a box: that frame's first box here; colours repeat"
        out.append(f'<text x="{lx}" y="{ty + 23}">{text}</text>')
        lx += 30 + 5 * len(text)
    for k, text in FRAME_LEGEND if by_frame else LEGEND:
        paint = (
            f'fill="none" stroke="{COLOURS[k]}" stroke-width="1.5"'
            if by_frame and k == "fail"
            else f'fill="{COLOURS[k]}"'
        )
        out.append(f'<rect x="{lx}" y="{ty + 14}" width="10" height="10" {paint}/>')
        out.append(f'<text x="{lx + 14}" y="{ty + 23}">{text}</text>')
        lx += 30 + 6 * len(text)
    out.append("</svg>")
    return "\n".join(out)


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    ap.add_argument("tbs_csv", type=Path)
    ap.add_argument("--at", type=float, default=0.0, help="seconds after the first grant (0)")
    ap.add_argument("--slots", type=int, default=200, help="slots across (200)")
    ap.add_argument("--out", type=Path, default=Path("grid.svg"))
    ap.add_argument(
        "--colour",
        choices=("outcome", "frame"),
        default="outcome",
        help="what a box's colour says: what happened (default), or the frame it carried",
    )
    a = ap.parse_args(argv)
    every = load(a.tbs_csv)
    by_frame = None
    if a.colour == "frame":
        if every and "frame" not in every[0]:
            ap.error(f"{a.tbs_csv} has no frame column: write it with trace-join (offline)")
        by_frame = frame_colours(every)
        if not by_frame:
            ap.error(f"{a.tbs_csv} names no frames: the run needs the packet taps and the CU's trace")
    rows = window(every, a.at, a.slots)
    counts = {k: sum(kind(r) == k for r in rows) for k in COLOURS}
    title = (
        f"{a.tbs_csv.parent.parent.name or a.tbs_csv.name}: {len(rows)} transmissions in "
        f"{a.slots} slots from +{a.at:g} s"
    )
    a.out.write_text(svg(rows, a.slots, title, by_frame))
    print(f"wrote {a.out}: {len(rows)} transmissions, {counts}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
