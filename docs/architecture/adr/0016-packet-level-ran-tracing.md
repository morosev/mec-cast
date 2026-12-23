# ADR-0016: Trace every packet through the RAN with an exporter in an OCUDU fork, packet taps and a joiner

- **Status:** Proposed
- **Date:** 2026-12-19

## Context

A frame's `network_ns` says how late it was, not where it waited. The RAN
sources of ADR-0010 sample the radio beside it, once a report: throughput,
MCS, HARQ failures per UE. Nothing linked one packet to the transport blocks
that carried it, the slot they went in, their retransmissions, or its time in
the DU, on F1-U, in the CU-UP and in the core. The research needs that split,
per packet and per frame, live and in the run's files.

OCUDU 26.10 already exports a great deal (research note
[ocudu-26.10-observability.md](../../research/ocudu-26.10-observability.md)):
JSON metrics per layer, `SCHED` logs, the scheduler trace, the event tracer,
pcaps of MAC, RLC, F1-U and N3. Each is either an aggregate per period or a
file of one layer, and none of them names a packet across layers.

## Decision

1. **A fork of OCUDU with an exporter** (`third_party/ocudu`, branch
   `mec-cast`, `lib/mec_cast_trace`). Hooks beside OCUDU's own visitors encode
   fixed little-endian records — grants, CRCs, HARQ-ACKs, SR/BSR/PHR, MAC SDU
   headers, bearers in the DU; PDCP SDUs with their fingerprint in the CU-UP —
   into bounded lock-free queues. One sender thread batches them into UDP
   datagrams to the component's own collector on loopback (DU 55610, CU
   55611). Off by default; switched on by `mec_cast_trace` in the config.
2. **mec-cast owns the record format** ([ran/trace/format.md](../../../ran/trace/format.md),
   with vectors). The fork only encodes it; the collector, the tools and the
   fork's unit tests are held to the same vectors.
3. **A packet fingerprint** ([fingerprint.md](../../../ran/trace/fingerprint.md)):
   FNV-1a 64 over the IP header fields a path does not change and the first
   16 payload bytes. The CU-UP computes it after deciphering; the packet taps
   (`ran/pkt-tap`) compute it at the UE, F1-U, N3 and N6. One value names a
   packet at every point.
4. **Record locally, stream best effort.** Each source writes its complete
   records to its own run folder: `ran-du/trace.rtr.zst` and `pdus.csv`,
   `ran-cu/trace.rtr.zst`, `pkt-<site>/packets.csv`. Each also sends its rows to
   `trace-join` on the infra host (UDP 55620), which may lose them; losses are
   counted, and the files can be joined again afterwards.
5. **One joiner, two modes** (`ran/trace-join`). It joins taps and CU-UP on
   the fingerprint, and CU-UP and DU on direction, F1-U TEID and PDCP SN, the
   closest in time: each UE counts its own SNs, and the TEID names its bearer
   to both sides. It adds packets up by application frame (RTPS writer and sequence number, RTP SSRC
   and timestamp). Live, it posts per-frame and per-second path delays to the
   logging service, as the RAN tap posts its reports. Offline, it gives the
   same rows from the files.

## Rationale

- **E2 (ADR-0010's xApp)** reports KPM at ≥ 1 s, aggregated per UE: no packet
  and no slot is visible through it.
- **pcaps and logs alone** are files of one layer each, written on the hot
  path, with no field that joins them. MAC pcap stamps cannot hold a 30 kHz
  slot number; there is no PDCP pcap. The scheduler trace sees the scheduler
  only. They remain the check on the exporter: `tools/ran_mac_check.py`
  matches its MAC SDUs and grants to the MAC pcap, and
  `tools/ran_sched_check.py` its grants and HARQ-ACKs to the scheduler trace.
- **The exporter in the fork** costs one atomic load per hook when off, and
  a try-push when on; no hook allocates, locks or blocks. The fork delta is
  one library and a handful of call sites, rebased per OCUDU release.
- **The format in mec-cast**, not the fork, so that the consumer's contract
  does not move with OCUDU, and the fork's own tests check what mec-cast reads.
- **The fingerprint** needs no cooperation from the application or the
  middleware, and survives GTP-U encapsulation; it covers the addresses, so
  a NAT between two points would break it (none is on the path). A sequence
  number of the application would not exist on N3 and inside PDCP.
- **Local first**, because live UDP between hosts can drop, and the research
  needs the complete record of a run, not the share that arrived.

## Consequences

- **A fork to maintain.** OCUDU releases need a rebase of `mec-cast`; the
  binaries carry the fork's commit in their version string.
- **Ciphered or ROHC F1-U** carries no fingerprint on the wire. Those tap
  rows join the CU-UP's record by F1-U TEID and PDCP SN instead, the closest
  in time within 1 s, since an SN repeats once it wraps.
- **A COTS modem shows nothing inside the UE.** The UE side is its host's
  modem interface; access delay (SR, BSR, grant) is bounded from outside.
- **Clocks.** Segments between hosts are differences of PTP-disciplined
  clocks ([timing model](../timing-model.md)); slot times are the lower PHY's
  host time, not the radio's sample time.
- **Overhead in the lab is not yet measured.** Over ZMQ in the VM no record
  was dropped; the lab's maximum-load run, exporter on against off, is still
  to come.
- **Zenoh over TCP has no frame keys**: packets join, frames do not. Trace
  campaigns use DDS over UDP or the media profile.
- **New moving parts on the infra host**: `trace-join`, its port 55620, and
  the admin's `join` node with `WF_JOIN_*` findings.
