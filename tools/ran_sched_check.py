#!/usr/bin/env python3
"""Check the DU's trace records against OCUDU's own scheduler trace.

    python3 tools/ran_sched_check.py runs/<run_id>/ran-du/trace.rtr.zst schedlog.txt

OCUDU's schedtrace (`trace: schedtrace: enabled: true`, built with
`ENABLE_SCHEDTRACE`) writes each slot's decisions to
`<path>/schedtrace_cell<N>.bin`; its `schedlog` tool prints them as text. The
fork's exporter (ran/trace/format.md) reads the same slot result. Two checks:

- **Grants.** Each `UL_GRANT` and `DL_GRANT` must be a `UE PUSCH` or
  `UE PDSCH` line of the same slot, RNTI and HARQ id, with the same PRBs,
  symbols, TBS, rv, retransmission count, k1 or k2, and place among the
  slot's grants of its direction; a `DL_GRANT`, the same MCS too. Each such
  line while the trace recorded must have its record.
- **HARQ-ACKs.** Each `HARQ_ACK` must be a `HARQ-ACK` event of the same
  reception slot, RNTI, HARQ id and value.

`schedlog` prints no times that join (research note §12): its timestamps are
its own decode time. Slots are matched on SFN and slot instead, each side's
SFN unwrapped in its own order and the two aligned on the wrap that matches
most grants. Standard library only.
"""

from __future__ import annotations

import argparse
import re
import sys
from collections import Counter
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "ran" / "trace"))
import records

SFN_WRAP = 1024

LINE = re.compile(r"^\S+ \[SCHED\s*\] \[\w\] \[\s*(\d+)\.(\d+)\] (.*)$")
PUSCH = re.compile(
    r"UE PUSCH: ue=\d+ c-rnti=0x([0-9a-f]+) h_id=(\d+) rb=\[(\d+)\.\.(\d+)\) "
    r"symb=\[(\d+)\.\.(\d+)\) tbs=(\d+) rv=(\d+) nrtx=(\d+) .*k2=(\d+)"
)
PDSCH = re.compile(
    r"UE PDSCH: ue=\d+ c-rnti=0x([0-9a-f]+) h_id=(\d+) rb=\[(\d+)\.\.(\d+)\) "
    r"symb=\[(\d+)\.\.(\d+)\) cw\[0\]: tbs=(\d+) mcs=(\d+) rv=(\d+) nrtx=(\d+) k1=(\d+)"
)
ACK = re.compile(
    r"HARQ-ACK: ue=\d+ rnti=0x([0-9a-f]+) slot_rx=(\d+)\.(\d+) h_id=(\d+) ack=(\d+)"
)

#: The fields a grant is compared on.
FIELDS = (
    "prb_start",
    "prb_len",
    "sym_start",
    "sym_len",
    "tbs",
    "rv",
    "nof_retx",
    "k",
    "order",
)


def unwrap(seq):
    """Absolute slot frames for a sequence of SFNs in time order."""
    wraps, last = 0, None
    for sfn in seq:
        if last is not None and sfn < last - SFN_WRAP // 2:
            wraps += 1
        last = sfn
        yield wraps * SFN_WRAP + sfn


def parse_schedlog(lines):
    """Grants and HARQ-ACKs from schedlog's text, in its order.

    Grants are (dir, sfn, slot, rnti, harq, fields), the SFN as printed: the
    caller unwraps. HARQ-ACKs are (rnti, sfn, slot, harq, ack) of the
    reception slot.
    """
    grants, acks = [], []
    sfn = slot = None
    order = Counter()
    for raw in lines:
        m = LINE.match(raw)
        if m:
            sfn, slot, rest = int(m[1]), int(m[2]), m[3]
            if rest.startswith("Slot decisions"):
                order = Counter()
            continue
        if sfn is None or not raw.startswith("- "):
            continue
        line = raw[2:]
        if g := PUSCH.match(line):
            rnti, h, rb0, rb1, s0, s1, tbs, rv, nrtx, k = (
                int(x, 16) if i == 0 else int(x) for i, x in enumerate(g.groups())
            )
            fields = {"mcs": None, "k": k}
            d = 0
        elif g := PDSCH.match(line):
            rnti, h, rb0, rb1, s0, s1, tbs, mcs, rv, nrtx, k = (
                int(x, 16) if i == 0 else int(x) for i, x in enumerate(g.groups())
            )
            fields = {"mcs": mcs, "k": k}
            d = 1
        elif a := ACK.match(line):
            acks.append((int(a[1], 16), int(a[2]), int(a[3]), int(a[4]), int(a[5])))
            continue
        else:
            continue
        fields.update(
            prb_start=rb0,
            prb_len=rb1 - rb0,
            sym_start=s0,
            sym_len=s1 - s0,
            tbs=tbs,
            rv=rv,
            nof_retx=nrtx,
            order=order[d],
        )
        order[d] += 1
        grants.append((d, sfn, slot, rnti, h, fields))
    return grants, acks


