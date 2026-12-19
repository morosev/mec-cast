//! Link layers: where the IP packet starts, and the direction if recorded.

use super::{be16, Dir, Link, Skip};

const ETHERTYPE_IPV4: u16 = 0x0800;
const ETHERTYPE_IPV6: u16 = 0x86dd;
/// 802.1Q, 802.1ad and the pre-standard QinQ tag.
const VLAN_TAGS: [u16; 3] = [0x8100, 0x88a8, 0x9100];

/// The IP packet inside `frame`, and the direction the link header records.
pub fn network(link: Link, frame: &[u8]) -> Result<(&[u8], Dir), Skip> {
    match link {
        Link::RawIp => Ok((frame, Dir::Unknown)),
        Link::Ethernet => {
            let ethertype = be16(frame, 12).ok_or(Skip::NotIp)?;
            Ok((by_ethertype(ethertype, &frame[14..])?, Dir::Unknown))
        }
        Link::Sll => {
            // packet type(2) ARPHRD(2) address length(2) address(8) protocol(2)
            let pkttype = be16(frame, 0).ok_or(Skip::NotIp)?;
            let proto = be16(frame, 14).ok_or(Skip::NotIp)?;
            Ok((by_ethertype(proto, &frame[16..])?, pkttype_dir(pkttype)))
        }
        Link::Sll2 => {
            // protocol(2) reserved(2) ifindex(4) ARPHRD(2) packet type(1)
            // address length(1) address(8)
            let proto = be16(frame, 0).ok_or(Skip::NotIp)?;
            if frame.len() < 20 {
                return Err(Skip::NotIp);
            }
            Ok((
                by_ethertype(proto, &frame[20..])?,
                pkttype_dir(u16::from(frame[10])),
            ))
        }
        // The family is in the capturing host's byte order and its value
        // differs per OS (AF_INET6 is 10, 24, 28 or 30): the IP version
        // nibble says the same thing portably.
        Link::Null => frame
            .get(4..)
            .map(|ip| (ip, Dir::Unknown))
            .ok_or(Skip::NotIp),
        // No IP header: `dissect` reads these records itself.
        Link::ExportedPdu => Err(Skip::NotIp),
    }
}

/// Skip VLAN tags (at most two), then accept IPv4 and IPv6.
fn by_ethertype(mut ethertype: u16, mut rest: &[u8]) -> Result<&[u8], Skip> {
    for _ in 0..2 {
        if !VLAN_TAGS.contains(&ethertype) {
            break;
        }
        ethertype = be16(rest, 2).ok_or(Skip::NotIp)?;
        rest = &rest[4..];
    }
    match ethertype {
        ETHERTYPE_IPV4 | ETHERTYPE_IPV6 => Ok(rest),
        _ => Err(Skip::NotIp),
    }
}

/// `PACKET_OUTGOING` (4) is ours leaving; host, broadcast, multicast and
/// other-host (0-3) arrived.
fn pkttype_dir(pkttype: u16) -> Dir {
    match pkttype {
        4 => Dir::Out,
        0..=3 => Dir::In,
        _ => Dir::Unknown,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ethernet_with_two_vlan_tags_reaches_ip() {
        let mut f = vec![0u8; 12];
        f.extend_from_slice(&[0x88, 0xa8, 0x00, 0x0a, 0x81, 0x00, 0x00, 0x14, 0x08, 0x00]);
        f.extend_from_slice(&[0x45, 0x00]);
        let (ip, dir) = network(Link::Ethernet, &f).unwrap();
        assert_eq!(ip, &[0x45, 0x00]);
        assert_eq!(dir, Dir::Unknown);
    }

    #[test]
    fn arp_is_not_ip() {
        let mut f = vec![0u8; 12];
        f.extend_from_slice(&[0x08, 0x06, 0, 1]);
        assert_eq!(network(Link::Ethernet, &f), Err(Skip::NotIp));
        assert_eq!(network(Link::Ethernet, &[0u8; 10]), Err(Skip::NotIp));
    }

    #[test]
    fn cooked_headers_carry_the_direction() {
        let mut sll = vec![0, 4, 0, 1, 0, 6, 0, 0, 0, 0, 0, 0, 0, 0, 0x86, 0xdd];
        sll.push(0x60);
        assert_eq!(network(Link::Sll, &sll).unwrap(), (&[0x60u8][..], Dir::Out));
        let mut sll2 = vec![0x08, 0x00, 0, 0, 0, 0, 0, 3, 0xff, 0xfe, 0, 0];
        sll2.extend_from_slice(&[0; 8]);
        sll2.push(0x45);
        assert_eq!(
            network(Link::Sll2, &sll2).unwrap(),
            (&[0x45u8][..], Dir::In)
        );
    }
}
