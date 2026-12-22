# ADR-0014: G-PCC as the point-cloud codec, opt-in and coded frame by frame

- **Status:** Accepted
- **Date:** 2026-10-27
- **Amended:** 2026-10-27 (the fork fixes the codec faults; one codec per run);
  2026-12-22 (codec times recorded per frame)

## Amendment, 2026-10-27 — the fork fixes the faults; one codec per run

Our fork of the codec now fixes the three faults behind decision 4:

- `PredGeomPredictor` and `MotionParameters` initialise every member, so a
  decoder whose first frame is not frame 0 no longer reads garbage.
- After `tmc3_decoder_end_frame` the next data starts a new frame whatever
  its frame counter, so one decoder takes frames of several encoders
  interleaved.
- A manual sequence box (`autoSeqBbox=0`) without `seqSizeWhd` takes the
  default size before the box is derived from it, instead of a size of 0.

A C test of all three crashed every time against the unfixed library and
passes, valgrind-clean, against the fixed one.

Decision 4 therefore changes in how, not in what: every frame is still coded
on its own (no inter prediction, parameter sets in every frame), but the
lidar client, the edge and the renderer now keep **one encoder or decoder
per run** instead of one per frame. That saves about 1 ms per side per frame
in the ROS image (`lidar_scan` at 1 mm: 4.3 ms to encode, 3.7 ms to decode,
against 5.4 and 4.7; the downlink 0.3 and 0.4 ms, against 1.3 and 1.4). A
decoder given a bad frame still starts afresh. The consequence below that
asked the fork for the fix is met.

## Amendment, 2026-12-22 — codec times are recorded per frame

