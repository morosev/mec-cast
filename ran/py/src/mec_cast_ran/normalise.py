"""srsRAN / OCUDU JSON reports and E2SM-KPM indications -> :class:`RanSample` rows.

The rules, kept identical to ``ran/collector/src/normalise.rs`` by
``ran/schema/vectors.json``:

JSON (srsRAN metrics, both layouts — ``ue_list[].ue_container`` up to 24.x,
``cells[].{cell_metrics,event_list,ue_list}`` from 25.x):

* every **numeric** field of a UE becomes ``ue.<canonical>`` when the field is
  in :data:`JSON_UE`, otherwise ``ue.raw.<field>``;
* a UE field that is an ``{"avg": .., "max": ..}`` object becomes one row per
  numeric key, ``<name>_<key>``;
* cell fields likewise, ``cell.<canonical>`` / ``cell.raw.<field>``; a numeric
  array becomes ``<name>_mean``, except the scheduler's ``latency_histogram``,
  which becomes one row per bin (:data:`HISTOGRAMS`);
* each ``event_list`` entry becomes ``event.<event_type>`` = 1 for its RNTI;
* booleans, strings, ``null`` and identity fields (rnti, pci, ue, gnb_du_id)
  are not measurements and produce no row;
* OCUDU (26.10) sends its other layers as messages of their own:

  - ``rlc_metrics`` becomes per-UE rows ``ue.rlc.drb<id>.<ul|dl>_<field>`` (rx
    is the uplink, tx the downlink), with the SDU and PDU latency sums turned
    into averages in ns. An RLC message names its UE by the DU's UE index,
    not the RNTI. The scheduler message carries both (``ue`` and ``rnti``), so
    a :class:`UeIndex` passed across one gNB's stream of reports maps the
    index to that RNTI and cell; without one the UE is ``du-ue:<index>`` and
    the cell "";
  - ``du.du_high.mac.<dl|ul>[]`` becomes per-cell rows
    ``cell.mac.<dl|ul>_<field>``;
  - ``du_low`` (the DU's upper PHY) becomes ``du.phy.<path>``, and each
    ``cu-up.<layer>`` (PDCP, NR-U) ``cu.up.<layer>.<path>``: the JSON path,
    with OCUDU's shared leaf names made canonical by :data:`LEAF`;
  - ``cu-cp`` becomes ``cu.cp.ngap.<amf>.*``, ``cu.cp.rrc.du<id>.*`` and the
    ``cu.cp.ho_*`` totals. A counter by cause (a ``{cause: count}`` object,
    or for RRC resumes a bare array) gives its total and one row per
    non-zero cause;
  - ``executor_metrics``, ``app_resource_usage`` and ``buffer_pool``, which
    the DU and the CU both send, become ``app.exec.<name>.*``, ``app.*`` and
    ``app.buffer_pool.*``. Nothing in them says which process sent them: the
    stream they arrived on does.

  The rows of these last three kinds name no cell and no UE;
* a report with none of these produces nothing — its raw form is still kept
  by whoever recorded it.

Nothing is guessed: a field whose unit the source does not settle gets unit
"". Rows are returned sorted by (cell, ue, metric) so both implementations
agree on order.
"""

from __future__ import annotations

import datetime as _dt
import math
import re
from typing import Any, Iterable

from .model import RanSample

# --- JSON (srsRAN / OCUDU) ----------------------------------------------------

