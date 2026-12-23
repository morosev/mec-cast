# ran-collector

Taps OCUDU's DU and CU metrics so RAN state can be correlated with
application-layer latency — answering not just *how late* a point cloud was
but *why*. One collector runs beside each component, `RAN_NODE=du` or `cu`:
the DU gives the scheduler, MAC, RLC and upper PHY; the CU gives PDCP, NGAP
and RRC; both give their executors and resource use.

## How it works

OCUDU's DU (`odu`) and CU (`ocu`) export their metrics as JSON, each over
its own `remote_control` WebSocket, as srsRAN Project did from 25.04. Older
srsRAN releases pushed UDP instead. The collector reads either:

| Release | Transport | Config |
|---|---|---|
| srsRAN ≤ 24.x | UDP push, one datagram per report | `metrics: {enable_json_metrics: true, addr: <collector host>, port: 55555}` |
| srsRAN 25.04+, OCUDU | `remote_control` WebSocket; the collector connects and sends `{"cmd":"metrics_subscribe"}` | `metrics: {enable_json: true}` and `remote_control: {enabled: true, bind_addr: 127.0.0.1, port: 8001}` |

```yaml
# OCUDU: the DU's. The CU's remote_control is on 8011, so the two can share a host.
metrics:
  enable_json: true
remote_control:
  enabled: true
  bind_addr: 127.0.0.1     # the collector runs on the same host (network_mode: host)
  port: 8001
```

The full sections, metric layers included, are in
[`deploy/lab/ocudu/`](../../deploy/lab/ocudu/).

`RAN_METRICS_SOURCE` picks the transport:
- **`udp`** reads only the UDP push.
- **`ws`** reads only the WebSocket.
- **`auto`** is the default. It listens on both and locks onto whichever
  delivers first. A source that somehow sends on both is still recorded once
  per report, not twice.

The chosen transport, and any WebSocket connection error, appear in the
admin's `du` or `cu` node status: `source`, `metrics_transport`,
`ws_connected`, `ws_last_error`.

**What each report produces**
- **One CSV row**, `kind=event`, `site=2`:
  - `recv_ns` is the arrival time on the shared telemetry clock.
  - `send_ns` is **the DU's or CU's own timestamp** for the report. srsRAN has
    written it as epoch seconds and as a zoneless ISO string, which is read as
    UTC.
  - `network_ns` is therefore the metrics pipeline's lag. The collector shares
    its component's host, so it needs no PTP.
- **Rows in `kpi.csv`**: the report normalised into the RAN data model
  (`ran/schema/metrics.md`) — canonical names and units, one row per metric
  per UE or cell, or per DU, CU or process (`du.*`, `cu.*`, `app.*`, with cell
  and UE empty). The `app.*` rows look the same from the DU and the CU: the
  run folder (`ran-du/` or `ran-cu/`) and `context.ran_node` say which process
  sent them. The same rules as the Python normaliser in `ran/py`, held
  together by `ran/schema/vectors.json` (`tests/vectors.rs`).
- **One line in `reports.jsonl`**: the report verbatim. This is the local
  record of the deep source, and the way a lab capture becomes a fixture
  (`scripts/ran-fixture.sh`). Turn it off with `RAN_RAW_REPORTS=0`.
- **One logging-service entry**: `service: "mec-cast-ran"`,
  `trace_id: run_id`. Its `context` holds:
  - the report verbatim, as `kpi`;
  - `recv_ns` and `gnb_ts_ns` (the report's own stamp; the name is the data
    model's, where the gNB is the DU and CU together);
  - `ran_node`: `du` or `cu`, the collector that recorded it;
  - `ptp: {offset_ns, reliable}`;
  - `norm`: the normalised rows.

The DU collector's status to the admin carries the latest UE throughput sum
(`ue_dl/ul_throughput_bps`, integers), which the admin compares with the E2
xApp's KPM figure (`WF_RAN_SOURCES_DISAGREE`).

KPIs of interest: DL/UL MCS, CQI, HARQ ok/nok, BSR, SNR/RSRP, timing advance,
per-UE throughput, and the scheduler's own delays (`sr_to_pusch_delay`,
`pusch_harq_delay`, `crc_delay`); from the CU, PDCP volumes, drops and
latencies.

## Trace records

