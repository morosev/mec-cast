"""Reference codec for the mec-cast trace records (v1).

The specification is format.md beside this file; the layouts below are its
tables in executable form. The C++ exporter in the OCUDU fork encodes them and
ran-collector decodes them; both are held to record_vectors.json, which this
module writes and checks:

    python3 ran/trace/records.py                    # check the vectors
    python3 ran/trace/records.py --write-vectors    # regenerate them (review the diff)
    python3 ran/trace/records.py --tables           # format.md's layout tables
    python3 ran/trace/records.py --dump FILE        # print a framed trace file
    python3 ran/trace/records.py --listen PORT FILE [SECONDS]   # record datagrams to FILE

Standard library only; Python 3.8 or newer.
"""

from __future__ import annotations

import json
import shutil
import struct
import subprocess
import sys
from collections.abc import Iterator
from pathlib import Path
from typing import Any

VERSION = 1
MAGIC = b"MCTR"

#: magic, version, source, nof_records, stream_id, seq, t_ns
DATAGRAM = struct.Struct("<4sBBHIIq")
#: type, len, ue, cell, flags, t_ns
HEADER = struct.Struct("<HHHBBq")
MAX_DATAGRAM = 65_000

SOURCE_DU = 1
SOURCE_CU_UP = 2
SOURCES = {SOURCE_DU: "du", SOURCE_CU_UP: "cu_up"}

NO_UE = 0xFFFF
NO_CELL = 0xFF

#: Header flags.
FLAG_RBG = (
    0x01  # a grant's resource blocks are an RBG bitmap: prb_start/len is its span
)
FLAG_OLLA = 0x02  # a grant's olla_cdb is set
FLAG_SINR = 0x04  # a CRC's sinr_cdb is set
FLAG_FP = 0x08  # a PDCP record's fp is set
FLAG_EVM = 0x10  # a PUSCH_PHY's evm_x1000 is set
FLAG_TA = 0x20  # a PUSCH_PHY's ta_ns is set

#: The slot of a record, 4 bytes: SFN, slot index in the frame, numerology.
SLOT = [("sfn", "H"), ("slot", "B"), ("mu", "B")]

