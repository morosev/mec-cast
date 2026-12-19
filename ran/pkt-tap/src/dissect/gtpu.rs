//! GTP-U (TS 29.281) on N3 and F1-U, and the PDCP header F1-U carries.
//!
//! N3 carries the user's IP packet behind a PDU Session Container (TS 38.415).
//! F1-U carries the PDCP PDU (TS 38.323), behind an NR RAN Container
//! (TS 38.425) in the downlink and usually bare in the uplink. The PDCP header
//! is never ciphered, so the SN is always read; the SDU is taken as the inner
//! packet only when it parses strictly as plain IP, which a ciphered SDU does
//! not.

use super::{be16, be32};

/// GTP-U's registered port, on N3 and F1-U alike.
pub const PORT: u16 = 2152;
/// The only message type that carries user data (G-PDU, or T-PDU).
pub const G_PDU: u8 = 0xff;
const EXT_PDU_SESSION_CONTAINER: u8 = 0x85;
const EXT_NR_RAN_CONTAINER: u8 = 0x84;
const MAX_EXT_HEADERS: usize = 8;

/// A GTP-U header and what follows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Gtpu<'a> {
    pub teid: u32,
    pub msg_type: u8,
    /// A PDU Session Container was in the chain: N3.
    pub pdu_session: bool,
    /// An NR RAN Container was in the chain: F1-U.
    pub nr_ran: bool,
    /// The bytes after the extension headers, bounded by the length field.
    pub payload: &'a [u8],
}

/// Parse a GTPv1-U header at the start of a UDP payload.
pub fn parse(b: &[u8]) -> Option<Gtpu<'_>> {
    let flags = *b.first()?;
    // Version 1, protocol type 1 (GTP, not GTP').
    if flags >> 5 != 1 || flags & 0x10 == 0 {
        return None;
    }
    let msg_type = *b.get(1)?;
    let len = usize::from(be16(b, 2)?);
    let teid = be32(b, 4)?;
    let end = (8 + len).min(b.len());
    let mut at = 8;
    let mut next = 0;
    if flags & 0x07 != 0 {
        // Sequence number(2), N-PDU number(1), next extension header type(1):
        // present when any of E, S, PN is set, meaningful only with E.
        let next_type = *b.get(11)?;
        if flags & 0x04 != 0 {
            next = next_type;
        }
        at = 12;
    }
    let mut pdu_session = false;
    let mut nr_ran = false;
    for _ in 0..MAX_EXT_HEADERS {
        if next == 0 {
            break;
        }
        match next {
            EXT_PDU_SESSION_CONTAINER => pdu_session = true,
            EXT_NR_RAN_CONTAINER => nr_ran = true,
            _ => {}
        }
        // Length in 4-octet units, counting itself and the next-type byte.
        let ext_len = usize::from(*b.get(at)?) * 4;
        if ext_len == 0 || at + ext_len > end {
            return None;
        }
        next = b[at + ext_len - 1];
        at += ext_len;
    }
    Some(Gtpu {
        teid,
        msg_type,
        pdu_session,
        nr_ran,
        payload: b.get(at..end).unwrap_or(&[]),
    })
}

/// What a GTP-U packet carries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Inner<'a> {
    /// Signalling (echo, end marker, error indication), an empty G-PDU, or a
    /// payload that is neither IP nor PDCP.
    None,
    /// An IP packet (N3).
    Ip(&'a [u8]),
    /// A PDCP PDU (F1-U): the SN of a data PDU, and the SDU when it is plain IP.
    Pdcp {
        sn: Option<u32>,
        ip: Option<&'a [u8]>,
    },
}

/// Classify a G-PDU's payload. The extension headers decide when present;
/// otherwise the first byte does: IPv4 and IPv6 begin 0x4X and 0x6X, a PDCP
/// data PDU begins with D/C = 1 (0x80 and up).
pub fn inner<'a>(g: &Gtpu<'a>, sn_bits: u8) -> Inner<'a> {
    if g.msg_type != G_PDU {
        return Inner::None;
    }
    let p = g.payload;
    let first = p.first().copied();
    let pdcp = g.nr_ran || (!g.pdu_session && first.is_some_and(|b| b & 0x80 != 0));
    if pdcp {
        return match pdcp_data(p, sn_bits_of(p, sn_bits)) {
            Some((sn, sdu)) => Inner::Pdcp {
                sn: Some(sn),
                ip: plain_ip(sdu),
            },
            None => Inner::Pdcp { sn: None, ip: None },
        };
    }
    match first.map(|b| b >> 4) {
        Some(4 | 6) => Inner::Ip(p),
        _ => Inner::None,
    }
}

/// The SN length to read `p` with: `configured`, unless the header rules it
/// out. An 18-bit header has five reserved bits after D/C, all zero; in a
/// 12-bit header the last two of them are the SN's top bits. So a set bit
/// there means 12 bits, for any SN from 1024 up. The converse cannot be
/// told: a 12-bit SN under 1024 looks like an 18-bit header.
pub fn sn_bits_of(p: &[u8], configured: u8) -> u8 {
    match p.first() {
        Some(b0) if configured == 18 && b0 & 0x0c != 0 => 12,
        _ => configured,
    }
}

