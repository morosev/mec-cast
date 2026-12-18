//! IPv4 and IPv6 headers, fragments, and the transport ports.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use super::{be16, be32, Skip};

pub const TCP: u8 = 6;
pub const UDP: u8 = 17;
/// Protocols whose first four bytes are the source and destination ports:
/// TCP, UDP, DCCP, SCTP, UDP-Lite.
const PORTED: [u8; 5] = [TCP, UDP, 33, 132, 136];
/// IPv6 extension headers walked to reach the transport header.
const MAX_EXT_HEADERS: usize = 8;

/// One IP header's identity, as the record and the filter use it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct IpInfo {
    pub src: IpAddr,
    pub dst: IpAddr,
    /// The transport protocol: IPv4's protocol field, or for IPv6 the next
    /// header after the extension headers (for a fragment, the fragment
    /// header's next header).
    pub proto: u8,
    /// Total length from the header (IPv6: 40 + payload length).
    pub total_len: u32,
    /// IPv4 identification, or the IPv6 fragment header's identification.
    pub id: Option<u32>,
    /// Fragment offset in bytes.
    pub frag_off: u32,
    /// More fragments follow.
    pub mf: bool,
    /// Present on an unfragmented packet or a first fragment of a ported
    /// protocol, when the bytes were captured.
    pub sport: Option<u16>,
    pub dport: Option<u16>,
}

impl IpInfo {
    /// The first fragment of a datagram that was split.
    pub fn is_first_fragment(&self) -> bool {
        self.mf && self.frag_off == 0
    }

    /// A fragment after the first: no transport header.
    pub fn is_later_fragment(&self) -> bool {
        self.frag_off > 0
    }
}

/// A parsed IP packet and the bytes after its headers.
#[derive(Clone, Copy, Debug)]
pub struct IpView<'a> {
    pub info: IpInfo,
    /// The bytes after the IP header (and any IPv6 extension headers),
    /// bounded by the header's length and by what was captured. Empty for a
    /// later fragment.
    pub transport: &'a [u8],
}

/// A UDP header and its payload.
#[derive(Clone, Copy, Debug)]
pub struct Udp<'a> {
    pub sport: u16,
    pub dport: u16,
    /// Bounded by the UDP length when it is consistent; for a first fragment
    /// that is longer than what this fragment holds, so this is what is here.
    pub payload: &'a [u8],
}

impl<'a> IpView<'a> {
    /// The UDP header, on an unfragmented packet or a first fragment.
    pub fn udp(&self) -> Option<Udp<'a>> {
        if self.info.proto != UDP || self.info.frag_off != 0 {
            return None;
        }
        let t = self.transport;
        let sport = be16(t, 0)?;
        let dport = be16(t, 2)?;
        let len = usize::from(be16(t, 4)?);
        let end = if len >= 8 { len.min(t.len()) } else { t.len() };
        Some(Udp {
            sport,
            dport,
            payload: t.get(8..end)?,
        })
    }
}

/// Parse the IP packet at the start of `pkt`.
pub fn parse(pkt: &[u8]) -> Result<IpView<'_>, Skip> {
    match pkt.first().map(|b| b >> 4) {
        Some(4) => v4(pkt),
        Some(6) => v6(pkt),
        _ => Err(Skip::NotIp),
    }
}

