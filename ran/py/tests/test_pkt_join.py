"""tools/pkt_join.py: a packet's journey through the taps, segment by segment."""

from __future__ import annotations

import csv
import importlib.util
from pathlib import Path

REPO = Path(__file__).resolve().parents[3]
spec = importlib.util.spec_from_file_location("pkt_join", REPO / "tools" / "pkt_join.py")
pkt_join = importlib.util.module_from_spec(spec)
spec.loader.exec_module(pkt_join)

COLUMNS = ["t_ns", "site", "iface", "dir", "fp", "encap"]
T0 = 1_797_673_000_000_000_000
MS = 1_000_000


def write(run: Path, site: str, rows: list[tuple]) -> None:
    d = run / f"pkt-{site}"
    d.mkdir(parents=True)
    with (d / "packets.csv").open("w", newline="") as fh:
        w = csv.writer(fh)
        w.writerow(COLUMNS)
        for r in rows:
            w.writerow([r[0], site, *r[1:]])


def lab_like_run(tmp_path: Path) -> Path:
    """Three uplink packets UE -> DU (F1-U out) -> CU (N3 out) -> edge (N6),
    one downlink packet back, and signalling only the core sees."""
    run = tmp_path / "run"
    ue, du, cu, edge = [], [], [], []
    for i, fp in enumerate(["a1", "a2", "a3"]):
        t = T0 + i * 100 * MS
        ue.append((t, "wwan0", "out", fp, ""))
        du.append((t + 20 * MS + i * MS, "eth1", "out", fp, "f1u"))
        if fp != "a3":  # lost before the CU: not seen everywhere
            cu.append((t + 21 * MS + i * MS, "eth2", "out", fp, "gtpu"))
            edge.append((t + 22 * MS + i * MS, "eth3", "in", fp, ""))
    edge.append((T0 + 500 * MS, "eth3", "out", "b1", ""))
    cu.append((T0 + 501 * MS, "eth2", "in", "b1", "gtpu"))
    du.append((T0 + 502 * MS, "eth1", "in", "b1", "f1u"))
    ue.append((T0 + 510 * MS, "wwan0", "in", "b1", ""))
    cu.append((T0 + 600 * MS, "eth2", "out", "sctp", ""))  # never at the UE
    write(run, "ue", ue)
    write(run, "du", du)
    write(run, "cu", cu)
    write(run, "edge", edge)
    return run


def test_points_are_ordered_along_the_path(tmp_path):
    j = pkt_join.journeys(pkt_join.load(lab_like_run(tmp_path)), "ue", 0.5)
    assert j["uplink"]["points"] == [
        "ue/wwan0/ip/out",
        "du/eth1/f1u/out",
        "cu/eth2/gtpu/out",
        "edge/eth3/ip/in",
    ]
    assert j["downlink"]["points"] == [
        "edge/eth3/ip/out",
        "cu/eth2/gtpu/in",
        "du/eth1/f1u/in",
        "ue/wwan0/ip/in",
    ]


def test_segments_count_the_packets_both_points_saw(tmp_path):
    j = pkt_join.journeys(pkt_join.load(lab_like_run(tmp_path)), "ue", 0.5)
    rows = {(r["direction"], r["from"]): r for r in pkt_join.summarise(j)}
    air = rows[("uplink", "ue/wwan0/ip/out")]
    assert (air["packets"], air["of"], air["everywhere"]) == (3, 3, 2)
    assert air["p50_us"] == 21_000.0 and air["max_us"] == 22_000.0
    f1u_to_n3 = rows[("uplink", "du/eth1/f1u/out")]
    assert f1u_to_n3["packets"] == 2 and f1u_to_n3["p50_us"] == 1_000.0
    assert rows[("downlink", "du/eth1/f1u/in")]["p50_us"] == 8_000.0


def test_a_point_seeing_too_few_packets_is_left_out(tmp_path):
    # The CU saw 2 of 3 uplink packets: in at 0.5, out at 0.9.
    sites = pkt_join.load(lab_like_run(tmp_path))
    j = pkt_join.journeys(sites, "ue", 0.9)
    assert "cu/eth2/gtpu/out" not in j["uplink"]["points"]


def test_the_cli_writes_journeys(tmp_path, capsys):
    run = lab_like_run(tmp_path)
    out = tmp_path / "journeys.csv"
    assert pkt_join.main([str(run), "-o", str(out)]) == 0
    assert "uplink: 3 packets at the UE, 2 seen at every point" in capsys.readouterr().out
    rows = list(csv.DictReader(out.open()))
    assert {r["point"] for r in rows if r["fp"] == "b1"} == {
        "edge/eth3/ip/out",
        "cu/eth2/gtpu/in",
        "du/eth1/f1u/in",
        "ue/wwan0/ip/in",
    }
