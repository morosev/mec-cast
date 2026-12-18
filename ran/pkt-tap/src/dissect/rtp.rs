//! RTP (RFC 3550) with RFC 8285 header extensions, and the libwebrtc fork's
//! send-timestamp extension (`http://www.mec-cast.org/experiments/rtp-hdrext/send-timestamp-ns`):
//! 16 bytes, `capture_ns` then `send_ns`, big-endian, CLOCK_REALTIME.
//!
//! A UDP payload is taken as RTP only with version 2, a payload type outside
//! RTCP's range (RFC 5761), and an RFC 8285 extension block that fits. Every
//! WebRTC packet carries one (transport-wide CC), and random bytes almost
//! never do. SRTP leaves the header and its extensions in clear; with cryptex
//! (RFC 9335) the extensions are encrypted, so only the fixed header is read.

use super::{be16, be32, be64};

const ONE_BYTE: u16 = 0xbede;
const CRYPTEX_ONE_BYTE: u16 = 0xc0de;
const CRYPTEX_TWO_BYTE: u16 = 0xc2de;
const SEND_TIMES_LEN: usize = 16;

/// The keys of one RTP packet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rtp {
    pub ssrc: u32,
    pub seq: u16,
    /// The RTP timestamp: one per video frame.
    pub ts: u32,
    pub marker: bool,
    pub capture_ns: Option<i64>,
    pub send_ns: Option<i64>,
}

/// Parse RTP at the start of a UDP payload; `ext_id` is the negotiated ID of
/// the send-timestamp extension.
pub fn parse(b: &[u8], ext_id: u8) -> Option<Rtp> {
    let b0 = *b.first()?;
    let b1 = *b.get(1)?;
    if b0 >> 6 != 2 || (64..=95).contains(&(b1 & 0x7f)) || b0 & 0x10 == 0 {
        return None;
    }
    let at = 12 + 4 * usize::from(b0 & 0x0f);
    let profile = be16(b, at)?;
    let len = usize::from(be16(b, at + 2)?) * 4;
    let ext = b.get(at + 4..at + 4 + len)?;
    let two_byte = profile & 0xfff0 == 0x1000;
    if profile != ONE_BYTE
        && !two_byte
        && profile != CRYPTEX_ONE_BYTE
        && profile != CRYPTEX_TWO_BYTE
    {
        return None;
    }
    let times = match profile {
        ONE_BYTE => find(ext, ext_id, false),
        _ if two_byte => find(ext, ext_id, true),
        _ => None,
    };
    Some(Rtp {
        ssrc: be32(b, 8)?,
        seq: be16(b, 2)?,
        ts: be32(b, 4)?,
        marker: b1 & 0x80 != 0,
        capture_ns: times.map(|t| t.0),
        send_ns: times.map(|t| t.1),
    })
}

/// The 16-byte element with ID `id`, as `(capture_ns, send_ns)`.
fn find(ext: &[u8], id: u8, two_byte: bool) -> Option<(i64, i64)> {
    let mut i = 0;
    while i < ext.len() {
        let (eid, len, hdr) = if two_byte {
            match ext[i] {
                0 => {
                    i += 1; // padding
                    continue;
                }
                eid => (eid, usize::from(*ext.get(i + 1)?), 2),
            }
        } else {
            match ext[i] {
                0 => {
                    i += 1; // padding
                    continue;
                }
                byte if byte >> 4 == 15 => return None, // stop processing
                byte => (byte >> 4, usize::from(byte & 0x0f) + 1, 1),
            }
        };
        let data = ext.get(i + hdr..i + hdr + len)?;
        if eid == id && len == SEND_TIMES_LEN {
            return Some((be64(data, 0)? as i64, be64(data, 8)? as i64));
        }
        i += hdr + len;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rtp(profile: u16, ext: &[u8]) -> Vec<u8> {
        let mut p = vec![0x90, 0xe0, 0x12, 0x34, 0, 0, 0, 9, 0xaa, 0xbb, 0xcc, 0xdd];
        p.extend_from_slice(&profile.to_be_bytes());
        p.extend_from_slice(&((ext.len() / 4) as u16).to_be_bytes());
        p.extend_from_slice(ext);
        p
    }

    #[test]
    fn one_byte_form_with_padding_finds_the_stamps() {
        let mut ext = vec![0x31, 0x00, 0x2a, 0x00, 0xcf];
        ext.extend_from_slice(&7u64.to_be_bytes());
        ext.extend_from_slice(&9u64.to_be_bytes());
        while ext.len() % 4 != 0 {
            ext.push(0);
        }
        let r = parse(&rtp(ONE_BYTE, &ext), 12).unwrap();
        assert_eq!(
            (r.ssrc, r.seq, r.ts, r.marker),
            (0xaabbccdd, 0x1234, 9, true)
        );
        assert_eq!((r.capture_ns, r.send_ns), (Some(7), Some(9)));
        assert_eq!(parse(&rtp(ONE_BYTE, &ext), 5).unwrap().send_ns, None);
    }

    #[test]
    fn two_byte_form_finds_the_stamps() {
        let mut ext = vec![0x00, 20, 16];
        ext.extend_from_slice(&1u64.to_be_bytes());
        ext.extend_from_slice(&2u64.to_be_bytes());
        ext.push(0);
        let r = parse(&rtp(0x1000, &ext), 20).unwrap();
        assert_eq!(r.send_ns, Some(2));
    }

    #[test]
    fn rtcp_and_extensionless_payloads_are_not_rtp() {
        let mut sr = rtp(ONE_BYTE, &[0; 4]);
        sr[1] = 200; // RTCP sender report
        assert!(parse(&sr, 12).is_none());
        let mut plain = rtp(ONE_BYTE, &[0; 4]);
        plain[0] = 0x80; // no X bit
        assert!(parse(&plain, 12).is_none());
        assert!(parse(&rtp(0xabac, &[0; 4]), 12).is_none());
    }
}
