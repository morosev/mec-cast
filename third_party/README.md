# Third-party components

Forks of external libraries, vendored as submodules because mec-cast
extends or builds them. All are excluded from the root Cargo workspace
(`exclude = ["third_party"]`), and all but `mpeg-pcc-tmc13` and `str0m` from
every docker build context (`.dockerignore`) — `webrtc/` alone is ~20 GB.

| Directory | Upstream | Our fork | Why forked |
|---|---|---|---|
| `webrtc/src` | [WebRTC](https://webrtc.googlesource.com/src) | [mec-cast-webrtc](https://github.com/morosev/mec-cast-webrtc) (`mec-cast`) | `SendTimestampNsExtension`; force every frame to be a timing frame; expose encode duration; a release workflow that prebuilds it |
| `str0m` | [algesten/str0m](https://github.com/algesten/str0m) | [mec-cast-str0m](https://github.com/morosev/mec-cast-str0m) (`main`) | none in use: the [relay](../edge/README.md#media-relay) needs only upstream features |
| `mpeg-pcc-tmc13` | [MPEGGroup/mpeg-pcc-tmc13](https://github.com/MPEGGroup/mpeg-pcc-tmc13) (G-PCC reference, v23.0-rc2) | [mpeg-pcc-tmc13](https://github.com/morosev/mpeg-pcc-tmc13) (`master`) | slices of a frame encoded and decoded in parallel; a C interface for embedding the codec |
| `ocudu` | [OCUDU](https://gitlab.com/ocudu/ocudu) (tag `release_26_10`; GitHub mirror [ocudu/ocudu](https://github.com/ocudu/ocudu)) | [mec-cast-ocudu](https://github.com/morosev/mec-cast-ocudu) (`mec-cast`) | the packet-trace exporter: `lib/mec_cast_trace` and its hooks |

## Getting them

```bash
git submodule update --init third_party/str0m          # small
git submodule update --init third_party/mpeg-pcc-tmc13 # small
git submodule update --init third_party/ocudu          # ~110 MB; only DU and CU hosts build it
make fetch-libwebrtc                                    # prebuilt libwebrtc, 60-90 MB
git submodule update --init --recursive third_party/webrtc/src   # the source, ~20 GB
```

`str0m` is an ordinary Cargo crate — `cargo build` inside it just works.
`mpeg-pcc-tmc13` is plain CMake (`mkdir build && cd build && cmake .. && make`),
see its own README. The ROS image builds its `libtmc3codec` from this
submodule ([ADR-0014](../docs/architecture/adr/0014-gpcc-point-cloud-codec.md)),
so the `ue` and `edge` lab roles and CI need it checked out.
The relay image builds against `str0m`, so the `relay` lab role and CI need
it checked out.

`webrtc` is used prebuilt: the fork's release workflow builds linux-x64 and
macos-arm64 archives on a `webrtc-*` tag, [`webrtc.lock`](webrtc.lock) pins
the tag and their SHA-256, and `make fetch-libwebrtc` unpacks the one for
this host into `third_party/libwebrtc/` (ignored by git). The source
checkout is needed only to change the fork; see
[building libwebrtc](../docs/guides/building-libwebrtc.md).

## Keep the str0m delta small

str0m was chosen because it is sans-IO and has what the relay needs upstream:
an RTP mode that forwards packets without depacketizing, and header
extensions registered by URI with user serializers. The relay uses the
fork's `main` unmodified. Keep it that way, so that a plain crates.io
dependency stays a live option; logic belongs in
[`edge/media-relay`](../edge/media-relay/), not in the library.

See [docs/architecture/str0m-profile.md](../docs/architecture/str0m-profile.md).

## OCUDU

The DU and CU hosts, and the lima VM `ran`, build `odu`, `ocu`, `gnb` and
`schedlog` from this submodule with
[`deploy/lab/ocudu/build.sh`](../deploy/lab/ocudu/build.sh). A clean build takes about
7 minutes in the VM. OCUDU stamps the commit it was built from into every
binary's `--version`, so the script refuses a tree that is not at mec-cast's
pin or has local changes. It never enters a docker image.
[docs/research/ocudu-26.10-observability.md](../docs/research/ocudu-26.10-observability.md)
records what the exporter hooks into, and why there.

**What `mec-cast` adds to the release:** the trace exporter, which encodes the
records of [ran/trace/format.md](../ran/trace/format.md) and sends them as UDP
datagrams. It is off unless a config's `mec_cast_trace.enabled` is true.

| Where | What |
|---|---|
| `include/ocudu/mec_cast_trace/`, `lib/mec_cast_trace/` | The library: lock-free queues, the sender thread, the record encoders and the packet fingerprint |
| `apps/services/mec_cast_trace/`, `apps/du/du.cpp`, `apps/cu/cu.cpp` | The `mec_cast_trace` config section, and starting the sender |
| `lib/scheduler/cell_scheduler.cpp`, `cell_event_manager.cpp` | Grants, CRC, HARQ-ACK, SR, BSR and PHR |
| `lib/mac/mac_dl/mac_cell_processor.cpp`, `dl_sch_pdu_assembler.cpp`, `lib/mac/mac_ul/pdu_rx_handler.cpp` | The slot clock, and the RLC PDUs in each transport block |
| `lib/pdcp/pdcp_entity_{rx,tx}.{h,cpp}`, `pdcp_tx_window.h` | PDCP SDUs, with their fingerprints |
| `lib/du/du_high/du_manager/du_ue/du_bearer.cpp`, `lib/cu_up/pdu_session_manager_impl.cpp` | The DRBs and their tunnels |
| `third_party/ocudu/tests/unittests/mec_cast_trace/` | The fingerprint against mec-cast's vectors, and the datagram layout |

- **Licence.** OCUDU is BSD-3-Clause-Open-MPI. Its code may be reused in
  mec-cast if its notice is kept.
- **Record format.** mec-cast specifies the trace record format; the fork only
  encodes it.
- **Keep the delta small.** Hooks and encoding belong in the fork, and
  everything else stays in mec-cast, so that each OCUDU release is a short
  rebase.
- **Moving to a later release:**
  1. Fetch the release's tag from upstream (`release_*` are tags, not branches).
  2. Rebase `mec-cast` onto it and push the branch.
  3. Bump the pin here, then rebuild.
