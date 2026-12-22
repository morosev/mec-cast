//! One row per PDCP PDU through the DU: the RLC reassembly of the trace's
//! `MAC_SDU` records, with the transport blocks that carried each PDU.
//!
//! A packet crosses the DU as one PDCP PDU, which RLC may cut into segments
//! carried by several transport blocks. [`Reassembler`] reads the segments'
//! RLC headers from each `MAC_SDU`'s `snap` (the bearer's RLC mode and SN
//! length come from `DU_BEARER`), puts each PDU back together by SN and
//! segment offset, and attaches its TBs: their grants, HARQ retransmissions
//! and outcome (`CRC` uplink, `HARQ_ACK` downlink). The row's `pdcp_hdr` is
//! the PDU's first three bytes, the PDCP header: with the CU-UP's `sn_bits`
//! it gives the SN that joins the row to `PDCP_UL` or `PDCP_DL`, and through
//! them to the packet's fingerprint. Each UE counts its own SNs, so the row
//! also has its bearer's F1-U TEID, which the CU-UP's records have too.
//!
//! The collector keeps the rows in `ran-du/pdus.csv`; `ran-collector pdus
//! FILE` derives them again from a `trace.rtr.zst`.

use std::collections::{HashMap, VecDeque};
use std::fmt::Write as _;

use crate::trace::Record;

const MAC_SDU: u16 = 11;
const DU_BEARER: u16 = 12;
const UL_GRANT: u16 = 4;
const DL_GRANT: u16 = 3;
const CRC: u16 = 6;
const HARQ_ACK: u16 = 7;
const PUSCH_PHY: u16 = 17;

/// How long after its last segment a complete PDU waits for its TBs'
/// outcome before it is written: a CRC comes before the uplink SDU it
/// decoded; a HARQ-ACK k1 slots after its PDSCH, later still after a NACK.
const UL_GRACE_NS: i64 = 50_000_000;
const DL_GRACE_NS: i64 = 500_000_000;
/// An incomplete PDU is written, as such, this long after its last segment.
const INCOMPLETE_NS: i64 = 2_000_000_000;
/// Grants, CRCs and HARQ-ACKs are kept this long: well short of the SFN's
/// 10.24 s wrap, so a slot number names one slot.
const KEEP_NS: i64 = 3_000_000_000;
/// How long a segment of a logical channel no `DU_BEARER` has described yet
/// waits for one: the exporter repeats the bearers every second.
const BEARER_WAIT_NS: i64 = 2_000_000_000;

pub const CSV_HEADER: &str = "t_first_ns,t_last_ns,t_sched_ns,t_done_ns,dir,cell,ue,rnti,drb,lcid,\
rlc_sn,pdcp_hdr,complete,len,segments,rlc_retx,tbs,prbs,harq_retx,mcs_min,\
first_sfn,first_slot,last_sfn,last_slot,phy_decode_ns,ldpc_iters_max,teid";

#[derive(Clone, Copy, Debug)]
struct Bearer {
    drb: u8,
    /// OCUDU's rlc_mode: 0 TM, 1-3 UM, 4 AM.
    mode: u8,
    sn_bits: u8,
    /// F1-U's, uplink (the CU-UP's) and downlink (the DU's); 0 if not known.
    teids: [u32; 2],
}

/// A slot as a number that counts across frames: SFN × slots per frame + slot.
fn abs_slot(sfn: u16, slot: u8, mu: u8) -> u32 {
    u32::from(sfn) * (10u32 << mu) + u32::from(slot)
}

