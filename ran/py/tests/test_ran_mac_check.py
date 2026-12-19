"""tools/ran_mac_check.py: the DU's trace records against OCUDU's MAC pcap."""

import importlib.util
import pathlib
import struct
import sys

REPO = pathlib.Path(__file__).resolve().parents[3]
sys.path.insert(0, str(REPO / "ran" / "trace"))
import records  # noqa: E402

spec = importlib.util.spec_from_file_location("ran_mac_check", REPO / "tools" / "ran_mac_check.py")
check_mod = importlib.util.module_from_spec(spec)
spec.loader.exec_module(check_mod)

T0 = 1_797_700_000_000_000_000
MS = 1_000_000
RNTI = 0x4601

#: An RLC AM PDU (18-bit SN), then a PDCP header and an IPv4 header's start.
SDU = bytes.fromhex("8000298000294500008c739340003f11") + bytes(126)


def trace_file(path, recs, t_first, t_last):
    """A framed trace file: one datagram with the records, one empty, at the
    times the trace's span is read from."""
    out = b""
    for seq, (t, body) in enumerate([(t_first, recs), (t_last, [])]):
        d = records.encode_datagram(1, 7, seq, t, [records.encode_record(r) for r in body])
        out += struct.pack("<I", len(d)) + d
    path.write_bytes(out)


def mac_pdu(lcid, sdu):
    """One sub-PDU with an 8-bit L, then padding."""
    return bytes([lcid, len(sdu)]) + sdu + bytes([63])


def pcap_file(path, tbs):
    """A classic pcap of DLT 252 records, framed as OCUDU's udp mac_type."""
    out = struct.pack("<IHHiIII", 0xA1B2C3D4, 2, 4, 0, 0, 65535, 252)
    for t_ns, direction, harq, sfn, sf, pdu in tbs:
        tags = struct.pack(">HH", 12, 3) + b"udp" + b"\0" + struct.pack(">HH", 0, 0)
        ctx = bytes([1, direction, 3, 0x02]) + struct.pack(">H", RNTI)
        ctx += bytes([0x03, 0, 1, 0x06, harq, 0x05, 0, 0x04]) + struct.pack(">H", (sfn << 4) | sf)
        rec = tags + b"mac-nr" + ctx + bytes([0x01]) + pdu
        sec, ns = divmod(t_ns, 10**9)
        out += struct.pack("<IIII", sec, ns // 1000, len(rec), len(rec)) + rec
    path.write_bytes(out)


def sdu_record(t, snap):
    return {
        "type": "MAC_SDU",
        "t_ns": t,
        "sfn": 100,
        "slot": 3,
        "mu": 0,
        "rnti": RNTI,
        "harq_id": 2,
        "dir": 1,
        "lcid": 4,
        "snap_len": len(snap),
        "len": len(SDU),
        "snap": snap.hex(),
    }


def grant(t, tbs):
    return {
        "type": "DL_GRANT",
        "t_ns": t,
        "sfn": 100,
        "slot": 3,
        "mu": 0,
        "rnti": RNTI,
        "harq_id": 2,
        "tbs": tbs,
    }


def test_records_that_match_the_pcap_pass(tmp_path):
    pdu = mac_pdu(4, SDU)
    trace_file(
        tmp_path / "t.rtr",
        [grant(T0 + 30 * MS, len(pdu)), sdu_record(T0 + 31 * MS, SDU[:16])],
        T0,
        T0 + 900 * MS,
    )
    pcap_file(
        tmp_path / "m.pcap",
        [
            (T0 + 32 * MS, 1, 2, 100, 3, pdu),
            # Before the trace recorded: no grant expected.
            (T0 - 500 * MS, 1, 5, 90, 1, mac_pdu(4, SDU)),
        ],
    )
    s = check_mod.check(tmp_path / "t.rtr", tmp_path / "m.pcap")
    assert s["sdus_found"] == 1 and "sdus_missing" not in s
    assert s["tbs_grant_ok"] == 1 and s["tbs_outside_trace"] == 1
    assert check_mod.main([str(tmp_path / "t.rtr"), str(tmp_path / "m.pcap")]) == 0


def test_a_snap_one_byte_late_and_a_wrong_tbs_are_caught(tmp_path):
    # The fork's DL hook once read the SDU after encode_sdu moved it a byte.
    pdu = mac_pdu(4, SDU)
    trace_file(
        tmp_path / "t.rtr",
        [grant(T0 + 30 * MS, len(pdu) + 8), sdu_record(T0 + 31 * MS, SDU[1:17])],
        T0,
        T0 + 900 * MS,
    )
    pcap_file(tmp_path / "m.pcap", [(T0 + 32 * MS, 1, 2, 100, 3, pdu)])
    s = check_mod.check(tmp_path / "t.rtr", tmp_path / "m.pcap")
    assert s["sdus_missing"] == 1
    assert s["tbs_grant_size_differs"] == 1
    assert check_mod.main([str(tmp_path / "t.rtr"), str(tmp_path / "m.pcap")]) == 1


def test_subpdus_skip_fixed_ces_and_read_16_bit_lengths():
    long_sdu = bytes(300)
    pdu = bytes([61, 0x10]) + bytes([0x40 | 5]) + struct.pack(">H", 300) + long_sdu + bytes([63])
    assert [(lc, len(b)) for lc, b in check_mod.subpdus(pdu, 1)] == [(5, 300)]


def test_a_compressed_trace_file_reads_whole_and_cut_short(tmp_path):
    import shutil
    import subprocess

    import pytest

    if shutil.which("zstd") is None:
        pytest.skip("no zstd command")
    trace_file(tmp_path / "t.rtr", [sdu_record(T0, SDU[:16])], T0, T0 + MS)
    plain = (tmp_path / "t.rtr").read_bytes()
    # Two frames, as the collector writes a second at a time.
    half = 4 + struct.unpack_from("<I", plain)[0]
    zst = b""
    for part in (plain[:half], plain[half:]):
        zst += subprocess.run(["zstd", "-1", "-c"], input=part, capture_output=True).stdout
    (tmp_path / "trace.rtr.zst").write_bytes(zst)
    assert records.find_file(tmp_path).name == "trace.rtr.zst"
    assert records.read_file(tmp_path / "trace.rtr.zst") == plain
    # A crash inside the second frame: the first one's datagram stays.
    (tmp_path / "trace.rtr.zst").write_bytes(zst[:-6])
    assert records.read_file(tmp_path / "trace.rtr.zst") == plain[:half]
