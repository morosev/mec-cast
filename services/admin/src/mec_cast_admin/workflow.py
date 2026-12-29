"""Detecting that the workflow is not established, and saying what to do.

The two failure modes this exists for are the ones already named in the node
docstrings as silent: a `reliability` QoS mismatch, and a publisher with no
subscriber. Both produce zero frames, zero errors, and a full-length run
discovered worthless at analysis time. Nothing in the platform could detect
either until now.

Findings are **derived on every pass, never stored**, so a condition that
clears simply stops being reported and there is no stale-alert bug class.

Every finding carries a `remedy`. A diagnostic that says something is wrong
without saying what to do is a worse version of silence, because it costs
attention as well.

NOTE for doc-sync: the remedies below embed commands, ports and file paths.
They are operator documentation that happens to live in a .py file, and they
rot when a script, port or make target is renamed. See
`.claude/skills/doc-sync/references/code-to-doc-map.md`.
"""

from __future__ import annotations

from dataclasses import dataclass
from datetime import timedelta
from typing import Any

from .protocol import (
    MIDDLEWARE_NODE_TYPES,
    NODE_PROFILE,
    NodeState,
    NodeType,
    middleware_of,
    profile_of,
)
from .registry import NodeRecord, Registry
from .state import RunState
from .store import Run
from .topology import DEFAULT_ZONE, TopologySpec

#: A client may legitimately publish for a moment before the edge reports its
#: first peer. Below this, "no peer" is startup rather than a fault.
PEER_GRACE_S = 10.0


@dataclass(frozen=True)
class Finding:
    code: str
    severity: str  # "error" | "warn" | "info"
    subject: str
    message: str
    remedy: str
    #: Which zone this is about. Empty for fleet-wide findings that belong to
    #: no single zone. Carried so a run's manifest can freeze its OWN
    #: problems and not another zone's.
    zone: str = ""

    @property
    def profile(self) -> str | None:
        """The scenario this is about -- `robotics`, `media` -- or None for
        what concerns every run: clocks, versions, the RAN, the topology."""
        return finding_profile(self.code)

    def to_dict(self) -> dict[str, Any]:
        return {
            "code": self.code,
            "severity": self.severity,
            "subject": self.subject,
            "message": self.message,
            "remedy": self.remedy,
            "zone": self.zone,
            "profile": self.profile,
        }


#: The findings that belong to one scenario. Everything else -- clocks,
#: versions, logging, the RAN, the topology, a node on the wrong run --
#: concerns any run and is shown with both. WF_<ROLE>_ABSENT follows the
#: role's own profile (protocol.NODE_PROFILE).
FINDING_PROFILE: dict[str, str] = {
    "WF_EDGE_IDLE": "robotics",
    "WF_NO_PEER": "robotics",
    "WF_QOS_MISMATCH": "robotics",
    "WF_NO_FRAMES": "robotics",
    "WF_RENDER_STARVED": "robotics",
    "WF_RENDER_CROSS_HOST": "robotics",
    "WF_TRANSPORT_MISMATCH": "robotics",
    "WF_CODEC_MISMATCH": "robotics",
    "WF_MEDIA_NOT_CONNECTED": "media",
    "WF_STREAM_MISMATCH": "media",
    "WF_MEDIA_NO_FRAMES": "media",
}


def finding_profile(code: str) -> str | None:
    if code in FINDING_PROFILE:
        return FINDING_PROFILE[code]
    if code.startswith("WF_") and code.endswith("_ABSENT"):
        try:
            return NODE_PROFILE[NodeType(code[3:-7].lower())]
        except ValueError:
            return None
    return None


#: WF_RAN_SOURCES_DISAGREE: the relative gap that counts as disagreement, and
#: the throughput below which both sources are too near idle to compare.
RAN_PARITY_TOLERANCE = 0.25
RAN_PARITY_FLOOR_BPS = 100_000


def _rising(record: NodeRecord, key: str) -> bool | None:
    """Whether a counter grew since the previous pass.

    None when there is no previous sample yet — the first pass after a node
    connects must not be read as "flat" — and None when the counter went
    DOWN: it was reset, which is no evidence either way. Nodes restart their
    counters per run, and a RAN collector reports its idle count before a run
    and the run's own count after, so the first pass after every start saw
    e.g. 120 -> 9 and raised the silent-collector finding on a collector
    receiving reports at full rate. It failed CI intermittently, timing-dependent.
    """
    if key not in record.counters or key not in record.previous_counters:
        return None
    now, before = record.counters[key], record.previous_counters[key]
    if now < before:
        return None
    return now > before


#: WF_RUN_TOO_LONG: the share of the recording limit from which it warns.
RUN_LONG_WARN_RATIO = 0.8

#: Below this many packets through the CU-UP a join rate says nothing yet.
JOIN_MIN_PACKETS = 500
#: The share of the CU-UP's packets that a tap, or the DU's rows, should cover.
JOIN_MIN_RATE = 0.9


