# pkt-tap

Records one row per IP packet seen on an interface, so a packet can be
followed from the UE to the edge and its network delay split into segments:
- the UE host's stack;
- the air interface and the DU;
- F1-U;
- the CU-UP;
- the core, from N3 to N6;
- the edge's stack.

Every row carries the packet's **fingerprint**
([`ran/trace/fingerprint.md`](../trace/fingerprint.md)), a 64-bit value that
every tap, the CU-UP and the Python tools compute alike. It also carries the
keys that tie the packet to an application frame. A tap at each vantage point
writes its rows; joining them on the fingerprint gives each packet's time
between the points.

## Where it runs

| Site | Interface | What its rows hold |
|---|---|---|
| UE host | the modem's interface: `wwan0`, `rmnet_data0`; locally, `tun_srsue` in the `ue1` namespace | the application's own packets, raw IP; `out` is uplink |
| DU host | F1-U | GTP-U with the PDCP PDU: `encap=f1u`, TEID, PDCP SN; the inner packet only with the null cipher |
| CU host | F1-U and N3, both in one process's `TRACE_IFACE` | `encap=f1u` and `encap=gtpu` rows of the same packets |
| Edge host | N6 | the application's packets, as they leave the core |

- **F1-U on one host.** The single `gnb` binary passes F1-U inside the
  process, so there is nothing to tap. `odu` and `ocu` on one host exchange
  it over loopback (127.0.10.x); tap `lo`, where each packet appears twice.
- **The local 5G setup** (`docs/guides/local-5g-ocudu.md`). The Docker bridge
  to the Open5GS container carries both N3 and N6, so one tap on the host
  records both. `TRACE_IFACE=route:10.53.1.2` names the bridge.

### Deployed

| Where | Services | Switched on by |
|---|---|---|
| Lab | `pkt-tap-ue`, `pkt-tap-edge`, `pkt-tap-du`, `pkt-tap-cu`, one per role, from [`deploy/lab/pkt-tap.yml`](../../deploy/lab/pkt-tap.yml) | `TRACE_IFACE` set for the role's `deploy.sh`, which adds the compose profile `trace` |
| Local 5G testbed | `pkt-ue` (`tun_srsue`, in the UE container's netns), `pkt-ran` (`lo`: F1-U), `pkt-core` (the core's bridge: N3 and N6), in [`local-5g.yml`](../../deploy/compose/local-5g.yml) | `make up-local-5g TRACE=1` |

All run the `mec-cast-ran` image, under the admin, as node type `pkt`, node
id `pkt-<host>-<site>`. Each records only while a run is on.
[`tools/pkt_join.py`](../../tools/pkt_join.py) joins a run's taps into each
packet's journey, segment by segment.

## Rows

`<RUNS_DIR>/<RUN_ID>/pkt-<TRACE_SITE>/packets.csv`, one row per packet:

