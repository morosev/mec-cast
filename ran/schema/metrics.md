# The RAN data model

One schema for both RAN sources ([ADR-0010](../../docs/architecture/adr/0010-two-ran-sources.md)):

- **json**: srsRAN's and OCUDU's JSON metrics, read by `ran/collector` (Rust).
- **kpm**: E2SM-KPM indications, read by `ran/xapp` (Python).

Both normalise into the same row, so analysis never needs to know which source
produced it:

```
source,gnb_ts_ns,recv_ns,cell,ue,metric,value,unit
```

| Column | json | kpm |
|---|---|---|
| `gnb_ts_ns` | the report's `timestamp` (epoch seconds or zoneless ISO, read as UTC) | the indication header's `colletStartTime`, plus one granularity period per extra value |
| `recv_ns` | collector arrival, on the shared telemetry clock | xApp arrival, same clock |
| `cell` | PCI; "" for `du.`, `cu.` and `app.` rows | E2 node id |
| `ue` | RNTI; "" for cell, DU, CU and process rows | `e2:<gNB-CU-UE-F1AP-ID>`; "" for node-level rows |

**Files.** The DU's collector writes `runs/<run_id>/ran-du/kpi.csv`, the CU's
`ran-cu/kpi.csv`, and the xApp
writes `runs/<run_id>/ran-kpm/kpi.csv`. Both also log the rows as
`context.norm`, beside the untouched raw report in `context.kpi`. The raw form
is kept forever (`ran-du/reports.jsonl`, `ran-cu/reports.jsonl`), so the normaliser can be re-run and
improved after the fact.

