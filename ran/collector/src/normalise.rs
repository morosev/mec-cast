//! srsRAN / OCUDU JSON report -> `RanSample` rows: the collector's half of the
//! RAN data model (ADR-0010).
//!
//! The Python package `ran/py` (`mec_cast_ran`) implements the same rules for
//! analysis and for the E2 xApp. `ran/schema/vectors.json` is the contract
//! between them, and both are tested against it; the catalogue of canonical
//! names and units is `ran/schema/metrics.md`. Change all three together.
//!
//! Rules, in short: every numeric UE field becomes `ue.<canonical>` (or
//! `ue.raw.<field>` when the field is unknown), an `{avg, max}` object one row
//! per key, a numeric array its `_mean`; cells likewise under `cell.`, except
//! the scheduler's `latency_histogram`, which gives one row per bin; each
//! `event_list` entry `event.<type>` = 1. Identity fields, booleans, strings
//! and nulls are not measurements. A unit the source does not settle is "".
//!
//! OCUDU (26.10) sends its other layers as messages of their own:
//! - `rlc_metrics` becomes `ue.rlc.drb<id>.<ul|dl>_<field>` (rx is the uplink,
//!   tx the downlink; latency sums become averages in ns). An RLC message names
//!   its UE by the DU's UE index; a [`UeIndex`] carried across one gNB's
//!   reports maps it to the RNTI and cell the scheduler message gave, else the
//!   UE is `du-ue:<index>`.
//! - `du.du_high.mac.<dl|ul>` becomes `cell.mac.<dl|ul>_<field>`.
//! - `du_low` (the DU's upper PHY) becomes `du.phy.<path>`, and each
//!   `cu-up.<layer>` (PDCP, NR-U) `cu.up.<layer>.<path>`: the JSON path, with
//!   OCUDU's shared leaf names made canonical by [`LEAF`].
//! - `cu-cp` becomes `cu.cp.ngap.<amf>.*`, `cu.cp.rrc.du<id>.*` and the
//!   `cu.cp.ho_*` totals. A counter by cause (a `{cause: count}` object, or
//!   for RRC resumes a bare array) gives its total and one row per non-zero
//!   cause.
//! - `executor_metrics`, `app_resource_usage` and `buffer_pool`, which the DU
//!   and the CU both send, become `app.exec.<name>.*`, `app.*` and
//!   `app.buffer_pool.*`. Nothing in them says which process sent them: the
//!   stream they arrived on does.
//!
//! The rows of these last three kinds name no cell and no UE.

use std::collections::HashMap;

use serde_json::{json, Map, Value};

use crate::report_timestamp_ns;

/// One metric for one UE, cell, DU, CU or process at one RAN timestamp.
#[derive(Clone, Debug, PartialEq)]
pub struct RanSample {
    pub gnb_ts_ns: i64,
    pub cell: String,
    pub ue: String,
    pub metric: String,
    pub value: f64,
    pub unit: &'static str,
}

/// Column order of `kpi.csv`, shared with `mec_cast_ran.KPI_CSV_HEADER`.
pub const KPI_CSV_HEADER: &str = "source,gnb_ts_ns,recv_ns,cell,ue,metric,value,unit";

impl RanSample {
    /// One `kpi.csv` line (no newline). Cells and UEs are numeric strings and
    /// metric names are dotted identifiers (names taken from data go through
    /// `label`), so nothing needs quoting.
    pub fn csv_line(&self, recv_ns: i64) -> String {
        let value = if self.value.fract() == 0.0 && self.value.abs() < 1e15 {
            format!("{}", self.value as i64)
        } else {
            format!("{}", self.value)
        };
        format!(
            "json,{},{},{},{},{},{},{}",
            self.gnb_ts_ns, recv_ns, self.cell, self.ue, self.metric, value, self.unit
        )
    }

    /// The compact form logged as `context.norm`.
    pub fn to_json(&self) -> Value {
        json!({
            "cell": self.cell, "ue": self.ue, "metric": self.metric,
            "value": self.value, "unit": self.unit, "gnb_ts_ns": self.gnb_ts_ns,
        })
    }
}