#: type id -> (name, body fields). Every body is fixed; `_pad*` fields are
#: written as zero and not decoded. A decoder takes the record's length from
#: its header, so a later version may append fields.
TYPES: dict[int, tuple[str, list[tuple[str, str]]]] = {
    1: (
        "STREAM",
        [
            ("source", "B"),
            ("version", "B"),
            ("nof_cells", "B"),
            ("_pad", "B"),
            ("pid", "I"),
            ("build", "32s"),
        ],
    ),
    2: ("SLOT_CLOCK", SLOT + [("hfn", "H"), ("_pad", "H")]),
    3: (
        "DL_GRANT",
        SLOT
        + [
            ("rnti", "H"),
            ("harq_id", "B"),
            ("new_data", "B"),
            ("rv", "B"),
            ("nof_retx", "B"),
            ("k", "B"),
            ("order", "B"),
            ("prb_start", "H"),
            ("prb_len", "H"),
            ("sym_start", "B"),
            ("sym_len", "B"),
            ("mcs", "B"),
            ("mcs_table", "B"),
            ("layers", "B"),
            ("_pad", "B"),
            ("olla_cdb", "h"),
            ("tbs", "I"),
            ("pending", "I"),
        ],
    ),
    4: (
        "UL_GRANT",
        SLOT
        + [
            ("rnti", "H"),
            ("harq_id", "B"),
            ("new_data", "B"),
            ("rv", "B"),
            ("nof_retx", "B"),
            ("k", "B"),
            ("order", "B"),
            ("prb_start", "H"),
            ("prb_len", "H"),
            ("sym_start", "B"),
            ("sym_len", "B"),
            ("mcs", "B"),
            ("mcs_table", "B"),
            ("layers", "B"),
            ("_pad", "B"),
            ("olla_cdb", "h"),
            ("tbs", "I"),
            ("pending", "I"),
        ],
    ),
    5: (
        "DL_GRANT_LC",
        SLOT + [("rnti", "H"), ("harq_id", "B"), ("lcid", "B"), ("bytes", "I")],
    ),
    6: (
        "CRC",
        SLOT
        + [
            ("rnti", "H"),
            ("harq_id", "B"),
            ("ok", "B"),
            ("sinr_cdb", "h"),
            ("_pad", "H"),
        ],
    ),
    7: ("HARQ_ACK", SLOT + [("rnti", "H"), ("harq_id", "B"), ("ack", "B")]),
    8: ("SR", SLOT + [("rnti", "H"), ("_pad", "H")]),
    9: ("BSR", SLOT + [("rnti", "H"), ("kind", "B"), ("lcg", "B"), ("bytes", "I")]),
    10: ("PHR", SLOT + [("rnti", "H"), ("ph_db", "b"), ("pcmax_dbm", "b")]),
    11: (
        "MAC_SDU",
        SLOT
        + [
            ("rnti", "H"),
            ("harq_id", "B"),
            ("dir", "B"),
            ("lcid", "B"),
            ("snap_len", "B"),
            ("len", "H"),
            ("snap", "16s"),
        ],
    ),
    12: (
        "DU_BEARER",
        [
            ("rnti", "H"),
            ("drb", "B"),
            ("lcid", "B"),
            ("rlc_mode", "B"),
            ("rlc_sn_bits", "B"),
            ("_pad", "H"),
            ("f1u_ul_teid", "I"),
            ("f1u_dl_teid", "I"),
        ],
    ),
    13: (
        "PDCP_UL",
        [
            ("drb", "B"),
            ("sn_bits", "B"),
            ("_pad", "H"),
            ("count", "I"),
            ("sdu_len", "I"),
            ("_pad2", "I"),
            ("t_rx_ns", "q"),
            ("fp", "Q"),
        ],
    ),
    14: (
        "PDCP_DL",
        [
            ("drb", "B"),
            ("sn_bits", "B"),
            ("discarded", "B"),
            ("_pad", "B"),
            ("count", "I"),
            ("sdu_len", "I"),
            ("_pad2", "I"),
            ("t_rx_ns", "q"),
            ("fp", "Q"),
        ],
    ),
    15: (
        "CU_BEARER",
        [
            ("pdu_session", "B"),
            ("drb", "B"),
            ("_pad", "H"),
            ("n3_local_teid", "I"),
            ("n3_peer_teid", "I"),
            ("f1u_ul_teid", "I"),
            ("f1u_dl_teid", "I"),
        ],
    ),
    16: ("DROPS", [("ring", "H"), ("_pad", "H"), ("dropped", "I"), ("pushed", "I")]),
    17: (
        "PUSCH_PHY",
        SLOT
        + [
            ("rnti", "H"),
            ("harq_id", "B"),
            ("crc_ok", "B"),
            ("nof_cb", "H"),
            ("nof_cb_decoded", "H"),
            ("ldpc_iters_x100", "H"),
            ("ldpc_iters_max", "B"),
            ("_pad", "B"),
            ("sinr_cdb", "h"),
            ("evm_x1000", "H"),
            ("ta_ns", "i"),
            ("t_start_ns", "q"),
        ],
    ),
}

BY_NAME = {name: tid for tid, (name, _) in TYPES.items()}
BODY = {
    tid: struct.Struct("<" + "".join(f for _, f in fields))
    for tid, (_, fields) in TYPES.items()
}
# Lengths are multiples of 4, so a decoder can check one cheaply.
assert all((HEADER.size + b.size) % 4 == 0 for b in BODY.values())

C_TYPES = {
    "B": "u8",
    "b": "i8",
    "H": "u16",
    "h": "i16",
    "I": "u32",
    "i": "i32",
    "Q": "u64",
    "q": "i64",
    "4s": "char[4]",
    "16s": "u8[16]",
    "32s": "char[32]",
}
TABLES_BEGIN = "<!-- records.py tables: begin -->"
TABLES_END = "<!-- records.py tables: end -->"


