"""tools/ran_sched_check.py: the DU's trace records against OCUDU's schedlog."""

import importlib.util
import pathlib
import struct
import sys

REPO = pathlib.Path(__file__).resolve().parents[3]
sys.path.insert(0, str(REPO / "ran" / "trace"))
import records  # noqa: E402

spec = importlib.util.spec_from_file_location(
    "ran_sched_check", REPO / "tools" / "ran_sched_check.py"
)
check_mod = importlib.util.module_from_spec(spec)
spec.loader.exec_module(check_mod)

T0 = 1_797_700_000_000_000_000
MS = 1_000_000
RNTI = 0x4601


def trace_file(path, recs):
    d = records.encode_datagram(1, 7, 0, T0, [records.encode_record(r) for r in recs])
    path.write_bytes(struct.pack("<I", len(d)) + d)


def ul(t, sfn, slot, h, **kw):
    r = {
        "type": "UL_GRANT",
        "t_ns": t,
        "sfn": sfn,
        "slot": slot,
        "mu": 0,
        "rnti": RNTI,
        "harq_id": h,
        "new_data": 1,
        "rv": 0,
        "nof_retx": 0,
        "k": 4,
        "order": 0,
        "prb_start": 0,
        "prb_len": 52,
        "sym_start": 0,
        "sym_len": 14,
        "mcs": 4,
        "tbs": 512,
    }
    r.update(kw)
    return r


def dl(t, sfn, slot, h, **kw):
    r = ul(t, sfn, slot, h, prb_len=2, sym_start=1, sym_len=13, mcs=28, tbs=169)
    r.update(type="DL_GRANT", **kw)
    return r


def block(sfn, slot, *lines):
    head = (
        f"2026-12-19T17:44:20.818961 [SCHED   ] [D] [{sfn:6}.{slot}] "
        "Slot decisions pci=0 t=6us (...):"
    )
    return [head] + [f"- {x}" for x in lines]


def pusch(h, tbs=512):
    return (
        f"UE PUSCH: ue=0 c-rnti=0x4601 h_id={h} rb=[0..52) symb=[0..14) tbs={tbs} rv=0 "
        "nrtx=0 nof_layers=1 cg=No k2=4"
    )


def pdsch(h):
    return (
        f"UE PDSCH: ue=0 c-rnti=0x4601 h_id={h} rb=[0..2) symb=[1..14) cw[0]: tbs=169 "
        "mcs=28 rv=0 nrtx=0 k1=4 dl_bo=0"
    )


def schedlog(path):
    lines = []
    # Two SFN wraps before the trace starts, then the trace's slots across a wrap.
    for sfn in (1020, 5, 1020, 7):
        lines += block(sfn, 2, pusch(1))
    lines += block(1023, 9, pusch(2), pdsch(0))
    lines += block(0, 0, pusch(3))
    lines += [
        "2026-12-19T17:44:20.818965 [SCHED   ] [D] [     0.4] Processed slot events pci=0:",
        "- HARQ-ACK: ue=0 rnti=0x4601 slot_rx=0.0 h_id=0 ack=1 tbs=169",
    ]
    lines += block(0, 4, pusch(4))
    path.write_text("\n".join(lines) + "\n")


def test_grants_and_acks_that_match_schedlog_pass(tmp_path):
    schedlog(tmp_path / "s.txt")
    ack = {
        "type": "HARQ_ACK",
        "t_ns": T0 + 6 * MS,
        "sfn": 0,
        "slot": 0,
        "mu": 0,
        "rnti": RNTI,
        "harq_id": 0,
        "ack": 1,
    }
    trace_file(
        tmp_path / "t.rtr",
        [
            ul(T0, 1023, 9, 2),
            dl(T0, 1023, 9, 0),
            ul(T0 + MS, 0, 0, 3),
            ul(T0 + 5 * MS, 0, 4, 4),
            ack,
        ],
    )
    s = check_mod.check(tmp_path / "t.rtr", tmp_path / "s.txt")
    assert s["grants_ok"] == 4 and s["schedlog_only"] == 0
    assert s["acks_ok"] == 1
    assert check_mod.main([str(tmp_path / "t.rtr"), str(tmp_path / "s.txt")]) == 0


def test_a_wrong_field_and_a_missing_record_are_caught(tmp_path):
    schedlog(tmp_path / "s.txt")
    trace_file(
        tmp_path / "t.rtr",
        [
            ul(T0, 1023, 9, 2, tbs=504),
            ul(T0 + 5 * MS, 0, 4, 4),
        ],
    )
    s = check_mod.check(tmp_path / "t.rtr", tmp_path / "s.txt")
    assert s["differs_tbs"] == 1
    # The PDSCH of 1023.9 and the PUSCH of 0.0 have no record.
    assert s["schedlog_only"] == 2
    assert check_mod.main([str(tmp_path / "t.rtr"), str(tmp_path / "s.txt")]) == 1