/// srsRAN / OCUDU per-UE field -> (canonical metric, unit).
const JSON_UE: &[(&str, &str, &str)] = &[
    ("dl_brate", "ue.dl_throughput_bps", "bit/s"),
    ("ul_brate", "ue.ul_throughput_bps", "bit/s"),
    ("dl_mcs", "ue.dl_mcs", "index"),
    ("ul_mcs", "ue.ul_mcs", "index"),
    ("cqi", "ue.cqi", "index"),
    ("ri", "ue.dl_ri", "layers"),
    ("dl_ri", "ue.dl_ri", "layers"),
    ("ul_ri", "ue.ul_ri", "layers"),
    ("dl_nof_ok", "ue.dl_harq_ok", "count"),
    ("dl_nof_nok", "ue.dl_harq_nok", "count"),
    ("ul_nof_ok", "ue.ul_harq_ok", "count"),
    ("ul_nof_nok", "ue.ul_harq_nok", "count"),
    ("dl_bs", "ue.dl_buffer_bytes", "byte"),
    ("bsr", "ue.ul_bsr_bytes", "byte"),
    ("last_phr", "ue.phr_db", "dB"),
    ("pusch_snr_db", "ue.pusch_snr_db", "dB"),
    ("pucch_snr_db", "ue.pucch_snr_db", "dB"),
    ("pusch_rsrp_db", "ue.pusch_rsrp_db", "dB"),
    ("ta_ns", "ue.ta_ns", "ns"),
    ("pusch_ta_ns", "ue.pusch_ta_ns", "ns"),
    ("pucch_ta_ns", "ue.pucch_ta_ns", "ns"),
    ("srs_ta_ns", "ue.srs_ta_ns", "ns"),
    // The scheduling delays are ms: OCUDU 26.10 fills them from the `*_ms`
    // fields of scheduler_ue_metrics, and srsRAN 25.04 declares them "ms".
    // Both send them flat, avg_<x> / max_<x> (testdata/srsran_26.10.0.lab.jsonl);
    // an {avg, max} object is read under the same canonical names.
    ("sr_to_pusch_delay", "ue.sr_to_pusch_delay", "ms"),
    ("pusch_harq_delay", "ue.pusch_harq_delay", "ms"),
    ("pucch_harq_delay", "ue.pucch_harq_delay", "ms"),
    ("crc_delay", "ue.crc_delay", "ms"),
    ("ce_delay", "ue.ce_delay", "ms"),
    ("avg_sr_to_pusch_delay", "ue.sr_to_pusch_delay_avg", "ms"),
    ("max_sr_to_pusch_delay", "ue.sr_to_pusch_delay_max", "ms"),
    ("avg_pusch_harq_delay", "ue.pusch_harq_delay_avg", "ms"),
    ("max_pusch_harq_delay", "ue.pusch_harq_delay_max", "ms"),
    ("avg_pucch_harq_delay", "ue.pucch_harq_delay_avg", "ms"),
    ("max_pucch_harq_delay", "ue.pucch_harq_delay_max", "ms"),
    ("avg_crc_delay", "ue.crc_delay_avg", "ms"),
    ("max_crc_delay", "ue.crc_delay_max", "ms"),
    ("avg_ce_delay", "ue.ce_delay_avg", "ms"),
    ("max_ce_delay", "ue.ce_delay_max", "ms"),
    (
        "max_dl_lcid0_flush_delay",
        "ue.dl_lcid0_flush_delay_max",
        "ms",
    ),
    (
        "max_dl_lcid1_flush_delay",
        "ue.dl_lcid1_flush_delay_max",
        "ms",
    ),
    ("max_pusch_distance", "ue.max_pusch_distance", "ms"),
    ("max_pdsch_distance", "ue.max_pdsch_distance", "ms"),
    // Invalid UCI receptions (OCUDU 26.10).
    (
        "nof_pucch_f0f1_invalid_harqs",
        "ue.pucch_f0f1_invalid_harqs",
        "count",
    ),
    (
        "nof_pucch_f2f3f4_invalid_harqs",
        "ue.pucch_f2f3f4_invalid_harqs",
        "count",
    ),
    (
        "nof_pucch_f2f3f4_invalid_csis",
        "ue.pucch_f2f3f4_invalid_csis",
        "count",
    ),
    ("nof_pusch_invalid_harqs", "ue.pusch_invalid_harqs", "count"),
    ("nof_pusch_invalid_csis", "ue.pusch_invalid_csis", "count"),
];

/// srsRAN / OCUDU per-cell field -> (canonical metric, unit).
const JSON_CELL: &[(&str, &str, &str)] = &[
    ("dl_brate", "cell.dl_throughput_bps", "bit/s"),
    ("ul_brate", "cell.ul_throughput_bps", "bit/s"),
    ("error_indication_count", "cell.error_indications", "count"),
    (
        "nof_failed_pdcch_allocs",
        "cell.failed_pdcch_allocs",
        "count",
    ),
    ("nof_failed_uci_allocs", "cell.failed_uci_allocs", "count"),
    // OCUDU 26.10 splits nof_failed_pdcch_allocs by direction and search space.
    ("failed_dl_pdcch", "cell.failed_dl_pdcch_allocs", "count"),
    ("failed_ul_pdcch", "cell.failed_ul_pdcch_allocs", "count"),
    (
        "failed_common_dl_pdcch",
        "cell.failed_common_dl_pdcch_allocs",
        "count",
    ),
    (
        "failed_common_ul_pdcch",
        "cell.failed_common_ul_pdcch_allocs",
        "count",
    ),
    (
        "failed_fallback_uci_allocs",
        "cell.failed_fallback_uci_allocs",
        "count",
    ),
    ("msg3_nof_dtx", "cell.msg3_dtx", "count"),
    ("late_dl_harqs", "cell.late_dl_harqs", "count"),
    ("late_ul_harqs", "cell.late_ul_harqs", "count"),
    ("msg3_nof_ok", "cell.msg3_ok", "count"),
    ("msg3_nof_nok", "cell.msg3_nok", "count"),
    (
        "nof_conres_timer_expired",
        "cell.conres_timer_expired",
        "count",
    ),
    (
        "nof_conres_ce_never_acked",
        "cell.conres_ce_never_acked",
        "count",
    ),
    ("total_prach_preambles", "cell.prach_preambles", "count"),
    ("two_step_prachs_detected", "cell.two_step_prachs", "count"),
    (
        "pusch_prbs_used_per_tdd_slot_idx",
        "cell.pusch_prbs_used",
        "prb",
    ),
    (
        "pdsch_prbs_used_per_tdd_slot_idx",
        "cell.pdsch_prbs_used",
        "prb",
    ),
    // The scheduler's slot decision latency: std::chrono::microseconds.
    ("average_latency", "cell.avg_latency", "us"),
    ("max_latency", "cell.max_latency", "us"),
    // OCUDU 26.10 fills it from avg_prach_delay_slots (srsRAN 25.04 said "ms").
    ("avg_prach_delay", "cell.avg_prach_delay", "slot"),
    // PUCCH RBs used per UL slot, averaged over the report.
    ("pucch_tot_rb_usage_avg", "cell.pucch_rb_usage_avg", "prb"),
];

