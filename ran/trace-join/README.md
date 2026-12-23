# trace-join

Follows each packet through the RAN. It joins three sources:

| Source | What it gives |
|---|---|
| The packet taps ([ran/pkt-tap](../pkt-tap/README.md)) | Where the packet crossed an interface: the UE's, F1-U, N3, N6. Each row has its fingerprint `fp` |
| The CU-UP's trace ([ran/trace/format.md](../trace/format.md), `PDCP_UL` and `PDCP_DL`) | When PDCP took the SDU in and let it out, with the same `fp` and the PDCP COUNT |
| The DU's PDU rows ([ran/collector](../collector/README.md#trace-records), `pdus.csv`) | The transport blocks that carried its PDCP PDU, keyed by F1-U TEID and PDCP SN |

How they join:
- the taps and the CU-UP on `fp`;
- the CU-UP and the DU on direction, F1-U TEID and PDCP SN: the closest in
  time, within 10 s, since an SN repeats once it wraps. Each UE counts its own
  SNs, and the TEID names its bearer to both sides, which number UEs each
  their own way. A DU row whose TEID is not known is not joined
  (`du_no_teid`).

The result is each packet's time at every stage it passed, and the delay
between consecutive stages.

![A point cloud's way through the 5G path, its measuring points and each section's delay](../../docs/diagrams/ran-tracing-web.png)

The same delays [compared](../../docs/diagrams/ran-delays.svg), and
[how to draw them](../../tools/README.md) for another run. Both are from the
local testbed, whose radio is simulated: the method, not a 5G network's speed.

It runs in two modes, which give the same rows.

**Live**, on the infra host (compose service `trace-join`, profile `trace`
locally). The sources send their rows as they make them, to UDP 55620, best
effort:

| Source | Rows (`mec_cast_telemetry::rows`, kind) | Set by |
|---|---|---|
| Each packet tap | its `packets.csv` rows (`pkt`) | `TRACE_JOIN_ADDR` |
| The DU's collector | its `pdus.csv` rows (`pdu`) | `TRACE_JOIN_ADDR` |
| The CU's collector | one row per `PDCP_UL` and `PDCP_DL` record (`pdcp`, `ran_collector::pdcp`) | `TRACE_JOIN_ADDR` |

Each datagram names its run, so trace-join joins each run apart. For each it:
- writes `runs/<run_id>/trace-join/` on the infra host as the run goes;
- posts to the logging service one entry per frame and one per second and
  direction (service `mec-cast-ran-trace`, `trace_id` = the run id);
- ends the run after 10 s with no rows, with a summary entry: rows and
  datagrams lost per source, packets, frames, DU rows joined.

A packet is let go 3 s after its newest row (the DU's downlink rows come
0.5 s late), so the first entries appear about 4 s into a run.

| Variable | Default | |
|---|---|---|
| `TRACE_JOIN_LISTEN` | `0.0.0.0:55620` | UDP bind |
| `RUNS_DIR` | `runs` | |
| `LOGGING_URL` | none | Omit to write the run files only |
| `TRACE_UE_SITE` | `ue` | The UE tap's `TRACE_SITE` |
| `ADMIN_URL` | none | The admin service: node `join-<host>-0` |

