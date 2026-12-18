//! Packet builders for the integration tests: every field written out, with
//! real checksums, so the bytes are what a host would put on the wire.

#![allow(dead_code)] // each test binary uses its own part

/// 2026-12-17T00:00:00Z, ns: the capture time of the crafted packets.
pub const T0: i64 = 1_797_465_600_000_000_000;
pub const UE: [u8; 4] = [10, 45, 1, 2];
pub const EDGE: [u8; 4] = [10, 53, 1, 1];
pub const GNB_N3: [u8; 4] = [10, 53, 1, 3];
pub const UPF_N3: [u8; 4] = [10, 53, 1, 2];
pub const CU: [u8; 4] = [192, 168, 10, 1];
pub const DU: [u8; 4] = [192, 168, 10, 2];
pub const UE6: [u8; 16] = [0xfd, 0, 0, 0x45, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2];
pub const EDGE6: [u8; 16] = [0xfd, 0, 0, 0x53, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1];
pub const PREFIX_UE: [u8; 12] = [
    0x01, 0x0f, 0x3c, 0x5a, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88,
];
pub const PREFIX_EDGE: [u8; 12] = [
    0x01, 0x0f, 0x3c, 0x5a, 0x99, 0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff, 0x00,
];
pub const TRACE_ID: [u8; 16] = [
    0x01, 0xa1, 0x21, 0x30, 0x4c, 0xa3, 0x70, 0x00, 0x93, 0x36, 0x26, 0x33, 0xea, 0xda, 0x13, 0x1d,
];

pub fn hex(s: &str) -> Vec<u8> {
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).expect("hex"))
        .collect()
}

/// The Internet checksum (RFC 1071).
pub fn csum(data: &[u8]) -> u16 {
    let mut sum: u32 = data
        .chunks(2)
        .map(|c| u32::from(u16::from_be_bytes([c[0], *c.get(1).unwrap_or(&0)])))
        .sum();
    while sum >> 16 != 0 {
        sum = (sum & 0xffff) + (sum >> 16);
    }
    !(sum as u16)
}

/// An IPv4 header's fields.
#[derive(Clone)]
pub struct V4 {
    pub src: [u8; 4],
    pub dst: [u8; 4],
    pub proto: u8,
    pub id: u16,
    /// Flags (DF 0x4000, MF 0x2000) and the offset in 8-byte units.
    pub flags_frag: u16,
    pub ttl: u8,
    pub tos: u8,
    pub options: Vec<u8>,
}

impl V4 {
    pub fn new(src: [u8; 4], dst: [u8; 4], proto: u8, id: u16) -> Self {
        Self {
            src,
            dst,
            proto,
            id,
            flags_frag: 0x4000,
            ttl: 64,
            tos: 0,
            options: Vec::new(),
        }
    }

    pub fn frag(mut self, flags_frag: u16) -> Self {
        self.flags_frag = flags_frag;
        self
    }

    pub fn build(&self, payload: &[u8]) -> Vec<u8> {
        let ihl = 5 + self.options.len() / 4;
        let total = (ihl * 4 + payload.len()) as u16;
        let mut h = vec![0x40 | ihl as u8, self.tos];
        h.extend_from_slice(&total.to_be_bytes());
        h.extend_from_slice(&self.id.to_be_bytes());
        h.extend_from_slice(&self.flags_frag.to_be_bytes());
        h.extend_from_slice(&[self.ttl, self.proto, 0, 0]);
        h.extend_from_slice(&self.src);
        h.extend_from_slice(&self.dst);
        h.extend_from_slice(&self.options);
        let c = csum(&h);
        h[10..12].copy_from_slice(&c.to_be_bytes());
        h.extend_from_slice(payload);
        h
    }
}

pub fn ipv4(src: [u8; 4], dst: [u8; 4], proto: u8, id: u16, payload: &[u8]) -> Vec<u8> {
    V4::new(src, dst, proto, id).build(payload)
}

pub fn ipv6(src: [u8; 16], dst: [u8; 16], next: u8, flow: u32, payload: &[u8]) -> Vec<u8> {
    let first = (6u32 << 28) | (flow & 0xfffff);
    let mut p = first.to_be_bytes().to_vec();
    p.extend_from_slice(&(payload.len() as u16).to_be_bytes());
    p.extend_from_slice(&[next, 64]);
    p.extend_from_slice(&src);
    p.extend_from_slice(&dst);
    p.extend_from_slice(payload);
    p
}

