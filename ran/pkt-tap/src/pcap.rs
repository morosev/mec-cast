//! A classic pcap reader: what `--pcap` replays, and how tests and macOS run
//! the tap without a Linux interface.
//!
//! Both byte orders, microsecond and nanosecond timestamps. pcapng is not
//! read; `editcap -F pcap in.pcapng out.pcap` converts it (Wireshark's
//! `editcap`, or `tcpdump -r in.pcapng -w out.pcap`).

use std::io::{self, ErrorKind, Read};

use crate::dissect::Link;

const MAGIC_US: u32 = 0xa1b2_c3d4;
const MAGIC_NS: u32 = 0xa1b2_3c4d;
const MAGIC_PCAPNG: u32 = 0x0a0d_0d0a;
/// A record longer than this means a corrupt file, not a packet.
const MAX_RECORD: u32 = 1 << 20;

/// The link types read, with what they mean.
pub const LINKTYPES: &str =
    "0 (BSD loopback), 1 (Ethernet), 101/228/229 (raw IP), 113 (Linux SLL), 276 (Linux SLL2), \
     252 (exported PDU: OCUDU's F1-U and N3 pcaps)";

/// The link layer of a pcap link type.
pub fn link_of(linktype: u32) -> Option<Link> {
    Some(match linktype {
        0 => Link::Null,
        1 => Link::Ethernet,
        101 | 228 | 229 => Link::RawIp,
        113 => Link::Sll,
        276 => Link::Sll2,
        252 => Link::ExportedPdu,
        _ => return None,
    })
}

/// One record's header.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Record {
    /// The capture time, ns since the epoch.
    pub t_ns: i64,
    /// The packet's length on the wire; the bytes read may be fewer.
    pub orig_len: u32,
}

/// Reads records from a classic pcap stream.
pub struct Reader<R> {
    r: R,
    swapped: bool,
    nanos: bool,
    pub link: Link,
    pub linktype: u32,
}

impl<R: Read> Reader<R> {
    /// Read the file header.
    pub fn new(mut r: R) -> io::Result<Self> {
        let mut h = [0u8; 24];
        r.read_exact(&mut h).map_err(|e| {
            if e.kind() == ErrorKind::UnexpectedEof {
                invalid("too short for a pcap file header")
            } else {
                e
            }
        })?;
        let raw = u32::from_le_bytes([h[0], h[1], h[2], h[3]]);
        let (swapped, nanos) = match raw {
            MAGIC_US => (false, false),
            MAGIC_NS => (false, true),
            _ if raw.swap_bytes() == MAGIC_US => (true, false),
            _ if raw.swap_bytes() == MAGIC_NS => (true, true),
            MAGIC_PCAPNG => {
                return Err(invalid(
                    "this is pcapng; convert it with `editcap -F pcap in.pcapng out.pcap`",
                ))
            }
            _ => return Err(invalid("not a pcap file (unknown magic number)")),
        };
        let word = |at: usize| {
            let v = u32::from_le_bytes([h[at], h[at + 1], h[at + 2], h[at + 3]]);
            if swapped {
                v.swap_bytes()
            } else {
                v
            }
        };
        // The low 16 bits are the link type; the high ones may say whether
        // frames end in an FCS, which the IP lengths make harmless.
        let linktype = word(20) & 0xffff;
        let link = link_of(linktype).ok_or_else(|| {
            invalid(&format!(
                "link type {linktype} is not supported; supported: {LINKTYPES}"
            ))
        })?;
        Ok(Self {
            r,
            swapped,
            nanos,
            link,
            linktype,
        })
    }

    /// Read the next record into `buf`. `Ok(None)` at the end of the file;
    /// an error of kind `UnexpectedEof` when the last record is cut short.
    pub fn next_into(&mut self, buf: &mut Vec<u8>) -> io::Result<Option<Record>> {
        let mut h = [0u8; 16];
        let mut got = 0;
        while got < h.len() {
            match self.r.read(&mut h[got..]) {
                Ok(0) if got == 0 => return Ok(None),
                Ok(0) => {
                    return Err(io::Error::new(
                        ErrorKind::UnexpectedEof,
                        "truncated record header",
                    ))
                }
                Ok(n) => got += n,
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) => return Err(e),
            }
        }
        let word = |at: usize| {
            let v = u32::from_le_bytes([h[at], h[at + 1], h[at + 2], h[at + 3]]);
            if self.swapped {
                v.swap_bytes()
            } else {
                v
            }
        };
        let (sec, frac, incl, orig) = (word(0), word(4), word(8), word(12));
        if incl > MAX_RECORD {
            return Err(invalid(&format!(
                "a record of {incl} bytes: the file is corrupt"
            )));
        }
        let frac_ns = if self.nanos {
            i64::from(frac)
        } else {
            i64::from(frac) * 1_000
        };
        buf.resize(incl as usize, 0);
        self.r.read_exact(buf).map_err(|e| {
            if e.kind() == ErrorKind::UnexpectedEof {
                io::Error::new(ErrorKind::UnexpectedEof, "truncated record")
            } else {
                e
            }
        })?;
        Ok(Some(Record {
            t_ns: i64::from(sec) * 1_000_000_000 + frac_ns,
            orig_len: orig,
        }))
    }
}

