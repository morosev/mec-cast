//! `TRACE_FILTER`: which packets get a row.
//!
//! Terms, separated by commas or spaces, OR'ed together; an empty filter
//! records every IP packet:
//!
//! - `udp`, `udp:PORT`, `udp:LO-HI`: UDP, with either port in the range;
//! - `tcp`, `tcp:PORT`, `tcp:LO-HI`: the same for TCP;
//! - `gtpu`: any GTP-U packet (N3, F1-U).
//!
//! A port term matches the traced packet's transport *or* the outer UDP of a
//! GTP-U packet, so `udp:7400-7600` selects RTPS on N6 and inside N3 alike.
//!
//! Only the first fragment of a fragmented datagram has the ports. A later
//! fragment takes the verdict of its datagram's first fragment, which a table
//! keyed by (source, destination, protocol, identification) remembers for
//! [`FRAG_TTL_NS`]. A later fragment whose first fragment this tap has not
//! seen (lost before the tap, reordered behind it, or sent before the tap
//! started) is an orphan: it is recorded, since the filter cannot rule it out
//! and those are the fragments a loss analysis looks for, and counted.

use std::collections::HashMap;
use std::net::IpAddr;

use crate::dissect::ip::{TCP, UDP};
use crate::dissect::{IpInfo, Packet};

/// How long a first fragment's verdict is kept for the fragments after it.
pub const FRAG_TTL_NS: i64 = 10_000_000_000;
/// Above this many remembered datagrams, older entries go at once.
const FRAG_TABLE_CAP: usize = 1 << 18;

/// What the filter decided for one packet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    Record,
    Filtered,
    /// A later fragment whose first fragment was not seen: recorded.
    Orphan,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Term {
    Udp(u16, u16),
    Tcp(u16, u16),
    Gtpu,
}

/// (source, destination, protocol, identification): one datagram's fragments.
/// The IPv6 key leaves the protocol out (0).
type FragKey = (IpAddr, IpAddr, u8, u32);

/// A parsed `TRACE_FILTER` and the fragment table it needs.
#[derive(Debug, Default)]
pub struct Filter {
    terms: Vec<Term>,
    /// First fragments seen: when, and whether their datagram is recorded.
    frags: HashMap<FragKey, (i64, bool)>,
}

impl Filter {
    /// Parse a filter; an empty or blank string matches everything.
    pub fn parse(s: &str) -> Result<Self, String> {
        let mut terms = Vec::new();
        for word in s.split(|c: char| c == ',' || c.is_whitespace()) {
            if word.is_empty() {
                continue;
            }
            terms.push(term(&word.to_ascii_lowercase())?);
        }
        Ok(Self {
            terms,
            frags: HashMap::new(),
        })
    }

    /// True when every packet is recorded.
    pub fn is_empty(&self) -> bool {
        self.terms.is_empty()
    }

    /// Datagrams whose first fragment is remembered.
    pub fn pending_fragments(&self) -> usize {
        self.frags.len()
    }

    /// Decide for one packet captured at `t_ns`.
    pub fn verdict(&mut self, pkt: &Packet, t_ns: i64) -> Verdict {
        if self.terms.is_empty() {
            return Verdict::Record;
        }
        let verdict = if self.matches(pkt) {
            Verdict::Record
        } else if let Some(later) = [&pkt.outer, &pkt.traced]
            .into_iter()
            .find(|ip| ip.is_later_fragment())
        {
            match self.frags.get(&key(later)) {
                Some(&(_, true)) => Verdict::Record,
                Some(&(_, false)) => Verdict::Filtered,
                None => Verdict::Orphan,
            }
        } else {
            Verdict::Filtered
        };
        let recorded = verdict != Verdict::Filtered;
        self.remember(&pkt.outer, recorded, t_ns);
        if pkt.encap.is_some() {
            self.remember(&pkt.traced, recorded, t_ns);
        }
        verdict
    }

    /// Forget first fragments older than [`FRAG_TTL_NS`] at `now_ns`.
    pub fn purge(&mut self, now_ns: i64) {
        self.frags.retain(|_, (t, _)| now_ns - *t < FRAG_TTL_NS);
    }

    fn remember(&mut self, ip: &IpInfo, recorded: bool, t_ns: i64) {
        if !ip.is_first_fragment() {
            return;
        }
        if self.frags.len() >= FRAG_TABLE_CAP {
            self.frags.retain(|_, (t, _)| t_ns - *t < FRAG_TTL_NS / 10);
            if self.frags.len() >= FRAG_TABLE_CAP {
                self.frags.clear();
            }
        }
        self.frags.insert(key(ip), (t_ns, recorded));
    }

