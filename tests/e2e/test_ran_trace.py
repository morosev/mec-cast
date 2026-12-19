"""Host-side e2e: the packet-level RAN trace against a simulated RAN.

    trace-sim --exporter records--> du-collector --PDU rows--> trace-join -> logging
              --exporter records--> cu-collector --PDCP rows-/      \\-> runs/<id>/trace-join/
              --UE and core tap rows---------------------------/

trace-sim (ran/sim/trace_sim.py) plays the fork's exporter on the DU and the
CU-UP and the two packet taps for one UE sending DDS frames uplink, so every
service downstream of the radio runs as it does on the lima VM: record
decoding, RLC reassembly, the joins by PDCP SN and fingerprint, frames,
windows, and the entries posted to the logging service.

    make test-e2e            # or: pytest tests/e2e/test_ran_trace.py -v
"""

import middleware  # noqa: F401 - sets MIDDLEWARE / COMPOSE_PROFILES
import csv
import json
import os
import pathlib
import subprocess
import time
import urllib.parse
import urllib.request
import uuid

import pytest

REPO = pathlib.Path(__file__).resolve().parents[2]
COMPOSE = [
    "docker",
    "compose",
    "-f",
    "deploy/compose/logging.yml",
    "-f",
    "deploy/compose/local.yml",
    "-f",
    "deploy/compose/ran.yml",
    "-f",
    "deploy/compose/ran-trace.yml",
]
SERVICES = [
    "postgres",
    "logging",
    "ran-sim",
    "du-collector",
    "cu-collector",
    "trace-join",
    "trace-sim",
]
DURATION_S = 10
FPS, PACKETS, HARQ_FAIL = 10, 5, 7
#: trace-join lets a journey go after 3 s, and its frame with it.
SETTLE_S = 6


def compose(args, env, check=True):
    return subprocess.run(
        COMPOSE + args,
        cwd=REPO,
        env=env,
        check=check,
        capture_output=True,
        text=True,
        timeout=900,
    )


def wait_http_ok(url: str, timeout_s: float) -> None:
    deadline = time.monotonic() + timeout_s
    while time.monotonic() < deadline:
        try:
            with urllib.request.urlopen(url, timeout=2) as resp:
                if resp.status == 200:
                    return
        except Exception:  # noqa: BLE001, S110 - retry loop
            pass
        time.sleep(1)
    raise TimeoutError(f"{url} not ready after {timeout_s}s")


def entries(run_id: str) -> list[dict]:
    query = urllib.parse.urlencode(
        {"trace_id": run_id, "service": "mec-cast-ran-trace", "limit": 1000}
    )
    with urllib.request.urlopen(
        f"http://localhost:8000/api/v1/logs?{query}", timeout=10
    ) as r:
        body = json.loads(r.read())
    return body["items"] if isinstance(body, dict) else body


@pytest.fixture(scope="module")
def trace_run():
    run_id = str(uuid.uuid4())
    env = dict(
        os.environ,
        RUN_ID=run_id,
        SIM_FPS=str(FPS),
        SIM_PACKETS=str(PACKETS),
        SIM_HARQ_FAIL=str(HARQ_FAIL),
    )
    up = compose(["up", "-d", "--build", *SERVICES], env, check=False)
    if up.returncode != 0:
        pytest.fail("compose up failed:\n" + (up.stderr or "")[-3000:])
    try:
        wait_http_ok("http://localhost:8000/health/ready", 90)
        time.sleep(DURATION_S)
        compose(["stop", "-t", "5", "trace-sim"], env)
        time.sleep(SETTLE_S)
        # The collectors flush their files when they stop.
        compose(["stop", "-t", "10", "du-collector", "cu-collector"], env)
        logs = compose(
            ["logs", "trace-sim", "du-collector", "cu-collector", "trace-join"],
            env,
            check=False,
        ).stdout
        yield run_id, logs
    finally:
        compose(["down", "--remove-orphans"], env, check=False)


def journeys(run_id: str) -> list[dict]:
    path = REPO / "runs" / run_id / "trace-join" / "journeys.csv"
    if not path.exists():
        return []
    with path.open() as f:
        return list(csv.DictReader(f))


def test_every_packet_joins_its_du_and_cu_rows(trace_run):
    run_id, logs = trace_run
    js = journeys(run_id)
    assert len(js) >= 3 * FPS * PACKETS, f"only {len(js)} journeys\n{logs[-3000:]}"
    stages = ("t_ue", "t_du_first", "t_du_done", "t_cu_rx", "t_cu_out", "t_n6")
    missing = [j for j in js if not all(j[s] for s in stages)]
    # The run's edges: packets the sim sent as a collector stopped.
    assert len(missing) <= 2 * PACKETS, (
        f"{len(missing)} of {len(js)} journeys miss a stage: {missing[:2]}\n{logs[-3000:]}"
    )
    full = [j for j in js if j not in missing]
    assert all(j["dir"] == "uplink" and j["drb"] == "1" for j in full)
    order = [[int(j[s]) for s in stages] for j in full]
    assert all(t == sorted(t) for t in order), "stages out of order"


def test_the_air_interface_detail_rides_along(trace_run):
    run_id, _ = trace_run
    js = [j for j in journeys(run_id) if j["t_du_first"]]
    assert js
    retx = sum(int(j["harq_retx"] or 0) for j in js)
    # Every HARQ_FAILth TB fails once: one packet per TB.
    assert abs(retx - len(js) / HARQ_FAIL) <= 3, (retx, len(js))
    assert all(j["phy_decode_ns"] == "80000" for j in js)
    assert all(j["prbs"] == "52" and j["mcs_min"] == "9" for j in js)


def test_frames_and_windows_reach_the_logging_service(trace_run):
    run_id, logs = trace_run
    got = entries(run_id)
    frames = [e for e in got if e["context"]["kind"] == "frame"]
    windows = [e for e in got if e["context"]["kind"] == "window"]
    assert len(frames) >= 3 * FPS, f"only {len(frames)} frame entries\n{logs[-3000:]}"
    assert windows, "no window entries"
    full = [f for f in frames if f["context"]["packets"] == PACKETS]
    assert len(full) >= len(frames) - 2
    ctx = full[0]["context"]
    assert ctx["with_du"] == PACKETS and ctx["with_cu"] == PACKETS
    assert {"ue", "du_first", "cu_out", "n6"} <= set(ctx["stages"])
    metrics = {r["metric"] for r in ctx["norm"]}
    assert "frame.packets" in metrics, sorted(metrics)


def test_nothing_was_lost_or_malformed(trace_run):
    _, logs = trace_run
    join = [l for l in logs.splitlines() if "trace-join" in l and "datagrams lost" in l]
    assert join, logs[-3000:]
    assert "(0 datagrams lost)" in join[-1], join[-1]
    for node in ("du-collector", "cu-collector"):
        done = [l for l in logs.splitlines() if node in l and "done: RunReport" in l]
        assert done, f"{node} never reported\n{logs[-3000:]}"
        assert "malformed: 0, lost: 0" in done[-1], done[-1]