#: srsRAN / OCUDU per-UE field -> (canonical metric, unit, scale)
JSON_UE: dict[str, tuple[str, str, float]] = {
    "dl_brate": ("ue.dl_throughput_bps", "bit/s", 1.0),
    "ul_brate": ("ue.ul_throughput_bps", "bit/s", 1.0),
    "dl_mcs": ("ue.dl_mcs", "index", 1.0),
    "ul_mcs": ("ue.ul_mcs", "index", 1.0),
    "cqi": ("ue.cqi", "index", 1.0),
    "ri": ("ue.dl_ri", "layers", 1.0),
    "dl_ri": ("ue.dl_ri", "layers", 1.0),
    "ul_ri": ("ue.ul_ri", "layers", 1.0),
    "dl_nof_ok": ("ue.dl_harq_ok", "count", 1.0),
    "dl_nof_nok": ("ue.dl_harq_nok", "count", 1.0),
    "ul_nof_ok": ("ue.ul_harq_ok", "count", 1.0),
    "ul_nof_nok": ("ue.ul_harq_nok", "count", 1.0),
    "dl_bs": ("ue.dl_buffer_bytes", "byte", 1.0),
    "bsr": ("ue.ul_bsr_bytes", "byte", 1.0),
    "last_phr": ("ue.phr_db", "dB", 1.0),
    "pusch_snr_db": ("ue.pusch_snr_db", "dB", 1.0),
    "pucch_snr_db": ("ue.pucch_snr_db", "dB", 1.0),
    "pusch_rsrp_db": ("ue.pusch_rsrp_db", "dB", 1.0),
    "ta_ns": ("ue.ta_ns", "ns", 1.0),
    "pusch_ta_ns": ("ue.pusch_ta_ns", "ns", 1.0),
    "pucch_ta_ns": ("ue.pucch_ta_ns", "ns", 1.0),
    "srs_ta_ns": ("ue.srs_ta_ns", "ns", 1.0),
    # The scheduling delays are ms: OCUDU 26.10 fills them from the ``*_ms``
    # fields of scheduler_ue_metrics, and srsRAN 25.04 declares them "ms".
    # Both send them flat, avg_<x> / max_<x> (testdata/srsran_26.10.0.lab.jsonl);
    # an {avg, max} object is read under the same canonical names.
    "sr_to_pusch_delay": ("ue.sr_to_pusch_delay", "ms", 1.0),
    "pusch_harq_delay": ("ue.pusch_harq_delay", "ms", 1.0),
    "pucch_harq_delay": ("ue.pucch_harq_delay", "ms", 1.0),
    "crc_delay": ("ue.crc_delay", "ms", 1.0),
    "ce_delay": ("ue.ce_delay", "ms", 1.0),
    "avg_sr_to_pusch_delay": ("ue.sr_to_pusch_delay_avg", "ms", 1.0),
    "max_sr_to_pusch_delay": ("ue.sr_to_pusch_delay_max", "ms", 1.0),
    "avg_pusch_harq_delay": ("ue.pusch_harq_delay_avg", "ms", 1.0),
    "max_pusch_harq_delay": ("ue.pusch_harq_delay_max", "ms", 1.0),
    "avg_pucch_harq_delay": ("ue.pucch_harq_delay_avg", "ms", 1.0),
    "max_pucch_harq_delay": ("ue.pucch_harq_delay_max", "ms", 1.0),
    "avg_crc_delay": ("ue.crc_delay_avg", "ms", 1.0),
    "max_crc_delay": ("ue.crc_delay_max", "ms", 1.0),
    "avg_ce_delay": ("ue.ce_delay_avg", "ms", 1.0),
    "max_ce_delay": ("ue.ce_delay_max", "ms", 1.0),
    "max_dl_lcid0_flush_delay": ("ue.dl_lcid0_flush_delay_max", "ms", 1.0),
    "max_dl_lcid1_flush_delay": ("ue.dl_lcid1_flush_delay_max", "ms", 1.0),
    "max_pusch_distance": ("ue.max_pusch_distance", "ms", 1.0),
    "max_pdsch_distance": ("ue.max_pdsch_distance", "ms", 1.0),
    # Invalid UCI receptions (OCUDU 26.10).
    "nof_pucch_f0f1_invalid_harqs": ("ue.pucch_f0f1_invalid_harqs", "count", 1.0),
    "nof_pucch_f2f3f4_invalid_harqs": ("ue.pucch_f2f3f4_invalid_harqs", "count", 1.0),
    "nof_pucch_f2f3f4_invalid_csis": ("ue.pucch_f2f3f4_invalid_csis", "count", 1.0),
    "nof_pusch_invalid_harqs": ("ue.pusch_invalid_harqs", "count", 1.0),
    "nof_pusch_invalid_csis": ("ue.pusch_invalid_csis", "count", 1.0),
}

#: srsRAN / OCUDU per-cell field -> (canonical metric, unit, scale)
JSON_CELL: dict[str, tuple[str, str, float]] = {
    "dl_brate": ("cell.dl_throughput_bps", "bit/s", 1.0),
    "ul_brate": ("cell.ul_throughput_bps", "bit/s", 1.0),
    "error_indication_count": ("cell.error_indications", "count", 1.0),
    "nof_failed_pdcch_allocs": ("cell.failed_pdcch_allocs", "count", 1.0),
    "nof_failed_uci_allocs": ("cell.failed_uci_allocs", "count", 1.0),
    # OCUDU 26.10 splits nof_failed_pdcch_allocs by direction and search space.
    "failed_dl_pdcch": ("cell.failed_dl_pdcch_allocs", "count", 1.0),
    "failed_ul_pdcch": ("cell.failed_ul_pdcch_allocs", "count", 1.0),
    "failed_common_dl_pdcch": ("cell.failed_common_dl_pdcch_allocs", "count", 1.0),
    "failed_common_ul_pdcch": ("cell.failed_common_ul_pdcch_allocs", "count", 1.0),
    "failed_fallback_uci_allocs": ("cell.failed_fallback_uci_allocs", "count", 1.0),
    "msg3_nof_dtx": ("cell.msg3_dtx", "count", 1.0),
    "late_dl_harqs": ("cell.late_dl_harqs", "count", 1.0),
    "late_ul_harqs": ("cell.late_ul_harqs", "count", 1.0),
    "msg3_nof_ok": ("cell.msg3_ok", "count", 1.0),
    "msg3_nof_nok": ("cell.msg3_nok", "count", 1.0),
    "nof_conres_timer_expired": ("cell.conres_timer_expired", "count", 1.0),
    "nof_conres_ce_never_acked": ("cell.conres_ce_never_acked", "count", 1.0),
    "total_prach_preambles": ("cell.prach_preambles", "count", 1.0),
    "two_step_prachs_detected": ("cell.two_step_prachs", "count", 1.0),
    "pusch_prbs_used_per_tdd_slot_idx": ("cell.pusch_prbs_used", "prb", 1.0),
    "pdsch_prbs_used_per_tdd_slot_idx": ("cell.pdsch_prbs_used", "prb", 1.0),
    # The scheduler's slot decision latency: std::chrono::microseconds.
    "average_latency": ("cell.avg_latency", "us", 1.0),
    "max_latency": ("cell.max_latency", "us", 1.0),
    # OCUDU 26.10 fills it from avg_prach_delay_slots (srsRAN 25.04 said "ms").
    "avg_prach_delay": ("cell.avg_prach_delay", "slot", 1.0),
    # PUCCH RBs used per UL slot, averaged over the report.
    "pucch_tot_rb_usage_avg": ("cell.pucch_rb_usage_avg", "prb", 1.0),
}

