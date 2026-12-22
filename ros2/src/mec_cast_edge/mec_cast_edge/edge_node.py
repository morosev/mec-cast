"""mec-cast MEC edge subscriber.

Receives `CloudWithTelemetry`, stamps `recv_ns` as the very first action in
the callback, runs a deterministic processing step (centroid + occupied
voxel count), stamps `process_done_ns`, and feeds the sample to the shared
telemetry recorder (per-frame CSV + periodic snapshots to the logging
service).

Parameters (shared set from MecCastNode: run_id, runs_dir, logging_url,
admin_url, admin_autostart, admin_instance — every environment variable is
demoted to a default, so a laptop run needs no exports):
    reliability      (str,  default reliable)  must match the publisher's
    qos_depth        (int,  default 10)
    publish_result   (bool, default false) republish the processed cloud on
                     `mec_cast/result` for a renderer at the UE
    result_reliability (str, default best_effort)  downlink QoS
    result_qos_depth (int,  default 1)  display semantics: newest frame wins
    codec            (str,  default $CODEC or none)  none | gpcc. With gpcc
                     the clouds arrive G-PCC coded on `mec_cast/cloud_gpcc`
                     and are decoded here, as part of processing; the result
                     goes out coded, as voxel indices on `mec_cast/result_gpcc`
                     (ADR-0014). A run's `codec` parameter overrides it

With `publish_result` false — the default — this node is a terminal consumer
exactly as it always was, and the uplink measurements are byte-for-byte
comparable with every run recorded before the downlink existed. Turning it on
adds a return path so `mec_cast_render` can measure a round trip that never
leaves the UE's clock; see ADR-0009.

With no `admin_url` the node behaves exactly as it always has: one Recorder
built at startup from the run_id parameter, one subscription, recording until
the process stops. With an admin, the run lifecycle moves to the control
plane and the Recorder is built per run — see ADR-0007.
"""

import os

import numpy as np
from rclpy.qos import HistoryPolicy, QoSProfile, ReliabilityPolicy
from sensor_msgs.msg import PointCloud2, PointField
from std_msgs.msg import Header

import mec_cast_telemetry as tel
from mec_cast_admin_client import protocol as ap
from mec_cast_admin_client.node_base import MecCastNode, spin
from mec_cast_admin_client.sites import SITE_EDGE
from mec_cast_codec import gpcc
from mec_cast_msgs.msg import CloudWithTelemetry, CompressedCloudWithTelemetry, TimingEnvelope

VOXEL_SIZE = 0.5
CLOUD_TOPIC = "mec_cast/cloud"
#: The same clouds G-PCC coded (ADR-0014), on a topic of their own.
CLOUD_GPCC_TOPIC = "mec_cast/cloud_gpcc"
#: Downlink: the processing result, for a renderer at the UE. Off by default
#: — see the `publish_result` parameter.
RESULT_TOPIC = "mec_cast/result"
#: The same result G-PCC coded (ADR-0014). A topic of its own: the same name
#: with another message type would match no subscriber, silently.
RESULT_GPCC_TOPIC = "mec_cast/result_gpcc"
RESULT_FRAME_ID = "mec_cast_edge"
CODECS = ("none", "gpcc")
#: The coding origin of the downlink, in voxels: far enough below anything a
#: sensor reports (about 32 km at 0.5 m) that no voxel is ever refused. It
#: costs about 15 bytes a frame against an origin at 0.
RESULT_ORIGIN_VOXELS = -(1 << 16)


def check_codec(codec: str) -> str:
    if codec not in CODECS:
        raise ValueError(f"codec must be one of {CODECS}, got {codec!r}")
    return codec


def cloud_qos(reliability: str, depth: int) -> QoSProfile:
    """QoS for the point-cloud subscription. Must match the publisher's.

    Deliberately duplicated from the publisher rather than imported: these
    two nodes run on different hosts (UE and MEC edge), so a code-level
    dependency between them would be a lie about the deployment. The
    compatibility rule is the contract, and it is one-directional — a
    BEST_EFFORT publisher with a RELIABLE subscriber matches nothing and
    delivers no data at all, silently.
    """
    if reliability not in ("reliable", "best_effort"):
        raise ValueError(
            f"reliability must be 'reliable' or 'best_effort', got {reliability!r}"
        )
    return QoSProfile(
        reliability=(
            ReliabilityPolicy.RELIABLE
            if reliability == "reliable"
            else ReliabilityPolicy.BEST_EFFORT
        ),
        history=HistoryPolicy.KEEP_LAST,
        depth=depth,
    )


