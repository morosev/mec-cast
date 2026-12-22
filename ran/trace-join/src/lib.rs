//! Each packet's path through the RAN, from the rows every vantage point keeps.
//!
//! Three sources describe one packet:
//! - the packet taps (`ran/pkt-tap`): a row wherever the packet crossed an
//!   interface, with its fingerprint `fp`;
//! - the CU-UP's trace (`PDCP_UL`, `PDCP_DL`): when its PDCP took the SDU in
//!   and let it out, the same `fp`, and the PDCP COUNT;
//! - the DU's PDU rows (`ran-collector`'s `pdus.csv`): the transport blocks
//!   that carried it, keyed by DRB and PDCP SN.
//!
//! [`Joiner`] joins them: the taps and the CU-UP on `fp`, the CU-UP and the DU
//! on (direction, DRB, PDCP SN). The result is a [`Journey`] per packet, a
//! time at each [`Stage`] it was seen. Consecutive stages give the segments
//! of its delay; [`Frames`] adds the packets of one application frame up and
//! [`Windows`] gives each segment's percentiles per second.
//!
//! Rows may come in any order. Live, [`Joiner::poll`] lets a journey go once
//! nothing has been added to it for the settling time; offline,
//! [`Joiner::finish`] lets every journey go.

pub mod input;
pub mod live;
pub mod tbs;

use std::collections::HashMap;
use std::fmt::Write as _;

pub use ran_collector::pdus::PduSummary;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Dir {
    Up,
    Down,
}

impl Dir {
    pub fn name(self) -> &'static str {
        match self {
            Dir::Up => "uplink",
            Dir::Down => "downlink",
        }
    }
}

/// Where a packet was seen. The path's order depends on the direction: see [`path`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Stage {
    /// The sending application's own stamp (`send_ns`, from the TimingEnvelope
    /// or the RTP extension): the UE's clock uplink, the edge's downlink.
    App,
    /// The UE's tap: the modem interface, or `tun_srsue` locally.
    Ue,
    /// The DU: its first segment demultiplexed (uplink) or put in a TB (downlink).
    DuFirst,
    /// The DU: the segment that completed it, uplink only.
    DuDone,
    /// A tap on F1-U, at the DU or the CU host: the first sighting.
    F1u,
    /// The CU-UP's PDCP took it: from F1-U uplink, from N3 downlink.
    CuRx,
    /// The CU-UP's PDCP let it go: delivered uplink, to F1-U downlink.
    CuOut,
    /// A tap on N3 (GTP-U).
    N3,
    /// A tap on N6 or at the edge: the packet as it is, outside the tunnel.
    N6,
}

pub const STAGES: [Stage; 9] = [
    Stage::App,
    Stage::Ue,
    Stage::DuFirst,
    Stage::DuDone,
    Stage::F1u,
    Stage::CuRx,
    Stage::CuOut,
    Stage::N3,
    Stage::N6,
];

impl Stage {
    pub fn name(self) -> &'static str {
        match self {
            Stage::App => "app",
            Stage::Ue => "ue",
            Stage::DuFirst => "du_first",
            Stage::DuDone => "du_done",
            Stage::F1u => "f1u",
            Stage::CuRx => "cu_rx",
            Stage::CuOut => "cu_out",
            Stage::N3 => "n3",
            Stage::N6 => "n6",
        }
    }

    fn index(self) -> usize {
        self as usize
    }
}

/// The stages in the order a packet crosses them.
pub fn path(dir: Dir) -> &'static [Stage] {
    use Stage::*;
    match dir {
        Dir::Up => &[App, Ue, DuFirst, DuDone, F1u, CuRx, CuOut, N3, N6],
        Dir::Down => &[App, N6, N3, CuRx, CuOut, F1u, DuFirst, Ue],
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Encap {
    Ip,
    Gtpu,
    F1u,
}

/// The application frame a packet belongs to.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Frame {
    /// An RTPS sample (ROS 2 over Fast DDS): its writer GUID and writerSN.
    Rtps { writer: String, sn: u64 },
    /// A video frame: its RTP SSRC and timestamp.
    Rtp { ssrc: u32, ts: u32 },
}

