# ROS2 workspace (Profile A)

A single colcon workspace holding all seven ROS2 packages. **It is never
built on the host** — ROS2 runs only in containers
(`deploy/docker/ros.Dockerfile`), because the development machine is WSL
Ubuntu 25.x and ROS2 Jazzy targets 24.04.

| Package | Role | Runs on |
|---|---|---|
| `mec_cast_msgs` | `TimingEnvelope`, `CloudWithTelemetry`, `CompressedCloudWithTelemetry` | both |
| `mec_cast_codec` | G-PCC encode/decode through `libtmc3codec` (ADR-0014); no ROS imports | both |
| `mec_cast_lidar_client` | Synthetic/real point-cloud source | UE |
| `mec_cast_edge` | ROS ingest, stamps arrival, computes latency | edge |
| `mec_cast_admin_client` | WebSocket client, shared node base (`MecCastNode`), site codes | all |
| `mec_cast_render` | Draws the edge's result, measures the round trip (ADR-0009) | UE |
| `mec_cast_ue` | UE agent: N lidar + M render instances in one process | UE |

## The return path

`mec_cast_edge` is a terminal consumer by default. With `publish_result:=true`
it republishes its voxel-downsampled result on `mec_cast/result`, and
`mec_cast_render` draws it on the UE.

Both compose topologies set it through the **`PUBLISH_RESULT` environment
variable** rather than this parameter, because a ROS parameter is typed:
`-p publish_result:=1` is an INTEGER against a BOOL default and the node exits
at `declare_parameter`. The environment variable accepts `1` or `true`, in any
case. The parameter form above is for driving the node by hand.

That is worth more than a picture. The returned envelope carries the original
`capture_ns` forward, and the renderer stamps `process_done_ns` on the **same
host that captured the frame** — so its `e2e_ns` is a round trip measured on
one clock, and the only latency figure here that does not depend on PTP. See
[ADR-0009](../docs/architecture/adr/0009-render-return-path.md).

Both halves are off by default: `publish_result` is false, and the renderer's
`sink` is `null` (measures everything, draws nothing). Set `sink:=rerun` to
see the cloud, or `sink:=ros` to republish plainly for RViz2 or Foxglove.

## G-PCC coding, both ways

With `codec=gpcc` the clouds travel G-PCC coded, as
`CompressedCloudWithTelemetry` ([ADR-0014](../docs/architecture/adr/0014-gpcc-point-cloud-codec.md)):

| Leg | Topic | Coded | `lidar_scan`, 5,000 points |
|---|---|---|---|
| uplink | `mec_cast/cloud_gpcc` | positions, truncated to `codec_precision_m` (0.001 or 0.01 m) | 60 kB → 5.3 kB (1 mm), 3.2 kB (1 cm) |
| downlink | `mec_cast/result_gpcc` | the edge's voxel indices, losslessly | 6.6 kB → 160 B |