/// An IPv6 fragment header (8 bytes); `offset` in bytes.
pub fn frag6(next: u8, offset: u16, more: bool, id: u32) -> Vec<u8> {
    let mut h = vec![next, 0];
    h.extend_from_slice(&(offset | u16::from(more)).to_be_bytes());
    h.extend_from_slice(&id.to_be_bytes());
    h
}

fn pseudo(src: &[u8], dst: &[u8], proto: u8, len: usize) -> Vec<u8> {
    let mut p = src.to_vec();
    p.extend_from_slice(dst);
    if src.len() == 4 {
        p.extend_from_slice(&[0, proto]);
        p.extend_from_slice(&(len as u16).to_be_bytes());
    } else {
        p.extend_from_slice(&(len as u32).to_be_bytes());
        p.extend_from_slice(&[0, 0, 0, proto]);
    }
    p
}

/// A UDP datagram with its checksum; `src` and `dst` are 4 or 16 bytes.
pub fn udp(sport: u16, dport: u16, src: &[u8], dst: &[u8], payload: &[u8]) -> Vec<u8> {
    let len = 8 + payload.len();
    let mut d = sport.to_be_bytes().to_vec();
    d.extend_from_slice(&dport.to_be_bytes());
    d.extend_from_slice(&(len as u16).to_be_bytes());
    d.extend_from_slice(&[0, 0]);
    d.extend_from_slice(payload);
    let mut all = pseudo(src, dst, 17, len);
    all.extend_from_slice(&d);
    let c = match csum(&all) {
        0 => 0xffff,
        c => c,
    };
    d[6..8].copy_from_slice(&c.to_be_bytes());
    d
}

/// A TCP segment (no options) with its checksum.
pub fn tcp(sport: u16, dport: u16, seq: u32, src: &[u8], dst: &[u8], payload: &[u8]) -> Vec<u8> {
    let mut s = sport.to_be_bytes().to_vec();
    s.extend_from_slice(&dport.to_be_bytes());
    s.extend_from_slice(&seq.to_be_bytes());
    s.extend_from_slice(&0x0a0b_0c0du32.to_be_bytes());
    s.extend_from_slice(&[5 << 4, 0x18, 0x01, 0xf5, 0, 0, 0, 0]);
    s.extend_from_slice(payload);
    let mut all = pseudo(src, dst, 6, s.len());
    all.extend_from_slice(&s);
    let c = csum(&all);
    s[16..18].copy_from_slice(&c.to_be_bytes());
    s
}

/// A GTP-U G-PDU. `exts` are (type, content) pairs; each content is padded
/// so its header is a multiple of 4 bytes.
pub fn gtpu(teid: u32, exts: &[(u8, &[u8])], payload: &[u8]) -> Vec<u8> {
    let mut body = Vec::new();
    if let Some(first) = exts.first() {
        body.extend_from_slice(&[0, 0, 0, first.0]);
        for (i, (_, content)) in exts.iter().enumerate() {
            let next = exts.get(i + 1).map_or(0, |e| e.0);
            let mut raw = content.to_vec();
            while (raw.len() + 2) % 4 != 0 {
                raw.push(0);
            }
            body.push(((raw.len() + 2) / 4) as u8);
            body.extend_from_slice(&raw);
            body.push(next);
        }
    }
    let flags = 0x30 | if exts.is_empty() { 0 } else { 0x04 };
    let mut g = vec![flags, 0xff];
    g.extend_from_slice(&((body.len() + payload.len()) as u16).to_be_bytes());
    g.extend_from_slice(&teid.to_be_bytes());
    g.extend_from_slice(&body);
    g.extend_from_slice(payload);
    g
}

/// A PDCP data PDU header: D/C set, the SN in 12 or 18 bits.
pub fn pdcp(sn: u32, bits: u8) -> Vec<u8> {
    if bits == 12 {
        vec![0x80 | (sn >> 8) as u8 & 0x0f, sn as u8]
    } else {
        vec![0x80 | (sn >> 16) as u8 & 0x03, (sn >> 8) as u8, sn as u8]
    }
}

