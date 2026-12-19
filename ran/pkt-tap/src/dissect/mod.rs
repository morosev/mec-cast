//! Packet dissection: link layer → IP → UDP/TCP → GTP-U, RTPS or RTP.
//!
//! [`dissect`] turns one captured frame into a [`Packet`]: the outermost IP
//! header on the link, the *traced* packet (the innermost IP packet visible:
//! the inner packet of GTP-U, or the SDU of a null-ciphered F1-U PDCP PDU), its
//! fingerprint, and the keys that map it to a frame. Nothing allocates, every
//! read is bounds-checked, and a truncated capture yields whatever its bytes
//! still hold.

pub mod exported_pdu;
pub mod gtpu;
pub mod ip;
pub mod link;
pub mod rtp;
pub mod rtps;

pub use ip::IpInfo;
pub use rtp::Rtp;
pub use rtps::Rtps;

use crate::fingerprint;

/// How a captured frame begins.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Link {
    /// Ethernet II, with any 802.1Q / 802.1ad tags.
    Ethernet,
    /// The IP header itself: tun, wwan, rmnet; pcap link types 101, 228, 229.
    RawIp,
    /// Linux cooked capture v1 (pcap link type 113).
    Sll,
    /// Linux cooked capture v2 (pcap link type 276).
    Sll2,
    /// BSD loopback: a 4-byte address family (pcap link type 0).
    Null,
    /// Wireshark's exported PDU (pcap link type 252): OCUDU's F1-U and N3
    /// pcaps, GTP-U with no IP or UDP header. See [`exported_pdu`].
    ExportedPdu,
}

/// Which way a packet crossed the interface.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Dir {
    /// A pcap whose link type does not record it.
    #[default]
    Unknown,
    In,
    Out,
}

impl Dir {
    pub fn as_str(self) -> &'static str {
        match self {
            Dir::Unknown => "",
            Dir::In => "in",
            Dir::Out => "out",
        }
    }
}

/// What the decoder cannot learn from the packet itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DecodeCfg {
    /// PDCP SN length on F1-U, 12 or 18 bits (`TRACE_PDCP_SN_BITS`).
    pub pdcp_sn_bits: u8,
    /// The RTP header extension ID of the send-timestamp extension
    /// (`TRACE_RTP_EXT_ID`), as negotiated in SDP; libwebrtc picks 12.
    pub rtp_ext_id: u8,
}

impl Default for DecodeCfg {
    fn default() -> Self {
        Self {
            pdcp_sn_bits: 18,
            rtp_ext_id: 12,
        }
    }
}

/// How the traced packet was carried.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Encap {
    /// GTP-U carrying IP: N3 (or N9, S1-U).
    Gtpu,
    /// GTP-U carrying PDCP: F1-U.
    F1u,
}

impl Encap {
    pub fn as_str(self) -> &'static str {
        match self {
            Encap::Gtpu => "gtpu",
            Encap::F1u => "f1u",
        }
    }
}

/// Why a frame produced no packet.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Skip {
    /// Not IPv4 or IPv6 (ARP, LLDP, an unknown link type).
    NotIp,
    /// IPv4 or IPv6 whose header is broken or cut short.
    BadIp,
}

/// One dissected frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Packet {
    /// The direction the link header records (SLL, SLL2), if any.
    pub link_dir: Dir,
    /// The outermost IP header on this link.
    pub outer: IpInfo,
    /// The innermost visible IP packet; `outer` when nothing is decapsulated.
    pub traced: IpInfo,
    /// The fingerprint of the traced packet. For an encapsulated packet it is
    /// always the inner packet's, so `None` when no inner packet is visible.
    pub fp: Option<u64>,
    pub encap: Option<Encap>,
    pub teid: Option<u32>,
    pub pdcp_sn: Option<u32>,
    pub rtps: Option<Rtps>,
    pub rtp: Option<Rtp>,
}

impl Packet {
    /// The sender's own send stamp, from the RTP extension or the RTPS
    /// sample's TimingEnvelope.
    pub fn send_ns(&self) -> Option<i64> {
        self.rtp
            .and_then(|r| r.send_ns)
            .or_else(|| self.rtps.and_then(|r| r.send_ns))
    }
}