    fn matches(&self, pkt: &Packet) -> bool {
        self.terms.iter().any(|t| match *t {
            Term::Gtpu => pkt.encap.is_some(),
            Term::Udp(lo, hi) => {
                ported(&pkt.traced, UDP, lo, hi) || ported(&pkt.outer, UDP, lo, hi)
            }
            Term::Tcp(lo, hi) => {
                ported(&pkt.traced, TCP, lo, hi) || ported(&pkt.outer, TCP, lo, hi)
            }
        })
    }
}

/// The reassembly key: IPv4's (RFC 791), and IPv6's, which has no protocol
/// in it (RFC 8200): a first fragment's protocol is the one after any
/// extension headers, a later one's the fragment header's next header.
fn key(ip: &IpInfo) -> FragKey {
    let proto = if ip.src.is_ipv6() { 0 } else { ip.proto };
    (ip.src, ip.dst, proto, ip.id.unwrap_or(0))
}

/// `ip` is `proto` with either port in `lo..=hi`; the full range needs no
/// ports, so it also matches a later fragment.
fn ported(ip: &IpInfo, proto: u8, lo: u16, hi: u16) -> bool {
    if ip.proto != proto {
        return false;
    }
    if (lo, hi) == (0, u16::MAX) {
        return true;
    }
    let inside = |p: Option<u16>| p.is_some_and(|p| (lo..=hi).contains(&p));
    inside(ip.sport) || inside(ip.dport)
}

fn term(word: &str) -> Result<Term, String> {
    let (name, ports) = match word.split_once(':') {
        Some((n, p)) => (n, Some(p)),
        None => (word, None),
    };
    let range = |ports: Option<&str>| -> Result<(u16, u16), String> {
        let Some(p) = ports else {
            return Ok((0, u16::MAX));
        };
        let port = |s: &str| {
            s.parse::<u16>()
                .map_err(|_| format!("TRACE_FILTER: `{word}`: `{s}` is not a port (0-65535)"))
        };
        let (lo, hi) = match p.split_once('-') {
            Some((a, b)) => (port(a)?, port(b)?),
            None => (port(p)?, port(p)?),
        };
        if lo > hi {
            return Err(format!("TRACE_FILTER: `{word}`: the range is empty"));
        }
        Ok((lo, hi))
    };
    match name {
        "udp" => range(ports).map(|(lo, hi)| Term::Udp(lo, hi)),
        "tcp" => range(ports).map(|(lo, hi)| Term::Tcp(lo, hi)),
        "gtpu" if ports.is_none() => Ok(Term::Gtpu),
        _ => Err(format!(
            "TRACE_FILTER: unknown term `{word}`; expected udp[:PORT|:LO-HI], tcp[:PORT|:LO-HI] or gtpu"
        )),
    }
}

#[cfg(test)]
mod tests {
    use std::net::Ipv4Addr;

    use super::*;
    use crate::dissect::{Dir, Encap};

    fn info(proto: u8, ports: Option<(u16, u16)>, id: u32, frag_off: u32, mf: bool) -> IpInfo {
        IpInfo {
            src: IpAddr::V4(Ipv4Addr::new(10, 45, 1, 2)),
            dst: IpAddr::V4(Ipv4Addr::new(10, 53, 1, 1)),
            proto,
            total_len: 1500,
            id: Some(id),
            frag_off,
            mf,
            sport: ports.map(|p| p.0),
            dport: ports.map(|p| p.1),
        }
    }

    fn plain(ip: IpInfo) -> Packet {
        Packet {
            link_dir: Dir::Unknown,
            outer: ip,
            traced: ip,
            fp: None,
            encap: None,
            teid: None,
            pdcp_sn: None,
            rtps: None,
            rtp: None,
        }
    }

    fn gtpu(inner: IpInfo) -> Packet {
        let mut outer = info(UDP, Some((2152, 2152)), 7, 0, false);
        outer.src = IpAddr::V4(Ipv4Addr::new(10, 53, 1, 3));
        Packet {
            outer,
            traced: inner,
            encap: Some(Encap::Gtpu),
            teid: Some(1),
            ..plain(inner)
        }
    }

    #[test]
    fn grammar() {
        let f = Filter::parse(" udp:7400-7600, tcp:7447 gtpu,,UDP ").unwrap();
        assert_eq!(
            f.terms,
            [
                Term::Udp(7400, 7600),
                Term::Tcp(7447, 7447),
                Term::Gtpu,
                Term::Udp(0, u16::MAX)
            ]
        );
        assert!(Filter::parse("").unwrap().is_empty());
        assert!(Filter::parse(" , ").unwrap().is_empty());
        for bad in [
            "icmp",
            "udp:",
            "udp:70000",
            "udp:9-8",
            "udp:a-b",
            "gtpu:2152",
            "udp:1-2-3",
        ] {
            assert!(Filter::parse(bad).is_err(), "{bad} should not parse");
        }
    }

