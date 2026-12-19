//! Parser vectors: crafted packets through `dissect`, for every link type,
//! IP fragments, GTP-U on N3 and F1-U, RTPS and RTP.
//!
//! The builders in `common` write the same bytes as the generator of
//! `ran/trace/fingerprint_vectors.json`, so where a packet is also a vector
//! its fingerprint here must be the vector's.

mod common;

use std::net::IpAddr;

use common::*;
use pkt_tap::fingerprint::{fingerprint, to_hex};
use pkt_tap::{dissect, DecodeCfg, Dir, Encap, Link, Packet, Skip};

fn run(link: Link, frame: &[u8]) -> Packet {
    dissect(link, frame, T0, &DecodeCfg::default()).expect("an IP packet")
}

fn fp(p: &Packet) -> String {
    p.fp.map(to_hex).unwrap_or_default()
}

fn v4(a: [u8; 4]) -> IpAddr {
    IpAddr::from(a)
}

/// Uplink RTP with TWCC (id 3) and the send-timestamp extension (id 12):
/// the vector `ipv4_udp_rtp`.
fn ipv4_udp_rtp() -> Vec<u8> {
    let times = send_times(T0 + 100_000_000, T0 + 104_500_000);
    let payload: Vec<u8> = (0x80..0x98).collect();
    let rtp = rtp(
        0x1234,
        0x5e3c_7a10,
        0x1a2b_3c4d,
        true,
        &[(3, &[0x00, 0x2a]), (12, &times)],
        &payload,
    );
    ipv4(UE, EDGE, 17, 0x1c46, &udp(50000, 50002, &UE, &EDGE, &rtp))
}

const FP_RTP: &str = "b915ecd5972e3f53";

#[test]
fn every_link_type_finds_the_same_packet() {
    let ip = ipv4_udp_rtp();
    let frames = [
        (Link::RawIp, ip.clone(), Dir::Unknown),
        (Link::Ethernet, eth(&[], ETH_IPV4, &ip), Dir::Unknown),
        (
            Link::Ethernet,
            eth(&[100, 200], ETH_IPV4, &ip),
            Dir::Unknown,
        ),
        (Link::Sll, sll(4, ETH_IPV4, &ip), Dir::Out),
        (Link::Sll, sll(0, ETH_IPV4, &ip), Dir::In),
        (Link::Sll2, sll2(4, ETH_IPV4, &ip), Dir::Out),
        (Link::Sll2, sll2(1, ETH_IPV4, &ip), Dir::In),
        (Link::Null, null(2, &ip), Dir::Unknown),
    ];
    for (link, frame, dir) in frames {
        let p = run(link, &frame);
        assert_eq!(fp(&p), FP_RTP, "{link:?}");
        assert_eq!(p.link_dir, dir, "{link:?}");
        assert_eq!(p.traced.src, v4(UE));
        assert_eq!((p.traced.sport, p.traced.dport), (Some(50000), Some(50002)));
    }
    // Ethernet padding after a short packet is not part of it.
    let short = ipv4(UE, EDGE, 17, 0x0d0d, &udp(50000, 50002, &UE, &EDGE, &[]));
    let mut padded = eth(&[], ETH_IPV4, &short);
    padded.extend_from_slice(&[0; 18]);
    let p = run(Link::Ethernet, &padded);
    assert_eq!(p.outer.total_len, 28);
    assert_eq!(fp(&p), "7874237bafd4bc4d");
}

#[test]
fn frames_without_ip_are_skipped() {
    let arp = eth(&[], 0x0806, &[0; 28]);
    let cfg = DecodeCfg::default();
    assert_eq!(dissect(Link::Ethernet, &arp, T0, &cfg), Err(Skip::NotIp));
    assert_eq!(
        dissect(Link::Ethernet, &[0; 10], T0, &cfg),
        Err(Skip::NotIp)
    );
    assert_eq!(
        dissect(Link::RawIp, &[0x45, 0, 0], T0, &cfg),
        Err(Skip::BadIp)
    );
    assert_eq!(
        dissect(Link::Sll2, &[0x08, 0x00], T0, &cfg),
        Err(Skip::NotIp)
    );
}

