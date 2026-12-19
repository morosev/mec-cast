"""The node/admin wire protocol.

One versioned JSON envelope carries every frame in both directions::

    {"v": 1, "type": "hello", "msg_id": "<uuid4>", "ts_ns": 1712345678901234567,
     "node_id": "edge-mec01-0", "payload": { }}

``ts_ns`` is CLOCK_REALTIME nanoseconds — the same clock the recorder stamps
samples with, so admin events and measurements share one timeline.

Three implementations must agree on this file: the service, the Python node
client (``ros2/src/mec_cast_admin_client``) and the Rust node client
(``ran/collector/src/admin.rs``). ``tests/vectors.json`` is the shared fixture
that keeps them honest; the Rust test reads the same file.

Compatibility rule: an envelope whose ``v`` differs is rejected outright, but
*payloads* ignore unknown fields. Within a version a newer node may add a field
without breaking an older admin; across versions nothing is assumed.
"""

from __future__ import annotations

import time
import uuid
from enum import StrEnum
from typing import Any

from pydantic import BaseModel, ConfigDict, Field

PROTOCOL_VERSION = 1


class NodeType(StrEnum):
    CLIENT = "client"
    EDGE = "edge"
    #: The RAN metrics collectors, one beside each OCUDU component: the DU
    #: (`odu`) and the CU (`ocu`), each reading its own remote_control JSON.
    DU = "du"
    CU = "cu"
    #: The E2 xApp on the near-RT RIC (ADR-0010): the standards-path RAN
    #: source beside the DU and CU collectors' JSON metrics.
    XAPP = "xapp"
    RENDER = "render"
    #: The media profile (ADR-0015): the str0m relay on the edge, and the
    #: WebRTC client as a sender or a receiver on a UE. Named after their
    #: output directories (relay/, sender/, receiver/).
    RELAY = "relay"
    SENDER = "sender"
    RECEIVER = "receiver"
    #: A packet tap (ran/pkt-tap): one row per IP packet at one vantage point
    #: of the user plane (the UE's modem interface, F1-U, N3, N6). One per
    #: site, so a host may run several; its node id names the site,
    #: `pkt-<host>-<site>`.
    PKT = "pkt"
    #: trace-join (ran/trace-join) on the infra host: joins the taps' and the
    #: DU's and CU's trace rows per run, live. Its status is the admin's run's
    #: sources (params.sources) and join counts.
    JOIN = "join"


#: The node types that run a ROS middleware session -- Zenoh or Fast DDS
#: (ADR-0013) -- and so report it as `params.middleware` and its link as
#: `params.transport`. The DU and CU collectors and the xApp have none: a
#: transport they report (a collector's udp/ws metrics feed) is not a
#: middleware link.
MIDDLEWARE_NODE_TYPES = frozenset({NodeType.CLIENT, NodeType.EDGE, NodeType.RENDER})

#: What a run measures, from its params.profile: the robotics profile's
#: point clouds over ROS (the default, and every run before profiles), or the
#: media profile's WebRTC video through the relay (ADR-0015). A run recruits
#: the node types of its profile, and its quorum is theirs.
PROFILES = ("robotics", "media")
DEFAULT_PROFILE = "robotics"

#: The profile each node type serves. The RAN sources are in neither: they
#: measure the radio under whatever runs over it, so they join both.
NODE_PROFILE: dict[NodeType, str | None] = {
    NodeType.CLIENT: "robotics",
    NodeType.EDGE: "robotics",
    NodeType.RENDER: "robotics",
    NodeType.RELAY: "media",
    NodeType.SENDER: "media",
    NodeType.RECEIVER: "media",
    NodeType.DU: None,
    NodeType.CU: None,
    NodeType.XAPP: None,
    NodeType.PKT: None,
    NodeType.JOIN: None,
}


#: The media profile's node types, and what each reports in params that
#: run.json keeps per participant: the stream, the video it sent, the
#: libwebrtc release it was built on, the relay's address.
MEDIA_NODE_TYPES = frozenset({NodeType.RELAY, NodeType.SENDER, NodeType.RECEIVER})
MEDIA_PARAMS = ("stream", "video", "libwebrtc", "relay_url", "public_addr")


def profile_of(params: dict[str, Any] | None) -> str:
    """A run's profile: params.profile, else the robotics default."""
    return str((params or {}).get("profile") or DEFAULT_PROFILE)