    #[test]
    fn ports_match_either_side_and_the_outer_udp() {
        let mut f = Filter::parse("udp:7400-7600").unwrap();
        let rtps = info(UDP, Some((7411, 7413)), 1, 0, false);
        assert_eq!(f.verdict(&plain(rtps), 0), Verdict::Record);
        let reply = info(UDP, Some((7413, 50000)), 2, 0, false);
        assert_eq!(f.verdict(&plain(reply), 0), Verdict::Record);
        let rtp = info(UDP, Some((50000, 50002)), 3, 0, false);
        assert_eq!(f.verdict(&plain(rtp), 0), Verdict::Filtered);
        // RTPS inside N3 matches by the inner ports; RTP inside N3 does not,
        // unless the outer GTP-U port or `gtpu` is in the filter.
        assert_eq!(f.verdict(&gtpu(rtps), 0), Verdict::Record);
        assert_eq!(f.verdict(&gtpu(rtp), 0), Verdict::Filtered);
        let mut f = Filter::parse("udp:2152").unwrap();
        assert_eq!(f.verdict(&gtpu(rtp), 0), Verdict::Record);
        let mut f = Filter::parse("gtpu").unwrap();
        assert_eq!(f.verdict(&gtpu(rtp), 0), Verdict::Record);
        assert_eq!(f.verdict(&plain(rtps), 0), Verdict::Filtered);
        // TCP terms do not match UDP.
        let mut f = Filter::parse("tcp:7400-7600").unwrap();
        assert_eq!(f.verdict(&plain(rtps), 0), Verdict::Filtered);
    }

    #[test]
    fn later_fragments_follow_their_first() {
        let mut f = Filter::parse("udp:7400-7600").unwrap();
        let first = info(UDP, Some((7411, 7413)), 0x8f21, 0, true);
        let middle = info(UDP, None, 0x8f21, 1480, true);
        let last = info(UDP, None, 0x8f21, 2960, false);
        assert_eq!(f.verdict(&plain(first), 0), Verdict::Record);
        assert_eq!(f.verdict(&plain(middle), 1), Verdict::Record);
        assert_eq!(f.verdict(&plain(last), 2), Verdict::Record);
        // A reordered fragment of the same datagram still finds it.
        assert_eq!(f.verdict(&plain(middle), 3), Verdict::Record);

        // Another datagram's fragments are filtered with it.
        let other_first = info(UDP, Some((5353, 5353)), 0x1111, 0, true);
        let other_last = info(UDP, None, 0x1111, 1480, false);
        assert_eq!(f.verdict(&plain(other_first), 0), Verdict::Filtered);
        assert_eq!(f.verdict(&plain(other_last), 1), Verdict::Filtered);

        // One whose first fragment was never seen is an orphan.
        let lost = info(UDP, None, 0x2222, 1480, false);
        assert_eq!(f.verdict(&plain(lost), 1), Verdict::Orphan);

        // `udp` with no ports matches a later fragment by itself.
        let mut any = Filter::parse("udp").unwrap();
        assert_eq!(any.verdict(&plain(lost), 1), Verdict::Record);
        assert_eq!(any.pending_fragments(), 0);
    }

    #[test]
    fn inner_and_outer_fragments_of_gtpu() {
        let mut f = Filter::parse("udp:7400-7600").unwrap();
        // The UE fragmented the datagram; each fragment is a whole GTP-U packet.
        let inner_first = info(UDP, Some((7411, 7413)), 0x0a0a, 0, true);
        let inner_later = info(UDP, None, 0x0a0a, 1480, false);
        assert_eq!(f.verdict(&gtpu(inner_first), 0), Verdict::Record);
        assert_eq!(f.verdict(&gtpu(inner_later), 1), Verdict::Record);

        // The outer packet was fragmented: its later fragment shows no GTP-U.
        let mut outer_first = gtpu(info(UDP, Some((7411, 7413)), 0x0b0b, 0, false));
        outer_first.outer.mf = true;
        let outer_later = plain(IpInfo {
            sport: None,
            dport: None,
            frag_off: 1480,
            mf: false,
            ..outer_first.outer
        });
        assert_eq!(f.verdict(&outer_first, 0), Verdict::Record);
        assert_eq!(f.verdict(&outer_later, 1), Verdict::Record);
    }

    #[test]
    fn purge_forgets_old_first_fragments() {
        let mut f = Filter::parse("udp:7411").unwrap();
        let first = info(UDP, Some((7411, 7413)), 9, 0, true);
        let last = info(UDP, None, 9, 1480, false);
        assert_eq!(f.verdict(&plain(first), 0), Verdict::Record);
        f.purge(FRAG_TTL_NS - 1);
        assert_eq!(f.pending_fragments(), 1);
        f.purge(FRAG_TTL_NS);
        assert_eq!(f.pending_fragments(), 0);
        assert_eq!(f.verdict(&plain(last), FRAG_TTL_NS), Verdict::Orphan);
    }
}