def layout(fields: list[tuple[str, str]], start: int) -> list[tuple[int, str, str]]:
    out, at = [], start
    for name, fmt in fields:
        out.append((at, name, C_TYPES[fmt]))
        at += struct.calcsize("<" + fmt)
    return out


def tables() -> str:
    """The layout tables of format.md, generated: offsets, fields, types."""
    lines = [TABLES_BEGIN, ""]
    for tid, (name, fields) in TYPES.items():
        lines += [
            f"#### {tid} `{name}`, {size(tid)} bytes",
            "",
            "| Offset | Field | Type |",
            "|---|---|---|",
            "| 0 | header | 16 bytes |",
        ]
        for at, field, ctype in layout(fields, HEADER.size):
            lines.append(
                f"| {at} | {'—' if field.startswith('_pad') else '`' + field + '`'} | "
                f"{'padding' if field.startswith('_pad') else ctype} |"
            )
        lines.append("")
    lines.append(TABLES_END)
    return "\n".join(lines)


def size(tid: int) -> int:
    """A record's length in bytes, header included."""
    return HEADER.size + BODY[tid].size


def encode_record(rec: dict[str, Any]) -> bytes:
    """One record from a dict: `type` (a name), the header fields, the body's."""
    tid = BY_NAME[rec["type"]]
    _, fields = TYPES[tid]
    values = []
    for name, fmt in fields:
        if name.startswith("_pad"):
            values.append(0)
        elif fmt.endswith("s"):
            raw = rec.get(name, b"")
            values.append(bytes.fromhex(raw) if name == "snap" else raw.encode())
        else:
            values.append(rec.get(name, 0))
    head = HEADER.pack(
        tid,
        size(tid),
        rec.get("ue", NO_UE),
        rec.get("cell", NO_CELL),
        rec.get("flags", 0),
        rec["t_ns"],
    )
    return head + BODY[tid].pack(*values)


def decode_record(tid: int, raw: bytes) -> dict[str, Any]:
    """The header and body of one record whose type is known."""
    _, _len, ue, cell, flags, t_ns = HEADER.unpack_from(raw)
    name, fields = TYPES[tid]
    out: dict[str, Any] = {
        "type": name,
        "ue": ue,
        "cell": cell,
        "flags": flags,
        "t_ns": t_ns,
    }
    for (field, fmt), value in zip(fields, BODY[tid].unpack_from(raw, HEADER.size)):
        if field.startswith("_pad"):
            continue
        if field == "snap":
            value = value[: out.get("snap_len", 0)].hex()
        elif field == "build":
            value = value.rstrip(b"\0").decode(errors="replace")
        out[field] = value
    return out


def encode_datagram(
    source: int, stream_id: int, seq: int, t_ns: int, records: list[bytes]
) -> bytes:
    body = b"".join(records)
    return (
        DATAGRAM.pack(MAGIC, VERSION, source, len(records), stream_id, seq, t_ns) + body
    )


class Malformed(ValueError):
    pass


def decode_datagram(data: bytes) -> tuple[dict[str, Any], list[dict[str, Any]]]:
    """The datagram header and its records. A record of an unknown type is
    returned as {"type": <id>, "len": <bytes>} and skipped; a record whose
    length is impossible ends the datagram with Malformed."""
    if len(data) < DATAGRAM.size:
        raise Malformed("shorter than the datagram header")
    magic, version, source, n, stream_id, seq, t_ns = DATAGRAM.unpack_from(data)
    if magic != MAGIC:
        raise Malformed("bad magic")
    if version != VERSION:
        raise Malformed(f"version {version}, this decoder reads {VERSION}")
    head = {
        "source": source,
        "nof_records": n,
        "stream_id": stream_id,
        "seq": seq,
        "t_ns": t_ns,
    }
    records = []
    at = DATAGRAM.size
    for _ in range(n):
        if at + HEADER.size > len(data):
            raise Malformed(f"record {len(records)}: header past the end")
        tid, ln = struct.unpack_from("<HH", data, at)
        if ln < HEADER.size or ln % 4 or at + ln > len(data):
            raise Malformed(f"record {len(records)}: length {ln}")
        if tid in TYPES and ln >= size(tid):
            records.append(decode_record(tid, data[at : at + ln]))
        elif tid in TYPES:
            raise Malformed(
                f"record {len(records)}: {TYPES[tid][0]} needs {size(tid)} bytes, has {ln}"
            )
        else:
            records.append({"type": tid, "len": ln})
        at += ln
    if at != len(data):
        raise Malformed(f"{len(data) - at} bytes after the last record")
    return head, records