def serves(node_type: NodeType | str, profile: str) -> bool:
    """Whether a node of this type takes part in a run of this profile."""
    try:
        own = NODE_PROFILE[NodeType(node_type)]
    except ValueError:
        return False
    return own is None or own == profile


#: The RMW each middleware runs on, as run.json records it.
MIDDLEWARE_RMW = {"zenoh": "rmw_zenoh_cpp", "dds": "rmw_fastrtps_cpp"}

#: The point-cloud codecs a run may name (ADR-0014): the nodes' `codec`
#: parameter and the run's params.codec.
CODECS = ("none", "gpcc")


def middleware_of(params: dict[str, Any] | None) -> str | None:
    """``"zenoh/tcp"``, ``"dds/udp"``...: what a node runs on, or None if it
    reported no middleware."""
    params = params or {}
    name = str(params.get("middleware") or "")
    link = str(params.get("transport") or "")
    if not name:
        return None
    return f"{name}/{link}" if link else name


class MessageType(StrEnum):
    # node -> admin
    HELLO = "hello"
    STATUS = "status"
    ACK = "ack"
    PONG = "pong"
    GOODBYE = "goodbye"
    # admin -> node
    WELCOME = "welcome"
    COMMAND = "command"
    PING = "ping"
    ERROR = "error"


NODE_TO_ADMIN = frozenset(
    {MessageType.HELLO, MessageType.STATUS, MessageType.ACK, MessageType.PONG, MessageType.GOODBYE}
)
ADMIN_TO_NODE = frozenset(
    {MessageType.WELCOME, MessageType.COMMAND, MessageType.PING, MessageType.ERROR}
)


class CommandType(StrEnum):
    RUN_START = "run.start"
    RUN_STOP = "run.stop"
    STREAM_START = "stream.start"
    STREAM_STOP = "stream.stop"
    STATUS_REPORT = "status.report"
    #: A RAN control policy for the run's xApp, mid-run (ADR-0011). Nodes
    #: that do not know it ignore it; only the xApp is sent it.
    RAN_POLICY = "ran.policy"


class NodeState(StrEnum):
    """What a node reports about itself. Distinct from a *run's* state."""

    IDLE = "idle"
    RUNNING = "running"
    ERROR = "error"


class ProtocolError(ValueError):
    """A frame that cannot be interpreted under this protocol version."""


def now_ns() -> int:
    """CLOCK_REALTIME nanoseconds, matching ``mec_cast_telemetry.now_ns()``."""
    return time.time_ns()


def new_msg_id() -> str:
    return str(uuid.uuid4())


def node_id(node_type: NodeType | str, host: str, instance: int = 0) -> str:
    """``<node_type>-<host>-<instance>``.

    Stable across restarts, which is what makes reconnection idempotent and
    lets an operator address one node out of many.
    """
    return f"{node_type}-{host}-{instance}"


class _Payload(BaseModel):
    """Payloads tolerate unknown fields; see the compatibility rule above."""

    model_config = ConfigDict(extra="ignore")


class Envelope(BaseModel):
    model_config = ConfigDict(extra="ignore")

    v: int
    type: MessageType
    msg_id: str
    ts_ns: int
    node_id: str | None = None
    payload: dict[str, Any] = Field(default_factory=dict)


# --- node -> admin payloads ------------------------------------------------


class Version(_Payload):
    sha: str = ""
    tag: str = ""


class HelloPayload(_Payload):
    node_type: NodeType
    node_id: str
    host: str = ""
    #: Which zone this node belongs to: one DU, its UEs and its edge, run
    #: as one unit (not a radio cell -- a DU may serve several, and the edge
    #: is in none). Empty means "not declared", which is every deployment
    #: that has not written a topology file; the admin then treats it as the
    #: single default zone. Additive under the `extra="ignore"` rule, so a
    #: node that predates this field still connects.
    zone: str = ""
    pid: int = 0
    version: Version = Field(default_factory=Version)
    state: NodeState = NodeState.IDLE
    run_id: str | None = None
    autostart: bool = False
    params: dict[str, Any] = Field(default_factory=dict)