/// Arrays that give one row per bin: (scope, field, metric prefix, bin width
/// in us). The scheduler's decision-latency histogram counts slots in bins of
/// 50 us (`scheduler_cell_metrics::nof_usec_per_bin`); the last bin is
/// open-ended.
const HISTOGRAMS: &[(&str, &str, &str, i64)] =
    &[("cell", "latency_histogram", "cell.latency_hist", 50)];

/// Identity, not measurement.
const IDENTITY: &[&str] = &["rnti", "pci", "ue", "timestamp", "gnb_du_id"];

/// OCUDU RLC counters, per direction: field -> (suffix, unit).
const RLC_FIELDS: &[(&str, &str, &str)] = &[
    ("num_sdus", "sdus", "count"),
    ("num_sdu_bytes", "sdu_bytes", "byte"),
    ("num_pdus", "pdus", "count"),
    ("num_pdu_bytes", "pdu_bytes", "byte"),
    ("num_lost_pdus", "lost_pdus", "count"),
    ("num_malformed_pdus", "malformed_pdus", "count"),
    ("num_dropped_sdus", "dropped_sdus", "count"),
    ("num_discarded_sdus", "discarded_sdus", "count"),
    ("num_discard_failures", "discard_failures", "count"),
    ("max_pdu_latency_ns", "pdu_latency_max_ns", "ns"),
];

/// OCUDU DU-high MAC processing, per direction: field -> (suffix, unit, scale).
const MAC_FIELDS: &[(&str, &str, &str, f64)] = &[
    ("average_latency_us", "latency_avg_ns", "ns", 1000.0),
    ("max_latency_us", "latency_max_ns", "ns", 1000.0),
    ("min_latency_us", "latency_min_ns", "ns", 1000.0),
    // 100 x the average slot's latency / the report period (mac.cpp): a
    // percent, but of the whole period, so 1/nof_slots of the MAC's load.
    ("cpu_usage_percent", "cpu_usage", "%", 1.0),
];

/// OCUDU's leaf names, shared by its PHY and CU-UP generators:
/// field -> (suffix, unit, scale).
const LEAF: &[(&str, &str, &str, f64)] = &[
    ("average_latency_us", "latency_avg_ns", "ns", 1000.0),
    ("min_latency_us", "latency_min_ns", "ns", 1000.0),
    ("max_latency_us", "latency_max_ns", "ns", 1000.0),
    ("average_throughput_mbps", "throughput_bps", "bit/s", 1e6),
    (
        "qpsk_mod_throughput_mbps",
        "qpsk_throughput_bps",
        "bit/s",
        1e6,
    ),
    (
        "qam16_mod_throughput_mbps",
        "qam16_throughput_bps",
        "bit/s",
        1e6,
    ),
    (
        "qam64_mod_throughput_mbps",
        "qam64_throughput_bps",
        "bit/s",
        1e6,
    ),
    (
        "qam256_mod_throughput_mbps",
        "qam256_throughput_bps",
        "bit/s",
        1e6,
    ),
    (
        "qam1024_mod_throughput_mbps",
        "qam1024_throughput_bps",
        "bit/s",
        1e6,
    ),
    ("average_throughput_mreps", "throughput_reps", "RE/s", 1e6),
    ("avg_cb_size_bits", "cb_size_avg_bits", "bit", 1.0),
    ("average_cb_size_bits", "cb_size_avg_bits", "bit", 1.0),
    ("cpu_usage_percent", "cpu_usage", "%", 1.0),
    // (CBs - CRC passes) / CBs over the report.
    ("bler", "bler", "ratio", 1.0),
    // From the last channel estimate, not an average. The EVM is the RMS
    // error against a unit-power constellation (evm_calculator_generic_impl.cpp):
    // a plain ratio, 0.1 = 10 %.
    ("sinr_db", "sinr_db", "dB", 1.0),
    ("evm", "evm", "ratio", 1.0),
];

/// Where a metric's scale is not its leaf's: (metric, scale). OCUDU computes
/// the PDSCH precoder's `average_latency_us` as total ns / TBs / 100, not
/// / 1000 (o_du_low.cpp), so x100 gives ns.
const LEAF_SCALE: &[(&str, f64)] = &[("du.phy.dl.precoding_layer_mapping.latency_avg_ns", 100.0)];

/// The PDSCH precoder's rates for 1..4 layers, MRE/s: one row per layer.
const LAYER_RATES: &str = "throughput_per_nof_layers_mresps";

