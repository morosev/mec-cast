//! Wireshark's exported PDU (pcap link type 252), as OCUDU writes its F1-U and
//! N3 pcaps (`pcap.f1u_*`, `pcap.n3_*`).
//!
//! A record is a list of tags, then the PDU. Each tag is a big-endian type and
//! length, then its value; type 0 ends the list. The dissector-name tag (12)
//! says what the PDU is. OCUDU names `gtp` and writes the GTP-U header and
//! what follows it, with no IP or UDP header, and no address or port tags.
//! The addresses and ports are taken from tags when a writer adds them
//! (Wireshark's own exports do); otherwise they stay unspecified.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use super::{be16, be32, ip::IpInfo, ip::UDP};

const TAG_END: u16 = 0;
const TAG_DISSECTOR_NAME: u16 = 12;
const TAG_IPV4_SRC: u16 = 20;
const TAG_IPV4_DST: u16 = 21;
const TAG_IPV6_SRC: u16 = 22;
const TAG_IPV6_DST: u16 = 23;
const TAG_SRC_PORT: u16 = 25;
const TAG_DST_PORT: u16 = 26;
const MAX_TAGS: usize = 32;
/// IPv4 and UDP headers, which the PDU would have had on the wire.
const IPV4_UDP: u32 = 28;
const IPV6_UDP: u32 = 48;

/// A record whose PDU is GTP-U.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GtpPdu<'a> {
    /// The UDP datagram the PDU stood for: its addresses and ports from the
    /// tags (unspecified, and port 2152, when absent), and the length it
    /// would have had on the wire.
    pub outer: IpInfo,
    /// The GTP-U header and what follows.
    pub gtp: &'a [u8],
}

/// The GTP-U PDU of an exported-PDU record; `None` for any other dissector
/// (F1AP, NGAP, the MAC and RLC records) or a malformed tag list.
pub fn gtp(record: &[u8]) -> Option<GtpPdu<'_>> {
    let mut at = 0;
    let mut name: Option<&[u8]> = None;
    let (mut src4, mut dst4, mut src6, mut dst6) = (None, None, None, None);
    let (mut sport, mut dport) = (None, None);
    for _ in 0..MAX_TAGS {
        let tag = be16(record, at)?;
        let len = usize::from(be16(record, at + 2)?);
        let value = record.get(at + 4..at + 4 + len)?;
        at += 4 + len;
        match tag {
            TAG_END => break,
            TAG_DISSECTOR_NAME => name = Some(value),
            TAG_IPV4_SRC => src4 = v4(value),
            TAG_IPV4_DST => dst4 = v4(value),
            TAG_IPV6_SRC => src6 = v6(value),
            TAG_IPV6_DST => dst6 = v6(value),
            // A port is a 32-bit value.
            TAG_SRC_PORT => sport = be32(value, 0).and_then(|p| u16::try_from(p).ok()),
            TAG_DST_PORT => dport = be32(value, 0).and_then(|p| u16::try_from(p).ok()),
            _ => {}
        }
    }
    // The name is NUL-terminated and padded to four bytes.
    let name = name?;
    let name = &name[..name.iter().position(|&b| b == 0).unwrap_or(name.len())];
    if name != b"gtp" && name != b"gtpu" {
        return None;
    }
    let gtp = record.get(at..)?;
    let len = u32::try_from(gtp.len()).ok()?;
    let (src, dst, total_len) = match (src6, dst6) {
        (Some(s), Some(d)) => (IpAddr::V6(s), IpAddr::V6(d), len + IPV6_UDP),
        _ => (
            IpAddr::V4(src4.unwrap_or(Ipv4Addr::UNSPECIFIED)),
            IpAddr::V4(dst4.unwrap_or(Ipv4Addr::UNSPECIFIED)),
            len + IPV4_UDP,
        ),
    };
    Some(GtpPdu {
        outer: IpInfo {
            src,
            dst,
            proto: UDP,
            total_len,
            id: None,
            frag_off: 0,
            mf: false,
            sport: Some(sport.unwrap_or(super::gtpu::PORT)),
            dport: Some(dport.unwrap_or(super::gtpu::PORT)),
        },
        gtp,
    })
}

fn v4(b: &[u8]) -> Option<Ipv4Addr> {
    let raw: [u8; 4] = b.get(..4)?.try_into().ok()?;
    Some(Ipv4Addr::from(raw))
}

fn v6(b: &[u8]) -> Option<Ipv6Addr> {
    let raw: [u8; 16] = b.get(..16)?.try_into().ok()?;
    Some(Ipv6Addr::from(raw))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The first F1-U record of a live OCUDU capture: a DL Data Delivery
    /// Status with no PDCP PDU.
    const OCUDU_F1U_DDDS: &str = "000c0004677470000000000034ff000c0000000100000084021000005e300000";

    fn hex(s: &str) -> Vec<u8> {
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
            .collect()
    }

    #[test]
    fn ocudu_records_carry_gtp_with_no_addresses() {
        let r = hex(OCUDU_F1U_DDDS);
        let p = gtp(&r).unwrap();
        assert_eq!(p.gtp[..2], [0x34, 0xff]);
        assert_eq!(p.outer.src, IpAddr::V4(Ipv4Addr::UNSPECIFIED));
        assert_eq!(p.outer.dport, Some(2152));
        assert_eq!(p.outer.total_len, 20 + 28);
    }

    #[test]
    fn address_and_port_tags_are_used() {
        let mut r = vec![0, 12, 0, 4, b'g', b't', b'p', 0];
        r.extend_from_slice(&[0, 20, 0, 4, 10, 0, 0, 1, 0, 21, 0, 4, 10, 0, 0, 2]);
        r.extend_from_slice(&[0, 25, 0, 4, 0, 0, 0x08, 0x68, 0, 0, 0, 0]);
        r.extend_from_slice(&[0x30, 0xff, 0, 0, 0, 0, 0, 1]);
        let p = gtp(&r).unwrap();
        assert_eq!(p.outer.src, IpAddr::V4(Ipv4Addr::new(10, 0, 0, 1)));
        assert_eq!(p.outer.dst, IpAddr::V4(Ipv4Addr::new(10, 0, 0, 2)));
        assert_eq!(p.outer.sport, Some(2152));
        assert_eq!(p.gtp.len(), 8);
    }

    #[test]
    fn other_dissectors_and_broken_tags_are_not_gtp() {
        // OCUDU's F1AP pcap.
        assert_eq!(gtp(&hex("000c000466316170000000000001")), None);
        // A tag longer than the record.
        assert_eq!(gtp(&[0, 12, 0, 40, b'g']), None);
        // No dissector name at all.
        assert_eq!(gtp(&[0, 0, 0, 0, 0x30, 0xff]), None);
    }
}
