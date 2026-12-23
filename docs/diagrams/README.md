# Diagrams

Sources and rendered artifacts for the platform's diagrams. Everything here is
generated from a text source that lives beside it — edit the source, re-render,
never touch the output.

## How GitHub actually renders these

Worth stating plainly, because it drives every decision below:

- GitHub renders Mermaid **inside a ` ```mermaid ` fence in a markdown file**.
- GitHub does **not** render a standalone `.mmd` file — open one and you get
  plain text.
- A Mermaid `.svg` uses `<foreignObject>` for its labels, and GitHub's
  sanitiser strips it, so the diagram often appears blank or partial.

So: overview diagrams are **embedded as fences** (below) and ship no image at
all; the detailed ones ship a **PNG**, which is the format GitHub can display.
SVG is generated on demand for print and is not committed.

## What is kept, and why

| File | Format | Why it exists |
|---|---|---|
| `architecture-overview.mmd` | source only | embedded below — GitHub renders it |
| `lab-deployment.mmd` | source only | embedded below — GitHub renders it |
| `mec-cast-nodes.mmd` | source only | embedded below — the extended-model target topology |
| `dataflow-measurement-lifecycle.mmd` | source | too large to embed readably |
| `dataflow-runtime-topology.mmd` | source | too large to embed readably |
| `dataflow-*.png` | raster | the copy GitHub can actually display |
| `dataflow-*.svg` | vector | **not committed** — `render.sh --svg` when a paper needs it |
| `system-hero.html` | source | the one-picture overview |
| `system-hero.png` | 2880×1620 | slides, print |
| `system-hero-web.png` | 1600×900, 346 KB | embedded in the root README |
| `ran-tracing.html` | source | how a packet is traced through the 5G path, with each section's delay |
| `ran-tracing.png`, `ran-tracing-web.png` | 2880×1620, 1600×900 | slides and print; embedded in the root and trace-join READMEs |
| `ran-delays.svg` | vector | the same run's delays compared, by [`tools/ran_delays.py`](../../tools/README.md) |

Two hero files on purpose: the root README is the most-loaded page in the
repo and should not pull a multi-megabyte image. Never swap the full-size one
into the README.

**Committing binaries:** regenerate as often as you like, but commit a PNG or
SVG only when the diagram meaningfully changed. Git stores each binary
revision whole — during one afternoon of iteration the hero was regenerated
seven times, which would have added ~30 MB of history for a single image.

## Rendering

```bash
bash docs/diagrams/render.sh
```

```bash
bash .claude/skills/doc-sync/scripts/render_hero.sh
```

```bash
bash .claude/skills/doc-sync/scripts/render_hero.sh 1.5 ran-tracing
```

Needs `@mermaid-js/mermaid-cli` (which brings its own Chromium). The two
overview diagrams need no toolchain at all — GitHub renders them from the
fences below.

## Editing

The palette and fonts are set once per file, in the `%%{init: …}%%` block and
the `classDef` lines. Change a hex value there, never per-node. Grayscale
only; dark fill `#2B3136` means *timestamp* in the lifecycle diagram and
*clock authority* elsewhere.

Never leave a bare `%%` line — Mermaid can read it as a directive and swallow
the lines that follow.

---

## Architecture overview

Source: [`architecture-overview.mmd`](architecture-overview.mmd) — keep the two
copies identical when editing.