def frames(data: bytes) -> Iterator[bytes]:
    """The datagrams of a trace file: each prefixed by its length, u32 LE."""
    at = 0
    while at < len(data):
        if at + 4 > len(data):
            raise Malformed("truncated frame length")
        (n,) = struct.unpack_from("<I", data, at)
        if n > MAX_DATAGRAM or at + 4 + n > len(data):
            raise Malformed(f"frame of {n} bytes at {at}")
        yield data[at + 4 : at + 4 + n]
        at += 4 + n


ZSTD_MAGIC = b"\x28\xb5\x2f\xfd"


def read_file(path: Path) -> bytes:
    """A trace file's framed datagrams: `trace.rtr.zst` (zstd, as the
    collector writes it) or a plain `trace.rtr` from before.

    zstd is not in the standard library before Python 3.14; older ones run
    the `zstd` command. A compressed file cut short, by a crash, yields its
    whole datagrams.
    """
    raw = Path(path).read_bytes()
    if not raw.startswith(ZSTD_MAGIC):
        return raw
    try:
        from compression import zstd  # type: ignore[import-not-found]

        try:
            return zstd.decompress(raw)
        except zstd.ZstdError:
            pass  # cut short: the command below keeps what was whole
    except ImportError:
        pass
    if shutil.which("zstd") is None:
        raise RuntimeError(
            f"{path} is zstd: install the zstd command, or use Python 3.14"
        )
    run = subprocess.run(["zstd", "-dc", str(path)], capture_output=True, check=False)
    out = run.stdout
    if run.returncode != 0:
        print(
            f"{path}: {run.stderr.decode(errors='replace').strip()}; "
            "reading what was whole",
            file=sys.stderr,
        )
        at = 0
        while at + 4 <= len(out):
            (n,) = struct.unpack_from("<I", out, at)
            if at + 4 + n > len(out):
                break
            at += 4 + n
        out = out[:at]
    return out


def find_file(node_dir: Path) -> Path:
    """A run folder's trace file: `trace.rtr.zst`, or `trace.rtr` from before."""
    zst = Path(node_dir) / "trace.rtr.zst"
    return zst if zst.exists() else Path(node_dir) / "trace.rtr"


# --- vectors ---------------------------------------------------------------

T0 = 1_797_673_000_123_456_789
SLOT0 = {"sfn": 517, "slot": 7, "mu": 0}