/// A PDCP data PDU's SN and SDU. `None` for a control PDU (D/C = 0) or one
/// too short for its header.
pub fn pdcp_data(p: &[u8], sn_bits: u8) -> Option<(u32, &[u8])> {
    let b0 = *p.first()?;
    if b0 & 0x80 == 0 {
        return None;
    }
    if sn_bits == 12 {
        let sn = (u32::from(b0 & 0x0f) << 8) | u32::from(*p.get(1)?);
        Some((sn, &p[2..]))
    } else {
        let sn =
            (u32::from(b0 & 0x03) << 16) | (u32::from(*p.get(1)?) << 8) | u32::from(*p.get(2)?);
        Some((sn, &p[3..]))
    }
}

/// The SDU as an IP packet, if it is one: at offset 0, or at 1 behind an SDAP
/// header. Strict, because a ciphered SDU is random bytes. IPv4 must carry a
/// valid header checksum, and the header's length must account for the whole
/// SDU, or all but a 4-byte MAC-I.
pub fn plain_ip(sdu: &[u8]) -> Option<&[u8]> {
    (0..=1).find_map(|skip| {
        let c = sdu.get(skip..)?;
        strict_ip_len(c).map(|n| &c[..n])
    })
}

fn strict_ip_len(c: &[u8]) -> Option<usize> {
    let fits = |n: usize| n == c.len() || n + 4 == c.len();
    match c.first()? >> 4 {
        4 => {
            let ihl = usize::from(c[0] & 0x0f) * 4;
            let total = usize::from(be16(c, 2)?);
            let header = c.get(..ihl)?;
            (ihl >= 20 && total >= ihl && fits(total) && checksum_ok(header)).then_some(total)
        }
        6 => {
            let total = 40 + usize::from(be16(c, 4)?);
            (c.len() >= 40 && fits(total)).then_some(total)
        }
        _ => None,
    }
}

/// The ones' complement sum over a header, its checksum included, is 0xffff.
fn checksum_ok(header: &[u8]) -> bool {
    let mut sum: u32 = header
        .chunks(2)
        .map(|w| u32::from(u16::from_be_bytes([w[0], *w.get(1).unwrap_or(&0)])))
        .sum();
    while sum > 0xffff {
        sum = (sum & 0xffff) + (sum >> 16);
    }
    sum == 0xffff
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gtp_prime_and_version_2_are_not_gtp_u() {
        assert!(parse(&[0x20, 0xff, 0, 0, 0, 0, 0, 1]).is_none()); // PT = 0
        assert!(parse(&[0x50, 0xff, 0, 0, 0, 0, 0, 1]).is_none()); // version 2
        assert!(parse(&[0x30, 0xff, 0, 0, 0, 0, 0]).is_none()); // short
    }

    #[test]
    fn a_zero_length_extension_header_is_malformed() {
        let b = [0x34, 0xff, 0, 8, 0, 0, 0, 1, 0, 0, 0, 0x85, 0, 0, 0, 0];
        assert!(parse(&b).is_none());
    }

    #[test]
    fn pdcp_sn_of_both_lengths() {
        assert_eq!(
            pdcp_data(&[0x8a, 0xbc, 0xff], 12),
            Some((0xabc, &[0xffu8][..]))
        );
        assert_eq!(pdcp_data(&[0x83, 0xff, 0xfe], 18), Some((0x3fffe, &[][..])));
        assert_eq!(pdcp_data(&[0x00, 0x00], 12), None); // control PDU
        assert_eq!(pdcp_data(&[0x80], 18), None);
    }

    #[test]
    fn a_header_with_reserved_bits_set_is_12_bit() {
        // SN 0xabc: its top bits sit where an 18-bit header must be zero.
        assert_eq!(sn_bits_of(&[0x8a, 0xbc], 18), 12);
        // SN 0x0bc fits both readings: the configured one stands.
        assert_eq!(sn_bits_of(&[0x80, 0xbc, 0x00], 18), 18);
        assert_eq!(sn_bits_of(&[0x83, 0xff, 0xfe], 18), 18);
        assert_eq!(sn_bits_of(&[0x80, 0xbc], 12), 12);
    }

    #[test]
    fn a_header_checksum_is_checked() {
        let mut h = [
            0x45, 0, 0, 20, 0, 0, 0x40, 0, 64, 17, 0, 0, 10, 0, 0, 1, 10, 0, 0, 2,
        ];
        assert!(!checksum_ok(&h));
        let sum: u32 = h
            .chunks(2)
            .map(|w| u32::from(u16::from_be_bytes([w[0], w[1]])))
            .sum();
        let folded = (sum & 0xffff) + (sum >> 16);
        let c = !(folded as u16);
        h[10..12].copy_from_slice(&c.to_be_bytes());
        assert!(checksum_ok(&h));
        assert_eq!(plain_ip(&h), Some(&h[..]));
    }
}