```mermaid
flowchart LR
  classDef comp fill:#F1F2F3,stroke:#5A6167,stroke-width:1px,color:#1A1A1A
  classDef spine fill:#2B3136,stroke:#2B3136,color:#FFFFFF
  classDef store fill:#FFFFFF,stroke:#5A6167,stroke-width:1px,color:#1A1A1A
  classDef note fill:#FFFFFF,stroke:#B9BDC0,stroke-dasharray:3 3,color:#444C52

  subgraph UE["UE — robot compute"]
    LIDAR["LiDAR source<br/>synthetic, or a recorded dataset"]
    ROSC["ROS2 client<br/>stamps capture_ns, send_ns"]
    RENDER["ROS2 render node<br/>stamps process_done_ns · draws the result"]
    LIDAR --> ROSC
  end

  subgraph NET["5G network — lab, OCUDU"]
    DU["DU (odu)<br/>MAC scheduler · USRP radio"]
    CU["CU (ocu)<br/>PDCP · RRC"]
    CORE["Open5GS core<br/>UPF / N6"]
    DU -->|"F1"| CU
    CU -->|"N3"| CORE
  end

  subgraph EDGE["MEC edge server"]
    ZR["Zenoh router or Fast DDS Discovery Server<br/>the UE dials it · ADR-0013"]
    EN["Edge ingest node<br/>stamps recv_ns, process_done_ns"]
    ZR --> EN
  end

  ADMIN["mec-cast-admin<br/>run control plane · WebSocket"]

  subgraph RANS["RAN observability"]
    RANC["du-collector, cu-collector — JSON taps<br/>DU scheduler · CU PDCP KPIs"]
    XAPP["E2 xApp on the near-RT RIC<br/>KPM monitoring · run-scoped RC"]
    TRACE["trace-join — packet tracing, ADR-0016<br/>joins the packet taps (UE, F1-U, N3, N6)<br/>with the DU's and CU's trace records"]
  end
  SPINE["mec-cast-telemetry — shared spine<br/>64-byte TimingEnvelope · DelayStats · clocks + PTP · lock-free recorder"]
  CSV["Per-frame CSV<br/>runs/&lt;RUN_ID&gt;/"]
  LOG["Logging service + PostgreSQL<br/>2 s aggregated snapshots"]

  ROSC -->|"Uu — PointCloud2, raw or G-PCC coded"| DU
  CORE -->|"UPF / N6"| ZR
  EN -.->|"mec_cast/result — voxel cloud, opt-in, raw or G-PCC"| RENDER
  DU -.->|"JSON · WS"| RANC
  CU -.->|"JSON · WS"| RANC
  DU <-.->|"E2 · KPM, RC"| XAPP
  XAPP -->|"ran-kpm/ · same data model"| CSV
  RANC -.->|"DU and CU trace rows"| TRACE
  UE -.->|"packet tap"| TRACE
  CORE -.->|"packet taps · N3, N6"| TRACE
  TRACE -->|"trace-join/ · each packet's path"| CSV
  TRACE -->|"per-frame path delays"| LOG

  ROSC --- SPINE
  EN --- SPINE
  RENDER --- SPINE
  RANC --- SPINE

  SPINE --> CSV
  SPINE -->|"HTTP, joined by trace_id = RUN_ID"| LOG

  ADMIN <-.->|"control · run start/stop, status"| ROSC
  ADMIN <-.-> EN
  ADMIN <-.-> RANC
  ADMIN <-.-> RENDER
  ADMIN <-.-> XAPP
  ADMIN <-.-> TRACE

  PTP["PTP grandmaster — management / backhaul LAN<br/>every measuring host on the SAME grandmaster, never the 5G user plane"]
  PTP -.-> UE
  PTP -.-> EDGE
  PTP -.-> RANC

  class LIDAR,ROSC,RENDER,DU,CU,CORE,ZR,EN,RANC,XAPP,TRACE,ADMIN comp
  class SPINE spine
  class CSV,LOG store
  class PTP note
```

## Lab deployment

Source: [`lab-deployment.mmd`](lab-deployment.mmd). Deploy order:
`infra → edge → cu → du → ue`.

