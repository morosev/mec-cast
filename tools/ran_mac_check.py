#!/usr/bin/env python3
"""Check the DU's trace records against OCUDU's own MAC pcap.

    python3 tools/ran_mac_check.py runs/<run_id>/ran-du/trace.rtr.zst du_mac.pcap

The fork's exporter (ran/trace/format.md) and OCUDU's MAC pcap
(`pcap: mac_enable: true`, either `mac_type`) see the same transport blocks.
Two checks:

- **MAC SDUs.** Each `MAC_SDU` record must be a sub-PDU of the pcap's TB with
  the same direction, RNTI, HARQ id, SFN and subframe: the same LCID and
  length, and its `snap` the sub-PDU's first bytes.
- **Grants.** Each TB in the pcap must have a `UL_GRANT` or `DL_GRANT` of the
  same key whose TBS is the TB's length. Only TBs while the trace was
  recording count: from its first datagram (plus 20 ms, the grant's lead) to
  its last. The pcap covers the DU's whole life, the trace one run; and the
  re-sent `DU_BEARER` records carry their setup time, from before the run.

The pcap keeps only the subframe (research note §4), so at 30 kHz both slots
of a subframe share a key; records and TBs are matched within 5 s of each
other, since the SFN wraps every 10.24 s. A HARQ retransmission resends a TB
and makes no new `MAC_SDU`, so the pcap may hold a TB more than once.
Standard library only.
"""

from __future__ import annotations

import argparse
import struct
import sys
from collections import Counter, defaultdict
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent.parent / "ran" / "trace"))
import records

WINDOW_NS = 5_000_000_000
#: A TB this soon after the trace's first datagram may have had its grant before it.
LEAD_NS = 20_000_000

# --- the MAC pcap -------------------------------------------------------------

#: Context tags of Wireshark's mac-nr framing: tag -> value length.
CONTEXT_TAGS = {0x02: 2, 0x03: 2, 0x04: 2, 0x05: 1, 0x06: 1, 0x07: 1, 0x08: 1}
PAYLOAD_TAG = 0x01
EXPORT_PDU_DLT = 252


def pcap_records(data: bytes):
    """(t_ns, link type, bytes) per record of a classic pcap file."""
    magic = data[:4]
    if magic in (b"\xd4\xc3\xb2\xa1", b"\x4d\x3c\xb2\xa1"):
        order = "<"
    elif magic in (b"\xa1\xb2\xc3\xd4", b"\xa1\xb2\x3c\x4d"):
        order = ">"
    else:
        raise ValueError("not a classic pcap file")
    nano = magic in (b"\x4d\x3c\xb2\xa1", b"\xa1\xb2\x3c\x4d")
    linktype = struct.unpack_from(order + "I", data, 20)[0]
    at = 24
    while at + 16 <= len(data):
        sec, frac, incl, _ = struct.unpack_from(order + "IIII", data, at)
        at += 16
        yield (
            sec * 10**9 + (frac if nano else frac * 1000),
            linktype,
            data[at : at + incl],
        )
        at += incl


def export_pdu_payload(rec: bytes) -> bytes:
    """Skip the exported-PDU tags (DLT 252): u16 tag, u16 length, until tag 0."""
    at = 0
    while at + 4 <= len(rec):
        tag, ln = struct.unpack_from(">HH", rec, at)
        at += 4 + ln
        if tag == 0:
            return rec[at:]
    return b""


def mac_nr(payload: bytes):
    """(direction, rnti, harq, sfn, subframe, MAC PDU) from mac-nr framing."""
    if payload.startswith(b"mac-nr"):
        payload = payload[6:]
    if len(payload) < 3:
        return None
    direction = payload[1]
    ctx: dict[int, bytes] = {}
    at = 3
    while at < len(payload):
        tag = payload[at]
        at += 1
        if tag == PAYLOAD_TAG:
            break
        n = CONTEXT_TAGS.get(tag)
        if n is None:
            return None
        ctx[tag] = payload[at : at + n]
        at += n
    else:
        return None
    if 0x02 not in ctx or 0x04 not in ctx:
        return None
    rnti = struct.unpack(">H", ctx[0x02])[0]
    fsf = struct.unpack(">H", ctx[0x04])[0]
    harq = ctx[0x06][0] if 0x06 in ctx else None
    return direction, rnti, harq, fsf >> 4, fsf & 0xF, payload[at:]


#: Fixed-size MAC CEs (TS 38.321, Tables 6.2.1-1 and -2): LCID -> bytes.
UL_FIXED = {0: 8, 52: 6, 53: 2, 55: 0, 57: 2, 58: 2, 59: 1, 61: 1}
DL_FIXED = {
    47: 2,
    48: 2,
    49: 3,
    51: 2,
    52: 2,
    56: 1,
    57: 4,
    58: 1,
    59: 0,
    60: 0,
    61: 1,
    62: 6,
}


