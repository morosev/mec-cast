# The admin service

`mec-cast-admin` owns run lifecycle. Nodes subscribe to it over WebSocket on
startup, report status on every change, and take start and stop commands; an
operator page shows the run table and says what to do when the workflow is not
established.

It is additive. **A node with no `ADMIN_URL` behaves exactly as it always
has** — one Recorder built at startup from the environment's `RUN_ID` — and
`tests/e2e/test_e2e_latency.py` is the regression test that keeps it so.

Why it exists: [ADR-0007](../architecture/adr/0007-websocket-control-plane.md).
How runs are named and stored: [ADR-0008](../architecture/adr/0008-run-identity-and-store.md).

- [Running it](#running-it)
- [The run table](#the-run-table)
- [Run states](#run-states)
- [Diagnostics](#diagnostics)
- [The declared topology](#the-declared-topology)
- [The protocol](#the-protocol)
- [Ordering](#ordering)
- [Where runs are stored](#where-runs-are-stored)
- [Security posture](#security-posture)

## Running it

Local, with the whole Profile A topology:

```bash
make up-admin
```

Then open `http://localhost:8099/admin`. No `RUN_ID` is needed — the admin
mints one per run.

In the lab the admin runs on the **infra** host, brought up by the existing role:

```bash
bash deploy/lab/deploy.sh infra <user@host>
```

Every other role dials it at `ws://${INFRA_HOST}:8099/ws/node`. The
documented start order `infra → edge → cu → du → ue` already brings it up first,
the nodes that dial it, and a node that starts first simply retries every 30 s.

## The run table

**The page has a tab per scenario**: **ROS** (point clouds, profile
`robotics`) and **WebRTC** (video through the relay, profile `media`). They
share the run lifecycle and little else, so each tab shows only its own runs,
its own Add form, its nodes -- with columns that fit them -- and its findings.
The DU and CU taps and the xApp serve both and appear on both, as do findings about
any run (clocks, versions, logging, the topology); each finding carries the
`profile` it is about, or none. A tab shows how many of its runs are active.

| Scenario | Its nodes' columns | Header |
|---|---|---|
| ROS | Middleware (`dds/udp · gpcc`), Peers, the renderer's `viewer ↗` | the middleware badge |
| WebRTC | Stream (a client's, or the relay's as publishers→subscribers), Connection (the relay's address, or a client's WebRTC state), Video, libwebrtc | the relay's address |

| Column | Meaning |
|---|---|
| ☐ | Selection box; the header box selects every row shown |
| `#` | Monotonic run number, for talking about a run out loud |
| Run | Last eight characters of the id; click to copy the whole thing |
| Status | The state machine's current state |
| Participants | the counts of the run's roles -- client / edge / du / cu / render / xapp / pkt / join for a robotics run, relay / sender / receiver / du / cu / xapp / pkt / join for a media run -- red when a *required* role is missing |
| Started | When the run began. **Rows are ordered newest first by this**, not by id |
| Findings | Count of errors currently detected for the active run |

**A run has a profile**, the tab it is created on, stored as
`params.profile`: `robotics` (the default; point clouds over ROS) or `media`
(WebRTC video through the relay, [ADR-0015](../architecture/adr/0015-media-profile-relay.md)).
The profile decides which nodes a start recruits -- a lidar client never
joins a media run, nor a WebRTC sender a robotics one -- and what quorum is:
one client and one edge, or the relay, a sender and a receiver. The DU and CU
taps and the xApp join both. A check about one scenario's nodes judges them only
while a run of that scenario is active: an idle edge is `WF_EDGE_IDLE` in a
robotics run and expected in a media one. A media run's params also carry `stream`,
`video_source`, `video_width`, `video_height` and `video_fps`, which the
sender and receiver apply for the run.

**logs ↗** on each row opens that run's session in the logging dashboard —
`/dashboard?run=<run_id>`, since the run id is the `trace_id` every component
files its telemetry under, so one query covers client, edge, renderer and RAN.

**Add run** creates a run in `draft` with the workload it will carry —
`num_points`, `rate_hz`, `seed`, `reliability`, `qos_depth`. Those travel to
the nodes with `run.start`, so a run records the settings it actually used
rather than whatever the containers happened to be started with.

**Remove** takes the row out of the table. It never deletes measurement data:
`runs/<run_id>/` and its CSVs stay exactly where they are.

**Show removed** brings those rows back, dimmed and with their actions
disabled. It is off by default. Removed runs are still sent in the snapshot —
hiding them server-side would put the switch itself out of reach, and a run
removed by mistake would look destroyed when only its row had gone.

**Remove selected** does the same for a set of rows. It appears only once
something is selected, and issues one `DELETE` per run rather than a bulk call:
each row gets the same 409-with-a-reason a single Remove would, and a run that
refuses does not stop the others. The selection survives the snapshot pushes
that replace the rest of the view.

Buttons are enabled from an `allowed` list the server sends with each row. The
page never decides for itself, so what you can press and what the service will
accept cannot disagree.

## Run states

```
draft ──start──► starting ──quorum──► running ◄──recovered──► degraded
                    │                    │                       │
                    │ timeout            │ stop                  │ stop
                    ▼                    ▼                       ▼
                 failed              stopping ──reports──► stopped
```

| State | Meaning | Buttons |
|---|---|---|
| `draft` | Created, never started | Start, Remove |
| `starting` | Command sent, waiting for participants | Stop |
| `running` | At least one client and one edge are recording | Stop |
| `degraded` | A participant went silent; the rest keep recording | Stop |
| `stopping` | Stop sent, waiting for the nodes to let go | — |
| `stopped` | Finished cleanly | Remove |
| `failed` | Never reached quorum, or everything went offline | Remove |

Quorum is one client and one edge. The DU and CU taps, the renderer and the
E2 xApp are optional — a run with no RAN KPIs, or with nobody watching, is a legitimate
run, so no such absence degrades it. A renderer that is present but starved
*is* a fault: `WF_RENDER_STARVED`, whose remedy names the default that causes
it, since the edge's `publish_result` is off unless asked for.

Two rules worth knowing:

- **One non-terminal run at a time, per zone.** A second start in the same
  zone is refused with a message naming the run in the way. This falls out of
  one active Recorder per node process (ADR-0007) — a per-node limit, and so
  a per-zone one, never a global one. Two zones are independent deployments
  of the same platform and run independently; a deployment that has not
  declared a topology has exactly one zone and so still runs one at a time.
- **A stopped run never restarts.** Restarting would append a second
  experiment into the first run's CSV, since the recorder appends by design.

A node that dies mid-run puts the run in `degraded`. If it comes back it
rejoins the same run and appends to the same CSV, which is what the append
behaviour in `telemetry/src/recorder.rs` exists for. If everything goes offline
for 30 s, the run fails.

The edges of the lifecycle, each of which once left a node recording a run
that had ended:

- **A run the supervisor fails is stopped on its nodes** — `run.stop` goes to
  its members, as for an operator stop. Required since RAN control: an xApp
  left recording a failed run would keep its PRB cap (ADR-0011).
- **A `stopping` run takes no new participants.** A node that says hello
  during `stopping` is not offered the run; only `starting`, `running` and
  `degraded` runs are. A node whose status says it is recording a run that is
  already stopped or failed is sent `run.stop` once, journalled `late-stop`.
- **A `starting` run with no participants yet is not "all offline".** A node
  becomes a participant only when a status naming the run arrives; until then
  the start timeout, not the offline rule, bounds the wait.

## Diagnostics

Findings are derived on every pass and never stored, so a condition that clears
simply stops being reported. Each carries a remedy — a diagnostic that says
something is wrong without saying what to do costs attention and returns
nothing.

| Code | What it means |
|---|---|
| `WF_EDGE_ABSENT` | Run active, no edge connected |
| `WF_CLIENT_ABSENT` | Run active, no client connected |
| `WF_EDGE_IDLE` | Edge connected but not subscribed |
| `WF_NO_PEER` | Client publishing, edge sees no publisher |
| `WF_QOS_MISMATCH` | Publisher and subscriber `reliability` differ |
| `WF_NO_FRAMES` | Client's frame count rising, edge's flat |
| `WF_DU_ABSENT`, `WF_CU_ABSENT` | No DU (or CU) collector — a warning; the run is still valid |
| `WF_DU_SILENT`, `WF_CU_SILENT` | The collector is listening (UDP or WebSocket) but its DU (or CU) is sending nothing |
| `WF_PKT_DROPS` | A packet tap is losing rows during a run: the kernel dropped packets (`kernel_drops`) or the run files failed (`write_errors`). Lost packets cannot be joined to the other taps |
| `WF_PKT_SILENT` | A packet tap is recording but its interface carries no packets: the wrong `TRACE_IFACE`, or the wrong network namespace |
| `WF_JOIN_ABSENT` | Taps or the DU's or CU's collector record trace rows during a run, but no trace-join takes part: no live path delays |
| `WF_JOIN_NO_ROWS` | trace-join gets no rows from a tap or collector that is recording: `TRACE_JOIN_ADDR` unset, or UDP 55620 blocked |
| `WF_JOIN_LOSS` | Rows are lost on the way to trace-join (`rows_lost` rising) |
| `WF_JOIN_LOW` | After 500 packets through the CU-UP, fewer than 90 % joined a tap or the DU's rows: offloads at a tap, the filter, or a PDCP SN length mismatch |
| `WF_TRACE_LOSS` | A DU or CU collector is losing the fork's trace records during a run: the exporter's queues overflowed (`trace_exporter_dropped`), datagrams were lost on the way (`trace_lost`), some failed to decode (`trace_malformed`), or `trace.rtr.zst` failed to write (`trace_write_errors`) |
| `WF_XAPP_NO_E2` | The E2 xApp is up but the RIC has no E2 node connected |
| `WF_KPM_SILENT` | The xApp is subscribed but no KPM indications arrive |
| `WF_RAN_SOURCES_DISAGREE` | The JSON tap and the xApp's KPM disagree on UE throughput by more than 25 % — a real disagreement or a wrong KPM unit ([ran/schema](../../ran/schema/metrics.md)) |
| `WF_POLICY_NOT_APPLIED` | The run names a RAN policy the xApp could not apply — an error, since the data is not under the policy it claims (ADR-0011) |
| `WF_RUN_TOO_LONG` | A run has recorded for 80 % of `MECADM_MAX_RUN_DURATION_S` (4 h by default) and will be stopped at the limit; the message names the time ([safety guards](admin-manual.md#safety-guards-for-long-runs)) |
| `WF_RUN_MISMATCH` | A node is recording a different run |
| `WF_RENDER_CROSS_HOST` | A renderer runs on a host with no lidar client — its `e2e_ns` is no longer the PTP-free round trip of ADR-0009, but an ordinary cross-host figure valid only under a reliable PTP lock |
| `WF_CLOCK_SKEW` | A node recorded an impossible (negative) delay: the sending host’s clock is ahead of its own, so every cross-host figure it produced is wrong by the skew. The run still looks healthy — frames flow and CSVs grow — which is why this is an error |
| `WF_CLOCK_OFFSET` | A node's clock is far from the admin's: every cross-host delay it records will be wrong by that much. When every node shows it, suspect the admin host's clock |
| `WF_VERSION_SKEW` | A node is on a different commit from the admin |
| `WF_TRANSPORT_MISMATCH` | The ROS nodes of a zone run different middlewares or links (`zenoh/tcp`, `zenoh/quic`, `dds/udp`, `dds/tcp`): nothing flows across middlewares, and a run would mix links. Each node reports `middleware` and `transport`; runs record `middleware: {name, rmw, link}`, and the page shows a badge per zone (ADR-0013) |
| `WF_CODEC_MISMATCH` | The lidar client, edge or renderer of a zone use different point-cloud codecs (`none`, `gpcc`): each listens only on its codec's topics, so nothing flows between them. A warning while idle (only the `CODEC` defaults differ, and a run naming its codec sets every node), an error while running (ADR-0014) |
| `WF_RELAY_ABSENT`, `WF_SENDER_ABSENT`, `WF_RECEIVER_ABSENT` | A media run is active and its relay, sender or receiver is not connected |
| `WF_MEDIA_NOT_CONNECTED` | A sender or receiver reached the relay over HTTP but its WebRTC connection failed: the UE cannot reach `RELAY_PUBLIC_IP` over UDP, or that address is wrong |
| `WF_STREAM_MISMATCH` | A receiver plays a stream no sender in its zone publishes |
| `WF_MEDIA_NO_FRAMES` | The sender encodes and the relay's frame count is flat (the uplink), or the relay forwards and the receiver decodes nothing (the downlink) |
| `WF_PARTICIPANT_LOST` | A participant stopped answering mid-run |
| `WF_LOGGING_UNREACHABLE` | Snapshots are not reaching the logging service |
| `WF_TOPOLOGY_UNDECLARED` | A node connected that the declared topology does not list |
| `WF_TOPOLOGY_MISSING` | A declared node has never connected |
| `WF_TOPOLOGY_ZONE_MISMATCH` | A node reports a different zone from the one it is declared in |

The three `WF_TOPOLOGY_*` findings only appear once a topology is declared —
see below. Without one they are silent, which is the point: an undeclared
fleet is not a wrong fleet.

**Every finding is scoped to a zone.** Role checks, the client-to-edge
pairing, and quorum are all judged within one zone, so a DU in zone B cannot
satisfy zone A's `WF_DU_ABSENT`, and clients are never paired against edges
they can never reach. Each finding carries the `zone` it belongs to, and a
run freezes only its own zone's findings into its manifest — pinning another
zone's problems onto a run's permanent record would misattribute them to
whoever reads it months later.

`WF_QOS_MISMATCH` and `WF_NO_FRAMES` are the failure modes the node docstrings
already call out as silent: both produce zero frames, zero errors, and a
full-length run discovered worthless at analysis time. This is the first thing
in the platform that can detect either.

## The declared topology

By default the admin knows the *rules* — one client and one edge for quorum,
a warning for a missing DU or CU, silence for a missing renderer or xApp — but not the
*fleet*. Declaring the fleet is opt-in:

```bash
cp deploy/lab/topology.example.yml deploy/lab/topology.yml
```

Edit it, restart the admin. Both compose files mount `deploy/lab` read-only
at `/etc/mec-cast`, so no other configuration is needed; point
`MECADM_TOPOLOGY_PATH` elsewhere if the service runs outside a container.

What declaring buys:

| Situation | Result |
|---|---|
| A node connects that is not listed | `WF_TOPOLOGY_UNDECLARED` |
| A listed node never connects | `WF_TOPOLOGY_MISSING` |
| A node reports a zone other than its declared one | `WF_TOPOLOGY_ZONE_MISMATCH` |
| A client declares `ue: {e2_ue_id, rnti}` | A `ran_policy` may name the client node; every run freezes the zone's hints into `run.json` as `ue_map` |

The first is the one that earns the file. A leftover container from an
earlier experiment can satisfy quorum and quietly join a run, and nothing
else in the platform would say so.

The file is read **once, at startup**. A topology change is a deployment
change; re-reading it live would let the rules shift under a run that is
already being judged against them.

### Zones

A zone is one `UE → DU → CU → Edge` chain: a DU and its CU, the UEs attached
to them (clients, renderers) and the edge that serves them, run as one unit.
It is not a radio cell. A DU may serve several cells, and the edge and its router
sit in none; in the RAN data, `cell` keeps its radio meaning (the PCI or E2
node, `ran/schema/metrics.md`). Runs are per-zone: each zone has at
most one active run, and `run.start` recruits only that zone's nodes while
`run.stop` reaches only the nodes actually recording that run. Those are
different questions and the distinction is load-bearing — start cannot target
run membership, because recruiting the members is what start is *for*.

A node names its zone with `ZONE` (or `-p zone:=`). Empty means the single
default zone, which is every deployment that has not declared a topology.

It also carries optional `roles:` overrides, merged onto the defaults, with
`required` (counts toward quorum) and `absence` (error / warn / null)
separate. They have to be separate: the DU and CU are *not* required — a run with
no RAN KPIs is a real run — yet their absence is still worth reporting, since
it usually means a collector failed to start rather than that nobody
wanted RAN data.

**One source, three readers.** The role rules drive the quorum check, the
`WF_*_ABSENT` findings and the page's role chips. They used to be written
out separately in `orchestrator.py`, `workflow.py` and `admin.js`, with
nothing keeping them in agreement.

**On the page.** A declared topology adds a card listing every declared node
with a live online/absent marker, and the same thing as mermaid source in a
fold — copy-pasteable into any markdown file. The card is hidden entirely
when nothing is declared. The page renders no diagram itself: it has no
build step and loads no third-party script, and a mermaid bundle is a steep
price for a picture that is already readable as text.

## The protocol

JSON over WebSocket, one versioned envelope in both directions:

```json
{"v": 1, "type": "hello", "msg_id": "…", "ts_ns": 1712345678901234567,
 "node_id": "edge-mec01-0", "payload": { }}
```

`ts_ns` is CLOCK_REALTIME nanoseconds — the same clock the recorder stamps
samples with, so admin events and measurements share one timeline. `node_id` is
`<node_type>-<hostname>-<instance>`, stable across restarts, which is what makes
reconnection idempotent and lets an operator address one node out of many. A
packet tap's is `pkt-<hostname>-<site>`: one host runs a tap per vantage point.

| Direction | Types |
|---|---|
| node → admin | `hello`, `status`, `ack`, `pong`, `goodbye` |
| admin → node | `welcome`, `command`, `ping`, `error` |

Commands are `run.start`, `run.stop`, `stream.start`, `stream.stop`,
`status.report`, and `ran.policy` — sent only to the xApp, from
`POST /api/v1/runs/<id>/ran-policy`, carrying a validated `ran_policy`
(ADR-0011). A node that does not know a command ignores it.

`hello` carries an optional `zone`, set from the node's `ZONE` environment
variable or its `zone` parameter. Empty means the node did not say, which is
every deployment that has not declared a topology. Adding it needed **no
version bump**: payloads ignore unknown fields (`extra="ignore"`), so a node
that predates the field talks to a newer admin and vice versa. Envelopes are
the strict part — a different `v` is still rejected.

| Behaviour | Value |
|---|---|
| Keep-alive ping | every 10 s |
| Offline after | 30 s of silence |
| Reconnect attempt | every 30 s, ±10% jitter |

Any inbound frame counts as liveness, so a node sending frequent status need
not answer pings separately. An envelope on a different `v` is answered with an
`error` frame naming the supported version, then closed — visible in both logs
rather than a silent drop.

**Four implementations, one fixture.** The service
(`services/admin/src/mec_cast_admin/protocol.py`), the Python node client
(`ros2/src/mec_cast_admin_client/`), the Rust node client
(`telemetry/src/admin.rs`, the DU and CU collectors' and the media relay's) and the
WebRTC client's (`clients/webrtc_native/admin_client.js`) are separate
implementations. All four test suites read
`services/admin/tests/vectors.json`, so they cannot drift apart in silence.
**Change that file and all four when the protocol changes.**

## Ordering

Newest first, by `created_utc`.

Ordering by `run_id` would be free — the admin mints UUIDv7, which sorts
chronologically, and that is why it mints them. But `run-experiment.sh` mints
its own with `uuidgen`, and a UUIDv4's leading bytes are random. Both writers'
manifests land in the same directory, so id order put the script's runs in
arbitrary order among themselves and, since every v7 id begins `01`, above
every admin-minted run as well. The newest run was reliably not at the top.

`created_utc` is present for both: manifests without one fall back to
`started_utc` when loaded, which the script always writes.

## Where runs are stored

No database. Each run is `runs/<run_id>/run.json` — the same manifest
`scripts/run-experiment.sh` writes, with additive fields — plus an append-only
`runs/admin-journal.jsonl` of state transitions. On startup the admin globs the
manifests and replays the journal, so the table survives a restart and still
works when PostgreSQL is down.

Run ids are UUIDv7: still UUIDs, so `run_trace_id()` and the 16-byte envelope
`trace_id` are unaffected, but time-ordered so runs sort chronologically
everywhere.

**In the lab the manifest lives on the edge host while each node's CSVs live on
its own machine.** That was already true and simply unrecorded; the admin now
writes a `sites` map naming which host holds which directory.

Both the admin and `run-experiment.sh` write `run.json`. The `source` field
says which produced it.

**Each run records its middleware**, as `middleware: {name, rmw, link}` —
e.g. `{"name": "dds", "rmw": "rmw_fastrtps_cpp", "link": "udp"}`. The admin
takes it from what the participants reported, and writes `name: "mixed"` when
they disagreed; `run-experiment.sh` takes it from `MIDDLEWARE` and
`MIDDLEWARE_LINK`. It replaces the former `transport` and `zenoh_link` fields.

**Each run records its profile**, as `profile`, and a media run what it
measured, as `media: {stream, video, libwebrtc, relay}` -- from what its
sender, receiver and relay reported while running, a list where they
disagreed; per node in `participants`. Its `workload.modality` is `video`.

**Each participant records its point-cloud codec** (ADR-0014): `codec`, and
for the lidar client `codec_precision_m`, taken from its first report while
running, since a run's `params.codec` overrides a node's default. The run's
own choice is in `params`.

## Security posture

**No authentication, no rate limiting.** Anyone who can reach port 8099 can
start and stop experiments — a wider blast radius than the logging service's
read-mostly exposure. Bind it to the management LAN only, never to a
UE-reachable or public interface.