```mermaid
flowchart LR
  classDef host fill:#F1F2F3,stroke:#5A6167,stroke-width:1px,color:#1A1A1A
  classDef svc fill:#FFFFFF,stroke:#5A6167,stroke-width:1px,color:#1A1A1A
  classDef sync fill:#2B3136,stroke:#2B3136,color:#FFFFFF

  subgraph UEH["UE host — role: ue"]
    direction TB
    LC["ue-agent<br/>N lidar + M render<br/>network_mode: host<br/>needs EDGE_HOST,<br/>INFRA_HOST, MIDDLEWARE"]
    PTPU["/dev/ptp0"]
  end

  subgraph DUH["DU host — role: du"]
    direction TB
    ODU["OCUDU DU (odu), native<br/>du.mec-cast.yml: enable_json<br/>+ remote_control :8001"]
    DC["du-collector<br/>WS :8001 · trace :55610/udp"]
    ODU -->|"JSON metrics, trace records"| DC
  end

  subgraph CUH["CU host — role: cu (may be the DU host)"]
    direction TB
    OCU["OCUDU CU (ocu), native<br/>cu.mec-cast.yml: enable_json<br/>+ remote_control :8011"]
    CC["cu-collector<br/>WS :8011 · trace :55611/udp"]
    OCU -->|"JSON metrics, trace records"| CC
  end

  subgraph EDGEH["Edge host — role: edge"]
    direction TB
    ZR["zenoh-router or dds-discovery<br/>Zenoh tcp/:7448 · quic/:7449<br/>Fast DDS :11811 udp or tcp"]
    ED["edge<br/>ingest + processing"]
    ZR --> ED
  end

  subgraph INFRAH["Infra host — role: infra"]
    direction TB
    ADM["mec-cast-admin<br/>:8099 control plane"]
    LOGS["logging service<br/>:8000, auto-migrate"]
    PG["postgres:16<br/>volume pgdata"]
    TJ["trace-join<br/>:55620/udp, joins each<br/>packet's path (ADR-0016)"]
    RIC["near-RT RIC + E2 xApp (optional)<br/>e2term SCTP :36421"]
    LOGS --> PG
  end

  LC -->|"5G user plane: UE → DU → CU → UPF → N6 → edge host"| ZR
  ODU -->|"F1"| OCU
  LC -.->|"HTTP :8000 snapshots"| LOGS
  ED -.->|"HTTP :8000 snapshots"| LOGS
  DC -.->|"HTTP :8000 snapshots"| LOGS
  CC -.->|"HTTP :8000 snapshots"| LOGS

  TAPS["packet taps, when TRACE_IFACE is set<br/>pkt-tap-ue, -du, -cu, -edge, on their role's host"]
  TAPS -.->|"rows :55620/udp"| TJ
  DC -.->|"rows :55620/udp"| TJ
  CC -.->|"rows :55620/udp"| TJ
  TJ -.->|"HTTP :8000"| LOGS

  LC -.->|"ws :8099 control"| ADM
  ED -.-> ADM
  DC -.-> ADM
  CC -.-> ADM
  RIC -.-> ADM
  TAPS -.-> ADM
  TJ -.-> ADM
  ODU -.->|"E2 · SCTP :36421"| RIC
  RIC -.->|"HTTP :8000"| LOGS

  GM["PTP grandmaster — management / backhaul LAN"]
  GM -->|"PTP → PHC → clock"| UEH
  GM -->|"PTP → PHC → clock"| DUH
  GM -->|"PTP → PHC → clock"| CUH
  GM -->|"PTP → PHC → clock"| EDGEH

  RUNS["runs/&lt;RUN_ID&gt;/ on each host<br/>per-frame CSV stays local"]
  LC -.-> RUNS
  ED -.-> RUNS
  DC -.-> RUNS
  CC -.-> RUNS
  TAPS -.-> RUNS
  TJ -.-> RUNS

  class UEH,DUH,CUH,EDGEH,INFRAH host
  class LC,ODU,DC,OCU,CC,ZR,ED,ADM,LOGS,PG,RIC,TJ,TAPS,PTPU,RUNS svc
  class GM sync
```

## Node topology (extended model)

Source: [`mec-cast-nodes.mmd`](mec-cast-nodes.mmd) — keep the two copies
identical when editing.