def subpdus(pdu: bytes, direction: int):
    """(lcid, sdu bytes) per sub-PDU carrying a logical channel (LCID 1..32).
    Stops at padding, or at an LCID it cannot size."""
    fixed = UL_FIXED if direction == 0 else DL_FIXED
    at = 0
    while at < len(pdu):
        b0 = pdu[at]
        lcid = b0 & 0x3F
        if lcid == 63:
            return
        if lcid in fixed:
            at += 1 + fixed[lcid]
            continue
        if at + 2 > len(pdu):
            return
        if b0 & 0x40:  # F: a 16-bit L
            if at + 3 > len(pdu):
                return
            ln = struct.unpack_from(">H", pdu, at + 1)[0]
            at += 3
        else:
            ln = pdu[at + 1]
            at += 2
        if 1 <= lcid <= 32:
            yield lcid, pdu[at : at + ln]
        at += ln


# --- the check ----------------------------------------------------------------


def nearest(candidates: list[int], t: int) -> int | None:
    """Index of the unused candidate time nearest t, within the window."""
    best = None
    for i, c in enumerate(candidates):
        if (
            c is not None
            and abs(c - t) <= WINDOW_NS
            and (best is None or abs(c - t) < abs(candidates[best] - t))
        ):
            best = i
    return best


def check(trace: Path, pcap: Path) -> dict[str, int]:
    sdus = []
    grants: dict[tuple, list[tuple[int, int]]] = defaultdict(list)
    sent: list[int] = []
    for frame in records.frames(records.read_file(trace)):
        try:
            head, recs = records.decode_datagram(frame)
        except records.Malformed:
            continue
        sent.append(head["t_ns"])
        for r in recs:
            kind = r.get("type")
            if kind == "MAC_SDU":
                sub = r["slot"] >> r["mu"]
                key = (r["dir"], r["rnti"], r["harq_id"], r["sfn"], sub)
                snap = bytes.fromhex(r["snap"])[: r["snap_len"]]
                sdus.append((key, r["t_ns"], r["lcid"], r["len"], snap))
            elif kind in ("UL_GRANT", "DL_GRANT"):
                sub = r["slot"] >> r["mu"]
                d = 0 if kind == "UL_GRANT" else 1
                grants[(d, r["rnti"], r["harq_id"], r["sfn"], sub)].append(
                    (r["t_ns"], r["tbs"])
                )

    tbs: dict[tuple, list[tuple[int, bytes]]] = defaultdict(list)
    stats: Counter = Counter()
    for t_ns, linktype, rec in pcap_records(pcap.read_bytes()):
        payload = export_pdu_payload(rec) if linktype == EXPORT_PDU_DLT else rec
        i = payload.find(b"mac-nr")
        parsed = mac_nr(payload[i:] if i >= 0 else payload)
        if parsed is None:
            stats["pcap_unparsed"] += 1
            continue
        d, rnti, harq, sfn, sub, pdu = parsed
        tbs[(d, rnti, harq, sfn, sub)].append((t_ns, pdu))
        stats["pcap_tbs"] += 1

    # MAC SDUs: each in its TB, as a sub-PDU with the same LCID, length and start.
    for key, t, lcid, ln, snap in sdus:
        stats["sdus"] += 1
        found = any(
            abs(tt - t) <= WINDOW_NS
            and any(
                lc == lcid and len(b) == ln and b.startswith(snap)
                for lc, b in subpdus(pdu, key[0])
            )
            for tt, pdu in tbs.get(key, [])
        )
        stats["sdus_found" if found else "sdus_missing"] += 1

    # Grants: each TB in the pcap while the trace recorded, a grant of its key
    # and its length.
    first, last = (min(sent) + LEAD_NS, max(sent)) if sent else (0, -1)
    for key, items in tbs.items():
        for tt, pdu in items:
            if not first <= tt <= last:
                stats["tbs_outside_trace"] += 1
                continue
            g = [tb for t, tb in grants.get(key, []) if abs(t - tt) <= WINDOW_NS]
            if not g:
                stats["tbs_no_grant"] += 1
            elif len(pdu) in g:
                stats["tbs_grant_ok"] += 1
            else:
                stats["tbs_grant_size_differs"] += 1
    return dict(stats)


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(
        description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter
    )
    ap.add_argument("trace", type=Path, help="the DU's trace.rtr.zst")
    ap.add_argument("pcap", type=Path, help="OCUDU's MAC pcap (du_mac.pcap)")
    args = ap.parse_args(argv)
    s = check(args.trace, args.pcap)
    print(
        f"pcap: {s.get('pcap_tbs', 0)} TBs ({s.get('pcap_unparsed', 0)} records not mac-nr)"
    )
    n = s.get("sdus", 0)
    print(
        f"MAC_SDU records: {n}, in their TB: {s.get('sdus_found', 0)}, not: {s.get('sdus_missing', 0)}"
    )
    tb = s.get("pcap_tbs", 0) - s.get("tbs_outside_trace", 0)
    print(
        f"pcap TBs while the trace recorded: {tb}, with a grant of their size: "
        f"{s.get('tbs_grant_ok', 0)}; size differs {s.get('tbs_grant_size_differs', 0)}, "
        f"no grant {s.get('tbs_no_grant', 0)}"
    )
    bad = (
        s.get("sdus_missing", 0)
        + s.get("tbs_grant_size_differs", 0)
        + s.get("tbs_no_grant", 0)
    )
    return 0 if n and not bad else 1


if __name__ == "__main__":
    sys.exit(main())
