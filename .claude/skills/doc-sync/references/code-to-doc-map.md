# Code → doc map

Which docs a code change implicates. Use it to turn a diff into candidates;
it is a starting point, not a substitute for reading the diff.

## By source path

| Changed path | Implicates | Watch for |
|---|---|---|
| `telemetry/src/envelope.rs` | `_facts.yml` (envelope), `telemetry/README.md`, `architecture/overview.md`, `timing-model.md`, both dataflow diagrams | Wire size or field changes break the cross-profile contract — check the ROS msg and the C header agree |
| `telemetry/src/stats.rs` | `timing-model.md`, ADR-0004, `telemetry/README.md`, PPT slide 6 | ADR-0004 asserts exact percentiles. A change here may contradict a decision |
| `telemetry/src/recorder.rs` | `telemetry/README.md`, `architecture/overview.md`, lifecycle diagram, `_facts.yml` `outputs.csv_header`, `timing-model.md` (codec times), `guides/running-an-experiment.md` (columns), `operations/logging-submodule.md` (snapshot shape), PPT slide 6 | Queue size, drop policy, thread split are all documented specifics. A CSV column or snapshot metric added here (`encode_ns`, `decode_ns`) is listed in every one of these |
| `telemetry/src/clock.rs`, `ptp.rs` | `timing-model.md`, ADR-0003, `operations/lab-topology.md`, `deploy/lab/ptp/README.md` | The clock model is the basis for every cross-host claim |
| `telemetry/src/ffi.rs`, `include/` | `clients/webrtc_native/README.md`, `telemetry/README.md`, PPT slide 8 | The C ABI is a published contract |
| `telemetry/src/py.rs` | `telemetry/README.md`, `ros2/README.md` | trace_id derivation must stay identical to the C binding |
| `ros2/src/mec_cast_msgs/` | `ros2/README.md`, `_facts.yml`, both dataflow diagrams | Message shape is the transport contract |
| `ros2/src/mec_cast_lidar_client/` | `ros2/README.md`, PPT slide 5, `guides/running-an-experiment.md`, `_facts.yml` `workload.patterns` | Parameter names/defaults are the experiment's sweep variables. A new `pattern` changes downlink volume too, so its compression ratio belongs in the facts file |
| `ros2/src/mec_cast_edge/` | `ros2/README.md`, PPT slide 6, lifecycle diagram | Where the stamps happen. `publish_result` also drives the return path in both dataflow diagrams |
| `ros2/src/mec_cast_render/` | `ros2/README.md`, PPT slide 5, ADR-0009, both dataflow diagrams, hero UE zone, `_facts.yml` `outputs.sites` | Site 2. Its `e2e_ns` is a ROUND TRIP, not a one-way — any doc calling it glass-to-glass without saying so is wrong |
| `ros2/src/mec_cast_codec/`, `third_party/mpeg-pcc-tmc13/` | ADR-0014, `ros2/README.md` (G-PCC section), `third_party/README.md`, `_facts.yml` (`CODEC`, `CODEC_PRECISION_M`), `admin-manual.md` (`WF_CODEC_MISMATCH`), PPT slide 5, root README features | The codec decides the bytes on the air and two delays; a changed default precision or origin changes every coded run |
| `deploy/docker/middleware/` | ADR-0013, `architecture/middleware.md`, `lab-topology.md`, `deploy-manual.md`, `_facts.yml` ports and env, PPT slide 7, `dataflow-runtime-topology.mmd` | The only code that knows both middlewares; ports and env names live here first |
| `ran/collector/` | `ran/collector/README.md`, ADR-0010, `_facts.yml` (`ran_metrics_udp`, `du_remote_control`, `cu_remote_control`, `ran.metrics_*`), PPT slides 1 & 10, every `.mmd` that names the DU's or CU's metrics config | Both transports (UDP, `remote_control` WebSocket) and the trace tap (`RAN_TRACE_ADDR`, `_facts.yml` `du_trace`/`cu_trace`, `WF_TRACE_LOSS`); `src/pdus.rs`'s `pdus.csv` columns are documented in the README's "Trace records" and `guides/running-an-experiment.md`; `RAN_NODE` and `RAN_METRICS_*` env names; the output files under `runs/<id>/ran-du/` and `ran-cu/` |
| `ran/collector/src/normalise.rs`, `ran/py/`, `ran/schema/` | `ran/schema/metrics.md`, `tools/README.md`, `guides/running-an-experiment.md` | One data model, two implementations: a mapping change touches both normalisers, `vectors.json` and the catalogue together |
| `ran/xapp/` | `ran/xapp/README.md`, ADR-0010, ADR-0011, `operations/deploy-manual.md` (DU and CU section), `operations/admin-service.md` (findings), PPT slide 10 | Python 3.8 (the RIC's runner); run parameters and `ran_policy` shape are an operator contract |
| `ran/sim/` | `ran/collector/README.md`, `ran/xapp/README.md`, `guides/local-development.md` | The E2 feed's JSON protocol is documented in the script's docstring only |
| `deploy/lab/ric/`, `deploy/lab/ran-check.sh`, `deploy/lab/ocudu/` | `operations/lab-ocudu.md`, `operations/deploy-manual.md` (DU and CU section steps 1–8 and "The slice"), `guides/local-5g-ocudu.md` (2.6, Part 3), `deploy/README.md`, `_facts.yml` `ric_e2`, `ran.e2_*` | The RIC pin, the `du.mec-cast.yml` and `cu.mec-cast.yml` keys and the step order are quoted verbatim |
| `third_party/ocudu` (the fork's `lib/mec_cast_trace` and its hooks) | `third_party/README.md` (what the fork adds), `ran/trace/format.md` (hooks table, exporter config) | A hook moved or added changes both tables |
| `ran/trace/records.py`, `ran/trace/record_vectors.json` | `ran/trace/format.md` (its layout tables are generated and checked by `records.py`), the research note's §7 | A type, field or flag changes in `records.py` first, then the vectors, then the fork's encoder and the collector's decoder |
| `ran/trace-join/` | `ran/trace-join/README.md` (stages, output columns, logging entries, live variables), ADR-0016 (join keys), `timing-model.md` ("Stamps along the RAN path"), `ran-tracing.html`, PPT slides 10 and 11, `guides/running-an-experiment.md`, `guides/local-5g-ocudu.md` (2.7), `operations/deploy-manual.md` (packet taps) | The stage names, the CSV columns and the norm metric names are quoted verbatim; a stage added changes the README's tables |
| `telemetry/src/rows.rs` | `ran/trace-join/README.md` (live sources), `ran/pkt-tap/README.md`, `ran/collector/README.md` (to trace-join), `_facts.yml` (`trace_join`, `TRACE_JOIN_ADDR`) | Port 55620 and the `pkt`/`pdu`/`pdcp` kinds |
| `tools/*.py` | `tools/README.md`, `_facts.yml` `outputs`, and the README of the component whose files the tool reads (`ran/trace-join`, `ran/collector`, `ran/pkt-tap`, `edge`) | Each tool has its own section with its command lines. Tools run on Python 3.8 in CI |
| `tools/ran_delays.py`, `tools/ran_grid.py` | `tools/README.md`, `docs/diagrams/ran-delays.svg`, `ran-tracing.html` | The graph and the tracing picture show the same run; the picture's numbers are typed by hand |
| `tools/lidar_dataset.py`, `datasets/` | `datasets/README.md`, `ros2/README.md`, `_facts.yml` `workload.patterns.dataset` and `DATASET*` | Never commit dataset data |
| `deploy/compose/ran-trace.yml`, `ran/sim/trace_sim.py` | `ran/collector/README.md`, `deploy/README.md`, `guides/local-development.md` | `make up-ran TRACE=1`: the packet trace without a radio |
| `ran/pkt-tap/`, `deploy/lab/pkt-tap.yml`, the `pkt-*` services, `tools/pkt_join.py` | `ran/pkt-tap/README.md`, `operations/deploy-manual.md` ("The packet taps"), `guides/local-5g-ocudu.md` (2.7), `operations/admin-service.md` (`WF_PKT_*`), `deploy/README.md` | The variables, the link types, the node id `pkt-<host>-<site>` and the service names are quoted verbatim |
| `deploy/local-5g/`, `scripts/ocudu-attach-ue.sh` | `guides/local-5g-ocudu.md` (1.2, 1.5, 1.7, 2.3, 2.6, 3.3, start and stop orders, troubleshooting), `deploy/README.md`, `Makefile` `attach-local-5g` | Ports 8001/8011, the tmux session names `cu`/`du`/`srsue`, the `CU_BIN`/`DU_BIN`/`CU_CONF`/`DU_CONF` variables and the start order are quoted verbatim |
| `ran/xapp/flexric/`, `ran/xapp/src/mec_cast_xapp/adapters/{flexric,jsonfeed}.py`, `deploy/lab/ric/flexric.sh`, `deploy/lab/ric/flexric/Dockerfile` | ADR-0012, `ran/xapp/README.md`, `ran/xapp/flexric/README.md`, `operations/deploy-manual.md` (step 6b), `guides/local-5g-ocudu.md` (3.9), `_facts.yml` `ric_e2`, `flexric_e42` | The FlexRIC pin, the E2AP/KPM build selection, the bridge's protocol and its FlexRIC workarounds are quoted in several places |
| `deploy/compose/local-5g.yml`, `scripts/ocudu-attach-ue.sh`, `Makefile` (`*-local-5g`) | `guides/local-5g-ocudu.md`, `deploy/README.md` | Service names, addresses (10.53.1.x, 10.45.x, 10.0.2.x), the attach rules and the cold-start order are quoted verbatim |
| `deploy/compose/` | `deploy/README.md`, `operations/admin-manual.md`, PPT slide 2, topology diagram | Service names, ports, volumes appear in many places. A new overlay (`render.yml`) needs a row in `deploy/README.md` and a Makefile target |
| `deploy/lab/` | `operations/lab-topology.md`, `operations/admin-manual.md`, PPT slide 3, `lab-deployment.mmd` | Roles, start order, env requirements |
| `deploy/docker/` | `deploy/README.md`, `ros2/README.md` | Image names and entrypoints |
| `Makefile` | `README.md`, `operations/admin-manual.md`, most component READMEs | Every doc that shows a `make` command |
| `scripts/` | `guides/running-an-experiment.md`, `operations/admin-manual.md`, `README.md` | Flags and output layout |
| `clients/webrtc_native/` | `clients/README.md` + its own README, `architecture/str0m-profile.md`, ADR-0015, PPT slide 8 | Note the camera limitation stays stated. `stats_log.js` and the relay's `stats.rs` share the `webrtc.csv` columns; `admin_client.js` reads `vectors.json` |
| `edge/media-relay/` | `edge/README.md`, `architecture/str0m-profile.md`, ADR-0015, `operations/deploy-manual.md` and `lab-topology.md` (relay role), `_facts.yml` (`media_relay`, `RELAY_*`, sites) | Its env names, port and output files are quoted in the deploy docs; the media findings in `admin-service.md` read its status counters |
| `services/logging` (SHA bump) | `operations/logging-submodule.md`, `services/README.md`, PPT slide 4, `_facts.yml` | Schema changes are breaking — `extra="forbid"`. New dashboard sections (codec split, path through the RAN) are described from the outside |
| `services/admin/**` | `operations/admin-service.md`, `services/README.md`, root README, `_facts.yml`, PPT slide 4 | Port, protocol version, keepalive/timeout numbers, run states |
| `ros2/src/mec_cast_admin_client/` | `ros2/README.md`, `operations/admin-service.md`, ADR-0007 | The Python, Rust and Node clients must agree on the envelope — check all three, and `vectors.json` |
| `telemetry/src/admin.rs` | `ran/collector/README.md`, `edge/README.md`, `operations/admin-service.md`, ADR-0007 | The DU and CU collectors' and the relay's admin client, behind telemetry's `admin` feature: the collector's `--no-default-features` must still build without tungstenite |
| `services/admin/src/mec_cast_admin/topology.py` | `operations/admin-service.md`, `deploy/lab/topology.example.yml`, `_facts.yml` | A new node type also goes into `_facts.yml` `admin.node_types`. Role cardinality lives here now — the quorum rule, the `WF_*_ABSENT` findings and the page's role chips all read it, so a change touches all three |
| `ros2/src/mec_cast_ue/` | `ros2/README.md`, `guides/local-development.md`, `_facts.yml` (`LIDAR_INSTANCES`, `RENDER_INSTANCES`), `lab-deployment.mmd`, `dataflow-runtime-topology.mmd` | The UE agent replaced two separate services; **both diagrams name it**, and diagrams are checked now |
| `scripts/version.sh`, `deploy/lab/deploy.sh` | `operations/deploy-manual.md`, `deploy/README.md` | The version report and the deploy procedure are quoted almost verbatim |
| `Makefile` (run targets) | `operations/admin-manual.md`, `guides/local-development.md` | `down` vs `down-hard` is a data-loss distinction; a renamed target rots a cheat sheet silently |
| `.github/workflows/` | `README.md` (status), `operations/admin-manual.md` | What CI actually covers |
| `Cargo.toml` (workspace) | `README.md`, `telemetry/README.md`, `third_party/README.md` | Member and exclude lists |

## Change shapes that usually mean an ADR

Not every one is architectural, but each deserves the question:

- a new dependency crossing a component boundary
- a wire format, schema, or serialization change
- swapping a protocol, transport, or middleware
- adding or removing a persistent store
- reversing something an existing ADR decided
- a new security-relevant default (auth, exposure, retention)

## Docs that live in code

A class this map did not previously cover. `services/admin/src/mec_cast_admin/workflow.py`
holds the operator-facing remedy strings the admin page shows — they embed
`make up-admin`, `bash deploy/lab/deploy.sh <role> <host>`, port 55555, the
Zenoh endpoint form, and config keys like `metrics.addr`. They are
Tier-1-checkable facts sitting in a `.py` file where no doc gate looks.

**Grep `workflow.py` whenever a script, make target, port or path is renamed.**
The tests assert every finding has a non-empty remedy, but nothing asserts the
remedy is still true.

## Claims that rot silently

Grep for these in any doc you touch — no linter catches them, and each has
already been wrong once in this repo:

- "not yet", "currently only", "does not yet", "planned", "for now"
- "needs an upstream push", "unpopulated", "empty"
- version numbers and pinned SHAs
- "X is not installed" / "X is unavailable"
- counts ("three components", "four roles", "10 slides", "both node clients")
- the RAN stack's name: OCUDU replaced srsRAN Project; srsRAN stays only for
  its own releases (≤ 25.x), srsRAN 4G's srsUE, and history in the ADRs
- status tables in `README.md`
- remedy strings in `services/admin/src/mec_cast_admin/workflow.py`


## Facts that live in more than text

Some claims are duplicated into formats a prose grep will not reach. When one
of these changes, the diagrams and the deck hold their own copies:

| Fact | Also stored in |
|---|---|
| Transport scheme and port (`tcp/…:7448`; the router has no UDP listener, and 7447 is Zenoh's default, not ours) | both `.mmd` dataflow diagrams — as endpoint strings *and* as prose edge labels |
| Env var names and defaults | `dataflow-runtime-topology.mmd` ENV node, `operations/admin-manual.md`, compose files |
| Published ports | topology diagram, `deploy/README.md`, `_facts.yml`, hero MEC zone |
| A traced run's delays per section | `ran-tracing.html`, `ran-delays.svg`, PPT slide 11 |
| Site directory names and codes | lifecycle diagram sinks, `running-an-experiment.md` outputs table |

The lesson that produced this table: after ADR-0006 corrected the transport,
a grep for `tcp/` fixed three endpoint strings and missed `"Zenoh over TCP,
dialled OUT to the router"` — a label saying the same thing in words. **Search
for the claim, not the syntax**, and render the diagram to check.