fn slot_period(mu: u8) -> u32 {
    1024 * (10u32 << mu)
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
struct TbKey {
    dir: u8,
    cell: u8,
    rnti: u16,
    harq: u8,
    slot: u32,
}

#[derive(Clone, Copy, Debug)]
struct Grant {
    t_ns: i64,
    new_data: bool,
    nof_retx: u8,
    k: u8,
    mu: u8,
    prb_len: u16,
    mcs: u8,
}

/// The upper PHY's decoding of one PUSCH (`PUSCH_PHY`).
#[derive(Clone, Copy, Debug)]
struct Phy {
    t_ns: i64,
    decode_ns: Option<i64>,
    ldpc_iters_max: u8,
}

/// The outcome of one transmission: a CRC or a HARQ-ACK bit, and when.
#[derive(Clone, Copy, Debug)]
struct Outcome {
    ok: bool,
    t_ns: i64,
}

#[derive(Clone, Copy, Debug, Hash, PartialEq, Eq)]
struct PduKey {
    dir: u8,
    cell: u8,
    ue: u16,
    lcid: u8,
    /// None for an unsegmented UM SDU, whose header has no SN.
    sn: Option<u32>,
    /// Tells apart the UM SDUs without an SN.
    seq: u64,
}

#[derive(Debug)]
struct Pdu {
    rnti: u16,
    drb: u8,
    teid: Option<u32>,
    t_first: i64,
    t_last: i64,
    /// When its last missing byte came in: later segments are RLC duplicates.
    t_complete: Option<i64>,
    /// Received segments: offset → payload length.
    segments: Vec<(u32, u32)>,
    rlc_retx: u32,
    /// The SDU's length, once its last segment is in.
    end: Option<u32>,
    /// The first bytes of the SDU, from the segments' snaps.
    prefix: [u8; 3],
    prefix_known: u8,
    tbs: Vec<TbKey>,
}

impl Pdu {
    fn complete(&self) -> bool {
        let Some(end) = self.end else { return false };
        let mut spans = self.segments.clone();
        spans.sort_unstable();
        let mut covered = 0u32;
        for (so, len) in spans {
            if so > covered {
                return false;
            }
            covered = covered.max(so + len);
        }
        covered >= end
    }

    fn bytes_seen(&self) -> u32 {
        let mut spans = self.segments.clone();
        spans.sort_unstable();
        let (mut covered, mut total) = (0u32, 0u32);
        for (so, len) in spans {
            let from = so.max(covered);
            if so + len > from {
                total += so + len - from;
            }
            covered = covered.max(so + len);
        }
        total
    }
}

/// One finished row of `pdus.csv`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PduSummary {
    pub t_first_ns: i64,
    pub t_last_ns: i64,
    /// When the DU scheduled the first transmission of its first TB. Uplink,
    /// this can come before the packet reached the UE's IP stack: the UE
    /// fills a TB granted earlier with whatever it holds when it sends.
    pub t_sched_ns: Option<i64>,
    /// Uplink, when the DU had the whole PDU: the demultiplexing of the
    /// segment that completed it, once every TB's CRC was seen good (the scheduler takes
    /// the CRC after the MAC has passed the SDU on, so the CRC's own time is
    /// later). Downlink, when the DU learnt the last TB arrived: its
    /// HARQ-ACK, after the UE has delivered the packet. None when an outcome
    /// was not seen.
    pub t_done_ns: Option<i64>,
    pub dir: u8,
    pub cell: u8,
    pub ue: u16,
    pub rnti: u16,
    pub drb: u8,
    pub lcid: u8,
    pub rlc_sn: Option<u32>,
    /// The PDU's first three bytes: the PDCP header (big-endian), None when
    /// the segments that hold them were not seen.
    pub pdcp_hdr: Option<u32>,
    pub complete: bool,
    pub len: u32,
    pub segments: u32,
    pub rlc_retx: u32,
    pub tbs: u32,
    /// The PRBs of the TBs that carried it, which other PDUs in them share.
    pub prbs: u32,
    pub harq_retx: u32,
    pub mcs_min: Option<u8>,
    pub first_slot: Option<(u16, u8)>,
    pub last_slot: Option<(u16, u8)>,
    /// Uplink: the slowest PUSCH decode among its TBs' successful
    /// transmissions (`PUSCH_PHY`), and the most LDPC iterations.
    pub phy_decode_ns: Option<i64>,
    pub ldpc_iters_max: Option<u8>,
    /// The F1-U TEID it travels under: the CU-UP's uplink, the DU's downlink.
    /// It names the UE's bearer to the CU-UP, which numbers UEs its own way.
    pub teid: Option<u32>,
    /// The grants of the TBs that carried it: HARQ id and time, which name a
    /// row of `tbs.csv`. Not in the CSV, so empty in a parsed row.
    pub grants: Vec<(u8, i64)>,
}

fn opt<T: std::fmt::Display>(v: Option<T>) -> String {
    v.map(|x| x.to_string()).unwrap_or_default()
}

impl PduSummary {
    pub fn csv(&self) -> String {
        let mut s = String::with_capacity(160);
        let (fs, fsl) = self.first_slot.unzip();
        let (ls, lsl) = self.last_slot.unzip();
        let _ = write!(
            s,
            "{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{}",
            self.t_first_ns,
            self.t_last_ns,
            opt(self.t_sched_ns),
            opt(self.t_done_ns),
            self.dir,
            self.cell,
            self.ue,
            self.rnti,
            self.drb,
            self.lcid,
            opt(self.rlc_sn),
            self.pdcp_hdr
                .map(|h| format!("{h:06x}"))
                .unwrap_or_default(),
            u8::from(self.complete),
            self.len,
            self.segments,
            self.rlc_retx,
            self.tbs,
            self.prbs,
            self.harq_retx,
            opt(self.mcs_min),
            opt(fs),
            opt(fsl),
            opt(ls),
            opt(lsl),
            opt(self.phy_decode_ns),
            opt(self.ldpc_iters_max),
            opt(self.teid),
        );
        s
    }
}

impl PduSummary {
    /// A row back, by `CSV_HEADER`'s columns: what trace-join reads.
    pub fn parse(line: &str) -> Option<PduSummary> {
        let f: Vec<&str> = line.trim_end().split(',').collect();
        if f.len() < 24 {
            return None;
        }
        fn o<T: std::str::FromStr>(v: &str) -> Option<T> {
            if v.is_empty() {
                None
            } else {
                v.parse().ok()
            }
        }
        let slot = |a: &str, b: &str| Some((o::<u16>(a)?, o::<u8>(b)?));
        Some(PduSummary {
            t_first_ns: f[0].parse().ok()?,
            t_last_ns: f[1].parse().ok()?,
            t_sched_ns: o(f[2]),
            t_done_ns: o(f[3]),
            dir: f[4].parse().ok()?,
            cell: f[5].parse().ok()?,
            ue: f[6].parse().ok()?,
            rnti: f[7].parse().ok()?,
            drb: f[8].parse().ok()?,
            lcid: f[9].parse().ok()?,
            rlc_sn: o(f[10]),
            pdcp_hdr: (!f[11].is_empty())
                .then(|| u32::from_str_radix(f[11], 16).ok())
                .flatten(),
            complete: f[12] == "1",
            len: f[13].parse().ok()?,
            segments: f[14].parse().ok()?,
            rlc_retx: f[15].parse().ok()?,
            tbs: f[16].parse().ok()?,
            prbs: f[17].parse().ok()?,
            harq_retx: f[18].parse().ok()?,
            mcs_min: o(f[19]),
            first_slot: slot(f[20], f[21]),
            last_slot: slot(f[22], f[23]),
            phy_decode_ns: f.get(24).and_then(|v| o(v)),
            ldpc_iters_max: f.get(25).and_then(|v| o(v)),
            teid: f.get(26).and_then(|v| o(v)),
            grants: Vec::new(),
        })
    }
}