/// RTP with an RFC 8285 one-byte extension block of `elements` (id, data).
pub fn rtp(
    seq: u16,
    ts: u32,
    ssrc: u32,
    marker: bool,
    elements: &[(u8, &[u8])],
    payload: &[u8],
) -> Vec<u8> {
    let mut ext = Vec::new();
    for (id, data) in elements {
        ext.push((id << 4) | (data.len() as u8 - 1));
        ext.extend_from_slice(data);
    }
    while ext.len() % 4 != 0 {
        ext.push(0);
    }
    rtp_raw(seq, ts, ssrc, marker, 0xbede, &ext, payload)
}

/// RTP with an RFC 8285 two-byte extension block (profile 0x1000).
pub fn rtp_two_byte(
    seq: u16,
    ts: u32,
    ssrc: u32,
    elements: &[(u8, &[u8])],
    payload: &[u8],
) -> Vec<u8> {
    let mut ext = Vec::new();
    for (id, data) in elements {
        ext.push(*id);
        ext.push(data.len() as u8);
        ext.extend_from_slice(data);
    }
    while ext.len() % 4 != 0 {
        ext.push(0);
    }
    rtp_raw(seq, ts, ssrc, false, 0x1000, &ext, payload)
}

pub fn rtp_raw(
    seq: u16,
    ts: u32,
    ssrc: u32,
    marker: bool,
    profile: u16,
    ext: &[u8],
    payload: &[u8],
) -> Vec<u8> {
    let mut r = vec![0x90, (u8::from(marker) << 7) | 96];
    r.extend_from_slice(&seq.to_be_bytes());
    r.extend_from_slice(&ts.to_be_bytes());
    r.extend_from_slice(&ssrc.to_be_bytes());
    r.extend_from_slice(&profile.to_be_bytes());
    r.extend_from_slice(&((ext.len() / 4) as u16).to_be_bytes());
    r.extend_from_slice(ext);
    r.extend_from_slice(payload);
    r
}

/// The send-timestamp extension's 16 bytes.
pub fn send_times(capture_ns: i64, send_ns: i64) -> Vec<u8> {
    let mut v = capture_ns.to_be_bytes().to_vec();
    v.extend_from_slice(&send_ns.to_be_bytes());
    v
}

/// A serialized sample that starts with a TimingEnvelope, CDR little-endian
/// (or big-endian), as both mec-cast cloud messages do.
pub fn envelope(
    capture_ns: i64,
    send_ns: i64,
    seq: u64,
    modality: u8,
    big_endian: bool,
) -> Vec<u8> {
    let mut s = if big_endian {
        vec![0, 0, 0, 0]
    } else {
        vec![0, 1, 0, 0]
    };
    let mut put = |v: &[u8]| s.extend_from_slice(v);
    if big_endian {
        put(&capture_ns.to_be_bytes());
        put(&send_ns.to_be_bytes());
        put(&0i64.to_be_bytes());
        put(&0i64.to_be_bytes());
        put(&seq.to_be_bytes());
    } else {
        put(&capture_ns.to_le_bytes());
        put(&send_ns.to_le_bytes());
        put(&0i64.to_le_bytes());
        put(&0i64.to_le_bytes());
        put(&seq.to_le_bytes());
    }
    put(&[modality]);
    put(&TRACE_ID);
    s
}

pub fn rtps_header(prefix: &[u8; 12]) -> Vec<u8> {
    let mut h = b"RTPS\x02\x03\x01\x0f".to_vec();
    h.extend_from_slice(prefix);
    h
}

/// A submessage; bit 0 of `flags` makes it (and its length) little-endian.
pub fn submessage(id: u8, flags: u8, body: &[u8]) -> Vec<u8> {
    let len = body.len() as u16;
    let mut s = vec![id, flags];
    s.extend_from_slice(&if flags & 1 != 0 {
        len.to_le_bytes()
    } else {
        len.to_be_bytes()
    });
    s.extend_from_slice(body);
    s
}

pub fn info_ts(le: bool) -> Vec<u8> {
    let mut b = Vec::new();
    if le {
        b.extend_from_slice(&1_797_465_600i32.to_le_bytes());
        b.extend_from_slice(&0x1999_999au32.to_le_bytes());
    } else {
        b.extend_from_slice(&1_797_465_600i32.to_be_bytes());
        b.extend_from_slice(&0x1999_999au32.to_be_bytes());
    }
    submessage(0x09, u8::from(le), &b)
}