def _join_findings(
    run: Run | None,
    taps: list[NodeRecord],
    collectors: list[NodeRecord],
    joiners: list[NodeRecord],
) -> list[Finding]:
    """trace-join's findings: rows that do not reach it, or do not join.

    A source counts as sending when its own counter rises: a tap's
    `recorded`, a collector's `trace_records`. trace-join names the run's
    sources `pkt-<site>`, `du-<host>` and `cu-<host>`.
    """
    run_id = run.run_id if run is not None else None
    if run_id is None:
        return []
    sending_taps = [
        t
        for t in taps
        if t.state == NodeState.RUNNING and t.run_id == run_id and _rising(t, "recorded")
    ]
    sending_ran = [
        c for c in collectors if c.state == NodeState.RUNNING and _rising(c, "trace_records")
    ]
    if not sending_taps and not sending_ran:
        return []
    joining = [j for j in joiners if j.state == NodeState.RUNNING and j.run_id == run_id]
    if not joining:
        names = ", ".join(r.node_id for r in sending_taps + sending_ran)
        return [
            Finding(
                "WF_JOIN_ABSENT",
                "warn",
                (sending_taps + sending_ran)[0].node_id,
                f"{names} record trace rows, but no trace-join takes part in the run: "
                "no live path delays.",
                "Start trace-join on the infra host (deploy/lab/compose.infra.yml, "
                "`trace-join`; locally the compose profile trace) with ADMIN_URL set. "
                "The run's files can still be joined afterwards: "
                "`trace-join runs/<run_id>`.",
            )
        ]
    findings: list[Finding] = []
    for j in joining:
        sources = set((j.params or {}).get("sources") or [])
        missing = [
            t.node_id for t in sending_taps if f"pkt-{(t.params or {}).get('site')}" not in sources
        ] + [
            c.node_id
            for c in sending_ran
            if not any(s.startswith(f"{c.node_type.value}-") for s in sources)
        ]
        # The first rows reach trace-join a moment after the source records
        # them: judge only once it has some from somewhere.
        if missing and sources:
            findings.append(
                Finding(
                    "WF_JOIN_NO_ROWS",
                    "warn",
                    j.node_id,
                    f"{j.node_id} gets no rows from {', '.join(missing)}, which "
                    f"{'is' if len(missing) == 1 else 'are'} recording. Their packets "
                    "are left out of the live path delays.",
                    "Set TRACE_JOIN_ADDR on each to the infra host (the lab's compose "
                    "defaults it to INFRA_HOST) and let UDP 55620 through to it.",
                )
            )
        if _rising(j, "rows_lost"):
            findings.append(
                Finding(
                    "WF_JOIN_LOSS",
                    "warn",
                    j.node_id,
                    f"{j.node_id} is losing rows on the way to it: "
                    f"{j.counters.get('rows_lost')} datagrams so far in this run.",
                    "UDP 55620 drops between the hosts and trace-join, or its host cannot "
                    "keep up. The run's own files are complete: join them afterwards "
                    "(`trace-join runs/<run_id>`).",
                )
            )
        c = j.counters
        with_cu = c.get("with_cu", 0)
        if with_cu < JOIN_MIN_PACKETS:
            continue
        low = []
        if any(s.startswith("pkt-") for s in sources):
            low.append(("a tap", c.get("with_cu_tap", 0) / with_cu))
        if any(s.startswith("du-") for s in sources):
            low.append(("the DU's rows", c.get("with_cu_du", 0) / with_cu))
        low = [(what, rate) for what, rate in low if rate < JOIN_MIN_RATE]
        if low:
            findings.append(
                Finding(
                    "WF_JOIN_LOW",
                    "warn",
                    j.node_id,
                    f"Of {with_cu} packets through the CU-UP, "
                    + ", ".join(f"{rate:.0%} joined {what}" for what, rate in low)
                    + ".",
                    "To a tap: the fingerprints differ when GRO/LRO/TSO/GSO merge or split "
                    "packets at the tap (ethtool -K <if> gro off lro off tso off gso off), "
                    "or when TRACE_FILTER leaves the run's traffic out. To the DU: the PDCP "
                    "SN length differs (the CU's qos[].pdcp.sn), or the DU's rows end "
                    "incomplete (trace_pdus_incomplete) when its exporter drops records.",
                )
            )
    return findings


#: Message and remedy for each role whose absence is worth reporting. Kept
#: out of the spec because these are operator documentation — they name
#: commands and make targets, and doc-sync checks them (see the module note).
_ABSENCE_PROSE: dict[NodeType, tuple[str, str]] = {
    NodeType.EDGE: (
        "No edge node is connected, so nothing is receiving the stream.",
        "Local: `make up-admin`. Lab: `bash deploy/lab/deploy.sh edge <user@host>`. "
        "If it is running, check that its ADMIN_URL points at this service.",
    ),
    NodeType.CLIENT: (
        "No client node is connected, so no frames are being produced.",
        "Local: `make up-admin`. Lab: `bash deploy/lab/deploy.sh ue <user@host>`.",
    ),
    NodeType.XAPP: (
        "No E2 xApp is connected; this run will have no E2SM-KPM figures.",
        "Lab: `bash deploy/lab/ric/oran-sc-ric.sh xapp` (or `flexric.sh xapp`) on the "
        "infra host. Local: "
        "`make up-ran-admin`. The JSON tap still records RAN KPIs without it.",
    ),
    NodeType.RELAY: (
        "No media relay is connected, so nothing can forward the video.",
        "Lab: `RELAY_PUBLIC_IP=<N6 address> bash deploy/lab/deploy.sh relay <user@host>`. "
        "If it is running, check that its ADMIN_URL points at this service.",
    ),
    NodeType.SENDER: (
        "No media sender is connected, so no video is being produced.",
        "On the sending UE: `node client.js <config>` with role send, mode relay, and "
        "ADMIN_URL (or admin_url) pointing at this service.",
    ),
    NodeType.RECEIVER: (
        "No media receiver is connected, so nothing measures the video's arrival.",
        "On the receiving UE: `node client.js <config>` with role recv, mode relay, and "
        "ADMIN_URL (or admin_url) pointing at this service.",
    ),
    NodeType.DU: (
        "No DU collector is connected; this run will have no DU metrics "
        "(scheduler, MAC, RLC, PHY).",
        "Deploy the du role on the DU host with `bash deploy/lab/deploy.sh du "
        "<user@host>`, or accept the run without RAN metrics — it is still a "
        "valid latency run.",
    ),
    NodeType.CU: (
        "No CU collector is connected; this run will have no CU metrics (PDCP, NGAP, RRC).",
        "Deploy the cu role on the CU host with `bash deploy/lab/deploy.sh cu "
        "<user@host>` (on the local 5G testbed: `make up-local-5g RAN=1`), or "
        "accept the run without CU metrics.",
    ),
}


