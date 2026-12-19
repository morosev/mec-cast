# Trace records, v1

The records the OCUDU fork's exporter sends from inside the DU and the CU-UP
(Phase 2 of the packet-level tracing plan). Each record is one event on a
packet's way through the RAN:
- a grant, and the PRBs, MCS and HARQ process behind it;
- its CRC or HARQ-ACK;
- an RLC PDU in a transport block;
- a PDCP SDU through the CU-UP, with its fingerprint;
- the bearers that tie those together.

Joined with the packet taps' rows ([`ran/pkt-tap`](../pkt-tap/README.md)),
they split a packet's delay inside the DU and the CU-UP.

**mec-cast owns this format.** This file is the definition, and
[`records.py`](records.py) is its reference codec. The fork's C++ encoder and
ran-collector's decoder must both agree with them, byte for byte, held
together by [`record_vectors.json`](record_vectors.json):

```bash
python3 ran/trace/records.py      # the vectors, and this file's layout tables, against the codec
```

The fork only encodes. A change to the format is made here first, with new
vectors, and then in the fork and the collector.

## The exporter

The OCUDU fork's `lib/mec_cast_trace` (see [third_party/README.md](../../third_party/README.md#ocudu))
encodes these records. `odu` and `ocu` both read a `mec_cast_trace` config
section:

| Key | Default | Meaning |
|---|---|---|
| `enabled` | `false` | Send records. Off, each hook costs one atomic load |
| `addr`, `port` | `127.0.0.1`, `55610` | Where the datagrams go. mec-cast's configs give the DU 55610 and the CU 55611, so both can share a host |
| `flush_period_ms` | 5 | How often the sender drains the queues |
| `queue_size` | 16384 | Records each of the five queues holds before it drops |
| `max_datagram` | 8192 | Largest datagram, in bytes |
| `sched`, `mac`, `pdcp`, `bearer`, `phy` | `true` | The layers: the slot clock, grants and scheduler events; `MAC_SDU`; the PDCP records; the bearer records; `PUSCH_PHY` |

