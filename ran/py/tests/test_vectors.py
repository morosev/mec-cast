"""ran/schema/vectors.json is the contract; the Rust normaliser reads it too."""

import json
import math
import pathlib

import pytest

from mec_cast_ran import UeIndex, normalise_json, normalise_kpm

VECTORS = json.loads(
    (pathlib.Path(__file__).resolve().parents[2] / "schema" / "vectors.json").read_text()
)


def keyed(rows):
    out = {}
    for r in rows:
        key = (r["cell"], r["ue"], r["metric"], r["gnb_ts_ns"])
        assert key not in out, f"duplicate row {key}"
        out[key] = r
    return out


def check(actual, expected):
    got = keyed([{k: v for k, v in r.as_dict().items() if k != "recv_ns"} for r in actual])
    want = keyed(expected)
    assert set(got) == set(want), (
        f"missing {sorted(set(want) - set(got))}, unexpected {sorted(set(got) - set(want))}"
    )
    for key, w in want.items():
        g = got[key]
        assert math.isclose(g["value"], w["value"], rel_tol=1e-9, abs_tol=1e-9), (key, g, w)
        assert g["unit"] == w["unit"], key
        assert g["source"] == w["source"], key


@pytest.mark.parametrize("case", VECTORS["json"], ids=lambda c: c["name"])
def test_json_vectors(case):
    index = UeIndex()
    rows = [
        r
        for report in case.get("inputs", [case.get("input")])
        for r in normalise_json(report, index)
    ]
    check(rows, case["expected"])


@pytest.mark.parametrize("case", VECTORS["kpm"], ids=lambda c: c["name"])
def test_kpm_vectors(case):
    check(normalise_kpm(case["input"]), case["expected"])


def test_non_objects_produce_nothing():
    assert normalise_json([1, 2]) == []
    assert normalise_kpm({}) == []


def test_every_du_fixture_normalises_to_ue_rows():
    """Every DU fixture yields per-UE rows, whichever layout it uses. A CU
    capture (*.cu.lab.jsonl) has none: PDCP, NGAP and RRC are not per UE."""
    testdata = pathlib.Path(__file__).resolve().parents[2] / "collector" / "testdata"
    for path in sorted(testdata.glob("*.jsonl")):
        if ".cu." in path.name:
            continue
        ue_rows = [
            r
            for line in path.read_text().splitlines()
            if line.strip()
            for r in normalise_json(json.loads(line))
            if r.ue
        ]
        assert ue_rows, f"{path.name}: no per-UE rows"
        assert any(r.metric == "ue.dl_throughput_bps" for r in ue_rows), path.name


def test_the_ocudu_capture_reaches_canonical_delay_names():
    """OCUDU 26.10 sends the scheduling delays flat (avg_<x>, max_<x>). On the
    real capture every one of them must land under its canonical name, the
    ones Campaign 1 reads, and none may fall through to ue.raw."""
    path = (
        pathlib.Path(__file__).resolve().parents[2]
        / "collector"
        / "testdata"
        / "srsran_26.10.0.lab.jsonl"
    )
    metrics = {
        r.metric
        for line in path.read_text().splitlines()
        if line.strip()
        for r in normalise_json(json.loads(line))
    }
    for delay in ("sr_to_pusch", "pusch_harq", "pucch_harq", "crc", "ce"):
        for stat in ("avg", "max"):
            assert f"ue.{delay}_delay_{stat}" in metrics, (delay, stat)
            assert f"ue.raw.{stat}_{delay}_delay" not in metrics, (delay, stat)
    assert "cell.failed_ul_pdcch_allocs" in metrics


def test_the_ocudu_capture_is_fully_mapped():
    """Every field the OCUDU 26.10 lab capture carries has a canonical name and
    a unit: nothing falls through to a raw name or to unit ""."""
    path = (
        pathlib.Path(__file__).resolve().parents[2]
        / "collector"
        / "testdata"
        / "srsran_26.10.0.lab.jsonl"
    )
    index, units = UeIndex(), {}
    for line in path.read_text().splitlines():
        if line.strip():
            for r in normalise_json(json.loads(line), index):
                units[r.metric] = r.unit
    assert units
    assert sorted(m for m in units if "raw." in m) == []
    assert sorted(m for m, unit in units.items() if not unit) == []


def test_the_ocudu_cu_capture_is_fully_mapped():
    """The same for the CU's capture, and none of its rows names a UE."""
    path = (
        pathlib.Path(__file__).resolve().parents[2]
        / "collector"
        / "testdata"
        / "srsran_26.10.0.cu.lab.jsonl"
    )
    index, units = UeIndex(), {}
    for line in path.read_text().splitlines():
        if line.strip():
            for r in normalise_json(json.loads(line), index):
                assert not r.ue, r.metric
                units[r.metric] = r.unit
    assert any(m.startswith("cu.up.pdcp.") for m in units)
    assert sorted(m for m in units if "raw." in m) == []
    assert sorted(m for m, unit in units.items() if not unit) == []


def test_the_ocudu_capture_yields_rlc_and_mac_rows_under_the_rnti():
    """As the collector reads it: one UE index across the stream."""
    path = (
        pathlib.Path(__file__).resolve().parents[2]
        / "collector"
        / "testdata"
        / "srsran_26.10.0.lab.jsonl"
    )
    index, seen_scheduler, rlc, mac = UeIndex(), False, 0, 0
    for line in path.read_text().splitlines():
        if not line.strip():
            continue
        report = json.loads(line)
        seen_scheduler |= "cells" in report
        for r in normalise_json(report, index):
            if r.metric.startswith("ue.rlc."):
                rlc += 1
                if seen_scheduler:
                    assert r.ue == "17921", r.metric
            if r.metric.startswith("cell.mac."):
                mac += 1
                assert r.cell == "1"
    assert rlc and mac