#[test]
fn ipv4_fragments_of_one_rtps_datagram() {
    let datagram = udp(7411, 7413, &UE, &EDGE, &rtps_frag_message());
    let frags = fragments(UE, EDGE, 0x8f21, &datagram, 1500);
    assert_eq!(frags.len(), 3);
    let want = ["7e5764f03f5adc65", "08da93a2d258c3ef", "ee81ae16117aab6a"];
    let p: Vec<Packet> = frags.iter().map(|f| run(Link::RawIp, f)).collect();
    for (pkt, fp_want) in p.iter().zip(want) {
        assert_eq!(fp(pkt), fp_want);
        assert_eq!(pkt.traced.id, Some(0x8f21));
        assert_eq!(pkt.traced.proto, 17);
    }
    assert_eq!(
        p.iter()
            .map(|x| (x.traced.frag_off, x.traced.mf))
            .collect::<Vec<_>>(),
        [(0, true), (1480, true), (2960, false)]
    );
    // Only the first fragment has the ports and the RTPS sample.
    assert_eq!(
        (p[0].traced.sport, p[0].traced.dport),
        (Some(7411), Some(7413))
    );
    let s = p[0].rtps.expect("RTPS on the first fragment");
    let mut writer = PREFIX_UE.to_vec();
    writer.extend_from_slice(&[0, 0, 0x12, 0x03]);
    assert_eq!(s.writer.to_vec(), writer);
    assert_eq!(s.sn, 57);
    assert_eq!(s.frag, Some(1));
    assert_eq!(s.size, Some(10000));
    assert_eq!(s.env_seq, Some(1234));
    assert_eq!(s.send_ns, Some(T0 + 101_000_000));
    assert_eq!(p[0].send_ns(), Some(T0 + 101_000_000));
    for later in &p[1..] {
        assert_eq!((later.traced.sport, later.rtps), (None, None));
    }
}

#[test]
fn ipv6_with_a_fragment_header() {
    let big: Vec<u8> = (0..2000u32).map(|i| (i * 13) as u8).collect();
    let datagram = udp(7411, 7413, &UE6, &EDGE6, &big);
    let mut first = frag6(17, 0, true, 0xdead_beef);
    first.extend_from_slice(&datagram[..1232]);
    let first = ipv6(UE6, EDGE6, 44, 0x0abcd, &first);
    let p = run(Link::RawIp, &first);
    assert_eq!(fp(&p), "470b72aa232b9742");
    assert_eq!(p.traced.id, Some(0xdead_beef));
    assert_eq!(
        (p.traced.frag_off, p.traced.mf, p.traced.proto),
        (0, true, 17)
    );
    assert_eq!((p.traced.sport, p.traced.dport), (Some(7411), Some(7413)));
    assert_eq!(p.traced.total_len, 40 + 8 + 1232);

    let mut last = frag6(17, 1232, false, 0xdead_beef);
    last.extend_from_slice(&datagram[1232..]);
    let last = ipv6(UE6, EDGE6, 44, 0x0abcd, &last);
    let p = run(Link::RawIp, &last);
    assert_eq!(
        (p.traced.frag_off, p.traced.mf, p.traced.proto),
        (1232, false, 17)
    );
    assert_eq!(p.traced.sport, None);
    assert!(p.fp.is_some());

    // Plain IPv6 UDP: the vector `ipv6_udp`.
    let plain = ipv6(
        UE6,
        EDGE6,
        17,
        0x12345,
        &udp(
            50000,
            50002,
            &UE6,
            &EDGE6,
            &(0x40..0x54).collect::<Vec<u8>>(),
        ),
    );
    let p = run(Link::Ethernet, &eth(&[], ETH_IPV6, &plain));
    assert_eq!(fp(&p), "b33d49d8d8724c68");
    assert_eq!(p.traced.id, None);
}

#[test]
fn tcp_has_ports_and_no_application_keys() {
    let seg = tcp(
        40112,
        7447,
        0x0102_0304,
        &UE,
        &EDGE,
        &(0..32).collect::<Vec<u8>>(),
    );
    let p = run(Link::RawIp, &ipv4(UE, EDGE, 6, 0x3344, &seg));
    assert_eq!(fp(&p), "9b86f61e1b461031");
    assert_eq!(
        (p.traced.proto, p.traced.sport, p.traced.dport),
        (6, Some(40112), Some(7447))
    );
    assert_eq!((p.rtps, p.rtp), (None, None));
}