/// OCUDU executor metrics, one executor per message: field -> (suffix, unit,
/// scale). Its latencies are us; `cpu_load` is task time x 100 / wall time.
const EXEC_FIELDS: &[(&str, &str, &str, f64)] = &[
    ("nof_executes", "executes", "count", 1.0),
    ("nof_defers", "defers", "count", 1.0),
    ("enqueue_avg", "enqueue_latency_avg_ns", "ns", 1000.0),
    ("enqueue_max", "enqueue_latency_max_ns", "ns", 1000.0),
    ("task_avg", "task_duration_avg_ns", "ns", 1000.0),
    ("task_max", "task_duration_max_ns", "ns", 1000.0),
    ("cpu_load", "cpu_load", "%", 1.0),
    ("nof_vol_ctxt_switch", "vol_ctx_switches", "count", 1.0),
    ("nof_invol_ctxt_switch", "invol_ctx_switches", "count", 1.0),
];

/// OCUDU process resource usage: field -> (suffix, unit, scale). CPU is
/// (user + system time) / wall time x 100, so one busy core is 100;
/// `mem_total_mb` is the RSS in MiB.
const APP_FIELDS: &[(&str, &str, &str, f64)] = &[
    ("cpu_usage_percent", "cpu_usage", "%", 1.0),
    ("mem_total_mb", "mem_rss_bytes", "byte", 1_048_576.0),
    ("mem_usage_percent", "mem_usage", "%", 1.0),
    ("power_consumption_watts", "power_w", "W", 1.0),
];

/// OCUDU buffer pool: field -> (suffix, unit, scale).
const BUFFER_POOL_FIELDS: &[(&str, &str, &str, f64)] =
    &[("central_cache_size", "central_cache_segments", "count", 1.0)];

/// CU-CP, per AMF (`cu-cp.ngaps.ngap[]`): path below the entry -> suffix.
const NGAP_FIELDS: &[(&str, &str)] = &[
    (
        "pdu_session_management.nof_pdu_sessions_requested_to_setup",
        "pdu_sessions_requested",
    ),
    (
        "pdu_session_management.nof_pdu_sessions_successfully_setup",
        "pdu_sessions_setup",
    ),
    (
        "pdu_session_management.nof_pdu_sessions_failed_to_setup",
        "pdu_sessions_failed",
    ),
    (
        "paging_measurement.nof_cn_initiated_paging_requests",
        "paging_requests",
    ),
];

/// CU-CP RRC, per DU (`cu-cp.rrcs.du[]`): path below the entry -> suffix.
const RRC_FIELDS: &[(&str, &str)] = &[
    (
        "rrc_connection_number.mean_nof_rrc_connections",
        "connections_mean",
    ),
    (
        "rrc_connection_number.max_nof_rrc_connections",
        "connections_max",
    ),
    (
        "rrc_connection_number.mean_nof_inactive_rrc_connections",
        "inactive_connections_mean",
    ),
    (
        "rrc_connection_number.max_nof_inactive_rrc_connections",
        "inactive_connections_max",
    ),
    (
        "rrc_connection_establishment.attempted_rrc_connection_establishments",
        "establishments_attempted",
    ),
    (
        "rrc_connection_establishment.successful_rrc_connection_establishments",
        "establishments_successful",
    ),
    (
        "rrc_connection_reestablishment.attempted_rrc_connection_reestablishments",
        "reestablishments_attempted",
    ),
    (
        "rrc_connection_reestablishment.successful_rrc_connection_reestablishments_with_ue_context",
        "reestablishments_successful_with_ue_context",
    ),
    (
        "rrc_connection_reestablishment.successful_rrc_connection_reestablishments_without_ue_context",
        "reestablishments_successful_without_ue_context",
    ),
    (
        "rrc_connection_resume.attempted_rrc_connection_resumes",
        "resumes_attempted",
    ),
    (
        "rrc_connection_resume.successful_rrc_connection_resumes",
        "resumes_successful",
    ),
    (
        "rrc_connection_resume.successful_rrc_connection_resumes_with_fallback",
        "resumes_successful_with_fallback",
    ),
    (
        "rrc_connection_resume.rrc_connection_resumes_followed_by_network_release",
        "resumes_followed_by_network_release",
    ),
    (
        "rrc_connection_resume.attempted_rrc_connection_resumes_followed_by_rrc_setup",
        "resumes_followed_by_rrc_setup",
    ),
];

/// What each count of an RRC resume counter is for. OCUDU 26.10 has no JSON
/// writer for `rrc_connection_resume_counter_with_cause`, so nlohmann writes
/// it as its bare `std::array<unsigned, 11>`: index i is `resume_cause_t` i
/// (rrc_metrics.h, ran/cause/common.h).
const RESUME_CAUSES: &[&str] = &[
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
];

/// CU-CP mobility totals: (group in `cu-cp`, field) -> metric.
const CU_CP_TOTALS: &[(&str, &str, &str)] = &[
    (
        "ngaps",
        "nof_handover_preparations_requested",
        "cu.cp.ho_preparations_requested",
    ),
    (
        "ngaps",
        "nof_successful_handover_preparations",
        "cu.cp.ho_preparations_successful",
    ),
    (
        "rrcs",
        "nof_handover_executions_requested",
        "cu.cp.ho_executions_requested",
    ),
    (
        "rrcs",
        "nof_successful_handover_executions",
        "cu.cp.ho_executions_successful",
    ),
];

