//! RTPS (DDS-RTPS 2.x): the sample a datagram carries, and its TimingEnvelope.
//!
//! The first `DATA` or `DATA_FRAG` submessage of a message gives the writer
//! GUID and writerSN, which with the edge's records identify the frame. A
//! sample's first bytes are its CDR encapsulation and then, for both mec-cast
//! cloud messages, the TimingEnvelope (`ros2/src/mec_cast_msgs/msg`); its
//! `seq` maps writerSN to the frame directly, and its `send_ns` is the
//! application's send stamp. Only the first fragment of a sample holds them.

use super::{rd16, rd32, rd64};

const MAGIC: &[u8; 4] = b"RTPS";
const HEADER_LEN: usize = 20;
const PAD: u8 = 0x01;
const INFO_TS: u8 = 0x09;
const INFO_SRC: u8 = 0x0c;
const DATA: u8 = 0x15;
const DATA_FRAG: u8 = 0x16;
const PID_SENTINEL: u16 = 0x0001;
const MAX_SUBMESSAGES: usize = 64;
const MAX_PARAMETERS: usize = 64;
const DAY_NS: i128 = 86_400 * 1_000_000_000;

/// One RTPS sample (or fragment of one) a datagram carries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rtps {
    /// GUID prefix (12 bytes) and writer entity ID (4 bytes).
    pub writer: [u8; 16],
    pub sn: i64,
    /// `fragmentStartingNum` of a DATA_FRAG; `None` for DATA.
    pub frag: Option<u32>,
    /// `sampleSize` of a DATA_FRAG; for DATA, the serialized payload length
    /// when the submessage states its length.
    pub size: Option<u32>,
    /// `TimingEnvelope.seq`, from a sample's first bytes.
    pub env_seq: Option<u64>,
    /// `TimingEnvelope.send_ns`, from the same.
    pub send_ns: Option<i64>,
}

/// The first DATA or DATA_FRAG of the RTPS message at the start of `b`.
pub fn parse(b: &[u8], t_ns: i64) -> Option<Rtps> {
    if b.len() < HEADER_LEN || &b[..4] != MAGIC {
        return None;
    }
    let mut prefix: [u8; 12] = b[8..20].try_into().ok()?;
    let mut at = HEADER_LEN;
    for _ in 0..MAX_SUBMESSAGES {
        if at + 4 > b.len() {
            return None;
        }
        let id = b[at];
        let flags = b[at + 1];
        let le = flags & 0x01 != 0;
        let octets = usize::from(rd16(b, at + 2, le)?);
        let body = at + 4;
        // Zero means "to the end of the message", except for PAD and INFO_TS,
        // where it means empty.
        let to_end = octets == 0 && id != PAD && id != INFO_TS;
        let declared_end = (!to_end).then_some(body + octets);
        let end = declared_end.map_or(b.len(), |e| e.min(b.len()));
        match id {
            INFO_SRC if end >= body + 20 => {
                prefix.copy_from_slice(&b[body + 8..body + 20]);
            }
            DATA => return data(b, body, end, declared_end, flags, le, prefix, t_ns),
            DATA_FRAG => return data_frag(b, body, end, flags, le, prefix, t_ns),
            _ => {}
        }
        if to_end {
            return None;
        }
        at = body + octets;
    }
    None
}

/// The fields DATA and DATA_FRAG share: extraFlags(2), octetsToInlineQos(2),
/// readerId(4), writerId(4), writerSN(8).
fn common(b: &[u8], body: usize, le: bool, prefix: [u8; 12]) -> Option<([u8; 16], i64, usize)> {
    let to_qos = usize::from(rd16(b, body + 2, le)?);
    let mut writer = [0u8; 16];
    writer[..12].copy_from_slice(&prefix);
    writer[12..].copy_from_slice(b.get(body + 8..body + 12)?);
    let high = rd32(b, body + 12, le)? as i32;
    let low = rd32(b, body + 16, le)?;
    let sn = (i64::from(high) << 32) | i64::from(low);
    // Inline QoS, or the payload, starts octetsToInlineQos after that field.
    Some((writer, sn, body + 4 + to_qos))
}

#[allow(clippy::too_many_arguments)]
fn data(
    b: &[u8],
    body: usize,
    end: usize,
    declared_end: Option<usize>,
    flags: u8,
    le: bool,
    prefix: [u8; 12],
    t_ns: i64,
) -> Option<Rtps> {
    let (writer, sn, qos_at) = common(b, body, le, prefix)?;
    let (has_qos, has_data, has_key) = (flags & 0x02 != 0, flags & 0x04 != 0, flags & 0x08 != 0);
    let start = payload_start(b, qos_at, end, has_qos, le);
    let (size, env) = match start {
        Some(s) if has_data || has_key => (
            declared_end
                .and_then(|e| e.checked_sub(s))
                .map(|n| n as u32),
            if has_data {
                envelope(&b[s..end], t_ns)
            } else {
                None
            },
        ),
        _ => (None, None),
    };
    Some(Rtps {
        writer,
        sn,
        frag: None,
        size,
        env_seq: env.map(|e| e.0),
        send_ns: env.map(|e| e.1),
    })
}