impl Frame {
    /// An application's sample, not DDS's own: a builtin writer (entity kind
    /// 0xc0 set, the last GUID byte: discovery, liveliness) repeats its
    /// sequence numbers, so its samples are no frames.
    pub fn is_application(&self) -> bool {
        match self {
            Frame::Rtps { writer, .. } => writer
                .get(writer.len().saturating_sub(2)..)
                .and_then(|k| u8::from_str_radix(k, 16).ok())
                .is_none_or(|kind| kind & 0xc0 != 0xc0),
            Frame::Rtp { .. } => true,
        }
    }
}

impl std::fmt::Display for Frame {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Frame::Rtps { writer, sn } => write!(f, "rtps:{writer}:{sn}"),
            Frame::Rtp { ssrc, ts } => write!(f, "rtp:{ssrc:08x}:{ts}"),
        }
    }
}

/// One IP datagram's fragments share these: the later ones carry no frame keys.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Datagram {
    pub src: String,
    pub dst: String,
    pub proto: u8,
    pub ip_id: u32,
}

/// One row of a packet tap's `packets.csv`, as the joiner needs it.
#[derive(Clone, Debug)]
pub struct TapRow {
    pub t_ns: i64,
    pub site: String,
    /// `out` (true) or `in`; None when the tap could not tell.
    pub out: Option<bool>,
    pub encap: Encap,
    pub fp: Option<u64>,
    pub ip_len: u32,
    pub datagram: Option<Datagram>,
    /// Whether this is a datagram's first fragment (or not a fragment).
    pub first_fragment: bool,
    pub frame: Option<Frame>,
    pub env_seq: Option<u64>,
    pub send_ns: Option<i64>,
    /// F1-U only: the GTP-U TEID and the PDCP SN, which find a ciphered PDU's
    /// CU-UP record when there is no fingerprint.
    pub teid: Option<u32>,
    pub pdcp_sn: Option<u32>,
}

/// A `PDCP_UL` or `PDCP_DL` record of the CU-UP.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PdcpRow {
    pub dir: Dir,
    /// Delivered (uplink), sent to F1-U or discarded (downlink).
    pub t_ns: i64,
    /// From F1-U (uplink), from N3 (downlink).
    pub t_rx_ns: i64,
    pub drb: u8,
    pub sn_bits: u8,
    pub count: u32,
    pub sdu_len: u32,
    pub fp: Option<u64>,
    pub discarded: bool,
    /// Its F1-U TEID, from the CU-UP's bearer.
    pub teid: Option<u32>,
}

impl From<ran_collector::pdcp::PdcpRecord> for PdcpRow {
    fn from(r: ran_collector::pdcp::PdcpRecord) -> Self {
        PdcpRow {
            dir: if r.dir == 0 { Dir::Up } else { Dir::Down },
            t_ns: r.t_ns,
            t_rx_ns: r.t_rx_ns,
            drb: r.drb,
            sn_bits: r.sn_bits,
            count: r.count,
            sdu_len: r.sdu_len,
            fp: r.fp,
            discarded: r.discarded,
            teid: r.teid,
        }
    }
}

impl PdcpRow {
    pub fn sn(&self) -> u32 {
        self.count & ((1u32 << self.sn_bits.min(31)) - 1)
    }

    /// When the PDU was on F1-U: received from it (uplink), sent to it (downlink).
    fn t_f1u(&self) -> i64 {
        match self.dir {
            Dir::Up => self.t_rx_ns,
            Dir::Down => self.t_ns,
        }
    }
}

/// The PDCP SN a DU row's header gives, for a PDCP SN length.
fn sn_from_header(hdr: u32, bits: u8) -> Option<u32> {
    match bits {
        18 => Some(hdr & 0x3_ffff),
        12 => Some((hdr >> 8) & 0xfff),
        _ => None,
    }
}