def process_cloud(points: np.ndarray) -> tuple[np.ndarray, np.ndarray]:
    """Deterministic stand-in for real edge processing: centroid + the
    occupied voxels at VOXEL_SIZE resolution.

    Returns the voxel *indices*, not just their count. They were always
    computed here and thrown away; the downlink is that array turned back
    into coordinates, which is why the return path costs one multiply-add
    rather than a second pass over the cloud.
    """
    centroid = points.mean(axis=0)
    voxels = np.unique(np.floor(points / VOXEL_SIZE).astype(np.int32), axis=0)
    return centroid, voxels


def voxel_centres(voxels: np.ndarray) -> np.ndarray:
    """Voxel indices -> the coordinate at the centre of each voxel."""
    return ((voxels.astype(np.float32) + 0.5) * VOXEL_SIZE).astype(np.float32)


def make_pointcloud2(points: np.ndarray, stamp, frame_id: str) -> PointCloud2:
    """Build a PointCloud2 from an (N, 3) float32 array without per-point
    Python overhead.

    Deliberately duplicated from the publisher rather than imported, for the
    same reason `cloud_qos` is: that node runs on the UE and this one on the
    MEC edge, so a code-level dependency between them would be a lie about
    the deployment.
    """
    assert points.dtype == np.float32 and points.ndim == 2 and points.shape[1] == 3
    msg = PointCloud2()
    msg.header = Header(stamp=stamp, frame_id=frame_id)
    msg.height = 1
    msg.width = points.shape[0]
    msg.fields = [
        PointField(name="x", offset=0, datatype=PointField.FLOAT32, count=1),
        PointField(name="y", offset=4, datatype=PointField.FLOAT32, count=1),
        PointField(name="z", offset=8, datatype=PointField.FLOAT32, count=1),
    ]
    msg.is_bigendian = False
    msg.point_step = 12
    msg.row_step = 12 * points.shape[0]
    msg.data = points.tobytes()
    msg.is_dense = True
    return msg