**Two implementations, one contract.** `ran/py` (`mec_cast_ran`, standard
library only, Python ≥ 3.8 for the RIC's xApp runner) and
`ran/collector/src/normalise.rs` both test against
[`vectors.json`](vectors.json). Change a mapping in both and in this table, and
add a vector for it.

## Rules

- **Scopes.** A metric's first segment says what it describes: `ue.` and
  `event.` a UE, `cell.` a cell, `du.` a DU (its PHY), `cu.` a CU, `app.` an
  OCUDU process. `du.`, `cu.` and `app.` rows name no cell and no UE.
- **Known field:** a numeric field listed below becomes its canonical metric,
  scaled to the canonical unit.
- **Unknown numeric field:** becomes `ue.raw.<field>`, `cell.raw.<field>`,
  `<path>.raw.<field>` (in the OCUDU families below) or `<scope>.raw.<KPM
  name>`, with unit "". It is kept, but not blessed.
- **`{avg, max}` object:** one row per numeric key, `<metric>_<key>`.
- **Numeric array:** one row, `<metric>_mean`. Two exceptions: the scheduler's
  `latency_histogram` gives one row per bin, and the PDSCH precoder's
  per-layer rates one row per layer.
- **Not a measurement:** identity fields (`rnti`, `pci`, `ue`, `timestamp`,
  `gnb_du_id`), booleans, strings and nulls produce no row.
- **`event_list` entries:** each becomes `event.<event_type>` = 1 for its RNTI.
- **Names taken from data** (an executor's name, an AMF's name, a cause) are
  made safe for a dotted metric name and an unquoted CSV field: any character
  outside `[A-Za-z0-9_-]` becomes `_`, so `lower_phy_exec#0` becomes
  `lower_phy_exec_0`.
- **Undocumented units:** where the source does not settle the unit, the unit
  is **""**, not a guess. Each such row is marked *verify* below and gets a
  unit only after the lab or the source confirms one.

**Units.** `bit/s`, `bit`, `byte`, `count`, `index`, `layers`, `dB`, `ns`,
`us`, `ms`, `slot`, `prb`, `RE/s` (resource elements per second), `%`
(percent of one CPU core unless a row says otherwise), `ratio` (0–1) and `W`.
Latencies the source sends in µs become ns (× 1000), as RLC's do, except the
scheduler's own: its decision latency stays in µs and its delays in ms, the
units it counts in.

## Per UE

| Metric | Unit | srsRAN / OCUDU JSON | E2SM-KPM | Verify |
|---|---|---|---|---|
| `ue.dl_throughput_bps` | bit/s | `dl_brate` | `DRB.UEThpDl` × 1000 (kbit/s) | KPM scale |
| `ue.ul_throughput_bps` | bit/s | `ul_brate` | `DRB.UEThpUl` × 1000 (kbit/s) | KPM scale |
| `ue.dl_mcs` / `ue.ul_mcs` | index | `dl_mcs` / `ul_mcs` | — | |
| `ue.cqi` | index | `cqi` | — (srsRAN's KPM CQI is a dummy: `ue.kpm_dummy.cqi`) | |
| `ue.dl_ri` / `ue.ul_ri` | layers | `dl_ri` (or `ri`) / `ul_ri` | — | |
| `ue.dl_harq_ok` / `ue.dl_harq_nok` | count | `dl_nof_ok` / `dl_nof_nok` | — | per report period |
| `ue.ul_harq_ok` / `ue.ul_harq_nok` | count | `ul_nof_ok` / `ul_nof_nok` | — | per report period |
| `ue.dl_buffer_bytes` | byte | `dl_bs` | — | |
| `ue.ul_bsr_bytes` | byte | `bsr` | — | |
| `ue.phr_db` | dB | `last_phr` | — | |
| `ue.pusch_snr_db` / `ue.pucch_snr_db` | dB | `pusch_snr_db` / `pucch_snr_db` | — | |
| `ue.pusch_rsrp_db` | dB | `pusch_rsrp_db` | — (KPM RSRP is a dummy) | |
| `ue.ta_ns`, `ue.{pusch,pucch,srs}_ta_ns` | ns | `ta_ns`, `pusch_ta_ns`, … | — | |
| `ue.sr_to_pusch_delay_{avg,max}` | ms | `sr_to_pusch_delay` `{avg, max}`; OCUDU 26.10: flat `avg_sr_to_pusch_delay` / `max_sr_to_pusch_delay` | — | |
| `ue.pusch_harq_delay_{avg,max}` | ms | `pusch_harq_delay`; OCUDU: `avg_`/`max_pusch_harq_delay` | — | |
| `ue.pucch_harq_delay_{avg,max}` | ms | `pucch_harq_delay`; OCUDU: `avg_`/`max_pucch_harq_delay` | — | |
| `ue.crc_delay_{avg,max}`, `ue.ce_delay_{avg,max}` | ms | `crc_delay`, `ce_delay`; OCUDU: `avg_`/`max_crc_delay`, `avg_`/`max_ce_delay` | — | |
| `ue.max_pusch_distance` / `ue.max_pdsch_distance` | ms | same | — | |
| `ue.dl_lcid0_flush_delay_max` / `ue.dl_lcid1_flush_delay_max` | ms | OCUDU: `max_dl_lcid0_flush_delay` / `max_dl_lcid1_flush_delay` | — | |
| `ue.pucch_f0f1_invalid_harqs`, `ue.pucch_f2f3f4_invalid_{harqs,csis}` | count | OCUDU: `nof_pucch_f0f1_invalid_harqs`, `nof_pucch_f2f3f4_invalid_harqs` / `_csis` | — | per report period |
| `ue.pusch_invalid_{harqs,csis}` | count | OCUDU: `nof_pusch_invalid_harqs` / `nof_pusch_invalid_csis` | — | per report period |
| `ue.dl_rlc_sdu_volume_bits` / `ue.ul_rlc_sdu_volume_bits` | bit | — | `DRB.RlcSduTransmittedVolumeDL/UL` × 1000 (kbit) | KPM scale |
| `ue.dl_rlc_drop_rate` | "" | — | `DRB.RlcPacketDropRateDl` | **unit** |
| `ue.ul_packet_success_rate` | "" | — | `DRB.PacketSuccessRateUlgNBUu` (not served by OCUDU 26.10: requesting it refuses the whole subscription) | **unit** |
| `ue.kpm_dummy.{cqi,rsrp,rsrq}` | "" | — | `CQI`, `RSRP`, `RSRQ` | srsRAN documents these as dummies |
| `event.ue_create` / `event.ue_rem` / `event.ue_reconf` | count | `event_list` | — | |

The delay units come from the OCUDU 26.10 source: the scheduler fills these
fields from the `*_ms` members of its UE metrics, and srsRAN 25.04 already
declared them ms. An idle UE reports 0 for most fields and −1 for `cqi`:
those are "nothing measured", not measurements.

## Per cell

| Metric | Unit | srsRAN / OCUDU JSON | E2SM-KPM | Verify |
|---|---|---|---|---|
| `cell.dl_throughput_bps` / `cell.ul_throughput_bps` | bit/s | `cell_metrics.dl_brate` / `ul_brate` (≤ 24.x) | `DRB.UEThpDl/Ul` × 1000, report styles 1–2 (node level) | KPM scale |
| `cell.error_indications` | count | `error_indication_count` | — | |
| `cell.failed_pdcch_allocs` / `cell.failed_uci_allocs` | count | `nof_failed_pdcch_allocs` / `nof_failed_uci_allocs` | — | |
| `cell.failed_{dl,ul}_pdcch_allocs`, `cell.failed_common_{dl,ul}_pdcch_allocs`, `cell.failed_fallback_uci_allocs` | count | OCUDU 26.10, which splits `nof_failed_pdcch_allocs`: `failed_dl_pdcch`, `failed_ul_pdcch`, `failed_common_dl_pdcch`, `failed_common_ul_pdcch`, `failed_fallback_uci_allocs` | — | |
| `cell.late_dl_harqs` / `cell.late_ul_harqs` | count | `late_dl_harqs` / `late_ul_harqs` | — | |
| `cell.msg3_ok` / `cell.msg3_nok` / `cell.msg3_dtx` | count | `msg3_nof_ok` / `msg3_nof_nok` / `msg3_nof_dtx` (OCUDU) | — | |
| `cell.conres_timer_expired` / `cell.conres_ce_never_acked` | count | OCUDU: `nof_conres_timer_expired` / `nof_conres_ce_never_acked` | — | |
| `cell.prach_preambles` / `cell.two_step_prachs` | count | OCUDU: `total_prach_preambles` / `two_step_prachs_detected` (a subset of the total) | — | |
| `cell.pusch_prbs_used_mean` / `cell.pdsch_prbs_used_mean` | prb | `p{u,d}sch_prbs_used_per_tdd_slot_idx` (mean over slots). **TDD only:** an FDD cell reports no PRB use at all on OCUDU 26.10, per cell or per UE, so these rows are absent there | — | |
| `cell.avg_latency`, `cell.max_latency` | us | `average_latency`, `max_latency`: the scheduler's slot decision time | — | |
| `cell.latency_hist_<lo>us` | count | OCUDU: `latency_histogram`, one row per bin. The bins are 50 µs wide, `lo` = 0, 50, …, 450, and the last is open-ended (≥ 450 µs). Each counts slots | — | |
| `cell.avg_prach_delay` | slot | `avg_prach_delay` (OCUDU fills it from `avg_prach_delay_slots`; srsRAN 25.04 said ms) | — | |
| `cell.pucch_rb_usage_avg` | prb | `pucch_tot_rb_usage_avg`: PUCCH RBs per UL slot, averaged over the report | — | |

## OCUDU's other layers: RLC and DU-MAC

OCUDU 26.10 sends these as messages of their own beside the scheduler's
`cells[]` report. The JSON tap only; KPM has its own RLC volume and drop rate
(above).

**RLC, per UE and DRB.** One `rlc_metrics` message per UE and DRB. `rx` is
what the gNB received (the uplink, the LiDAR's direction), `tx` what it sent.
The message names its UE by the DU's UE index (`ue_id`), not the RNTI. The
scheduler message carries both (`ue`, `rnti`), so the normaliser keeps that
mapping across a gNB's stream (`UeIndex`) and labels the rows with the RNTI.
Until the first scheduler message the UE is `du-ue:<index>` and the cell "".
The mapping assumes `rlc_metrics.ue_id` is the same index as the scheduler's
`ue`, which holds in the single-UE capture: **verify** with two UEs.

| Metric (`ue.rlc.drb<id>.`…) | Unit | OCUDU JSON | Verify |
|---|---|---|---|
| `ul_sdus` / `ul_sdu_bytes` | count / byte | `rx.num_sdus` / `rx.num_sdu_bytes` | |
| `ul_pdus` / `ul_pdu_bytes` | count / byte | `rx.num_pdus` / `rx.num_pdu_bytes` | |
| `ul_lost_pdus` / `ul_malformed_pdus` | count | `rx.num_lost_pdus` / `rx.num_malformed_pdus` | |
| `dl_sdus` / `dl_sdu_bytes` | count / byte | `tx.num_sdus` / `tx.num_sdu_bytes` | |
| `dl_dropped_sdus` / `dl_discarded_sdus` / `dl_discard_failures` | count | `tx.num_dropped_sdus` / `tx.num_discarded_sdus` / `tx.num_discard_failures` | |
| `dl_sdu_latency_avg_ns` | ns | `tx.sum_sdu_latency_us` × 1000 / `tx.num_sdus` (absent when no SDUs) | |
| `dl_pdu_latency_avg_ns` | ns | `tx.sum_pdu_latency_ns` / `tx.num_pdus`, when OCUDU sends a PDU count (26.10 does not) | |
| `dl_pdu_latency_max_ns` | ns | `tx.max_pdu_latency_ns` | |
| `<ul\|dl>_raw.<field>` | "" | any other numeric `rx` / `tx` field; `pull_latency_histogram` is not normalised | |

**DU-high MAC processing, per cell.** `du.du_high.mac.<dl|ul>[]`, one entry
per cell (`pci`): the MAC's own processing time, not radio latency.

| Metric (`cell.mac.`…) | Unit | OCUDU JSON | Verify |
|---|---|---|---|
| `dl_latency_avg_ns` / `_max_ns` / `_min_ns` | ns | `average_latency_us` / `max_latency_us` / `min_latency_us` × 1000 | |
| `dl_cpu_usage` | % | `cpu_usage_percent` | |
| `<dl\|ul>_raw.<field>` | "" | any other numeric field | |

`dl_cpu_usage` is 100 × the average slot's processing time / the report
period, so it is one slot's share of the period, not the MAC's load. Multiply
it by the slots in the period for the MAC's share of a core. The lab capture
reports 0.00099 % (9.9 µs a slot over 1 s); at 2000 slots a second (30 kHz
SCS) that is about 2 %.

## OCUDU's DU, CU and process metrics

OCUDU 26.10 sends these over `remote_control` as well, each as a message of its
own with a top-level `timestamp`. None names a cell or a UE, so their rows have
`cell` = "" and `ue` = "". OCUDU turns each family on under `metrics.layers`
and sets its period under `metrics.periodicity`.

### Naming rule for the nested families

`du_low` and `cu-up.<layer>` are trees. A metric is the JSON path below the
family's root, dot-joined, under the root's scope. The leaf is renamed by one
table that both generators share:

| OCUDU leaf | Metric leaf | Unit | × |
|---|---|---|---|
| `average_latency_us` / `min_latency_us` / `max_latency_us` | `latency_avg_ns` / `latency_min_ns` / `latency_max_ns` | ns | 1000 |
| `average_throughput_mbps` | `throughput_bps` | bit/s | 10⁶ |
| `{qpsk,qam16,qam64,qam256,qam1024}_mod_throughput_mbps` | `<mod>_throughput_bps` | bit/s | 10⁶ |
| `average_throughput_mreps` | `throughput_reps` | RE/s | 10⁶ |
| `throughput_per_nof_layers_mresps` (array of 4) | `throughput_<k>layer_reps`, k = 1…4 | RE/s | 10⁶ |
| `avg_cb_size_bits`, `average_cb_size_bits` | `cb_size_avg_bits` | bit | 1 |
| `cpu_usage_percent` | `cpu_usage` | % | 1 |
| `bler` / `sinr_db` / `evm` | same | ratio / dB / ratio | 1 |

Another numeric leaf becomes `<path>.raw.<key>`, and another numeric array
`<path>.raw.<key>_mean`. Strings such as `max_latency_slot` produce no row.

### DU: upper PHY (`du_low`)

One message per DU: an aggregate of its upper PHY, with no PCI. It is turned
on by `metrics.layers.enable_du_low` and sent every
`metrics.periodicity.du_report_period`. At 100 ms it gives about 60 rows per
report. Each `cpu_usage` is the block's CPU time over the report period, as a
percent of one core.

| Metric (`du.phy.`…) | Unit | OCUDU JSON (`du_low.`…) | Verify |
|---|---|---|---|
| `dl.ldpc_encoder.cb_size_avg_bits` | bit | `dl.ldpc_encoder.avg_cb_size_bits` | |
| `dl.ldpc_encoder.latency_{avg,min,max}_ns`, `.throughput_bps`, `.cpu_usage` | ns, bit/s, % | `dl.ldpc_encoder.*` (leaf table) | |
| `dl.ldpc_rate_matcher.latency_{avg,min,max}_ns`, `.throughput_bps`, `.cpu_usage` | ns, bit/s, % | `dl.ldpc_rate_matcher.*` | |
| `dl.scrambling.cpu_usage` | % | `dl.scrambling.cpu_usage_percent` | |
| `dl.modulation_mapper.{qpsk,qam16,qam64,qam256,qam1024}_throughput_bps`, `.cpu_usage` | bit/s, % | `dl.modulation_mapper.*` | |
| `dl.precoding_layer_mapping.latency_avg_ns` | ns | `dl.precoding_layer_mapping.average_latency_us` × **100**: OCUDU computes it as total ns / TBs / 100, not / 1000 | **source quirk** |
| `dl.precoding_layer_mapping.throughput_{1,2,3,4}layer_reps`, `.cpu_usage` | RE/s, % | `dl.precoding_layer_mapping.throughput_per_nof_layers_mresps[0..3]` × 10⁶ | |
| `dl.fec.throughput_bps`, `.cpu_usage` | bit/s, % | `dl.fec.*` | |
| `dl.latency_avg_ns`, `dl.latency_max_ns`, `dl.cpu_usage` | ns, % | `dl.average_latency_us`, `dl.max_latency_us`, `dl.cpu_usage_percent`: the whole PDSCH processing | |
| `ul.ldpc_decoder.cb_size_avg_bits` | bit | `ul.ldpc_decoder.average_cb_size_bits` | |
| `ul.ldpc_decoder.latency_{avg,min,max}_ns`, `.throughput_bps`, `.cpu_usage` | ns, bit/s, % | `ul.ldpc_decoder.*` | |
| `ul.ldpc_rate_dematcher.latency_{avg,min,max}_ns`, `.throughput_bps`, `.cpu_usage` | ns, bit/s, % | `ul.ldpc_rate_dematcher.*` | |
| `ul.descrambling.cpu_usage` | % | `ul.descrambling.cpu_usage_percent` | |
| `ul.demodulation_mapper.{qpsk,qam16,qam64,qam256}_throughput_bps`, `.cpu_usage` | bit/s, % | `ul.demodulation_mapper.*` | |
| `ul.channel_estimation.latency_{avg,min,max}_ns`, `.throughput_bps`, `.cpu_usage` | ns, bit/s, % | `ul.channel_estimation.*` | |
| `ul.transform_precoder.latency_avg_ns`, `.throughput_reps`, `.cpu_usage` | ns, RE/s, % | `ul.transform_precoder.*` | |
| `ul.fec.throughput_bps`, `.cpu_usage` | bit/s, % | `ul.fec.*` | |
| `ul.algo_efficiency.bler` | ratio | `ul.algo_efficiency.bler`: (CBs − CRC passes) / CBs over the report | |
| `ul.algo_efficiency.sinr_db` | dB | `ul.algo_efficiency.sinr_db`, from the last channel estimate, not an average | |
| `ul.algo_efficiency.evm` | ratio | `ul.algo_efficiency.evm`, from the last channel estimate: RMS error against a unit-power constellation | |
| `ul.latency_avg_ns`, `ul.latency_max_ns`, `ul.throughput_bps`, `ul.cpu_usage` | ns, bit/s, % | `ul.average_latency_us`, `ul.max_latency_us`, `ul.average_throughput_mbps`, `ul.cpu_usage_percent`: the whole PUSCH processing | |

### CU-UP (`cu-up`)

Turned on by `metrics.layers.enable_pdcp` (CU-UP) and sent every
`metrics.periodicity.cu_up_report_period`, which must exceed 10 ms.

| Metric (`cu.up.`…) | Unit | OCUDU JSON (`cu-up.`…) | Verify |
|---|---|---|---|
| `pdcp.dl.latency_{avg,min,max}_ns` | ns | `pdcp.dl.average_latency_us`, `min_latency_us`, `max_latency_us` × 1000 (min and max only when OCUDU has them) | |
| `pdcp.dl.throughput_bps`, `pdcp.dl.cpu_usage` | bit/s, % | `pdcp.dl.average_throughput_mbps`, `cpu_usage_percent` | |
| `pdcp.ul.latency_{avg,min,max}_ns`, `.throughput_bps`, `.cpu_usage` | ns, bit/s, % | `pdcp.ul.*` | UL average |
| `nrup.<dl\|ul>.raw.<field>` | "" | `nrup.*`: empty in 26.10 (see below) | |

PDCP is summed over every bearer of the CU-UP: there is no per-UE or per-DRB
row. `dl` is what the CU-UP sent (tx), `ul` what it received (rx). Its
`cpu_usage` is the time spent ciphering and integrity-protecting, over the
report period. OCUDU divides the UL latency sum by the PDU count, not the SDU
count (`generate_pdcp_rx`), so **verify** the UL average before relying on
it.

### CU-CP (`cu-cp`)

Turned on by `metrics.layers.enable_ngap` and `enable_rrc`, and sent every
`metrics.periodicity.cu_cp_report_period`. Every row is a count. Whether the
counters restart each period or accumulate is not settled: **verify** on a
live CU before taking differences.

| Metric (`cu.cp.`…) | OCUDU JSON (`cu-cp.`…) |
|---|---|
| `ngap.<amf>.pdu_sessions_requested` / `_setup` / `_failed` | `ngaps.ngap[].pdu_session_management.nof_pdu_sessions_requested_to_setup` / `_successfully_setup` / `_failed_to_setup` |
| `ngap.<amf>.paging_requests` | `ngaps.ngap[].paging_measurement.nof_cn_initiated_paging_requests` |
| `ho_preparations_requested` / `ho_preparations_successful` | `ngaps.nof_handover_preparations_requested` / `nof_successful_handover_preparations` |
| `rrc.du<id>.connections_{mean,max}`, `rrc.du<id>.inactive_connections_{mean,max}` | `rrcs.du[].rrc_connection_number.{mean,max}_nof_rrc_connections`, `{mean,max}_nof_inactive_rrc_connections` |
| `rrc.du<id>.establishments_{attempted,successful}` | `rrcs.du[].rrc_connection_establishment.{attempted,successful}_rrc_connection_establishments` |
| `rrc.du<id>.reestablishments_attempted`, `rrc.du<id>.reestablishments_successful_{with,without}_ue_context` | `rrcs.du[].rrc_connection_reestablishment.*` |
| `rrc.du<id>.resumes_{attempted,successful,successful_with_fallback,followed_by_network_release,followed_by_rrc_setup}` | `rrcs.du[].rrc_connection_resume.{attempted_rrc_connection_resumes, successful_rrc_connection_resumes, successful_rrc_connection_resumes_with_fallback, rrc_connection_resumes_followed_by_network_release, attempted_rrc_connection_resumes_followed_by_rrc_setup}` |
| `ho_executions_requested` / `ho_executions_successful` | `rrcs.nof_handover_executions_requested` / `nof_successful_handover_executions` |
| `ngap.<amf>.raw.<path>`, `rrc.du<id>.raw.<path>`, `raw.<group>.<field>` | any other number |

- **`<amf>`** is the AMF's `amf_name`, made safe (`open5gs.amf` →
  `open5gs_amf`), or `amf<i>` from its place in the list when it has none.
  **`<id>`** is `gnb_du_id`, or the DU's place in the list.
- **Counters by cause.** Some counters come split by cause. The failed PDU
  session setups are keyed by NGAP cause (`radio_network-unspecified`, …) and
  the RRC establishments by establishment cause. Such a counter gives its
  total under its own name and one row per **non-zero** cause,
  `<metric>.<cause>`. The 75 NGAP causes, nearly all 0, stay out of
  Postgres that way.
- **RRC resumes** come as bare arrays of 11 counts, not keyed objects: 26.10
  has no JSON writer for its resume counter, so nlohmann writes the array.
  Index i is `resume_cause_t` i (`emergency`, `high_prio_access`,
  `mt_access`, `mo_sig`, `mo_data`, `mo_voice_call`, `mo_video_call`,
  `mo_sms`, `rna_upd`, `mps_prio_access`, `mcs_prio_access`), and the rows
  take those names. A count past them would be `cause<i>`. (OCUDU's
  `unknown` resume cause is index 11, one past the array's end: counting one
  writes out of bounds, an OCUDU bug.)
- `pdu_session_management` keeps only the last S-NSSAI of an AMF: OCUDU
  overwrites it in a loop.

### OCUDU processes: executors, app usage, buffer pool

The DU and the CU both send these, in the same shape, and nothing in them
says which process sent them: the collector that recorded them (the DU's or
the CU's) does.

| Metric | Unit | OCUDU JSON | Verify |
|---|---|---|---|
| `app.exec.<name>.executes` / `.defers` | count | `executor_metrics.nof_executes` / `nof_defers` (one message per executor) | |
| `app.exec.<name>.enqueue_latency_{avg,max}_ns` | ns | `executor_metrics.enqueue_avg` / `enqueue_max` (µs) × 1000 | |
| `app.exec.<name>.task_duration_{avg,max}_ns` | ns | `executor_metrics.task_avg` / `task_max` (µs) × 1000 | |
| `app.exec.<name>.cpu_load` | % | `executor_metrics.cpu_load`: task time × 100 / wall time | |
| `app.exec.<name>.{vol,invol}_ctx_switches` | count | `executor_metrics.nof_vol_ctxt_switch` / `nof_invol_ctxt_switch` | |
| `app.cpu_usage` | % | `app_resource_usage.cpu_usage_percent`: (user + system time) / wall time × 100, so above 100 on more than one core | |
| `app.mem_rss_bytes` | byte | `app_resource_usage.mem_total_mb` (the RSS in MiB) × 1048576 | |
| `app.mem_usage` | % | `app_resource_usage.mem_usage_percent`, of the host's memory | |
| `app.power_w` | W | `app_resource_usage.power_consumption_watts` | **verify** on the lab host |
| `app.buffer_pool.central_cache_segments` | count | `buffer_pool.central_cache_size` | |

`<name>` is the executor's `name`, made safe (`lower_phy_exec#0` →
`lower_phy_exec_0`), or `unnamed`. Executors are turned on by
`metrics.layers.enable_executor` and sent every
`metrics.periodicity.executors_report_period`: one message per executor,
about nine rows each. App usage and the buffer pool share
`metrics.layers.enable_app_usage` and
`metrics.periodicity.app_usage_report_period`.

### Not sent as JSON by OCUDU 26.10

These have no rows because OCUDU 26.10 does not send them over
`remote_control`. Read from the source at `release_26_10`:

| Family | What 26.10 does with it | Config key |
|---|---|---|
| `du_proc` (UE creations and their latency) | logs it only (`du_procedure_metrics_consumer_log`); the DU's JSON carries only `du_high.mac` | `metrics.layers.enable_du_proc` |
| SDR radio (`ru`, split 8: late, underflow and overflow counts; TX/RX power, PAPR, clipping) | prints it to stdout. `ru_metrics_consumer_json` handles only Open Fronthaul (`ru.ofh`, split 7.2), which this lab does not run and mec-cast does not normalise | `metrics.layers.enable_ru` |
| E1AP (CU-UP bearer setups, modifications, releases) | logs a formatted line; JSON is "not supported" | `enable_e1ap` (CU-UP) |
| CU-CP PDCP | nothing: the option is accepted but no consumer reads it | `enable_pdcp` (CU-CP) |
| DU F1AP | kept in the DU's metrics report, never serialised | — |
| CU-UP NR-U (F1-U) | its JSON generator is a TODO (`dl` and `ul` empty), and it writes to the JSON log channel, not to `remote_control` | `enable_nrup_cu` |

Getting the SDR radio's metrics needs a JSON generator in mec-cast's OCUDU
fork (or parsing stdout); the same applies to `du_proc` and E1AP.

## Identity: which UE is the LiDAR?

The two sources name UEs differently: JSON uses the RNTI, KPM uses the E2 UE
id. Neither is the client node.

- **Record the mapping in `topology.yml`.** A client node may declare
  `ue: {e2_ue_id: 0, rnti: 17921}` — what was observed at session start
  (research protocol step 0.2). Every run freezes the cell's hints into
  `run.json` as `ue_map`, so a run keeps the mapping it ran under.
- **Then name the node.** `ran_join.py --ue client-ue-a1-0` maps it through
  that run's `ue_map` (RNTI for json, E2 id for kpm), and a `ran_policy` may
  say `"ue": "client-ue-a1-0"`.
- **Without a declaration:** in a single-UE cell `ran_join.py` takes the only
  UE and says so; with several, `--ue <rnti>` or `--ue e2:<id>`, or by default
  the UE with the most uplink throughput (the LiDAR is the uplink-heavy one).
- **JSON `event.ue_create` rows** carry the RNTI at attach. Correlating them
  with a UE's attach time is the route to an automatic mapping once more than
  one UE is in a cell.

## Cross-source parity

`ue.dl_throughput_bps` and `ue.ul_throughput_bps` are the one quantity both
sources measure. The collector and the xApp each report their latest UE sum to
the admin. When both are live and they differ beyond tolerance, the admin
raises `WF_RAN_SOURCES_DISAGREE`. That finding is also how a wrong KPM scale
(the *verify* column) shows itself in the lab.