The OCUDU fork's exporter (`mec_cast_trace` in the DU and CU configs) sends the
per-packet records of [ran/trace/format.md](../trace/format.md) — grants, CRCs,
MAC SDUs, PDCP SDUs with their fingerprints, bearers — as UDP datagrams to its
host's collector. A second thread receives them, apart from the metrics loop:

- **Kept per run:** while a run is recorded, every datagram goes to
  `<run>/ran-du/trace.rtr.zst` (or `ran-cu/`), framed as format.md defines
  and compressed with zstd, level 1, one frame per second. At the local
  testbed's load the DU sends about 110 kB/s, kept in about 40 kB/s; a crash
  loses the last second. `python3 ran/trace/records.py --dump FILE` prints
  one (with the `zstd` command before Python 3.14).
- **Checked first:** each datagram is decoded under format.md's rules
  (`src/trace.rs`, held to `ran/trace/record_vectors.json` by
  `tests/trace_vectors.rs`); a malformed one is counted and not kept.
- **Counted:** in the status to the admin, `trace_datagrams`,
  `trace_records`, `trace_lost` (gaps in the exporter's `seq`),
  `trace_exporter_dropped` (its own queues' drops), `trace_malformed`,
  `trace_streams` (more than one: the DU or CU restarted) and
  `trace_write_errors`; in params, `trace_bind` and `trace_build`, the
  exporter's build. A rise during a run raises `WF_TRACE_LOSS`.

With no exporter sending, the tap stays idle and the run has an empty
`trace.rtr.zst`. Runs recorded before compression have a plain `trace.rtr`;
every reader takes either.

**The DU's PDUs** (`src/pdus.rs`). The DU's collector also rebuilds each PDCP
PDU from the trace and writes one row per PDU to `<run>/ran-du/pdus.csv`. The
same rows come from a recorded trace with:

```bash
ran-collector pdus runs/<run_id>/ran-du/trace.rtr.zst > pdus.csv
```

How a row is built:
- **Segments.** RLC headers are read from the `MAC_SDU` snaps, using the
  bearer's mode and SN length from `DU_BEARER`. Segments are joined by SN and
  offset.
- **TBs.** Each PDU gets the transport blocks that carried it: their grants,
  HARQ attempts and outcome (`CRC` uplink, `HARQ_ACK` downlink).
- **When it is written.** A complete PDU is written 50 ms (uplink) or 500 ms
  (downlink) after its last segment, so its outcome can arrive first. An
  incomplete one is written after 2 s, or at the run's end, with
  `complete` 0.

| Column | Meaning |
|---|---|
| `t_first_ns`, `t_last_ns` | Its first and last segment's `MAC_SDU`: demultiplexed uplink, assembled downlink |
| `t_sched_ns` | The grant of its first TB's first transmission. Uplink, this can come before the packet reached the UE's IP stack: the UE fills a TB granted earlier |
| `t_done_ns` | Uplink, the segment that completed it, once every TB's CRC was good. Downlink, the HARQ-ACK of its last TB, which comes after the UE has the packet. Empty if an outcome was missed |
| `dir`, `cell`, `ue`, `rnti`, `drb`, `lcid` | 0 uplink, 1 downlink; who and which bearer |
| `rlc_sn`, `pdcp_hdr` | The RLC SN (empty for an unsegmented UM SDU), and the PDU's first three bytes in hex: the PDCP header. With the CU-UP's `sn_bits` it gives the PDCP SN that joins `PDCP_UL` or `PDCP_DL` |
| `complete`, `len` | Whether every byte arrived; the SDU's length, or the bytes seen |
| `segments`, `rlc_retx` | RLC PDUs that carried it; of those, segments received again |
| `tbs`, `prbs`, `mcs_min` | Its TBs, their PRBs (shared with other PDUs in the same TBs), the lowest MCS |
| `harq_retx` | HARQ retransmissions its TBs needed |
| `first_sfn`, `first_slot`, `last_sfn`, `last_slot` | The slot of its first TB's first transmission, and of the transmission that completed it |
| `phy_decode_ns`, `ldpc_iters_max` | Uplink, from the PHY's `PUSCH_PHY` records of the transmissions that carried it: the slowest decode, and the most LDPC iterations. Empty without the `phy` layer |
| `teid` | Its bearer's F1-U TEID: uplink the CU-UP's, downlink the DU's. The CU-UP's records have the same one, so it tells UEs with equal SNs apart |

The status adds `trace_pdus` and `trace_pdus_incomplete`.

**The DU's transmissions** (`src/tbs.rs`, offline only). One row per PUSCH
or PDSCH transmission, for the PRB × slot grid and the HARQ chains:

```bash
ran-collector tbs runs/<run_id>/ran-du/trace.rtr.zst > tbs.csv
```

Each `UL_GRANT` or `DL_GRANT` gives a row with the grant's fields. Its outcome
(`ok`, `t_outcome_ns`; uplink also the CRC's `sinr_cdb`), the `PUSCH_PHY`
decode (`phy_decode_ns`, `ldpc_iters_max`) and the `MAC_SDU`s it carried
(`sdus`, `sdu_bytes`, `lcids`, space-separated) are matched to it by RNTI,
HARQ id and slot. Each goes to the latest grant of its key, because a slot
number repeats every 10.24 s. A downlink row's outcome is the `HARQ_ACK`
k1 slots after its PDSCH.

**To trace-join.** With `TRACE_JOIN_ADDR` set (`host[:port]`, port 55620),
each run's rows also go to [trace-join](../trace-join/README.md) as they are
made, best effort: the DU's PDU rows, and the CU's PDCP records, one row each
(`src/pdcp.rs`, columns `t_ns,t_rx_ns,dir,drb,sn_bits,count,sdu_len,fp,discarded,teid`).
`teid` is the PDU's F1-U TEID, from the CU-UP's bearer records (uplink, the
CU-UP's; downlink, the DU's): with the SN it finds the DU's row of the PDU,
and a ciphered PDU on F1-U.
The lab's compose sets it to the infra host.

## Run

```bash
RAN_NODE=du RAN_METRICS_SOURCE=ws \
RUN_ID=$(uuidgen | tr A-F a-f) \
LOGGING_URL=http://infra-host:8000 \
cargo run --release -p ran-collector
```

| Variable | Default | Meaning |
|---|---|---|
| `RAN_NODE` | `du` | `du` or `cu`: the admin node type, the run folder (`ran-du/` or `ran-cu/`) and `context.ran_node` |
| `RAN_METRICS_SOURCE` | `auto` | `udp`, `ws`, or `auto` (both, lock onto the first to deliver). The lab compose files set `ws` |
| `RAN_METRICS_ADDR` | `0.0.0.0:55555` | UDP bind address |
| `RAN_METRICS_WS` | `127.0.0.1:8001` (du), `127.0.0.1:8011` (cu) | The component's `remote_control`, `host:port` or `ws://` URL |
| `RAN_TRACE_ADDR` | `127.0.0.1:55610` (du), `127.0.0.1:55611` (cu) | Where the OCUDU fork's trace records arrive ([below](#trace-records)); `off` switches the trace tap off |
| `PTP_DEVICE` | — | PHC for `ptp.reliable`, e.g. `/dev/ptp0`; needs the `linux-ptp` build |
| `RUN_ID` | `dev-run` | Experiment id — must match the other roles; ignored under the admin |
| `RUNS_DIR` | `runs` | Base directory; each run writes `<RUNS_DIR>/<run_id>/ran-du/` (or `ran-cu/`) |
| `RAN_RAW_REPORTS` | `1` | Keep every report verbatim in `<run>/ran-<node>/reports.jsonl` |
| `LOGGING_URL` | — | Logging service; omit to write CSV only |
| `RAN_LOGGING` | `1` | `0` stops sending reports to the logging service; the run directory is written as before. Independent of the xApp's `KPM_LOGGING`, so the tap alone feeds the dashboard's radio panel on a deployment with no RIC. The admin's `du` or `cu` node shows it as `logging`: `on`, `off` or `no-url` |
| `ADMIN_URL` | — | Admin control plane; with it, the admin names and scopes the runs |

**Build features**
- `admin` and `ws` are on by default.
- `--no-default-features` builds a UDP-only collector with no websocket
  dependency. CI builds it to keep it that way.
- `linux-ptp` opens the PHC. The image (`deploy/docker/ran.Dockerfile`)
  builds with it.

In the lab one runs as a container beside each component, the lab roles `du`
and `cu`: `deploy/lab/compose.du.yml` and `deploy/lab/compose.cu.yml`.

## Testing without the lab

**Fixtures.** One line per report:

| File | Shape | Provenance |
|---|---|---|
| `testdata/srsran_metrics.jsonl` | ≤ 24.x (`ue_list[].ue_container`, numeric timestamp) | Hand-written. To be replaced by a lab capture. |
| `testdata/srsran_ws_metrics.synthetic.jsonl` | 25.x (`cells[].{cell_metrics,event_list,ue_list}`, ISO timestamp) | **Synthetic**, shaped after the srsRAN docs. To be replaced by a lab capture. |

Pin a real capture whenever the lab's OCUDU version changes. The schema
varies between releases, which is why the parser is lenient and forwards the
whole report.

```bash
bash scripts/ran-fixture.sh <run_id> <version> <udp|ws>               # the DU's
RAN_NODE=cu bash scripts/ran-fixture.sh <run_id> <version> <udp|ws>   # the CU's
```

This copies the run's `reports.jsonl` into `testdata/srsran_<version>.lab.jsonl`
(`.cu.lab.jsonl` from a CU) with a provenance sidecar. `tests/fixtures.rs` checks **every** `testdata/*.jsonl`
without naming it:
- each line parses;
- each report's timestamp is readable;
- some report carries a UE, in a DU capture;
- a `.lab.jsonl` has a sidecar naming its srsRAN version.

The lab procedure is in the deploy manual,
[The DU and CU — metrics taps, E2 and the RIC](../../docs/operations/deploy-manual.md#the-du-and-cu--metrics-taps-e2-and-the-ric).

**Tests.** They replay those fixtures over real sockets:

```bash
cargo test -p ran-collector
```

- `tests/replay.rs`: UDP.
- `tests/ws_replay.rs`: a stub `remote_control` server, plus `auto` against a
  source sending on both transports.
- `tests/admin_ws.rs`: the control plane, including two admin-driven runs
  landing in two directories, under the CU's own folder.
- `tests/fixtures.rs`: every fixture, as above.

**The whole path in containers, with no radio and no OCUDU build.**
`ran/sim/ran_sim.py` (ran-sim) emits the fixture's reports over UDP and the
WebSocket at the same time, re-stamped with the current time:

```bash
make up-ran                       # RAN_SOURCE=auto by default
RAN_SOURCE=ws make up-ran         # pin the transport
make up-ran-admin                 # the same, driven by the admin
pytest tests/e2e/test_ran_local.py -v   # udp, ws and auto, end to end
```

`SIM_MODE=model` makes the per-UE figures take a seeded random walk instead of
cycling the fixture.

**The trace, the same way.** `ran/sim/trace_sim.py` (trace-sim) plays the
fork's exporter on the DU and the CU-UP, and the UE and core packet taps, for
one UE sending DDS frames uplink. Every Nth TB (`SIM_HARQ_FAIL`, 7) fails once.
The DU and CU collectors and [trace-join](../trace-join/README.md) then run as
on a radio:

```bash
make up-ran TRACE=1                    # adds trace-sim, cu-collector, trace-join
pytest tests/e2e/test_ran_trace.py -v  # the joins, frames, windows and logging entries
```

## Scope

**Observe only.** No E2, no RIC, no control. This collector is the deep,
OCUDU-specific source. The standards-aligned [E2 xApp](../xapp/README.md) runs *beside* it,
not instead of it, and both normalise into one RAN data model — see
[ADR-0010](../../docs/architecture/adr/0010-two-ran-sources.md), which
supersedes ADR-0005.

## Admin control plane

With `ADMIN_URL` set, the collector joins the admin service and records only
between `run.start` and `run.stop`. Each run gets its own
`<RUNS_DIR>/<run_id>/ran-du/` (or `ran-cu/`), the leaf it reports to the admin
as `params.out_leaf`.

Reports arriving while idle are counted but not recorded. That count is what
lets the admin tell "the DU (or CU) is sending nothing" (`WF_DU_SILENT`,
`WF_CU_SILENT`) apart from "we are simply not recording".

The client is synchronous `tungstenite`, the same crate the WebSocket metrics
source uses:
- one thread;
- a read timeout so the stop flag is observed;
- bounded channels that drop rather than block, the same shape the telemetry
  recorder already uses.

**No async runtime enters the dependency tree.**

Without `ADMIN_URL`, the collector records immediately under the
environment's `RUN_ID`, exactly as before.