#: Arrays that give one row per bin: (scope, field) -> (metric prefix, bin
#: width in us). The scheduler's decision-latency histogram counts slots in
#: bins of 50 us (``scheduler_cell_metrics::nof_usec_per_bin``); the last bin
#: is open-ended.
HISTOGRAMS: dict[tuple[str, str], tuple[str, int]] = {
    ("cell", "latency_histogram"): ("cell.latency_hist", 50),
}

#: Identity, not measurement.
_IDENTITY = {"rnti", "pci", "ue", "timestamp", "gnb_du_id"}


def _number(v: Any) -> float | None:
    if isinstance(v, bool) or v is None:
        return None
    if isinstance(v, (int, float)) and math.isfinite(v):
        return float(v)
    return None


def _numbers(raw: Any) -> list[float] | None:
    """The numbers of an all-numeric, non-empty list."""
    if not isinstance(raw, list) or not raw:
        return None
    nums = [n for n in map(_number, raw) if n is not None]
    return nums if len(nums) == len(raw) else None


_UNSAFE = re.compile(r"[^A-Za-z0-9_-]")


def _label(s: str) -> str:
    """A name segment taken from data (an executor, AMF or cause name), made
    safe for a dotted metric name and an unquoted CSV field: anything outside
    ``[A-Za-z0-9_-]`` becomes ``_``."""
    return _UNSAFE.sub("_", s)


def _parse_iso_ns(text: str) -> int | None:
    t = text.strip()
    if t.endswith("Z"):
        t = t[:-1] + "+00:00"
    try:
        d = _dt.datetime.fromisoformat(t)
    except ValueError:
        return None
    if d.tzinfo is None:
        d = d.replace(tzinfo=_dt.timezone.utc)  # srsRAN writes no zone: UTC
    epoch = _dt.datetime(1970, 1, 1, tzinfo=_dt.timezone.utc)
    delta = d - epoch
    return (delta.days * 86_400 + delta.seconds) * 1_000_000_000 + delta.microseconds * 1_000


def _ts_ns(v: Any) -> int | None:
    if isinstance(v, str):
        return _parse_iso_ns(v)
    n = _number(v)
    if n is None or n <= 0:
        return None
    # Microsecond rounding, as the Rust side: f64 epoch seconds hold ~1e-7.
    return round(n * 1e6) * 1_000


def report_timestamp_ns(report: dict) -> int | None:
    """The gNB's timestamp for a report: top level, else the first cell's."""
    if "timestamp" in report:
        return _ts_ns(report["timestamp"])
    cells = report.get("cells")
    if isinstance(cells, list) and cells and isinstance(cells[0], dict):
        return _ts_ns(cells[0].get("timestamp"))
    return None


def _fields(
    obj: dict, table: dict[str, tuple[str, str, float]], scope: str
) -> Iterable[tuple[str, float, str]]:
    """(metric, value, unit) for every measurement in one UE or cell object."""
    for key, raw in obj.items():
        if key in _IDENTITY:
            continue
        name, unit, scale = table.get(key, (f"{scope}.raw.{key}", "", 1.0))
        n = _number(raw)
        nums = _numbers(raw)
        if n is not None:
            yield name, n * scale, unit
        elif isinstance(raw, dict):
            for sub, v in raw.items():
                n = _number(v)
                if n is not None:
                    yield f"{name}_{sub}", n * scale, unit
        elif nums is not None:
            histogram = HISTOGRAMS.get((scope, key))
            if histogram is not None:
                prefix, width = histogram
                for k, x in enumerate(nums):
                    yield f"{prefix}_{k * width}us", x, "count"
            else:
                yield f"{name}_mean", sum(nums) / len(nums) * scale, unit