fn data_frag(
    b: &[u8],
    body: usize,
    end: usize,
    flags: u8,
    le: bool,
    prefix: [u8; 12],
    t_ns: i64,
) -> Option<Rtps> {
    let (writer, sn, qos_at) = common(b, body, le, prefix)?;
    // fragmentStartingNum(4), fragmentsInSubmessage(2), fragmentSize(2), sampleSize(4)
    let frag = rd32(b, body + 20, le)?;
    let size = rd32(b, body + 28, le)?;
    let env = if frag == 1 {
        payload_start(b, qos_at, end, flags & 0x02 != 0, le)
            .and_then(|s| envelope(&b[s..end], t_ns))
    } else {
        None
    };
    Some(Rtps {
        writer,
        sn,
        frag: Some(frag),
        size: Some(size),
        env_seq: env.map(|e| e.0),
        send_ns: env.map(|e| e.1),
    })
}

/// Where the serialized payload starts: after the inline QoS parameter list
/// when there is one.
fn payload_start(b: &[u8], mut at: usize, end: usize, has_qos: bool, le: bool) -> Option<usize> {
    if at > end {
        return None;
    }
    if !has_qos {
        return Some(at);
    }
    for _ in 0..MAX_PARAMETERS {
        let pid = rd16(b, at, le)?;
        let len = usize::from(rd16(b, at + 2, le)?);
        at += 4;
        if pid == PID_SENTINEL {
            return (at <= end).then_some(at);
        }
        at += len;
        if at > end {
            return None;
        }
    }
    None
}

/// `(seq, send_ns)` from a serialized sample that starts with a TimingEnvelope.
///
/// The topic is not on the wire, so the bytes have to look like one: CDR
/// encapsulation (little- or big-endian), a known modality, `send_ns` within a
/// day of the capture time, and `capture_ns` (0 when unstamped) not after it.
/// Random bytes pass all of that about once in 10^7.
fn envelope(p: &[u8], t_ns: i64) -> Option<(u64, i64)> {
    // Encapsulation header(4), then the envelope: capture_ns, send_ns, recv_ns,
    // process_done_ns (i64), seq (u64), modality (u8), trace_id (16 bytes).
    let le = match p.get(..2)? {
        [0x00, 0x01] => true,
        [0x00, 0x00] => false,
        _ => return None,
    };
    let modality = *p.get(4 + 40)?;
    let capture = rd64(p, 4, le)? as i64;
    let send = rd64(p, 4 + 8, le)? as i64;
    let seq = rd64(p, 4 + 32, le)?;
    let plausible = modality <= 3
        && send > 0
        && (0..=send).contains(&capture)
        && (i128::from(send) - i128::from(t_ns)).abs() <= DAY_NS;
    plausible.then_some((seq, send))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn not_rtps() {
        assert!(parse(b"RTPX\x02\x03\x01\x0f000000000000", 0).is_none());
        assert!(parse(b"RTPS", 0).is_none());
    }

    #[test]
    fn a_message_without_data_has_no_sample() {
        let mut m = b"RTPS\x02\x03\x01\x0f".to_vec();
        m.extend_from_slice(&[7; 12]);
        // HEARTBEAT, little-endian, 28 bytes of body.
        m.extend_from_slice(&[0x07, 0x01, 28, 0]);
        m.extend_from_slice(&[0; 28]);
        assert!(parse(&m, 0).is_none());
    }

    #[test]
    fn an_implausible_envelope_is_ignored() {
        let t = 1_797_465_600_000_000_000i64;
        let mut p = vec![0x00, 0x01, 0, 0];
        for v in [t - 10, t, 0, 0] {
            p.extend_from_slice(&v.to_le_bytes());
        }
        p.extend_from_slice(&5u64.to_le_bytes());
        p.push(0);
        p.extend_from_slice(&[0; 16]);
        assert_eq!(envelope(&p, t), Some((5, t)));
        assert_eq!(envelope(&p, t + 2 * 86_400 * 1_000_000_000), None); // two days off
        p[4 + 40] = 9; // modality
        assert_eq!(envelope(&p, t), None);
        p[4 + 40] = 0;
        p[1] = 0x03; // PL_CDR_LE: a discovery payload
        assert_eq!(envelope(&p, t), None);
    }
}