The target of the multi-zone migration: two zones of `UE → DU/CU → Edge`, the
edges peered, one shared infra. Three planes — **data** (red), **peering**
(black, the Zenoh router↔router session; transport plumbing, not application
control), **control** (dashed, the admin WebSocket). `zone-a` keeps lidar and
render on one UE while `zone-b` splits them across two: that contrast is
deliberate, because ADR-0009's round-trip `e2e_ns` is PTP-free only while both
stamps come off one host's clock — `ue-b2` is the case the
`WF_RENDER_CROSS_HOST` finding exists to catch.

```mermaid
flowchart TB
  classDef ue    fill:#EEF3F8,stroke:#4A6B8A,stroke-width:1px,color:#1A1A1A
  classDef ran   fill:#F6F1E8,stroke:#8A7A4A,stroke-width:1px,color:#1A1A1A
  classDef edge  fill:#EAF2EC,stroke:#4A7A5A,stroke-width:1px,color:#1A1A1A
  classDef infra fill:#F2F2F4,stroke:#6A6A72,stroke-width:1px,color:#1A1A1A

  subgraph ZONE_A["zone-a"]
    direction LR
    UEA["ue-a1<br/>mec-cast-lidar ×2<br/>mec-cast-render ×1"]
    GA["ran-a<br/>DU + CU<br/>mec-cast-ran ×2"]
    EA["edge-a<br/>mec-cast-zenoh-router<br/>mec-cast-edge"]
  end

  subgraph ZONE_B["zone-b"]
    direction LR
    UEB1["ue-b1<br/>mec-cast-lidar ×2"]
    GB["ran-b<br/>DU + CU<br/>mec-cast-ran ×2"]
    EB["edge-b<br/>mec-cast-zenoh-router<br/>mec-cast-edge"]
    UEB2["ue-b2<br/>mec-cast-render ×1"]
  end

  INF["infra<br/>mec-cast-admin<br/>mec-cast-logging<br/>postgres"]

  UEA  <-->|Uu| GA
  GA   <-->|backhaul| EA
  UEB1 -->|Uu| GB
  GB   <-->|backhaul| EB
  GB   -->|Uu| UEB2

  EA <==>|peering| EB

  UEA  -.- INF
  GA   -.- INF
  EA   -.- INF
  UEB1 -.- INF
  GB   -.- INF
  EB   -.- INF
  UEB2 -.- INF

  class UEA,UEB1,UEB2 ue
  class GA,GB ran
  class EA,EB edge
  class INF infra

  linkStyle 0,1,2,3,4 stroke:#C0392B,stroke-width:2px;
  linkStyle 5 stroke:#1A1A1A,stroke-width:3px;
  linkStyle 6,7,8,9,10,11,12 stroke:#9AA0A6,stroke-width:1px,stroke-dasharray:4 4;
```

## Detailed dataflow

Too large to embed readably; rendered instead.

**Measurement lifecycle** — one frame's journey through every timestamp,
thread and queue.
[PNG](dataflow-measurement-lifecycle.png) ·
[source](dataflow-measurement-lifecycle.mmd)

**Runtime topology** — every process, port, protocol, env var and volume.
[PNG](dataflow-runtime-topology.png) ·
[source](dataflow-runtime-topology.mmd)

For print or a paper, `bash docs/diagrams/render.sh --svg` produces vector
copies alongside (gitignored).

## The hero image

`system-hero.html` is hand-written HTML/CSS rather than Mermaid: it needs
gradients, soft shadows and real typographic control, and it is meant for
people who will not read anything else. Four sites over a measurement axis,
using the vocabulary an O-RAN or ROS2 reader already knows.

The full design contract lives in the
[`doc-sync` skill](../../.claude/skills/doc-sync/SKILL.md).

## Known limitation: auto-layout

The Mermaid diagrams are laid out automatically rather than hand-positioned.
That keeps the source easy to edit, but the router occasionally draws an edge
across a box it is not logically connected to (visible on
`dataflow-runtime-topology`). The connection itself is always correct; only
the visual path is imperfect. If a diagram ever needs exact positioning,
hand-authored SVG is the alternative.