#[test]
fn n3_gtpu_is_traced_on_the_inner_packet() {
    let inner = ipv4_udp_rtp();
    let g = gtpu(1, &[(0x85, &[0x10, 0x09])], &inner);
    let n3 = ipv4(
        CU_N3,
        UPF_N3,
        17,
        0x0101,
        &udp(2152, 2152, &CU_N3, &UPF_N3, &g),
    );
    let p = run(Link::Ethernet, &eth(&[], ETH_IPV4, &n3));
    assert_eq!(p.encap, Some(Encap::Gtpu));
    assert_eq!(p.teid, Some(1));
    assert_eq!(p.pdcp_sn, None);
    assert_eq!((p.outer.src, p.outer.dport), (v4(CU_N3), Some(2152)));
    assert_eq!(p.outer.total_len as usize, n3.len());
    assert_eq!((p.traced.src, p.traced.dst), (v4(UE), v4(EDGE)));
    assert_eq!(p.traced.total_len as usize, inner.len());
    assert_eq!(fp(&p), FP_RTP);
    let r = p.rtp.expect("RTP inside N3");
    assert_eq!(
        (r.ssrc, r.seq, r.ts, r.marker),
        (0x1a2b_3c4d, 0x1234, 0x5e3c_7a10, true)
    );
    assert_eq!(r.capture_ns, Some(T0 + 100_000_000));
    assert_eq!(p.send_ns(), Some(T0 + 104_500_000));
}

/// The downlink RTPS DATA inside the F1-U vector: the edge's result.
fn rtps_result() -> Vec<u8> {
    let mut sample = envelope(T0 + 160_000_000, T0 + 171_000_000, 77, 0, false);
    sample.extend((0..40).collect::<Vec<u8>>());
    let mut m = rtps_header(&PREFIX_EDGE);
    m.extend_from_slice(&data([0, 0, 0x13, 0x03], 77, true, &[], &sample));
    m
}

#[test]
fn f1u_downlink_with_nr_u_and_an_18_bit_sn() {
    let inner = ipv4(
        EDGE,
        UE,
        17,
        0x4d4d,
        &udp(7413, 7411, &EDGE, &UE, &rtps_result()),
    );
    let mut pdu = pdcp(0x1a2b3, 18);
    pdu.extend_from_slice(&inner);
    let nru = [0, 0, 0x00, 0x04, 0xd2]; // DL USER DATA, NR-U SN 1234
    let g = gtpu(0x3a7e, &[(0x84, &nru)], &pdu);
    let f1u = ipv4(CU, DU, 17, 0x0202, &udp(2152, 2152, &CU, &DU, &g));
    let p = run(Link::RawIp, &f1u);
    assert_eq!(p.encap, Some(Encap::F1u));
    assert_eq!(p.teid, Some(0x3a7e));
    assert_eq!(p.pdcp_sn, Some(0x1a2b3));
    assert_eq!(fp(&p), "e0ef259e5f58c2a1");
    assert_eq!(p.traced.dst, v4(UE));
    let s = p.rtps.expect("RTPS DATA in the PDCP SDU");
    assert_eq!((s.sn, s.frag, s.size), (77, None, Some(101)));
    assert_eq!((s.env_seq, s.send_ns), (Some(77), Some(T0 + 171_000_000)));
    assert_eq!(&s.writer[..12], &PREFIX_EDGE);
}

#[test]
fn f1u_uplink_with_a_12_bit_sn_and_sdap() {
    let mut pdu = pdcp(0x5a5, 12);
    pdu.push(0x89); // SDAP: data PDU, QFI 9
    pdu.extend_from_slice(&ipv4_udp_rtp());
    let g = gtpu(0x5b01, &[], &pdu);
    let f1u = ipv4(DU, CU, 17, 0x0303, &udp(2152, 2152, &DU, &CU, &g));
    let cfg12 = DecodeCfg {
        pdcp_sn_bits: 12,
        ..DecodeCfg::default()
    };
    let p = dissect(Link::RawIp, &f1u, T0, &cfg12).unwrap();
    assert_eq!(
        (p.encap, p.teid, p.pdcp_sn),
        (Some(Encap::F1u), Some(0x5b01), Some(0x5a5))
    );
    // The same packet as at the UE and on N3.
    assert_eq!(fp(&p), FP_RTP);
    assert!(p.rtp.is_some());
    // Configured as 18 bits: SN 0x5a5 sets a bit an 18-bit header keeps
    // zero, so the header is read as 12-bit all the same.
    let p18 = run(Link::RawIp, &f1u);
    assert_eq!(p18.pdcp_sn, Some(0x5a5));
    assert_eq!(p18.fp, fingerprint(&ipv4_udp_rtp()));
    // Below 1024 nothing tells the lengths apart: read as 18 bits, the SDAP
    // byte is taken for the SN's last byte. The SN is wrong, though the IP
    // packet behind it is still found.
    let mut low = pdcp(0x0a5, 12);
    low.push(0x89);
    low.extend_from_slice(&ipv4_udp_rtp());
    let g = gtpu(0x5b01, &[], &low);
    let f1u = ipv4(DU, CU, 17, 0x0305, &udp(2152, 2152, &DU, &CU, &g));
    let p18 = run(Link::RawIp, &f1u);
    assert_eq!(p18.pdcp_sn, Some(0xa589));
    assert_eq!(p18.fp, fingerprint(&ipv4_udp_rtp()));
}