fn invalid(msg: &str) -> io::Error {
    io::Error::new(ErrorKind::InvalidData, msg.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(magic: u32, big_endian: bool, linktype: u32, records: &[(u32, u32, &[u8])]) -> Vec<u8> {
        let w = |v: u32| {
            if big_endian {
                v.to_be_bytes()
            } else {
                v.to_le_bytes()
            }
        };
        let h = |v: u16| {
            if big_endian {
                v.to_be_bytes()
            } else {
                v.to_le_bytes()
            }
        };
        let mut f = Vec::new();
        f.extend_from_slice(&w(magic));
        f.extend_from_slice(&h(2));
        f.extend_from_slice(&h(4));
        f.extend_from_slice(&w(0));
        f.extend_from_slice(&w(0));
        f.extend_from_slice(&w(65535));
        f.extend_from_slice(&w(linktype));
        for &(sec, frac, data) in records {
            f.extend_from_slice(&w(sec));
            f.extend_from_slice(&w(frac));
            f.extend_from_slice(&w(data.len() as u32));
            f.extend_from_slice(&w(data.len() as u32 + 10));
            f.extend_from_slice(data);
        }
        f
    }

    type Records = Vec<(Record, Vec<u8>)>;

    fn read_all(bytes: &[u8]) -> io::Result<(Link, Records)> {
        let mut r = Reader::new(bytes)?;
        let mut out = Vec::new();
        let mut buf = Vec::new();
        while let Some(rec) = r.next_into(&mut buf)? {
            out.push((rec, buf.clone()));
        }
        Ok((r.link, out))
    }

    #[test]
    fn both_byte_orders_and_both_resolutions() {
        for big in [false, true] {
            let (link, recs) =
                read_all(&file(MAGIC_US, big, 1, &[(10, 7, b"abc"), (11, 0, b"")])).unwrap();
            assert_eq!(link, Link::Ethernet);
            assert_eq!(recs.len(), 2);
            assert_eq!(
                recs[0].0,
                Record {
                    t_ns: 10_000_007_000,
                    orig_len: 13
                }
            );
            assert_eq!(recs[0].1, b"abc");
            assert_eq!(recs[1].1, b"");
            let (link, recs) = read_all(&file(MAGIC_NS, big, 101, &[(10, 7, b"x")])).unwrap();
            assert_eq!(link, Link::RawIp);
            assert_eq!(recs[0].0.t_ns, 10_000_000_007);
        }
    }

    #[test]
    fn every_supported_link_type() {
        for (lt, link) in [
            (0, Link::Null),
            (1, Link::Ethernet),
            (101, Link::RawIp),
            (228, Link::RawIp),
            (229, Link::RawIp),
            (113, Link::Sll),
            (276, Link::Sll2),
            (252, Link::ExportedPdu),
            // FCS information in the high bits.
            (0x1000_0001, Link::Ethernet),
        ] {
            assert_eq!(
                Reader::new(&file(MAGIC_US, false, lt, &[])[..])
                    .unwrap()
                    .link,
                link
            );
        }
        let e = Reader::new(&file(MAGIC_US, false, 147, &[])[..])
            .err()
            .unwrap();
        assert!(e.to_string().contains("link type 147"), "{e}");
    }

    #[test]
    fn pcapng_and_junk_are_refused() {
        let mut ng = vec![0x0a, 0x0d, 0x0d, 0x0a];
        ng.extend_from_slice(&[0; 28]);
        let e = Reader::new(&ng[..]).err().unwrap();
        assert!(e.to_string().contains("editcap"), "{e}");
        assert!(Reader::new(&[0u8; 24][..]).is_err());
        assert!(Reader::new(&[0xd4, 0xc3, 0xb2][..]).is_err());
    }

    #[test]
    fn a_truncated_last_record_is_an_unexpected_eof() {
        let full = file(MAGIC_US, false, 1, &[(1, 0, b"abcdef"), (2, 0, b"ghijkl")]);
        for cut in [full.len() - 3, full.len() - 6 - 5] {
            let mut r = Reader::new(&full[..cut]).unwrap();
            let mut buf = Vec::new();
            assert!(r.next_into(&mut buf).unwrap().is_some());
            let e = r.next_into(&mut buf).unwrap_err();
            assert_eq!(e.kind(), ErrorKind::UnexpectedEof);
        }
    }

    #[test]
    fn a_huge_record_is_corruption() {
        let mut f = file(MAGIC_US, false, 1, &[]);
        f.extend_from_slice(&1u32.to_le_bytes());
        f.extend_from_slice(&0u32.to_le_bytes());
        f.extend_from_slice(&u32::MAX.to_le_bytes());
        f.extend_from_slice(&u32::MAX.to_le_bytes());
        let mut r = Reader::new(&f[..]).unwrap();
        let e = r.next_into(&mut Vec::new()).unwrap_err();
        assert_eq!(e.kind(), ErrorKind::InvalidData);
    }
}
