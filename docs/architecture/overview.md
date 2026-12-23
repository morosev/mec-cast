# mec-cast Platform Architecture

mec-cast is an **experimentation testbed for industrial communication over
private 5G**, built on OCUDU and Open5GS. It runs real workloads across a
real radio network so that design choices can be tested rather than argued.

It is used to investigate large data transmission in industrial systems,
minimal latency for teleoperation, and fast communication between nearby
peers and edge processing. Supporting that: reproducible workloads, RAN-level
observability, transport comparison under identical conditions, controlled
impairment, and PTP-disciplined timing across hosts — **timing is the
instrument that makes the other findings trustworthy, not the purpose.**

Two workload profiles share one telemetry spine:

- **Profile A — robotics (ROS2 + Zenoh or Fast DDS, [ADR-0013](adr/0013-two-middlewares.md)):** LiDAR point clouds from a UE
  (robot compute + 5G modem) across an OCUDU/Open5GS lab network to a MEC
  edge server, optionally G-PCC coded both ways
  ([ADR-0014](adr/0014-gpcc-point-cloud-codec.md)).
- **Profile B — media (WebRTC):** a patched-libwebrtc sender and receiver
  (`clients/webrtc_native/`) through a str0m relay on the edge
  (`edge/media-relay/`), or peer to peer through `edge/signaling/`
  (see [str0m-profile.md](str0m-profile.md),
  [ADR-0015](adr/0015-media-profile-relay.md)).

```
 ROBOT / UE                       5G RAN + CORE (lab)             EDGE (MEC server)
┌─────────────────────┐                                         ┌──────────────────────────┐
│ LiDAR → ROS2 node   │   Uu    ┌────────┐   ┌─────────┐        │ edge node (Zenoh or DDS) │
│  capture_ns stamp   ├─5G modem┤ OCUDU  ├───┤ Open5GS ├─UPF/N6─┤  recv_ns stamp           │
│  G-PCC encode (opt) │ (USRP)  │ DU, CU │   │  core   │        │  process → done_ns stamp │
│  send_ns stamp      │         └───┬────┘   └─────────┘        │  ├─► runs/<id>/samples.csv
│  ROS2 publish       │             │ metrics, DU + CU          │  └─► snapshots → logging │
│                     │                                         │                          │
│  render node        │◄─── mec_cast/result (ADR-0009) ─────────┤  publish_result          │
│  process_done_ns    │     round trip: ONE clock, no PTP       │  → voxel cloud back down │
└─────────┬───────────┘             ▼                           └────────────┬─────────────┘
          │                  du/cu-collectors ───────────────────────────────┤
          │                                                                  ▼
          │        PTP, management/backhaul LAN — NOT the 5G user      logging service
          └──────  plane. Every host on the SAME grandmaster           (FastAPI+Postgres)
```

## Repository layout

Organised by **deployment location**, not by technology — the top level
mirrors where code runs in the testbed.