pub fn info_src(prefix: &[u8; 12]) -> Vec<u8> {
    let mut b = vec![0, 0, 0, 0, 2, 3, 0x01, 0x0f];
    b.extend_from_slice(prefix);
    submessage(0x0c, 0x01, &b)
}

fn rd32(v: u32, le: bool) -> [u8; 4] {
    if le {
        v.to_le_bytes()
    } else {
        v.to_be_bytes()
    }
}

fn sn_bytes(sn: i64, le: bool) -> Vec<u8> {
    let mut b = rd32((sn >> 32) as u32, le).to_vec();
    b.extend_from_slice(&rd32(sn as u32, le));
    b
}

/// A DATA submessage (D set) carrying `payload`; `qos` is an inline QoS
/// parameter list (Q set when not empty), ending with PID_SENTINEL.
pub fn data(
    writer_id: [u8; 4],
    sn: i64,
    le: bool,
    qos: &[(u16, &[u8])],
    payload: &[u8],
) -> Vec<u8> {
    let mut b = vec![0, 0];
    b.extend_from_slice(&if le {
        16u16.to_le_bytes()
    } else {
        16u16.to_be_bytes()
    });
    b.extend_from_slice(&[0, 0, 0, 0]);
    b.extend_from_slice(&writer_id);
    b.extend_from_slice(&sn_bytes(sn, le));
    let mut flags = 0x04 | u8::from(le);
    if !qos.is_empty() {
        flags |= 0x02;
        b.extend_from_slice(&params(qos, le));
    }
    b.extend_from_slice(payload);
    submessage(0x15, flags, &b)
}

/// A DATA_FRAG submessage.
pub fn data_frag(
    writer_id: [u8; 4],
    sn: i64,
    le: bool,
    frag_start: u32,
    frag_size: u16,
    sample_size: u32,
    payload: &[u8],
) -> Vec<u8> {
    let mut b = vec![0, 0];
    b.extend_from_slice(&if le {
        28u16.to_le_bytes()
    } else {
        28u16.to_be_bytes()
    });
    b.extend_from_slice(&[0, 0, 0, 0]);
    b.extend_from_slice(&writer_id);
    b.extend_from_slice(&sn_bytes(sn, le));
    b.extend_from_slice(&rd32(frag_start, le));
    let (n, size) = if le {
        (1u16.to_le_bytes(), frag_size.to_le_bytes())
    } else {
        (1u16.to_be_bytes(), frag_size.to_be_bytes())
    };
    b.extend_from_slice(&n);
    b.extend_from_slice(&size);
    b.extend_from_slice(&rd32(sample_size, le));
    b.extend_from_slice(payload);
    submessage(0x16, u8::from(le), &b)
}

fn params(list: &[(u16, &[u8])], le: bool) -> Vec<u8> {
    let w16 = |v: u16| if le { v.to_le_bytes() } else { v.to_be_bytes() };
    let mut p = Vec::new();
    for (pid, value) in list {
        let mut v = value.to_vec();
        while v.len() % 4 != 0 {
            v.push(0);
        }
        p.extend_from_slice(&w16(*pid));
        p.extend_from_slice(&w16(v.len() as u16));
        p.extend_from_slice(&v);
    }
    p.extend_from_slice(&w16(0x0001));
    p.extend_from_slice(&w16(0));
    p
}

/// The 3000-byte RTPS message of the fragment vectors: INFO_TS and the first
/// DATA_FRAG of a 10000-byte sample whose TimingEnvelope has seq 1234.
pub fn rtps_frag_message() -> Vec<u8> {
    let sample = envelope(T0 + 50_000_000, T0 + 101_000_000, 1234, 0, false);
    let filler: Vec<u8> = (0..4000u32).map(|i| (i * 7) as u8).collect();
    let mut frag_data = sample;
    frag_data.extend_from_slice(&filler);
    frag_data.truncate(2932);
    let mut m = rtps_header(&PREFIX_UE);
    m.extend_from_slice(&info_ts(true));
    m.extend_from_slice(&data_frag(
        [0, 0, 0x12, 0x03],
        57,
        true,
        1,
        2932,
        10000,
        &frag_data,
    ));
    assert_eq!(m.len(), 3000);
    m
}

