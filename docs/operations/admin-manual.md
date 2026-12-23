# Admin manual

Operating a deployment that already exists: what `up` and `down` actually do,
reading logs, starting and stopping one service, reaching the database, backup,
and the routine tasks that keep a testbed healthy.

Getting the software onto machines is [deploy-manual.md](deploy-manual.md).
The admin **service** — its protocol, run states, findings and the meaning of
each `WF_*` code — is [admin-service.md](admin-service.md); this page is the
procedures, not the reference.

- [Cheat sheet](#cheat-sheet)
- [What up and down actually do](#what-up-and-down-actually-do)
- [Starting and stopping one service](#starting-and-stopping-one-service)
- [Where the data lives](#where-the-data-lives)
- [Reading logs](#reading-logs)
- [Getting inside a container](#getting-inside-a-container)
- [Running with the admin service](#running-with-the-admin-service)
- [Accessing the database](#accessing-the-database)
- [Backup and restore](#backup-and-restore)
- [Retention and disk](#retention-and-disk)
- [Checking system status](#checking-system-status)
- [Restarting and recovering](#restarting-and-recovering)
- [Starting at boot, stopping at shutdown](#starting-at-boot-stopping-at-shutdown)
- [Troubleshooting](#troubleshooting)

## Cheat sheet

`compose` below is the project's file set. Locally that is two files; define it
once as a shell **function**, never a variable — a variable holding a string of
arguments only word-splits in bash, and zsh (the macOS default) does not:

```bash
compose() { docker compose -f deploy/compose/logging.yml -f deploy/compose/local.yml "$@"; }
```

In the lab substitute `docker compose -f deploy/lab/compose.<role>.yml`.

| Want | Command |
|---|---|
| What is this host running? | `make version` |
| Everything up, background | `compose up -d` |
| Everything down, keep data | `make down` |
| Everything down, **delete the database** | `make down-hard` |
| One service, foreground, its logs | `compose up --no-deps <svc>` |
| Follow all logs | `make logs` |
| Follow one service | `compose logs -f <svc>` |
| Last 50 lines | `compose logs --tail 50 <svc>` |
| Restart one service | `compose restart <svc>` |
| Rebuild one after a code change | `compose up -d --build <svc>` |
| Shell inside a container | `docker exec -it compose-edge-1 bash` |
| One-shot command in a container | `docker exec compose-edge-1 ls -la /runs` |
| psql | `docker exec -it compose-postgres-1 psql -U postgres -d mec_cast_logs` |
| Is the backend healthy? | `curl -s localhost:8000/health/ready` |
| Is data arriving? | `wc -l runs/$RUN_ID/*/samples.csv` |
| Resource use per container | `docker stats --no-stream` |
| Service name vs container name | `docker ps --format 'table {{.Names}}\t{{.Image}}\t{{.Status}}'` |

**Service name vs container name** trips everyone once: compose commands take
the *service* (`postgres`), raw `docker` commands take the *container*
(`compose-postgres-1` — project, service, replica).

**And the project differs between the two topologies.** Compose names it after
the directory holding the compose file, so the same service is
`compose-postgres-1` locally (`deploy/compose/`) and **`lab-postgres-1`** on a
lab host (`deploy/lab/`). Every `docker exec` below is written for local; on a
lab host substitute the `lab-` prefix, or avoid the question entirely by naming
the service instead:

```bash
docker compose -f deploy/lab/compose.infra.yml exec postgres psql -U postgres -d mec_cast_logs
```

```bash
docker ps --format '{{.Names}}'
```

## What up and down actually do

> `compose` is the shell function defined under [Cheat sheet](#cheat-sheet).

| Command | Effect |
|---|---|
| `compose up -d` | create and start every service, background |
| `compose up --no-deps <svc>` | one service only, foreground, streaming its logs |
| `compose stop <svc>` | SIGTERM, container kept |
| `compose start <svc>` | start a stopped container |
| `compose restart <svc>` | stop + start, **same** container and same environment |
| `compose down` | stop and remove containers and the network |
| `compose down -v` | …**and delete volumes, which is the database** |

Three consequences worth knowing before you need them.

**`down` keeps your data; `down-hard` does not.** `make down` removes
containers and leaves the `pgdata` volume alone, so every aggregated snapshot
survives. `make down-hard` deletes it — every logged snapshot of every run.
Per-frame CSVs live in a bind mount under `runs/` and survive either way, so a
`down -v` loses exactly half the picture, silently. Accumulation is harmless by
design: every query is scoped by `trace_id = RUN_ID`.

**`make down` is enough whichever `up-*` you ran.** It passes
`--remove-orphans`, which sweeps containers belonging to the project but not
named in its files — so it tears down the admin and the renderer too. There is
deliberately no `down-admin` or `down-render`.

**`restart` does not pick up environment or code changes.** A running container
keeps the environment it was *created* with. To change either:

```bash
compose up -d --force-recreate --no-deps edge
```

For a code change, rebuild the shared image first — the client and edge both
use it:

```bash
make build-ros2 && compose up -d edge lidar-client
```

## Starting and stopping one service

> `compose` is the shell function defined under [Cheat sheet](#cheat-sheet).

```bash
compose up --no-deps postgres
```

`--no-deps` is what makes this "one service": without it compose helpfully
starts the dependencies too.

**`Ctrl-C` in an attached `up` stops the container**, including one that was
already running before you attached. There is no detach-without-stopping for
`up`. When you want the container left alone, read its logs instead:

```bash
compose logs -f postgres
```

Graceful stop, with room for the recorders to flush:

```bash
compose stop -t 15 lidar-client edge
```

## Where the data lives

A run is written to **two stores with different granularity**, and neither is
a copy of the other.

| | Per-frame CSV | PostgreSQL |
|---|---|---|
| Written by | every recorder, one row per frame | every recorder, one row per window |
| Cadence | 10 rows/s at 10 Hz | one row per `interval_s` (2 s) |
| Lives on | each node's **own host**, `runs/<RUN_ID>/<site>/samples.csv` | the infra host |
| Holds | 16 columns of raw stamps and derived delays | aggregates over the window |
| Spans hosts | no | **yes** |

At 10 Hz that is **20 frames collapsed into one row** — roughly 20:1, and the
individual frames are not recoverable from it.

The CSV carries every stamp:

```
seq, modality, kind, site, capture_ns, send_ns, recv_ns, process_done_ns,
payload_bytes, aux_ns, network_ns, e2e_ns, processing_ns, sender_ns,
encode_ns, decode_ns
```

The database carries nine numbers per metric — `count, min, max, mean,
stddev, p50, p90, p99, last` for each of `e2e`, `network`, `processing` and
`sender`, and `encode` and `decode` at a node that codes — plus PTP state, drop counters and the sequence span. Field by
field: [logging-submodule.md](logging-submodule.md#what-is-actually-written-to-the-database).

### Why the database is not the source of truth

**Percentiles do not compose.** Extremes and counts do: session min, max,
totals and the count-weighted mean can all be rebuilt exactly from windows.
But given twenty windows each with a p99, no arithmetic recovers the session
p99 — that needs the underlying samples, and the recorder discarded them when
it wrote the window.

So the dashboard reports the **median of window p50s**, labelled *typical*,
with the worst window beside it. It does not call that a session p50, and
nothing in the aggregation layer invents one. ADR-0004 took that trade
deliberately: an exact windowed percentile is defensible, an approximation
called `p99` is not.

### Which store answers what

| Question | CSV | Database |
|---|---|---|
| Session p99 glass-to-glass | **yes** | no |
| Exact min / max / mean / counts | yes | **yes** |
| Worst window observed | yes | **yes** |
| Latency of one specific frame | **yes** | no |
| Which frames were lost, by `seq` | **yes** | counts only |
| Payload size against latency | **yes** | no |
| Live view while a run is going | awkward | **yes** |
| Compare forty runs at a glance | awkward | **yes** |

Reach for the dashboard to see what is happening and to find the run worth
looking at. Reach for the CSVs to answer a question about the measurement
itself. A finding like head-of-line blocking — visible only as *clusters* in
the per-frame sequence — cannot be seen in a two-second aggregate at all.

### Two consequences worth knowing

**The CSVs are per host.** Each node writes to the machine it runs on, so a
lab run's data is spread across the UE, edge, DU and CU hosts. The manifest's
`sites` records which host holds which directory; there is no step that
collects them.

**Durability runs the wrong way round.** The database — the lossy copy — has
scheduled backups. The CSVs — the source of truth — have none, and
`prune-runs.sh` can delete them. Losing the database costs you dashboards;
losing `runs/` costs you the experiment. Back up `runs/` with ordinary file
tooling if a campaign matters.

## Reading logs

> `compose` is the shell function defined under [Cheat sheet](#cheat-sheet).

Three distinct streams, answering different questions.

### 1. Container stdout — "is it alive, and what is it doing?"

```bash
compose logs -f edge
```

```bash
compose logs --tail 50 edge
```

```bash
compose logs -f --timestamps edge lidar-client
```

All services at once, colour-coded — this is what `make logs` runs, and it
includes the admin and renderer when they are up:

```bash
make logs
```

Raw docker equivalent, by container name:

```bash
docker logs -f --tail 100 compose-edge-1
```

`--tail`/`-f` read the whole JSON log file by default, so prefer `--tail` on a
container that has been up for hours.

### 2. Per-frame CSV — "what did it actually measure?"

Written to the host, so no container needed:

```bash
ls -la runs/$RUN_ID/*/
```

```bash
head -3 runs/$RUN_ID/edge-0/samples.csv
```

Directory leaves are instance-suffixed (`pub-0`, `pub-1`, `edge-0`,
`render-0`), one per node instance. Watch them grow — the fastest confirmation
that data is flowing:

```bash
while :; do clear; wc -l runs/$RUN_ID/*/samples.csv; sleep 2; done
```

On Linux, `watch -n 2 "wc -l runs/$RUN_ID/*/samples.csv"` is the shorthand.

Median network delay in ms, without loading pandas:

```bash
awk -F, 'NR>1 && $11 != "" {print $11}' runs/$RUN_ID/edge-0/samples.csv | sort -n | awk '{a[NR]=$1} END {print a[int(NR/2)]/1e6 " ms"}'
```

### 3. Logging service — "what happened across all components?"

The only view that spans hosts. Query by `trace_id`, service, level or free
text — see [Accessing the database](#accessing-the-database).

Its dashboard opens on the **last 30 days**. Widen it with the Period control:
24 hours, 7 days, 30, 90, **All time**, or a custom range. All time is bounded
only by retention, so it is the one to reach for when a run you remember is
not in the list. The picker holds the newest 500 sessions and says so when
there are more.

A run missing from *every* period was never recorded rather than aged out:
nodes post telemetry only when `LOGGING_URL` is set, and `make down-hard` — or
any `compose down -v` — deletes the database volume outright.

### Legacy WebRTC client (Profile B)

Not containerised; it writes files directly:

```bash
tail -f clients/webrtc_native/log/client.log
```

## Getting inside a container

```bash
docker exec -it compose-edge-1 bash
```

Inside the ROS image, source the workspace before ROS commands work — the
entrypoint does that for the main process, not for your shell:

```bash
source /opt/ros/jazzy/setup.bash && source /ws/install/setup.bash
```

Then the usual introspection:

```bash
ros2 topic list && ros2 topic hz /mec_cast/cloud
```

One-shot, without a shell:

```bash
docker exec compose-edge-1 ls -la /runs
```

## Running with the admin service

> `compose` is the shell function defined under [Cheat sheet](#cheat-sheet).

Nodes subscribe to the admin on startup and take run commands from a web page,
instead of reading `RUN_ID` from the environment. Neither replaces the other:
with no `ADMIN_URL` a node behaves exactly as it always has.

Locally:

```bash
make up-admin
```

Then open `http://localhost:8099/admin`. Press **Add run**, then **Start**.
`RUN_ID` is ignored — the admin mints one.

**Codec** on the run form codes the point clouds with G-PCC, both ways
([ADR-0014](../architecture/adr/0014-gpcc-point-cloud-codec.md)): `none` sends raw `PointCloud2`, as every run
before it did; `gpcc` sends the clouds at the chosen **Precision** (1 mm or
1 cm) and the edge's result losslessly. The run applies it to every node, and
`run.json` records it in `params` and per participant. The Nodes table shows a
coded node as e.g. `zenoh/tcp · gpcc`.

In the lab the admin runs in the `edge` role and the other roles dial it at
`ws://${EDGE_HOST}:8099/ws/node`.

**When the page shows no nodes**, the usual cause is nodes created without
`ADMIN_URL`, which took the standalone path and never dialled in. Check what a
node actually got:

```bash
docker exec compose-edge-1 printenv | grep ADMIN
```

No output means standalone. Recreate it — `restart` will not do, since the
environment is fixed at creation:

```bash
compose up -d --force-recreate --no-deps edge lidar-client
```

The run table, the state machine, every `WF_*` finding and its remedy, the
declared topology and the protocol are documented in
[admin-service.md](admin-service.md).

## Accessing the database

**PostgreSQL is deliberately not published to the host.** The logging service
has no authentication and the database none beyond its password, so the default
topology keeps it reachable only from inside the compose network. That is why
pgAdmin cannot see it out of the box.

### Option A — psql inside the container (no setup)

```bash
docker exec -it compose-postgres-1 psql -U postgres -d mec_cast_logs
```

Works immediately, needs nothing installed, cannot be reached from outside.
This is the right default.

A single query without an interactive session:

```bash
docker exec compose-postgres-1 psql -U postgres -d mec_cast_logs -c "select count(*) from log_entries;"
```

### Option B — publish the port for pgAdmin / DBeaver

The overlay publishes **5433**, so it cannot collide with a PostgreSQL already
on the host:

```bash
docker compose -f deploy/compose/logging.yml -f deploy/compose/expose-db.yml up --no-deps postgres
```

| Field | Value |
|---|---|
| Host | `localhost` |
| Port | `5433` |
| Maintenance database | `mec_cast_logs` |
| Username | `postgres` |
| Password | `postgres` |

In pgAdmin: *Object* → *Register* → *Server*, then the *Connection* tab.
Tables are under `mec_cast_logs → Schemas → public → Tables` — `log_entries`
and `schema_migrations`.

Connecting from a **Windows** pgAdmin to a WSL container works via `localhost`
on modern WSL2. If it does not, use the WSL IP:

```bash
ip -4 addr show eth0 | awk '/inet /{print $2}' | cut -d/ -f1
```

### Option C — SSH tunnel (the lab)

Do **not** publish the database on a lab network. Tunnel instead, from your
workstation:

```bash
ssh -L 5433:localhost:5433 ops@infra-host
```

With the lab overlay active on the infra host (it binds loopback by default):

```bash
docker compose -f deploy/lab/compose.infra.yml -f deploy/lab/expose-db.yml up -d
```

Then point pgAdmin at `localhost:5433`. The tunnel means the port is never
exposed to the lab LAN, which matters because these records include everything
the platform measured.

### Queries worth knowing

Snapshots for one run, newest first:

```sql
select timestamp, service, context->'metrics'->'network'->>'p50_ns' as net_p50
from log_entries where trace_id = '<RUN_ID>' order by timestamp desc limit 20;
```

Which services reported, and how much — instance-suffixed since one host can
run several (`mec-cast-pub-0`, `mec-cast-pub-1`):

```sql
select service, count(*), min(timestamp), max(timestamp)
from log_entries where trace_id = '<RUN_ID>' group by service;
```

Anything that went wrong:

```sql
select timestamp, service, message from log_entries
where severity >= 40 order by timestamp desc limit 50;
```

Dropped samples — a run with drops under-represents its own tail:

```sql
select service, max((context->'drops'->>'samples_total')::bigint) as dropped
from log_entries where trace_id = '<RUN_ID>' group by service;
```

The same over HTTP, no SQL client needed:

```bash
curl -sG http://localhost:8000/api/v1/logs --data-urlencode "trace_id=$RUN_ID" | python3 -m json.tool
```

Interactive API docs are at `http://localhost:8000/docs`.

## Backup and restore

**In the lab, the infra role backs itself up.** A `backup` service dumps the
database on a schedule — weekly by default — to a directory on the *host*, not
into a volume. That is the whole point: `down -v`, a prune, or a disk swap all
take `pgdata` with them, and a backup living inside it would go too.

| Knob | Default | Meaning |
|---|---|---|
| `BACKUP_DIR` | `/var/backups/mec-cast` | Host directory the dumps land in |
| `BACKUP_EVERY` | `7d` | How often. Accepts `7d`, `24h`, `90m`, `3600s` |
| `BACKUP_KEEP` | `8` | Dumps retained; the oldest beyond this are pruned |
| `BACKUP_CHECK_EVERY` | `1h` | How often it checks whether one is due |

The schedule is derived from the directory, not from a timer inside the
container: it asks "is the newest dump older than `BACKUP_EVERY`?". So it
survives restarts, closes a gap after downtime rather than skipping it, and
takes its first dump **immediately** on deployment — waiting a week to find out
the credentials or the mount were wrong is the failure that avoids.

Check it is actually working:

```bash
ls -lt /var/backups/mec-cast | head -3
docker compose -f deploy/lab/compose.infra.yml logs backup | tail -5
```

A healthy log line reads `backup: wrote mec_cast_logs-20260830T114929Z.dump
(296K)`. A broken one reads `backup: FAILED:` and the `pg_dump` error. **It
retries rather than exiting**, so a persistent failure is visible only here or
in the file dates — worth a glance whenever you touch the infra host.

To reconfigure later, set the variable and recreate just that service:

```bash
BACKUP_EVERY=24h docker compose -f deploy/lab/compose.infra.yml up -d backup
```

Restore a dump into a running instance:

```bash
docker exec -i lab-postgres-1 pg_restore -U postgres -d mec_cast_logs --clean \
  < /var/backups/mec-cast/mec_cast_logs-20260830T114929Z.dump
```

**`BACKUP_DIR` must stay outside `~/mec-cast`.** `deploy.sh` rsyncs that tree
with `--delete`, so a backup directory inside it is erased by the next deploy,
silently, and precisely when you would most want it.

The local (non-lab) compose has no backup service — dump it by hand:

```bash
docker exec lab-postgres-1 pg_dump -U postgres -Fc mec_cast_logs > backup-$(date +%F).dump
```

Restore into a running instance:

```bash
docker exec -i compose-postgres-1 pg_restore -U postgres -d mec_cast_logs --clean < backup-2026-08-14.dump
```

### Backing up run data

The dump above covers PostgreSQL only. The per-frame CSVs are the source of
truth ([Where the data lives](#where-the-data-lives)) and are **not** in it —
and they are not in one place either. Each host writes only the sites it runs:
the UE has `pub-*` and `render-*`, the edge `edge-0`, the DU `ran-du`, the CU `ran-cu`, infra
`run.json`. No machine has ever held a whole run.

`collect-runs.sh` merges the fragments and can archive the result. Dry run by
default, like `prune-runs.sh`:

```bash
bash scripts/collect-runs.sh ops@ue-host ops@edge-host ops@du-host ops@cu-host
```

```bash
bash scripts/collect-runs.sh -a -b /srv/archive ops@ue-host ops@edge-host ops@du-host ops@cu-host
```

| Flag | Meaning |
|---|---|
| `-a` | Actually transfer. Without it nothing is copied |
| `-d DIR` | Collect into DIR (default `runs`) |
| `-b DIR` | After collecting, write a timestamped `.tar.gz` into DIR |
| `-r RUN_ID` | Only that run, plus the journal |
| `-s PATH` | Remote runs path (default `mec-cast/runs`) |

An argument containing `@` or `:` is treated as a host and read from
`~/mec-cast/runs`; anything else is a local or mounted path, so a share works
as a source too.

**It never deletes, on either side.** No `--delete` in either direction: the
remote fragments stay where they are, and one host's files are never removed
because another host did not have them. Merging is safe precisely because each
host owns different subdirectories of the same run.

Run it manually when a campaign ends. Runs are finite — unlike the database,
which grows continuously and is why *that* one is on a timer.

#### Scheduling it anyway

Manual is right for *analysis*, and wrong for *durability*. The CSVs are the
source of truth; the database holds 2-second summaries from which per-frame
detail cannot be recovered. So the lossy copy is the one on a schedule and the
authoritative one is not, which is backwards the moment a host's disk fails —
whatever that host had recorded and nobody had collected is simply gone.

There is no service for this, deliberately: a run is a different fragment on
every host, so collecting one is inherently cross-machine and belongs to a
machine with ssh access to all of them — the operator workstation, or infra if
it has keys. A per-host container could only ever back up its own fragment.

A weekly timer bounds the loss to a week. On whichever machine holds the keys:

```bash
(crontab -l 2>/dev/null; echo "17 4 * * 1 cd ~/mec-cast && bash scripts/collect-runs.sh -a -b /srv/mec-cast-archive ops@ue ops@edge ops@du ops@cu") | crontab -
```

`-a` applies rather than dry-running, `-b` writes the `.tar.gz`. It exits
non-zero if any host failed or the archive could not be written, so cron will
mail you — which is the only reason to prefer it to a silent `systemd` timer
here.

Two things it does NOT do, both on purpose: it never deletes, so a growing
archive directory is yours to prune (`BACKUP_KEEP` governs the database dumps
only), and it does not skip runs it has already collected — rsync moves no
bytes for files that match, but the archive is written whole each time.

It also solves a problem that has nothing to do with backup: until the
fragments are merged, **a lab run cannot be analysed without visiting three
machines**, and the merged tree is what any whole-run statistic needs.

Take a dump before anything that could destroy the volume: `make down-hard`,
`docker compose down -v`, or `docker system prune --volumes`.

## Retention and disk

Nothing is deleted automatically. Bulk deletion is deliberately a CLI command
rather than an HTTP endpoint, because the API has no authentication.

Preview first:

```bash
docker exec compose-logging-1 mec-cast-logs purge --days 30 --dry-run
```

Then for real:

```bash
docker exec compose-logging-1 mec-cast-logs purge --days 30
```

In the lab, run it from cron or a systemd timer on the infra host at whatever
cadence your volume needs.

### Safety guards for long runs

A run nobody stops writes until the disk is full. Measured at the 5,000-point
default, a 24-hour run costs roughly:

| Writer | 24 h |
|---|---:|
| `session.rrd` (per renderer) | **4.6 GB** |
| CSVs, all three sites | 0.37 GB |
| PostgreSQL | 0.19 GB |

The `.rrd` is 37× everything else. Three guards bound that, all configurable
and all disabled by `0`:

| Setting | Default | Effect |
|---|---|---|
| `MECADM_MAX_RUN_DURATION_S` | `14400` (4 h) | Recording past this is stopped; from 80 % of it the page warns with `WF_RUN_TOO_LONG` and the time of the stop |
| `MECADM_MIN_FREE_GB_START` | `10` | A new run is refused below this |
| `MECADM_MIN_FREE_GB_ABORT` | `2` | A recording run is stopped below this |
| `record_rrd_max_mb` (render node) | `500` | The `.rrd` stops growing past this |

**These are guards, not policy.** A 24-hour soak is a legitimate experiment —
raise the limit **before starting it**, or set it to `0`. Never during a run:
this recreates the admin, and a restarted admin marks every recording run as
failed.

```bash
MECADM_MAX_RUN_DURATION_S=90000 docker compose -f deploy/lab/compose.infra.yml up -d admin
```

An auto-stop goes through the **ordinary stop path**: nodes receive `run.stop`,
flush their recorders and send reports, so the manifest is complete. A run a
watchdog ended is indistinguishable afterwards from one you stopped, except
that the journal says why:

```bash
grep auto-stop runs/admin-journal.jsonl
```

```
{"ts": "...", "run_id": "...", "event": "auto-stop",
 "reason": "recorded 4.1 h, over the 4.0 h limit (MECADM_MAX_RUN_DURATION_S)"}
```

Refusing to start returns a 409 naming the number, which the page shows:

```
Only 6.2 GB free on /runs, and a run needs 10 GB. Free space first —
`bash scripts/prune-runs.sh -r -a` removes runs already taken out of the table.
```

The `.rrd` cap is the one that saves the most bytes and costs nothing
measured: when it fires the file stops growing, the live stream and every
measurement continue, and the renderer says so once. 500 MB is about 2.6 hours
of recording.

**Pick floors that fit the volume.** A floor larger than the disk blocks every
run forever — worse than no guard. The defaults suit a 20 GB partition or
better; on anything smaller, lower them or set them to `0`.

### Deleting old runs

`runs/` is the bigger consumer, and nothing prunes it. It holds the per-frame
CSVs, which the database cannot replace — see
[Where the data lives](#where-the-data-lives). `purge` above handles the
database; this handles the disk, and the two are not interchangeable.

**Dry run by default** — it prints what it would remove and removes nothing:

```bash
bash scripts/prune-runs.sh -d 30
```

```
runs dir : runs
cutoff   : older than 30 days (before 2026-07-31)
mode     : dry run — nothing is removed

  01a03d64-fb68-7000-bbcb-871860b08477     2026-08-26     450 MB  removed
  f9c9c1bc-13bb-4cf5-9c23-99c1040d8e23     2026-08-18       0 MB  no manifest

Would delete 76 run(s), 612 MB — re-run with -a to apply
```

Add `-a` to apply:

```bash
bash scripts/prune-runs.sh -d 30 -a
```

| Flag | Meaning |
|---|---|
| `-d N` | Older than N days (default 30) |
| `-a` | Actually delete. Without it, nothing is removed |
| `-r` | Only runs already **removed** from the table — the conservative sweep |
| `-D DIR` | A different runs directory (default `runs`) |

Three things it will not do:

- **It never deletes a run that is not in a terminal state.** A `draft`,
  `starting`, `running` or `stopping` run is live or mid-flight, and removing
  it under the admin corrupts a run in progress rather than reclaiming space.
  Those are reported as kept, whatever their age.
- **It does not need a manifest.** Most run directories have none —
  `run-experiment.sh` writes CSVs without one — so age falls back to the
  directory's own mtime. Age comes from `created_utc` where a manifest exists.
- **It does not touch the database.** Use `purge` above for that, and note the
  two take separate `--days`: pruning the disk does not remove the summaries,
  and purging the database does not reclaim the CSVs.

`-r` is the sweep to reach for first. Removing a run from the admin page only
hides its row; the data stays. `prune-runs.sh -r -a` deletes exactly what you
already decided you were finished with.

**The admin keeps its run table in memory**, so rows for deleted runs remain
on the page until it reloads. The script says so after applying:

```bash
docker compose -f deploy/lab/compose.infra.yml restart admin
```

### Disk

Runs are large — 10 Hz for 10 minutes is ~6000 rows per site, and images plus
volumes add up faster than the data does:

```bash
du -sh runs/* | sort -h | tail
```

```bash
docker system df
```

```bash
docker system prune
```

Add `-a` to also remove images not used by any container — that deletes
`mec-cast-ros`, so the next start rebuilds ~1.4 GB. **Never use `--volumes` on
the lab infra host**: that is the measurement database.

## Checking system status

> `compose` is the shell function defined under [Cheat sheet](#cheat-sheet).

Start with what this host is running:

```bash
make version
```

Then a quick pass, top to bottom:

```bash
compose ps
```

```bash
curl -s http://localhost:8000/health/ready
```

`{"status":"ok",...,"database":"up"}` means the service is up **and** can reach
PostgreSQL. `/health` alone does not touch the database — use `/health/ready`
when you care whether the whole backend works.

```bash
docker exec compose-postgres-1 pg_isready -U postgres -d mec_cast_logs
```

Is data actually arriving?

```bash
wc -l runs/$RUN_ID/*/samples.csv
```

```bash
curl -sG http://localhost:8000/api/v1/stats | python3 -m json.tool
```

Is anything being dropped?

```bash
compose logs edge | grep -i drop
```

## Restarting and recovering

> `compose` is the shell function defined under [Cheat sheet](#cheat-sheet).

**Restart one component, keep the rest running:**

```bash
compose restart edge
```

The recorder starts a fresh CSV section but keeps the same `RUN_ID`, so the run
stays joinable. Sequence numbers show a gap — that is honest, and visible in
analysis.

**The logging service is down and components are running.** Nothing is lost
immediately: the recorder buffers snapshots and drops the oldest when the buffer
fills, counting every drop. Per-frame CSV is unaffected — it never goes through
HTTP. Bring the service back and snapshots resume:

```bash
compose up -d postgres logging
```

**PostgreSQL is unhealthy.** Check its own logs first — a corrupt or
version-mismatched volume is the usual cause:

```bash
compose logs --tail 50 postgres
```

Last resort in dev, destroying all stored logs:

```bash
make down-hard && compose up -d postgres logging
```

Never do that in the lab without a dump.

**Everything is wedged and you want a clean slate (dev):**

```bash
make down-hard && make build-ros2 && make up-local
```

### Opening the rerun viewer (needs a tunnel)

**The web viewer only works over loopback.** rerun's gRPC proxy sends
`access-control-allow-origin` only for loopback origins — measured on 0.36.3:

| Browser origin | `access-control-allow-origin` |
|---|---|
| `http://localhost:9876` | echoed back |
| `http://127.0.0.1:9876` | echoed back |
| `http://172.16.13.1:9876` | **absent** |

So a viewer reached at the renderer's lab address loads its page and is then
refused its own stream. That is a rerun limitation, not a misconfiguration,
and nothing in this platform can grant the header on its behalf.

Forward **both** ports — the page and the stream — and browse to localhost:

```bash
ssh -L 9876:localhost:9876 -L 9877:localhost:9877 iconic@ran-4
```

```
http://localhost:9876/?url=rerun%2Bhttp://localhost:9877/proxy
```

The admin page shows this command beside its `viewer ↗` link, built from the
address the node connected from and the ports it actually serves — which
matter when `RENDER_INSTANCES>1` shifts them by two per instance.

**Leave `VIEWER_HOST` unset.** Its `localhost` default is correct *because*
of the above: the link is meant to be followed through a tunnel. Setting it
to the renderer's lab address produces a link that loads and never fills.

**Or skip the browser.** The native viewer has no CORS and needs no tunnel:

```bash
rerun --port auto rerun+http://172.16.13.1:9877/proxy
```

### The rerun viewer shows a CORS error

```text
Access to fetch at 'http://HOST:9877/...' from origin 'http://HOST:9876'
has been blocked by CORS policy: No 'Access-Control-Allow-Origin' header
```

**First check the origin.** If the browser's address bar shows anything other
than `localhost` or `127.0.0.1`, this is the loopback limitation above and the
fix is the tunnel — not a networking problem.

If you ARE on loopback, the message is misleading: rerun does serve correct
headers for loopback origins, and Chrome reports an *unreachable* endpoint the
same way, because no response means no header. The `net::ERR_FAILED` line
beside it is then the real signal.

`sink=rerun` starts **two** servers in the render node, and both must be
reachable from the operator's browser:

| Port | Serves |
|---|---|
| `9876` | the viewer page (HTML/WASM) |
| `9877` | the gRPC log stream the page connects back to |

With `RENDER_INSTANCES>1`, instance *j* uses `9876+2j` / `9877+2j`.

So the page loading while the viewer stays empty means **9877 specifically is
dead or blocked**. Check on the render host:

```bash
ss -tlnp | grep -E '9876|9877'
```

A known cause, fixed 2026-09-24: the `.rrd` size cap used to rebuild the sink
set mid-run, which restarts the gRPC server onto a port it still holds. rerun
logged `message proxy server crashed: Address already in use` on its Rust side
and raised nothing to Python, so 9877 died silently while 9876 kept serving.
The cap is now skipped while a viewer is served — see `record_rrd:=false` and
the run-duration limit to bound `session.rrd` instead.

To bypass the browser entirely and test the stream on its own:

```bash
rerun --port auto rerun+http://HOST:9877/proxy
```

If the native viewer fills and the browser does not, the stream is healthy and
the problem is between the browser and 9877.

**The admin's `viewer ↗` link repairs itself.** The render node builds the URL
from `VIEWER_HOST`, which defaults to `localhost` — a process cannot know
which of its addresses your browser can reach. When that default is left in
place the admin substitutes the address the node connected to it from, in both
the page host and the stream address inside the query. Setting `VIEWER_HOST`
explicitly still wins.

### `WF_TRANSPORT_MISMATCH`

The ROS nodes of one zone run different middlewares, or different links of
one middleware ([ADR-0013](../architecture/adr/0013-two-middlewares.md)). Across
middlewares nothing flows at all; across links a run would measure a mixture,
and its `middleware` in `run.json` would read `mixed`. The finding names each
node that differs from the majority. The middleware is fixed when a node
process starts, so nothing about a run can change it.

Compare the **Middleware** column in the Nodes table, and the badge in the
header, which reads e.g. "Fast DDS · UDP" per zone and turns red when mixed.
Then redeploy the odd role with the same `MIDDLEWARE` and `MIDDLEWARE_LINK` as
the rest of the zone and **recreate** its container. See
[middleware.md](../architecture/middleware.md).

### `WF_CODEC_MISMATCH`

The lidar client, edge or renderer of one zone disagree on the point-cloud
codec ([ADR-0014](../architecture/adr/0014-gpcc-point-cloud-codec.md)). Each listens or publishes only on its codec's
topics (`mec_cast/cloud` or `mec_cast/cloud_gpcc`, and the result likewise),
so between them nothing flows, and nothing on the wire says why.

- **A warning, while the nodes are idle.** Only their defaults differ
  (`CODEC` at deployment). A run that names its codec on the form sets every
  node alike, so naming one is the fix.
- **An error, while they are running.** The run is carrying nothing between
  the disagreeing nodes. Stop it, and start one that names the codec.

To fix the defaults, deploy every role of the zone with the same `CODEC`.

### A run stuck in `stopping`

A run leaves `stopping` when every participant has sent its final report, or
when they all go offline. A node that is **online but will never report**
satisfies neither — which is the normal state after the admin restarts, since
the nodes reconnect holding no such run.

Two things now resolve it, and neither needs the nodes to cooperate:

- **It times out.** After `MECADM_STOP_TIMEOUT_S` (default 120 s) the admin
  stops waiting and marks the run `stopped`, naming the nodes that never
  reported in the log and the run's journal. The timer restarts when the admin
  does, so a run stranded by an earlier crash resolves on its own.
- **Stop it again.** `stopping` offers a Stop button, which forces the run to
  `stopped` immediately.

The result is `stopped`, not `failed`. The run really did stop and its CSVs
are complete on disk; what is missing is a report, which makes the manifest
thinner rather than the run bad.

Raise the timeout if your nodes legitimately take longer to flush:

```bash
MECADM_STOP_TIMEOUT_S=600 docker compose -f deploy/lab/compose.infra.yml up -d admin
```

The symptom worth recognising is the second-order one: a `stopping` run holds
its zone's active-run slot, so **no new run can start in that zone** and the
Start button on every draft returns 409. If starting is refused and the reason
names a run that is `stopping`, this is why.

## Starting at boot, stopping at shutdown

A lab host should bring its role back after a reboot, and stop it cleanly
when the machine shuts down: every node flushes its recorder when stopped
with `SIGTERM`, but only if it is given the chance.

### What happens without setting anything up

With Docker enabled at boot (`sudo systemctl enable docker`), the containers
that have `restart: unless-stopped` come back: all of infra (logging,
PostgreSQL, backups, admin), the edge's Zenoh router or DDS Discovery Server, the DU and
CU collectors and the media relay. **The edge node and the UE agent do not**:
they have no restart policy, so after a reboot the edge receives nothing
and the UE sends nothing until someone redeploys. At shutdown Docker stops
what is running with `SIGTERM` and about 10 s to finish, which is usually
enough, but nothing orders it.

### A systemd unit per role (Linux)

`deploy/lab/systemd/` has a unit template, `mec-cast-role@.service`. Its
instance is the role, and it starts that role's containers at boot and
stops them, through compose, before Docker goes down:

```bash
sudo cp deploy/lab/systemd/mec-cast-role@.service /etc/systemd/system/
```

```bash
sudo mkdir -p /etc/mec-cast && sudo cp deploy/lab/systemd/role.env.example /etc/mec-cast/edge.env
```

Edit `/etc/mec-cast/<role>.env`: the same variables you deploy that role
with (`INFRA_HOST`, `EDGE_HOST`, `MIDDLEWARE`, `ZONE`...), plus
`MEC_CAST_DIR`, the checkout on that host, and `COMPOSE_PROFILES`, equal to
`MIDDLEWARE`. KEY=value lines, no `export`, comments on their own lines.
Then:

```bash
sudo systemctl daemon-reload && sudo systemctl enable --now mec-cast-role@edge
```

A host with two roles enables two instances (`@infra` and `@edge`), each
with its own env file.

- **Boot:** `docker compose -f deploy/lab/compose.<role>.yml up -d --no-build`,
  after Docker and the network are up. It uses the images the last deploy
  built, so a redeploy is still how a host gets new code; the unit only
  restarts what is there.
- **Shutdown:** `docker compose ... stop --timeout 30`, before Docker stops.
  Each node leaves its run as on Ctrl-C: its CSV is flushed and the admin
  sees it leave rather than vanish.
- **By hand**, the same: `sudo systemctl stop mec-cast-role@edge` and
  `start`. `systemctl status mec-cast-role@edge` says whether it ran.

**The order hosts boot in does not matter.** A node that comes up before
the admin retries every 30 s; a UE that comes up before the edge keeps
dialling its router or Discovery Server; snapshots for a logging service
that is not up yet are buffered. Start-up order still matters for a
first deploy, where the images are built.

**Leave `RUN_ID` out of the env file.** Under the admin the nodes start
idle and wait for a run. Without the admin, a fixed `RUN_ID` would make
every boot append to the same run.

### The WebRTC clients (Linux)

The media profile's sender and receiver run natively, not in a container,
so they get a unit of their own, `mec-cast-webrtc@.service`. Its instance
names a config: `mec-cast-webrtc@sender` reads
`/etc/mec-cast/webrtc-sender.json` (`mode` `relay`, `role` `send`):

```bash
sudo cp deploy/lab/systemd/mec-cast-webrtc@.service /etc/systemd/system/
```

```bash
sudo cp deploy/lab/systemd/webrtc.env.example /etc/mec-cast/webrtc.env
```

Set `MEC_CAST_DIR`, `RUNS_DIR`, `ADMIN_URL` and `LOGGING_URL` in it, and
`NODE` when node comes from nvm (systemd's `PATH` does not have it); the
unit runs as `ops`, the checkout's owner, which you may need to change.
Then `sudo systemctl enable --now mec-cast-webrtc@sender`. Under the admin
the client waits for a media run. Stopped, it leaves as `quit` does: its
session ends, the receiver's recorder flushes, and it says goodbye.

### macOS

Docker Desktop starts at login when **Settings → General → Start Docker
Desktop when you sign in** is on; the containers with a restart policy then
come back as on Linux, and the others do not. A WebRTC client on a Mac runs
under launchd, as a LaunchAgent, which `launchctl` starts at login and stops
with `SIGTERM` at logout and shutdown:

```xml
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key><string>org.mec-cast.webrtc.sender</string>
  <key>ProgramArguments</key>
  <array>
    <string>/opt/homebrew/bin/node</string>
    <string>/Users/ops/mec-cast/clients/webrtc_native/client.js</string>
    <string>/Users/ops/mec-cast/sender.json</string>
  </array>
  <key>EnvironmentVariables</key>
  <dict>
    <key>ADMIN_URL</key><string>ws://10.0.0.10:8099/ws/node</string>
    <key>LOGGING_URL</key><string>http://10.0.0.10:8000</string>
    <key>RUNS_DIR</key><string>/Users/ops/mec-cast/runs</string>
  </dict>
  <key>RunAtLoad</key><true/>
  <key>KeepAlive</key><dict><key>SuccessfulExit</key><false/></dict>
  <key>StandardOutPath</key><string>/Users/ops/mec-cast/clients/webrtc_native/log/launchd.log</string>
  <key>StandardErrorPath</key><string>/Users/ops/mec-cast/clients/webrtc_native/log/launchd.log</string>
</dict>
</plist>
```

Save it as `~/Library/LaunchAgents/org.mec-cast.webrtc.sender.plist`, then:

```bash
launchctl bootstrap gui/$(id -u) ~/Library/LaunchAgents/org.mec-cast.webrtc.sender.plist
```

`launchctl bootout gui/$(id -u)/org.mec-cast.webrtc.sender` stops it.

### A shutdown during a run

Stopping a host mid-run ends that host's part of the run: its data up to
then is flushed, and its nodes leave. The admin then judges the run as it
would any departure -- degraded while its quorum is short, failed when
everyone has gone -- and an admin that restarts marks a run it was
running as failed. A run does not resume after a reboot; stop it from the
page before a planned shutdown, and start a new one after.

## Troubleshooting

> `compose` is the shell function defined under [Cheat sheet](#cheat-sheet).

| Symptom | Likely cause | Check |
|---|---|---|
| `password authentication failed for user "postgres"` | Talking to a *host* PostgreSQL, not the container | `ss -ltn \| grep 5432` (Linux) or `lsof -iTCP:5432 -sTCP:LISTEN` (macOS); use `docker exec … psql` |
| No `samples.csv` appears | Producer and consumer disagree on `RUN_ID` | `compose exec edge printenv RUN_ID` in each |
| Edge sees no clouds | Router not up, or client started first | `compose logs zenoh-router`; restart `edge` then `lidar-client` |
| Snapshots missing, CSV fine | Logging service unreachable | `curl -s localhost:8000/health/ready` |
| `422` from the logging service | Extra top-level field; schema is `extra="forbid"` | [logging-submodule.md](logging-submodule.md) |
| Nonzero drop counters | Consumer slower than producer | `docker stats`; lower `RATE_HZ` or `NUM_POINTS` |
| `ptp.reliable: false` on a lab run | nothing is disciplining `CLOCK_REALTIME` from the PHC, **or** the node could not open its PHC — check the node log, which names which | `bash deploy/lab/ptp/verify-ptp.sh` |
| Port 8000 already allocated | Previous stack still up | `make down`; `docker ps -a` |
| Code change has no effect | Image not rebuilt | `make build-ros2 && compose up -d --build` |
| Admin page shows no nodes | Nodes created without `ADMIN_URL` | `docker exec compose-edge-1 printenv \| grep ADMIN`, then `--force-recreate` |
| Renderer logs in bursts with big `seq` gaps | Uplink in congestion collapse — not a renderer fault | Compare `pub-0` to `edge-0` row counts. See [local-development.md](../guides/local-development.md#when-the-renderer-looks-broken-but-is-not) |
| `Temporary failure in name resolution` at session open, node exits 1 | A ROS node on `network_mode: host` dialling the middleware's centre by compose service name — there is no compose DNS there | Set `MIDDLEWARE_HOST` to a reachable address: `127.0.0.1` where the router or Discovery Server is local, `${EDGE_HOST}` from the UE |
| `mec-cast middleware: MIDDLEWARE_LINK=… is not a link of …`, container exits 64 | An invalid pair | Zenoh takes `tcp` or `quic`; DDS takes `udp` or `tcp` |
| Router floods `Route data with unknown scope N!` | rmw_zenoh discovery declarations lost on the impaired link | Check delivery, not the log — data is unaffected. Lower `NETEM_LOSS` |

## See also

- [admin-service.md](admin-service.md) — the control plane's protocol, states and findings
- [deploy-manual.md](deploy-manual.md) — getting software onto machines and updating it
- [local-development.md](../guides/local-development.md) — running components by hand
- [running-an-experiment.md](../guides/running-an-experiment.md) — the measurement workflow
- [logging-submodule.md](logging-submodule.md) — the schema contract and security posture