/// What the reassembler did, for the admin and the run's report.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PduStats {
    pub complete: u64,
    pub incomplete: u64,
    /// RLC data PDUs of a logical channel no `DU_BEARER` had described yet.
    pub unknown_bearer: u64,
}

fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().unwrap())
}

fn u16_at(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}

/// The RLC header of one data PDU: SN (None for an unsegmented UM SDU),
/// segment offset, whether it holds the SDU's first and last byte, and the
/// header's length. None for a control PDU or one too short to read.
fn rlc_header(b: &[u8], bearer: Bearer) -> Option<(Option<u32>, u32, bool, bool, usize)> {
    let b0 = *b.first()?;
    let (si, sn, mut h) = match (bearer.mode, bearer.sn_bits) {
        (4, 18) => {
            if b0 & 0x80 == 0 || b.len() < 3 {
                return None;
            }
            let sn = (u32::from(b0 & 0x03) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
            ((b0 >> 4) & 3, Some(sn), 3)
        }
        (4, 12) => {
            if b0 & 0x80 == 0 || b.len() < 2 {
                return None;
            }
            let sn = (u32::from(b0 & 0x0f) << 8) | u32::from(b[1]);
            ((b0 >> 4) & 3, Some(sn), 2)
        }
        (1..=3, bits) => {
            let si = b0 >> 6;
            if si == 0 {
                (0, None, 1)
            } else if bits == 6 {
                (si, Some(u32::from(b0 & 0x3f)), 1)
            } else {
                if b.len() < 2 {
                    return None;
                }
                (si, Some((u32::from(b0 & 0x0f) << 8) | u32::from(b[1])), 2)
            }
        }
        _ => return None,
    };
    // SI: 0 whole SDU, 1 first segment, 2 last, 3 middle. The last two carry an offset.
    let so = if si >= 2 {
        if b.len() < h + 2 {
            return None;
        }
        let so = u32::from(u16::from_be_bytes([b[h], b[h + 1]]));
        h += 2;
        so
    } else {
        0
    };
    Some((sn, so, si <= 1, si == 0 || si == 2, h))
}

/// Rebuilds PDCP PDUs from a DU's trace records, in arrival order.
#[derive(Default)]
pub struct Reassembler {
    bearers: HashMap<(u16, u8), Bearer>,
    grants: HashMap<TbKey, Grant>,
    /// Each HARQ process's recent grants, oldest first.
    history: HashMap<(u8, u8, u16, u8), VecDeque<TbKey>>,
    outcomes: HashMap<TbKey, Outcome>,
    /// `PUSCH_PHY` by RNTI, HARQ id and slot: the PHY knows no cell.
    phy: HashMap<(u16, u8, u32), Phy>,
    open: HashMap<PduKey, Pdu>,
    /// MAC_SDU records waiting for their bearer, whole.
    waiting: VecDeque<(u16, u8, i64, Vec<u8>)>,
    um_seq: u64,
    now_ns: i64,
    last_prune: i64,
    pub stats: PduStats,
}

impl Reassembler {
    pub fn new() -> Self {
        Self::default()
    }

    /// Take one record; returns the rows it let go.
    pub fn feed(&mut self, r: &Record<'_>, out: &mut Vec<PduSummary>) {
        self.now_ns = self.now_ns.max(r.t_ns);
        let b = r.raw;
        match r.type_id {
            DU_BEARER => {
                let bearer = Bearer {
                    drb: b[18],
                    mode: b[20],
                    sn_bits: b[21],
                    teids: [u32_at(b, 24), u32_at(b, 28)],
                };
                let fresh = self.bearers.insert((r.ue, b[19]), bearer).is_none();
                if fresh && !self.waiting.is_empty() {
                    let (ue, lcid) = (r.ue, b[19]);
                    let (now, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut self.waiting)
                        .into_iter()
                        .partition(|w| w.0 == ue && w.1 == lcid);
                    self.waiting = rest.into();
                    for (ue, _, t_ns, raw) in now {
                        let rec = Record {
                            type_id: MAC_SDU,
                            ue,
                            cell: raw[6],
                            flags: raw[7],
                            t_ns,
                            raw: &raw,
                        };
                        self.segment(&rec);
                    }
                }
            }
            UL_GRANT | DL_GRANT => {
                let dir = u8::from(r.type_id == DL_GRANT);
                let mu = b[19];
                let key = TbKey {
                    dir,
                    cell: r.cell,
                    rnti: u16_at(b, 20),
                    harq: b[22],
                    slot: abs_slot(u16_at(b, 16), b[18], mu),
                };
                let grant = Grant {
                    t_ns: r.t_ns,
                    new_data: b[23] != 0,
                    nof_retx: b[25],
                    k: b[26],
                    mu,
                    prb_len: u16_at(b, 30),
                    mcs: b[34],
                };
                self.grants.insert(key, grant);
                let h = self
                    .history
                    .entry((dir, key.cell, key.rnti, key.harq))
                    .or_default();
                h.push_back(key);
            }
            CRC => {
                let key = TbKey {
                    dir: 0,
                    cell: r.cell,
                    rnti: u16_at(b, 20),
                    harq: b[22],
                    slot: abs_slot(u16_at(b, 16), b[18], b[19]),
                };
                self.outcomes.insert(
                    key,
                    Outcome {
                        ok: b[23] == 1,
                        t_ns: r.t_ns,
                    },
                );
            }
            HARQ_ACK => {
                // Keyed by the slot that carried the bit: a PDSCH's grant slot + k1.
                let key = TbKey {
                    dir: 1,
                    cell: r.cell,
                    rnti: u16_at(b, 20),
                    harq: b[22],
                    slot: abs_slot(u16_at(b, 16), b[18], b[19]),
                };
                self.outcomes.insert(
                    key,
                    Outcome {
                        ok: b[23] == 1,
                        t_ns: r.t_ns,
                    },
                );
            }
            PUSCH_PHY => {
                let t_start = i64::from_le_bytes(b[40..48].try_into().unwrap());
                self.phy.insert(
                    (u16_at(b, 20), b[22], abs_slot(u16_at(b, 16), b[18], b[19])),
                    Phy {
                        t_ns: r.t_ns,
                        decode_ns: (t_start != 0).then(|| r.t_ns - t_start),
                        ldpc_iters_max: b[30],
                    },
                );
            }
            MAC_SDU => self.segment(r),
            _ => {}
        }
        if self.now_ns - self.last_prune >= 100_000_000 {
            self.last_prune = self.now_ns;
            self.release(false, out);
        }
    }

    fn segment(&mut self, r: &Record<'_>) {
        let b = r.raw;
        let (rnti, harq, dir, lcid, snap_len) = (u16_at(b, 20), b[22], b[23], b[24], b[25]);
        let len = u32::from(u16_at(b, 26));
        let snap = &b[28..28 + usize::from(snap_len).min(16)];
        let Some(&bearer) = self.bearers.get(&(r.ue, lcid)) else {
            // SRBs (LCID 1-3) have no DU_BEARER. A DRB's may not have come
            // yet: its segments wait for it.
            if lcid > 3 {
                self.waiting.push_back((r.ue, lcid, r.t_ns, b.to_vec()));
            }
            return;
        };
        let Some((sn, so, _first, last, h)) = rlc_header(snap, bearer) else {
            return;
        };
        let payload = len.saturating_sub(h as u32);
        let seq = if sn.is_none() {
            self.um_seq += 1;
            self.um_seq
        } else {
            0
        };
        let key = PduKey {
            dir,
            cell: r.cell,
            ue: r.ue,
            lcid,
            sn,
            seq,
        };
        let tb = TbKey {
            dir,
            cell: r.cell,
            rnti,
            harq,
            slot: abs_slot(u16_at(b, 16), b[18], b[19]),
        };
        let pdu = self.open.entry(key).or_insert_with(|| Pdu {
            rnti,
            drb: bearer.drb,
            teid: Some(bearer.teids[usize::from(dir != 0)]).filter(|t| *t != 0),
            t_first: r.t_ns,
            t_last: r.t_ns,
            t_complete: None,
            segments: Vec::new(),
            rlc_retx: 0,
            end: None,
            prefix: [0; 3],
            prefix_known: 0,
            tbs: Vec::new(),
        });
        pdu.t_last = pdu.t_last.max(r.t_ns);
        if pdu.segments.iter().any(|&(s, _)| s == so) {
            pdu.rlc_retx += 1;
        }
        pdu.segments.push((so, payload));
        if last {
            pdu.end = Some(so + payload);
        }
        if pdu.t_complete.is_none() && pdu.complete() {
            pdu.t_complete = Some(r.t_ns);
        }
        // The PDCP header may be cut across segments: take what this snap holds.
        for (i, byte) in snap[h..].iter().enumerate() {
            let at = so as usize + i;
            if at < 3 && (at as u32) < so + payload {
                pdu.prefix[at] = *byte;
                pdu.prefix_known |= 1 << at;
            }
        }
        if !pdu.tbs.contains(&tb) {
            pdu.tbs.push(tb);
        }
    }

    /// Let go of the PDUs that are done waiting; all of them when `all`.
    fn release(&mut self, all: bool, out: &mut Vec<PduSummary>) {
        let now = self.now_ns;
        let done: Vec<PduKey> = self
            .open
            .iter()
            .filter(|(k, p)| {
                let wait = if !p.complete() {
                    INCOMPLETE_NS
                } else if k.dir == 0 {
                    UL_GRACE_NS
                } else {
                    DL_GRACE_NS
                };
                all || now - p.t_last >= wait
            })
            .map(|(k, _)| *k)
            .collect();
        let mut rows: Vec<PduSummary> = done
            .into_iter()
            .filter_map(|k| self.open.remove(&k).map(|p| self.summarise(k, p)))
            .collect();
        rows.sort_by_key(|s| s.t_first_ns);
        out.extend(rows);
        if !all {
            let keep = now - KEEP_NS;
            self.grants.retain(|_, g| g.t_ns >= keep);
            self.outcomes.retain(|_, o| o.t_ns >= keep);
            self.phy.retain(|_, p| p.t_ns >= keep);
            let grants = &self.grants;
            self.history.retain(|_, h| {
                while h.front().is_some_and(|k| !grants.contains_key(k)) {
                    h.pop_front();
                }
                !h.is_empty()
            });
            let wait = now - BEARER_WAIT_NS;
            while self.waiting.front().is_some_and(|w| w.2 < wait) {
                self.waiting.pop_front();
                self.stats.unknown_bearer += 1;
            }
        }
    }

    /// Every PDU still open, as it stands: at the end of a run or a file.
    pub fn finish(&mut self, out: &mut Vec<PduSummary>) {
        self.stats.unknown_bearer += self.waiting.len() as u64;
        self.waiting.clear();
        self.release(true, out);
    }

    /// One TB's transmissions: the grant that started it, every attempt, and
    /// the attempt that got through.
    fn tb_chain(&self, tb: TbKey) -> (Option<Grant>, u32, Option<(TbKey, Outcome)>) {
        let Some(hist) = self.history.get(&(tb.dir, tb.cell, tb.rnti, tb.harq)) else {
            return (None, 0, None);
        };
        let Some(at) = hist.iter().position(|k| *k == tb) else {
            return (None, 0, None);
        };
        if tb.dir == 0 {
            // Uplink: the MAC_SDU came from the attempt that decoded; its
            // grant counts the attempts before it, and the newest new-data
            // grant at or before it started the TB.
            let g = self.grants.get(&tb).copied();
            let first = hist
                .iter()
                .take(at + 1)
                .rev()
                .filter_map(|k| self.grants.get(k))
                .find(|g| g.new_data)
                .copied();
            let retx = g.map_or(0, |g| u32::from(g.nof_retx));
            let outcome = self.outcomes.get(&tb).filter(|o| o.ok).map(|o| (tb, *o));
            (first.or(g), retx, outcome)
        } else {
            // Downlink: the MAC_SDU was assembled for the new transmission;
            // the retransmissions follow it on the same HARQ process.
            let first = self.grants.get(&tb).copied();
            let mut attempts = 0u32;
            for k in hist.iter().skip(at) {
                let Some(g) = self.grants.get(k) else {
                    continue;
                };
                if attempts > 0 && g.new_data {
                    break;
                }
                attempts += 1;
                let ack_slot = (k.slot + u32::from(g.k)) % slot_period(g.mu);
                let ack_key = TbKey {
                    slot: ack_slot,
                    ..*k
                };
                if let Some(o) = self.outcomes.get(&ack_key).filter(|o| o.ok) {
                    return (first, attempts - 1, Some((*k, *o)));
                }
            }
            (first, attempts.saturating_sub(1), None)
        }
    }

    fn summarise(&self, key: PduKey, p: Pdu) -> PduSummary {
        let complete = p.complete();
        let mut t_sched: Option<i64> = None;
        let mut t_done: Option<i64> = None;
        let mut first_slot: Option<(u32, i64, u8)> = None;
        let mut last_slot: Option<(u32, i64, u8)> = None;
        let (mut prbs, mut harq_retx, mut mcs_min, mut all_done) = (0u32, 0u32, None::<u8>, true);
        let (mut phy_decode, mut ldpc_max) = (None::<i64>, None::<u8>);
        let mut grants = Vec::with_capacity(p.tbs.len());
        for tb in &p.tbs {
            if let Some(ph) = self.phy.get(&(tb.rnti, tb.harq, tb.slot)) {
                if let Some(d) = ph.decode_ns {
                    phy_decode = Some(phy_decode.map_or(d, |m| m.max(d)));
                }
                ldpc_max = Some(ldpc_max.map_or(ph.ldpc_iters_max, |m| m.max(ph.ldpc_iters_max)));
            }
            let (start, retx, outcome) = self.tb_chain(*tb);
            harq_retx += retx;
            if let Some(g) = self.grants.get(tb) {
                prbs += u32::from(g.prb_len);
                grants.push((tb.harq, g.t_ns));
                mcs_min = Some(mcs_min.map_or(g.mcs, |m| m.min(g.mcs)));
            }
            if let Some(s) = start {
                if t_sched.is_none_or(|t| s.t_ns < t) {
                    t_sched = Some(s.t_ns);
                    // The slot of the first transmission: the TB's own for
                    // downlink, the starting grant's for uplink.
                    let slot = if tb.dir == 1 {
                        tb.slot
                    } else {
                        self.history[&(tb.dir, tb.cell, tb.rnti, tb.harq)]
                            .iter()
                            .find(|k| self.grants.get(k).is_some_and(|g| g.t_ns == s.t_ns))
                            .map_or(tb.slot, |k| k.slot)
                    };
                    first_slot = Some((slot, s.t_ns, s.mu));
                }
            }
            match outcome {
                Some((k, o)) => {
                    if t_done.is_none_or(|t| o.t_ns > t) {
                        t_done = Some(o.t_ns);
                        let mu = self.grants.get(&k).map_or(0, |g| g.mu);
                        last_slot = Some((k.slot, o.t_ns, mu));
                    }
                }
                None => all_done = false,
            }
        }
        let to_sfn = |(s, _, mu): (u32, i64, u8)| {
            let spf = 10u32 << mu;
            ((s / spf) as u16, (s % spf) as u8)
        };
        PduSummary {
            t_first_ns: p.t_first,
            t_last_ns: p.t_last,
            t_sched_ns: t_sched,
            t_done_ns: match (all_done, key.dir) {
                (false, _) => None,
                (true, 0) => t_done.and(p.t_complete),
                (true, _) => t_done,
            },
            dir: key.dir,
            cell: key.cell,
            ue: key.ue,
            rnti: p.rnti,
            drb: p.drb,
            teid: p.teid,
            lcid: key.lcid,
            rlc_sn: key.sn,
            pdcp_hdr: (p.prefix_known == 0b111).then(|| {
                (u32::from(p.prefix[0]) << 16)
                    | (u32::from(p.prefix[1]) << 8)
                    | u32::from(p.prefix[2])
            }),
            complete,
            len: if complete {
                p.end.unwrap_or(0)
            } else {
                p.bytes_seen()
            },
            segments: p.segments.len() as u32,
            rlc_retx: p.rlc_retx,
            tbs: p.tbs.len() as u32,
            prbs,
            harq_retx,
            mcs_min,
            first_slot: first_slot.map(to_sfn),
            last_slot: last_slot.map(to_sfn),
            phy_decode_ns: phy_decode,
            ldpc_iters_max: ldpc_max,
            grants,
        }
    }

    /// Count a row in the stats, as it is let go.
    pub fn count(&mut self, rows: &[PduSummary]) {
        for r in rows {
            if r.complete {
                self.stats.complete += 1;
            } else {
                self.stats.incomplete += 1;
            }
        }
    }
}

/// Every row of a DU trace file (`trace.rtr.zst`), as the collector would have
/// written them live. Malformed datagrams are skipped and counted.
pub fn from_file(data: &[u8]) -> (Vec<PduSummary>, u64) {
    let mut re = Reassembler::new();
    let (mut rows, mut malformed) = (Vec::new(), 0u64);
    for frame in crate::trace::frames(data) {
        match crate::trace::decode(frame) {
            Ok((_, records)) => {
                for r in &records {
                    re.feed(r, &mut rows);
                }
            }
            Err(_) => malformed += 1,
        }
    }
    re.finish(&mut rows);
    (rows, malformed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::trace::field_offset;

    #[test]
    fn the_offsets_are_the_formats() {
        for (t, field, at) in [
            (DU_BEARER, "drb", 18),
            (DU_BEARER, "lcid", 19),
            (DU_BEARER, "rlc_mode", 20),
            (DU_BEARER, "f1u_ul_teid", 24),
            (DU_BEARER, "f1u_dl_teid", 28),
            (DU_BEARER, "rlc_sn_bits", 21),
            (UL_GRANT, "sfn", 16),
            (UL_GRANT, "slot", 18),
            (UL_GRANT, "mu", 19),
            (UL_GRANT, "rnti", 20),
            (UL_GRANT, "harq_id", 22),
            (UL_GRANT, "new_data", 23),
            (UL_GRANT, "nof_retx", 25),
            (UL_GRANT, "k", 26),
            (UL_GRANT, "prb_len", 30),
            (UL_GRANT, "mcs", 34),
            (CRC, "rnti", 20),
            (CRC, "harq_id", 22),
            (CRC, "ok", 23),
            (HARQ_ACK, "rnti", 20),
            (HARQ_ACK, "harq_id", 22),
            (HARQ_ACK, "ack", 23),
            (MAC_SDU, "rnti", 20),
            (MAC_SDU, "harq_id", 22),
            (MAC_SDU, "dir", 23),
            (MAC_SDU, "lcid", 24),
            (MAC_SDU, "snap_len", 25),
            (MAC_SDU, "len", 26),
            (MAC_SDU, "snap", 28),
        ] {
            assert_eq!(field_offset(t, field), Some(at), "{t} {field}");
        }
        assert_eq!(field_offset(DL_GRANT, "mcs"), Some(34));
    }

    fn am18() -> Bearer {
        Bearer {
            drb: 1,
            mode: 4,
            sn_bits: 18,
            teids: [0; 2],
        }
    }

    #[test]
    fn rlc_am18_headers() {
        // Whole SDU, SN 0x8aa.
        assert_eq!(
            rlc_header(&[0xc0, 0x08, 0xaa, 0x80], am18()),
            Some((Some(0x8aa), 0, true, true, 3))
        );
        // First segment.
        assert_eq!(
            rlc_header(&[0x90, 0x11, 0x89, 0x80], am18()),
            Some((Some(0x1189), 0, true, false, 3))
        );
        // Last segment at offset 0x483.
        assert_eq!(
            rlc_header(&[0xa0, 0x11, 0x88, 0x04, 0x83], am18()),
            Some((Some(0x1188), 0x483, false, true, 5))
        );
        // Middle segment, poll bit set.
        assert_eq!(
            rlc_header(&[0xf0, 0x11, 0x8c, 0x00, 0x51], am18()),
            Some((Some(0x118c), 0x51, false, false, 5))
        );
        // A status PDU is control.
        assert_eq!(rlc_header(&[0x00, 0x22, 0xa4], am18()), None);
    }

    #[test]
    fn rlc_um_headers() {
        let um12 = Bearer {
            drb: 1,
            mode: 1,
            sn_bits: 12,
            teids: [0; 2],
        };
        assert_eq!(
            rlc_header(&[0x00, 0x80], um12),
            Some((None, 0, true, true, 1))
        );
        assert_eq!(
            rlc_header(&[0x41, 0x23], um12),
            Some((Some(0x123), 0, true, false, 2))
        );
        assert_eq!(
            rlc_header(&[0x81, 0x23, 0x01, 0x00], um12),
            Some((Some(0x123), 0x100, false, true, 4))
        );
        let um6 = Bearer {
            drb: 1,
            mode: 2,
            sn_bits: 6,
            teids: [0; 2],
        };
        assert_eq!(
            rlc_header(&[0xc5, 0x00, 0x10], um6),
            Some((Some(5), 0x10, false, false, 3))
        );
    }

    /// A record of `type_id` with the given fields set: (name, value, width).
    fn rec(type_id: u16, t_ns: i64, fields: &[(&str, u32)]) -> Vec<u8> {
        let mut b = vec![0u8; crate::trace::size(type_id).unwrap()];
        b[0..2].copy_from_slice(&type_id.to_le_bytes());
        let len = b.len() as u16;
        b[2..4].copy_from_slice(&len.to_le_bytes());
        b[8..16].copy_from_slice(&t_ns.to_le_bytes());
        for &(name, v) in fields {
            let at = field_offset(type_id, name).unwrap_or_else(|| panic!("{name}"));
            let width = match name {
                "sfn" | "rnti" | "prb_len" | "len" => 2,
                "f1u_ul_teid" | "f1u_dl_teid" => 4,
                _ => 1,
            };
            b[at..at + width].copy_from_slice(&v.to_le_bytes()[..width]);
        }
        b
    }

    fn with_snap(mut b: Vec<u8>, snap: &[u8]) -> Vec<u8> {
        b[28..28 + snap.len()].copy_from_slice(snap);
        b[25] = snap.len() as u8;
        b
    }

    fn feed(re: &mut Reassembler, raw: &[Vec<u8>]) -> Vec<PduSummary> {
        let mut out = Vec::new();
        for b in raw {
            let r = Record {
                type_id: u16::from_le_bytes([b[0], b[1]]),
                ue: 0,
                cell: 0,
                flags: 0,
                t_ns: i64::from_le_bytes(b[8..16].try_into().unwrap()),
                raw: b,
            };
            re.feed(&r, &mut out);
        }
        out
    }

    const MS: i64 = 1_000_000;

    fn bearer() -> Vec<u8> {
        rec(
            DU_BEARER,
            0,
            &[
                ("drb", 1),
                ("lcid", 4),
                ("rlc_mode", 4),
                ("rlc_sn_bits", 18),
                ("f1u_ul_teid", 0x100),
                ("f1u_dl_teid", 0x200),
            ],
        )
    }

    fn grant(t: u16, ms: i64, slot: u32, harq: u32, new_data: u32, retx: u32, k: u32) -> Vec<u8> {
        rec(
            t,
            ms * MS,
            &[
                ("sfn", slot / 10),
                ("slot", slot % 10),
                ("rnti", 0x4601),
                ("harq_id", harq),
                ("new_data", new_data),
                ("nof_retx", retx),
                ("k", k),
                ("prb_len", 20),
                ("mcs", 9),
            ],
        )
    }

    fn sdu(ms: i64, slot: u32, harq: u32, dir: u32, len: u32, snap: &[u8]) -> Vec<u8> {
        with_snap(
            rec(
                MAC_SDU,
                ms * MS,
                &[
                    ("sfn", slot / 10),
                    ("slot", slot % 10),
                    ("rnti", 0x4601),
                    ("harq_id", harq),
                    ("dir", dir),
                    ("lcid", 4),
                    ("len", len),
                ],
            ),
            snap,
        )
    }

    fn outcome(t: u16, ms: i64, slot: u32, harq: u32, ok: u32) -> Vec<u8> {
        let field = if t == CRC { "ok" } else { "ack" };
        rec(
            t,
            ms * MS,
            &[
                ("sfn", slot / 10),
                ("slot", slot % 10),
                ("rnti", 0x4601),
                ("harq_id", harq),
                (field, ok),
            ],
        )
    }

    /// A PUSCH_PHY whose processing started at `start_ms`.
    fn phy(ms: i64, slot: u32, harq: u32, iters_max: u32, start_ms: i64) -> Vec<u8> {
        let mut b = rec(
            PUSCH_PHY,
            ms * MS,
            &[
                ("sfn", slot / 10),
                ("slot", slot % 10),
                ("rnti", 0x4601),
                ("harq_id", harq),
                ("ldpc_iters_max", iters_max),
            ],
        );
        let at = field_offset(PUSCH_PHY, "t_start_ns").unwrap();
        b[at..at + 8].copy_from_slice(&(start_ms * MS).to_le_bytes());
        b
    }

    #[test]
    fn an_uplink_pdu_in_two_tbs_one_retransmitted() {
        let mut re = Reassembler::new();
        // SN 0x1189: a first segment of 100 bytes in a TB that decoded at once,
        // the last 50 at offset 100 in one that needed a retransmission.
        let rows = feed(
            &mut re,
            &[
                bearer(),
                grant(UL_GRANT, 10, 104, 3, 1, 0, 4),
                phy(15, 104, 3, 3, 14),
                outcome(CRC, 15, 104, 3, 1),
                sdu(
                    15,
                    104,
                    3,
                    0,
                    103,
                    &[0x90, 0x11, 0x89, 0x80, 0x11, 0x89, 0x45],
                ),
                grant(UL_GRANT, 11, 105, 4, 1, 0, 4),
                phy(16, 105, 4, 9, 15),
                outcome(CRC, 16, 105, 4, 0),
                grant(UL_GRANT, 20, 113, 4, 0, 1, 4),
                phy(24, 113, 4, 5, 22),
                outcome(CRC, 24, 113, 4, 1),
                sdu(24, 113, 4, 0, 55, &[0xa0, 0x11, 0x89, 0x00, 0x64]),
                // Time passes: the PDU is let go.
                grant(UL_GRANT, 200, 120, 0, 1, 0, 4),
            ],
        );
        assert_eq!(rows.len(), 1);
        let r = &rows[0];
        assert_eq!(
            (r.dir, r.rlc_sn, r.pdcp_hdr, r.complete, r.len),
            (0, Some(0x1189), Some(0x801189), true, 150)
        );
        assert_eq!(
            (r.segments, r.tbs, r.prbs, r.harq_retx, r.mcs_min),
            (2, 2, 40, 1, Some(9))
        );
        assert_eq!(r.t_sched_ns, Some(10 * MS), "the first TB's grant");
        assert_eq!(r.t_done_ns, Some(24 * MS), "the segment that completed it");
        assert_eq!(r.first_slot, Some((10, 4)));
        assert_eq!(r.last_slot, Some((11, 3)));
        // The TBs that carried it: 1 ms and 2 ms to decode; the failed
        // attempt's 9 iterations are not among them.
        assert_eq!((r.phy_decode_ns, r.ldpc_iters_max), (Some(2 * MS), Some(5)));
        assert_eq!(r.teid, Some(0x100), "the CU-UP's");
        // The grants of the attempts that got through; not in the CSV.
        assert_eq!(r.grants, [(3, 10 * MS), (4, 20 * MS)]);
        let written = PduSummary {
            grants: Vec::new(),
            ..r.clone()
        };
        assert_eq!(PduSummary::parse(&r.csv()), Some(written));
        assert_eq!(re.stats, PduStats::default());
    }

    #[test]
    fn a_downlink_pdu_nacked_once() {
        let mut re = Reassembler::new();
        let rows = feed(
            &mut re,
            &[
                bearer(),
                grant(DL_GRANT, 10, 200, 5, 1, 0, 4),
                sdu(
                    10,
                    200,
                    5,
                    1,
                    58,
                    &[0xc0, 0x08, 0xaa, 0x80, 0x08, 0xaa, 0x45],
                ),
                outcome(HARQ_ACK, 15, 204, 5, 0),
                grant(DL_GRANT, 18, 208, 5, 0, 1, 4),
                outcome(HARQ_ACK, 23, 212, 5, 1),
                grant(DL_GRANT, 700, 300, 0, 1, 0, 4),
            ],
        );
        assert_eq!(rows.len(), 1);
        let r = &rows[0];
        assert_eq!((r.dir, r.complete, r.len, r.harq_retx), (1, true, 55, 1));
        assert_eq!(r.teid, Some(0x200), "the DU's");
        assert_eq!((r.t_sched_ns, r.t_done_ns), (Some(10 * MS), Some(23 * MS)));
        assert_eq!((r.first_slot, r.last_slot), (Some((20, 0)), Some((20, 8))));
    }

    #[test]
    fn segments_wait_for_their_bearer_and_a_cut_pdcp_header_is_rebuilt() {
        let mut re = Reassembler::new();
        let rows = feed(
            &mut re,
            &[
                grant(UL_GRANT, 1, 10, 0, 1, 0, 4),
                outcome(CRC, 5, 10, 0, 1),
                // The first segment holds one byte: the PDCP header's first.
                sdu(5, 10, 0, 0, 4, &[0x90, 0x00, 0x07, 0x80]),
                grant(UL_GRANT, 2, 11, 1, 1, 0, 4),
                outcome(CRC, 6, 11, 1, 1),
                sdu(
                    6,
                    11,
                    1,
                    0,
                    15,
                    &[0xa0, 0x00, 0x07, 0x00, 0x01, 0x00, 0x07, 0x45],
                ),
                bearer(),
                grant(UL_GRANT, 300, 50, 0, 1, 0, 4),
            ],
        );
        assert_eq!(rows.len(), 1);
        assert_eq!(
            (rows[0].pdcp_hdr, rows[0].len, rows[0].complete),
            (Some(0x800007), 11, true)
        );
        assert_eq!(re.stats.unknown_bearer, 0);
    }

    #[test]
    fn a_row_comes_back() {
        let mut re = Reassembler::new();
        let mut rows = feed(
            &mut re,
            &[
                bearer(),
                grant(UL_GRANT, 1, 10, 0, 1, 0, 4),
                outcome(CRC, 5, 10, 0, 1),
                sdu(5, 10, 0, 0, 58, &[0x80, 0x00, 0x09, 0x80, 0x00, 0x09]),
                sdu(6, 11, 1, 0, 103, &[0x90, 0x00, 0x0a, 0x80, 0x00, 0x0a]),
            ],
        );
        re.finish(&mut rows);
        assert_eq!(rows.len(), 2);
        for mut r in rows {
            r.grants.clear();
            assert_eq!(PduSummary::parse(&r.csv()), Some(r));
        }
    }

    #[test]
    fn an_incomplete_pdu_is_let_go_as_such() {
        let mut re = Reassembler::new();
        let mut rows = feed(
            &mut re,
            &[
                bearer(),
                grant(UL_GRANT, 1, 10, 0, 1, 0, 4),
                sdu(5, 10, 0, 0, 103, &[0x90, 0x00, 0x09, 0x80, 0x00, 0x09]),
            ],
        );
        re.finish(&mut rows);
        assert_eq!(rows.len(), 1);
        assert_eq!(
            (rows[0].complete, rows[0].len, rows[0].t_done_ns),
            (false, 100, None)
        );
    }
}