Under the admin it takes part in every run, as node type `join`. It joins
whatever rows arrive; the run the admin started is the one its status
reports: the sources sending (`params.sources`) and integer counters, among
them `rows_lost`, `with_cu` (packets the CU-UP saw), `with_cu_tap` and
`with_cu_du` (of those, the ones a tap or the DU's rows covered), `tap_no_fp`
(tap rows with no fingerprint) and `tap_by_teid` (of those, the ones joined by
TEID and PDCP SN). The admin
raises `WF_JOIN_ABSENT`, `WF_JOIN_NO_ROWS`, `WF_JOIN_LOSS` and `WF_JOIN_LOW`
from them ([admin service](../../docs/operations/admin-service.md)).

```bash
cargo run --release -p trace-join -- serve
```

**Offline**, from a run's files, after `collect-runs.sh` or on a single host.
It reads `pkt-*/packets.csv`, `ran-du/trace.rtr.zst` (deriving the PDU rows as
the DU's collector does) and `ran-cu/trace.rtr.zst`, prints each segment per
direction, and writes `runs/<run_id>/trace-join/`. `--out` writes elsewhere:
on the infra host that folder is the live mode's.

```bash
cargo run --release -p trace-join -- runs/<run_id>
```

```bash
cargo run --release -p trace-join -- runs/<run_id> --ue-site ue --out /tmp/join
```

On a local DDS run (robotics, 5 000 points at 5 Hz, 30 s), live and offline
gave the same 4 768 packets, 122 frames and 301 windows, row for row; no
datagram was lost.

## Stages

| Stage | Uplink | Downlink |
|---|---|---|
| `app` | The UE application's send stamp (`send_ns`) | The edge's |
| `ue` | Left the UE: the UE tap | Arrived at the UE |
| `du_first` | The DU demultiplexed its first segment | The DU put its first segment in a TB |
| `du_done` | The DU had the whole PDU | (its HARQ-ACK is the row's `t_du_ack`, not a stage: the UE has the packet first) |
| `f1u` | The first F1-U tap to see it | |
| `cu_rx`, `cu_out` | PDCP took it from F1-U; delivered it | PDCP took it from N3; sent it to F1-U |
| `n3`, `n6` | Tap on N3 (GTP-U); tap on N6 or at the edge | |

Uplink runs `app` → `ue` → `du_first` → `du_done` → `f1u` → `cu_rx` →
`cu_out` → `n3` → `n6`. Downlink runs `app` → `n6` → `n3` → `cu_rx` →
`cu_out` → `f1u` → `du_first` → `ue`.

How tap rows become stages:
- a row from the UE's site (`--ue-site`, default `ue`) is `ue`;
- otherwise, `f1u` rows are F1-U, `gtpu` rows are N3, and plain IP is N6;
- each stage keeps its first sighting.

So the lab's four sites and the local testbed's three need no configuration.
A segment joins the stages on either side of it, whichever were seen: with no
F1-U tap, `du_done-cu_rx` replaces `du_done-f1u` and `f1u-cu_rx`.

## Output

| File | One row per |
|---|---|
| `journeys.csv` | Packet: `fp`, direction, frame, `env_seq`, `ip_len`, `t_<stage>`; then `t_du_sched` and `t_du_ack`, DRB, PDCP SN, RNTI, TBs, PRBs, HARQ and RLC retransmissions, lowest MCS, `discarded` (the CU-UP's discard timer), and uplink the PHY's slowest decode and most LDPC iterations (`phy_decode_ns`, `ldpc_iters_max`) |
| `frames.csv` | Application frame (an RTPS sample, `rtps:<writer>:<sn>`, or an RTP frame, `rtp:<ssrc>:<ts>`): its packets, how many the CU-UP and DU covered, their TBs, PRBs and retransmissions, and each stage's first and last sighting |
| `windows.csv` | Second, direction and segment: `n`, p50, p95 and max (nearest rank) |
| `tbs.csv` | Offline, with a DU trace: one row per transmission, as `ran-collector tbs` writes it ([collector README](../collector/README.md)), then `frame` and `env_seq`: the application frames it carried, space-separated, oldest data first. All attempts of a HARQ chain get the frames of the one that got through. Empty for other traffic, and for a TB that never got through |

Packets map to frames as [pkt-tap's "From packets to frames"](../pkt-tap/README.md#from-packets-to-frames)
describes: a datagram's later IP fragments take its first fragment's frame.
A frame closes 1 s after its newest packet. DDS's own samples (builtin
writers: discovery, liveliness) repeat their sequence numbers and are no
frames; their packets keep their rows in `journeys.csv`. Zenoh over TCP has
no frame keys.

## Logging entries

| `context.kind` | One per | `context.norm` metrics |
|---|---|---|
| `frame` | Frame | `frame.<from>-<to>_ns` between consecutive stages' last packets; `frame.network_ns`, the first packet at its first stage after `app` to the last at its last stage; `frame.packets`, `.tbs`, `.prbs`, `.harq_retx`, `.rlc_retx` |
| `window` | Second and direction | `path.<segment>.p50_ns`, `.p95_ns`, `.max_ns`, `.packets` |
| `summary` | Run, at its end | none: counts in `context` |

Frame entries also carry each stage's first and last time
(`context.stages`). The norm rows have `metric`, `value`, `unit` and `t_ns`
(the frame's first sighting, or the window's start).
The logging service's dashboard draws them in its "Path through the RAN"
section (`/api/v1/sessions/<run_id>/path`).

## What it shows, and its limits

- **The frame join is right.** On a local DDS run (5 000 points at 5 Hz),
  145 frames were followed from the UE tap to N6. From the first packet at
  the UE to the last at N6 took p50 173.88 ms. The edge's own `network_ns`
  for the same frames was 174.35 ms.
- **N6 per packet.** The host reassembles a fragmented datagram before
  forwarding it on N6 (connection tracking), so a fragment's `n3-n6` is the
  wait for its datagram's last fragment. Read N6 per frame.
- **Ciphered F1-U.** A tap row with no fingerprint (ciphered or ROHC F1-U)
  joins the CU-UP's record of its F1-U TEID and PDCP SN: the closest in time,
  within 1 s, once that second has passed, since the SN wraps and both
  directions may share a TEID. Offline, a bearer's first TEIDs cover the
  records before its first repeat. With the local testbed's null cipher, a
  run's fingerprints stripped from F1-U and joined so put 4 208 of 4 208
  sightings at the same times; with NEA2, 8 982 of 8 982 F1-U rows with a
  PDCP SN joined. Not covered: two UEs whose bearers share a TEID and an SN
  within the second.
- **Clocks.** Stages on different hosts are only as good as PTP
  ([timing model](../../docs/architecture/timing-model.md)).

[`tools/pkt_join.py`](../../tools/pkt_join.py) joins the taps alone, needs
only Python, and orders the points it finds by their median time.
`trace-join` adds the DU's and CU-UP's stages and frames.

Tested by `cargo test -p trace-join`: an uplink packet through every stage,
a downlink one whose DU row arrives first, a frame's fragments, the windows,
settling, and 12-bit PDCP SNs.