/// One PDCP PDU to both the DU and the CU-UP: direction, F1-U TEID, PDCP SN
/// length and SN. Each UE's bearers count their own SNs and all may be DRB 1;
/// the TEID says whose it is, as neither side knows the other's UE numbers.
type SnKey = (Dir, u32, u8, u32);

/// Rows waiting for their partner, by key, each with its time. A key may hold
/// several: the SN wraps, and starts again with a new bearer.
type Waiting<T> = HashMap<SnKey, Vec<(T, i64)>>;

/// Take the row of `key` closest in time to `t`, if one is near enough.
fn take_closest<T>(waiting: &mut Waiting<T>, key: &SnKey, t: i64) -> Option<T> {
    let rows = waiting.get_mut(key)?;
    let (d, i) = rows
        .iter()
        .enumerate()
        .map(|(i, r)| ((r.1 - t).abs(), i))
        .min()?;
    if d > KEEP_NS {
        return None;
    }
    let row = rows.swap_remove(i).0;
    if rows.is_empty() {
        waiting.remove(key);
    }
    Some(row)
}

/// One packet's path: the time it was seen at each stage.
#[derive(Clone, Debug, Default)]
pub struct Journey {
    pub fp: u64,
    pub dir: Option<Dir>,
    pub t: [Option<i64>; 9],
    pub ip_len: u32,
    pub frame: Option<Frame>,
    pub env_seq: Option<u64>,
    /// The DU's row for its PDCP PDU.
    pub du: Option<PduSummary>,
    pub drb: Option<u8>,
    pub pdcp_sn: Option<u32>,
    /// Downlink: the CU-UP's discard timer removed it.
    pub discarded: bool,
    /// The newest time any source added to it, on the sources' own clock.
    pub updated: i64,
}

impl Journey {
    pub fn at(&self, s: Stage) -> Option<i64> {
        self.t[s.index()]
    }

    fn see(&mut self, s: Stage, t: i64) {
        let slot = &mut self.t[s.index()];
        *slot = Some(slot.map_or(t, |old| old.min(t)));
    }

    /// The delay between each pair of consecutive stages it was seen at.
    pub fn segments(&self) -> Vec<(Stage, Stage, i64)> {
        let Some(dir) = self.dir else {
            return Vec::new();
        };
        let seen: Vec<(Stage, i64)> = path(dir)
            .iter()
            .filter_map(|s| self.at(*s).map(|t| (*s, t)))
            .collect();
        seen.windows(2)
            .map(|w| (w[0].0, w[1].0, w[1].1 - w[0].1))
            .collect()
    }

    /// Where its path starts, for the windows: the UE uplink, N6 downlink,
    /// or the first stage seen.
    pub fn start(&self) -> Option<i64> {
        let dir = self.dir?;
        let anchor = if dir == Dir::Up { Stage::Ue } else { Stage::N6 };
        self.at(anchor)
            .or_else(|| path(dir).iter().find_map(|s| self.at(*s)))
    }
}

pub const JOURNEY_HEADER: &str = "fp,dir,frame,env_seq,ip_len,t_app,t_ue,t_du_first,t_du_done,\
t_f1u,t_cu_rx,t_cu_out,t_n3,t_n6,t_du_sched,t_du_ack,drb,pdcp_sn,rnti,tbs,prbs,harq_retx,\
rlc_retx,mcs_min,discarded,phy_decode_ns,ldpc_iters_max";

fn opt<T: std::fmt::Display>(v: Option<T>) -> String {
    v.map(|x| x.to_string()).unwrap_or_default()
}

