# trace-join

Follows each packet through the RAN. It joins three sources:

| Source | What it gives |
|---|---|
| The packet taps ([ran/pkt-tap](../pkt-tap/README.md)) | Where the packet crossed an interface: the UE's, F1-U, N3, N6. Each row has its fingerprint `fp` |
| The CU-UP's trace ([ran/trace/format.md](../trace/format.md), `PDCP_UL` and `PDCP_DL`) | When PDCP took the SDU in and let it out, with the same `fp` and the PDCP COUNT |
| The DU's PDU rows ([ran/collector](../collector/README.md#trace-records), `pdus.csv`) | The transport blocks that carried its PDCP PDU, keyed by DRB and PDCP SN |

How they join:
- the taps and the CU-UP on `fp`;
- the CU-UP and the DU on direction, DRB and PDCP SN.

The result is each packet's time at every stage it passed, and the delay
between consecutive stages.

```bash
cargo run --release -p trace-join -- runs/<run_id>             # after collect-runs.sh, or on a single host
cargo run --release -p trace-join -- runs/<run_id> --ue-site ue
```

It reads `pkt-*/packets.csv`, `ran-du/trace.rtr` (deriving the PDU rows as
the DU's collector does) and `ran-cu/trace.rtr`, prints each segment per
direction, and writes `runs/<run_id>/trace-join/`. This is the offline mode.
The live mode will run on the infra host and post the same windows to the
logging service; it is not built yet.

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
| `journeys.csv` | Packet: `fp`, direction, frame, `env_seq`, `ip_len`, `t_<stage>`; then `t_du_sched` and `t_du_ack`, DRB, PDCP SN, RNTI, TBs, PRBs, HARQ and RLC retransmissions, lowest MCS, and `discarded` (the CU-UP's discard timer) |
| `frames.csv` | Application frame (an RTPS sample, `rtps:<writer>:<sn>`, or an RTP frame, `rtp:<ssrc>:<ts>`): its packets, how many the CU-UP and DU covered, their TBs, PRBs and retransmissions, and each stage's first and last sighting |
| `windows.csv` | Second, direction and segment: `n`, p50, p95 and max (nearest rank) |

Packets map to frames as [pkt-tap's "From packets to frames"](../pkt-tap/README.md#from-packets-to-frames)
describes: a datagram's later IP fragments take its first fragment's frame.
Zenoh over TCP has no frame keys.

## What it shows, and its limits

- **The frame join is right.** On a local DDS run (5 000 points at 5 Hz),
  145 frames were followed from the UE tap to N6. From the first packet at
  the UE to the last at N6 took p50 173.88 ms. The edge's own `network_ns`
  for the same frames was 174.35 ms.
- **N6 per packet.** The host reassembles a fragmented datagram before
  forwarding it on N6 (connection tracking), so a fragment's `n3-n6` is the
  wait for its datagram's last fragment. Read N6 per frame.
- **Ciphered F1-U.** A tap row with no fingerprint (ciphered or ROHC F1-U) is
  counted, not joined. Its `teid` and `pdcp_sn` could join it to the CU-UP's
  record; that is not done yet.
- **Clocks.** Stages on different hosts are only as good as PTP
  ([timing model](../../docs/architecture/timing-model.md)).

[`tools/pkt_join.py`](../../tools/pkt_join.py) joins the taps alone, needs
only Python, and orders the points it finds by their median time.
`trace-join` adds the DU's and CU-UP's stages and frames.

Tested by `cargo test -p trace-join`: an uplink packet through every stage,
a downlink one whose DU row arrives first, a frame's fragments, the windows,
settling, and 12-bit PDCP SNs.
