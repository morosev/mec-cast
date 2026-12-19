#!/usr/bin/env python3
"""Follow each UE packet through the packet taps of a run, segment by segment.

    python3 tools/pkt_join.py runs/<run_id>                    # summary
    python3 tools/pkt_join.py runs/<run_id> -o journeys.csv    # per packet

Every packet tap (``ran/pkt-tap``) writes ``pkt-<site>/packets.csv``: one row
per IP packet, with the packet's fingerprint (``fp``), the same at every
vantage point however it is encapsulated (plain on the UE's interface and N6,
inside GTP-U on N3, inside PDCP on F1-U). Joined on ``fp``, a packet's rows
are its journey.

A *point* is where a tap saw a packet: its site, interface, encapsulation and
direction, e.g. ``core/br-3f9c/gtpu/out`` (N3, leaving the host) or
``ran/lo/f1u/in`` (F1-U, arriving). On one host, F1-U on ``lo`` shows each
packet twice: ``out`` where its sender handed it over, ``in`` where its
receiver took it.

The UE's own tap (``--ue-site``, default ``ue``) decides the direction: a
packet it saw leave is uplink, one it saw arrive is downlink. For each
direction, the points that saw at least ``--min-coverage`` of its packets are
ordered by their median time after the UE, and each pair of neighbours is a
segment: the time between them, per packet that both saw.

Points are taken as they are found, so the lab's four sites (ue, du, cu, edge)
and the local testbed's three (ue, ran, core) need no configuration.
Cross-host segments are only as good as PTP
(docs/architecture/timing-model.md). Standard library only.
"""

from __future__ import annotations

import argparse
import csv
import statistics
import sys
from collections import defaultdict
from pathlib import Path

DIRECTIONS = {"out": "uplink", "in": "downlink"}


def point_of(row: dict[str, str]) -> str:
    return "/".join(
        (row["site"], row["iface"], row.get("encap") or "ip", row.get("dir") or "?")
    )


def load(run_dir: Path) -> dict[str, list[dict[str, str]]]:
    """Every tap's rows, by site."""
    sites = {}
    for d in sorted(run_dir.glob("pkt-*")):
        f = d / "packets.csv"
        if f.is_file():
            with f.open(newline="") as fh:
                sites[d.name[4:]] = list(csv.DictReader(fh))
    return sites


def journeys(
    sites: dict[str, list[dict[str, str]]], ue_site: str, min_coverage: float
) -> dict[str, dict]:
    """Per direction: the ordered points, and each UE packet's time at them."""
    if ue_site not in sites:
        raise SystemExit(f"no pkt-{ue_site}/ in this run: name the UE's site with --ue-site")
    # point -> fp -> first time seen there
    seen: dict[str, dict[str, int]] = defaultdict(dict)
    for site, rows in sites.items():
        if site == ue_site:
            continue
        for r in rows:
            fp = r.get("fp")
            if fp:
                at = seen[point_of(r)]
                t = int(r["t_ns"])
                if fp not in at or t < at[fp]:
                    at[fp] = t
    out = {}
    for d, name in DIRECTIONS.items():
        packets = {}
        ue_point = None
        for r in sites[ue_site]:
            if r.get("dir") == d and r.get("fp") and r["fp"] not in packets:
                packets[r["fp"]] = int(r["t_ns"])
                ue_point = ue_point or point_of(r)
        if not packets:
            continue
        offsets = {}
        for point, at in seen.items():
            deltas = [at[fp] - t for fp, t in packets.items() if fp in at]
            if len(deltas) >= min_coverage * len(packets):
                offsets[point] = statistics.median(deltas)
        order = sorted(offsets, key=offsets.get)
        # Uplink starts at the UE; downlink ends there.
        points = [ue_point, *order] if d == "out" else [*order, ue_point]
        times = {
            fp: {ue_point: t, **{p: seen[p][fp] for p in order if fp in seen[p]}}
            for fp, t in packets.items()
        }
        out[name] = {"points": points, "times": times}
    return out


def pct(values: list[float], q: float) -> float:
    s = sorted(values)
    return s[min(len(s) - 1, int(q * len(s)))]


def summarise(journey: dict[str, dict]) -> list[dict]:
    """One row per direction and segment."""
    rows = []
    for name, j in journey.items():
        points, times = j["points"], j["times"]
        everywhere = sum(1 for t in times.values() if len(t) == len(points))
        for a, b in zip(points, points[1:]):
            us = [(t[b] - t[a]) / 1e3 for t in times.values() if a in t and b in t]
            rows.append(
                {
                    "direction": name,
                    "from": a,
                    "to": b,
                    "packets": len(us),
                    "p50_us": statistics.median(us) if us else None,
                    "p95_us": pct(us, 0.95) if us else None,
                    "max_us": max(us) if us else None,
                    "of": len(times),
                    "everywhere": everywhere,
                }
            )
    return rows


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("run_dir", type=Path)
    ap.add_argument("--ue-site", default="ue", help="the UE tap's site (default ue)")
    ap.add_argument(
        "--min-coverage",
        type=float,
        default=0.5,
        help="a point must see this share of a direction's packets (default 0.5)",
    )
    ap.add_argument("-o", "--out", type=Path, help="per packet: its time at every point")
    args = ap.parse_args(argv)

    sites = load(args.run_dir)
    if not sites:
        print(f"no pkt-*/packets.csv in {args.run_dir}", file=sys.stderr)
        return 1
    journey = journeys(sites, args.ue_site, args.min_coverage)
    last = None
    for s in summarise(journey):
        if s["direction"] != last:
            last = s["direction"]
            share = 100 * s["everywhere"] / s["of"]
            print(
                f"{last}: {s['of']} packets at the UE, {s['everywhere']} seen at every "
                f"point ({share:.1f}%)"
            )
        if s["packets"]:
            print(
                f"  {s['from']:>34} -> {s['to']:<34} n={s['packets']:<7} "
                f"p50={s['p50_us']:>10.1f} us  p95={s['p95_us']:>10.1f} us  "
                f"max={s['max_us']:>10.1f} us"
            )
    if args.out:
        with args.out.open("w", newline="") as fh:
            w = csv.writer(fh)
            w.writerow(["direction", "fp", "point", "t_ns"])
            for name, j in journey.items():
                for fp, t in j["times"].items():
                    for p in j["points"]:
                        if p in t:
                            w.writerow([name, fp, p, t[p]])
    return 0


if __name__ == "__main__":
    sys.exit(main())