fn v4(pkt: &[u8]) -> Result<IpView<'_>, Skip> {
    if pkt.len() < 20 {
        return Err(Skip::BadIp);
    }
    let ihl = usize::from(pkt[0] & 0x0f) * 4;
    let total = usize::from(u16::from_be_bytes([pkt[2], pkt[3]]));
    if ihl < 20 || total < ihl || pkt.len() < ihl {
        return Err(Skip::BadIp);
    }
    let flags = u16::from_be_bytes([pkt[6], pkt[7]]);
    let frag_off = u32::from(flags & 0x1fff) * 8;
    let end = total.min(pkt.len());
    let transport = if frag_off == 0 { &pkt[ihl..end] } else { &[] };
    let proto = pkt[9];
    let (sport, dport) = ports(proto, transport);
    Ok(IpView {
        info: IpInfo {
            src: IpAddr::V4(Ipv4Addr::new(pkt[12], pkt[13], pkt[14], pkt[15])),
            dst: IpAddr::V4(Ipv4Addr::new(pkt[16], pkt[17], pkt[18], pkt[19])),
            proto,
            total_len: total as u32,
            id: Some(u32::from(u16::from_be_bytes([pkt[4], pkt[5]]))),
            frag_off,
            mf: flags & 0x2000 != 0,
            sport,
            dport,
        },
        transport,
    })
}

fn v6(pkt: &[u8]) -> Result<IpView<'_>, Skip> {
    if pkt.len() < 40 {
        return Err(Skip::BadIp);
    }
    let total = 40 + usize::from(u16::from_be_bytes([pkt[4], pkt[5]]));
    let end = total.min(pkt.len());
    let mut next = pkt[6];
    let mut at = 40;
    let mut id = None;
    let mut frag_off = 0;
    let mut mf = false;
    for _ in 0..MAX_EXT_HEADERS {
        let len = match next {
            // Hop-by-hop, routing, destination options, mobility, HIP, shim6.
            0 | 43 | 60 | 135 | 139 | 140 => pkt.get(at + 1).map(|&l| (usize::from(l) + 1) * 8),
            // Authentication header: its length is in 4-octet units, minus 2.
            51 => pkt.get(at + 1).map(|&l| (usize::from(l) + 2) * 4),
            44 => {
                if let (Some(&nh), Some(off), Some(ident)) =
                    (pkt.get(at), be16(pkt, at + 2), be32(pkt, at + 4))
                {
                    frag_off = u32::from(off & 0xfff8);
                    mf = off & 1 != 0;
                    id = Some(ident);
                    next = nh;
                    at += 8;
                    if frag_off > 0 {
                        break;
                    }
                    continue;
                }
                None
            }
            _ => break,
        };
        // An extension header cut short: the transport is out of reach.
        let (Some(len), Some(&nh)) = (len, pkt.get(at)) else {
            at = end;
            break;
        };
        next = nh;
        at += len;
    }
    let transport = if frag_off == 0 && at <= end {
        &pkt[at..end]
    } else {
        &[]
    };
    let (sport, dport) = ports(next, transport);
    let addr = |at: usize| {
        let raw: [u8; 16] = pkt[at..at + 16].try_into().expect("16 bytes");
        IpAddr::V6(Ipv6Addr::from(raw))
    };
    Ok(IpView {
        info: IpInfo {
            src: addr(8),
            dst: addr(24),
            proto: next,
            total_len: total as u32,
            id,
            frag_off,
            mf,
            sport,
            dport,
        },
        transport,
    })
}

fn ports(proto: u8, transport: &[u8]) -> (Option<u16>, Option<u16>) {
    if PORTED.contains(&proto) {
        (be16(transport, 0), be16(transport, 2))
    } else {
        (None, None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_decides_not_ip_from_bad_ip() {
        assert_eq!(parse(&[]).unwrap_err(), Skip::NotIp);
        assert_eq!(parse(&[0x00; 40]).unwrap_err(), Skip::NotIp);
        assert_eq!(parse(&[0x45; 10]).unwrap_err(), Skip::BadIp);
        assert_eq!(parse(&[0x60; 39]).unwrap_err(), Skip::BadIp);
    }

    #[test]
    fn a_truncated_extension_header_leaves_no_transport() {
        let mut p = vec![0x60, 0, 0, 0, 0, 16, 0, 64];
        p.extend_from_slice(&[0; 32]);
        p.push(17); // hop-by-hop says UDP follows, but its length byte is missing
        let v = parse(&p).unwrap();
        assert!(v.transport.is_empty());
        assert_eq!(v.info.sport, None);
    }
}