def check(trace: Path, schedlog: Path) -> Counter:
    stats: Counter = Counter()
    tgrants, tacks = [], []
    for frame in records.frames(records.read_file(trace)):
        try:
            _, recs = records.decode_datagram(frame)
        except records.Malformed:
            stats["datagrams_malformed"] += 1
            continue
        for r in recs:
            if r["type"] in ("UL_GRANT", "DL_GRANT"):
                tgrants.append(r)
            elif r["type"] == "HARQ_ACK":
                tacks.append(r)
    tgrants.sort(key=lambda r: r["t_ns"])
    tacks.sort(key=lambda r: r["t_ns"])

    with schedlog.open(errors="replace") as f:
        sgrants, sacks = parse_schedlog(f)

    # Unwrap both sides' SFNs, each in its own order.
    sabs = list(unwrap(g[1] for g in sgrants))
    tabs = list(unwrap(r["sfn"] for r in tgrants))
    skey = {}
    for a, (d, _sfn, slot, rnti, h, fields) in zip(sabs, sgrants):
        skey[(d, a, slot, rnti, h)] = fields
    # Align: the wrap offset that matches most of the trace's first grants.
    votes: Counter = Counter()
    for a, r in list(zip(tabs, tgrants))[:500]:
        d = 0 if r["type"] == "UL_GRANT" else 1
        for w in range(0, (max(sabs, default=0) // SFN_WRAP) + 2):
            if (
                d,
                a + (w - a // SFN_WRAP) * SFN_WRAP,
                r["slot"],
                r["rnti"],
                r["harq_id"],
            ) in skey:
                votes[w - a // SFN_WRAP] += 1
    shift = votes.most_common(1)[0][0] * SFN_WRAP if votes else 0

    seen = set()
    for a, r in zip(tabs, tgrants):
        d = 0 if r["type"] == "UL_GRANT" else 1
        key = (d, a + shift, r["slot"], r["rnti"], r["harq_id"])
        stats["trace_grants"] += 1
        fields = skey.get(key)
        if fields is None:
            stats["grants_missing"] += 1
            continue
        seen.add(key)
        diff = [f for f in FIELDS if fields[f] != r[f]]
        if d == 1 and fields["mcs"] != r["mcs"]:
            diff.append("mcs")
        if diff:
            stats["grants_differ"] += 1
            for f in diff:
                stats[f"differs_{f}"] += 1
        else:
            stats["grants_ok"] += 1
    # The other way: schedlog's grants while the trace recorded.
    if tabs:
        per_frame = 10 << tgrants[0]["mu"]
        first, last = (
            (a + shift) * per_frame + r["slot"]
            for a, r in ((tabs[0], tgrants[0]), (tabs[-1], tgrants[-1]))
        )
        for key in skey:
            if first <= key[1] * per_frame + key[2] <= last and key not in seen:
                stats["schedlog_only"] += 1

    # HARQ-ACKs, by reception slot.
    sack = Counter(sacks)
    for r in tacks:
        stats["trace_acks"] += 1
        item = (r["rnti"], r["sfn"], r["slot"], r["harq_id"], r["ack"])
        if sack[item] > 0:
            stats["acks_ok"] += 1
        else:
            stats["acks_missing"] += 1
    return stats


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(description=__doc__.split("\n\n")[0])
    ap.add_argument("trace", type=Path, help="runs/<run_id>/ran-du/trace.rtr.zst")
    ap.add_argument("schedlog", type=Path, help="schedlog's text output")
    args = ap.parse_args(argv)
    s = check(args.trace, args.schedlog)
    n = s["trace_grants"]
    print(
        f"grants: {n}, as schedlog has them: {s['grants_ok']}, differ: {s['grants_differ']}, "
        f"not in schedlog: {s['grants_missing']}; in schedlog only: {s['schedlog_only']}"
    )
    diffs = {k[8:]: v for k, v in s.items() if k.startswith("differs_")}
    if diffs:
        print(
            "  fields that differ:",
            ", ".join(f"{k} {v}" for k, v in sorted(diffs.items())),
        )
    print(
        f"HARQ-ACKs: {s['trace_acks']}, in schedlog: {s['acks_ok']}, not: {s['acks_missing']}"
    )
    bad = (
        s["grants_differ"]
        + s["grants_missing"]
        + s["schedlog_only"]
        + s["acks_missing"]
    )
    return 0 if n and not bad else 1


if __name__ == "__main__":
    sys.exit(main())