/// `datagram` (a UDP header and payload) as IPv4 fragments of `mtu` bytes.
pub fn fragments(src: [u8; 4], dst: [u8; 4], id: u16, datagram: &[u8], mtu: usize) -> Vec<Vec<u8>> {
    let step = (mtu - 20) / 8 * 8;
    let mut out = Vec::new();
    let mut at = 0;
    while at < datagram.len() {
        let end = (at + step).min(datagram.len());
        let more = if end < datagram.len() { 0x2000 } else { 0 };
        let v = V4::new(src, dst, 17, id).frag(more | (at / 8) as u16);
        out.push(v.build(&datagram[at..end]));
        at = end;
    }
    out
}

pub const ETH_IPV4: u16 = 0x0800;
pub const ETH_IPV6: u16 = 0x86dd;

pub fn ethertype_of(ip: &[u8]) -> u16 {
    if ip[0] >> 4 == 6 {
        ETH_IPV6
    } else {
        ETH_IPV4
    }
}

/// An Ethernet II frame, with 802.1Q tags when `vlans` are given.
pub fn eth(vlans: &[u16], ethertype: u16, payload: &[u8]) -> Vec<u8> {
    let mut f = vec![0x02, 0, 0, 0, 0, 0x02, 0x02, 0, 0, 0, 0, 0x01];
    for vid in vlans {
        f.extend_from_slice(&0x8100u16.to_be_bytes());
        f.extend_from_slice(&vid.to_be_bytes());
    }
    f.extend_from_slice(&ethertype.to_be_bytes());
    f.extend_from_slice(payload);
    f
}

/// A Linux cooked (SLL) frame; packet type 4 is outgoing.
pub fn sll(pkttype: u16, ethertype: u16, payload: &[u8]) -> Vec<u8> {
    let mut f = pkttype.to_be_bytes().to_vec();
    f.extend_from_slice(&1u16.to_be_bytes());
    f.extend_from_slice(&6u16.to_be_bytes());
    f.extend_from_slice(&[0x02, 0, 0, 0, 0, 0x02, 0, 0]);
    f.extend_from_slice(&ethertype.to_be_bytes());
    f.extend_from_slice(payload);
    f
}

/// A Linux cooked v2 (SLL2) frame.
pub fn sll2(pkttype: u8, ethertype: u16, payload: &[u8]) -> Vec<u8> {
    let mut f = ethertype.to_be_bytes().to_vec();
    f.extend_from_slice(&[0, 0]);
    f.extend_from_slice(&3u32.to_be_bytes());
    f.extend_from_slice(&1u16.to_be_bytes());
    f.extend_from_slice(&[pkttype, 6]);
    f.extend_from_slice(&[0x02, 0, 0, 0, 0, 0x02, 0, 0]);
    f.extend_from_slice(payload);
    f
}

/// A BSD loopback frame: the address family in host byte order.
pub fn null(family: u32, payload: &[u8]) -> Vec<u8> {
    let mut f = family.to_le_bytes().to_vec();
    f.extend_from_slice(payload);
    f
}

/// A classic pcap file, nanosecond resolution, little-endian.
pub fn pcap(linktype: u32, records: &[(i64, Vec<u8>)]) -> Vec<u8> {
    let mut f = 0xa1b2_3c4du32.to_le_bytes().to_vec();
    f.extend_from_slice(&2u16.to_le_bytes());
    f.extend_from_slice(&4u16.to_le_bytes());
    f.extend_from_slice(&[0; 8]);
    f.extend_from_slice(&262_144u32.to_le_bytes());
    f.extend_from_slice(&linktype.to_le_bytes());
    for (t, data) in records {
        f.extend_from_slice(&((t / 1_000_000_000) as u32).to_le_bytes());
        f.extend_from_slice(&((t % 1_000_000_000) as u32).to_le_bytes());
        f.extend_from_slice(&(data.len() as u32).to_le_bytes());
        f.extend_from_slice(&(data.len() as u32).to_le_bytes());
        f.extend_from_slice(data);
    }
    f
}

/// Parse a CSV written by the tap (no quoted fields) into header-keyed rows.
pub fn read_csv(text: &str) -> Vec<std::collections::HashMap<String, String>> {
    let mut lines = text.lines();
    let header: Vec<&str> = lines.next().expect("header").split(',').collect();
    lines
        .map(|l| {
            let fields: Vec<&str> = l.split(',').collect();
            assert_eq!(fields.len(), header.len(), "{l}");
            header
                .iter()
                .zip(fields)
                .map(|(h, f)| (h.to_string(), f.to_string()))
                .collect()
        })
        .collect()
}