The addition "No new stamps" left open is made: each node records how long it
encoded and decoded a frame, in the sample's `encode_ns` and `decode_ns`
([timing model](../timing-model.md#codec-times)). The envelope and the derived
delays are unchanged.

## Context

Every frame crosses the 5G uplink as a raw `PointCloud2`: 12 bytes per point,
60 KB at the 5,000-point default, 4.8 Mbit/s at 10 Hz. The edge's result
returns the same way. Compression has so far been outside the research
([protocol](../../research/protocol.md): "Compression is not under test"),
and Draco was the codec named for later.

The research asks how large data crosses an industrial 5G link. A codec
changes that directly: the bytes on the air, and the compute on both ends.
MPEG's G-PCC is the standardised codec for exactly this data, with lidar
modes, and our fork of its reference software
([mpeg-pcc-tmc13](https://github.com/morosev/mpeg-pcc-tmc13), in
`third_party/`) adds parallel slice coding and a C interface for embedding
it (`libtmc3codec`).

Measured on our synthetic clouds through that interface (5,000 points,
geometry only, every frame coded on its own, Apple M-series, 20 frames):

| Pattern | Leg | Precision | Raw | Coded | Encode | Decode |
|---|---|---|---|---|---|---|
| `uniform_cube` | uplink | 1 mm | 60 KB | 18.7 KB | 6.5 ms | 5.4 ms |
| `lidar_scan` | uplink | 1 mm | 60 KB | 5.2 KB | 4.4 ms | 3.5 ms |
| `lidar_scan` | uplink | 1 cm | 60 KB | 3.1 KB | 2.8 ms | 2.1 ms |
| `uniform_cube` | downlink, voxel indices | lossless | 45 KB | 1.1 KB | 0.8 ms | 0.4 ms |
| `lidar_scan` | downlink, voxel indices | lossless | 6.6 KB | 135 B | 0.2 ms | 0.1 ms |

The edge's voxel result was identical with and without the codec in every
case. Inside the ROS image (Ubuntu 24.04, aarch64, in a container on the same
Mac) the coded sizes are byte-identical and the times within 10 % for the
uplink, and within 0.5 ms for the downlink.

## Decision

1. **G-PCC, through `libtmc3codec`, is the point-cloud codec.** The ROS image
   builds the library from the submodule and loads it with `ctypes`; no
   language binding of our own is compiled.
2. **Off by default.** A `codec` parameter (`none` | `gpcc`) on the lidar
   client, the edge and the renderer, set as a run parameter and recorded in
   `run.json`. With `none` every node behaves exactly as before, so runs stay
   comparable with every campaign recorded without a codec.
3. **Coded frames travel as their own message, on their own topics.**
   `CompressedCloudWithTelemetry` (the same `TimingEnvelope`, the codec, the
   point count, the voxel size and the coded bytes) on `mec_cast/cloud_gpcc`
   and `mec_cast/result_gpcc`. Reusing the raw topics with another type would
   match nothing and fail silently.
4. **Every frame is a stream of its own.** No inter prediction. The uplink
   may run best-effort and the downlink keeps the newest frame only, so frames
   are dropped by design; with inter prediction one lost frame would corrupt
   every frame after it. Beyond that, the encoder and the decoder are created
   and destroyed for each frame, so every frame is frame 0 of a one-frame
   stream, the reference software's simplest case. In the ROS image this adds
   0.5 to 0.8 ms to each encode and each decode (`lidar_scan` at 1 mm:
   5.4 ms to encode, 4.7 ms to decode, against 4.8 and 3.9). Testing
   found two reference-decoder faults that a long-lived codec meets:
   - A decoder recognises a new frame only by a change of the frame counter,
     so frames from several lidar instances interleaved on one topic, each
     counting from 0, fold into one frame; it has crashed on that.
   - A fresh decoder given a frame whose counter is not 0 reads an
     uninitialised member (`PredGeomPredictor::globalMotionEnabled`), and
     crashes intermittently on Linux. Valgrind confirms the read, and
     confirms it is gone with an encoder per frame.
5. **Positions are quantised to a precision that divides the voxel size**
   (1 mm or 1 cm against 0.5 m). The codec truncates, so no point can cross a
   voxel boundary and the edge's result does not depend on the codec. The
   precision is a run parameter; the bitstream declares metres, so the
   decoder returns metres.
   - **The origin is fixed and explicit.** By default the codec takes it from
     the first frame's bounding box and silently clamps any later point below
     it onto it: a moving shape lost its lower edge, by up to 0.18 m in a few
     frames. The encoder is given a fixed origin and refuses a point below it
     rather than let the codec clamp it.
6. **The downlink is coded losslessly, as voxel indices.** The edge's result
   is already an integer grid, which is what G-PCC codes best.
7. **The timing envelope is unchanged, and so is the meaning of each stamp.**
   - Encoding happens between `capture_ns` and `send_ns`, so it is part of
     the sender delay.
   - Decoding happens after `recv_ns` and before `process_done_ns`, so it is
     part of the processing delay, at the edge and at the renderer.
   - `payload_bytes` is the coded size.

## Rationale

- **G-PCC over Draco.** Draco is a general mesh and point codec. G-PCC is the
  ISO/IEC standard (23090-9) for point clouds, with octree and predictive
  geometry coding designed for spinning lidar. A result about G-PCC is also
  a result about the codec a 5G system is expected to carry. The fork's C
  interface takes numpy arrays without copying and releases the GIL, so the
  nodes stay in Python.
- **The reference software over a production encoder.** No production G-PCC
  encoder is openly available. The reference software is slower than one
  would be; the measurements above say it is fast enough at this point count,
  and the encode and decode times are recorded, not hidden.
- **Opt-in over always on.** A codec changes the bytes, the sender delay and
  the processing delay at once. Off by default keeps every existing
  comparison valid, the way `publish_result` did for the downlink
  ([ADR-0009](0009-render-return-path.md)).
- **No new stamps.** Codec time could be stamped separately, but that changes
  the 64-byte envelope shared with Profile B. Folding it into the sender and
  processing delays keeps the envelope and every derived metric as they are.
  Per-frame encode and decode times can be added to the recorded sample later
  if the analysis needs them apart.
- **Frame by frame over inter prediction.** Inter prediction would cut the
  uplink further on slowly changing scenes, but it needs every frame
  delivered, which only reliable QoS gives, and a single loss then costs
  many frames. It can be revisited for reliable runs only.

## Consequences

- **The codec becomes a factor of a run**, as the middleware is
  ([ADR-0013](0013-two-middlewares.md)): `codec` and the precision are
  recorded per run, and the admin flags a zone whose nodes disagree.
- **The research protocol's known limit changes.** With `codec=none` it still
  holds; with `gpcc` compression is under test, and a run must say which.
- **The image builds C++ from source.** The ROS image gains a build stage,
  the build context includes `third_party/mpeg-pcc-tmc13` (`.dockerignore`),
  the lab deploy syncs it, and CI checks the submodule out. The image build
  loads the library once, so a library that builds but cannot load fails the
  build.
- **The reference decoder is not hardened** against malformed streams. The
  only producer is our own encoder, on a closed lab network.
- **The fork should fix the two decoder faults** (decision 4): initialise
  `PredGeomPredictor`'s members in its constructor, and let
  `tmc3_decoder_end_frame` start a new frame whatever the next counter.
  Per-frame codecs work around both at 0.5 to 0.8 ms per side per frame.
  After the fix, long-lived codecs (one decoder per publisher) would win that
  back.
- **Measured on one machine.** Encode and decode times on the lab's hosts
  (x86-64 or otherwise) must be measured before any timing comparison.
