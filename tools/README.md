# Analysis tools

Offline analysis of measurement runs. Nothing here is on a hot path or in
the deployment; it reads `runs/<run_id>/` and the logging service.

## ran_join.py — per-frame latency against RAN state

```bash
python3 tools/ran_join.py runs/<run_id>                    # summary, JSON tap
python3 tools/ran_join.py runs/<run_id> --source kpm       # the E2 xApp's rows
python3 tools/ran_join.py runs/<run_id> -o joined.csv      # one row per frame
```

For each frame in `edge-0/samples.csv`, it takes the latest RAN sample per
metric at or before the frame's `capture_ns` (an as-of join). Samples older
than twice the report period are left blank. It works for the frame's UE and
its cell.

- **Input:** it reads `kpi.csv`, or re-normalises `reports.jsonl` for runs
  recorded before `kpi.csv` existed.
- **Which UE:** `--ue` takes an RNTI, `e2:<id>`, or a client node_id, which is
  resolved through the run's `run.json` `ue_map`. Without `--ue`, it uses the
  only UE, or the uplink-heavy one (the LiDAR).
- **The summary's r** is descriptive. On `ran-sim`, whose RAN model has no
  coupling to the network at all, r(cqi, network) still came out -0.69 over
  45 s. Compare runs; do not read one. Tested in `ran/py/tests`.

## media_join.py — a media run's frames, leg by leg

```bash
python3 tools/media_join.py runs/<run_id>                   # summary
python3 tools/media_join.py runs/<run_id> -o joined.csv     # one row per frame
```

Joins `relay/samples.csv` and `receiver/samples.csv` on the frame's RTP
timestamp and splits each frame into uplink, relay forwarding, downlink,
receiver pipeline and glass-to-glass. Each frame also gets, as of its
capture, the video stream's WebRTC state from the three nodes' `webrtc.csv`:
the sender's bandwidth estimate, target and actual bitrate; the uplink's
jitter, loss and RTT at the relay; the receiver's jitter, jitter buffer and
freezes. A row older than twice the stats period is left blank. For the same
frames against the RAN, run `ran_join.py --site relay` (or `--site
receiver`). Tested in `ran/py/tests`.

## pkt_join.py — each packet through the packet taps, segment by segment

```bash
python3 tools/pkt_join.py runs/<run_id>                     # summary
python3 tools/pkt_join.py runs/<run_id> -o journeys.csv     # per packet, its time at every point
```

Joins the run's `pkt-<site>/packets.csv` ([ran/pkt-tap](../ran/pkt-tap/README.md))
on the packet fingerprint. A point is a site, interface, encapsulation and
direction, such as F1-U arriving at the CU, or N3 leaving it. Packets the
UE's tap (`--ue-site`, default `ue`) saw leave are uplink; those it saw
arrive are downlink. Each direction's points are ordered by their median time
after the UE, and each pair of neighbours is a segment, given as p50, p95 and
max over the packets both saw. A point that saw less than `--min-coverage`
(0.5) of a direction's packets is left out: signalling, another UE. The
sites are found, not configured: the lab's ue, du, cu and edge, the local
testbed's ue, ran and core. Cross-host segments are as good as PTP. Standard
library only. Tested in `ran/py/tests`.
[ran/trace-join](../ran/trace-join/README.md) adds the DU's and CU-UP's own
stages and the frames.

## ran_mac_check.py — the DU's trace records against OCUDU's MAC pcap

```bash
python3 tools/ran_mac_check.py runs/<run_id>/ran-du/trace.rtr.zst du_mac.pcap
```

Checks the fork's exporter against OCUDU's own MAC pcap of the same run
(`pcap: mac_enable: true` in the DU config, `/tmp/du_mac.pcap` by default).
Each `MAC_SDU` record must be a sub-PDU of the pcap's transport block with the
same direction, RNTI, HARQ id, SFN and subframe, with the same LCID, length
and first bytes. Each TB the pcap holds while the trace recorded must have a
grant of its key whose TBS is its length. Exits 1 on any miss. On a local DDS
run, 21 062 of 21 062 MAC SDUs and 17 085 of 17 085 TBs matched. The first
run found one SDU whose bytes began a byte late, a fork bug since fixed.
Standard library only. Tested in `ran/py/tests`.

## ran_sched_check.py — the DU's trace records against OCUDU's scheduler trace

```bash
python3 tools/ran_sched_check.py runs/<run_id>/ran-du/trace.rtr.zst schedlog.txt
```