#[test]
fn ciphered_f1u_keeps_the_sn_only() {
    let mut pdu = pdcp(258, 18);
    pdu.extend((0..60u32).map(|i| (i * 151 + 0x9c) as u8));
    let g = gtpu(0x5b01, &[], &pdu);
    let f1u = ipv4(DU, CU, 17, 0x0404, &udp(2152, 2152, &DU, &CU, &g));
    let p = run(Link::RawIp, &f1u);
    assert_eq!(
        (p.encap, p.teid, p.pdcp_sn),
        (Some(Encap::F1u), Some(0x5b01), Some(258))
    );
    assert_eq!(p.fp, None);
    assert_eq!(p.traced, p.outer);
    assert_eq!((p.rtps, p.rtp), (None, None));
}

#[test]
fn gtpu_signalling_has_no_inner_packet() {
    // Echo request: type 1, sequence number present (S).
    let echo = [0x32, 0x01, 0x00, 0x04, 0, 0, 0, 0, 0x00, 0x2a, 0x00, 0x00];
    let pkt = ipv4(
        CU_N3,
        UPF_N3,
        17,
        7,
        &udp(2152, 2152, &CU_N3, &UPF_N3, &echo),
    );
    let p = run(Link::RawIp, &pkt);
    assert_eq!((p.encap, p.teid), (Some(Encap::Gtpu), Some(0)));
    assert!(p.fp.is_none());
    assert_eq!(p.traced, p.outer);
    // Not GTP-U at all on port 2152 (version 2, GTP-C): a plain UDP packet.
    let v2 = [0x48, 0x01, 0x00, 0x08, 0, 0, 0, 0, 0, 0, 0, 0];
    let pkt = ipv4(CU_N3, UPF_N3, 17, 8, &udp(2152, 2152, &CU_N3, &UPF_N3, &v2));
    let p = run(Link::RawIp, &pkt);
    assert_eq!(p.encap, None);
    assert_eq!(p.fp, fingerprint(&pkt));
}

fn rtps_udp(message: &[u8]) -> Packet {
    run(
        Link::RawIp,
        &ipv4(UE, EDGE, 17, 9, &udp(7411, 7413, &UE, &EDGE, message)),
    )
}

#[test]
fn rtps_data_with_inline_qos_info_src_and_big_endian() {
    let sample = envelope(T0 + 1_000, T0 + 2_000, 42, 1, false);
    // INFO_SRC replaces the prefix; inline QoS sits before the payload.
    let mut m = rtps_header(&PREFIX_UE);
    m.extend_from_slice(&info_ts(true));
    m.extend_from_slice(&info_src(&PREFIX_EDGE));
    m.extend_from_slice(&data(
        [0, 0, 0x14, 0x03],
        (1 << 32) | 5,
        true,
        &[(0x0070, &[1, 2, 3, 4, 5, 6, 7, 8])],
        &sample,
    ));
    let s = rtps_udp(&m).rtps.expect("DATA");
    assert_eq!(&s.writer[..12], &PREFIX_EDGE);
    assert_eq!(&s.writer[12..], &[0, 0, 0x14, 0x03]);
    assert_eq!(s.sn, (1 << 32) | 5);
    assert_eq!(s.size, Some(sample.len() as u32));
    assert_eq!((s.env_seq, s.send_ns), (Some(42), Some(T0 + 2_000)));

    // The whole message big-endian, with a CDR_BE sample.
    let sample = envelope(T0 + 1_000, T0 + 3_000, 43, 0, true);
    let mut m = rtps_header(&PREFIX_UE);
    m.extend_from_slice(&info_ts(false));
    m.extend_from_slice(&data([0, 0, 0x12, 0x03], 6, false, &[], &sample));
    let s = rtps_udp(&m).rtps.expect("big-endian DATA");
    assert_eq!(&s.writer[..12], &PREFIX_UE);
    assert_eq!(s.sn, 6);
    assert_eq!((s.env_seq, s.send_ns), (Some(43), Some(T0 + 3_000)));
}