EXAMPLES: list[dict[str, Any]] = [
    {
        "type": "STREAM",
        "t_ns": T0,
        "source": SOURCE_DU,
        "version": 1,
        "nof_cells": 1,
        "pid": 4242,
        "build": "ocudu e0db566aac mec-cast",
    },
    {"type": "SLOT_CLOCK", "cell": 0, "t_ns": T0 + 1_000_000, **SLOT0, "hfn": 3},
    {
        "type": "DL_GRANT",
        "ue": 0,
        "cell": 0,
        "flags": FLAG_OLLA,
        "t_ns": T0 + 2_000,
        **SLOT0,
        "rnti": 0x4601,
        "harq_id": 5,
        "new_data": 1,
        "rv": 0,
        "nof_retx": 0,
        "k": 4,
        "order": 0,
        "prb_start": 3,
        "prb_len": 48,
        "sym_start": 2,
        "sym_len": 12,
        "mcs": 27,
        "mcs_table": 1,
        "layers": 1,
        "olla_cdb": -150,
        "tbs": 3_240,
        "pending": 120_000,
    },
    {
        "type": "UL_GRANT",
        "ue": 0,
        "cell": 0,
        "flags": FLAG_RBG,
        "t_ns": T0 + 2_100,
        "sfn": 517,
        "slot": 9,
        "mu": 0,
        "rnti": 0x4601,
        "harq_id": 2,
        "new_data": 0,
        "rv": 2,
        "nof_retx": 1,
        "k": 2,
        "order": 1,
        "prb_start": 0,
        "prb_len": 52,
        "sym_start": 0,
        "sym_len": 14,
        "mcs": 9,
        "mcs_table": 0,
        "layers": 1,
        "olla_cdb": 0,
        "tbs": 1_032,
        "pending": 0,
    },
    {
        "type": "DL_GRANT_LC",
        "ue": 0,
        "cell": 0,
        "t_ns": T0 + 2_000,
        **SLOT0,
        "rnti": 0x4601,
        "harq_id": 5,
        "lcid": 4,
        "bytes": 3_100,
    },
    {
        "type": "CRC",
        "ue": 0,
        "cell": 0,
        "flags": FLAG_SINR,
        "t_ns": T0 + 5_500_000,
        "sfn": 517,
        "slot": 9,
        "mu": 0,
        "rnti": 0x4601,
        "harq_id": 2,
        "ok": 1,
        "sinr_cdb": -37,
    },
    {
        "type": "HARQ_ACK",
        "ue": 0,
        "cell": 0,
        "t_ns": T0 + 4_100_000,
        "sfn": 518,
        "slot": 1,
        "mu": 0,
        "rnti": 0x4601,
        "harq_id": 5,
        "ack": 2,
    },
    {
        "type": "SR",
        "ue": 0,
        "cell": 0,
        "t_ns": T0 + 3_000_000,
        "sfn": 517,
        "slot": 8,
        "mu": 0,
        "rnti": 0x4601,
    },
    {
        "type": "BSR",
        "ue": 0,
        "cell": 0,
        "t_ns": T0 + 5_600_000,
        "sfn": 517,
        "slot": 9,
        "mu": 0,
        "rnti": 0x4601,
        "kind": 1,
        "lcg": 1,
        "bytes": 81_338,
    },
    {
        "type": "PHR",
        "ue": 0,
        "cell": 0,
        "t_ns": T0 + 5_600_000,
        "sfn": 517,
        "slot": 9,
        "mu": 0,
        "rnti": 0x4601,
        "ph_db": -3,
        "pcmax_dbm": 23,
    },
    {
        "type": "MAC_SDU",
        "ue": 0,
        "cell": 0,
        "t_ns": T0 + 5_600_000,
        "sfn": 517,
        "slot": 9,
        "mu": 0,
        "rnti": 0x4601,
        "harq_id": 2,
        "dir": 0,
        "lcid": 4,
        "snap_len": 7,
        "len": 1_020,
        "snap": "c00c2a8000002a",
    },
    {
        "type": "DU_BEARER",
        "ue": 0,
        "cell": 0,
        "t_ns": T0,
        "rnti": 0x4601,
        "drb": 1,
        "lcid": 4,
        "rlc_mode": 4,
        "rlc_sn_bits": 18,
        "f1u_ul_teid": 0x0001,
        "f1u_dl_teid": 0x0101,
    },
    {
        "type": "PDCP_UL",
        "ue": 0,
        "flags": FLAG_FP,
        "t_ns": T0 + 9_000_000,
        "drb": 1,
        "sn_bits": 18,
        "count": 42,
        "sdu_len": 1_400,
        "t_rx_ns": T0 + 8_950_000,
        "fp": 0xB915ECD5972E3F53,
    },
    {
        "type": "PDCP_DL",
        "ue": 0,
        "t_ns": T0 + 7_000_000,
        "drb": 1,
        "sn_bits": 18,
        "discarded": 1,
        "count": 43,
        "sdu_len": 600,
        "t_rx_ns": T0 + 6_990_000,
        "fp": 0,
    },
    {
        "type": "CU_BEARER",
        "ue": 0,
        "t_ns": T0,
        "pdu_session": 1,
        "drb": 1,
        "n3_local_teid": 0x9F9A,
        "n3_peer_teid": 0x0001,
        "f1u_ul_teid": 0x0001,
        "f1u_dl_teid": 0x0101,
    },
    {
        "type": "DROPS",
        "t_ns": T0 + 1_000_000_000,
        "ring": 2,
        "dropped": 17,
        "pushed": 90_211,
    },
    {
        "type": "PUSCH_PHY",
        "cell": 0,
        "flags": FLAG_SINR | FLAG_EVM | FLAG_TA,
        "t_ns": T0 + 5_400_000,
        "sfn": 517,
        "slot": 9,
        "mu": 0,
        "rnti": 0x4601,
        "harq_id": 2,
        "crc_ok": 1,
        "nof_cb": 3,
        "nof_cb_decoded": 3,
        "ldpc_iters_x100": 233,
        "ldpc_iters_max": 4,
        "sinr_cdb": -37,
        "evm_x1000": 412,
        "ta_ns": -130,
        "t_start_ns": T0 + 4_100_000,
    },
]