class Peer(_Payload):
    """A counterpart this node is exchanging data with.

    For the edge, one publisher on the cloud topic. For a DU collector, one UE
    from its last metrics report.
    """

    peer_id: str
    first_seen_ns: int | None = None
    last_seen_ns: int | None = None
    detail: dict[str, Any] = Field(default_factory=dict)


class StatusPayload(_Payload):
    """One shape for all three node types.

    A single model rather than a discriminated union: every field below is
    meaningful for at least two of the three, and the diagnostics in
    ``workflow.py`` read them uniformly. Node-type specifics live in
    ``params``, ``counters`` and ``peers`` rather than in the schema.
    """

    node_type: NodeType
    state: NodeState
    run_id: str | None = None
    streaming: bool = False
    subscribed: bool = False
    peers: list[Peer] = Field(default_factory=list)
    params: dict[str, Any] = Field(default_factory=dict)
    counters: dict[str, int] = Field(default_factory=dict)
    autostart: bool = False
    last_error: str | None = None
    report: dict[str, Any] = Field(
        default_factory=dict,
        description="The recorder's final accounting, sent once in the status that "
        "follows a stop. Empty at all other times. A run stopped from the admin "
        "leaves the node process alive, so this cannot wait for the goodbye frame.",
    )


class AckPayload(_Payload):
    in_reply_to: str
    ok: bool = True
    error: str | None = None


class GoodbyePayload(_Payload):
    reason: str = "shutdown"
    run_id: str | None = None
    final_report: dict[str, Any] = Field(default_factory=dict)


# --- admin -> node payloads ------------------------------------------------


class ActiveRun(_Payload):
    run_id: str
    label: str = ""
    params: dict[str, Any] = Field(default_factory=dict)


class WelcomePayload(_Payload):
    server_version: str
    protocol: int = PROTOCOL_VERSION
    keepalive_s: float = 10.0
    offline_timeout_s: float = 30.0
    active_run: ActiveRun | None = None


class CommandPayload(_Payload):
    command: CommandType
    target_node_type: NodeType | None = None
    run_id: str | None = None
    args: dict[str, Any] = Field(default_factory=dict)


class ErrorPayload(_Payload):
    code: str
    message: str
    supported_protocol: int = PROTOCOL_VERSION


_PAYLOAD_MODELS: dict[MessageType, type[_Payload] | None] = {
    MessageType.HELLO: HelloPayload,
    MessageType.STATUS: StatusPayload,
    MessageType.ACK: AckPayload,
    MessageType.PONG: None,
    MessageType.GOODBYE: GoodbyePayload,
    MessageType.WELCOME: WelcomePayload,
    MessageType.COMMAND: CommandPayload,
    MessageType.PING: None,
    MessageType.ERROR: ErrorPayload,
}


def build(
    message_type: MessageType,
    payload: _Payload | dict[str, Any] | None = None,
    *,
    node_id: str | None = None,
) -> dict[str, Any]:
    """Build a complete envelope ready for ``json.dumps``."""
    if isinstance(payload, BaseModel):
        body = payload.model_dump(mode="json", exclude_none=False)
    else:
        body = dict(payload or {})
    return {
        "v": PROTOCOL_VERSION,
        "type": str(message_type),
        "msg_id": new_msg_id(),
        "ts_ns": now_ns(),
        "node_id": node_id,
        "payload": body,
    }


def parse(raw: dict[str, Any]) -> tuple[Envelope, _Payload | None]:
    """Validate an envelope and its payload.

    Raises:
        ProtocolError: on a version mismatch, an unknown type, or a payload
            that does not validate. The caller answers with an ``error`` frame
            rather than closing silently — a version mismatch must be visible.
    """
    if not isinstance(raw, dict):
        raise ProtocolError("frame is not a JSON object")

    version = raw.get("v")
    if version != PROTOCOL_VERSION:
        raise ProtocolError(
            f"unsupported protocol version {version!r}; this service speaks {PROTOCOL_VERSION}"
        )

    try:
        envelope = Envelope.model_validate(raw)
    except Exception as exc:  # pydantic ValidationError
        raise ProtocolError(f"malformed envelope: {exc}") from exc

    model = _PAYLOAD_MODELS.get(envelope.type)
    if model is None:
        return envelope, None
    try:
        return envelope, model.model_validate(envelope.payload)
    except Exception as exc:
        raise ProtocolError(f"malformed {envelope.type} payload: {exc}") from exc