#: RLC counters, per direction: field -> (suffix, unit). rx is what the gNB
#: received (uplink), tx what it sent (downlink).
RLC_FIELDS: dict[str, tuple[str, str]] = {
    "num_sdus": ("sdus", "count"),
    "num_sdu_bytes": ("sdu_bytes", "byte"),
    "num_pdus": ("pdus", "count"),
    "num_pdu_bytes": ("pdu_bytes", "byte"),
    "num_lost_pdus": ("lost_pdus", "count"),
    "num_malformed_pdus": ("malformed_pdus", "count"),
    "num_dropped_sdus": ("dropped_sdus", "count"),
    "num_discarded_sdus": ("discarded_sdus", "count"),
    "num_discard_failures": ("discard_failures", "count"),
    "max_pdu_latency_ns": ("pdu_latency_max_ns", "ns"),
}

#: DU-high MAC processing, per direction: field -> (suffix, unit, scale).
MAC_FIELDS: dict[str, tuple[str, str, float]] = {
    "average_latency_us": ("latency_avg_ns", "ns", 1000.0),
    "max_latency_us": ("latency_max_ns", "ns", 1000.0),
    "min_latency_us": ("latency_min_ns", "ns", 1000.0),
    # 100 x the average slot's latency / the report period (mac.cpp): a
    # percent, but of the whole period, so 1/nof_slots of the MAC's load.
    "cpu_usage_percent": ("cpu_usage", "%", 1.0),
}

#: OCUDU's leaf names, shared by its PHY and CU-UP generators:
#: field -> (suffix, unit, scale).
LEAF: dict[str, tuple[str, str, float]] = {
    "average_latency_us": ("latency_avg_ns", "ns", 1000.0),
    "min_latency_us": ("latency_min_ns", "ns", 1000.0),
    "max_latency_us": ("latency_max_ns", "ns", 1000.0),
    "average_throughput_mbps": ("throughput_bps", "bit/s", 1e6),
    "qpsk_mod_throughput_mbps": ("qpsk_throughput_bps", "bit/s", 1e6),
    "qam16_mod_throughput_mbps": ("qam16_throughput_bps", "bit/s", 1e6),
    "qam64_mod_throughput_mbps": ("qam64_throughput_bps", "bit/s", 1e6),
    "qam256_mod_throughput_mbps": ("qam256_throughput_bps", "bit/s", 1e6),
    "qam1024_mod_throughput_mbps": ("qam1024_throughput_bps", "bit/s", 1e6),
    "average_throughput_mreps": ("throughput_reps", "RE/s", 1e6),
    "avg_cb_size_bits": ("cb_size_avg_bits", "bit", 1.0),
    "average_cb_size_bits": ("cb_size_avg_bits", "bit", 1.0),
    "cpu_usage_percent": ("cpu_usage", "%", 1.0),
    # (CBs - CRC passes) / CBs over the report.
    "bler": ("bler", "ratio", 1.0),
    # From the last channel estimate, not an average. The EVM is the RMS error
    # against a unit-power constellation (evm_calculator_generic_impl.cpp): a
    # plain ratio, 0.1 = 10 %.
    "sinr_db": ("sinr_db", "dB", 1.0),
    "evm": ("evm", "ratio", 1.0),
}

#: Where a metric's scale is not its leaf's: metric -> scale. OCUDU computes
#: the PDSCH precoder's ``average_latency_us`` as total ns / TBs / 100, not
#: / 1000 (o_du_low.cpp), so x100 gives ns.
LEAF_SCALE: dict[str, float] = {
    "du.phy.dl.precoding_layer_mapping.latency_avg_ns": 100.0,
}

#: The PDSCH precoder's rates for 1..4 layers, MRE/s: one row per layer.
_LAYER_RATES = "throughput_per_nof_layers_mresps"

#: OCUDU executor metrics, one executor per message: field -> (suffix, unit,
#: scale). Its latencies are us; ``cpu_load`` is task time x 100 / wall time.
EXEC_FIELDS: dict[str, tuple[str, str, float]] = {
    "nof_executes": ("executes", "count", 1.0),
    "nof_defers": ("defers", "count", 1.0),
    "enqueue_avg": ("enqueue_latency_avg_ns", "ns", 1000.0),
    "enqueue_max": ("enqueue_latency_max_ns", "ns", 1000.0),
    "task_avg": ("task_duration_avg_ns", "ns", 1000.0),
    "task_max": ("task_duration_max_ns", "ns", 1000.0),
    "cpu_load": ("cpu_load", "%", 1.0),
    "nof_vol_ctxt_switch": ("vol_ctx_switches", "count", 1.0),
    "nof_invol_ctxt_switch": ("invol_ctx_switches", "count", 1.0),
}

#: OCUDU process resource usage: field -> (suffix, unit, scale). CPU is
#: (user + system time) / wall time x 100, so one busy core is 100;
#: ``mem_total_mb`` is the RSS in MiB.
APP_FIELDS: dict[str, tuple[str, str, float]] = {
    "cpu_usage_percent": ("cpu_usage", "%", 1.0),
    "mem_total_mb": ("mem_rss_bytes", "byte", 1_048_576.0),
    "mem_usage_percent": ("mem_usage", "%", 1.0),
    "power_consumption_watts": ("power_w", "W", 1.0),
}

#: OCUDU buffer pool: field -> (suffix, unit, scale).
BUFFER_POOL_FIELDS: dict[str, tuple[str, str, float]] = {
    "central_cache_size": ("central_cache_segments", "count", 1.0),
}

