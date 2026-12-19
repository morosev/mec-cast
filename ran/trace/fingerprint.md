# Packet fingerprint, v1

A 64-bit value that names one IP packet. It is computed the same way at every
vantage point the packet crosses:
- the UE host, the DU (F1-U), the CU-UP and the core (N3), and the edge (N6),
  by `ran/pkt-tap`;
- inside the CU-UP, by its PDCP layer, into its `PDCP_UL` and `PDCP_DL`
  trace records ([format.md](format.md));
- by the Python tools that join the records.

Two records with the same fingerprint are the same packet, so the difference
of their timestamps is the time the packet took between the two points.

This file is the definition. The implementations must agree with it and with
each other, byte for byte. They are held together by
[`fingerprint_vectors.json`](fingerprint_vectors.json).

## Definition

The fingerprint is the **FNV-1a 64** hash of a byte string, the *input*,
built from the IP packet. All fields are copied as they are on the wire
(network byte order).

### IPv4

| Bytes | Field | From the header |
|---|---|---|
| 1 | `0x04` | — |
| 4 | source address | bytes 12–15 |
| 4 | destination address | bytes 16–19 |
| 1 | protocol | byte 9 |
| 2 | identification | bytes 4–5 |
| 2 | flags and fragment offset | bytes 6–7 |
| 2 | total length | bytes 2–3 |
| P | the first P bytes of the IP payload | from byte 4·IHL |

P = min(16, total length − 4·IHL). The payload starts after any options. The
input is 16 + P bytes, at most 32.

### IPv6

| Bytes | Field | From the header |
|---|---|---|
| 1 | `0x06` | — |
| 16 | source address | bytes 8–23 |
| 16 | destination address | bytes 24–39 |
| 1 | next header | byte 6 |
| 2 | payload length | bytes 4–5 |
| 4 | flow label, as a big-endian 32-bit integer (`00 0F FF FF` mask) | bytes 1–3 |
| P | the first P bytes after the 40-byte fixed header | from byte 40 |

P = min(16, payload length). Extension headers are not walked: they are part
of those P bytes. The input is 40 + P bytes, at most 56.

### The UDP checksum is read as zero

The payload bytes 6 and 7 are written into the input as `00 00` when both of
these hold:
- the IP payload starts with a UDP header:
  - IPv4: protocol 17 and fragment offset 0;
  - IPv6: next header 17 in the fixed header;
- P ≥ 8, so the input holds the whole UDP header.

Those two bytes are UDP's checksum.

### Hash and text form

```
h = 0xcbf29ce484222325                 # FNV-1a 64 offset basis
for each byte b of the input:
    h = h XOR b
    h = (h * 0x100000001b3) mod 2^64   # FNV-1a 64 prime
```

The text form, used in every CSV and log, is 16 lowercase hexadecimal digits,
zero-padded: `b915ecd5972e3f53`.

### When there is none

The fingerprint cannot be computed, and is recorded as empty, when:
- the packet is not IPv4 or IPv6;
- an IPv4 header has IHL < 5, or a total length shorter than its header;
- fewer bytes were captured than the header plus P.

A capture cut short after the first P payload bytes still has its
fingerprint, since every length comes from the header. For the same reason,
link-layer padding after a short packet is never hashed.

### Encapsulated packets

A packet inside a tunnel is fingerprinted as **the inner IP packet**, so it
keeps one fingerprint all the way from the UE to the edge:
- **N3** (GTP-U carrying IP): the G-PDU's payload.
- **F1-U** (GTP-U carrying PDCP): the PDCP SDU after the PDCP header (12- or
  18-bit SN) and any 1-byte SDAP header. This works only when the SDU is
  plain IP, which needs the null cipher and no ROHC. A ciphered SDU has no
  fingerprint; it is joined by GTP-U TEID and PDCP SN instead.

`ran/pkt-tap/src/dissect/gtpu.rs` gives the rules for deciding whether an SDU
is plain IP. In short:
- an IPv4 header must have a valid checksum;
- the header's length must account for the whole SDU, or for all of it but a
  4-byte MAC-I.

## Why these fields

**Included** are the fields that stay the same from hop to hop and that tell
packets apart:
- the addresses and the protocol;
- the IPv4 identification, and the flags and offset, which separate fragments
  and datagrams;
- the length;
- the first payload bytes. These are the transport header: ports, the UDP
  length, the TCP sequence and acknowledgment numbers. The RTP header and the
  RTPS header begin at payload byte 8.

**Excluded** are the fields a hop or the sending host may change:
- **TTL / hop limit**: decremented by every router, including the UPF.
- **The IPv4 header checksum**: follows the TTL.
- **DSCP and ECN** (IPv4 TOS, IPv6 traffic class): remarked by QoS policy,
  and set to CE by congestion.