impl Journey {
    pub fn csv(&self) -> String {
        let mut s = String::with_capacity(256);
        let _ = write!(
            s,
            "{:016x},{},{},{},{}",
            self.fp,
            self.dir.map_or("", Dir::name),
            opt(self.frame.as_ref()),
            opt(self.env_seq),
            self.ip_len
        );
        for t in self.t {
            let _ = write!(s, ",{}", opt(t));
        }
        let du = self.du.as_ref();
        let ack = du.filter(|d| d.dir == 1).and_then(|d| d.t_done_ns);
        let _ = write!(
            s,
            ",{},{},{},{},{},{},{},{},{},{},{},{},{}",
            opt(du.and_then(|d| d.t_sched_ns)),
            opt(ack),
            opt(self.drb),
            opt(self.pdcp_sn),
            opt(du.map(|d| d.rnti)),
            opt(du.map(|d| d.tbs)),
            opt(du.map(|d| d.prbs)),
            opt(du.map(|d| d.harq_retx)),
            opt(du.map(|d| d.rlc_retx)),
            opt(du.and_then(|d| d.mcs_min)),
            u8::from(self.discarded),
            opt(du.and_then(|d| d.phy_decode_ns)),
            opt(du.and_then(|d| d.ldpc_iters_max)),
        );
        s
    }
}

/// What the joiner made of its input.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct JoinStats {
    pub tap_rows: u64,
    /// Tap rows without a fingerprint: a ciphered F1-U PDU, a non-IP SDU.
    pub tap_no_fp: u64,
    /// Of those, F1-U rows that found their CU-UP record by TEID and PDCP SN.
    pub tap_by_teid: u64,
    pub pdcp_rows: u64,
    pub du_rows: u64,
    /// DU rows that found their CU-UP record.
    pub du_joined: u64,
    /// DU rows without an F1-U TEID, which cannot be joined.
    pub du_no_teid: u64,
    pub journeys: u64,
}

/// Joins the three sources, as their rows come.
pub struct Joiner {
    ue_site: String,
    settle_ns: i64,
    journeys: HashMap<u64, Journey>,
    /// A datagram's first fragment's frame, for its later fragments.
    datagrams: HashMap<Datagram, (Frame, Option<u64>, i64)>,
    /// CU-UP records waiting for their DU row, and DU rows waiting for theirs.
    pdcp_by_sn: Waiting<u64>,
    du_by_sn: Waiting<PduSummary>,
    /// CU-UP records by F1-U TEID and PDCP SN: (fingerprint, time on F1-U).
    /// Both directions may share a TEID (each end allocates its own).
    pdcp_by_teid: HashMap<(u32, u32), Vec<(u64, i64)>>,
    /// F1-U tap rows with no fingerprint, until their record can have come.
    tap_by_teid: Vec<TapRow>,
    now: i64,
    pub stats: JoinStats,
}

/// How long the indices keep a key that found no partner, and so how far
/// apart the DU's and the CU-UP's rows of one PDU may be.
const KEEP_NS: i64 = 10_000_000_000;
/// A ciphered F1-U row's record is the closest in time of its TEID and SN,
/// and no further than this: an SN repeats once it wraps.
const TEID_MATCH_NS: i64 = 1_000_000_000;

impl Joiner {
    /// `ue_site`: the UE tap's `TRACE_SITE`. `settle_ns`: how long a journey
    /// waits, after its newest row, before [`Joiner::poll`] lets it go.
    pub fn new(ue_site: &str, settle_ns: i64) -> Self {
        Joiner {
            ue_site: ue_site.to_string(),
            settle_ns,
            journeys: HashMap::new(),
            datagrams: HashMap::new(),
            pdcp_by_sn: HashMap::new(),
            du_by_sn: HashMap::new(),
            pdcp_by_teid: HashMap::new(),
            tap_by_teid: Vec::new(),
            now: i64::MIN,
            stats: JoinStats::default(),
        }
    }

    fn journey(&mut self, fp: u64, t: i64) -> &mut Journey {
        self.now = self.now.max(t);
        let j = self.journeys.entry(fp).or_insert_with(|| Journey {
            fp,
            ..Journey::default()
        });
        j.updated = j.updated.max(t);
        j
    }