#: CU-CP, per AMF (``cu-cp.ngaps.ngap[]``): path below the entry -> suffix.
NGAP_FIELDS: dict[str, str] = {
    "pdu_session_management.nof_pdu_sessions_requested_to_setup": "pdu_sessions_requested",
    "pdu_session_management.nof_pdu_sessions_successfully_setup": "pdu_sessions_setup",
    "pdu_session_management.nof_pdu_sessions_failed_to_setup": "pdu_sessions_failed",
    "paging_measurement.nof_cn_initiated_paging_requests": "paging_requests",
}

#: CU-CP RRC, per DU (``cu-cp.rrcs.du[]``): path below the entry -> suffix.
RRC_FIELDS: dict[str, str] = {
    "rrc_connection_number.mean_nof_rrc_connections": "connections_mean",
    "rrc_connection_number.max_nof_rrc_connections": "connections_max",
    "rrc_connection_number.mean_nof_inactive_rrc_connections": "inactive_connections_mean",
    "rrc_connection_number.max_nof_inactive_rrc_connections": "inactive_connections_max",
    "rrc_connection_establishment.attempted_rrc_connection_establishments": (
        "establishments_attempted"
    ),
    "rrc_connection_establishment.successful_rrc_connection_establishments": (
        "establishments_successful"
    ),
    "rrc_connection_reestablishment.attempted_rrc_connection_reestablishments": (
        "reestablishments_attempted"
    ),
    "rrc_connection_reestablishment.successful_rrc_connection_reestablishments_with_ue_context": (
        "reestablishments_successful_with_ue_context"
    ),
    "rrc_connection_reestablishment"
    ".successful_rrc_connection_reestablishments_without_ue_context": (
        "reestablishments_successful_without_ue_context"
    ),
    "rrc_connection_resume.attempted_rrc_connection_resumes": "resumes_attempted",
    "rrc_connection_resume.successful_rrc_connection_resumes": "resumes_successful",
    "rrc_connection_resume.successful_rrc_connection_resumes_with_fallback": (
        "resumes_successful_with_fallback"
    ),
    "rrc_connection_resume.rrc_connection_resumes_followed_by_network_release": (
        "resumes_followed_by_network_release"
    ),
    "rrc_connection_resume.attempted_rrc_connection_resumes_followed_by_rrc_setup": (
        "resumes_followed_by_rrc_setup"
    ),
}

#: What each count of an RRC resume counter is for. OCUDU 26.10 has no JSON
#: writer for ``rrc_connection_resume_counter_with_cause``, so nlohmann writes
#: it as its bare ``std::array<unsigned, 11>``: index i is ``resume_cause_t`` i
#: (rrc_metrics.h, ran/cause/common.h).
RESUME_CAUSES: tuple[str, ...] = (
    "emergency",
    "high_prio_access",
    "mt_access",
    "mo_sig",
    "mo_data",
    "mo_voice_call",
    "mo_video_call",
    "mo_sms",
    "rna_upd",
    "mps_prio_access",
    "mcs_prio_access",
)

#: CU-CP mobility totals: (group in ``cu-cp``, field) -> metric.
CU_CP_TOTALS: dict[tuple[str, str], str] = {
    ("ngaps", "nof_handover_preparations_requested"): "cu.cp.ho_preparations_requested",
    ("ngaps", "nof_successful_handover_preparations"): "cu.cp.ho_preparations_successful",
    ("rrcs", "nof_handover_executions_requested"): "cu.cp.ho_executions_requested",
    ("rrcs", "nof_successful_handover_executions"): "cu.cp.ho_executions_successful",
}


def _tree_rows(obj: dict, path: str, out: list[tuple[str, float, str]]) -> None:
    """Rows for a nested OCUDU metrics object (``du_low``, ``cu-up.<layer>``):
    the metric is ``path`` plus the JSON path below it, dot-joined, with the
    leaf named by :data:`LEAF`; an unknown numeric leaf is ``<path>.raw.<key>``."""
    for key, raw in obj.items():
        if key in _IDENTITY:
            continue
        nums = _numbers(raw)
        n = _number(raw)
        if isinstance(raw, dict):
            _tree_rows(raw, f"{path}.{key}", out)
        elif nums is not None:
            if key == _LAYER_RATES:
                for i, x in enumerate(nums):
                    out.append((f"{path}.throughput_{i + 1}layer_reps", x * 1e6, "RE/s"))
            else:
                out.append((f"{path}.raw.{key}_mean", sum(nums) / len(nums), ""))
        elif n is not None:
            if key in LEAF:
                suffix, unit, scale = LEAF[key]
                metric = f"{path}.{suffix}"
                scale = LEAF_SCALE.get(metric, scale)
            else:
                metric, unit, scale = f"{path}.raw.{key}", "", 1.0
            out.append((metric, n * scale, unit))