- **The UDP checksum.** With transmit checksum offload, the sending host's
  own tap (AF_PACKET, tcpdump) sees a *partial* checksum, the pseudo-header
  sum the NIC will complete. The receiving side sees the real one. Without
  this rule, a packet recorded on its sending host (the UE uplink, the edge
  downlink) would never match itself elsewhere.
  - TCP's checksum, at payload bytes 16–17, is already outside the input.
  - The flow label is kept: a host sets it once, and routers do not change it.

## Uniqueness

**The hash.** FNV-1a 64 behaves close enough to random for this input that
collisions follow the birthday bound. Among n packets compared in one join
window, a collision has a probability of about n²/2⁶⁵; for 10⁶ packets that
is 3·10⁻⁸.

**The fields.** Two different packets get the same *input* only if every
field and the first P payload bytes agree. The fields that tell them apart:
- **The IPv4 identification.** Linux numbers every packet that may be
  fragmented, including DF packets sent with `IP_PMTUDISC_WANT` (the default,
  unconnected UDP sockets included), with a counter hashed per destination.
- **The fragment offset**, between the fragments of one datagram.
- **The RTP sequence number and timestamp** (payload bytes 10–15).
- **TCP's sequence number** (payload bytes 4–7).

**Where it is weak:** IPv4 packets with identification 0. Linux sends those
when DF is set with `IP_PMTUDISC_DO` on an unconnected socket, or on some
paths with path MTU discovery. Their uniqueness then rests on the 16 payload
bytes alone, which the transport and RTP headers usually still make
distinct.

## Limits

The fingerprint identifies the packet as it was sent. It does not survive:
- **Address translation.** NAT rewrites the addresses, the ports and the
  checksums. This includes a modem in router mode. The lab's UPF does no NAT
  (`docs/operations/lab-topology.md`).
- **Coalescing or splitting.**
  - GRO and LRO merge received packets before a tap sees them.
  - TSO and GSO split sent ones after the tap.
  - Turn them off on traced interfaces; see `ran/pkt-tap/README.md`.
- **Encapsulation it cannot see into.** This means ciphered or ROHC-compressed
  F1-U. Join those by TEID and PDCP SN.
- **IPv6 extension headers before UDP.** The UDP checksum is then not at
  bytes 6–7 of the payload and is not zeroed, so such a packet matches across
  hops only when the checksum is the same at both ends.

## Vectors

`fingerprint_vectors.json`, `"version": 1`. It holds:
- **`fnv1a64`**: the hash alone, as `{input_hex, hash}`.
- **`packets`**: `{name, note, ip_hex, input_hex, fingerprint}`.
  - `ip_hex` starts at the IP header.
  - `input_hex` is the input defined above.
  - `fingerprint` is the text form, or `null` when the fingerprint cannot be
    computed.
- **`same`**: pairs of `packets` names whose fingerprints must be equal. They
  include a packet after hops and an offloading sender, with a new TTL, DSCP,
  ECN, header checksum and UDP checksum.
- **`encapsulated`**: `{name, note, ip_hex, inner_offset, teid, pdcp_sn_bits,
  pdcp_sn, fingerprint}`, for:
  - N3;
  - F1-U downlink with an NR RAN Container and an 18-bit SN;
  - F1-U uplink with a 12-bit SN and SDAP;
  - ciphered F1-U.

  The fingerprint is the inner packet's, at `ip_hex[inner_offset:]`.

The packets were built field by field, with real checksums; tcpdump decodes
their IP, UDP and TCP headers, fragments included, as intended.

## Implementations

| Where | What |
|---|---|
| `ran/pkt-tap/src/fingerprint.rs` | Rust, in every tap. `ran/pkt-tap/tests/fingerprint_vectors.rs` checks the vectors. |
| `ran/trace/fingerprint.py` | Python reference, standard library only. `python3 ran/trace/fingerprint.py` checks the vectors. |
| `third_party/ocudu`: `lib/mec_cast_trace/mec_cast_trace.cpp` | C++, called from the CU-UP's PDCP. The fork's `third_party/ocudu/tests/unittests/mec_cast_trace/` checks every vector's `fingerprint` (it has no `input_hex` to compare): the vectors are copied into the test, so regenerate it when they change. |

A new implementation is done when it reproduces every `input_hex` and every
`fingerprint` in the vectors.

## Versioning

This is v1. Any change to the input, the hash or the text form makes a new
version, and needs:
- new vectors;
- every implementation changed together.

Records of different versions are never compared.