    pub fn tap(&mut self, row: TapRow) {
        self.stats.tap_rows += 1;
        let Some(fp) = row.fp else {
            self.stats.tap_no_fp += 1;
            if row.encap == Encap::F1u && row.teid.is_some() && row.pdcp_sn.is_some() {
                self.now = self.now.max(row.t_ns);
                self.tap_by_teid.push(row);
            }
            return;
        };
        self.tap_fp(fp, row);
    }

    /// The parked F1-U rows whose match window has passed (all of them with
    /// `all`), joined to the closest record of their TEID and SN.
    fn resolve_teids(&mut self, all: bool) {
        let cut = self.now.saturating_sub(TEID_MATCH_NS);
        let (ready, wait): (Vec<TapRow>, Vec<TapRow>) = std::mem::take(&mut self.tap_by_teid)
            .into_iter()
            .partition(|r| all || r.t_ns < cut);
        self.tap_by_teid = wait;
        for row in ready {
            let key = (row.teid.unwrap_or(0), row.pdcp_sn.unwrap_or(0));
            let best = self.pdcp_by_teid.get(&key).and_then(|v| {
                v.iter()
                    .map(|&(fp, t)| ((t - row.t_ns).abs(), fp))
                    .filter(|&(d, _)| d <= TEID_MATCH_NS)
                    .min()
            });
            if let Some((_, fp)) = best {
                self.stats.tap_by_teid += 1;
                self.tap_fp(fp, row);
            }
        }
    }

    fn tap_fp(&mut self, fp: u64, row: TapRow) {
        let stage = if row.site == self.ue_site {
            Stage::Ue
        } else {
            match row.encap {
                Encap::F1u => Stage::F1u,
                Encap::Gtpu => Stage::N3,
                Encap::Ip => Stage::N6,
            }
        };
        // A later fragment takes its frame from its datagram's first.
        let frame = match (&row.frame, &row.datagram) {
            (Some(f), Some(d)) if row.first_fragment => {
                self.datagrams
                    .insert(d.clone(), (f.clone(), row.env_seq, row.t_ns));
                Some((f.clone(), row.env_seq))
            }
            (Some(f), _) => Some((f.clone(), row.env_seq)),
            (None, Some(d)) if !row.first_fragment => {
                self.datagrams.get(d).map(|(f, _, _)| (f.clone(), None))
            }
            _ => None,
        };
        let j = self.journey(fp, row.t_ns);
        j.see(stage, row.t_ns);
        if stage == Stage::Ue {
            if let Some(out) = row.out {
                j.dir = Some(if out { Dir::Up } else { Dir::Down });
            }
        }
        if let Some(t) = row.send_ns {
            j.see(Stage::App, t);
        }
        j.ip_len = j.ip_len.max(row.ip_len);
        if let Some((f, seq)) = frame {
            j.frame.get_or_insert(f);
            if seq.is_some() {
                j.env_seq = seq;
            }
        }
    }

    pub fn pdcp(&mut self, row: PdcpRow) {
        self.stats.pdcp_rows += 1;
        let sn = row.sn();
        let Some(fp) = row.fp else { return };
        if let Some(teid) = row.teid {
            self.pdcp_by_teid
                .entry((teid, sn))
                .or_default()
                .push((fp, row.t_f1u()));
        }
        let t = row.t_ns.max(row.t_rx_ns);
        let j = self.journey(fp, t);
        j.dir.get_or_insert(row.dir);
        j.drb = Some(row.drb);
        j.pdcp_sn = Some(sn);
        if row.discarded {
            j.discarded = true;
            if j.at(Stage::CuRx).is_none() {
                j.see(Stage::CuRx, row.t_rx_ns);
            }
            return;
        }
        j.see(Stage::CuRx, row.t_rx_ns);
        j.see(Stage::CuOut, row.t_ns);
        let Some(teid) = row.teid else { return };
        let key = (row.dir, teid, row.sn_bits, sn);
        match take_closest(&mut self.du_by_sn, &key, row.t_f1u()) {
            Some(du) => self.attach(fp, du),
            None => {
                let waiting = self.pdcp_by_sn.entry(key).or_default();
                waiting.push((fp, row.t_f1u()));
            }
        }
    }