def normal(rec: dict[str, Any]) -> dict[str, Any]:
    """`rec` as decode_record returns it: every header field, no padding."""
    tid = BY_NAME[rec["type"]]
    out: dict[str, Any] = {
        "type": rec["type"],
        "ue": rec.get("ue", NO_UE),
        "cell": rec.get("cell", NO_CELL),
        "flags": rec.get("flags", 0),
        "t_ns": rec["t_ns"],
    }
    for name, fmt in TYPES[tid][1]:
        if not name.startswith("_pad"):
            out[name] = rec.get(name, "" if fmt.endswith("s") else 0)
    return out


def vectors() -> dict[str, Any]:
    records = [
        {"name": r["type"].lower(), "fields": normal(r), "hex": encode_record(r).hex()}
        for r in EXAMPLES
    ]
    du = [
        encode_record(r)
        for r in EXAMPLES
        if r["type"] in ("SLOT_CLOCK", "UL_GRANT", "CRC")
    ]
    unknown = struct.pack("<HHHBBq", 999, 24, NO_UE, NO_CELL, 0, T0) + bytes(8)
    datagrams = [
        {
            "name": "du_three_records",
            "hex": encode_datagram(SOURCE_DU, 0xA1B2C3D4, 7, T0 + 1, du).hex(),
            "source": SOURCE_DU,
            "stream_id": 0xA1B2C3D4,
            "seq": 7,
            "t_ns": T0 + 1,
            "types": ["SLOT_CLOCK", "UL_GRANT", "CRC"],
        },
        {
            "name": "an_unknown_type_is_skipped",
            "hex": encode_datagram(
                SOURCE_CU_UP,
                1,
                0,
                T0,
                [
                    unknown,
                    encode_record(next(e for e in EXAMPLES if e["type"] == "DROPS")),
                ],
            ).hex(),
            "source": SOURCE_CU_UP,
            "stream_id": 1,
            "seq": 0,
            "t_ns": T0,
            "types": [999, "DROPS"],
        },
    ]
    good = bytes.fromhex(datagrams[0]["hex"])
    malformed = [
        {"name": "bad_magic", "hex": (b"MCTX" + good[4:]).hex()},
        {"name": "another_version", "hex": (good[:4] + bytes([2]) + good[5:]).hex()},
        {
            "name": "record_length_not_a_multiple_of_4",
            "hex": (
                good[: DATAGRAM.size + 2]
                + struct.pack("<H", 26)
                + good[DATAGRAM.size + 4 :]
            ).hex(),
        },
        {"name": "record_past_the_end", "hex": good[:-4].hex()},
        {
            "name": "known_type_too_short",
            "hex": encode_datagram(
                SOURCE_DU, 1, 0, T0, [struct.pack("<HHHBBq", 6, 16, 0, 0, 0, T0)]
            ).hex(),
        },
        {"name": "bytes_after_the_last_record", "hex": (good + bytes(4)).hex()},
    ]
    return {
        "version": VERSION,
        "sizes": {name: size(tid) for tid, (name, _) in TYPES.items()},
        "records": records,
        "datagrams": datagrams,
        "malformed": malformed,
    }