| Column | Meaning |
|---|---|
| `t_ns` | When the kernel saw the packet, CLOCK_REALTIME ns: on receive before the IP stack, on transmit just before the driver. In a replay, the pcap record's time. |
| `site`, `iface`, `dir` | `TRACE_SITE`; the interface; `in` or `out`. `dir` is empty for a pcap that does not record the direction. |
| `len` | The IP length of the outermost packet on this link (with GTP-U, the outer packet) |
| `ip_len` | The IP length of the traced packet |
| `fp` | The traced packet's fingerprint, 16 hex digits; empty when it cannot be computed |
| `src`, `dst`, `proto`, `sport`, `dport` | The traced packet's addresses, protocol and ports. Ports are empty on a fragment after the first. |
| `ip_id`, `frag_off`, `mf` | The IPv4 identification (or the IPv6 fragment header's); the fragment offset in bytes; more fragments follow |
| `encap`, `teid`, `pdcp_sn` | Empty, `gtpu` (N3) or `f1u`; the GTP-U TEID; the PDCP SN on F1-U |
| `rtps_writer`, `rtps_sn` | The RTPS writer GUID (32 hex digits) and writerSN of the first DATA or DATA_FRAG |
| `rtps_frag`, `rtps_size` | A DATA_FRAG's fragmentStartingNum and sampleSize; for a DATA, its serialized length |
| `env_seq` | The sample's `TimingEnvelope.seq` |
| `rtp_ssrc`, `rtp_seq`, `rtp_ts`, `rtp_m` | The RTP SSRC, sequence number, timestamp and marker |
| `send_ns` | The sender's own send stamp: from the RTP send-timestamp extension, or from the TimingEnvelope |
| `ptp` | `1` if PTP was reliable at the last poll (at most 1 s before), `0` if not; empty in a replay |

The **traced packet** is the innermost IP packet in view:
- the outer packet itself;
- inside GTP-U on N3, the user's packet;
- on F1-U, the PDCP SDU, when it is plain IP.

`stats.csv` gets a row every second and one at exit. `t_ns` is followed by
counters, cumulative since the start:

| Counter | Counts |
|---|---|
| `seen` | Frames read |
| `recorded` | Packets given a row in `packets.csv` |
| `filtered` | Packets `TRACE_FILTER` left out |
| `not_ip` | Frames that are not IP (ARP, LLDP, an unknown link type) |
| `bad_ip` | Broken or cut IP headers |
| `frag_orphans` | Later fragments whose first fragment this tap did not see (still recorded) |
| `kernel_drops` | Packets the kernel dropped because the socket buffer was full |
| `write_errors` | Failed writes to the run files; the rows a failed write held are lost |
| `ts_fallback` | Packets stamped on read, because they came without a kernel stamp |

Then come `ptp_offset_ns` and `ptp_reliable`, empty in a replay.
`seen` = `recorded` + `filtered` + `not_ip` + `bad_ip`.

## From packets to frames

- **Fragments.**
  - A Fast DDS datagram of up to 65500 bytes leaves the host as up to 45 IP
    fragments, and each gets its own row and fingerprint.
  - One datagram's fragments share `src`, `dst`, `proto` and `ip_id`;
    `frag_off` orders them.
  - Only the first fragment has the ports and the RTPS keys.
- **RTPS** (ROS 2 over Fast DDS):
  - `rtps_writer` and `rtps_sn` name the sample.
  - The first fragment of a sample (`rtps_frag` 1), or a DATA, also gives
    `env_seq`. That is `TimingEnvelope.seq`, the `seq` of the nodes'
    `samples.csv`.
  - A sample's later DATA_FRAG messages are found by `rtps_writer` and
    `rtps_sn`. `rtps_frag` and `rtps_size` place them in the sample.
- **RTP** (the media profile):
  - `rtp_ssrc` and `rtp_ts` name the video frame. The relay records each
    frame with `seq` = its RTP timestamp.
  - `rtp_m` marks a frame's last packet.
  - `send_ns` comes from mec-cast's send-timestamp header extension, ID
    `TRACE_RTP_EXT_ID`.
- **Zenoh over TCP:**
  - Segments do not map to messages, so there are no frame keys.
  - The fingerprint still follows each segment.
- **Ciphered or ROHC F1-U:**
  - There is no inner packet and no fingerprint.
  - The CU-UP's own record is joined by `teid` and `pdcp_sn`.

## Filter

`TRACE_FILTER` is a list of terms, separated by commas or spaces. The terms
are OR'ed, and an empty filter records every IP packet.

| Term | Records |
|---|---|
| `udp`, `udp:7411`, `udp:7400-7600` | UDP with either port in the range; with no range, all UDP |
| `tcp`, `tcp:7448`, `tcp:LO-HI` | The same for TCP |
| `gtpu` | Every GTP-U packet (N3, F1-U) |

- **Matching.** A port term matches the traced packet *or* the outer UDP of
  GTP-U. So `udp:7400-7600` keeps RTPS on N6 and inside N3 alike, and
  `udp:2152` keeps all of GTP-U.
- **Fragments.** A later fragment has no ports, so it follows its datagram's
  first fragment: recorded if that one was. The tap remembers first
  fragments for 10 s.
- **Orphans.** A later fragment whose first fragment the tap never saw is
  still recorded, because the filter cannot rule it out. It is counted in
  `frag_orphans`. Such a first fragment was lost before the tap, reordered
  behind it, or sent before the tap started.

`udp:7400-7600,gtpu` suits ROS 2 on the default DDS domain, and
`udp:7400-7600,tcp:7448,gtpu` adds Zenoh. For WebRTC, give the relay's UDP
port.

## Run

### On a host (Linux)

```bash
cargo build --release -p pkt-tap          # --features linux-ptp to read PTP_DEVICE
sudo setcap cap_net_raw,cap_net_admin+ep target/release/pkt-tap
TRACE_IFACE=wwan0 TRACE_SITE=ue TRACE_FILTER=udp:7400-7600 \
RUN_ID=$(uuidgen | tr A-F a-f) target/release/pkt-tap
```

| Variable | Default | Meaning |
|---|---|---|
| `TRACE_IFACE` | — (required) | The interfaces, comma separated. `route:<IPv4 address>` is the interface the main routing table sends that peer through, as `ip route get` names it: Docker's bridges are named after ids. |
| `TRACE_SITE` | the short host name | `ue`, `du`, `cu`, `edge`...: names `pkt-<site>`. Letters, digits, `_`, `.`, `-`. In a container, set it. |
| `TRACE_FILTER` | every IP packet | See [Filter](#filter) |
| `TRACE_PDCP_SN_BITS` | `18` | The PDCP SN length on F1-U, `12` or `18`, as the DRB is configured |
| `TRACE_RTP_EXT_ID` | `12` | The send-timestamp extension's ID, as negotiated in SDP |
| `TRACE_JOIN_ADDR` | none | [trace-join](../trace-join/README.md)'s `host[:port]` (port 55620): each row also goes there, best effort, for the live join |
| `PTP_DEVICE` | — | The PHC for the `ptp` column, e.g. `/dev/ptp0`; needs the `linux-ptp` build |
| `RUN_ID` | `dev-run` | The experiment id, the same at every site. Ignored under the admin. |
| `RUNS_DIR` | `runs` | The base directory |
| `ADMIN_URL` | — | The admin service, e.g. `ws://infra:8099/ws/node`: see [Under the admin](#under-the-admin) |

- **Permissions.**
  - The tap needs **CAP_NET_RAW**.
  - **CAP_NET_ADMIN** lets it take a 16 MiB socket buffer past
    `net.core.rmem_max`; without it, it takes what that allows.
  - A container needs `NET_RAW`, which Docker grants by default, and the
    host's network namespace, or the one holding the interface.
- **The local UE** is in the `ue1` namespace:
  ```bash
  sudo ip netns exec ue1 env TRACE_IFACE=tun_srsue TRACE_SITE=ue target/release/pkt-tap
  ```
- **Offloads.**
  - GRO and LRO merge received packets before the tap sees them.
  - TSO and GSO split sent ones after it.
  - Either way, one row stands for packets that are separate elsewhere, and
    their fingerprints cannot match. Turn the offloads off on traced Ethernet
    interfaces:
    ```bash
    sudo ethtool -K <if> gro off lro off tso off gso off
    ```
- **One process per site.** Give it several interfaces in `TRACE_IFACE`.
  Two taps with the same site would write into one file.
- **Interfaces that come and go.** An interface that does not exist yet
  (srsUE's tun before the UE attaches, a modem still coming up) is opened at
  the first tick after it appears. One that disappears later (a modem reset,
  a restarted srsUE) is reopened the same way. A receive error on one
  interface is reported, and the others keep capturing.
- **Stopping.** SIGINT or SIGTERM stops the tap. It writes the last stats
  row, then prints a summary of the counters to stderr.

### Under the admin

With `ADMIN_URL` set, live capture is run-scoped, as every other node is
(ADR-0007):
- The tap opens its interfaces at once, but records only while the admin has
  a run on. `run.start` opens `<RUNS_DIR>/<run_id>/pkt-<site>/`; `run.stop`
  finishes it with its last stats row. `RUN_ID` is ignored.
- Between runs it reads its interfaces and drops what it reads, so their
  queues never fill.
- It reports its counters every 2 s. The admin warns with `WF_PKT_DROPS` when
  `kernel_drops` or `write_errors` rise during a run, and with
  `WF_PKT_SILENT` when `seen` does not.
- Its node id is `pkt-<host>-<site>`: one host may run a tap per site.

### Against a pcap

```bash
TRACE_SITE=edge RUN_ID=replay cargo run -p pkt-tap -- --pcap capture.pcap
```

- **Format.**
  - Classic pcap, microsecond or nanosecond, either byte order.
  - Link types: 1 (Ethernet), 101/228/229 (raw IP), 113 and 276 (Linux
    cooked, as `tcpdump -i any` writes, with the direction), 0 (BSD
    loopback), and 252 (exported PDU).
  - **OCUDU's own pcaps** (`pcap.f1u_*`, `pcap.n3_*`) are exported PDUs:
    GTP-U with no IP or UDP header and no direction. Their rows have the
    inner packet, the TEID and the PDCP SN as a live tap's, the outer
    addresses `0.0.0.0` and `dir` empty. OCUDU stamps a record when its
    writer takes it, in microseconds: two of its pcaps can disagree on order
    by a few hundred microseconds. Records of other protocols (F1AP, NGAP,
    the MAC and RLC pcaps) count as `not_ip`.
  - Convert pcapng with `editcap -F pcap in.pcapng out.pcap`.
- **Labels.** Rows carry the record times. `iface` is `TRACE_IFACE` if set,
  or the file's name without its extension.
- **Stats.** A stats row falls at each second of capture time.

This is also how the tap runs on macOS, which has no AF_PACKET. There, live
capture exits with a pointer to `--pcap`.

## Build and test

```bash
cargo test -p pkt-tap
python3 ran/trace/fingerprint.py      # the Python reference against the same vectors
```

- **Unit tests** cover the filter, the CSV rows, the pcap reader, the
  configuration and each dissector.
- `tests/fingerprint_vectors.rs` checks the shared vectors in
  `ran/trace/fingerprint_vectors.json`.
- `tests/dissect.rs` builds packets field by field:
  - every link type;
  - IPv4 and IPv6 fragments;
  - GTP-U: N3, F1-U with an NR RAN Container and 18-bit SN, 12-bit SN with
    SDAP, ciphered, signalling;
  - RTPS: DATA and DATA_FRAG, little- and big-endian, inline QoS and
    INFO_SRC;
  - RTP: the one-byte and two-byte extension forms.
- `tests/replay.rs` runs pcaps through the tap and the binary, with and
  without a filter. Two are OCUDU's own, cut from a live run on the local
  testbed ([`testdata/`](testdata/)): the CU's F1-U and N3 pcaps of one ping,
  which must join on the fingerprint.
- `tests/live.rs` (Linux) captures on loopback and on a TUN device:
  - both directions;
  - the raw-IP path;
  - fragments through the filter;
  - an interface that comes back, and one made after the tap started;
  - `route:` naming an interface;
  - runs started and stopped while capturing, as the admin drives them.

  Each test needs CAP_NET_RAW, and the TUN ones CAP_NET_ADMIN and
  `/dev/net/tun`. Without them it says so and passes, as on CI.

**In a Linux container**, from the repository root, with the live tests
running:

```bash
docker run --rm --cap-add NET_ADMIN --device /dev/net/tun \
  -v "$PWD":/src:ro -v pkt-tap-target:/target -e CARGO_TARGET_DIR=/target -w /src \
  rust:1-bookworm cargo test --locked -p pkt-tap
```

**Features.** `admin` (default) is the admin client: `ADMIN_URL`.
`--no-default-features` builds a tap without it, as CI does. `linux-ptp` lets
`PTP_DEVICE` open the PHC, through `mec-cast-telemetry`.

## Limits

- **Fingerprint limits.** NAT, offload coalescing, IPv4 identification 0, and
  IPv6 extension headers before UDP: see
  [the fingerprint's limits](../trace/fingerprint.md#limits).
- **The PDCP SN length is configured, not learned.** Set
  `TRACE_PDCP_SN_BITS` to the CU's `qos[].pdcp.{tx,rx}.sn` (OCUDU's default
  is 18, which the local testbed's F1-U shows). One case is decided by the
  header itself: configured 18, a PDU whose reserved bits are set is read as
  12-bit, since an 18-bit header keeps them zero. A 12-bit SN below 1024
  cannot be told from an 18-bit header; read wrongly, it gives a wrong SN,
  though a null-ciphered SDU is often still found.
- **Outer GTP-U fragments.** When the outer GTP-U packet is itself
  fragmented, its later fragments are recorded as the outer packet: no
  `encap`, and the outer fingerprint.
- **Loopback.** On `lo` every packet appears twice, `out` and then `in`.
- **Timestamps.** They are the kernel's software stamps, not the NIC's.
- **Cost.** The tap makes one `recvmsg` per packet. At DU line rates a
  TPACKET_V3 ring may be needed; `kernel_drops` shows when.
