# mec-cast

[![mec-cast system overview](docs/diagrams/system-hero-web.png)](docs/diagrams/system-hero.png)

<sub>Click for the full-resolution version. Source:
[`system-hero.html`](docs/diagrams/system-hero.html)</sub>

An **experimentation testbed for industrial communication over private 5G**,
built on OCUDU (the successor of srsRAN Project) and Open5GS. It exists to run real workloads across a real
radio network and study how they behave — so that design choices can be
tested rather than argued.

What it is used to investigate:

- **Large data transmission in industrial systems** — how bulk sensor
  payloads behave on a constrained uplink, and what makes them behave better
- **Minimal latency for teleoperation** — where the delay actually accrues,
  and which part of the stack is worth changing
- **Fast communication between nearby peers and edge processing** — what the
  edge can offload from a machine that cannot carry the compute itself

To answer those questions the testbed provides reproducible workloads,
RAN-level observability, transport comparison under identical conditions,
controlled impairment, and PTP-disciplined timing across hosts. **The
timestamping is one instrument, not the purpose** — it is what makes the
other answers trustworthy.

Two workload profiles share one Rust telemetry spine:

- **Profile A — robotics:** ROS2 LiDAR point clouds over Zenoh or Fast DDS,
  from a UE (robot compute + 5G modem) across an srsRAN/Open5GS lab network
  to a MEC edge server, plus a tap on the srsRAN O-DU MAC scheduler.
- **Profile B — media:** WebRTC video for teleoperation, from a sender on
  one UE through a [str0m relay](docs/architecture/str0m-profile.md) on the
  edge to a receiver on another, on a patched libwebrtc that stamps every
  packet; Linux and macOS clients.

More detail: [architecture overview and lab deployment](docs/diagrams/README.md)
(rendered inline), or the two detailed dataflow diagrams —
[measurement lifecycle](docs/diagrams/dataflow-measurement-lifecycle.png) and
[runtime topology](docs/diagrams/dataflow-runtime-topology.png).

## Where the delay accrues

[![A point cloud's way through the 5G path: the measuring points and each section's delay](docs/diagrams/ran-tracing-web.png)](docs/diagrams/ran-tracing.png)

Packet tracing follows every packet of a point cloud or video frame from the
UE through the DU, the CU and the core to the edge, and back. It gives the
delay of each section, and the radio slots and PRBs each packet used
([trace-join](ran/trace-join/README.md),
[ADR-0016](docs/architecture/adr/0016-packet-level-ran-tracing.md)). The same
delays [compared on one scale](docs/diagrams/ran-delays.svg).

The numbers are from the local testbed, with a simulated radio and everything
on one machine: they show the method, not the speed of a real 5G network.

## Features

**Workloads**

- Synthetic LiDAR point clouds, seeded and reproducible frame for frame: ten
  shapes from a 16-beam room sweep to noise, with the point count and rate as
  the sweep knobs ([running an experiment](docs/guides/running-an-experiment.md)).
- Recorded LiDAR datasets, converted once and replayed frame by frame as the
  same workload ([datasets](datasets/README.md)).
- Several LiDAR and renderer instances in one UE process
  (`LIDAR_INSTANCES`, `RENDER_INSTANCES`).
- A return path: the edge sends its processed result back to a renderer on
  the UE, which measures a round trip on one clock, independent of PTP
  ([ADR-0009](docs/architecture/adr/0009-render-return-path.md)). It draws
  in a rerun viewer, republishes for RViz2, or draws nothing.

**Transport and coding**

- Two ROS middlewares, chosen at deployment: Zenoh over TCP or QUIC, and
  Fast DDS over UDP or TCP through a Discovery Server, both as a star on the
  edge ([ADR-0013](docs/architecture/adr/0013-two-middlewares.md),
  [middleware](docs/architecture/middleware.md)).
- G-PCC point-cloud coding both ways, per run: the uplink at 1 mm or 1 cm,
  the edge's result losslessly, through our fork of MPEG's reference codec
  ([ADR-0014](docs/architecture/adr/0014-gpcc-point-cloud-codec.md)).
- Reliable or best-effort QoS, and network impairment (delay, jitter, loss)
  with a netem sidecar where there is no radio.

**Measurement**

- A 64-byte timing envelope on every frame: capture, send, receive and
  processed stamps on the PTP-disciplined clock, and a run id that joins
  every record ([timing model](docs/architecture/timing-model.md)).