def _flat_rows(
    obj: dict,
    prefix: str,
    table: dict[str, tuple[str, str, float]],
    out: list[tuple[str, float, str]],
) -> None:
    """Rows for a flat OCUDU object: a known field is ``<prefix>.<suffix>``,
    scaled; another number ``<prefix>.raw.<field>``."""
    for key, raw in obj.items():
        n = _number(raw)
        if n is None or key in _IDENTITY:
            continue
        suffix, unit, scale = table.get(key, (f"raw.{key}", "", 1.0))
        out.append((f"{prefix}.{suffix}", n * scale, unit))


def _counter_rows(
    metric: str, raw: Any, causes: tuple[str, ...], out: list[tuple[str, float, str]]
) -> None:
    """A CU-CP counter: a number, or counts by cause, which give their total
    under ``metric`` and each non-zero cause under ``<metric>.<cause>``. The
    counts come as OCUDU's ``{cause: count}`` object, or as a bare list whose
    index i is the cause ``causes[i]`` (else ``cause<i>``)."""
    if isinstance(raw, dict):
        by_cause = [(_label(str(cause)), v) for cause, v in raw.items()]
    elif isinstance(raw, list):
        by_cause = [(causes[i] if i < len(causes) else f"cause{i}", v) for i, v in enumerate(raw)]
    else:
        n = _number(raw)
        if n is not None:
            out.append((metric, n, "count"))
        return
    total = 0.0
    for cause, v in by_cause:
        n = _number(v)
        if n is None:
            continue
        total += n
        if n != 0.0:
            out.append((f"{metric}.{cause}", n, "count"))
    out.append((metric, total, "count"))


def _entry_rows(
    obj: dict,
    path: str,
    prefix: str,
    table: dict[str, str],
    causes: tuple[str, ...],
    out: list[tuple[str, float, str]],
) -> None:
    """Rows for one CU-CP list entry (an AMF or a DU). ``table`` names the
    known paths, dot-joined below the entry; another number is
    ``<prefix>.raw.<path>``. ``causes`` names the counts of a counter that
    comes as a list."""
    for key, raw in obj.items():
        here = f"{path}.{key}" if path else key
        n = _number(raw)
        if here in table:
            _counter_rows(f"{prefix}.{table[here]}", raw, causes, out)
        elif isinstance(raw, dict):
            _entry_rows(raw, here, prefix, table, causes, out)
        elif n is not None and key not in _IDENTITY:
            out.append((f"{prefix}.raw.{here}", n, ""))


def _cu_cp_rows(cucp: dict, out: list[tuple[str, float, str]]) -> None:
    """Rows for OCUDU's ``cu-cp`` message: per AMF, per DU, and the mobility
    totals."""
    for group, raw in cucp.items():
        if not isinstance(raw, dict):
            n = _number(raw)
            if n is not None:
                out.append((f"cu.cp.raw.{group}", n, ""))
            continue
        for field, v in raw.items():
            if group == "ngaps" and field == "ngap" and isinstance(v, list):
                for i, amf in enumerate(v):
                    if not isinstance(amf, dict):
                        continue
                    amf_name = amf.get("amf_name")
                    name = _label(amf_name) if isinstance(amf_name, str) and amf_name else f"amf{i}"
                    _entry_rows(amf, "", f"cu.cp.ngap.{name}", NGAP_FIELDS, (), out)
            elif group == "rrcs" and field == "du" and isinstance(v, list):
                for i, du in enumerate(v):
                    if not isinstance(du, dict):
                        continue
                    du_id = _number(du.get("gnb_du_id"))
                    prefix = f"cu.cp.rrc.du{int(du_id) if du_id is not None else i}"
                    _entry_rows(du, "", prefix, RRC_FIELDS, RESUME_CAUSES, out)
            else:
                n = _number(v)
                if n is None:
                    continue
                known = CU_CP_TOTALS.get((group, field))
                if known is not None:
                    out.append((known, n, "count"))
                else:
                    out.append((f"cu.cp.raw.{group}.{field}", n, ""))


def _objects(v: Any) -> list[dict]:
    """An object, or each object of a list."""
    if isinstance(v, dict):
        return [v]
    if isinstance(v, list):
        return [x for x in v if isinstance(x, dict)]
    return []


class UeIndex(dict):
    """DU UE index -> (cell, rnti), learnt from scheduler reports.

    Keep one per gNB report stream and pass it to every
    :func:`normalise_json` call, in arrival order.
    """