```
clients/          Client components (run on the UE)
  webrtc_native/    Node + C++ addon over the prebuilt libwebrtc fork
edge/             MEC server components
  media-relay/      str0m WHIP/WHEP relay, its own Cargo workspace
  signaling/        WebSocket signaling server (Node), peer-to-peer calls
ros2/             Single colcon workspace (see exception below)
  src/mec_cast_msgs/          shared TimingEnvelope + CloudWithTelemetry
  src/mec_cast_lidar_client/  ROS2 client node — runs on the UE
  src/mec_cast_edge/          Zenoh ingest layer — runs on the edge
  src/mec_cast_render/        draws the edge's result — runs on the UE
  src/mec_cast_admin_client/  control-plane WebSocket client — all nodes
  src/mec_cast_codec/         G-PCC encode and decode
  src/mec_cast_ue/            the UE agent: N lidar + M render in one process
telemetry/        Shared Rust crate + PyO3 bindings — the spine
ran/collector/    the DU and CU metrics tap (OCUDU JSON) and their trace records
ran/pkt-tap/      records each IP packet at one interface: UE, F1-U, N3, N6
ran/trace-join/   joins taps, DU and CU into each packet's path (ADR-0016)
ran/trace/        the trace record format and packet fingerprint, with vectors
ran/xapp/         E2 xApp: KPM monitoring + RC control (ADR-0010, ADR-0011)
ran/py/           the RAN data model: normalisers shared by the xApp and tools
ran/schema/       metric catalogue + the vectors both normalisers test against
ran/sim/          ran-sim: a DU's metrics and an E2 feed, without a RAN;
                  trace-sim: the exporter's and the taps' records
services/logging/ Logging service (submodule)
services/admin/   Admin service: run orchestration (in-repo)
third_party/      Vendored forks, excluded from workspace + build contexts
  webrtc/src        forked libwebrtc (submodule) + gclient glue
  str0m             forked str0m (submodule) — sans-IO WebRTC library
  mpeg-pcc-tmc13    forked G-PCC codec (submodule)
  ocudu             forked OCUDU (submodule) — the DU and CU, with the trace exporter
deploy/           Dockerfiles, compose topologies, lab roles, PTP configs
tests/            Cross-component e2e; legacy shell harness
scripts/          bootstrap, release, experiment runner
docs/             This tree
```

**Why `ros2/` is one workspace even though it spans client and edge:**
splitting it would require `colcon build --base-paths …` across three
locations and fights rosdep, ament resource indexing, and every ROS
tutorial a new collaborator will read. The packages are *named* by role;
which one runs where is a launch and container concern, expressed in
`deploy/lab/compose.{ue,edge}.yml`. One documented exception beats a
clever layout that breaks default tooling.

## The telemetry spine (`telemetry/`)

Rust crate `mec-cast-telemetry`. Everything depends on it; it depends on
nothing else in the repo.

- **TimingEnvelope** — fixed 64-byte little-endian wire contract
  (`capture_ns, send_ns, recv_ns, process_done_ns, seq, modality,
  trace_id`). Rides as a ROS message field today (`mec_cast_msgs`), as a
  Zenoh attachment or str0m RTP header extension later.
- **DelayStats** — Welford mean/stddev (jitter is emitted), exact
  percentiles over a sliding window (no estimator error under multimodal
  5G/HARQ latency).
- **Clocks** — `RealtimeClock` (the shared time base), `MonotonicClock`,
  `MockClock` for tests, `PhcClock` (`/dev/ptpN`, feature `linux-ptp`).
- **PtpMonitor** — every snapshot carries `{offset_ns, reliable}` so
  analysis filters windows by clock health after the fact. Same-host runs
  honestly report `reliable: false`.
- **Recorder** — the async pipeline: hot-path `try_record()` into a bounded
  lock-free SPSC ring (never blocks, drops are counted), a writer thread
  (per-sample CSV + per-metric stats), an uploader thread (2 s snapshot
  batches to the logging service). Invariant: `written + dropped == pushed`.
- **PyO3 bindings** (`telemetry/python/`) — the Python ROS nodes use the
  same stats engine; there is exactly one implementation.
- **C ABI** (`telemetry/src/ffi.rs`, `telemetry/include/`) — the legacy
  WebRTC C++ addon links the crate as a `staticlib` and records one sample
  per rendered frame, so Profile B lands in the same CSV schema and logging
  service. It runs *alongside* the addon's in-process `DelayMeasurement`,
  which still backs the interactive `delay report` output.

