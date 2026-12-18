//! The packet fingerprint, v1: `ran/trace/fingerprint.md`.
//!
//! A 64-bit FNV-1a hash of the IP header fields that no hop changes, plus the
//! first 16 bytes of the IP payload with the UDP checksum read as zero. Every
//! tap, the CU-UP (C++) and the Python tools (`ran/trace/fingerprint.py`)
//! compute the same value for the same packet; `ran/trace/fingerprint_vectors.json`
//! holds them together.

/// FNV-1a 64 offset basis.
pub const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
/// FNV-1a 64 prime.
pub const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;
/// Payload bytes hashed after the header fields.
pub const PAYLOAD_BYTES: usize = 16;
/// The longest input: the IPv6 fields (40 bytes) plus 16 payload bytes.
pub const MAX_INPUT: usize = 40 + PAYLOAD_BYTES;

const UDP: u8 = 17;

/// FNV-1a, 64-bit: xor each byte in, then multiply, modulo 2^64.
pub fn fnv1a64(data: &[u8]) -> u64 {
    let mut h = FNV_OFFSET;
    for &b in data {
        h ^= u64::from(b);
        h = h.wrapping_mul(FNV_PRIME);
    }
    h
}

/// The byte string a fingerprint hashes. Fixed size, no allocation.
#[derive(Clone, Copy)]
pub struct Input {
    buf: [u8; MAX_INPUT],
    len: usize,
}

impl Input {
    fn new() -> Self {
        Self {
            buf: [0; MAX_INPUT],
            len: 0,
        }
    }

    fn push(&mut self, bytes: &[u8]) {
        self.buf[self.len..self.len + bytes.len()].copy_from_slice(bytes);
        self.len += bytes.len();
    }

    /// Append the payload prefix, zeroing the UDP checksum (bytes 6-7) when
    /// the payload starts with a UDP header and the prefix holds all of it.
    fn push_head(&mut self, head: &[u8], udp_first: bool) {
        let at = self.len;
        self.push(head);
        if udp_first && head.len() >= 8 {
            self.buf[at + 6] = 0;
            self.buf[at + 7] = 0;
        }
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.buf[..self.len]
    }
}

impl std::fmt::Debug for Input {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        for b in self.as_bytes() {
            write!(f, "{b:02x}")?;
        }
        Ok(())
    }
}

/// The fingerprint input for the IP packet at the start of `ip`, or `None`
/// when it cannot be computed: not IPv4 or IPv6, a broken header, or fewer
/// captured bytes than the header plus the hashed payload. Lengths come from
/// the header, so link padding after the packet is ignored and a truncated
/// capture still works as long as the first 16 payload bytes are there.
pub fn input(ip: &[u8]) -> Option<Input> {
    let version = ip.first()? >> 4;
    let mut out = Input::new();
    match version {
        4 => {
            if ip.len() < 20 {
                return None;
            }
            let ihl = usize::from(ip[0] & 0x0f) * 4;
            let total = usize::from(u16::from_be_bytes([ip[2], ip[3]]));
            if ihl < 20 || total < ihl || ip.len() < ihl {
                return None;
            }
            let p = PAYLOAD_BYTES.min(total - ihl);
            let head = ip.get(ihl..ihl + p)?;
            let offset = u16::from_be_bytes([ip[6], ip[7]]) & 0x1fff;
            out.push(&[4]);
            out.push(&ip[12..16]); // source
            out.push(&ip[16..20]); // destination
            out.push(&ip[9..10]); // protocol
            out.push(&ip[4..6]); // identification
            out.push(&ip[6..8]); // flags and fragment offset
            out.push(&ip[2..4]); // total length
            out.push_head(head, ip[9] == UDP && offset == 0);
            Some(out)
        }
        6 => {
            if ip.len() < 40 {
                return None;
            }
            let payload_len = usize::from(u16::from_be_bytes([ip[4], ip[5]]));
            let p = PAYLOAD_BYTES.min(payload_len);
            let head = ip.get(40..40 + p)?;
            let flow = u32::from_be_bytes([0, ip[1], ip[2], ip[3]]) & 0x000f_ffff;
            out.push(&[6]);
            out.push(&ip[8..24]); // source
            out.push(&ip[24..40]); // destination
            out.push(&ip[6..7]); // next header
            out.push(&ip[4..6]); // payload length
            out.push(&flow.to_be_bytes()); // flow label
            out.push_head(head, ip[6] == UDP);
            Some(out)
        }
        _ => None,
    }
}

/// The fingerprint of the IP packet at the start of `ip`.
pub fn fingerprint(ip: &[u8]) -> Option<u64> {
    input(ip).map(|i| fnv1a64(i.as_bytes()))
}

/// The text form: 16 lowercase hex digits.
pub fn to_hex(fp: u64) -> String {
    format!("{fp:016x}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fnv1a64_matches_the_published_values() {
        assert_eq!(fnv1a64(b""), 0xcbf2_9ce4_8422_2325);
        assert_eq!(fnv1a64(b"a"), 0xaf63_dc4c_8601_ec8c);
        assert_eq!(fnv1a64(b"foobar"), 0x8594_4171_f739_67e8);
    }

    #[test]
    fn nothing_is_computed_from_too_little() {
        assert!(fingerprint(&[]).is_none());
        assert!(fingerprint(&[0x45, 0, 0, 20]).is_none());
        // A header claiming fewer bytes than its own length.
        let mut h = [0u8; 20];
        h[0] = 0x45;
        h[3] = 19;
        assert!(fingerprint(&h).is_none());
    }

    #[test]
    fn a_header_only_packet_hashes_the_fields_alone() {
        let mut h = [0u8; 20];
        h[0] = 0x45;
        h[3] = 20; // total length 20: no payload
        h[9] = 17;
        let i = input(&h).unwrap();
        assert_eq!(i.as_bytes().len(), 16);
    }
}
