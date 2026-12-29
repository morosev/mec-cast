# Deploy manual

Getting mec-cast onto machines and keeping them current — local box and lab
testbed. The full command set, in the order you actually need it.

This is the **procedure**. What the roles are, which host runs which, and the
addressing live in [lab-topology.md](lab-topology.md); why the router sits on
the edge, why PTP is off the user plane, and the rest of the reasoning live in
the [ADRs](../architecture/adr/README.md). Day-to-day operation of a deployment
that already exists is [admin-manual.md](admin-manual.md).

- [Prerequisites](#prerequisites)
- [One-time setup per machine](#one-time-setup-per-machine)
- [Database backups (infra role)](#database-backups-infra-role)
- [Local deployment](#local-deployment)
- [Lab deployment](#lab-deployment)
- [Watching a run in the lab](#watching-a-run-in-the-lab)
- [The DU and CU — metrics taps, E2, the RIC and the xApp](#the-du-and-cu--metrics-taps-e2-and-the-ric)
- [Starting and stopping a role](#starting-and-stopping-a-role)
- [Updating to a new version](#updating-to-a-new-version)
- [Verifying what actually landed](#verifying-what-actually-landed)

## Prerequisites

One-time, on any machine that will run components:

```bash
bash scripts/bootstrap-dev.sh
```

Confirm the two things everything else assumes:

```bash
docker compose version && docker ps >/dev/null && echo "docker OK"
```

Two optional tools are referenced throughout and neither ships by default on
Ubuntu:

```bash
sudo apt install -y jq uuid-runtime
```

On macOS `uuidgen` is built in; only `jq` is missing:

```bash
brew install jq
```

`jq` only pretty-prints JSON — `python3 -m json.tool` is given as the
alternative everywhere it appears. `uuid-runtime` provides `uuidgen`; where it
is absent the scripts fall back to `/proc/sys/kernel/random/uuid`, which is
Linux-only. That is why every snippet reads `uuidgen || cat /proc/...` in that
order: it keeps them working on macOS.

### The UE role only: rerun

Rerun is how the point cloud is *looked at*. Nothing measured depends on it —
the default sink is `null`, which records the full round trip and draws
nothing — so it is a testing convenience and belongs on the UE alone.

**The SDK, inside the ROS image.** Only `mec_cast_render` imports it, and only
when `sink=rerun`. It is most of the image's weight — measured, 2.38 GB with it
against 1.4 GB without — so build without it on every role that never renders:

```bash
docker build -f deploy/docker/ros.Dockerfile --build-arg WITH_RERUN=0 -t mec-cast-ros .
```

Edge, DU, CU and infra never render. Leave the default (`WITH_RERUN=1`) on the UE.

**The viewer, on the UE host.** Separate from the SDK: this is the application
that displays the stream. Install it once, on the UE and nowhere else:

```bash
python3 -m venv ~/.rrviewer && ~/.rrviewer/bin/pip install "rerun-sdk==0.36.3"
```

On a Mac `python3` is 3.9, which rerun 0.36 does not support — use
`uv venv --python '>=3.10' ~/.rrviewer && uv pip install --python ~/.rrviewer/bin/python "rerun-sdk==0.36.3"`.

Match the version to the SDK the image pins (`>=0.36,<0.37` in
`ros.Dockerfile`) — a viewer from a different minor release may refuse the
recording. Watching a run is
[Watching a run in the lab](#watching-a-run-in-the-lab) below; on a laptop it
is [local-development.md](../guides/local-development.md#watching-it-live--the-native-viewer).

### Linux and macOS

The pipeline runs in containers and behaves identically. Only the host side
differs:

| | Linux | macOS |
|---|---|---|
| Default shell | bash | **zsh** — which is why the guides define `compose` as a function, never a `$COMPOSE` variable |
| Docker | daemon on the host | Docker Desktop or colima — **a VM that must be running first**; there is no group to add yourself to |
| `uuidgen` | `sudo apt install uuid-runtime` | built in — but prints **UPPERCASE**; pipe through `tr A-F a-f` when typing `RUN_ID=$(uuidgen)` by hand (`trace_id` matching is case-sensitive). `make up-local`, `run-experiment.sh` and the `.run-env` recipe already do |
| Python | 3.12 on Ubuntu 24.04 | Apple's **3.9** — too old for the telemetry wheel and for rerun; bootstrap installs uv and lets it supply 3.10+ |
| `jq` | `sudo apt install jq` | `brew install jq` |
| `watch` | built in | absent — use the `while` loop shown inline, or `brew install watch` |
| Listening sockets | `ss -ltn` | `lsof -iTCP -sTCP:LISTEN -n -P` |
| Open a URL | `xdg-open <url>` | `open <url>` |
| tmux | `sudo apt install tmux` | `brew install tmux` |

One macOS trap that is not really a difference: **start Docker Desktop before
the first command**, or everything fails with `Cannot connect to the Docker
daemon`. It is a VM and takes a moment.

### A fresh Mac

Verified on macOS 26, Apple Silicon, from a machine with nothing but the
Xcode Command Line Tools. Everything builds natively for arm64 — the ROS
image included — and `make test`, `make lint`, `make test-ros2` and
`make test-e2e` all pass.

1. **Homebrew** (needs your password, so run it yourself):

   ```bash
   /bin/bash -c "$(curl -fsSL https://raw.githubusercontent.com/Homebrew/install/HEAD/install.sh)"
   ```

   ```bash
   echo 'eval "$(/opt/homebrew/bin/brew shellenv)"' >> ~/.zprofile && eval "$(/opt/homebrew/bin/brew shellenv)"
   ```

2. **Docker Desktop**, then **launch it once**:

   ```bash
   brew install --cask docker && open -a Docker
   ```

   Until the first launch, `docker` exists but `docker compose` does not —
   `unknown command: docker compose` — because the app installs its CLI
   plugins on first start, into `~/.docker/cli-plugins`. Give it 8 GB of
   memory and 40 GB of disk in Settings → Resources; the ROS image alone is
   2.4 GB.

3. **Bootstrap.** Installs rustup and, since Apple's Python is 3.9, uv —
   both per user, no sudo:

   ```bash
   bash scripts/bootstrap-dev.sh
   ```

4. **Put both on PATH for new shells.** zsh reads neither `~/.profile` nor
   anything the installers wrote, so without this `make test` cannot find
   `cargo` in the next terminal:

   ```bash
   echo '. "$HOME/.cargo/env"; export PATH="$HOME/.local/bin:$PATH"' >> ~/.zprofile
   ```

Then `make test`, and `make test-all` for the container tier.

## One-time setup per machine

Three things bite on a host's first deploy, and each fails in a way that points
somewhere other than the cause.

**The remote user must be in the `docker` group.** Otherwise the deploy reaches
the build step and stops with:

```
permission denied while trying to connect to the docker API at unix:///var/run/docker.sock
```

That is the *remote* user, not yours. On each lab host, once:

```bash
sudo usermod -aG docker $USER
```

Group membership applies only to new sessions, so log out and back in. Verify
from your workstation before deploying anything:

```bash
ssh <user>@<host> docker ps
```

**Do not run `deploy.sh` under `sudo`.** It needs no root locally — it is
`rsync` plus a few `ssh` calls. Under `sudo` those run as root and use *root's*
SSH identity rather than yours, so a working key is ignored and every step
prompts for a password. It cannot help with the error above either, which is
enforced on the far side.

**Set up key authentication**, or every `ssh` call prompts:

```bash
ssh-copy-id <user>@<host>
```

Worth doing for its own sake: the last deploy step runs the version report on
the host so you see what landed, and that is easy to abandon at a fifth
password prompt.

## Database backups (infra role)

The infra role deploys a `backup` service alongside PostgreSQL. It is on by
default at a weekly cadence, so a deployment that sets nothing still gets
backups — and takes its first one immediately, which is what proves the
configuration works.

Set the directory at deploy time:

```bash
BACKUP_DIR=/srv/mec-cast-backups BACKUP_EVERY=24h \
  bash deploy/lab/deploy.sh infra ops@infra-host
```

`BACKUP_DIR` is a path on the **infra host**. Point it at a mounted share
(NFS, SMB, an attached disk) to land the dumps on another machine — the
service only needs a writable directory, and does not care what is behind it.

Two constraints worth knowing before choosing a path:

- **Keep it outside `~/mec-cast`.** This script rsyncs that tree with
  `--delete`; anything inside it that is not in the source is removed on the
  next deploy.
- **It is created as root** if it does not exist, because the backup container
  runs as root to write there. Pre-create it with the ownership you want if
  that matters on your host.

`BACKUP_EVERY`, `BACKUP_KEEP` and `BACKUP_CHECK_EVERY` are forwarded the same
way and can be changed later without redeploying — see
[admin-manual.md](admin-manual.md#backup-and-restore).

**This covers PostgreSQL only.** The per-frame CSVs live on whichever host
produced them and no schedule collects them; `scripts/collect-runs.sh` merges
them into one tree and can archive it, run by hand when a campaign ends.

## Local deployment

Everything on one machine, with `netem` standing in for the radio. One command:

```bash
make up-local
```

To drive runs from the admin page instead of `RUN_ID` in the environment:

```bash
make up-admin
```

With the return path and a renderer at the UE:

```bash
RUN_ID=$(uuidgen) RENDER_SINK=rerun NETEM_LOSS=0% PATTERN=sphere make up-render
```

Running the components one per terminal — which is what you want when one of
them misbehaves — is [local-development.md](../guides/local-development.md).

## Lab deployment

Five roles across the lab's hosts (six with the media profile's relay). Same
containers, different composition, and real 5G instead of `netem`. The roles, hosts and required environment are tabulated
in [lab-topology.md](lab-topology.md).

`RUN_ID` is required only when running **without** the admin — see
[Without the admin service](#without-the-admin-service). With the admin it is
ignored, and the run id is minted for you.

**Order matters: `infra` → `edge` → `cu` → `du` → `ue`.** Everything posts to
the logging service, and the UE dials the edge's middleware centre — the
Zenoh router or the Fast DDS Discovery Server. Start the UE last or it
retries against a centre that is not there yet. The CU goes before the DU
because the DU sets up F1 towards it.

**Choose the middleware once, for every role.** `MIDDLEWARE=zenoh` (default,
links `tcp` or `quic`) or `MIDDLEWARE=dds` (links `udp` or `tcp`), with
`MIDDLEWARE_LINK`, set identically on every host; `deploy.sh` forwards both
and picks the edge's compose profile from `MIDDLEWARE`. With DDS, also set
`DDS_INTERFACES` per host: the UE's 5G interface, the edge's N6 address. See
[middleware.md](../architecture/middleware.md).

```bash
MIDDLEWARE=dds MIDDLEWARE_LINK=udp DDS_INTERFACES=10.45.0.1 \
  INFRA_HOST=10.0.0.10 bash deploy/lab/deploy.sh edge ops@edge-host
```

### The scripted path

From your workstation, once per host:

```bash
INFRA_HOST=10.0.0.10 bash deploy/lab/deploy.sh infra ops@infra-host
```

```bash
INFRA_HOST=10.0.0.10 bash deploy/lab/deploy.sh edge ops@edge-host
```

```bash
INFRA_HOST=10.0.0.10 bash deploy/lab/deploy.sh cu ops@cu-host
```

```bash
INFRA_HOST=10.0.0.10 bash deploy/lab/deploy.sh du ops@du-host
```

```bash
EDGE_HOST=10.0.0.20 INFRA_HOST=10.0.0.10 bash deploy/lab/deploy.sh ue ops@ue-host
```

Each call rsyncs the repo (excluding `third_party/`, `runs/`, `target/`),
builds on the far side, runs that role's compose file, verifies PTP, and prints
the version report.

**Variables are read from your shell and forwarded.** An `export` does not
survive the SSH hop on its own, so `deploy.sh` collects them and passes them
explicitly. Missing ones fail immediately with a message naming the variable
and the role, rather than two minutes later as a compose interpolation error on
the far side.

Optional variables it forwards when set: `RUN_ID`, `PATTERN`, `NUM_POINTS`,
`RATE_HZ`, `SEED`, `RENDER_SINK`, `PUBLISH_RESULT`, `RESULT_RELIABILITY`,
`RESULT_QOS_DEPTH`, `ADMIN_URL`, `LIDAR_INSTANCES`, `RENDER_INSTANCES`,
`VIEWER_HOST`, `ZONE`, `PTP_DEVICE`, `POSTGRES_PASSWORD`, `METRICS_PORT`, `RELAY_PORT`, `DATASET`, `DATASET_START`, `DATASET_POINTS`, `DDS_MAX_MESSAGE_SIZE`, `DDS_HEARTBEAT_MS`,
`MECLOG_BUILD_CONTEXT`.

### Two roles on one machine

Supported. Service names do not collide, ports do not overlap, the PHC is
shared read-only by every role on the host (they all take the same
`PTP_DEVICE`), and `deploy.sh` passes no `--remove-orphans`, so deploying a
second role does not evict the first. Deploy them one after the other:

```bash
INFRA_HOST=10.0.0.10 bash deploy/lab/deploy.sh infra ops@small-lab-host
```

```bash
INFRA_HOST=10.0.0.10 bash deploy/lab/deploy.sh edge ops@small-lab-host
```

The version report on that host then lists both roles.

### The media relay

The media profile ([ADR-0015](../architecture/adr/0015-media-profile-relay.md))
adds one role, `relay`, usually beside `edge` on the edge host. It needs
`third_party/str0m` checked out and the address UEs reach it at:

```bash
git submodule update --init third_party/str0m
```

```bash
RELAY_PUBLIC_IP=10.45.0.1 INFRA_HOST=10.0.0.10 \
  bash deploy/lab/deploy.sh relay ops@edge-host
```

It listens on `RELAY_PORT` (default 8090), TCP and UDP. The sender and
receiver are the WebRTC client on two UEs, run natively, not deployed:
`make fetch-libwebrtc build-client` there, then `node client.js <config>`
with `mode` `relay`, `relay_url` `http://<RELAY_PUBLIC_IP>:8090`, and
`ADMIN_URL=ws://<infra>:8099/ws/node` in their environment
([client README](../../clients/webrtc_native/README.md#under-the-admin)).
All three then wait for a run: create one with profile `media` on the admin
page and press Start. Without the admin (`ADMIN_URL=` on the relay, none on
the clients), give the relay and the receiver the same `RUN_ID`.

### Without the admin service

The control plane is optional in the lab exactly as it is on a laptop. Pass an
**empty** `ADMIN_URL` and name the run yourself:

```bash
ADMIN_URL= RUN_ID=$(uuidgen) EDGE_HOST=10.0.0.20 INFRA_HOST=10.0.0.10 \
  bash deploy/lab/deploy.sh ue ops@ue-host
```

Two rules, and both are easy to get wrong silently:

- **`RUN_ID` must be identical on every role.** It becomes `trace_id`, the key
  that correlates UE, edge and RAN records for one experiment. Different values
  break nothing at runtime — the data simply cannot be joined, which you
  discover at analysis. Mint it once and paste the same value into each deploy.
- **`ADMIN_URL=` must be empty, not omitted.** Every role defaults it to a live
  address, so omitting it means "dial the admin" — and with no admin deployed
  the client waits for a Start that never comes while `RUN_ID` is ignored.

Empty is a real value here, which is why `deploy.sh` forwards variables that are
*set* rather than merely non-empty, and why the compose files use `${ADMIN_URL-…}`
rather than `${ADMIN_URL:-…}`: the `:-` form cannot tell empty from absent.

Deploying by hand on the host, the same thing:

```bash
ADMIN_URL= RUN_ID=<the-one-run-id> INFRA_HOST=10.0.0.10 EDGE_HOST=10.0.0.20 \
  docker compose -f deploy/lab/compose.ue.yml up -d --build
```

Confirm a node took the standalone path — it names the run in its first log
line, rather than reporting an admin connection:

```bash
docker compose -f deploy/lab/compose.ue.yml logs ue-agent | grep "streaming run"
```

### Doing it by hand on each host

The same thing without the script — which is what you want when debugging. SSH
in, then:

```bash
cd ~/mec-cast && export RUN_ID=<the-one-run-id-for-all-hosts>
```

**infra:**

```bash
docker compose -f deploy/lab/compose.infra.yml up -d --build
```

**edge** (`INFRA_HOST` is the infra host's management-LAN address — it serves both the logging service on `:8000` and the admin on `:8099`):

```bash
INFRA_HOST=10.0.0.10 docker compose -f deploy/lab/compose.edge.yml up -d --build
```

On DDS, the profile selects the Discovery Server instead of the router:

```bash
MIDDLEWARE=dds COMPOSE_PROFILES=dds DDS_INTERFACES=<edge N6 address> \
  INFRA_HOST=10.0.0.10 docker compose -f deploy/lab/compose.edge.yml up -d --build
```

**DU and CU** — also tell each to export its metrics; the sections are in
[`deploy/lab/ocudu/`](../../deploy/lab/ocudu/). The lab compose files set
`RAN_METRICS_SOURCE=ws`, which OCUDU needs; set `udp` or `auto` only for a
srsRAN 24.x build. The CU's `remote_control` is on 8011, so the two can share
a host. See [ran/collector](../../ran/collector/README.md).

```yaml
# srsRAN <= 24.x — UDP push          # srsRAN 25.04+ — WebSocket
metrics:                             metrics:
  enable_json_metrics: true            enable_json: true
  addr: <du-host>                    remote_control:
  port: 55555                          enabled: true
                                       bind_addr: 127.0.0.1
                                       port: 8001    # the CU: 8011
```

```bash
INFRA_HOST=10.0.0.10 docker compose -f deploy/lab/compose.cu.yml up -d --build   # on the CU host
INFRA_HOST=10.0.0.10 docker compose -f deploy/lab/compose.du.yml up -d --build   # on the DU host
```

**UE** (`EDGE_HOST` must be reachable across the UPF):

```bash
INFRA_HOST=10.0.0.10 EDGE_HOST=10.0.0.20 docker compose -f deploy/lab/compose.ue.yml up -d --build
```

On DDS, add `MIDDLEWARE=dds` (and `MIDDLEWARE_LINK`, if not `udp`) and
`DDS_INTERFACES=<the UE's 5G interface>`, matching the edge.

To run one in the foreground for debugging, drop `-d` and name the service.

### Watching a run in the lab

Watching a run needs **two roles configured**, because the picture is drawn on
the UE from data the edge has to be told to send.

The edge sends the processed cloud back only when asked. `PUBLISH_RESULT` is
read by the edge node and by nothing else — setting it on the UE deploy does
nothing at all, since `compose.ue.yml` never reads it:

```bash
PUBLISH_RESULT=1 INFRA_HOST=10.0.0.10 bash deploy/lab/deploy.sh edge ops@edge-host
```

Then the UE, which runs the renderer and serves the stream:

```bash
RENDER_SINK=rerun RENDER_INSTANCES=1 \
  EDGE_HOST=10.0.0.20 INFRA_HOST=10.0.0.10 \
  bash deploy/lab/deploy.sh ue ops@ue-host
```

Get the order wrong and nothing complains: a renderer with no return path sits
healthy, subscribed and empty, which the admin page reports as
`WF_RENDER_STARVED`. It is the commonest way to end up with a working renderer
showing nothing.

Then watch, with the viewer installed on the UE:

```bash
ssh -X ops@ue-host '~/.rrviewer/bin/rerun --port auto rerun+http://localhost:9877/proxy'
```

`ssh -X` because a lab UE has no display of its own; the window opens on your
workstation. That needs `xauth` on the UE and an X server on your side — WSLg
provides one on Windows, as does any Linux desktop.

**`--port auto` is not optional.** Without it the viewer defaults to 9876,
finds the render node's own web server already listening there, decides
another viewer is running, streams its data to that instead, and exits looking
like it did nothing.

If `ssh -X` is unavailable, forward the stream port and run a viewer on your
workstation instead — but that means installing rerun there too, which is the
thing this section is trying to avoid:

```bash
ssh -L 9877:localhost:9877 ops@ue-host
```

Every rerun run also writes `runs/<RUN_ID>/render-0/session.rrd` on the UE.
Copying that back and opening it locally needs no live connection at all, and
is usually the better answer for a campaign you want to review later.

### PTP — before trusting any cross-host number

Lab roles mount `/dev/ptp0`. Cross-host latency means nothing unless the clocks
are disciplined:

```bash
bash deploy/lab/ptp/verify-ptp.sh
```

Run it on **every** measuring host. `deploy.sh` runs it for you and warns on
failure. Every snapshot also records `context.ptp.reliable`, so a bad run can
be filtered afterwards — but noticing during the run is far cheaper. The
reasoning is [ADR-0003](../architecture/adr/0003-ptp-on-management-lan.md); the
setup is [deploy/lab/ptp/](../../deploy/lab/ptp/README.md).

### The DU and CU — metrics taps, E2 and the RIC

Do this once when bringing up the RAN side, and again after **every DU or CU
software upgrade**: the metrics schema, the transport and the E2 behaviour
all change between releases
([ADR-0010](../architecture/adr/0010-two-ran-sources.md)).

The DU and CU are **OCUDU**'s `odu` and `ocu`. OCUDU is the successor of
srsRAN Project, whose GitHub
repository was archived on 2026-06-01 (development moved to
`gitlab.com/ocudu/ocudu` in December 2025). The keys below are the same in
srsRAN 25.04+ and OCUDU 26.10. Every step was verified end to end on an
OCUDU 26.10-line build on the single-host testbed
([guides/local-5g-ocudu.md](../guides/local-5g-ocudu.md), which also lists
where OCUDU differs from srsRAN, in its §3.7). Rehearse an upgrade there
before taking it to the lab. That testbed runs `odu` and `ocu` split over F1
on loopback, each with its collector, as the lab does; the lab's USRP and an
F1 between two hosts have not run yet.

**To put mec-cast's own OCUDU build on the DU and CU hosts**, which packet
tracing needs, follow [lab-ocudu.md](lab-ocudu.md); it covers steps 1 to 3.

**1. Configure the DU and the CU.** Pass mec-cast's files after your own
config: OCUDU reads several `-c` files, and the last one wins, key by key.

```bash
odu -c <your du.yml> -c deploy/lab/ocudu/du.mec-cast.yml   # on the DU host
ocu -c <your cu.yml> -c deploy/lab/ocudu/cu.mec-cast.yml   # on the CU host
```

They hold the metrics and the trace exporter, which is off. The exporter's
section is the fork's: remove it from a copy for any other OCUDU. RAN control
(steps 6 to 8) needs two more files, **copied and edited** for your network:
[`du.ran-control.yml`](../../deploy/lab/ocudu/du.ran-control.yml) and
[`cu.ran-control.yml`](../../deploy/lab/ocudu/cu.ran-control.yml). In all:

- `metrics.enable_json`, the metrics layers and `remote_control` (the DU on
  8001, the CU on 8011), or the commented UDP block for 24.x and older;
- for RAN control, on the DU, `e2:` pointing at the infra host, and
  `pcap.e2ap_enable` for the capture;
- for RAN control, the slice for SST 1 / SD 1: a `cell_cfg.slicing` entry on
  the DU, and `sd: 1` in the CU's `tai_slice_support_list`. The core must
  match it ([The slice](#the-slice-ran-control-acts-on)).

Restart the CU, then the DU.

**2. Start the collectors** on the DU and CU hosts as usual (`deploy.sh du …`,
`deploy.sh cu …`). The lab compose files set `RAN_METRICS_SOURCE=ws`, which
OCUDU needs.

**3. Check them, from the repo on each host:**

```bash
INFRA_HOST=10.0.0.10 bash deploy/lab/ran-check.sh du    # on the DU host
INFRA_HOST=10.0.0.10 bash deploy/lab/ran-check.sh cu    # on the CU host
```

Each reports:
- the build's version, and so which transport to expect;
- whether `remote_control` is listening;
- the collector's log, which says which transport `auto` locked onto;
- the admin's view of the node: `source`, `metrics_transport`, `ws_last_error`,
  `ptp_enabled`, counters;
- the newest run on disk.

Record the version it prints in [lab-topology.md](lab-topology.md).

**4. Start a short run** from the admin page with the LiDAR UE attached and
streaming, about 2 minutes. Then rerun `ran-check.sh`. Step 5 should show
`reports.jsonl` with one layout and a count that matches `samples.csv`.

**5. Capture the fixtures.** Each collector keeps every report verbatim in
`runs/<run_id>/ran-du/reports.jsonl` or `ran-cu/reports.jsonl`, so a fixture
is a copy:

```bash
bash scripts/ran-fixture.sh <run_id> <version> <udp|ws>               # the DU's
RAN_NODE=cu bash scripts/ran-fixture.sh <run_id> <version> <udp|ws>   # the CU's
```

This writes `ran/collector/testdata/srsran_<version>.lab.jsonl` (`.cu.lab.jsonl`
for the CU) and its provenance sidecar, then runs the fixture tests on it. Commit both, naming the
version.

**6. The E2 path — RIC on the infra host.** There are two near-RT RICs, side
by side, with the same subcommands (`up`, `status`, `kpm`, `xapp`, `down`) and
the same variables ([ADR-0012](../architecture/adr/0012-two-near-rt-rics.md)).
Run **one per host at a time**: both listen on E2 SCTP 36421, and each script
refuses to start while the other runs.

| | `deploy/lab/ric/oran-sc-ric.sh` | `deploy/lab/ric/flexric.sh` |
|---|---|---|
| RIC | srsRAN's oran-sc-ric, pinned commit, cloned beside the repo (AGPL) | FlexRIC v3.0.0 (OAI CSSL), built into the `mec-cast-flexric` image |
| xApp adapter | `E2_ADAPTER=osc`, inside the RIC's xApp runner | `E2_ADAPTER=flexric`, through `mec-cast-e2-bridge` |
| KPM style | 2 (one UE, E2 UE id 0) | 4 (every UE in the slice, per UE) |
| PRB-quota slice | hard-coded PLMN 00101 / SST 1 / SD 1 | `FLEXRIC_SLICE`, default `00101:1:1` |
| Against OCUDU | verified end to end | verified against FlexRIC's emulated gNB only; first lab test pending |

**6a. With oran-sc-ric.** It runs beside the repo at a pinned commit, never
inside it (AGPL):

```bash
sudo modprobe sctp                    # once per host: E2 is SCTP
bash deploy/lab/ric/oran-sc-ric.sh up         # clones ~/oran-sc-ric at the pin, publishes SCTP 36421
bash deploy/lab/ric/oran-sc-ric.sh status     # the DU should appear as CONNECTED
KPM_SECONDS=30 bash deploy/lab/ric/oran-sc-ric.sh kpm   # stock KPM monitor, style 2, under runs/ric/
```

If the DU connects and then drops, the RIC refuses a reconnect for 60 s, so
restart the DU *after* the RIC.

The defaults are the ones OCUDU 26.10 accepts: report style 2 for E2 UE id 0,
and five metrics (`DRB.UEThpDl`, `DRB.UEThpUl`,
`DRB.RlcSduTransmittedVolumeDL`, `DRB.RlcSduTransmittedVolumeUL`,
`DRB.RlcPacketDropRateDl`). Style 5 needs at least two UE ids. A single
unsupported metric refuses the **whole** subscription:
`DRB.PacketSuccessRateUlgNBUu`, which srsRAN listed, did exactly that. `kpm`
ends with submgr's verdict. A refusal reads
`RICSubscriptionFailure … Cause:6, Value 0`, and the DU log says
`Action not supported`. Test a list before relying on it:

```bash
METRICS=DRB.UEThpDl,DRB.UEThpUl KPM_SECONDS=20 bash deploy/lab/ric/oran-sc-ric.sh kpm
```

`oran-sc-ric.sh` writes `runs/ric/` as you. If the containers created `runs/` as
root, it says so: `sudo chown $USER: runs` once. When `kpm` prints indications, copy the DU's
`/tmp/du_e2ap.pcap` and the `runs/ric/kpm-*.log` beside the run. Those are
the E2 fixtures the xApp phase starts from.

**6b. With FlexRIC.** Stop oran-sc-ric first if it runs
(`oran-sc-ric.sh down`). Everything runs in the `mec-cast-flexric` image with
host networking, so the DU's `e2:` block is the same as for oran-sc-ric
(`addr: <infra host>`, port 36421):

```bash
sudo modprobe sctp                              # once per host: E2 is SCTP
bash deploy/lab/ric/flexric.sh up               # builds the image the first time (minutes), starts nearRT-RIC
bash deploy/lab/ric/flexric.sh emu              # optional: FlexRIC's emulated gNB, a smoke test with no radio
bash deploy/lab/ric/flexric.sh status           # the emulator or the DU, CONNECTED
docker rm -f mec-cast-flexric-emu               # stop the emulator before the real DU connects
KPM_SECONDS=30 bash deploy/lab/ric/flexric.sh kpm
```

- **`kpm` is not a stock monitor.** FlexRIC's own KPM monitor subscribes to
  every report style the DU offers and cannot build styles 2, 3 and 5, so it
  is no first test against OCUDU. `flexric.sh kpm` goes through
  `mec-cast-e2-bridge`, the code the xApp uses, with the same style and
  metrics, and ends with a verdict: `subscribed, N indication(s) received`
  or `subscription refused: <why>`.
- **Style 4.** Per UE, every UE whose slice SST matches `FLEXRIC_SLICE`
  (default SST 1). The bridge checks the metric list against what the DU
  advertised in its E2 setup and refuses an unsupported one by name, before
  sending anything. FlexRIC v3.0.0 would abort on the DU's own refusal.
- **The first lab test, step by step.** Each step proves one part, and says
  which when it fails:

  | Step | Proves |
  |---|---|
  | `status` lists the DU as CONNECTED | E2 setup: FlexRIC's E2AP v3 against OCUDU |
  | `kpm` verdict `subscribed`, indications arrive | the bridge's style-4 subscription with its S-NSSAI condition, and its decoding of OCUDU's indications |
  | step 7: `ran-kpm/kpi.csv` fills | the xApp through the bridge, against the admin |
  | step 8: `control.csv` reads `ack` | the bridge's RC parameter tree for the PRB quota |

  If `kpm` reports `the E2 node does not offer <metric> in report style 4`,
  test a shorter list (`METRICS=DRB.UEThpDl,DRB.UEThpUl`). If the bridge exits
  right after subscribing, FlexRIC aborted on the DU's refusal: the DU's E2
  log (`grep '\[E2'` in the file its `log.filename` names) says why.
- **Its log:** `bash deploy/lab/ric/flexric.sh logs ric`.

**7. The mec-cast xApp.** Only after the stock `kpm` worked in step 6, so that
a failure here is ours and not the E2 path's. Stop `kpm` with Ctrl-C first,
then run the xApp inside the RIC's runner with the `osc` adapter
([ran/xapp](../../ran/xapp/README.md)):

```bash
INFRA_HOST=10.0.0.10 bash deploy/lab/ric/oran-sc-ric.sh xapp      # foreground; -d to detach
INFRA_HOST=10.0.0.10 bash deploy/lab/ric/flexric.sh xapp          # the same, on FlexRIC
```

`oran-sc-ric.sh` passes the same `STYLE`, `METRICS` and `UE_IDS` to the xApp as its
defaults; the run params `kpm_style`, `kpm_metrics` and `kpm_ue_ids` override
them per run.

- **The admin page** shows the node `xapp-<host>-0` with `e2_connected=true`.
  Without it you get `WF_XAPP_NO_E2`, whose remedy is the DU's `e2:` block.
- **A refused subscription** shows in the node's `kpm_error` ("rejected"),
  together with `WF_KPM_SILENT`. The xApp retries after 60 s, since the same
  request would be refused again. The cause is the metric list or the style,
  as in step 6. On FlexRIC the reason is named, e.g. `the E2 node does not
  offer DRB.RlcSduTransmittedVolumeDL in report style 4`.
- **On FlexRIC** the node's `adapter` reads `flexric`, KPM rows come from
  style 4 (every UE in the slice), and `flexric.sh logs xapp` shows the
  xApp and the bridge together.
- **Start a 2-minute run.** Expect `runs/<id>/ran-kpm/kpi.csv` and
  `indications.jsonl`. `WF_KPM_SILENT` means subscribed but nothing arriving:
  check the UE is attached and carrying traffic.
- **Parity:** `WF_RAN_SOURCES_DISAGREE` must *not* appear while traffic is
  steady. If it does with a constant ratio, the KPM unit is wrong — the
  catalogue's *verify* column (`ran/schema/metrics.md`). Fix the scale in both
  normalisers and `vectors.json`.
- **Join the two sources:**

  ```bash
  python3 tools/ran_join.py runs/<id>                 # JSON tap
  python3 tools/ran_join.py runs/<id> --source kpm    # KPM
  ```

**8. The first control.** A short run with a policy, before any campaign
([ADR-0011](../architecture/adr/0011-run-scoped-ran-control.md)):

```bash
curl -s -X POST http://$INFRA_HOST:8099/api/v1/runs -H 'Content-Type: application/json' \
  -d '{"label":"rc-smoke","params":{"ran_policy":{"ue":0,"max_prb_ratio":30,"dedicated_prb_ratio":0,"schedule":[{"t_s":30,"max_prb_ratio":100}]}}}'
```

Start it on the admin page, with the LiDAR UE streaming.

- **`ran-kpm/control.csv`** must read `apply:sent, apply:ack, step@30s:…,
  revert-run-stop:…`. `failed,RIC_CONTROL_FAILURE` means the DU has no
  slice matching oran-sc-ric's hard-coded PLMN 00101 / SST 1 / SD 1, and the
  admin raises `WF_POLICY_NOT_APPLIED`. The DU log shows
  `Slice-level PRB quota Control Request … SST:1, SD:1` followed by
  `Sending E2 RIC Control Failure`. Fix it as in
  [The slice](#the-slice-ran-control-acts-on). On FlexRIC the slice is
  `FLEXRIC_SLICE` (PLMN:SST:SD, default `00101:1:1`), so it can also be made
  to match the DU instead; the RAN, the core and the subscriber must still agree.
- **`dedicated_prb_ratio`.** The control OCUDU acknowledged used 0. The
  default of 100 was only tried before the slice was fixed, so it has not
  been tested since. Pass 0 until it has.
- **The JSON tap's** `ue.dl_throughput_bps` in `runs/<id>/ran-du/kpi.csv` should drop under
  the cap and recover at 30 s. That is the effect, seen by the source that did
  not cause it.
- **E2 UE id 0** is the first UE the agent knows. Confirm it is the LiDAR UE
  before trusting a cap on it.
- **Check `ue.ul_throughput_bps` too.** oran-sc-ric describes the quota as a
  *downlink* limit, and the LiDAR traffic is uplink. Which direction it really
  limits is calibration step 0.1 of the
  [research protocol](../research/protocol.md); record what you see.

#### The slice RAN control acts on

oran-sc-ric's PRB-quota encoder names one slice: PLMN 00101, SST 1, SD 1
(`0x000001`). It cannot be configured. OCUDU applies the quota to a scheduler
slice in `cell_cfg.slicing` whose S-NSSAI matches **exactly**, SD included.
srsRAN matched on SST alone, so oran-sc-ric's own reference config has no SD,
and copying it fails on OCUDU. The UE's traffic must also belong to that
slice, or the cap applies to an empty one. That means four places:

| Where | What |
|---|---|
| DU | `cell_cfg.slicing: [{sst: 1, sd: 1, sched_cfg: {min_prb_policy_ratio: 0, max_prb_policy_ratio: 100}}]` ([`du.ran-control.yml`](../../deploy/lab/ocudu/du.ran-control.yml)) |
| CU | `cu_cp.amf.supported_tracking_areas[].plmn_list[].tai_slice_support_list: [{sst: 1, sd: 1}]` ([`cu.ran-control.yml`](../../deploy/lab/ocudu/cu.ran-control.yml)) |
| Core (Open5GS) | `sd: 000001` under every `sst: 1`: the AMF's `plmn_support.s_nssai`, and the NSSF and SMF slice entries if present (`/etc/open5gs/*.yaml` on a package install). Restart the core |
| Subscriber | WebUI → the UE's IMSI → slice SST 1, SD `000001` |

After the change the UE must register and get its PDU session as before. If
it does not, the four places disagree. Adding `slicing:` without the SD was
tried and is not enough.

### The packet taps

A packet tap ([`ran/pkt-tap`](../../ran/pkt-tap/README.md)) records every IP
packet at one point of the user plane, so a packet can be followed from the UE
to the edge. Each of the ue, edge, du and cu roles can run one, `pkt-tap-<role>`
([`deploy/lab/pkt-tap.yml`](../../deploy/lab/pkt-tap.yml)). It is deployed
when `TRACE_IFACE` is set for the role, which adds the compose profile
`trace`:

| Role | `TRACE_IFACE` |
|---|---|
| ue | the modem's interface: `wwan0`, `rmnet_data0` |
| du | the F1-U interface |
| cu | F1-U and N3, comma separated |
| edge | N6 |

```bash
TRACE_IFACE=wwan0 EDGE_HOST=<edge> INFRA_HOST=<infra> bash deploy/lab/deploy.sh ue <user@host>
```

- `route:<peer address>` names the interface the route to that peer leaves
  by, e.g. `route:<UPF N3 address>` on the CU host.
- `TRACE_FILTER` narrows what is recorded: `udp:7400-7600,gtpu` for ROS 2 on
  DDS, plus `tcp:7448` for Zenoh (its router's port). Empty records every IP packet.
- `TRACE_PDCP_SN_BITS` must match the CU's `qos[].pdcp.{tx,rx}.sn`; OCUDU's
  default is 18.
- Turn off GRO, LRO, TSO and GSO on the traced Ethernet interfaces
  (`ethtool -K <if> gro off lro off tso off gso off`): offloads merge or split
  packets around the tap, and their fingerprints then match nowhere.
- PTP must be locked on every traced host: the segments between hosts are
  differences of their clocks.
- The taps and the DU's and CU's collectors also send their rows to
  trace-join on the infra host (`TRACE_JOIN_ADDR`, default `INFRA_HOST`;
  UDP 55620 must reach it). trace-join posts each frame's and each second's
  path delays to the logging service and writes `runs/<run_id>/trace-join/`
  there ([ran/trace-join](../../ran/trace-join/README.md)). Set
  `TRACE_JOIN_ADDR=` to send nothing.

The admin shows each tap as `pkt-<host>-<site>`. It records only during a run,
into `runs/<run_id>/pkt-<site>/`; after `collect-runs.sh`,
`python3 tools/pkt_join.py runs/<run_id>` prints each segment. The taps ran
on the single-host testbed
([guides/local-5g-ocudu.md, 2.7](../guides/local-5g-ocudu.md#27-optional-the-packet-taps));
in the lab they have not run yet. A later deploy of the role without
`TRACE_IFACE` leaves a running tap alone: stop it with
`docker compose -f deploy/lab/compose.<role>.yml stop pkt-tap-<role>`.

## Starting and stopping a role

**Set the role's variables on the host first.** Compose interpolates the whole
file before it does anything, so `${INFRA_HOST:?}` stops even a read-only
command:

```
error while interpolating services.ue-agent.environment.ADMIN_URL:
required variable INFRA_HOST is missing a value: set INFRA_HOST
```

That is `docker compose ps` failing, not a broken deployment. Put the values
and a shorthand in `~/mec-cast/.run-env` on that host, once:

```bash
cat > .run-env <<'EOF'
export INFRA_HOST=10.0.0.10
export EDGE_HOST=10.0.0.20
export MIDDLEWARE=zenoh MIDDLEWARE_LINK=tcp COMPOSE_PROFILES=zenoh   # as deployed
compose() { docker compose -f deploy/lab/compose.ue.yml "$@"; }
EOF
source .run-env
```

Use the role's own file, and `source` it in each terminal — a function defined
in a subshell dies with it. `.run-env` is gitignored and is excluded from the
deploy rsync, so it survives `deploy.sh`; nothing else you leave in
`~/mec-cast` will.

On the host, per role:

```bash
docker compose -f deploy/lab/compose.$ROLE.yml up -d
```

```bash
docker compose -f deploy/lab/compose.$ROLE.yml stop
```

```bash
docker compose -f deploy/lab/compose.$ROLE.yml restart edge
```

`stop` is graceful — 10 s by default. The recorders flush on shutdown, so give
them room when the run has data worth keeping:

```bash
docker compose -f deploy/lab/compose.$ROLE.yml stop -t 15
```

Tearing a role down completely, keeping the database:

```bash
docker compose -f deploy/lab/compose.$ROLE.yml down --remove-orphans
```

**Never add `-v` on the infra host.** That deletes the `pgdata` volume — every
aggregated snapshot of every run. Take a dump first; see
[admin-manual.md](admin-manual.md#backup-and-restore).

## Updating to a new version

Per host, per role. Do `infra` first — the edge and UE post snapshots to it.

```bash
cd ~/mec-cast && git fetch --tags && git checkout platform-v0.4.0
```

```bash
git submodule update --init --recursive
```

**The submodule step is not optional.** `git checkout` moves the pins but not
the working trees, so skipping it leaves the logging service at whatever commit
it was on — a mismatch that surfaces later as a schema rejection. See
[logging-submodule.md](logging-submodule.md).

```bash
docker compose -f deploy/lab/compose.$ROLE.yml up -d --build
```

Then confirm on that host:

```bash
make version
```

The version and commit should read `platform-v0.4.0`, and every container
should say **matches this checkout**. If one reports a different commit, its
image was cached from before the checkout — rebuild that service with
`--no-cache`, or pull the published `sha-` tag for the release.

Deploying from a workstation does all of this in one command and prints the
same report at the end:

```bash
bash deploy/lab/deploy.sh edge ops@edge-host
```

Re-running it rsyncs, rebuilds and restarts that role, which is also how you
keep hosts in sync after any change. Deploy `infra` first when the change
touches the logging schema.

### Once: a host that ran the `gnb` role

The `gnb` role is now two roles, `du` and `cu`, and a checkout of this version
has no `compose.gnb.yml`. On a host deployed before the change, retire the old
role before deploying the new ones. If the host started its role at boot
([admin manual](admin-manual.md#a-systemd-unit-per-role-linux)), disable that
unit and keep its settings for the DU:

```bash
sudo systemctl disable --now mec-cast-role@gnb
```

```bash
sudo mv /etc/mec-cast/gnb.env /etc/mec-cast/du.env
```

Then remove the old collector, which no compose file names any more:

```bash
docker rm -f lab-ran-collector-1
```

In `du.env`, `GNB_METRICS_SOURCE` and `GNB_METRICS_WS` are now
`RAN_METRICS_SOURCE` and `RAN_METRICS_WS`; the old names are ignored. Deploy
`du`, and `cu` on the host that runs `ocu`
([the DU and CU](#the-du-and-cu--metrics-taps-e2-and-the-ric)), then enable
`mec-cast-role@du` and `mec-cast-role@cu` where the role should start at boot.
Runs recorded before the change keep their RAN data in `ran/`, and
`tools/ran_join.py` reads `ran-du/`: rename the folder once per run.

## Verifying what actually landed

```bash
make version
```

Role or roles, version, commit, submodule pins, every running container with
the commit its image was built from, and whether PTP is present. It inspects
git, compose and the containers rather than reading a version someone wrote
down, so it stays right on a host that was pulled but not redeployed — and says
so:

```
WARNING: a running image was built from a different commit than this checkout.
```

Treat that as a stop. Measurements taken in that state cannot be attributed to
the code in front of you. Redeploy the role, or pull the matching image tag.

A host deployed by `deploy.sh` has no `.git` (it is excluded from the rsync),
so the report falls back to the `.deployed-version` stamp the deploy leaves
behind. Hosts you `git pull` keep their checkout and never consult it.

### Pre-campaign checklist

1. `bash deploy/lab/ptp/verify-ptp.sh` on UE, edge, DU and CU — all must pass.
2. `curl -sf http://$INFRA_HOST:8000/health/ready`
3. Confirm the DU and the CU export metrics where their collectors read them:
   `metrics.enable_json` plus `remote_control`, port 8001 on the DU and 8011
   on the CU (`deploy/lab/ocudu/`). The admin's `du` and `cu` nodes show
   `source`, `metrics_transport` and `ws_last_error` in their status.
4. One short smoke run; confirm `runs/<id>/{pub-0,edge-0,ran-du,ran-cu}/samples.csv` all
   appear and `context.ptp.reliable` is `true` in the snapshots.

Step 4 is what catches a mis-set `RUN_ID` before it costs you a campaign.

## See also

- [admin-manual.md](admin-manual.md) — operating a deployment that already exists
- [lab-topology.md](lab-topology.md) — roles, hosts, addressing
- [local-development.md](../guides/local-development.md) — running components by hand on a laptop
- [deploy/README.md](../../deploy/README.md) — what is in the deploy tree
