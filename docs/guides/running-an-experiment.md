# Running an experiment

## Locally (no radio hardware)

```bash
make up-logging          # logging service + postgres, once
bash scripts/run-experiment.sh -d 60 -n 30000 -r 10 -l 20ms -t "baseline"
```

Options: `-d` duration s, `-n` points/cloud, `-r` rate Hz, `-l` netem delay,
`-j` jitter, `-L` loss, `-s` seed, `-t` free-text tag.

Each run produces `runs/<run_id>/`:

| Path | Contents |
|---|---|
| `run.json` | Full configuration + git SHAs of repo and submodules |
| `pub-<i>/samples.csv` | Per-frame samples, sender side — one directory per lidar instance |
| `edge-0/samples.csv` | Per-frame samples, receiver side |
| `ran-du/samples.csv` | One row per DU metrics report: arrival and the report's own stamp (`network_ns` = metrics lag). `ran-cu/` holds the same three files for the CU. Single-instance, no suffix |
| `ran-du/reports.jsonl` | Every DU report verbatim — the RAN KPIs themselves. `scripts/ran-fixture.sh` turns it into a test fixture |
| `ran-du/kpi.csv` | The same reports normalised: one row per metric, canonical names and units ([ran/schema](../../ran/schema/metrics.md)) |
| `ran-du/trace.rtr.zst` | The OCUDU fork's per-packet trace records, as they arrived, zstd-compressed ([ran/trace/format.md](../../ran/trace/format.md)); `ran-cu/trace.rtr.zst` holds the CU-UP's. Only with the fork's exporter on |
| `ran-du/pdus.csv` | One row per PDCP PDU through the DU, rebuilt from the trace: its TBs, PRBs, HARQ and RLC retransmissions, and when it was scheduled and done ([ran/collector](../../ran/collector/README.md#trace-records)) |
| `pkt-<site>/packets.csv` | One row per IP packet a packet tap saw ([ran/pkt-tap](../../ran/pkt-tap/README.md)) |
| `trace-join/` | Each packet's path through the RAN, its frames and per-second segment percentiles: written by [trace-join](../../ran/trace-join/README.md): live on the infra host as the run goes, or offline from the files above |
| `ran-kpm/` | The E2 xApp's run: `kpi.csv` (same schema, `source=kpm`), `indications.jsonl`, `control.csv` (ADR-0011) |
| `render-<j>/samples.csv` | Per-frame samples, renderer side (site 2) — only with the return path on |
| `render-<j>/session.rrd` | Replayable Rerun recording — only with `RENDER_SINK=rerun` |

**These CSVs are the source of truth for analysis.** The same run also reaches
PostgreSQL through the logging service, but as one aggregate row per two-second
window rather than per frame — good for watching a run and comparing many, and
structurally unable to answer a session-wide percentile, because percentiles do
not compose across windows. Which store answers what:
[admin-manual.md](../operations/admin-manual.md#where-the-data-lives).

Directory leaves are instance-suffixed (`pub-0`, `pub-1`, …) since the
multi-instance model: a UE can host several lidar and render instances in one
process (`LIDAR_INSTANCES` / `RENDER_INSTANCES`), and every instance keeps its
own directory and its own instance-suffixed logging identity
(`mec-cast-pub-0`, …). A single-instance run simply has the `-0` directories.
When several lidars publish, the edge's CSV holds their interleaved streams —
its `seq` column mixes the senders, so per-instance analysis reads the
per-instance `pub-<i>` files.

The renderer's rows are the odd ones out, and usefully so: its `e2e_ns` is a
**round trip**, stamped at capture and at display on the same host, so it is
the one latency figure here that does not depend on PTP discipline. See
[ADR-0009](../architecture/adr/0009-render-return-path.md).

`run.json` is the reproducibility artifact. It records the workload, the
impairment, the transport, and the exact code state — including whether the
tree was dirty. A number without a `run.json` beside it cannot be defended.

## Choosing an impairment the link can carry

Packet loss does not cost you a few frames in proportion to the loss rate. It
collapses throughput, and the frames go missing at the *publisher*, before the
network is even involved.

Zenoh runs over **TCP** (`tcp/…:7448`). The `udp ?rel=1` link the router
also listens on cannot relay on this Zenoh build and waits for a fix; QUIC
(`:7449`) is opt-in. See
[router-config.json5](../../deploy/docker/zenoh/router-config.json5) and the
2026-09-23 amendment of
[ADR-0006](../architecture/adr/0006-reliable-udp-transport.md). On TCP, loss
drives congestion control, which lowers the sending rate; the publisher's
`KEEP_LAST(10)` queue then drops the backlog before it ever reaches the wire.

The figures below were measured over TCP, whose self-limit follows the Mathis
bound:

```
bandwidth ≈ MSS / (RTT × √loss)     ≈ 1448 / (2·delay × √p)
```

At 25 ms delay and 0.4% loss that is about **0.44 MB/s**, against 3.4 MB/s
offered by a 30,000-point cloud at 10 Hz — roughly 8× over. **That formula
models TCP specifically and is not a property of the link**: nothing caps
bandwidth in the compose topology, and the same workload runs loss-free once
the impairment is removed. Treat it as an order-of-magnitude warning about
over-subscription, not as a capacity figure for the transport now in use.

Measured on the dev box, same code and same run each time:

| Points | netem | Edge frames | Loss | network p50 |
|---|---|---|---|---|
| 30,000 | none | 481 / 481 | 0% | — |
| 30,000 | 25 ms delay only | 479 / 479 | 0% | 27.6 ms |
| 30,000 | 25 ms + 0.4% loss | 47 / 2,329 | **98%** | 363 ms |
| 3,000 | 25 ms + 0.4% loss | 481 / 481 | 0% | 32.2 ms |

Delay alone is harmless — the third row is the only one that loses frames, and
the fourth shows the same impairment is fine once the workload fits. So when a
run comes back with a huge `missing` count and inflated `network_ns`, suspect
the offered load against the impaired capacity before suspecting the pipeline.

There is a second ceiling that has nothing to do with the network. Unimpaired,
delivered throughput tracks offered exactly up to **~17 MB/s** (150,000 points
at 10 Hz) and decouples above it — 200,000 and 1,000,000-point workloads both
land in the same ~17–19 MB/s band. That is the Python pipeline —
serialisation, `PointCloud2` construction, the edge's per-frame numpy pass —
not the link, and no transport or impairment setting moves it. Measure it on
each host before attributing a large-payload result to the network.

`run-experiment.sh` prints a warning when the workload exceeds this estimate.
It does not refuse: measuring an over-capacity link is a legitimate experiment,
as long as that is what you meant to do.

The default is **5,000 points**, which fits. Measured at the default
impairment (20 ms delay, 5 ms jitter, 0.5% loss): 94% of published frames
reach the edge and 100% of the edge's replies reach the renderer, at 0.60 MB/s
offered. It was 30,000 until it was clear that nobody wants congestion
collapse by accident — that workload delivered **1.9%**, and every first run
looked like broken software rather than a saturated link.

Ask for 30,000 explicitly (`-n 30000`) when collapse is the thing being
studied. Note that even at 5,000 the tail is not flat: p50 network delay
measured 56 ms against a p99 of 849 ms, because 0.5% loss with retransmission
still queues. Drop the loss (`-L 0%`) for a clean latency floor.

## Reading results

Per-frame CSV columns: `seq, modality, kind, site, capture_ns, send_ns,
recv_ns, process_done_ns, payload_bytes, aux_ns` plus the derived
`network_ns, e2e_ns, processing_ns, sender_ns`, then `encode_ns, decode_ns`:
this node's codec time for the frame, empty when it did not code
([timing model](../architecture/timing-model.md#codec-times)).

The recorder **appends**, so restarting a component without changing `RUN_ID`
adds to the same file rather than replacing it — the earlier frames exist
nowhere else, since the logging service only ever receives aggregates. The
cost of keeping them is that one file may hold more than one incarnation, and
`seq` restarts at 0 each time a recorder starts. Sort by `capture_ns` rather
than `seq` when a file spans a restart, and treat a `seq` that goes backwards
as the boundary.

Aggregated snapshots (1–2 s cadence) go to the logging service, joined by
`trace_id = run_id`:

```bash
curl -sG http://localhost:8000/api/v1/logs \
  --data-urlencode "trace_id=$RUN_ID" | jq '.items[0].context.metrics'
```

Postgres keeps `context` as JSONB, so metrics are directly queryable:

```sql
SELECT timestamp,
       (context->'metrics'->'network'->>'p99_ns')::bigint / 1e6 AS p99_ms
FROM log_entries
WHERE trace_id = '<run_id>' AND service = 'mec-cast-edge'
ORDER BY timestamp;
```

## Before trusting cross-host numbers

```bash
bash deploy/lab/ptp/verify-ptp.sh     # on BOTH endpoints
```

Every snapshot also carries `context.ptp.reliable`. If it is `false`, the
one-way metrics (network, glass-to-glass, sender/receiver split) measure
clock offset as much as latency. Local-only metrics (encode, decode, jitter
buffer, processing) stay valid regardless. See
[ADR-0003](../architecture/adr/0003-ptp-on-management-lan.md).

## Parameter sweeps

The payload/rate knobs are the primary experimental variables:

```bash
for n in 5000 10000 30000 60000 120000; do
  bash scripts/run-experiment.sh -d 60 -n "$n" -t "sweep-points-$n"
done
```

Keep the seed fixed across a sweep so cloud contents are identical and only
the size varies.

The middleware and the point-cloud codec are factors too, set for the whole
deployment by environment ([middleware](../architecture/middleware.md),
[ADR-0014](../architecture/adr/0014-gpcc-point-cloud-codec.md)). `run.json`
records both, so runs on different settings stay apart:

```bash
MIDDLEWARE=dds MIDDLEWARE_LINK=udp bash scripts/run-experiment.sh -d 60 -t "dds-udp"
```

```bash
CODEC=gpcc CODEC_PRECISION_M=0.01 bash scripts/run-experiment.sh -d 60 -t "gpcc-1cm"
```

With the admin service, `codec` and `codec_precision_m` are run parameters
instead, chosen on the run form.