/// DU UE index -> (cell, rnti), learnt from scheduler reports. Keep one per
/// gNB report stream and pass it to every [`normalise_json_with`] call.
pub type UeIndex = HashMap<i64, (String, String)>;

/// Row sink: (cell, ue, metric, value, unit, gnb_ts_ns).
type Push<'a> = dyn FnMut(&str, &str, String, f64, &'static str, i64) + 'a;

/// (metric, value, unit) of a row that names no cell and no UE.
type Row = (String, f64, &'static str);

fn number(v: &Value) -> Option<f64> {
    match v {
        Value::Number(n) => n.as_f64().filter(|f| f.is_finite()),
        _ => None,
    }
}

fn int_string(v: Option<&Value>) -> String {
    v.and_then(number)
        .map(|f| format!("{}", f as i64))
        .unwrap_or_default()
}

/// A name segment taken from data (an executor, AMF or cause name), made safe
/// for a dotted metric name and an unquoted CSV field: anything outside
/// `[A-Za-z0-9_-]` becomes `_`.
fn label(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// The numbers of an all-numeric, non-empty array.
fn numbers(items: &[Value]) -> Option<Vec<f64>> {
    let nums: Vec<f64> = items.iter().filter_map(number).collect();
    (!items.is_empty() && nums.len() == items.len()).then_some(nums)
}

fn mean(nums: &[f64]) -> f64 {
    nums.iter().sum::<f64>() / nums.len() as f64
}

/// (metric, value, unit) for every measurement in one UE or cell object.
fn fields(
    obj: &Map<String, Value>,
    table: &[(&str, &str, &'static str)],
    scope: &str,
) -> Vec<(String, f64, &'static str)> {
    let mut out = Vec::new();
    for (key, raw) in obj {
        if IDENTITY.contains(&key.as_str()) {
            continue;
        }
        let (name, unit) = table
            .iter()
            .find(|(field, _, _)| field == key)
            .map(|(_, name, unit)| (name.to_string(), *unit))
            .unwrap_or_else(|| (format!("{scope}.raw.{key}"), ""));
        if let Some(n) = number(raw) {
            out.push((name, n, unit));
        } else if let Value::Object(sub) = raw {
            for (k, v) in sub {
                if let Some(n) = number(v) {
                    out.push((format!("{name}_{k}"), n, unit));
                }
            }
        } else if let Some(nums) = raw.as_array().and_then(|a| numbers(a)) {
            let histogram = HISTOGRAMS
                .iter()
                .find(|(s, field, ..)| *s == scope && field == key);
            if let Some((.., prefix, width)) = histogram {
                for (k, n) in nums.iter().enumerate() {
                    out.push((format!("{prefix}_{}us", k as i64 * width), *n, "count"));
                }
            } else {
                out.push((format!("{name}_mean"), mean(&nums), unit));
            }
        }
    }
    out
}

/// Rows for a nested OCUDU metrics object (`du_low`, `cu-up.<layer>`): the
/// metric is `path` plus the JSON path below it, dot-joined, with the leaf
/// named by [`LEAF`]; an unknown numeric leaf is `<path>.raw.<key>`.
fn tree_rows(obj: &Map<String, Value>, path: &str, out: &mut Vec<Row>) {
    for (key, raw) in obj {
        if IDENTITY.contains(&key.as_str()) {
            continue;
        }
        if let Value::Object(sub) = raw {
            tree_rows(sub, &format!("{path}.{key}"), out);
        } else if let Some(nums) = raw.as_array().and_then(|a| numbers(a)) {
            if key == LAYER_RATES {
                for (i, n) in nums.iter().enumerate() {
                    let metric = format!("{path}.throughput_{}layer_reps", i + 1);
                    out.push((metric, n * 1e6, "RE/s"));
                }
            } else {
                out.push((format!("{path}.raw.{key}_mean"), mean(&nums), ""));
            }
        } else if let Some(n) = number(raw) {
            let (metric, unit, scale) = match LEAF.iter().find(|(f, ..)| f == key) {
                Some((_, suffix, unit, scale)) => {
                    let metric = format!("{path}.{suffix}");
                    let scale = LEAF_SCALE
                        .iter()
                        .find(|(m, _)| *m == metric)
                        .map_or(*scale, |(_, s)| *s);
                    (metric, *unit, scale)
                }
                None => (format!("{path}.raw.{key}"), "", 1.0),
            };
            out.push((metric, n * scale, unit));
        }
    }
}

/// Rows for a flat OCUDU object: a known field is `<prefix>.<suffix>`, scaled;
/// another number `<prefix>.raw.<field>`.
fn flat_rows(
    obj: &Map<String, Value>,
    prefix: &str,
    table: &[(&str, &str, &'static str, f64)],
    out: &mut Vec<Row>,
) {
    for (key, raw) in obj {
        let Some(n) = number(raw) else { continue };
        if IDENTITY.contains(&key.as_str()) {
            continue;
        }
        let (metric, unit, scale) = table
            .iter()
            .find(|(f, ..)| f == key)
            .map(|(_, suffix, unit, scale)| (format!("{prefix}.{suffix}"), *unit, *scale))
            .unwrap_or_else(|| (format!("{prefix}.raw.{key}"), "", 1.0));
        out.push((metric, n * scale, unit));
    }
}

/// A CU-CP counter: a number, or counts by cause, which give their total
/// under `metric` and each non-zero cause under `<metric>.<cause>`. The
/// counts come as OCUDU's `{cause: count}` object, or as a bare array whose
/// index i is the cause `causes[i]` (else `cause<i>`).
fn counter_rows(metric: &str, raw: &Value, causes: &[&str], out: &mut Vec<Row>) {
    let by_cause: Vec<(String, &Value)> = match raw {
        Value::Object(m) => m.iter().map(|(cause, v)| (label(cause), v)).collect(),
        Value::Array(items) => items
            .iter()
            .enumerate()
            .map(|(i, v)| {
                let cause = causes
                    .get(i)
                    .map_or_else(|| format!("cause{i}"), |c| c.to_string());
                (cause, v)
            })
            .collect(),
        _ => {
            if let Some(n) = number(raw) {
                out.push((metric.to_string(), n, "count"));
            }
            return;
        }
    };
    let mut total = 0.0;
    for (cause, v) in by_cause {
        let Some(n) = number(v) else { continue };
        total += n;
        if n != 0.0 {
            out.push((format!("{metric}.{cause}"), n, "count"));
        }
    }
    out.push((metric.to_string(), total, "count"));
}

/// Rows for one CU-CP list entry (an AMF or a DU). `table` names the known
/// paths, dot-joined below the entry; another number is `<prefix>.raw.<path>`.
/// `causes` names the counts of a counter that comes as an array.
fn entry_rows(
    obj: &Map<String, Value>,
    path: &str,
    prefix: &str,
    table: &[(&str, &str)],
    causes: &[&str],
    out: &mut Vec<Row>,
) {
    for (key, raw) in obj {
        let here = if path.is_empty() {
            key.clone()
        } else {
            format!("{path}.{key}")
        };
        if let Some((_, suffix)) = table.iter().find(|(p, _)| *p == here) {
            counter_rows(&format!("{prefix}.{suffix}"), raw, causes, out);
        } else if let Value::Object(sub) = raw {
            entry_rows(sub, &here, prefix, table, causes, out);
        } else if let Some(n) = number(raw) {
            if !IDENTITY.contains(&key.as_str()) {
                out.push((format!("{prefix}.raw.{here}"), n, ""));
            }
        }
    }
}

/// Rows for OCUDU's `cu-cp` message: per AMF, per DU, and the mobility totals.
fn cu_cp_rows(cucp: &Map<String, Value>, out: &mut Vec<Row>) {
    for (group, raw) in cucp {
        let Value::Object(members) = raw else {
            if let Some(n) = number(raw) {
                out.push((format!("cu.cp.raw.{group}"), n, ""));
            }
            continue;
        };
        for (field, v) in members {
            match (group.as_str(), field.as_str(), v) {
                ("ngaps", "ngap", Value::Array(amfs)) => {
                    for (i, amf) in amfs.iter().enumerate() {
                        let Some(e) = amf.as_object() else { continue };
                        let name = match e.get("amf_name").and_then(Value::as_str) {
                            Some(s) if !s.is_empty() => label(s),
                            _ => format!("amf{i}"),
                        };
                        let prefix = format!("cu.cp.ngap.{name}");
                        entry_rows(e, "", &prefix, NGAP_FIELDS, &[], out);
                    }
                }
                ("rrcs", "du", Value::Array(dus)) => {
                    for (i, du) in dus.iter().enumerate() {
                        let Some(e) = du.as_object() else { continue };
                        let id = e
                            .get("gnb_du_id")
                            .and_then(number)
                            .map_or(i as i64, |f| f as i64);
                        let prefix = format!("cu.cp.rrc.du{id}");
                        entry_rows(e, "", &prefix, RRC_FIELDS, RESUME_CAUSES, out);
                    }
                }
                _ => {
                    let Some(n) = number(v) else { continue };
                    let known = CU_CP_TOTALS
                        .iter()
                        .find(|(g, f, _)| g == group && f == field);
                    out.push(match known {
                        Some((.., metric)) => (metric.to_string(), n, "count"),
                        None => (format!("cu.cp.raw.{group}.{field}"), n, ""),
                    });
                }
            }
        }
    }
}

/// An object, or each object of a list.
fn objects(v: Option<&Value>) -> Vec<&Map<String, Value>> {
    match v {
        Some(Value::Array(items)) => items.iter().filter_map(Value::as_object).collect(),
        Some(Value::Object(o)) => vec![o],
        _ => Vec::new(),
    }
}

fn cell_timestamp(cell: &Value) -> Option<i64> {
    // A cell carries its own timestamp in the 25.x layout; reuse the report
    // parser by presenting it as a report.
    cell.get("timestamp")
        .and_then(|ts| report_timestamp_ns(&json!({ "timestamp": ts })))
}

/// One srsRAN JSON metrics report -> rows, sorted by (cell, ue, metric).
pub fn normalise_json(report: &Value) -> Vec<RanSample> {
    normalise_json_with(report, &mut UeIndex::new())
}

/// [`normalise_json`] across a stream: `index` maps OCUDU's DU UE index to
/// the RNTI for RLC messages, and is updated from every scheduler message.
pub fn normalise_json_with(report: &Value, index: &mut UeIndex) -> Vec<RanSample> {
    let Some(obj) = report.as_object() else {
        return Vec::new();
    };
    let ts = report_timestamp_ns(report).unwrap_or(0);
    let mut rows = Vec::new();

    let mut push = |cell: &str, ue: &str, metric: String, value: f64, unit, t: i64| {
        rows.push(RanSample {
            gnb_ts_ns: t,
            cell: cell.to_string(),
            ue: ue.to_string(),
            metric,
            value,
            unit,
        })
    };

    fn ue_rows(entries: Option<&Value>, cell_default: &str, t: i64, push: &mut Push<'_>) {
        for entry in entries.and_then(Value::as_array).into_iter().flatten() {
            let ue = entry.get("ue_container").unwrap_or(entry);
            let Some(ue_obj) = ue.as_object() else {
                continue;
            };
            let cell = match int_string(ue.get("pci")) {
                s if s.is_empty() => cell_default.to_string(),
                s => s,
            };
            let rnti = int_string(ue.get("rnti"));
            for (metric, value, unit) in fields(ue_obj, JSON_UE, "ue") {
                push(&cell, &rnti, metric, value, unit, t);
            }
        }
    }

    // 25.x layout
    for c in obj
        .get("cells")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if !c.is_object() {
            continue;
        }
        let t = cell_timestamp(c).unwrap_or(ts);
        let empty = Map::new();
        let cm = c
            .get("cell_metrics")
            .and_then(Value::as_object)
            .unwrap_or(&empty);
        let cell = int_string(cm.get("pci"));
        for (metric, value, unit) in fields(cm, JSON_CELL, "cell") {
            push(&cell, "", metric, value, unit, t);
        }
        for ev in c
            .get("event_list")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            if let Some(kind) = ev.get("event_type").and_then(Value::as_str) {
                push(
                    &cell,
                    &int_string(ev.get("rnti")),
                    format!("event.{kind}"),
                    1.0,
                    "count",
                    t,
                );
            }
        }
        ue_rows(c.get("ue_list"), &cell, t, &mut push);
    }

    // <= 24.x layout
    let legacy_cell = obj.get("cell_metrics").and_then(Value::as_object);
    if let Some(cm) = legacy_cell {
        let cell = int_string(cm.get("pci"));
        for (metric, value, unit) in fields(cm, JSON_CELL, "cell") {
            push(&cell, "", metric, value, unit, ts);
        }
    }
    if obj.contains_key("ue_list") {
        let default = legacy_cell
            .map(|cm| int_string(cm.get("pci")))
            .unwrap_or_default();
        ue_rows(obj.get("ue_list"), &default, ts, &mut push);
    }

    // Learn DU UE index -> (cell, rnti) from this message's scheduler UEs.
    let cells = obj.get("cells").and_then(Value::as_array);
    for c in cells.into_iter().flatten() {
        let cell = c
            .get("cell_metrics")
            .map(|cm| int_string(cm.get("pci")))
            .unwrap_or_default();
        learn(c.get("ue_list"), &cell, index);
    }
    learn(obj.get("ue_list"), "", index);

    // OCUDU: RLC, one message per UE and DRB (an object; a list is accepted).
    let rlc: Vec<&Value> = match obj.get("rlc_metrics") {
        Some(Value::Array(items)) => items.iter().collect(),
        Some(v @ Value::Object(_)) => vec![v],
        _ => Vec::new(),
    };
    for entry in rlc {
        rlc_rows(entry, index, ts, &mut push);
    }

    // OCUDU: DU-high MAC processing, per cell and direction.
    let mac = obj
        .get("du")
        .and_then(|d| d.get("du_high"))
        .and_then(|d| d.get("mac"));
    for direction in ["dl", "ul"] {
        for entry in mac
            .and_then(|m| m.get(direction))
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let Some(e) = entry.as_object() else { continue };
            let cell = int_string(e.get("pci"));
            for (key, raw) in e {
                let Some(n) = number(raw) else { continue };
                if IDENTITY.contains(&key.as_str()) {
                    continue;
                }
                let (metric, unit, scale) = MAC_FIELDS
                    .iter()
                    .find(|(f, ..)| f == key)
                    .map(|(_, suffix, unit, scale)| {
                        (format!("cell.mac.{direction}_{suffix}"), *unit, *scale)
                    })
                    .unwrap_or_else(|| (format!("cell.mac.{direction}_raw.{key}"), "", 1.0));
                push(&cell, "", metric, n * scale, unit, ts);
            }
        }
    }

    // OCUDU: one DU, CU or process per message, so no cell and no UE.
    let mut other: Vec<Row> = Vec::new();
    if let Some(phy) = obj.get("du_low").and_then(Value::as_object) {
        tree_rows(phy, "du.phy", &mut other);
    }
    if let Some(cu_up) = obj.get("cu-up").and_then(Value::as_object) {
        for (layer, raw) in cu_up {
            if let Value::Object(sub) = raw {
                tree_rows(sub, &format!("cu.up.{layer}"), &mut other);
            } else if let Some(n) = number(raw) {
                other.push((format!("cu.up.raw.{layer}"), n, ""));
            }
        }
    }
    if let Some(cu_cp) = obj.get("cu-cp").and_then(Value::as_object) {
        cu_cp_rows(cu_cp, &mut other);
    }
    for e in objects(obj.get("executor_metrics")) {
        let name = match e.get("name").and_then(Value::as_str) {
            Some(s) if !s.is_empty() => label(s),
            _ => "unnamed".to_string(),
        };
        flat_rows(e, &format!("app.exec.{name}"), EXEC_FIELDS, &mut other);
    }
    for e in objects(obj.get("app_resource_usage")) {
        flat_rows(e, "app", APP_FIELDS, &mut other);
    }
    for e in objects(obj.get("buffer_pool")) {
        flat_rows(e, "app.buffer_pool", BUFFER_POOL_FIELDS, &mut other);
    }
    for (metric, value, unit) in other {
        push("", "", metric, value, unit, ts);
    }

    rows.sort_by(|a, b| (&a.cell, &a.ue, &a.metric).cmp(&(&b.cell, &b.ue, &b.metric)));
    rows
}

fn learn(entries: Option<&Value>, cell_default: &str, index: &mut UeIndex) {
    for entry in entries.and_then(Value::as_array).into_iter().flatten() {
        let ue = entry.get("ue_container").unwrap_or(entry);
        let (Some(idx), rnti) = (ue.get("ue").and_then(number), int_string(ue.get("rnti"))) else {
            continue;
        };
        if rnti.is_empty() {
            continue;
        }
        let cell = match int_string(ue.get("pci")) {
            s if s.is_empty() => cell_default.to_string(),
            s => s,
        };
        index.insert(idx as i64, (cell, rnti));
    }
}

fn rlc_rows(rlc: &Value, index: &UeIndex, ts: i64, push: &mut Push<'_>) {
    let Some(idx) = rlc.get("ue_id").and_then(number).map(|f| f as i64) else {
        return;
    };
    let (cell, ue) = index
        .get(&idx)
        .cloned()
        .unwrap_or_else(|| (String::new(), format!("du-ue:{idx}")));
    let drb = rlc
        .get("drb_id")
        .and_then(number)
        .map(|f| f as i64)
        .unwrap_or(0);
    let prefix = format!("ue.rlc.drb{drb}");
    for (side, direction) in [("rx", "ul"), ("tx", "dl")] {
        let Some(block) = rlc.get(side).and_then(Value::as_object) else {
            continue;
        };
        for (key, raw) in block {
            let Some(n) = number(raw) else { continue };
            // Latency sums only mean something per SDU / PDU: averaged below.
            if key == "sum_sdu_latency_us" || key == "sum_pdu_latency_ns" {
                continue;
            }
            let (suffix, unit) = RLC_FIELDS
                .iter()
                .find(|(f, ..)| f == key)
                .map(|(_, suffix, unit)| (suffix.to_string(), *unit))
                .unwrap_or_else(|| (format!("raw.{key}"), ""));
            push(
                &cell,
                &ue,
                format!("{prefix}.{direction}_{suffix}"),
                n,
                unit,
                ts,
            );
        }
        let get = |k: &str| block.get(k).and_then(number);
        if let (Some(total), Some(sdus)) = (get("sum_sdu_latency_us"), get("num_sdus")) {
            if sdus > 0.0 {
                let metric = format!("{prefix}.{direction}_sdu_latency_avg_ns");
                push(&cell, &ue, metric, total * 1000.0 / sdus, "ns", ts);
            }
        }
        if let (Some(total), Some(pdus)) = (get("sum_pdu_latency_ns"), get("num_pdus")) {
            if pdus > 0.0 {
                let metric = format!("{prefix}.{direction}_pdu_latency_avg_ns");
                push(&cell, &ue, metric, total / pdus, "ns", ts);
            }
        }
    }
}

/// Total UE throughput in one report, `(dl, ul)` bit/s — what the admin
/// compares against the xApp's KPM figure (`WF_RAN_SOURCES_DISAGREE`).
pub fn ue_throughput(rows: &[RanSample]) -> Option<(f64, f64)> {
    let sum = |m: &str| {
        rows.iter()
            .filter(|r| r.metric == m)
            .map(|r| r.value)
            .sum::<f64>()
    };
    rows.iter()
        .any(|r| r.metric == "ue.dl_throughput_bps" || r.metric == "ue.ul_throughput_bps")
        .then(|| (sum("ue.dl_throughput_bps"), sum("ue.ul_throughput_bps")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn csv_lines_print_integers_as_integers() {
        let r = RanSample {
            gnb_ts_ns: 5,
            cell: "1".into(),
            ue: "17921".into(),
            metric: "ue.dl_mcs".into(),
            value: 27.0,
            unit: "index",
        };
        assert_eq!(r.csv_line(9), "json,5,9,1,17921,ue.dl_mcs,27,index");
        let r = RanSample { value: 31.2, ..r };
        assert_eq!(r.csv_line(9), "json,5,9,1,17921,ue.dl_mcs,31.2,index");
    }

    #[test]
    fn labels_from_data_are_safe_in_a_metric_name() {
        assert_eq!(label("lower_phy_exec#0"), "lower_phy_exec_0");
        assert_eq!(label("amf.open5gs, 1"), "amf_open5gs__1");
        assert_eq!(
            label("radio_network-unspecified"),
            "radio_network-unspecified"
        );
    }
}