def _rlc_rows(rlc: dict, ue_index: UeIndex | None) -> Iterable[tuple[str, str, str, float, str]]:
    """(cell, ue, metric, value, unit) for one OCUDU ``rlc_metrics`` object."""
    idx = _number(rlc.get("ue_id"))
    if idx is None:
        return
    cell, ue = (ue_index or {}).get(int(idx), ("", f"du-ue:{int(idx)}"))
    drb = _number(rlc.get("drb_id"))
    prefix = f"ue.rlc.drb{int(drb) if drb is not None else 0}"
    for side, direction in (("rx", "ul"), ("tx", "dl")):
        block = rlc.get(side)
        if not isinstance(block, dict):
            continue
        for key, raw in block.items():
            n = _number(raw)
            if n is None:
                continue
            if key in ("sum_sdu_latency_us", "sum_pdu_latency_ns"):
                continue
            suffix, unit = RLC_FIELDS.get(key, (f"raw.{key}", ""))
            yield cell, ue, f"{prefix}.{direction}_{suffix}", n, unit
        # Latency sums only mean something per SDU / PDU.
        sdus, pdus = _number(block.get("num_sdus")), _number(block.get("num_pdus"))
        total_us = _number(block.get("sum_sdu_latency_us"))
        if total_us is not None and sdus:
            yield (
                cell,
                ue,
                f"{prefix}.{direction}_sdu_latency_avg_ns",
                total_us * 1000.0 / sdus,
                "ns",
            )
        total_ns = _number(block.get("sum_pdu_latency_ns"))
        if total_ns is not None and pdus:
            yield cell, ue, f"{prefix}.{direction}_pdu_latency_avg_ns", total_ns / pdus, "ns"


def _rnti(ue: dict) -> str:
    r = ue.get("rnti")
    return str(int(r)) if _number(r) is not None else ""


def _pci(obj: dict, default: str = "") -> str:
    p = obj.get("pci")
    return str(int(p)) if _number(p) is not None else default


def normalise_json(report: dict, ue_index: UeIndex | None = None) -> list[RanSample]:
    """One srsRAN / OCUDU JSON metrics report -> rows. ``recv_ns`` is left 0.

    ``ue_index`` carries the DU UE index -> RNTI mapping from one report to the
    next (OCUDU's RLC messages name only the index); it is updated in place.
    """
    if not isinstance(report, dict):
        return []
    ts = report_timestamp_ns(report) or 0
    rows: list[RanSample] = []

    def add(cell: str, ue: str, metric: str, value: float, unit: str, t: int) -> None:
        rows.append(RanSample("json", t, cell, ue, metric, value, unit))

    def ue_rows(entries: Any, cell_default: str, t: int) -> None:
        for entry in entries if isinstance(entries, list) else []:
            if not isinstance(entry, dict):
                continue
            ue = entry.get("ue_container", entry)
            if not isinstance(ue, dict):
                continue
            cell, rnti = _pci(ue, cell_default), _rnti(ue)
            idx = _number(ue.get("ue"))
            if ue_index is not None and idx is not None and rnti:
                ue_index[int(idx)] = (cell, rnti)
            for metric, value, unit in _fields(ue, JSON_UE, "ue"):
                add(cell, rnti, metric, value, unit, t)

    # 25.x layout
    for c in report.get("cells") or []:
        if not isinstance(c, dict):
            continue
        t = _ts_ns(c.get("timestamp")) or ts
        cm = c.get("cell_metrics") if isinstance(c.get("cell_metrics"), dict) else {}
        cell = _pci(cm)
        for metric, value, unit in _fields(cm, JSON_CELL, "cell"):
            add(cell, "", metric, value, unit, t)
        for ev in c.get("event_list") or []:
            if isinstance(ev, dict) and isinstance(ev.get("event_type"), str):
                add(cell, _rnti(ev), f"event.{ev['event_type']}", 1.0, "count", t)
        ue_rows(c.get("ue_list"), cell, t)

    # <= 24.x layout
    if isinstance(report.get("cell_metrics"), dict):
        cm = report["cell_metrics"]
        cell = _pci(cm)
        for metric, value, unit in _fields(cm, JSON_CELL, "cell"):
            add(cell, "", metric, value, unit, ts)
    if "ue_list" in report:
        default = (
            _pci(report["cell_metrics"]) if isinstance(report.get("cell_metrics"), dict) else ""
        )
        ue_rows(report["ue_list"], default, ts)

    # OCUDU: RLC, one message per UE and DRB (an object; a list is accepted).
    rlc = report.get("rlc_metrics")
    for entry in rlc if isinstance(rlc, list) else [rlc]:
        if isinstance(entry, dict):
            for cell, ue, metric, value, unit in _rlc_rows(entry, ue_index):
                add(cell, ue, metric, value, unit, ts)

    # OCUDU: DU-high MAC processing, per cell and direction.
    du = report.get("du")
    mac = (((du or {}).get("du_high") or {}).get("mac") or {}) if isinstance(du, dict) else {}
    for direction in ("dl", "ul"):
        for entry in mac.get(direction) or [] if isinstance(mac, dict) else []:
            if not isinstance(entry, dict):
                continue
            cell = _pci(entry)
            for key, raw in entry.items():
                n = _number(raw)
                if key in _IDENTITY or n is None:
                    continue
                suffix, unit, scale = MAC_FIELDS.get(key, (f"raw.{key}", "", 1.0))
                add(cell, "", f"cell.mac.{direction}_{suffix}", n * scale, unit, ts)

    # OCUDU: one DU, CU or process per message, so no cell and no UE.
    other: list[tuple[str, float, str]] = []
    if isinstance(report.get("du_low"), dict):
        _tree_rows(report["du_low"], "du.phy", other)
    if isinstance(report.get("cu-up"), dict):
        for layer, raw in report["cu-up"].items():
            n = _number(raw)
            if isinstance(raw, dict):
                _tree_rows(raw, f"cu.up.{layer}", other)
            elif n is not None:
                other.append((f"cu.up.raw.{layer}", n, ""))
    if isinstance(report.get("cu-cp"), dict):
        _cu_cp_rows(report["cu-cp"], other)
    for e in _objects(report.get("executor_metrics")):
        exec_name = e.get("name")
        name = _label(exec_name) if isinstance(exec_name, str) and exec_name else "unnamed"
        _flat_rows(e, f"app.exec.{name}", EXEC_FIELDS, other)
    for e in _objects(report.get("app_resource_usage")):
        _flat_rows(e, "app", APP_FIELDS, other)
    for e in _objects(report.get("buffer_pool")):
        _flat_rows(e, "app.buffer_pool", BUFFER_POOL_FIELDS, other)
    for metric, value, unit in other:
        add("", "", metric, value, unit, ts)

    rows.sort(key=lambda r: (r.cell, r.ue, r.metric))
    return rows


