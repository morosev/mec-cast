"""tools/ran_delays.py: each section's share of a frame's time, from frames.csv."""

import importlib.util
import pathlib
import xml.etree.ElementTree as ET

import pytest

REPO = pathlib.Path(__file__).resolve().parents[3]
spec = importlib.util.spec_from_file_location("ran_delays", REPO / "tools" / "ran_delays.py")
delays = importlib.util.module_from_spec(spec)
spec.loader.exec_module(delays)

UP = delays.PATHS["uplink"]


def write(path, frames):
    """`frames`: each a direction and its stages' last times, in µs."""
    lines = ["frame,dir," + ",".join(f"last_{s}" for s in UP)]
    for i, (d, at) in enumerate(frames):
        lines.append(f"f{i},{d}," + ",".join(str(at[s] * 1000) if s in at else "" for s in UP))
    path.write_text("\n".join(lines) + "\n")


def test_sections_add_up_and_a_frame_missing_a_point_is_left_out(tmp_path, capsys):
    at = dict(zip(UP, [0, 100, 200_100, 203_100, 203_110, 203_160, 203_163, 203_168, 203_200]))
    partial = {k: v for k, v in at.items() if k != "n6"}
    f, out = tmp_path / "frames.csv", tmp_path / "d.svg"
    write(f, [("uplink", at), ("uplink", at), ("uplink", partial)])
    assert delays.main([str(f), "--out", str(out)]) == 0
    got = capsys.readouterr().out
    assert "uplink: 2 frames, median 203 ms" in got
    assert "downlink" not in got
    svg = out.read_text()
    ET.fromstring(svg)  # well-formed: "<0.01 %" is escaped everywhere
    assert "3.0 µs" in svg and "200 ms" in svg and "&lt;0.01 %" in svg


def test_a_point_no_tap_covered_joins_its_neighbours(tmp_path):
    at = {s: i * 1000 for i, s in enumerate(UP) if s != "f1u"}
    rows = [{"dir": "uplink", **{f"last_{s}": str(at.get(s, "")) for s in UP}}] * 3
    ss, total = delays.sections(rows, "uplink")
    assert [(s["from"], s["to"]) for s in ss][3] == ("du_done", "cu_rx")
    assert ss[3]["name"] == "DU done to CU in"
    assert sum(s["ns"][0] for s in ss) == total[0] == 8000


def test_no_complete_frame_is_an_error(tmp_path):
    f = tmp_path / "frames.csv"
    write(f, [])
    with pytest.raises(SystemExit):
        delays.main([str(f), "--out", str(tmp_path / "d.svg")])