- **Queues.** Five bounded lock-free queues (`DROPS`' `ring`): 0 the slot
  clock, grants and scheduler events; 1 `MAC_SDU`; 2 the PDCP records; 3 the
  bearer records; 4 `PUSCH_PHY`. A hook encodes its record in place and try-pushes it; a full
  queue drops it and counts it. No hook allocates, locks or blocks.
- **The sender** is one thread, outside OCUDU's executors. Each second it adds
  a `STREAM` record, a `DROPS` record per queue, and the latest bearer records
  again, with their original `t_ns`, so that a collector started later still
  learns the bearers (at most 64).
- **Checked** by the fork's `third_party/ocudu/tests/unittests/mec_cast_trace/` and live in the
  VM: research note §12.

## Transport

- **Datagrams.** One sender thread per process (`odu`, `ocu`) drains the
  exporter's rings and sends UDP datagrams, normally to ran-collector on the
  same host (`127.0.0.1`). A datagram is a header and whole records, at most
  65 000 bytes.
- **Best effort.** Nothing is acknowledged or resent:
  - the datagram `seq` shows a datagram lost between the sender and the
    collector;
  - `DROPS` records count the records a full ring lost before the sender.
- **Files.** A trace file is datagrams back to back, each prefixed by its
  length as a little-endian `u32`. ran-collector writes its run's trace so to
  `runs/<run_id>/ran-du/trace.rtr.zst` or `ran-cu/trace.rtr.zst`, compressed
  with zstd: each second's datagrams one zstd frame, the frames appended, so
  the file is one zstd stream and a crash loses only the last second
  ([ran/collector](../collector/README.md#trace-records)). Runs recorded
  before that have a plain `trace.rtr`. `records.py --dump FILE` prints
  either.
- **Byte order.** Every integer is little-endian. Records are fixed layouts
  whose length is a multiple of 4, with every 8-byte field at an offset that
  is a multiple of 8.

## Datagram header, 24 bytes

| Offset | Field | Type | Meaning |
|---|---|---|---|
| 0 | `magic` | char[4] | `MCTR` |
| 4 | `version` | u8 | 1. A decoder refuses any other |
| 5 | `source` | u8 | 1 the DU (`odu`), 2 the CU-UP (`ocu`) |
| 6 | `nof_records` | u16 | The records that follow |
| 8 | `stream_id` | u32 | Random, drawn once per process start: a new value is a restart |
| 12 | `seq` | u32 | The datagram's number in its stream, from 0: a gap is a lost datagram |
| 16 | `t_ns` | i64 | When the sender sent it, CLOCK_REALTIME ns |

## Record header, 16 bytes

| Offset | Field | Type | Meaning |
|---|---|---|---|
| 0 | `type` | u16 | The record type |
| 2 | `len` | u16 | The record's length in bytes, header included; a multiple of 4 |
| 4 | `ue` | u16 | The DU's `du_ue_index`, or the CU-UP's UE index; `0xFFFF` for none |
| 6 | `cell` | u8 | The DU's cell index; `0xFF` for none (the CU-UP) |
| 7 | `flags` | u8 | See below |
| 8 | `t_ns` | i64 | When the hook ran, CLOCK_REALTIME ns, unless the type says otherwise |

`flags`:

| Bit | Name | Set when |
|---|---|---|
| `0x01` | `RBG` | A grant's resource blocks are an RBG bitmap, not one interval: `prb_start` and `prb_len` give its span, in RBGs |
| `0x02` | `OLLA` | A grant's `olla_cdb` holds the link adaptation offset |
| `0x04` | `SINR` | A CRC's `sinr_cdb` holds the PUSCH SINR |
| `0x08` | `FP` | A PDCP record's `fp` holds the SDU's fingerprint |
| `0x10` | `EVM` | A `PUSCH_PHY`'s `evm_x1000` holds the PUSCH's EVM |
| `0x20` | `TA` | A `PUSCH_PHY`'s `ta_ns` holds the time alignment measured |

**Decoding.** A decoder reads `len` from each record and goes on from there:
- a type it does not know is skipped;
- a known type longer than its layout is read as far as the layout goes, so a
  later revision may append fields without changing the version;
- a `len` under 16, not a multiple of 4, past the end of the datagram, or
  shorter than its type's layout makes the datagram malformed, and so do
  bytes after its last record.

## Common fields

- **Slots** are 4 bytes: `sfn` (u16, 0–1023), `slot` (u8, the slot's index in
  its frame) and `mu` (u8, the numerology: 0 for 15 kHz, 1 for 30 kHz). SFNs
  wrap every 10.24 s; `t_ns` tells two laps apart. `sfn` 0xFFFF means the
  record has no slot.
- **Decibels** are hundredths, in an `i16`: `sinr_cdb` −37 is −0.37 dB.
- **Enumerations** are OCUDU's own, so the encoder writes them as they are:
  - `mcs_table`: 0 qam64, 1 qam256, 2 qam64LowSe, 3 qam1024 (`pdsch_mcs_table`,
    `pusch_mcs_table`);
  - BSR `kind`: 0 short, 1 long, 2 short truncated, 3 long truncated
    (`bsr_format`);
  - `rlc_mode`: 0 TM, 1 UM bidirectional, 2 UM UL only, 3 UM DL only, 4 AM
    (`rlc_mode`).
- **Fingerprints** are the 64-bit value of [fingerprint.md](fingerprint.md)
  as an integer; its text form is the same value as 16 hex digits.

## Record types

| Type | Name | From | Hook | One per |
|---|---|---|---|---|
| 1 | `STREAM` | both | the sender | second, and the first datagram |
| 2 | `SLOT_CLOCK` | DU | the MAC's slot indication | cell, every 10 ms (slot 0 of each frame) |
| 3 | `DL_GRANT` | DU | the scheduler's slot result | PDSCH of a UE |
| 4 | `UL_GRANT` | DU | the scheduler's slot result | PUSCH of a UE |
| 5 | `DL_GRANT_LC` | DU | the scheduler's slot result | logical channel in a PDSCH's TB |
| 6 | `CRC` | DU | the scheduler's CRC event | PUSCH decoded |
| 7 | `HARQ_ACK` | DU | the scheduler's UCI event | HARQ-ACK bit |
| 8 | `SR` | DU | the scheduler's UCI event | scheduling request |
| 9 | `BSR` | DU | the scheduler's BSR event | logical channel group reported |
| 10 | `PHR` | DU | the scheduler's PHR event | power headroom report |
| 11 | `MAC_SDU` | DU | the MAC UL demux, the DL TB assembly | RLC PDU in a TB |
| 12 | `DU_BEARER` | DU | DRB setup | DRB set up or changed |
| 13 | `PDCP_UL` | CU-UP | PDCP RX, at delivery | SDU delivered |
| 14 | `PDCP_DL` | CU-UP | PDCP TX, to F1-U; the discard timer | PDU sent; SDU discarded |
| 15 | `CU_BEARER` | CU-UP | PDU session and DRB setup | DRB set up or changed |
| 16 | `DROPS` | both | the sender | ring, every second |
| 17 | `PUSCH_PHY` | DU | the upper PHY's PUSCH data result | PUSCH decoded |

The hooks' places in the code, and the threads they run on, are in
[the research note's §5–§7](../../docs/research/ocudu-26.10-observability.md#6-hook-sites).

### `STREAM`

Says which build is sending. `source` and `version` repeat the datagram
header's. `nof_cells` is the DU's cell count, 0 when not known (the CU-UP, and
the v1 exporter), `pid` the process id, and `build` the version string:
OCUDU's version and build hash, NUL-padded or cut at 32 bytes.

### `SLOT_CLOCK`

One slot's start on the host clock: `t_ns` is the time the MAC's slot
indication gives for that slot (`mac_cell_timing_context`, the time the
subframe time mapper keeps), not the time the record was made. It is sent for
slot 0 of each frame. `hfn` is the
hyper frame number. A slot time is the lower PHY's processing time plus its
advance, not the radio's sample time (research note §6). A DU-side analysis
turns any record's slot into host time from the nearest `SLOT_CLOCK` of its
cell.

### `DL_GRANT`, `UL_GRANT`

One UE's PDSCH or PUSCH in one slot's scheduler result. `t_ns` is when the
result was produced.

| Field | Meaning |
|---|---|
| slot | The PDSCH's or PUSCH's own slot. A PUSCH was decided `k` slots earlier |
| `rnti`, `harq_id` | The UE's C-RNTI and the HARQ process |
| `new_data`, `rv`, `nof_retx` | New transmission (1) or retransmission; the redundancy version; retransmissions so far |
| `k` | DL: k1, the slots from PDSCH to its HARQ-ACK. UL: k2, the slots from the PDCCH to the PUSCH |
| `order` | The grant's place among the UE grants of its direction in this slot's result, from 0: the scheduler's order |
| `prb_start`, `prb_len` | The VRB interval; with the `RBG` flag, the span of the RBG bitmap |
| `sym_start`, `sym_len` | The OFDM symbols |
| `mcs`, `mcs_table`, `layers` | MCS index, its table, MIMO layers |
| `olla_cdb` | The link adaptation offset in centi-dB, with the `OLLA` flag |
| `tbs` | The transport block size in bytes |
| `pending` | DL: the UE's buffer occupancy in bytes when scheduled. UL: 0 (the scheduler's UL decision has none) |

The first codeword describes a two-codeword PDSCH.

### `DL_GRANT_LC`

The bytes a DL grant gives one logical channel. Its slot, `rnti` and `harq_id`
are its `DL_GRANT`'s.

### `CRC`

A PUSCH's decoding outcome. The slot is the PUSCH's. `ok` is 1 for a good
CRC, 0 for a bad one, and 2 when no PUSCH was detected (DTX). `sinr_cdb` is valid with the `SINR` flag. `t_ns` is
when the scheduler took the indication.

### `HARQ_ACK`

One HARQ-ACK bit for a PDSCH. The slot is the one whose PUCCH or PUSCH carried
it. `ack` is 0 NACK, 1 ACK, 2 DTX.

### `SR`

A scheduling request; the slot is its PUCCH's.

### `BSR`

One logical channel group's buffer size from a BSR. `kind` is the BSR's
format, and `bytes` the buffer size in bytes, as the scheduler converts the
reported index. OCUDU's BSR indication carries no slot, so the record's `sfn`
is 0xFFFF: `t_ns`, when the scheduler took it, places it.

### `PHR`

A power headroom report: `ph_db` is the lower bound of the reported range in
dB, and `pcmax_dbm` that of the configured maximum power, or −128 when
absent. The slot is the PUSCH's that carried it.

### `MAC_SDU`

One RLC PDU in a transport block. This is what ties a transport block to the
PDCP PDUs it carried.

| Field | Meaning |
|---|---|
| slot, `rnti`, `harq_id` | The TB's: equal to its `UL_GRANT`'s or `DL_GRANT`'s |
| `dir` | 0: demultiplexed from a PUSCH TB. 1: assembled into a PDSCH TB |
| `lcid`, `len` | The logical channel; the SDU's length in bytes (the RLC PDU's) |
| `snap_len`, `snap` | The SDU's first `snap_len` bytes (at most 16): the RLC header, then the PDCP header when the RLC PDU holds the start of an SDU. The rest of `snap` is zero |

The RLC SN and segment offset come from `snap`, with the bearer's RLC mode and
SN length from `DU_BEARER`; the PDCP SN follows them. For an uplink TB,
`t_ns` is the demultiplexing time; for a downlink TB, the assembly time. A
HARQ retransmission resends the stored TB and makes no new `MAC_SDU`.

### `DU_BEARER`

A DRB as the DU set it up, keyed by the header's `ue`. `rnti` is 0: the DU
manager creates the DRB without it, and the grants map `ue` to the RNTI. The
record has its `drb` id and `lcid`, `rlc_mode` (OCUDU's: 0 TM, 1 UM
bidirectional, 2 UM uplink only, 3 UM downlink only, 4 AM) and
`rlc_sn_bits`, and its F1-U tunnels: `f1u_ul_teid` the CU-UP's (where the DU
sends uplink), `f1u_dl_teid` the DU's own. These TEIDs are the ones on F1-U,
where the packet taps see them.

### `PDCP_UL`

An uplink SDU leaving the CU-UP's PDCP towards SDAP and N3, in order.

| Field | Meaning |
|---|---|
| `t_ns` | Delivery, after reordering |
| `t_rx_ns` | When its PDU arrived from F1-U |
| `drb`, `sn_bits`, `count` | The DRB, its PDCP SN length, and the COUNT: the SN is its low `sn_bits` bits |
| `sdu_len` | The SDU's length in bytes |
| `fp` | The SDU's fingerprint, with the `FP` flag: unset when the SDU is not IP |

The CU-UP deciphers before it fingerprints, so this record ties a ciphered
F1-U PDU (by TEID and SN) to its packet on N3 and N6 (by fingerprint).

### `PDCP_DL`

A downlink SDU through the CU-UP's PDCP.

| Field | Meaning |
|---|---|
| `t_ns` | When its PDU went to F1-U; with `discarded` 1, when the discard timer removed it |
| `t_rx_ns` | When the SDU arrived from N3 |
| `drb`, `sn_bits`, `count` | As for `PDCP_UL`: the COUNT it was given |
| `discarded` | 0: the PDU was sent. 1: the discard timer removed the SDU from the TX window. A COUNT may have both, the sent record first, when the PDU went out but was not delivered in time |
| `sdu_len`, `fp` | As for `PDCP_UL` |

### `CU_BEARER`

A DRB as the CU-UP set it up: its `pdu_session` and `drb`; N3's tunnels,
`n3_local_teid` (the CU-UP's, where the UPF sends downlink) and
`n3_peer_teid` (the UPF's); and F1-U's, `f1u_ul_teid` (the CU-UP's) and
`f1u_dl_teid` (the DU's, 0 until the DU's tunnel is known).

### `PUSCH_PHY`

The upper PHY's view of one PUSCH, as it hands the data result to the MAC;
the scheduler's `CRC` for the same PUSCH comes after it. The slot is the
PUSCH's. The PHY knows neither the UE index nor the DU's cell index (`ue`
is `0xffff`, `cell` `0xff`), so it joins `CRC` and `UL_GRANT` on `rnti`,
`harq_id` and slot.

| Field | Meaning |
|---|---|
| `crc_ok` | 1 when the transport block's CRC passed |
| `nof_cb`, `nof_cb_decoded` | The codeword's codeblocks, and those the LDPC decoder ran on |
| `ldpc_iters_x100`, `ldpc_iters_max` | The mean LDPC iterations per decoded codeblock, ×100; the most |
| `sinr_cdb` | The SINR, centi-dB, with the `SINR` flag |
| `evm_x1000` | The EVM, ×1000, with the `EVM` flag |
| `ta_ns` | The time alignment measured, ns, with the `TA` flag |
| `t_start_ns` | When the PHY set the PUSCH's processing up; `t_ns` − `t_start_ns` is its decode time |

On the local testbed, 16 084 of 16 085 `CRC`s had their `PUSCH_PHY`, with
the same outcome and SINR; decode time p50 75 µs, p95 106 µs; no record
carried EVM, which the PHY did not measure there.

### `DROPS`

One ring's counters since the stream began: `pushed` records, and `dropped`,
the records lost because the ring was full. `ring` numbers the exporter's
rings; the same number is the same ring for the life of a stream.

## How the records join

```
pkt-tap UE ─fp─ … F1-U (TEID, PDCP SN) ─ DU_BEARER ─ MAC_SDU (RLC SN, PDCP SN) ─ (rnti, harq, slot) ─ UL_GRANT, CRC
                F1-U (TEID, PDCP SN) ─ CU_BEARER ─ PDCP_UL (COUNT, fp) ─fp─ N3, N6
```

- **A grant and its outcome:** `UL_GRANT`, `PUSCH_PHY` and `CRC`, or
  `DL_GRANT` and `HARQ_ACK` k1 slots later, on cell, `rnti`, `harq_id` and
  slot.
- **A TB and its contents:** `MAC_SDU` and the grant on the same cell, `rnti`,
  `harq_id` and slot.
- **An RLC PDU and its packet:** the PDCP SN in `snap` and, through
  `DU_BEARER`, the F1-U TEID, as the DU's F1-U tap records them.
- **F1-U and N3:** the CU-UP's `PDCP_UL` or `PDCP_DL` by TEID (`CU_BEARER`)
  and SN, and by `fp` to the N3 and N6 taps.

## Layouts

Generated by `records.py --tables`; `records.py` fails if these differ from
its own.

<!-- records.py tables: begin -->

#### 1 `STREAM`, 56 bytes

| Offset | Field | Type |
|---|---|---|
| 0 | header | 16 bytes |
| 16 | `source` | u8 |
| 17 | `version` | u8 |
| 18 | `nof_cells` | u8 |
| 19 | — | padding |
| 20 | `pid` | u32 |
| 24 | `build` | char[32] |

#### 2 `SLOT_CLOCK`, 24 bytes

| Offset | Field | Type |
|---|---|---|
| 0 | header | 16 bytes |
| 16 | `sfn` | u16 |
| 18 | `slot` | u8 |
| 19 | `mu` | u8 |
| 20 | `hfn` | u16 |
| 22 | — | padding |

#### 3 `DL_GRANT`, 48 bytes

| Offset | Field | Type |
|---|---|---|
| 0 | header | 16 bytes |
| 16 | `sfn` | u16 |
| 18 | `slot` | u8 |
| 19 | `mu` | u8 |
| 20 | `rnti` | u16 |
| 22 | `harq_id` | u8 |
| 23 | `new_data` | u8 |
| 24 | `rv` | u8 |
| 25 | `nof_retx` | u8 |
| 26 | `k` | u8 |
| 27 | `order` | u8 |
| 28 | `prb_start` | u16 |
| 30 | `prb_len` | u16 |
| 32 | `sym_start` | u8 |
| 33 | `sym_len` | u8 |
| 34 | `mcs` | u8 |
| 35 | `mcs_table` | u8 |
| 36 | `layers` | u8 |
| 37 | — | padding |
| 38 | `olla_cdb` | i16 |
| 40 | `tbs` | u32 |
| 44 | `pending` | u32 |

#### 4 `UL_GRANT`, 48 bytes

| Offset | Field | Type |
|---|---|---|
| 0 | header | 16 bytes |
| 16 | `sfn` | u16 |
| 18 | `slot` | u8 |
| 19 | `mu` | u8 |
| 20 | `rnti` | u16 |
| 22 | `harq_id` | u8 |
| 23 | `new_data` | u8 |
| 24 | `rv` | u8 |
| 25 | `nof_retx` | u8 |
| 26 | `k` | u8 |
| 27 | `order` | u8 |
| 28 | `prb_start` | u16 |
| 30 | `prb_len` | u16 |
| 32 | `sym_start` | u8 |
| 33 | `sym_len` | u8 |
| 34 | `mcs` | u8 |
| 35 | `mcs_table` | u8 |
| 36 | `layers` | u8 |
| 37 | — | padding |
| 38 | `olla_cdb` | i16 |
| 40 | `tbs` | u32 |
| 44 | `pending` | u32 |

#### 5 `DL_GRANT_LC`, 28 bytes

| Offset | Field | Type |
|---|---|---|
| 0 | header | 16 bytes |
| 16 | `sfn` | u16 |
| 18 | `slot` | u8 |
| 19 | `mu` | u8 |
| 20 | `rnti` | u16 |
| 22 | `harq_id` | u8 |
| 23 | `lcid` | u8 |
| 24 | `bytes` | u32 |

#### 6 `CRC`, 28 bytes

| Offset | Field | Type |
|---|---|---|
| 0 | header | 16 bytes |
| 16 | `sfn` | u16 |
| 18 | `slot` | u8 |
| 19 | `mu` | u8 |
| 20 | `rnti` | u16 |
| 22 | `harq_id` | u8 |
| 23 | `ok` | u8 |
| 24 | `sinr_cdb` | i16 |
| 26 | — | padding |

#### 7 `HARQ_ACK`, 24 bytes

| Offset | Field | Type |
|---|---|---|
| 0 | header | 16 bytes |
| 16 | `sfn` | u16 |
| 18 | `slot` | u8 |
| 19 | `mu` | u8 |
| 20 | `rnti` | u16 |
| 22 | `harq_id` | u8 |
| 23 | `ack` | u8 |

#### 8 `SR`, 24 bytes

| Offset | Field | Type |
|---|---|---|
| 0 | header | 16 bytes |
| 16 | `sfn` | u16 |
| 18 | `slot` | u8 |
| 19 | `mu` | u8 |
| 20 | `rnti` | u16 |
| 22 | — | padding |

#### 9 `BSR`, 28 bytes

| Offset | Field | Type |
|---|---|---|
| 0 | header | 16 bytes |
| 16 | `sfn` | u16 |
| 18 | `slot` | u8 |
| 19 | `mu` | u8 |
| 20 | `rnti` | u16 |
| 22 | `kind` | u8 |
| 23 | `lcg` | u8 |
| 24 | `bytes` | u32 |

#### 10 `PHR`, 24 bytes

| Offset | Field | Type |
|---|---|---|
| 0 | header | 16 bytes |
| 16 | `sfn` | u16 |
| 18 | `slot` | u8 |
| 19 | `mu` | u8 |
| 20 | `rnti` | u16 |
| 22 | `ph_db` | i8 |
| 23 | `pcmax_dbm` | i8 |

#### 11 `MAC_SDU`, 44 bytes

| Offset | Field | Type |
|---|---|---|
| 0 | header | 16 bytes |
| 16 | `sfn` | u16 |
| 18 | `slot` | u8 |
| 19 | `mu` | u8 |
| 20 | `rnti` | u16 |
| 22 | `harq_id` | u8 |
| 23 | `dir` | u8 |
| 24 | `lcid` | u8 |
| 25 | `snap_len` | u8 |
| 26 | `len` | u16 |
| 28 | `snap` | u8[16] |

#### 12 `DU_BEARER`, 32 bytes

| Offset | Field | Type |
|---|---|---|
| 0 | header | 16 bytes |
| 16 | `rnti` | u16 |
| 18 | `drb` | u8 |
| 19 | `lcid` | u8 |
| 20 | `rlc_mode` | u8 |
| 21 | `rlc_sn_bits` | u8 |
| 22 | — | padding |
| 24 | `f1u_ul_teid` | u32 |
| 28 | `f1u_dl_teid` | u32 |

#### 13 `PDCP_UL`, 48 bytes

| Offset | Field | Type |
|---|---|---|
| 0 | header | 16 bytes |
| 16 | `drb` | u8 |
| 17 | `sn_bits` | u8 |
| 18 | — | padding |
| 20 | `count` | u32 |
| 24 | `sdu_len` | u32 |
| 28 | — | padding |
| 32 | `t_rx_ns` | i64 |
| 40 | `fp` | u64 |

#### 14 `PDCP_DL`, 48 bytes

| Offset | Field | Type |
|---|---|---|
| 0 | header | 16 bytes |
| 16 | `drb` | u8 |
| 17 | `sn_bits` | u8 |
| 18 | `discarded` | u8 |
| 19 | — | padding |
| 20 | `count` | u32 |
| 24 | `sdu_len` | u32 |
| 28 | — | padding |
| 32 | `t_rx_ns` | i64 |
| 40 | `fp` | u64 |

#### 15 `CU_BEARER`, 36 bytes

| Offset | Field | Type |
|---|---|---|
| 0 | header | 16 bytes |
| 16 | `pdu_session` | u8 |
| 17 | `drb` | u8 |
| 18 | — | padding |
| 20 | `n3_local_teid` | u32 |
| 24 | `n3_peer_teid` | u32 |
| 28 | `f1u_ul_teid` | u32 |
| 32 | `f1u_dl_teid` | u32 |

#### 16 `DROPS`, 28 bytes

| Offset | Field | Type |
|---|---|---|
| 0 | header | 16 bytes |
| 16 | `ring` | u16 |
| 18 | — | padding |
| 20 | `dropped` | u32 |
| 24 | `pushed` | u32 |

#### 17 `PUSCH_PHY`, 48 bytes

| Offset | Field | Type |
|---|---|---|
| 0 | header | 16 bytes |
| 16 | `sfn` | u16 |
| 18 | `slot` | u8 |
| 19 | `mu` | u8 |
| 20 | `rnti` | u16 |
| 22 | `harq_id` | u8 |
| 23 | `crc_ok` | u8 |
| 24 | `nof_cb` | u16 |
| 26 | `nof_cb_decoded` | u16 |
| 28 | `ldpc_iters_x100` | u16 |
| 30 | `ldpc_iters_max` | u8 |
| 31 | — | padding |
| 32 | `sinr_cdb` | i16 |
| 34 | `evm_x1000` | u16 |
| 36 | `ta_ns` | i32 |
| 40 | `t_start_ns` | i64 |

<!-- records.py tables: end -->