/// Dissect one frame. `t_ns` is its capture time, which bounds what an
/// RTPS TimingEnvelope may plausibly hold.
pub fn dissect(link: Link, frame: &[u8], t_ns: i64, cfg: &DecodeCfg) -> Result<Packet, Skip> {
    if link == Link::ExportedPdu {
        let pdu = exported_pdu::gtp(frame).ok_or(Skip::NotIp)?;
        let g = gtpu::parse(pdu.gtp).ok_or(Skip::NotIp)?;
        let mut pkt = Packet::new(Dir::Unknown, pdu.outer);
        decapsulate(&g, &mut pkt, t_ns, cfg);
        return Ok(pkt);
    }
    let (bytes, link_dir) = link::network(link, frame)?;
    let outer = ip::parse(bytes)?;
    let mut pkt = Packet::new(link_dir, outer.info);

    if let Some(udp) = outer.udp() {
        if udp.sport == gtpu::PORT || udp.dport == gtpu::PORT {
            if let Some(g) = gtpu::parse(udp.payload) {
                decapsulate(&g, &mut pkt, t_ns, cfg);
                return Ok(pkt);
            }
        }
    }

    pkt.fp = fingerprint::fingerprint(bytes);
    app(&outer, &mut pkt, t_ns, cfg);
    Ok(pkt)
}

impl Packet {
    fn new(link_dir: Dir, outer: IpInfo) -> Self {
        Self {
            link_dir,
            outer,
            traced: outer,
            fp: None,
            encap: None,
            teid: None,
            pdcp_sn: None,
            rtps: None,
            rtp: None,
        }
    }
}

/// The GTP-U keys, and the inner packet when one is visible.
fn decapsulate(g: &gtpu::Gtpu<'_>, pkt: &mut Packet, t_ns: i64, cfg: &DecodeCfg) {
    pkt.encap = Some(Encap::Gtpu);
    pkt.teid = Some(g.teid);
    let inner_bytes = match gtpu::inner(g, cfg.pdcp_sn_bits) {
        gtpu::Inner::None => None,
        gtpu::Inner::Ip(b) => Some(b),
        gtpu::Inner::Pdcp { sn, ip } => {
            pkt.encap = Some(Encap::F1u);
            pkt.pdcp_sn = sn;
            ip
        }
    };
    if let Some(b) = inner_bytes {
        if let Ok(inner) = ip::parse(b) {
            pkt.traced = inner.info;
            pkt.fp = fingerprint::fingerprint(b);
            app(&inner, pkt, t_ns, cfg);
        }
    }
}

/// The application keys a UDP payload carries: RTPS first (it has a magic),
/// then RTP.
fn app(view: &ip::IpView<'_>, pkt: &mut Packet, t_ns: i64, cfg: &DecodeCfg) {
    if let Some(udp) = view.udp() {
        pkt.rtps = rtps::parse(udp.payload, t_ns);
        if pkt.rtps.is_none() {
            pkt.rtp = rtp::parse(udp.payload, cfg.rtp_ext_id);
        }
    }
}

// Bounds-checked readers shared by the dissectors.

pub(crate) fn be16(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes(b.get(at..at + 2)?.try_into().ok()?))
}

pub(crate) fn be32(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

pub(crate) fn be64(b: &[u8], at: usize) -> Option<u64> {
    Some(u64::from_be_bytes(b.get(at..at + 8)?.try_into().ok()?))
}

/// 16 bits in the given byte order (`le` true: little-endian).
pub(crate) fn rd16(b: &[u8], at: usize, le: bool) -> Option<u16> {
    let raw: [u8; 2] = b.get(at..at + 2)?.try_into().ok()?;
    Some(if le {
        u16::from_le_bytes(raw)
    } else {
        u16::from_be_bytes(raw)
    })
}

pub(crate) fn rd32(b: &[u8], at: usize, le: bool) -> Option<u32> {
    let raw: [u8; 4] = b.get(at..at + 4)?.try_into().ok()?;
    Some(if le {
        u32::from_le_bytes(raw)
    } else {
        u32::from_be_bytes(raw)
    })
}

pub(crate) fn rd64(b: &[u8], at: usize, le: bool) -> Option<u64> {
    let raw: [u8; 8] = b.get(at..at + 8)?.try_into().ok()?;
    Some(if le {
        u64::from_le_bytes(raw)
    } else {
        u64::from_be_bytes(raw)
    })
}