Checks the fork's grants and HARQ-ACKs against OCUDU's own scheduler trace of
the same run. Turn it on in the DU config (`trace: schedtrace: enabled: true`,
which writes `/tmp/schedtrace_cell0.bin`), and print it with the `schedlog`
binary that `deploy/lab/ocudu/build.sh` builds
(`apps/examples/schedlog/schedlog -i schedtrace_cell0.bin -o schedlog.txt`).
Each `UL_GRANT` and `DL_GRANT` must be the `UE PUSCH` or `UE PDSCH` line of its
slot, RNTI and HARQ id, field for field; each line while the trace recorded
must have its record; each `HARQ_ACK` must be a `HARQ-ACK` event. `schedlog`'s
own times do not join, so slots are matched on SFN, unwrapped. Exits 1 on any
miss. On a local DDS run, 14 759 of 14 759 grants and 1 163 of 1 163
HARQ-ACKs matched. Standard library only. Tested in `ran/py/tests`.

## ran_grid.py — the DU's PRB × slot grid

```bash
python3 tools/ran_grid.py runs/<run_id>/trace-join/tbs.csv --at 12.5 --slots 200 --out grid.svg
python3 tools/ran_grid.py runs/<run_id>/trace-join/tbs.csv --colour frame --out frames.svg
```

Draws `tbs.csv` (the offline trace-join writes it; see the
[collector README](../ran/collector/README.md)) as an SVG: slots across, PRBs
up, uplink over downlink. Each transmission is a box coloured by what happened
(new data through, a retransmission through, failed, no outcome) and labelled
with its MCS; hovering shows its slot, RNTI, HARQ id, TBS and SDUs. `--at` is
seconds after the file's first grant. Slots count across the SFN's 10.24 s
wrap. Standard library only. Tested in `ran/py/tests`.

With `--colour frame` the colour is the application frame each transmission
carried, so the picture shows how many slots and PRBs one point cloud took and
where the next begins. The colours repeat; the number above a frame's first
box names it (`env_seq`, or a video frame's RTP timestamp), and a cloud's
result on the downlink has the same number and colour. A box that carried
several frames is split, not to scale; a red outline is a failed transmission;
grey carried no known frame. It needs the `frame` column, which only the
offline trace-join writes.

## ran_delays.py — where a frame's time goes, section by section

```bash
python3 tools/ran_delays.py runs/<run_id>/trace-join/frames.csv --out delays.svg
```

Draws the time between neighbouring measuring points of the 5G path, uplink
and downlink, from trace-join's `frames.csv`. It takes each frame's last
packet, so a frame's sections add up to its whole way. The sections differ by
five orders of magnitude, so each is a dot (median) on a line (p5 to p95) over
a logarithmic axis; the strip above each panel shows the same time to scale.
Frames not seen at every point are left out. Example:
[ran-delays.svg](../docs/diagrams/ran-delays.svg). Standard library only.
Tested in `ran/py/tests`.

## lidar_dataset.py — a recorded lidar dataset into the replay format

```bash
python3 tools/lidar_dataset.py ford ~/IJRR-Dataset-1/SCANS datasets/ford-campus-1
python3 tools/lidar_dataset.py ford <SCANS> <out> --first 100 --count 600   # a window
```

Writes `points.f32` (float32 x y z, frames back to back) and `index.json`
(frames with offsets, point counts and the recorded sweep times), which the
lidar client replays with `pattern=dataset` ([ros2/README.md](../ros2/README.md#replaying-a-recorded-dataset)).
Reads the Ford Campus Vision and Lidar Dataset's MAT v5 scans today. Standard
library only. A scan whose compressed data ends early -- five of Ford run 1's
3,817 -- is kept when its points and timestamp decoded whole, and listed in
`index.json` as `recovered`. Tested in `ran/py/tests`.

## Still to come

- Notebooks plotting latency vs. payload size, rate, and impairment.
- Full-run percentile computation (the live snapshots use a sliding window;
  the CSV is the source of truth for whole-run statistics — see
  [ADR-0004](../docs/architecture/adr/0004-exact-percentiles.md)).

Reading a run:

```python
import pandas as pd, json, pathlib
run = pathlib.Path("runs/<run_id>")
meta = json.loads((run / "run.json").read_text())
edge = pd.read_csv(run / "edge-0" / "samples.csv")
edge["network_ms"] = edge["network_ns"] / 1e6
```

`run.json` carries the workload, impairment, transport, and the git SHAs
that produced the data — always report it alongside any figure.