# --- E2SM-KPM -------------------------------------------------------------

#: O-RAN KPM measurement -> (canonical metric, unit, scale). TS 28.552 units:
#: throughput in kbit/s, volumes in kbit. srsRAN's agent is to be verified
#: against those in the lab (WF_RAN_SOURCES_DISAGREE exists to catch it).
KPM: dict[str, tuple[str, str, float]] = {
    "DRB.UEThpDl": ("dl_throughput_bps", "bit/s", 1000.0),
    "DRB.UEThpUl": ("ul_throughput_bps", "bit/s", 1000.0),
    "DRB.RlcSduTransmittedVolumeDL": ("dl_rlc_sdu_volume_bits", "bit", 1000.0),
    "DRB.RlcSduTransmittedVolumeUL": ("ul_rlc_sdu_volume_bits", "bit", 1000.0),
    "DRB.RlcPacketDropRateDl": ("dl_rlc_drop_rate", "", 1.0),
    "DRB.PacketSuccessRateUlgNBUu": ("ul_packet_success_rate", "", 1.0),
    # srsRAN documents these three as dummy values to be removed. Kept, under
    # a name nobody will mistake for a measurement.
    "CQI": ("kpm_dummy.cqi", "", 1.0),
    "RSRP": ("kpm_dummy.rsrp", "", 1.0),
    "RSRQ": ("kpm_dummy.rsrq", "", 1.0),
}


def _kpm_rows(
    out: list[RanSample], cell: str, ue: str, scope: str, meas: dict, t0: int, granul_ms: int
) -> None:
    for name, values in (meas or {}).items():
        canon, unit, scale = KPM.get(name, (f"raw.{name}", "", 1.0))
        metric = f"{scope}.{canon}"
        seq = values if isinstance(values, list) else [values]
        for i, v in enumerate(seq):
            n = _number(v)
            if n is None:
                continue
            # One value per granularity period, oldest first.
            t = t0 + i * granul_ms * 1_000_000 if t0 else 0
            out.append(RanSample("kpm", t, cell, ue, metric, n * scale, unit))


def normalise_kpm(indication: dict) -> list[RanSample]:
    """One decoded E2SM-KPM indication -> rows.

    ``indication`` is what ``mec_cast_xapp`` builds from a RIC indication::

        {"e2_node_id": "gnbd_001_001_00019b_0",
         "collect_start_ns": 1762271486000000000,   # header colletStartTime
         "meas": <extract_meas_data() result>}

    where ``meas`` is ``{"measData": {name: [v, ...]}, "granulPeriod": ms}``
    (report styles 1 and 2: node level) or
    ``{"ueMeasData": {ue_id: {"measData": {...}, "granulPeriod": ms}}}``
    (styles 3-5: per UE). Node-level rows are ``cell.*``, per-UE rows ``ue.*``
    with ``ue = "e2:<id>"`` — an E2 UE id, not an RNTI; mapping the two is the
    identity step of ran/schema/metrics.md.
    """
    cell = str(indication.get("e2_node_id") or "")
    t0 = int(indication.get("collect_start_ns") or 0)
    meas = indication.get("meas") or {}
    out: list[RanSample] = []
    granul = int(meas.get("granulPeriod") or 0)
    if isinstance(meas.get("measData"), dict):
        ue = indication.get("ue_id")
        if ue is not None:  # style 2: one UE, named by the subscription
            _kpm_rows(out, cell, f"e2:{ue}", "ue", meas["measData"], t0, granul)
        else:
            _kpm_rows(out, cell, "", "cell", meas["measData"], t0, granul)
    for ue_id, ue_meas in (meas.get("ueMeasData") or {}).items():
        if isinstance(ue_meas, dict):
            g = int(ue_meas.get("granulPeriod") or granul)
            _kpm_rows(out, cell, f"e2:{ue_id}", "ue", ue_meas.get("measData") or {}, t0, g)
    out.sort(key=lambda r: (r.cell, r.ue, r.metric, r.gnb_ts_ns))
    return out
