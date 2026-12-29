# Deployment

Three environments, one mechanism (docker compose), different composition.

| Environment | What | Entry point |
|---|---|---|
| **local** | Everything on one box, netem-impaired | `make up-local` |
| **local-5g** | One box over a software 5G link (OCUDU + srsUE + Open5GS) | `make up-local-5g`, after [docs/guides/local-5g-ocudu.md](../docs/guides/local-5g-ocudu.md) Part 1 |
| **lab** | One host per role across the 5G testbed; DU and CU, or relay and edge, may share | `bash deploy/lab/deploy.sh <role> <user@host>` |
| **ci** | Subset — no radio, no libwebrtc | `.github/workflows/platform.yml` |

## Layout

```
docker/          Dockerfiles + the ROS image entrypoint, middleware/ (Zenoh or Fast DDS config, ADR-0013) and zenoh configs
  ros.Dockerfile   telemetry wheel (stage 1) + ROS2 Jazzy + colcon (stage 2)
  ran.Dockerfile   the DU and CU metrics collector, and pkt-tap (ran/pkt-tap)
  xapp.Dockerfile  the E2 xApp on Python 3.8, sim adapter (local; the lab runs it inside the RIC)
compose/         Local topology
  local.yml        zenoh router or DDS discovery server (profile = MIDDLEWARE), lidar client, netem sidecar, edge
  logging.yml      logging service + postgres
  render.yml       edge return path + the UE renderer (ADR-0009)
  ran.yml          ran-sim + du-collector + xapp: both RAN sources without a radio
  ran-trace.yml    on ran.yml: trace-sim + cu-collector + trace-join, the packet-level trace without a radio (`make up-ran TRACE=1`)
  local-5g.yml     middleware centre + edge on the N6 side, lidar client behind srsUE (local 5G); --profile ran adds du- and cu-collector, --profile trace the packet taps
local-5g/        The local 5G testbed's OCUDU configs: du_zmq.yaml (odu, ZMQ radio) and cu_zmq.yaml (ocu)
lab/             Per-role compose files for the real testbed
  systemd/       units that start a role, or a WebRTC client, at boot and stop it at shutdown
  compose.{ue,edge,infra,du,cu,relay}.yml
  deploy.sh        rsync + build + up, per role
  ran-check.sh     on the DU or CU host: build, metrics transport, collector, admin view
  pkt-tap.yml      the packet tap each of ue, edge, du and cu runs as pkt-tap-<role>, when TRACE_IFACE is set
  ocudu/           build.sh (the fork's odu and ocu), host-check.sh, and the config files mec-cast adds to the DU's and CU's
  ric/             the near-RT RIC, one of two, side by side (ADR-0010, ADR-0012):
    oran-sc-ric.sh   the O-RAN SC RIC, pinned and run beside the repo
    flexric.sh       FlexRIC, built into mec-cast-flexric (flexric/Dockerfile)
  topology.example.yml  copy to topology.yml to declare the fleet (optional)
  ptp/             PTP units, config, and cross-host verification
```

To run the components one per terminal instead of all at once — and for
database access, log access, restarts, and retention — see
[docs/operations/deploy-manual.md](../docs/operations/deploy-manual.md).

## Local

```bash
make up-local        # RUN_ID is generated if unset
make logs
make down            # keeps the database; `make down-hard` deletes it
```

Knobs: `RUN_ID`, `NETEM_DELAY`, `NETEM_JITTER`, `NETEM_LOSS`, `NUM_POINTS`,
`RATE_HZ`, `SEED`.

The `netem` sidecar shares the lidar client's network namespace and impairs
its egress. That models the 5G uplink leg without touching host networking,
which is what lets the whole topology run unprivileged on a laptop.

## Lab

See [docs/operations/lab-topology.md](../docs/operations/lab-topology.md) for
the roles and addressing, and
[docs/operations/deploy-manual.md](../docs/operations/deploy-manual.md) for the
procedure. Deploy `infra` first.

`RUN_ID` matters only when running **without** the admin service: it is the
`trace_id` correlating UE, edge and RAN records, so it must then be identical
across every role. With the admin attached — the default in the lab — the run
id is minted for you and `RUN_ID` is ignored.

## What is this host running?

```bash
make version
```

Run it on any host, after any deploy. It reports the role, version and commit,
submodule pins, each running container with the commit its image was built
from, and PTP presence. It reads git, compose and the containers themselves —
never a file someone had to remember to update.

The line to watch for:

```
WARNING: a running image was built from a different commit than this checkout.
```

That is a host that was pulled but not redeployed, or redeployed from a stale
image. Measurements taken in that state cannot be attributed to the source in
front of you.

`deploy.sh` prints this report at the end of every deploy, and — because it
rsyncs without `.git` — leaves a `.deployed-version` stamp so a push-deployed
host can still answer. Full release and versioning story:
[RELEASING.md](../RELEASING.md).

## Published images (GHCR)

Every push to `main` that passes the test jobs publishes the ROS and RAN images to
GitHub Container Registry:

```
ghcr.io/morosev/mec-cast-ros:main      ghcr.io/morosev/mec-cast-ran:main
ghcr.io/morosev/mec-cast-ros:sha-<7>   ghcr.io/morosev/mec-cast-ran:sha-<7>
```

The repository is public, so lab hosts pull without credentials.

**Why this matters beyond convenience.** `deploy.sh` builds on each host, so
the UE and the edge can end up running images that differ in base-image
digest or package versions — an uncontrolled variable sitting underneath
every measurement. Pulling one published digest removes it, and replaces a
~1.4 GB build per host with a pull.

Pin a run to an exact image rather than tracking `:main`:

```bash
docker pull ghcr.io/morosev/mec-cast-ros:sha-1a2b3c4
```

```bash
docker tag ghcr.io/morosev/mec-cast-ros:sha-1a2b3c4 mec-cast-ros
```

The compose files reference the local tag `mec-cast-ros`, so retagging is
all that is needed — no compose edits, and `deploy.sh` still works unchanged
for anyone who prefers to build.

No setup is needed. Because the workflow publishes with `GITHUB_TOKEN` from
a public repository, the packages inherit public visibility — verified by
pulling all four tags with `docker logout ghcr.io` first, which is exactly
what a lab host does.

## Why compose and not Kubernetes

A handful of hosts, each running a few containers, operated by the people who
wrote them. Compose plus `rsync` is debuggable at 2am in the lab; a control
plane is not. Revisit if the host count grows past a handful or if the
platform ever needs to survive unattended.

## Control plane overlay

`compose/admin.yml` adds the admin service and points the nodes at it:

```bash
make up-admin
```

A third file rather than a service inside `local.yml`, because `local.yml` is
the Profile A data plane and `make up-local` must keep exercising the
standalone env-`RUN_ID` path. With `ADMIN_URL` set the nodes ignore `RUN_ID` —
the admin names the runs. Port 8099, no authentication; see
[docs/operations/admin-service.md](../docs/operations/admin-service.md).

In the lab the admin is part of the **infra** role, so no new role or deploy
target is needed.