    /// A DU row; only a complete PDU with its PDCP header and its bearer's TEID
    /// can be joined.
    pub fn du(&mut self, row: PduSummary) {
        self.stats.du_rows += 1;
        self.now = self.now.max(row.t_last_ns);
        let (Some(hdr), true) = (row.pdcp_hdr, row.complete) else {
            return;
        };
        let Some(teid) = row.teid else {
            self.stats.du_no_teid += 1;
            return;
        };
        // Its end nearer F1-U, as the CU-UP's row has.
        let (dir, t) = if row.dir == 0 {
            (Dir::Up, row.t_last_ns)
        } else {
            (Dir::Down, row.t_first_ns)
        };
        for bits in [18u8, 12] {
            let Some(sn) = sn_from_header(hdr, bits) else {
                continue;
            };
            let key = (dir, teid, bits, sn);
            if let Some(fp) = take_closest(&mut self.pdcp_by_sn, &key, t) {
                self.attach(fp, row);
                return;
            }
        }
        for bits in [18u8, 12] {
            if let Some(sn) = sn_from_header(hdr, bits) {
                let waiting = self.du_by_sn.entry((dir, teid, bits, sn)).or_default();
                waiting.push((row.clone(), t));
            }
        }
    }

    fn attach(&mut self, fp: u64, du: PduSummary) {
        self.stats.du_joined += 1;
        let t = du.t_done_ns.unwrap_or(du.t_last_ns);
        let j = self.journey(fp, t);
        j.see(Stage::DuFirst, du.t_first_ns);
        if du.dir == 0 {
            if let Some(done) = du.t_done_ns {
                j.see(Stage::DuDone, done);
            }
        }
        j.du = Some(du);
    }

    /// The journeys nothing has been added to for the settling time.
    pub fn poll(&mut self, out: &mut Vec<Journey>) {
        self.resolve_teids(false);
        let cut = self.now.saturating_sub(self.settle_ns);
        let done: Vec<u64> = self
            .journeys
            .iter()
            .filter(|(_, j)| j.updated < cut)
            .map(|(fp, _)| *fp)
            .collect();
        self.release(done, out);
        let keep = self.now.saturating_sub(KEEP_NS);
        self.datagrams.retain(|_, v| v.2 >= keep);
        self.pdcp_by_sn.retain(|_, v| {
            v.retain(|&(_, t)| t >= keep);
            !v.is_empty()
        });
        self.du_by_sn.retain(|_, v| {
            v.retain(|&(_, t)| t >= keep);
            !v.is_empty()
        });
        self.pdcp_by_teid.retain(|_, v| {
            v.retain(|&(_, t)| t >= keep);
            !v.is_empty()
        });
    }

    /// Every journey, as it stands.
    pub fn finish(&mut self, out: &mut Vec<Journey>) {
        self.resolve_teids(true);
        let all: Vec<u64> = self.journeys.keys().copied().collect();
        self.release(all, out);
    }

    fn release(&mut self, fps: Vec<u64>, out: &mut Vec<Journey>) {
        let mut rows: Vec<Journey> = fps
            .into_iter()
            .filter_map(|fp| self.journeys.remove(&fp))
            .collect();
        rows.sort_by_key(|j| j.start().unwrap_or(j.updated));
        self.stats.journeys += rows.len() as u64;
        out.extend(rows);
    }
}

/// The packets of one application frame, added up.
#[derive(Clone, Debug)]
pub struct FrameRow {
    pub frame: Frame,
    pub dir: Option<Dir>,
    pub env_seq: Option<u64>,
    pub packets: u32,
    /// Each stage's first and last sighting among its packets.
    pub first: [Option<i64>; 9],
    pub last: [Option<i64>; 9],
    /// Packets the DU's rows (and the CU-UP's) covered.
    pub with_du: u32,
    pub with_cu: u32,
    pub tbs: u32,
    pub prbs: u32,
    pub harq_retx: u32,
    pub rlc_retx: u32,
    updated: i64,
}