Encoding falls between `capture_ns` and `send_ns`, in the sender delay;
decoding falls between `recv_ns` and `process_done_ns`, in the processing
delay. Each node records its own as `encode_ns` and `decode_ns`
([timing model](../docs/architecture/timing-model.md#codec-times)). `payload_bytes` is the coded size. A precision that divides the edge's
voxel size (0.5 m) leaves its result unchanged; the edge warns once per run
about one that does not.

`codec` and `codec_precision_m` are run parameters (`params` in the admin's
run, recorded in `run.json`), and otherwise the nodes' parameters of the same
name or the `CODEC` / `CODEC_PRECISION_M` environment variables. All three
nodes must agree: each listens or publishes only on its codec's topics, so a
mismatched pair exchanges nothing.

## Why one workspace across two deployment locations

The top level of this repo is organised by deployment location, and these
packages break that pattern deliberately. Splitting them would need
`colcon build --base-paths clients/… edge/… shared/…`, which fights rosdep,
ament resource indexing, and every ROS tutorial a new collaborator will
read. The packages are *named* by role; which one runs where is expressed
in `deploy/lab/compose.{ue,edge}.yml`. One documented exception beats a
clever layout that breaks default tooling.

## Transport

`rmw_zenoh_cpp` (TCP or QUIC) or Fast DDS, `rmw_fastrtps_cpp` (UDP or TCP),
chosen at deployment with `MIDDLEWARE` and `MIDDLEWARE_LINK` — see
[ADR-0013](../docs/architecture/adr/0013-two-middlewares.md) and
[middleware.md](../docs/architecture/middleware.md). The application code is
vanilla ROS2 and never names a middleware; the image's entrypoint configures
the RMW. Each node reports what it runs to the admin (`params.middleware`,
`params.transport`). `make test-ros2` runs the launch tests under both.

The timing envelope rides **in-band** as a field of `CloudWithTelemetry`
(and of `CompressedCloudWithTelemetry`) rather than as a middleware
attachment, because neither RMW exposes per-publish attachments to the
application layer through `rclpy`.

## Test vectors

`mec_cast_lidar_client` generates deterministic clouds from a seed, or
replays a recorded lidar dataset:

| Parameter | Default | Purpose |
|---|---|---|
| `seed` | 42 | Reproducible contents |
| `num_points` | 5000 | Payload size — the primary sweep variable |
| `rate_hz` | 10.0 | Publish rate |
| `pattern` | `uniform_cube` | Ten shapes: `uniform_cube`, `sphere`, `lidar_scan`, `rotating_plane`, `torus`, `helix`, `wave`, `cylinder`, `cube_edges`, `swarm` — see `workload.patterns` in `docs/_facts.yml` for how much each compresses on the downlink (1.4x to 23.5x) |
| `codec` | `none` | `gpcc` sends the cloud G-PCC coded (ADR-0014) |
| `codec_precision_m` | 0.001 | The coded position step; 0.001 or 0.01 keep the edge's voxels unchanged |
| `dataset` | `$DATASET` | With `pattern=dataset`: a replay directory, by path or by name under `$DATASETS_DIR` (`/datasets` in the UE containers) |
| `dataset_start` | 0 | The first frame a run replays |
| `dataset_points` | 0 | An even subsample of each sweep; 0 keeps every point. `num_points` does not apply to a dataset |
| `dataset_loop` | true | Wrap at the end; false stops sending |

Fixing the seed across a size sweep means only the size varies.

### Replaying a recorded dataset

`pattern=dataset` replays real sweeps instead of a generated shape. Convert
a dataset once into the replay format, then name it:

```bash
python3 tools/lidar_dataset.py ford ~/IJRR-Dataset-1/SCANS datasets/ford-campus-1
```

```bash
PATTERN=dataset DATASET=ford-campus-1 make up-admin
```

Frame k of a run is the dataset's frame `dataset_start + k`, so a replay is
as reproducible as a seeded shape; the node reports the dataset, its frame
count and the settings in its admin status. Reading a frame is a memory
copy: the next one is read after each send, outside the capture-to-send span.
[`datasets/README.md`](../datasets/README.md) lists the datasets and how to
get one onto a lab UE, which the deploy does not carry.

A Ford sweep is about 78 000 points, 0.93 MB raw, 0.23 MB G-PCC coded at
1 mm: about 75 and 18 Mbit/s at 10 Hz. Coding it takes most of the 100 ms
frame period on a laptop, and the scene spans +-115 m rather than the shapes'
10 m box, which makes the edge's result -- and the renderer's downlink --
larger.

## Tests

```bash
make test-ros2      # builds the image, runs colcon test in-container
```

`mec_cast_edge/test/test_pipeline_launch.py` is a `launch_testing` case:
it starts the client and edge, then asserts messages flow, `seq` is
gapless, and `recv_ns > send_ns` over the active RMW (both RMWs, one after
the other). `mec_cast_render/test/test_gpcc_launch.py` runs lidar, edge and
renderer with `codec=gpcc` and checks every frame's points and voxels against
the uncoded cloud. `mec_cast_codec/test/` and
`mec_cast_edge/test/test_codec_on_our_clouds.py` test the codec itself, the
latter on the generated shapes, on the shapes moved below zero, and on a
recorded dataset's sweeps when one is mounted and named by `DATASET` (skipped
otherwise). `mec_cast_lidar_client/test/test_replay.py` tests the replay.

## `mec_cast_admin_client`

The control-plane client every node shares, the way they already share
`mec_cast_msgs`. A background thread owns the WebSocket and moves dicts
through queues; **it never touches rclpy**, and commands are applied from a
normal timer on the executor thread. That keeps `rclpy.spin` single-threaded —
no MultiThreadedExecutor, no callback groups.

`MecCastNode` (in this package) is the base every measurement node derives
from, so these parameters exist on all of them. Each environment variable is
demoted to a *default*, which is what makes a node fully drivable from the
command line with nothing exported:

| Parameter | Default | Meaning |
|---|---|---|
| `run_id` | `$RUN_ID`, else `dev-run` | Standalone only; ignored when an admin is attached |
| `runs_dir` | `$RUNS_DIR`, else `runs` | Base output directory |
| `logging_url` | `$LOGGING_URL`, else empty | Empty disables snapshot posting; CSV is written regardless |
| `admin_url` | `$ADMIN_URL`, else empty | Empty = standalone, unchanged behaviour |
| `admin_autostart` | client `false`, edge/render `true` | Join the active run on connect |
| `admin_instance` | `0` | Distinguishes several nodes of one type per host |
| `zone` | `$ZONE`, else empty | Which zone (a DU, its UEs and its edge) the node reports; empty = the single default zone |

An empty `run_id` or `runs_dir` falls back the way an absent one does. That is
not cosmetic: compose sets `RUN_ID: ${RUN_ID:-}`, so a node reading the
environment naively would record to a bare `pub-0` directory directly
under `runs/` — outside any run directory,
with every unnamed run appending to the same files.

With an admin, the Recorder is built **per run** rather than per process:
`start_run` creates it and the timer or subscription, `stop_run` destroys them
in that order so nothing fires into a shut-down recorder. See
[docs/operations/admin-service.md](../docs/operations/admin-service.md).
