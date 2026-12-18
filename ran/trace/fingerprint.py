"""Reference implementation of the mec-cast packet fingerprint (v1).

The specification is fingerprint.md beside this file. This module is the
second implementation, after ran/pkt-tap/src/fingerprint.rs. Python tools
copy or import it, and running it checks it against fingerprint_vectors.json:

    python3 ran/trace/fingerprint.py

Standard library only; Python 3.8 or newer.
"""

from __future__ import annotations

import json
import sys
from pathlib import Path

FNV_OFFSET = 0xCBF29CE484222325
FNV_PRIME = 0x100000001B3
MASK64 = (1 << 64) - 1
UDP = 17


def fnv1a64(data: bytes) -> int:
    """FNV-1a, 64-bit: xor the byte in, then multiply, modulo 2**64."""
    h = FNV_OFFSET
    for b in data:
        h ^= b
        h = (h * FNV_PRIME) & MASK64
    return h


def _head(payload: bytes, udp_first: bool) -> bytes:
    """The hashed payload prefix, with the UDP checksum read as zero."""
    head = bytearray(payload)
    if udp_first and len(head) >= 8:
        head[6:8] = b"\x00\x00"
    return bytes(head)


def fingerprint_input(ip: bytes) -> bytes | None:
    """The bytes the fingerprint hashes, or None when it cannot be computed.

    `ip` starts at the IP header. It may be shorter than the packet (a
    truncated capture) or longer (link padding): lengths come from the header.
    """
    if not ip:
        return None
    version = ip[0] >> 4
    if version == 4:
        if len(ip) < 20:
            return None
        ihl = (ip[0] & 0x0F) * 4
        total = int.from_bytes(ip[2:4], "big")
        if ihl < 20 or total < ihl or len(ip) < ihl:
            return None
        p = min(16, total - ihl)
        if len(ip) < ihl + p:
            return None
        offset = int.from_bytes(ip[6:8], "big") & 0x1FFF
        head = _head(ip[ihl : ihl + p], ip[9] == UDP and offset == 0)
        return (
            b"\x04"
            + ip[12:16]  # source
            + ip[16:20]  # destination
            + ip[9:10]  # protocol
            + ip[4:6]  # identification
            + ip[6:8]  # flags and fragment offset
            + ip[2:4]  # total length
            + head
        )
    if version == 6:
        if len(ip) < 40:
            return None
        payload_len = int.from_bytes(ip[4:6], "big")
        p = min(16, payload_len)
        if len(ip) < 40 + p:
            return None
        flow = int.from_bytes(ip[1:4], "big") & 0xFFFFF
        head = _head(ip[40 : 40 + p], ip[6] == UDP)
        return (
            b"\x06"
            + ip[8:24]  # source
            + ip[24:40]  # destination
            + ip[6:7]  # next header
            + ip[4:6]  # payload length
            + flow.to_bytes(4, "big")  # flow label
            + head
        )
    return None


def fingerprint(ip: bytes) -> int | None:
    data = fingerprint_input(ip)
    return None if data is None else fnv1a64(data)


def to_hex(fp: int | None) -> str | None:
    """The text form: 16 lowercase hex digits."""
    return None if fp is None else format(fp, "016x")


def check(path: Path) -> int:
    """Check every vector in `path`; return the number of failures."""
    vectors = json.loads(path.read_text())
    failures = 0

    def fail(name: str, what: str, got: object, want: object) -> None:
        nonlocal failures
        failures += 1
        print(f"FAIL {name}: {what} is {got}, expected {want}")

    for v in vectors["fnv1a64"]:
        got = format(fnv1a64(bytes.fromhex(v["input_hex"])), "016x")
        if got != v["hash"]:
            fail(repr(v["input_hex"]), "fnv1a64", got, v["hash"])
    by_name = {}
    for v in vectors["packets"]:
        ip = bytes.fromhex(v["ip_hex"])
        data = fingerprint_input(ip)
        got_input = None if data is None else data.hex()
        if got_input != v["input_hex"]:
            fail(v["name"], "input", got_input, v["input_hex"])
        got_fp = to_hex(fingerprint(ip))
        if got_fp != v["fingerprint"]:
            fail(v["name"], "fingerprint", got_fp, v["fingerprint"])
        by_name[v["name"]] = got_fp
    for a, b in vectors["same"]:
        if by_name[a] is None or by_name[a] != by_name[b]:
            fail(f"{a} = {b}", "fingerprints", by_name[a], by_name[b])
    for v in vectors["encapsulated"]:
        outer = bytes.fromhex(v["ip_hex"])
        offset = v["inner_offset"]
        got_fp = None if offset is None else to_hex(fingerprint(outer[offset:]))
        if got_fp != v["fingerprint"]:
            fail(v["name"], "inner fingerprint", got_fp, v["fingerprint"])
    count = sum(len(vectors[k]) for k in ("fnv1a64", "packets", "same", "encapsulated"))
    print(f"{count - failures}/{count} vectors match ({path})")
    return failures


if __name__ == "__main__":
    default = Path(__file__).with_name("fingerprint_vectors.json")
    sys.exit(1 if check(Path(sys.argv[1]) if len(sys.argv) > 1 else default) else 0)