- Encoding and decoding times per frame on every node that codes, for G-PCC
  and for video, shown apart from the rest in the dashboard
  ([codec times](docs/architecture/timing-model.md#codec-times)).
- A per-frame CSV on every node, and exact windowed percentiles in 2 s
  snapshots to PostgreSQL through the logging service, with a dashboard
  ([logging service](docs/operations/logging-submodule.md)).
- Clock health per node (`ptp.reliable`), and the clock offset between nodes
  checked before a run.
- One Rust telemetry core for every component: Python (PyO3) and C ABI.

**RAN observability and control**

- OCUDU's DU and CU metrics (scheduler, MAC, RLC, PHY; PDCP, NGAP, RRC)
  through a JSON tap beside each, normalised to one data model
  ([RAN data model](ran/schema/metrics.md)).
- Every packet traced through the DU and the CU to the core: which transport
  blocks, slots and PRBs carried it, its retransmissions, and each section's
  delay, live per frame and in the run's files
  ([ADR-0016](docs/architecture/adr/0016-packet-level-ran-tracing.md)).
- An E2 xApp on the near-RT RIC, on the O-RAN SC RIC or FlexRIC: KPM
  monitoring, and a PRB quota through RC that is scoped to a run, recorded
  and always reverted ([ADR-0011](docs/architecture/adr/0011-run-scoped-ran-control.md),
  [ADR-0012](docs/architecture/adr/0012-two-near-rt-rics.md)).
- RAN metrics joined to application latency per frame
  ([`tools/ran_join.py`](tools/README.md)), and drawn in the dashboard's radio panel.

**Run control**

- An admin service and page: runs created, started and stopped for the
  fleet, one active run per zone, every run's settings and participants in
  `runs/<run_id>/run.json`
  ([admin service](docs/operations/admin-service.md),
  [admin manual](docs/operations/admin-manual.md)).
- Zones (a DU, its UEs and its edge) declared in a topology file, so
  several groups measure independently.
- Checks on the deployment before and during a run: middleware or codec
  mismatches, clock offset, version skew, a renderer on another host than
  its LiDAR, and more.

**Deployment**

- One laptop with Docker; one host with a software 5G link (OCUDU, srsUE and
  Open5GS over ZMQ, [local 5G](docs/guides/local-5g-ocudu.md)); or the lab:
  UE, DU, CU, edge and infra hosts, deployed by `deploy/lab/deploy.sh`
  ([deploy manual](docs/operations/deploy-manual.md),
  [lab topology](docs/operations/lab-topology.md)).
- Container images per commit in GHCR, and versioned releases; every node
  reports the commit it runs.

## Quick start

```bash
bash scripts/bootstrap-dev.sh   # rust, venv, wheel, submodules
make test                       # fast tests, no docker
make test-all                   # adds containers + full netem e2e
```

```bash
bash scripts/run-experiment.sh -d 60 -n 30000 -t "baseline"
```

Run `make help` for all targets.

## Components

| # | Component | Location |
|---|---|---|
| 1 | **Client components** (UE side) | [`clients/`](clients/README.md) |
| 1.i | ROS2 lidar client node | [`ros2/src/mec_cast_lidar_client/`](ros2/README.md) |
| 1.ii | WebRTC native client | [`clients/webrtc_native/`](clients/webrtc_native/README.md) |
| 1.iii | ROS2 render node — draws the edge's result, measures the round trip | [`ros2/src/mec_cast_render/`](ros2/README.md) |
| 2 | **MEC server components** | [`edge/`](edge/README.md) |
| 2.i | ROS2 ingest layer (Zenoh or Fast DDS) | [`ros2/src/mec_cast_edge/`](ros2/README.md) |
| 2.ii | Media relay (str0m) | [`edge/media-relay/`](edge/README.md#media-relay) |
| 3 | **Telemetry** — the shared spine | [`telemetry/`](telemetry/README.md) |
| 4 | **Logging service** (submodule) | [`services/logging/`](docs/operations/logging-submodule.md) |
| 4.i | **Admin service** — run orchestration (in-repo) | [`services/admin/`](docs/operations/admin-service.md) |
| 5 | **Third-party, extended** | [`third_party/`](third_party/README.md) — [webrtc](docs/guides/building-libwebrtc.md), [str0m](docs/architecture/str0m-profile.md), [G-PCC codec](docs/architecture/adr/0014-gpcc-point-cloud-codec.md), [OCUDU](third_party/README.md#ocudu) |
| — | RAN metrics tap (OCUDU's JSON) and trace records, DU and CU | [`ran/collector/`](ran/collector/README.md) |
| — | Packet tap — each IP packet at one interface | [`ran/pkt-tap/`](ran/pkt-tap/README.md) |
| — | trace-join — each packet's path through the RAN | [`ran/trace-join/`](ran/trace-join/README.md) |
| — | E2 xApp — KPM + RC on the near-RT RIC | [`ran/xapp/`](ran/xapp/README.md) |
| — | RAN data model | [`ran/schema/`](ran/schema/metrics.md) |
| — | Deployment | [`deploy/`](deploy/README.md) |

The top level is organised by **deployment location**, so the tree mirrors
where code runs in the testbed. `ros2/` is one deliberate exception: it is a
single colcon workspace spanning client and edge, because splitting it
fights rosdep and ament for cosmetic gain.

## Build system

Five toolchains (cargo, maturin, npm, colcon, gn+ninja) — no single build
tool owns them. The [`Makefile`](Makefile) is a thin façade that only
*delegates*; build logic stays in each component's native tool, and CI calls
the same targets so local and CI cannot drift.

`make build-libwebrtc` is opt-in: ~20 GB and hours, never in CI.

## Documentation

[`docs/`](docs/README.md) holds cross-cutting material; component docs live
next to their code. Start with
[architecture/overview.md](docs/architecture/overview.md), and read the
[ADRs](docs/architecture/adr/README.md) before proposing to change a major
design decision — they record why the data plane runs on Zenoh or Fast DDS
and never on multicast DDS, why the telemetry core is Rust, why PTP stays off
the 5G user plane, why percentiles are exact, why the RAN is read through two
sources (a JSON tap and an E2 xApp), and why point clouds are coded with G-PCC.

## Status

| Area | State |
|---|---|
| Telemetry crate (+ PyO3, C ABI) | Working, tested |
| ROS2 profile on Zenoh or Fast DDS | Working; netem e2e green on zenoh/tcp, dds/udp and dds/tcp; Fast DDS not yet lab-verified |
| WebRTC profile → telemetry | Receiver (site 4) recording; verified end to end on macOS with synthetic video |
| RAN metrics tap | Working against OCUDU 26.10's DU and CU on the [local 5G testbed](docs/guides/local-5g-ocudu.md); tested against fixtures and `ran-sim` (`make up-ran`); not yet verified on the lab DU and CU |
| Packet-level RAN tracing | Working on the local 5G testbed, whose radio is simulated, for both profiles; e2e green without a radio (`make up-ran TRACE=1`); not yet run in the lab ([ADR-0016](docs/architecture/adr/0016-packet-level-ran-tracing.md)) |
| E2 xApp (KPM) | KPM verified against OCUDU 26.10's E2 agent through oran-sc-ric, on the local 5G testbed before its DU/CU split; through FlexRIC, against its emulated gNB only; not yet lab-verified |
| RAN control (RC PRB quota) | Implemented, run-scoped ([ADR-0011](docs/architecture/adr/0011-run-scoped-ran-control.md)); e2e green against `ran-sim`, and acknowledged by OCUDU on the local 5G testbed; not yet lab-verified |
| Logging service submodule | Wired at `services/logging` |
| Admin control plane | Wired at `services/admin`; `make up-admin`, page on :8099 |
| str0m fork vendored | `third_party/str0m` (v0.21.0) |
| Media relay (str0m) | Working, site 3; tested over localhost and with the real clients on macOS; not yet lab-verified ([ADR-0015](docs/architecture/adr/0015-media-profile-relay.md)) |
| Prebuilt libwebrtc | linux-x64 and macos-arm64 from the fork's release workflow; `make fetch-libwebrtc` |
| G-PCC point-cloud codec | Working both ways; launch tests and netem e2e green; codec times not yet measured on the lab hosts |

## Development note

AI coding tools were used in generating and restructuring parts of this
project — including source, tests, deployment configuration, and
documentation. All of it is reviewed and validated by the maintainers
before use, and the test suites described above are the evidence: the
telemetry statistics, the ROS2 pipeline, and the end-to-end latency path
are covered by automated tests rather than accepted on trust.

Measurement results should be judged on the reproducibility artifacts —
`runs/<run_id>/run.json`, the per-frame CSV, and PTP sync status — not on
the provenance of the code that produced them.

## License

MIT — see [LICENSE](LICENSE).