#[test]
fn rtps_data_frag_after_the_first_has_no_envelope() {
    let filler = vec![0xaa; 1000];
    let mut m = rtps_header(&PREFIX_UE);
    m.extend_from_slice(&data_frag(
        [0, 0, 0x12, 0x03],
        58,
        true,
        3,
        1000,
        10000,
        &filler,
    ));
    let s = rtps_udp(&m).rtps.expect("DATA_FRAG");
    assert_eq!((s.sn, s.frag, s.size), (58, Some(3), Some(10000)));
    assert_eq!((s.env_seq, s.send_ns), (None, None));
    // Big-endian DATA_FRAG reads the same numbers.
    let mut m = rtps_header(&PREFIX_UE);
    m.extend_from_slice(&data_frag(
        [0, 0, 0x12, 0x03],
        58,
        false,
        3,
        1000,
        10000,
        &filler,
    ));
    let s = rtps_udp(&m).rtps.expect("big-endian DATA_FRAG");
    assert_eq!((s.sn, s.frag, s.size), (58, Some(3), Some(10000)));
}

#[test]
fn rtps_without_data_gives_nothing() {
    let mut m = rtps_header(&PREFIX_UE);
    m.extend_from_slice(&info_ts(true));
    m.extend_from_slice(&submessage(0x07, 0x01, &[0; 28])); // HEARTBEAT
    assert_eq!(rtps_udp(&m).rtps, None);
}

fn rtp_udp(payload: &[u8], cfg: &DecodeCfg) -> Packet {
    let pkt = ipv4(UE, EDGE, 17, 3, &udp(50000, 50002, &UE, &EDGE, payload));
    dissect(Link::RawIp, &pkt, T0, cfg).unwrap()
}

#[test]
fn rtp_extension_forms_and_ids() {
    let times = send_times(T0 + 10, T0 + 20);
    let cfg = DecodeCfg::default();
    // Two-byte form.
    let two = rtp_two_byte(7, 9000, 0xfeed, &[(3, &[0, 1]), (12, &times)], &[0; 10]);
    let r = rtp_udp(&two, &cfg).rtp.expect("two-byte form");
    assert_eq!((r.ssrc, r.seq, r.ts, r.marker), (0xfeed, 7, 9000, false));
    assert_eq!((r.capture_ns, r.send_ns), (Some(T0 + 10), Some(T0 + 20)));
    // Another negotiated ID.
    let five = rtp(8, 9000, 0xfeed, false, &[(5, &times)], &[0; 10]);
    assert_eq!(rtp_udp(&five, &cfg).rtp.unwrap().send_ns, None);
    let cfg5 = DecodeCfg {
        rtp_ext_id: 5,
        ..DecodeCfg::default()
    };
    assert_eq!(rtp_udp(&five, &cfg5).send_ns(), Some(T0 + 20));
    // Cryptex: the extensions are encrypted, the fixed header is not.
    let cryptex = rtp_raw(9, 9000, 0xfeed, false, 0xc0de, &[0x5a; 20], &[0; 10]);
    let r = rtp_udp(&cryptex, &cfg).rtp.expect("cryptex header");
    assert_eq!((r.seq, r.send_ns), (9, None));
}

#[test]
fn not_rtp() {
    let cfg = DecodeCfg::default();
    // RTCP sender report: payload type 200 (72 with the marker bit cleared).
    let mut rtcp = rtp(1, 2, 3, false, &[(1, &[0])], &[]);
    rtcp[1] = 200;
    assert_eq!(rtp_udp(&rtcp, &cfg).rtp, None);
    // No header extension.
    let mut bare = rtp(1, 2, 3, false, &[(1, &[0])], &[]);
    bare[0] = 0x80;
    assert_eq!(rtp_udp(&bare, &cfg).rtp, None);
    // Random bytes, and an extension block longer than the packet.
    assert_eq!(rtp_udp(&[0x37; 40], &cfg).rtp, None);
    let mut long = rtp(1, 2, 3, false, &[(1, &[0])], &[]);
    long[14..16].copy_from_slice(&100u16.to_be_bytes());
    assert_eq!(rtp_udp(&long, &cfg).rtp, None);
}