pub const FRAME_HEADER: &str = "frame,dir,env_seq,packets,with_cu,with_du,tbs,prbs,harq_retx,\
rlc_retx,first_app,first_ue,first_du_first,first_du_done,first_f1u,first_cu_rx,first_cu_out,\
first_n3,first_n6,last_app,last_ue,last_du_first,last_du_done,last_f1u,last_cu_rx,last_cu_out,\
last_n3,last_n6";

impl FrameRow {
    pub fn csv(&self) -> String {
        let mut s = format!(
            "{},{},{},{},{},{},{},{},{},{}",
            self.frame,
            self.dir.map_or("", Dir::name),
            opt(self.env_seq),
            self.packets,
            self.with_cu,
            self.with_du,
            self.tbs,
            self.prbs,
            self.harq_retx,
            self.rlc_retx
        );
        for t in self.first.iter().chain(self.last.iter()) {
            let _ = write!(s, ",{}", opt(*t));
        }
        s
    }
}

/// How long a frame stays open after its newest packet: longer than any
/// frame's spread.
pub const FRAME_GAP_NS: i64 = 1_000_000_000;

/// Adds journeys up by frame; a frame is let go once nothing joined it for
/// the settling time, on the clock journeys settle by (their newest row).
pub struct Frames {
    settle_ns: i64,
    open: HashMap<Frame, FrameRow>,
    now: i64,
}

impl Frames {
    pub fn new(settle_ns: i64) -> Self {
        Frames {
            settle_ns,
            open: HashMap::new(),
            now: i64::MIN,
        }
    }

    pub fn add(&mut self, j: &Journey) {
        let Some(frame) = j.frame.as_ref().filter(|f| f.is_application()) else {
            return;
        };
        // The clock the joiner lets journeys go by: a frame's slowest packet
        // is let go last, so the frame waits for it on that clock.
        let t = j.updated;
        self.now = self.now.max(t);
        let f = self.open.entry(frame.clone()).or_insert_with(|| FrameRow {
            frame: frame.clone(),
            dir: j.dir,
            env_seq: None,
            packets: 0,
            first: [None; 9],
            last: [None; 9],
            with_du: 0,
            with_cu: 0,
            tbs: 0,
            prbs: 0,
            harq_retx: 0,
            rlc_retx: 0,
            updated: t,
        });
        f.updated = f.updated.max(t);
        f.packets += 1;
        f.env_seq = f.env_seq.or(j.env_seq);
        f.dir = f.dir.or(j.dir);
        for (i, t) in j.t.iter().enumerate() {
            if let Some(t) = *t {
                f.first[i] = Some(f.first[i].map_or(t, |o| o.min(t)));
                f.last[i] = Some(f.last[i].map_or(t, |o| o.max(t)));
            }
        }
        if j.at(Stage::CuRx).is_some() {
            f.with_cu += 1;
        }
        if let Some(d) = &j.du {
            f.with_du += 1;
            f.tbs += d.tbs;
            f.prbs += d.prbs;
            f.harq_retx += d.harq_retx;
            f.rlc_retx += d.rlc_retx;
        }
    }

    pub fn poll(&mut self, out: &mut Vec<FrameRow>) {
        let cut = self.now.saturating_sub(self.settle_ns);
        self.release(|f| f.updated < cut, out);
    }

    pub fn finish(&mut self, out: &mut Vec<FrameRow>) {
        self.release(|_| true, out);
    }