Derived metrics per sample: `network = recv − send`,
`e2e = process_done − capture`, `processing = process_done − recv`,
`sender = send − capture`. Nodes that code also record `encode_ns` and
`decode_ns`; which delay each falls in:
[codec times](timing-model.md#codec-times).

## Data routing

| Data | Destination | Why |
|---|---|---|
| Per-frame samples | `runs/<run_id>/<site>/samples.csv` | firehose; analyzed with pandas; Parquet later |
| 2 s aggregated snapshots | logging service (`service=mec-cast-{pub,edge,render,media}`) | queryable in Postgres (`context` JSONB) |
| RAN KPIs | `runs/<run_id>/ran-du/` and `ran-cu/` (JSON taps) and `ran-kpm/` (E2 xApp): `kpi.csv` normalised, raw reports beside it | joined to per-frame latency by time (`tools/ran_join.py`) |
| RAN KPIs, live | logging service (`service=mec-cast-ran` / `mec-cast-ran-kpm`, `context.kpi` raw + `context.norm`) | joined to app latency by `trace_id` |
| Packet trace | on each host, `pkt-<site>/packets.csv`, `ran-du/` and `ran-cu/trace.rtr.zst`, `ran-du/pdus.csv`; joined on the infra host, `trace-join/` | every packet's stages, slots and PRBs (ADR-0016) |
| Packet trace, live | logging service (`service=mec-cast-ran-trace`, `context.norm`) | per-frame and per-second path delays in the dashboard |
| RAN control | `ran-kpm/control.csv` + logging `context.control` | every action and its outcome, on the measurement clock (ADR-0011) |

`trace_id = RUN_ID` (one UUID per experiment run) joins everything across
publisher, edge, and RAN.

## Control plane

Data flows UE → edge and everything reports to the logging service. Run
*lifecycle* is a separate concern, and since ADR-0007 it has its own path:
`mec-cast-admin` on the infra host, speaking JSON over WebSocket to every node.

```
              ┌──────────── mec-cast-admin (infra, :8099) ───────────┐
              │  run table · state machine · workflow diagnostics    │
              └───▲──────────────────▲───────────────────────▲───────┘
                  │ ws               │ ws                    │ ws
            lidar-client          edge node          du/cu-collectors
               (UE)               (edge)                 (DU, CU)
```

Nodes subscribe on startup and retry every 30 s, so start order does not
matter. The control plane sits on the management LAN, never on the link under
measurement — the same reasoning that keeps PTP off the user plane (ADR-0003).

A node with no `ADMIN_URL` records under the environment's `RUN_ID` exactly as
before. The admin is additive.

## Clock synchronization

Cross-machine one-way metrics are only meaningful with synchronized clocks:

- **Lab testbed:** every measuring host — UE-compute, edge, and the O-DU
  host — disciplined against **one grandmaster** on the
  **management/backhaul LAN**. `ptp4l` feeds the NIC clock; `phc2sys` or
  chrony with a PHC refclock feeds `CLOCK_REALTIME` from it, and a VM guest
  may take its PHC from `ptp_kvm` instead. The mechanism is per host and does
  not matter; **the shared grandmaster is the invariant**, and it is the one
  thing no per-host check can confirm — see
  [timing-model.md](timing-model.md). The 5G user plane cannot carry sync —
  the lab's 5G system has no 5G-TSN bridge (DS-TT/NW-TT).
- **Local dev (containers on one host):** all containers share the kernel
  clock, so deltas are valid; `ptp.reliable=false` is recorded honestly.
- Analysis must gate on the recorded `ptp` field, not assume.

## RAN observability

The RAN runs OCUDU, the successor of srsRAN Project, with the O-RAN
functional split — **O-CU**
(RRC / PDCP) and **O-DU** (RLC / MAC / upper PHY). The MAC scheduler lives
in the O-DU, and it is the scheduler that decides when this UE may
transmit — which is why its KPIs are the ones worth correlating against
application latency. The radio is a USRP driven over UHD, not a 7.2
fronthaul O-RU.

- **Phase RAN-1 (implemented):** `ran/collector` reads OCUDU's JSON
  metrics from the `remote_control` WebSocket, or the UDP push of srsRAN
  releases up to 24.x — chosen by `RAN_METRICS_SOURCE=udp|ws|auto`. It stamps
  arrivals, keeps the report's own timestamp, and forwards KPI objects
  leniently (schema drift-proof) to the logging service. One runs beside each
  of OCUDU's DU and CU (`RAN_NODE=du|cu`), each with its own run folder.
  Replayable offline from `ran/collector/testdata/`, and runnable locally
  against `ran-sim` (`make up-ran`).
- **One RAN data model ([ran/schema](../../ran/schema/metrics.md)):** both
  sources normalise into the same rows — canonical metric names and units,
  `source,gnb_ts_ns,recv_ns,cell,ue,metric,value,unit` — in
  `runs/<run_id>/ran-du/kpi.csv` (`ran-cu/` for the CU) and
  `runs/<run_id>/ran-kpm/kpi.csv`, with the raw
  reports kept beside them.
  A Rust and a Python normaliser are held together by `vectors.json`;
  `tools/ran_join.py` joins either source to the per-frame latency.
- **Phase RAN-2 (verified on the local 5G testbed, not yet in the lab, [ADR-0010](adr/0010-two-ran-sources.md)):**
  an E2 xApp (`ran/xapp`) on the O-RAN SC near-RT RIC, *beside* the tap — a
  RIC-agnostic core of capabilities over an `E2Port`, with an `osc` adapter
  inside the RIC's xApp runner and a `sim` adapter against `ran-sim`. It
  reports E2SM-KPM as `service=mec-cast-ran-kpm`; the admin compares its UE
  throughput with the tap's (`WF_RAN_SOURCES_DISAGREE`).
- **Phase RAN-3 (verified on the local 5G testbed, not yet in the lab, [ADR-0011](adr/0011-run-scoped-ran-control.md)):**
  E2SM-RC slice-level PRB quota as a run's `ran_policy` — scoped to the run,
  every action recorded in `ran-kpm/control.csv`, always reverted.
- **Packet-level tracing (working on the local 5G testbed, not yet run in the
  lab, [ADR-0016](adr/0016-packet-level-ran-tracing.md)):** the metrics above
  say how the radio was; tracing says where one packet waited. Packet taps
  (`ran/pkt-tap`) see it at the UE, F1-U, N3 and N6; an exporter in our OCUDU
  fork reports its transport blocks in the DU and its PDCP step in the CU;
  `ran/trace-join` joins them per packet and per frame. The segments and their
  clocks: [timing model](timing-model.md#stamps-along-the-ran-path).

  ![A point cloud's way through the 5G path, its measuring points and each section's delay](../diagrams/ran-tracing-web.png)

## Local development topology (no hardware)

Everything ROS runs in containers (`deploy/docker/ros.Dockerfile`; the development
hosts, macOS and WSL Ubuntu, are not ROS2 target platforms):

```
zenoh-router | dds-discovery ◄── publisher (+ netem sidecar: delay/jitter/loss) ──► edge
                          │                                          │
                          └────────── logging service ◄──────────────┘
```

- The netem sidecar shares the publisher's network namespace — impairing
  its egress models the 5G uplink leg without touching host networking.
- Test vectors are deterministic seeded synthetic clouds
  (`mec_cast_lidar_client`: seed, num_points, rate_hz, pattern) so runs
  are reproducible and payload size is a controlled experiment variable.
  Ten patterns voxel-compress between 1.4x and 23.5x, so the shape also
  selects how much the return path carries; an eleventh, `dataset`, replays a
  recorded LiDAR dataset.
- Test tiers: `cargo test --workspace` (pure logic) → in-container
  `colcon test` (node logic over the active RMW) → host `pytest tests/e2e`
  (full topology + netem + logging assertions).

## Profile independence

`ros2/*`, `edge/media-relay`, `clients/webrtc_native` and the `ran/` crates depend on
`telemetry/`; profiles never import each other. Shared artifacts are only:
the envelope wire format, the CSV schema, and the logging `context` shape.
Runs from both profiles land in the same Postgres and the same notebooks,
distinguished by `service` and `modality`.

Vendored third-party forks live under `third_party/` (`webrtc/src`,
`str0m`, `mpeg-pcc-tmc13`, `ocudu`) and are excluded from the root Cargo workspace;
only the codec and str0m enter docker build contexts. The clients use
libwebrtc prebuilt, from the fork's GitHub releases.