def check(path: Path) -> bool:
    want = json.loads(path.read_text())
    have = vectors()
    ok = True
    if want != have:
        print(f"{path}: differs from what records.py generates", file=sys.stderr)
        ok = False
    for v in want["records"]:
        raw = bytes.fromhex(v["hex"])
        tid = struct.unpack_from("<H", raw)[0]
        if decode_record(tid, raw) != v["fields"] or encode_record(v["fields"]) != raw:
            print(f"record {v['name']}: does not round-trip", file=sys.stderr)
            ok = False
    for v in want["datagrams"]:
        head, recs = decode_datagram(bytes.fromhex(v["hex"]))
        types = [r["type"] for r in recs]
        if (
            types != v["types"]
            or head["seq"] != v["seq"]
            or head["stream_id"] != v["stream_id"]
        ):
            print(f"datagram {v['name']}: decodes as {head} {types}", file=sys.stderr)
            ok = False
    for v in want["malformed"]:
        try:
            decode_datagram(bytes.fromhex(v["hex"]))
            print(f"malformed {v['name']}: accepted", file=sys.stderr)
            ok = False
        except Malformed:
            pass
    spec = path.with_name("format.md").read_text()
    begin, end = spec.find(TABLES_BEGIN), spec.find(TABLES_END)
    if begin < 0 or spec[begin : end + len(TABLES_END)] != tables():
        print(
            "format.md: its layout tables differ from records.py's (--tables prints them)",
            file=sys.stderr,
        )
        ok = False
    n = len(want["records"]) + len(want["datagrams"]) + len(want["malformed"])
    if ok:
        print(f"{n}/{n} trace record vectors match ({path})")
    return ok


def dump(path: Path) -> None:
    for frame in frames(read_file(path)):
        head, recs = decode_datagram(frame)
        print(json.dumps(head))
        for r in recs:
            print("  " + json.dumps(r))


def listen(port: int, out: Path, seconds: float) -> None:
    """Write every datagram received on 127.0.0.1:port to `out`, framed, for `seconds`."""
    import socket
    import time

    sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    sock.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, 4 << 20)
    sock.bind(("127.0.0.1", port))
    sock.settimeout(0.2)
    end = time.monotonic() + seconds
    n = 0
    with out.open("wb") as f:
        while time.monotonic() < end:
            try:
                data = sock.recv(65_535)
            except TimeoutError:
                continue
            f.write(struct.pack("<I", len(data)) + data)
            n += 1
    print(f"{n} datagrams to {out}")


def main(argv: list[str] | None = None) -> int:
    argv = sys.argv[1:] if argv is None else argv
    default = Path(__file__).with_name("record_vectors.json")
    if argv[:1] == ["--write-vectors"]:
        default.write_text(json.dumps(vectors(), indent=1) + "\n")
        print(f"wrote {default}")
        return 0
    if argv[:1] == ["--tables"]:
        print(tables())
        return 0
    if argv[:1] == ["--listen"] and len(argv) in (3, 4):
        listen(int(argv[1]), Path(argv[2]), float(argv[3]) if len(argv) == 4 else 60.0)
        return 0
    if argv[:1] == ["--dump"] and len(argv) == 2:
        dump(Path(argv[1]))
        return 0
    return 0 if check(Path(argv[0]) if argv else default) else 1


if __name__ == "__main__":
    sys.exit(main())