    fn release(&mut self, go: impl Fn(&FrameRow) -> bool, out: &mut Vec<FrameRow>) {
        let keys: Vec<Frame> = self
            .open
            .iter()
            .filter(|(_, f)| go(f))
            .map(|(k, _)| k.clone())
            .collect();
        let mut rows: Vec<FrameRow> = keys.iter().filter_map(|k| self.open.remove(k)).collect();
        rows.sort_by_key(|f| f.first.iter().flatten().min().copied().unwrap_or(f.updated));
        out.extend(rows);
    }
}

/// One segment's delays over one window.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WindowRow {
    pub start_ns: i64,
    pub dir: Dir,
    pub from: Stage,
    pub to: Stage,
    pub n: u32,
    pub p50_ns: i64,
    pub p95_ns: i64,
    pub max_ns: i64,
}

pub const WINDOW_HEADER: &str = "start_ns,dir,segment,n,p50_ns,p95_ns,max_ns";

impl WindowRow {
    pub fn segment(&self) -> String {
        format!("{}-{}", self.from.name(), self.to.name())
    }

    pub fn csv(&self) -> String {
        format!(
            "{},{},{},{},{},{},{}",
            self.start_ns,
            self.dir.name(),
            self.segment(),
            self.n,
            self.p50_ns,
            self.p95_ns,
            self.max_ns
        )
    }
}

/// The value at quantile `q` of sorted values: the nearest rank, as the
/// telemetry crate's windows take it.
pub fn quantile(sorted: &[i64], q: f64) -> i64 {
    if sorted.is_empty() {
        return 0;
    }
    let rank = ((q * sorted.len() as f64).ceil() as usize).clamp(1, sorted.len());
    sorted[rank - 1]
}

type WindowKey = (i64, Dir, Stage, Stage);

/// Each segment's delays per window of `width_ns`, by where the journey started.
pub struct Windows {
    width_ns: i64,
    settle_ns: i64,
    open: HashMap<WindowKey, Vec<i64>>,
    now: i64,
}

impl Windows {
    pub fn new(width_ns: i64, settle_ns: i64) -> Self {
        Windows {
            width_ns,
            settle_ns,
            open: HashMap::new(),
            now: i64::MIN,
        }
    }

    pub fn add(&mut self, j: &Journey) {
        let (Some(dir), Some(start)) = (j.dir, j.start()) else {
            return;
        };
        self.now = self.now.max(start);
        let w = start.div_euclid(self.width_ns) * self.width_ns;
        for (from, to, d) in j.segments() {
            self.open.entry((w, dir, from, to)).or_default().push(d);
        }
    }

    /// The windows that ended more than the settling time ago.
    pub fn poll(&mut self, out: &mut Vec<WindowRow>) {
        // Before the first journey `now` is i64::MIN: nothing to let go.
        let cut = self
            .now
            .saturating_sub(self.settle_ns)
            .saturating_sub(self.width_ns);
        self.release(|w| w < cut, out);
    }

    pub fn finish(&mut self, out: &mut Vec<WindowRow>) {
        self.release(|_| true, out);
    }

    fn release(&mut self, go: impl Fn(i64) -> bool, out: &mut Vec<WindowRow>) {
        let keys: Vec<WindowKey> = self.open.keys().filter(|k| go(k.0)).copied().collect();
        let mut rows: Vec<WindowRow> = keys
            .into_iter()
            .filter_map(|k| {
                let mut v = self.open.remove(&k)?;
                v.sort_unstable();
                Some(WindowRow {
                    start_ns: k.0,
                    dir: k.1,
                    from: k.2,
                    to: k.3,
                    n: v.len() as u32,
                    p50_ns: quantile(&v, 0.5),
                    p95_ns: quantile(&v, 0.95),
                    max_ns: *v.last().unwrap_or(&0),
                })
            })
            .collect();
        rows.sort_by_key(|r| {
            let pos = |s: Stage| path(r.dir).iter().position(|x| *x == s).unwrap_or(99);
            (r.start_ns, r.dir, pos(r.from), pos(r.to))
        });
        out.extend(rows);
    }
}

#[cfg(test)]
mod tests;