class EdgeNode(MecCastNode):
    NODE_TYPE = ap.NodeType.EDGE
    SERVICE = "mec-cast-edge"
    SITE = SITE_EDGE
    OUT_LEAF = "edge"
    PEER_TOPIC = CLOUD_TOPIC

    def __init__(self, *, node_name: str | None = None,
                 parameter_overrides: list | None = None) -> None:
        super().__init__(
            "mec_cast_edge",
            node_name=node_name,
            parameter_overrides=parameter_overrides,
            autostart_default=True,
        )
        self.declare_parameter("reliability", "reliable")
        self.declare_parameter("qos_depth", 10)
        # Downlink. Off by default: turning it on changes what the edge does
        # with every frame, and old runs must stay comparable.
        self.declare_parameter(
            "publish_result", os.environ.get("PUBLISH_RESULT", "").lower() in ("1", "true")
        )
        self.declare_parameter("result_reliability", "best_effort")
        self.declare_parameter("result_qos_depth", 1)
        self.declare_parameter("codec", os.environ.get("CODEC") or "none")
        self.reliability = str(self.get_parameter("reliability").value)
        self.qos_depth = int(self.get_parameter("qos_depth").value)
        self.publish_result = bool(self.get_parameter("publish_result").value)
        self.result_reliability = str(self.get_parameter("result_reliability").value)
        self.result_qos_depth = int(self.get_parameter("result_qos_depth").value)
        self.default_codec = check_codec(str(self.get_parameter("codec").value))
        #: The codec of the current run: the default unless the run names one.
        self.codec = self.default_codec

        self.sub = None
        self.result_pub = None
        self.result_encoder = None
        self.cloud_decoder = None
        self.result_errors = 0
        self.decode_errors = 0
        self._warned_precision: set[float] = set()
        self.frames = 0
        self.results_published = 0
        self.seq_gaps = 0
        self.last_seq: int | None = None

        self._start()
        self.get_logger().info(
            f"edge up ({'admin=' + self.admin.url if self.admin.enabled else 'run_id=' + str(self.run_id)}, "
            f"qos={self.reliability}/KEEP_LAST({self.qos_depth}))"
        )

    # --- run lifecycle ----------------------------------------------------

    def params(self) -> dict:
        return {
            "reliability": self.reliability,
            "qos_depth": self.qos_depth,
            "publish_result": self.publish_result,
            "result_reliability": self.result_reliability,
            "result_qos_depth": self.result_qos_depth,
            "codec": self.codec,
        }

    def counters(self) -> dict:
        return {
            "frames": self.frames,
            "seq_gaps": self.seq_gaps,
            "results_published": self.results_published,
            "result_errors": self.result_errors,
            "decode_errors": self.decode_errors,
        }

    def _status_extra(self) -> dict:
        return {"subscribed": self.sub is not None}

    def start_run(self, run_id: str, args: dict | None = None) -> None:
        """Build a Recorder for this run and subscribe.

        Subscribing here rather than in __init__ is what makes a stopped edge
        genuinely absent from the ROS graph, which is also what lets the admin
        tell "no subscriber" from "subscriber that is not receiving".
        """
        if self.running:
            if run_id == self.run_id:
                return
            self.stop_run()

        # Checked before anything is built, so a bad value fails the run.start
        # ack and leaves the node idle, not half-started.
        self.codec = check_codec(str((args or {}).get("codec") or self.default_codec))
        # The admin reads peers from the topic actually subscribed.
        self.PEER_TOPIC = CLOUD_GPCC_TOPIC if self.codec == "gpcc" else CLOUD_TOPIC
        self.frames = 0
        self.results_published = 0
        self.result_errors = 0
        self.decode_errors = 0
        self._warned_precision = set()
        self.seq_gaps = 0
        self.last_seq = None
        self._make_recorder(run_id)
        if self.codec == "gpcc":
            # One decoder for the run: frames of every lidar instance on the
            # topic, in whatever order they come.
            self.cloud_decoder = gpcc.Decoder()
            msg_type, callback = CompressedCloudWithTelemetry, self.on_cloud_gpcc
        else:
            msg_type, callback = CloudWithTelemetry, self.on_cloud
        self.sub = self.create_subscription(
            msg_type, self.PEER_TOPIC, callback, cloud_qos(self.reliability, self.qos_depth)
        )
        if self.publish_result:
            if self.codec == "gpcc":
                self.result_encoder = gpcc.Encoder(None, origin_m=(RESULT_ORIGIN_VOXELS,) * 3)
            self.result_pub = self.create_publisher(
                CompressedCloudWithTelemetry if self.codec == "gpcc" else CloudWithTelemetry,
                self.result_topic,
                cloud_qos(self.result_reliability, self.result_qos_depth),
            )
        self.get_logger().info(
            f"edge recording run {run_id} from {self.PEER_TOPIC}"
            + (f" (result -> {self.result_topic})" if self.publish_result else "")
        )

    @property
    def result_topic(self) -> str:
        return RESULT_GPCC_TOPIC if self.codec == "gpcc" else RESULT_TOPIC

    def stop_run(self) -> dict:
        """Unsubscribe, then drain the recorder. Order matters: a callback
        firing into a shut-down recorder would raise."""
        if not self.running:
            return {}
        if self.sub is not None:
            self.destroy_subscription(self.sub)
            self.sub = None
        if self.result_pub is not None:
            self.destroy_publisher(self.result_pub)
            self.result_pub = None
        if self.result_encoder is not None:
            self.result_encoder.close()
            self.result_encoder = None
        if self.cloud_decoder is not None:
            self.cloud_decoder.close()
            self.cloud_decoder = None
        report = self._close_recorder()
        self.get_logger().info(
            f"edge stopped run {self.run_id}: frames={self.frames} "
            f"seq_gaps={self.seq_gaps} report={report}"
        )
        return report

    # --- the hot path -----------------------------------------------------

    def publish_result_cloud(self, env, voxels: np.ndarray) -> int:
        """Send the processed cloud back down to a renderer at the UE.

        Returns how long coding it took, in ns: 0 when it was not coded.

        The envelope carries the **original** `capture_ns`, `seq` and
        `trace_id` forward and takes a fresh `send_ns`. That is the whole
        trick: `capture_ns` was stamped by the publisher on the UE and the
        renderer stamps `process_done_ns` on the same host, so the round trip
        is measured on one clock and owes nothing to PTP. `recv_ns` and
        `process_done_ns` are left at 0 for the renderer to fill — the
        recorder already treats 0 as "not stamped yet" and leaves the derived
        column empty.

        It happens after `process_done_ns` is stamped, so the work done on the
        renderer's behalf is in none of the edge's own delays.
        """
        if self.result_pub is None:
            return 0
        encode_ns = 0
        # A fresh envelope, not a reference to the inbound one: assigning the
        # message field would alias it, and stamping send_ns below would then
        # rewrite the value this callback still needs.
        envelope = TimingEnvelope(
            capture_ns=env.capture_ns,
            recv_ns=0,
            process_done_ns=0,
            seq=env.seq,
            modality=env.modality,
            trace_id=env.trace_id,
        )
        stamp = self.get_clock().now().to_msg()
        if self.result_encoder is not None:
            # The voxel indices themselves, losslessly: the integer grid is
            # what G-PCC codes best, and the renderer computes the centres.
            try:
                data = self.result_encoder.encode(voxels)
                encode_ns = self.result_encoder.last_ns
            except (ValueError, gpcc.CodecError) as exc:
                # The edge's own sample is recorded all the same; a result
                # that cannot be coded is counted and skipped, not fatal.
                self.result_errors += 1
                self.get_logger().error(f"result seq={env.seq} not coded: {exc}")
                return 0
            out = CompressedCloudWithTelemetry(
                envelope=envelope,
                codec="gpcc",
                num_points=int(voxels.shape[0]),
                precision_m=0.0,
                voxel_size_m=VOXEL_SIZE,
                data=data,
            )
            out.header.stamp, out.header.frame_id = stamp, RESULT_FRAME_ID
        else:
            out = CloudWithTelemetry(envelope=envelope)
            out.cloud = make_pointcloud2(voxel_centres(voxels), stamp, RESULT_FRAME_ID)
        # Stamped as late as possible: everything above, encoding included,
        # is sender pipeline.
        out.envelope.send_ns = tel.now_ns()
        self.result_pub.publish(out)
        self.results_published += 1
        return encode_ns

    def on_cloud(self, msg: CloudWithTelemetry) -> None:
        recv_ns = tel.now_ns()  # first line: the arrival stamp
        n = msg.cloud.width * msg.cloud.height
        self._process(
            msg.envelope, recv_ns, len(msg.cloud.data),
            lambda: np.frombuffer(msg.cloud.data, dtype=np.float32).reshape(n, 3),
        )

    def on_cloud_gpcc(self, msg: CompressedCloudWithTelemetry) -> None:
        recv_ns = tel.now_ns()  # first line: the arrival stamp
        precision = float(msg.precision_m)
        steps = VOXEL_SIZE / precision if precision > 0 else 0.0
        if abs(steps - round(steps)) > 1e-6 and precision not in self._warned_precision:
            # The voxels can then differ from the uncoded cloud's: a point
            # truncated to the step may cross a voxel boundary.
            self._warned_precision.add(precision)
            self.get_logger().warning(
                f"coded at {precision} m, which does not divide the voxel size "
                f"{VOXEL_SIZE} m: this run's voxels may differ from the uncoded cloud's"
            )
        # Decoding is processing: it falls between recv_ns and process_done_ns.
        self._process(msg.envelope, recv_ns, len(msg.data), lambda: self.cloud_decoder.decode(bytes(msg.data)))

    def _process(self, env, recv_ns: int, payload_bytes: int, points) -> None:
        """Get the points, process them, send the result, record the sample.

        A frame that cannot be decoded is still recorded, with
        process_done_ns left at 0 -- the recorder then leaves the derived
        delays empty for a frame that was never processed -- and counted in
        `decode_errors`. A run is not ended by one bad frame.
        """
        # With several publishers on one topic their seq streams interleave,
        # so this counter overcounts there — per-instance truth lives in each
        # publisher's own CSV. Kept because it is exact in the 1-client case.
        if self.last_seq is not None and env.seq != self.last_seq + 1:
            self.seq_gaps += 1
        self.last_seq = env.seq

        process_done_ns = 0
        try:
            pts = points()
        except gpcc.CodecError as exc:
            self.decode_errors += 1
            self.get_logger().error(f"seq={env.seq} not decoded: {exc}")
            pts = None
        if pts is not None:
            centroid, voxels = process_cloud(pts)
            process_done_ns = tel.now_ns()

        decode_ns = self.cloud_decoder.last_ns if self.cloud_decoder is not None else 0
        encode_ns = 0
        try:
            if pts is not None:
                encode_ns = self.publish_result_cloud(env, voxels)
        finally:
            # After the result, for its encode time; every stamp is taken
            # already. The frame is recorded even if sending the result failed.
            self.recorder.record(
                seq=env.seq,
                modality=env.modality,
                capture_ns=env.capture_ns,
                send_ns=env.send_ns,
                recv_ns=recv_ns,
                process_done_ns=process_done_ns,
                payload_bytes=payload_bytes,
                site=self.SITE,
                trace_id=bytes(env.trace_id),
                encode_ns=encode_ns,
                decode_ns=decode_ns,
            )
        self.frames += 1
        if pts is None:
            return
        # Parseable progress line — the launch test and humans both read it.
        self.get_logger().info(
            f"processed seq={env.seq} n={len(pts)} voxels={int(voxels.shape[0])} "
            f"centroid=({centroid[0]:.2f},{centroid[1]:.2f},{centroid[2]:.2f}) "
            f"network_ns={recv_ns - env.send_ns}"
        )


def main(args=None) -> None:
    spin(EdgeNode, args)


if __name__ == "__main__":
    main()