def ric_script(params: dict) -> str:
    """The script that runs the RIC this xApp's adapter talks to."""
    return "flexric.sh" if params.get("adapter") == "flexric" else "oran-sc-ric.sh"


def _centre(middleware: str | None) -> str:
    """What the client and the edge meet through, by middleware (ADR-0013)."""
    if middleware and middleware.startswith("dds"):
        return "DDS Discovery Server"
    return "Zenoh router"


def _no_peer_remedy(middleware: str | None) -> str:
    """WF_NO_PEER's remedy for the middleware the nodes run."""
    if middleware and middleware.startswith("dds"):
        return (
            "The client and edge are not meeting through the DDS Discovery Server. Check "
            "it is reachable from the UE at <MIDDLEWARE_HOST>:11811, and that "
            "DDS_INTERFACES names an interface that was up when each node started: Fast "
            "DDS drops one that is down (the node logs 'All whitelist interfaces were "
            "filtered out') and never receives. Restart that node once it is up."
        )
    return (
        "The client and edge are not meeting on the Zenoh router. Check the router is "
        "reachable from the UE at tcp/<MIDDLEWARE_HOST>:7448 (quic 7449 with "
        "MIDDLEWARE_LINK=quic), and that MIDDLEWARE_HOST names the edge's host."
    )


def diagnose(
    registry: Registry,
    run: Run | None,
    *,
    admin_sha: str = "",
    topology: TopologySpec | None = None,
    clock_offset_warn_ns: int = 0,
    max_run_duration_s: float = 0,
) -> list[Finding]:
    """Everything currently wrong, worst first."""
    findings: list[Finding] = []
    # No spec passed means the built-in role rules, which is what every
    # caller got before topology existed — the defaults ARE today's behaviour.
    spec = topology if topology is not None else TopologySpec()
    online = registry.online()

    # Everything role-shaped below is judged WITHIN a zone. A flat partition
    # would let a DU in zone B satisfy zone A's WF_DU_ABSENT, and would
    # pair every client against every edge across zones — N x M spurious
    # WF_QOS_MISMATCH and WF_NO_PEER findings the moment a second zone
    # exists. An undeclared deployment has exactly one zone, so this is the
    # same computation it always was.
    zone_of = lambda r: r.zone or DEFAULT_ZONE  # noqa: E731
    zones = sorted({zone_of(r) for r in online}) or [DEFAULT_ZONE]
    if run is not None and getattr(run, "zone", None):
        # A run is scoped to its zone: diagnosing the others while it is the
        # subject would attribute their faults to it.
        zones = [c for c in zones if c == run.zone] or [run.zone]

    clients = [r for r in online if r.node_type == NodeType.CLIENT]
    edges = [r for r in online if r.node_type == NodeType.EDGE]
    ran_collectors = [r for r in online if r.node_type in (NodeType.DU, NodeType.CU)]
    dus = [r for r in online if r.node_type == NodeType.DU]
    xapps = [r for r in online if r.node_type == NodeType.XAPP]
    taps = [r for r in online if r.node_type == NodeType.PKT]
    joiners = [r for r in online if r.node_type == NodeType.JOIN]
    renderers = [r for r in online if r.node_type == NodeType.RENDER]

    run_is_active = run is not None and run.state in {
        RunState.STARTING,
        RunState.RUNNING,
        RunState.DEGRADED,
    }
    # A check about one scenario's nodes judges them only while a run of that
    # scenario is on: an idle edge is a fault in a robotics run and expected
    # in a media one, which recruits no edge (ADR-0015).
    active_profile = profile_of(run.params) if run_is_active else None
    robotics_active = active_profile == "robotics"
    media_active = active_profile == "media"

    # --- a run about to be stopped for its length --------------------------
    # Ahead of the watchdog in Orchestrator._supervise_run, which stops it at
    # the limit. The message names the time, not the hours left: a text that
    # changed on every pass would push a snapshot to every page each time.
    if (
        max_run_duration_s
        and run is not None
        and run.state
        in {
            RunState.RUNNING,
            RunState.DEGRADED,
        }
    ):
        started = run.started_at()
        elapsed = run.recording_seconds()
        if (
            started is not None
            and elapsed is not None
            and elapsed >= RUN_LONG_WARN_RATIO * max_run_duration_s
        ):
            stop_at = started + timedelta(seconds=max_run_duration_s)
            findings.append(
                Finding(
                    "WF_RUN_TOO_LONG",
                    "warning",
                    run.run_id,
                    f"This run will be stopped at {stop_at:%Y-%m-%d %H:%M} UTC, when it "
                    f"reaches the {max_run_duration_s / 3600:g} h limit. It ends cleanly "
                    "and keeps its data.",
                    "Forgotten? Stop it now. The limit cannot be raised for this run: "
                    "restarting the admin would fail it. For a longer one, set "
                    "MECADM_MAX_RUN_DURATION_S (seconds, 0 for no limit) on the admin "
                    "before starting the run.",
                    zone=run.zone or DEFAULT_ZONE,
                )
            )

    # --- roles missing entirely ------------------------------------------
    # Which roles must be present, and how loudly to say so, is the topology
    # spec's business now — the same source the quorum rule and the page's
    # role chips read, so the three cannot disagree. Only the prose stays
    # here, because a remedy is operator documentation and not a rule.
    for zone in zones:
        in_zone = [r for r in online if zone_of(r) == zone]
        present = {role: [r for r in in_zone if r.node_type == role] for role in NodeType}
        # Only the roles of the run's profile: a media run lacks no lidar.
        roles = spec.roles_for(profile_of(run.params)) if run is not None else spec.roles
        for role_spec in roles:
            if role_spec.absence is None or present.get(role_spec.role):
                continue
            if not run_is_active:
                continue
            detail = _ABSENCE_PROSE.get(role_spec.role)
            if detail is None:
                continue
            message, remedy = detail
            where = f" in zone {zone}" if len(zones) > 1 else ""
            findings.append(
                Finding(
                    f"WF_{str(role_spec.role).upper()}_ABSENT",
                    role_spec.absence,
                    str(role_spec.role) if len(zones) == 1 else f"{zone}/{role_spec.role}",
                    message.rstrip(".") + where + "." if where else message,
                    remedy,
                    zone=zone,
                )
            )

    # --- the declared fleet, when there is one ----------------------------
    # Only meaningful once an operator has written deploy/lab/topology.yml.
    # Without it these say nothing, which is the point: validation is opt-in,
    # and an undeclared fleet is not a wrong fleet.
    if spec.declared:
        for record in online:
            declared = spec.find(record.node_id)
            if declared is not None:
                # A node that reports a different zone from the one it is
                # declared in is a deployment mistake, not a topology one:
                # ZONE was set wrong, or the wrong compose file reached the
                # host. Worth catching because the node still works perfectly
                # — it just gets grouped with the wrong zone's results.
                if record.zone and record.zone != declared.zone:
                    findings.append(
                        Finding(
                            "WF_TOPOLOGY_ZONE_MISMATCH",
                            "warn",
                            record.node_id,
                            f"{record.node_id} reports zone {record.zone!r} but "
                            f"{spec.source} declares it in {declared.zone!r}.",
                            f"Set ZONE={declared.zone} on that host (or fix the "
                            f"declaration in {spec.source}) and restart the node. "
                            "Until then its samples are attributed to the wrong "
                            "zone in any per-zone comparison.",
                        )
                    )
                continue
            findings.append(
                Finding(
                    "WF_TOPOLOGY_UNDECLARED",
                    "warn",
                    record.node_id,
                    f"{record.node_id} is connected but not declared in "
                    f"{spec.source}. It is participating in runs while the "
                    "declared topology says it should not exist.",
                    f"Add it to {spec.source} (role: {record.node_type}, "
                    f"host: {record.host}), or stop it if it is a leftover "
                    "container from another experiment — a stray node of a "
                    "required role can satisfy quorum and quietly join a run.",
                )
            )
        if run_is_active:
            online_ids = {r.node_id for r in online}
            for node in spec.nodes:
                if node.node_id in online_ids:
                    continue
                findings.append(
                    Finding(
                        "WF_TOPOLOGY_MISSING",
                        "warn",
                        node.node_id,
                        f"{node.node_id} is declared in {spec.source} "
                        f"(zone {node.zone}) but has never connected.",
                        f"Deploy it, or remove it from {spec.source} if the "
                        "fleet has genuinely shrunk. A declared node that never "
                        "arrives means the run covers less of the topology than "
                        "whoever reads the results will assume.",
                    )
                )

    # A renderer is optional like the RAN collectors, but its absence is not
    # reported at all — only a renderer that is present and starved, which
    # means the edge is not sending the downlink it is being asked to draw.
    for render in renderers:
        if not robotics_active or not render.subscribed:
            continue
        edge_producing = any(_rising(e, "frames") for e in edges)
        if edge_producing and not _rising(render, "frames"):
            findings.append(
                Finding(
                    "WF_RENDER_STARVED",
                    "error",
                    render.node_id,
                    f"Renderer {render.node_id} is subscribed but receiving nothing "
                    "while the edge is processing frames.",
                    "The edge only sends the downlink when `publish_result` is true — "
                    "it is off by default. Set PUBLISH_RESULT=1 on the edge (or "
                    "`-p publish_result:=true`) and recreate the container. Also "
                    "confirm the renderer's `reliability` matches the edge's "
                    "`result_reliability`: a best_effort publisher with a reliable "
                    "subscriber is an incompatible pair and delivers nothing.",
                )
            )

    # The nodes of one zone must share a middleware and a link.
    #
    # Both are fixed when a node process starts -- one Zenoh or Fast DDS
    # session, one link, from MIDDLEWARE / MIDDLEWARE_LINK (ADR-0013) -- and
    # each node reports what it really runs (`params.middleware`,
    # `params.transport`). Nothing is declared per run: the run records what
    # its participants reported (run.json `middleware`). What can go wrong is
    # a zone whose nodes disagree, e.g. a client redeployed on dds/udp beside
    # an edge still on zenoh/tcp. Across middlewares nothing flows at all;
    # across links of one middleware the data crosses two transports, so a
    # comparison would measure a mixture -- and nothing in the CSVs would show
    # it. Nodes with no ROS session (the DU and CU collectors, the E2 xApp) are not
    # compared, whatever they report.
    for zone in zones:
        reported = {
            r.node_id: mw
            for r in online
            if zone_of(r) == zone
            and r.node_type in MIDDLEWARE_NODE_TYPES
            and (mw := middleware_of(r.params))
        }
        kinds = sorted(set(reported.values()))
        if len(kinds) < 2:
            continue
        counts = {k: list(reported.values()).count(k) for k in kinds}
        majority = max(kinds, key=lambda k: (counts[k], k == "zenoh/tcp"))
        peers = sorted(n for n, k in reported.items() if k == majority)
        others = f"{', '.join(peers)} {'runs' if len(peers) == 1 else 'run'}"
        for node_id, kind in sorted(reported.items()):
            if kind == majority:
                continue
            findings.append(
                Finding(
                    "WF_TRANSPORT_MISMATCH",
                    "error",
                    node_id,
                    f"{node_id} runs on {kind!r}, while {others} on "
                    f"{majority!r}. A run in this zone would cross two transports "
                    "(or, across middlewares, carry nothing), and its data would "
                    "describe neither.",
                    "Deploy every node of the zone with the same MIDDLEWARE and "
                    "MIDDLEWARE_LINK and RECREATE the odd container: both are fixed "
                    "when the process starts, so restarting a run cannot change them.",
                    zone=zone,
                )
            )

    # The nodes of one zone must use one point-cloud codec (ADR-0014).
    #
    # The lidar client, the edge and the renderer each listen or publish only
    # on their codec's topics (mec_cast/cloud or mec_cast/cloud_gpcc, and the
    # result likewise), so a pair that disagrees exchanges nothing -- silently,
    # since no subscriber sees a wrong message. A run's `codec` parameter sets
    # every node alike, so when idle a disagreement is only in the configured
    # defaults (CODEC) and matters to a run that does not name a codec: a
    # warning. While nodes are running it is what the run is doing: an error.
    for zone in zones:
        nodes = [
            r
            for r in online
            if zone_of(r) == zone
            and r.node_type in MIDDLEWARE_NODE_TYPES
            and (r.params or {}).get("codec")
        ]
        codecs = sorted({str(r.params["codec"]) for r in nodes})
        if len(codecs) < 2:
            continue
        counts = {c: sum(str(r.params["codec"]) == c for r in nodes) for c in codecs}
        majority = max(codecs, key=lambda c: (counts[c], c == "none"))
        running = any(r.state is NodeState.RUNNING for r in nodes)
        peers = sorted(r.node_id for r in nodes if r.params["codec"] == majority)
        others = f"{', '.join(peers)} {'uses' if len(peers) == 1 else 'use'}"
        for r in sorted(nodes, key=lambda r: r.node_id):
            codec = str(r.params["codec"])
            if codec == majority:
                continue
            findings.append(
                Finding(
                    "WF_CODEC_MISMATCH",
                    "error" if running else "warning",
                    r.node_id,
                    f"{r.node_id} uses codec {codec!r}, while {others} {majority!r}. "
                    "Each listens only on its codec's topics, so between them "
                    + ("nothing is flowing." if running else "a run would carry nothing."),
                    "Name the codec in the run (params.codec) -- it is applied to "
                    "every node -- or deploy every node of the zone with the same "
                    "CODEC.",
                    zone=zone,
                )
            )

    # Clocks, checked BEFORE a run rather than after it is spoiled.
    #
    # Every envelope carries the node's CLOCK_REALTIME in `ts_ns` -- the same
    # clock its recorder stamps samples with -- so the admin has been holding
    # the evidence all along and discarding it. A node a second adrift here
    # will record cross-host delays wrong by a second.
    #
    # This is the only clock check that needs nobody to remember anything.
    # Per-host checks pass while a pair is seconds apart, because each host is
    # perfect against its own reference; `verify-ptp.sh --peer` compares two
    # ends but only when a human runs it. This runs on every frame.
    if clock_offset_warn_ns:
        adrift = [
            r
            for r in online
            if r.clock_offset_ns is not None and abs(r.clock_offset_ns) > clock_offset_warn_ns
        ]
        # If EVERY node looks adrift, the odd one out is the admin. Saying so
        # matters: the alternative is an operator "fixing" a healthy fleet.
        everyone = len(adrift) == len(online) and len(online) > 1
        for record in adrift:
            seconds = record.clock_offset_ns / 1e9
            direction = "behind" if seconds > 0 else "ahead of"
            findings.append(
                Finding(
                    "WF_CLOCK_OFFSET",
                    "error",
                    record.node_id,
                    f"{record.node_id} reports a clock {abs(seconds):.3f} s "
                    f"{direction} the admin's. Every cross-host delay it "
                    "records will be wrong by that much."
                    + (
                        " EVERY node shows this, so suspect the ADMIN host's"
                        " clock before touching the nodes."
                        if everyone
                        else ""
                    ),
                    "Both ends of a cross-host subtraction must trace to the "
                    "SAME grandmaster; being disciplined is not enough. On "
                    "each host: `sudo pmc -u -b 0 'GET PARENT_DATA_SET'` must "
                    "show one grandmasterIdentity, and "
                    "`bash deploy/lab/ptp/verify-ptp.sh --peer <other-host>` "
                    "must agree. A host can report nanosecond accuracy while "
                    "following the wrong clock entirely.",
                    zone=zone_of(record),
                )
            )

    # Unsynchronised clocks. A one-way delay cannot be negative, so a node
    # reporting any is telling us the sending host's clock is AHEAD of its
    # own -- and the whole skew lands in every cross-host figure it records.
    #
    # This is an error rather than a warning because the run keeps looking
    # healthy: frames flow, CSVs grow, the page shows green. Only the numbers
    # are wrong, and they are the reason the run exists. `ptp.reliable` says
    # whether PTP THINKS it is disciplined; this says the arithmetic came out
    # impossible, which is the stronger statement.
    for record in online:
        skewed = int((record.counters or {}).get("negative_delays") or 0)
        if skewed:
            findings.append(
                Finding(
                    "WF_CLOCK_SKEW",
                    "error",
                    record.node_id,
                    f"{record.node_id} recorded {skewed} impossible (negative) "
                    "delay(s): the sending host's clock is ahead of this one's. "
                    "Every cross-host figure from this node is wrong by the skew.",
                    "Clocks disagree. Run `bash deploy/lab/ptp/verify-ptp.sh "
                    "--peer <other-host>` on one endpoint naming the other: "
                    "per-host checks pass while the pair is seconds apart, so "
                    "the comparison is the one that finds it. Seconds of skew "
                    "are structural, not drift — usually two grandmasters, or "
                    "CLOCK_REALTIME disciplined from a different PHC than the "
                    "one ptp4l feeds (check `grep refclock /etc/chrony/` "
                    "against `ethtool -T <iface>`). Discard this run's "
                    "cross-host numbers. The renderer's own e2e_ns survives, "
                    "since both its stamps come off one host (ADR-0009).",
                    zone=zone_of(record),
                )
            )

    # A renderer on a host with no lidar client loses ADR-0009's property:
    # its e2e_ns subtracts a capture stamp taken on ANOTHER host's clock, so
    # the "PTP-free round trip" quietly becomes PTP-dependent like every
    # other cross-host figure. The number still computes; it just no longer
    # means what site 2 is documented to mean — which is exactly the kind of
    # silent redefinition worth interrupting someone for.
    client_hosts = {c.host for c in clients}
    for render in renderers:
        if not robotics_active or render.state is not NodeState.RUNNING:
            continue
        if client_hosts and render.host not in client_hosts:
            findings.append(
                Finding(
                    "WF_RENDER_CROSS_HOST",
                    "warn",
                    render.node_id,
                    f"Renderer {render.node_id} runs on {render.host!r} but no lidar "
                    "client does. Its e2e_ns is a cross-host difference — "
                    "PTP-dependent, not the PTP-free round trip of ADR-0009.",
                    "Co-locate a lidar client on that host to restore the PTP-free "
                    "round trip, or treat this renderer's e2e_ns like any other "
                    "cross-host metric: valid only while `context.ptp.reliable` "
                    "is true.",
                )
            )

    # --- connected but not doing their job --------------------------------
    for edge in edges:
        if robotics_active and not edge.subscribed:
            findings.append(
                Finding(
                    "WF_EDGE_IDLE",
                    "error",
                    edge.node_id,
                    f"Edge {edge.node_id} is connected but not subscribed to the cloud topic.",
                    "Press Start for this run, or check the node's `admin_autostart` parameter.",
                )
            )

    # --- the silent failures ----------------------------------------------
    streaming_clients = [c for c in clients if c.streaming]
    for client in streaming_clients:
        # Only edges in the SAME zone. Across zones this was a cross-product:
        # N clients x M edges, every pair generating findings about a link
        # that does not exist.
        for edge in edges:
            if zone_of(edge) != zone_of(client):
                continue
            if not edge.subscribed:
                continue

            client_reliability = client.params.get("reliability")
            edge_reliability = edge.params.get("reliability")
            if client_reliability and edge_reliability and client_reliability != edge_reliability:
                findings.append(
                    Finding(
                        "WF_QOS_MISMATCH",
                        "error",
                        f"{client.node_id} -> {edge.node_id}",
                        f"Publisher is {client_reliability!r} and subscriber is "
                        f"{edge_reliability!r}. That pair delivers nothing, silently.",
                        "Set the same `reliability` on both, e.g. RELIABILITY=reliable "
                        "for the whole topology, and restart the run.",
                        zone=zone_of(client),
                    )
                )
                continue

            if not edge.peers and client.streaming_for(PEER_GRACE_S):
                findings.append(
                    Finding(
                        "WF_NO_PEER",
                        "error",
                        f"{client.node_id} -> {edge.node_id}",
                        f"Client {client.node_id} is publishing but {edge.node_id} sees no "
                        "publisher on the cloud topic.",
                        _no_peer_remedy(middleware_of(client.params) or middleware_of(edge.params)),
                        zone=zone_of(client),
                    )
                )
                continue

            client_up = _rising(client, "frames_published")
            edge_up = _rising(edge, "frames")
            if client_up is True and edge_up is False:
                findings.append(
                    Finding(
                        "WF_NO_FRAMES",
                        "error",
                        f"{client.node_id} -> {edge.node_id}",
                        f"{client.node_id} is publishing but {edge.node_id}'s frame count is "
                        "not moving.",
                        "Frames are leaving the client and not arriving. Check the "
                        + _centre(middleware_of(client.params) or middleware_of(edge.params))
                        + " and, if netem is active, whether the offered load exceeds "
                        "what the impaired link can carry.",
                        zone=zone_of(client),
                    )
                )

    # --- the media profile (ADR-0015) -------------------------------------
    relays = [r for r in online if r.node_type == NodeType.RELAY]
    senders = [r for r in online if r.node_type == NodeType.SENDER]
    receivers = [r for r in online if r.node_type == NodeType.RECEIVER]

    # A client whose WebRTC connection to the relay failed: the WHIP/WHEP
    # exchange worked (HTTP), the media path did not (UDP). The relay offers
    # one ICE candidate, RELAY_PUBLIC_IP, and a UE that cannot reach it gets
    # nothing -- the client says so only in its own console.
    for c in senders + receivers:
        state = (c.params or {}).get("connection")
        if not media_active or c.state is not NodeState.RUNNING:
            continue
        if state in ("failed", "disconnected"):
            findings.append(
                Finding(
                    "WF_MEDIA_NOT_CONNECTED",
                    "error",
                    c.node_id,
                    f"{c.node_id}'s WebRTC connection to the relay is {state}: "
                    "signalling reached the relay, the media did not.",
                    "The relay offers exactly one address, RELAY_PUBLIC_IP: it must be "
                    "the one this UE reaches (the N6 address in the lab, a real "
                    "interface address on one machine -- libwebrtc gathers no "
                    "loopback), and UDP on RELAY_PORT (8090) must be open from the UE.",
                    zone=zone_of(c),
                )
            )

    # A receiver playing a stream no sender in its zone publishes receives
    # nothing, and nothing anywhere fails.
    for rcv in receivers:
        if not media_active or rcv.state is not NodeState.RUNNING:
            continue
        wanted = (rcv.params or {}).get("stream")
        published = {
            (s.params or {}).get("stream")
            for s in senders
            if zone_of(s) == zone_of(rcv) and s.state is NodeState.RUNNING
        }
        if wanted and published and wanted not in published:
            findings.append(
                Finding(
                    "WF_STREAM_MISMATCH",
                    "error",
                    rcv.node_id,
                    f"{rcv.node_id} plays stream {wanted!r}, which no sender publishes "
                    f"(published: {', '.join(sorted(map(str, published)))}).",
                    "Name the stream in the run (params.stream) -- it is applied to every "
                    "sender and receiver -- or set the same `stream` in their configs.",
                    zone=zone_of(rcv),
                )
            )

    # Where the video stops: frames encoded at the sender and not reaching
    # the relay is the uplink; frames at the relay and not decoded at the
    # receiver is the downlink.
    for relay in relays:
        if not media_active:
            continue
        zone_senders = [s for s in senders if zone_of(s) == zone_of(relay)]
        zone_receivers = [c for c in receivers if zone_of(c) == zone_of(relay)]
        relay_up = _rising(relay, "frames")
        if any(_rising(s, "frames") for s in zone_senders) and relay_up is False:
            findings.append(
                Finding(
                    "WF_MEDIA_NO_FRAMES",
                    "error",
                    relay.node_id,
                    f"The sender is encoding frames but {relay.node_id}'s frame count "
                    "is not moving.",
                    "The video is not crossing the uplink. Check the sender's connection "
                    "(WF_MEDIA_NOT_CONNECTED) and, under netem or a congested cell, whether "
                    "the link carries the sender's bitrate at all.",
                    zone=zone_of(relay),
                )
            )
        elif relay_up:
            for rcv in zone_receivers:
                if rcv.state is NodeState.RUNNING and _rising(rcv, "frames") is False:
                    findings.append(
                        Finding(
                            "WF_MEDIA_NO_FRAMES",
                            "error",
                            rcv.node_id,
                            f"{relay.node_id} is forwarding frames but {rcv.node_id} decodes none.",
                            "The video is not crossing the downlink, or the receiver plays "
                            "another stream (WF_STREAM_MISMATCH). Check its connection.",
                            zone=zone_of(rcv),
                        )
                    )

    # --- the DU and CU collectors -------------------------------------------
    for collector in ran_collectors:
        if _rising(collector, "datagrams") is False:
            role = str(collector.node_type)  # du | cu
            params = collector.params or {}
            findings.append(
                Finding(
                    f"WF_{role.upper()}_SILENT",
                    "warn",
                    collector.node_id,
                    f"{collector.node_id} is listening but the {role.upper()} is sending it "
                    f"nothing (source: {params.get('source') or 'udp'}, "
                    f"at {params.get('bind') or '?'}).",
                    f"The {role.upper()} exports metrics over its remote_control WebSocket: "
                    "set metrics.enable_json and remote_control (enabled, port 8001) in its "
                    f"config (deploy/lab/ocudu/{role}.mec-cast.yml) and RAN_METRICS_SOURCE=ws "
                    "or auto here. A ws source that cannot connect says why in its status "
                    "(ws_last_error). srsRAN up to 24.x pushed UDP instead: metrics.addr/port "
                    "to this host, port 55555.",
                )
            )

    # --- the OCUDU fork's trace records, at the DU and CU collectors -------
    for collector in ran_collectors:
        if collector.state != NodeState.RUNNING:
            continue
        lost = [
            k
            for k in (
                "trace_lost",
                "trace_exporter_dropped",
                "trace_malformed",
                "trace_write_errors",
            )
            if _rising(collector, k)
        ]
        if lost:
            findings.append(
                Finding(
                    "WF_TRACE_LOSS",
                    "warn",
                    collector.node_id,
                    f"{collector.node_id} is losing trace records: "
                    + ", ".join(f"{k} {collector.counters.get(k)}" for k in lost)
                    + ". Packets whose records are missing cannot be followed through the "
                    + collector.node_type.value.upper()
                    + ".",
                    "trace_exporter_dropped: the exporter's queues in odu/ocu overflowed; raise "
                    "mec_cast_trace.queue_size or lower flush_period_ms. trace_lost: datagrams "
                    "were lost on the way to the collector; check it runs on the same host. "
                    "trace_malformed: the exporter's format version differs from the "
                    "collector's. trace_write_errors: the run directory's disk is full.",
                    zone=zone_of(collector),
                )
            )

    # --- packet taps ------------------------------------------------------
    for tap in taps:
        if tap.state != NodeState.RUNNING:
            continue
        params = tap.params or {}
        where = f"{params.get('ifaces') or '?'} (site {params.get('site') or '?'})"
        lost = [k for k in ("kernel_drops", "write_errors") if _rising(tap, k)]
        if lost:
            findings.append(
                Finding(
                    "WF_PKT_DROPS",
                    "warn",
                    tap.node_id,
                    f"{tap.node_id} is losing rows on {where}: "
                    + ", ".join(f"{k} {tap.counters.get(k)}" for k in lost)
                    + ". Packets it lost cannot be joined to the other sites.",
                    "kernel_drops: the socket buffer overflowed. Narrow TRACE_FILTER to the "
                    "run's traffic, give the container CAP_NET_ADMIN for the 16 MiB buffer, "
                    "or take load off the host. write_errors: the run directory's disk is "
                    "full or not writable.",
                    zone=zone_of(tap),
                )
            )
        if _rising(tap, "seen") is False:
            findings.append(
                Finding(
                    "WF_PKT_SILENT",
                    "warn",
                    tap.node_id,
                    f"{tap.node_id} is recording but sees no packets on {where}.",
                    "Check TRACE_IFACE names the interface the run's traffic crosses here "
                    "(`ip route get <peer>`), and that the tap runs in the network namespace "
                    "holding it: the host's for F1-U, N3 and N6, the UE container's for "
                    "tun_srsue. A modem interface that went down is reopened when it returns.",
                    zone=zone_of(tap),
                )
            )

    # --- trace-join ---------------------------------------------------------
    findings.extend(_join_findings(run, taps, ran_collectors, joiners))

    # --- the E2 xApp -------------------------------------------------------
    for xapp in xapps:
        params = xapp.params or {}
        if params.get("e2_connected") is False:
            findings.append(
                Finding(
                    "WF_XAPP_NO_E2",
                    "warn",
                    xapp.node_id,
                    f"{xapp.node_id} is up but the RIC has no E2 node connected "
                    f"(adapter {params.get('adapter') or '?'}).",
                    "Point the DU at the RIC: the DU config's e2: addr <infra host>, "
                    "bind_addr <DU host>, port 36421 (deploy/lab/ocudu/du.ran-control.yml). Check "
                    f"`bash deploy/lab/ric/{ric_script(params)} status`. Start the RIC before "
                    "the DU; oran-sc-ric also refuses a reconnect for 60 s after a disconnect.",
                    zone=zone_of(xapp),
                )
            )
        elif xapp.state == NodeState.RUNNING and _rising(xapp, "indications") is False:
            findings.append(
                Finding(
                    "WF_KPM_SILENT",
                    "warn",
                    xapp.node_id,
                    f"{xapp.node_id} is subscribed but no KPM indications are arriving.",
                    "Check the subscription in the xApp log and that the UE is attached "
                    "and carrying traffic: srsRAN's E2 agent reports only for active UEs. "
                    "oran-sc-ric documents that its xApps sometimes need a restart before "
                    "indications are delivered.",
                    zone=zone_of(xapp),
                )
            )

    # --- RAN control -------------------------------------------------------
    # A run labelled with a policy that is not in force measures the wrong
    # thing and looks fine doing it — which is why this is an error.
    for xapp in xapps:
        params = xapp.params or {}
        if params.get("policy_state") == "failed":
            findings.append(
                Finding(
                    "WF_POLICY_NOT_APPLIED",
                    "error",
                    xapp.node_id,
                    f"{xapp.node_id} could not apply the run's RAN policy: "
                    f"{params.get('policy_error') or 'no reason given'}.",
                    "The run's data is NOT under the policy it names. Check ran-kpm/"
                    "control.csv for the RIC's answer. oran-sc-ric's PRB-quota encoder "
                    "assumes PLMN 00101, SST 1, SD 1: the lab slice must match. Stop the "
                    "run, or re-send the policy (POST /api/v1/runs/<id>/ran-policy).",
                    zone=zone_of(xapp),
                )
            )

    # --- the two RAN sources agree? ----------------------------------------
    # Throughput is the one quantity both measure (ran/schema/metrics.md). A
    # gap here is either a real disagreement or a wrong KPM scale — the
    # catalogue's "verify" column — and either way it must not pass silently.
    # The DU's scheduler is where UE throughput is, so it is the JSON side.
    for xapp in xapps:
        for du in dus:
            if zone_of(du) != zone_of(xapp) or not (du.run_id and du.run_id == xapp.run_id):
                continue
            for direction in ("dl", "ul"):
                key = f"ue_{direction}_throughput_bps"
                a, b = du.counters.get(key), xapp.counters.get(key)
                if a is None or b is None:
                    continue
                hi, lo = max(a, b), min(a, b)
                if hi < RAN_PARITY_FLOOR_BPS:
                    continue  # both near idle: ratios of noise
                if (hi - lo) / hi > RAN_PARITY_TOLERANCE:
                    findings.append(
                        Finding(
                            "WF_RAN_SOURCES_DISAGREE",
                            "warn",
                            xapp.node_id,
                            f"{direction.upper()} throughput: JSON tap {a / 1e6:.2f} Mbit/s, "
                            f"KPM {b / 1e6:.2f} Mbit/s ({(hi - lo) / hi:.0%} apart).",
                            "A constant ratio (x1000, x8) is a unit: fix the KPM scale in "
                            "ran/schema/metrics.md and both normalisers. A varying gap means "
                            "the sources disagree or describe different UEs. Their windows "
                            "differ by up to one report period, so judge a sustained gap.",
                            zone=zone_of(xapp),
                        )
                    )

    # --- consistency ------------------------------------------------------
    if run is not None:
        for record in online:
            # Only within this run's own zone. A node in another zone is
            # recording that zone's run, which is correct, not a mismatch —
            # comparing across zones reported every other zone's nodes as
            # being on the wrong run the moment two ran at once.
            if zone_of(record) != (getattr(run, "zone", None) or DEFAULT_ZONE):
                continue
            if record.run_id and record.run_id != run.run_id:
                findings.append(
                    Finding(
                        "WF_RUN_MISMATCH",
                        "error",
                        record.node_id,
                        f"{record.node_id} is recording run {record.run_id} while the active "
                        f"run in zone {zone_of(record)} is {run.run_id}.",
                        "Stop that node's run from this page, then start the active run again.",
                        zone=zone_of(record),
                    )
                )

    if admin_sha:
        for record in online:
            if record.version_sha and record.version_sha != admin_sha:
                findings.append(
                    Finding(
                        "WF_VERSION_SKEW",
                        "warn",
                        record.node_id,
                        f"{record.node_id} is running commit {record.version_sha} and this "
                        f"service is {admin_sha}.",
                        "Redeploy that host so the whole topology is on one commit: "
                        "`bash deploy/lab/deploy.sh <role> <user@host>`.",
                    )
                )

    for record in online:
        if _rising(record, "post_failures") is True:
            findings.append(
                Finding(
                    "WF_LOGGING_UNREACHABLE",
                    "warn",
                    record.node_id,
                    f"Snapshots from {record.node_id} are not reaching the logging service. "
                    "CSV recording is unaffected.",
                    "Check LOGGING_URL on that node and that the logging service answers on "
                    "port 8000.",
                )
            )

    # --- participants that vanished mid-run -------------------------------
    if run_is_active:
        for record in registry.participants_of(run.run_id):
            if record.is_online(30.0) or record.departed:
                continue
            findings.append(
                Finding(
                    "WF_PARTICIPANT_LOST",
                    "error",
                    record.node_id,
                    f"{record.node_id} joined this run and has stopped answering.",
                    "The process died or the host is unreachable. Check its container; if it "
                    "comes back it will rejoin this run and append to the same CSV.",
                )
            )

    order = {"error": 0, "warn": 1, "info": 2}
    findings.sort(key=lambda f: (order.get(f.severity, 3), f.code, f.subject))
    return findings
