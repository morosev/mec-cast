//! One row per transmission of a transport block, from a DU trace file:
//! `tbs.csv`, for offline analysis (the PRB × slot grid, HARQ chains).
//!
//! A transmission is a `UL_GRANT` or `DL_GRANT`. Its row gathers what the
//! trace says about it, all keyed by RNTI, HARQ id and slot:
//!
//! * the outcome: uplink the `CRC` of the PUSCH's slot, downlink the
//!   `HARQ_ACK` k1 slots after the PDSCH;
//! * uplink, the upper PHY's `PUSCH_PHY`;
//! * the `MAC_SDU`s it carried: how many, their bytes, and their LCIDs.
//!
//! Offline only: the detail stays in the run folder, as `trace.rtr.zst` does.

use std::collections::HashMap;
use std::fmt::Write as _;

use crate::trace::Record;

const DL_GRANT: u16 = 3;
const UL_GRANT: u16 = 4;
const CRC: u16 = 6;
const HARQ_ACK: u16 = 7;
const MAC_SDU: u16 = 11;
const PUSCH_PHY: u16 = 17;

pub const CSV_HEADER: &str = "t_ns,dir,cell,ue,rnti,sfn,slot,harq_id,new_data,rv,nof_retx,k,order,\
prb_start,prb_len,sym_start,sym_len,mcs,mcs_table,layers,tbs,ok,t_outcome_ns,sinr_cdb,\
phy_decode_ns,ldpc_iters_max,sdus,sdu_bytes,lcids";

/// One transmission.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TbRow {
    pub t_ns: i64,
    /// 0 uplink, 1 downlink.
    pub dir: u8,
    pub cell: u8,
    pub ue: u16,
    pub rnti: u16,
    pub sfn: u16,
    pub slot: u8,
    pub harq_id: u8,
    pub new_data: bool,
    pub rv: u8,
    pub nof_retx: u8,
    /// k2 uplink, k1 downlink.
    pub k: u8,
    pub order: u8,
    pub prb_start: u16,
    pub prb_len: u16,
    pub sym_start: u8,
    pub sym_len: u8,
    pub mcs: u8,
    pub mcs_table: u8,
    pub layers: u8,
    pub tbs: u32,
    /// The CRC or HARQ-ACK bit; None when it was not seen.
    pub ok: Option<bool>,
    pub t_outcome_ns: Option<i64>,
    /// Uplink: the CRC's SINR, when it carried one.
    pub sinr_cdb: Option<i16>,
    pub phy_decode_ns: Option<i64>,
    pub ldpc_iters_max: Option<u8>,
    pub sdus: u32,
    pub sdu_bytes: u32,
    /// Sorted, without repeats.
    pub lcids: Vec<u8>,
}

fn opt<T: std::fmt::Display>(v: Option<T>) -> String {
    v.map(|x| x.to_string()).unwrap_or_default()
}

impl TbRow {
    pub fn csv(&self) -> String {
        let mut s = String::with_capacity(160);
        let lcids: Vec<String> = self.lcids.iter().map(u8::to_string).collect();
        let _ = write!(
            s,
            "{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{},{}",
            self.t_ns,
            self.dir,
            self.cell,
            self.ue,
            self.rnti,
            self.sfn,
            self.slot,
            self.harq_id,
            u8::from(self.new_data),
            self.rv,
            self.nof_retx,
            self.k,
            self.order,
            self.prb_start,
            self.prb_len,
            self.sym_start,
            self.sym_len,
            self.mcs,
            self.mcs_table,
            self.layers,
            self.tbs,
            opt(self.ok.map(u8::from)),
            opt(self.t_outcome_ns),
            opt(self.sinr_cdb),
            opt(self.phy_decode_ns),
            opt(self.ldpc_iters_max),
            self.sdus,
            self.sdu_bytes,
            lcids.join(" "),
        );
        s
    }
}

fn u16_at(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}

/// A slot that counts across frames, wrapped at the SFN's period.
fn abs_slot(sfn: u16, slot: u8, mu: u8) -> u32 {
    u32::from(sfn) * (10u32 << mu) + u32::from(slot)
}

/// (dir, rnti, harq, slot): the PHY knows no cell, and one RNTI is one cell here.
type Key = (u8, u16, u8, u32);

/// The rows so far, and where the latest transmission of each key is. A
/// slot number names one slot only within the SFN's 10.24 s wrap: a CRC,
/// a `PUSCH_PHY` or a `MAC_SDU` belongs to the latest grant of its key, which
/// came a few slots before it.
#[derive(Default)]
struct Rows {
    rows: Vec<TbRow>,
    latest: HashMap<Key, usize>,
    /// Downlink: the slot its HARQ-ACK comes in, k1 after the PDSCH.
    ack_at: HashMap<Key, usize>,
}

impl Rows {
    fn get(&mut self, key: Key) -> Option<&mut TbRow> {
        self.latest.get(&key).map(|&i| &mut self.rows[i])
    }
}

/// Every transmission in a DU trace file, in grant order, and the count of
/// datagrams that did not decode.
pub fn from_file(data: &[u8]) -> (Vec<TbRow>, u64) {
    let mut rows = Rows::default();
    let mut malformed = 0u64;
    for dgram in crate::trace::frames(data) {
        let Ok((_, records)) = crate::trace::decode(dgram) else {
            malformed += 1;
            continue;
        };
        for r in &records {
            feed(r, &mut rows);
        }
    }
    (rows.rows, malformed)
}

fn feed(r: &Record<'_>, rows: &mut Rows) {
    let b = r.raw;
    if b.len() < 24 {
        return;
    }
    let (sfn, slot, mu, rnti) = (u16_at(b, 16), b[18], b[19], u16_at(b, 20));
    let at = abs_slot(sfn, slot, mu);
    match r.type_id {
        UL_GRANT | DL_GRANT => {
            let dir = u8::from(r.type_id == DL_GRANT);
            let row = TbRow {
                t_ns: r.t_ns,
                dir,
                cell: r.cell,
                ue: r.ue,
                rnti,
                sfn,
                slot,
                harq_id: b[22],
                new_data: b[23] != 0,
                rv: b[24],
                nof_retx: b[25],
                k: b[26],
                order: b[27],
                prb_start: u16_at(b, 28),
                prb_len: u16_at(b, 30),
                sym_start: b[32],
                sym_len: b[33],
                mcs: b[34],
                mcs_table: b[35],
                layers: b[36],
                tbs: u32::from_le_bytes(b[40..44].try_into().unwrap()),
                ..TbRow::default()
            };
            let i = rows.rows.len();
            rows.rows.push(row);
            rows.latest.insert((dir, rnti, b[22], at), i);
            if dir == 1 {
                let period = 1024 * (10u32 << mu);
                let ack = (at + u32::from(b[26])) % period;
                rows.ack_at.insert((1, rnti, b[22], ack), i);
            }
        }
        CRC => {
            let sinr = (r.flags & 0x04 != 0).then(|| i16::from_le_bytes([b[24], b[25]]));
            if let Some(row) = rows.get((0, rnti, b[22], at)) {
                row.ok = Some(b[23] == 1);
                row.t_outcome_ns = Some(r.t_ns);
                row.sinr_cdb = sinr;
            }
        }
        HARQ_ACK => {
            if let Some(&i) = rows.ack_at.get(&(1, rnti, b[22], at)) {
                let row = &mut rows.rows[i];
                row.ok = Some(b[23] == 1);
                row.t_outcome_ns = Some(r.t_ns);
            }
        }
        PUSCH_PHY => {
            let start = i64::from_le_bytes(b[40..48].try_into().unwrap());
            if let Some(row) = rows.get((0, rnti, b[22], at)) {
                row.phy_decode_ns = (start != 0).then(|| r.t_ns - start);
                row.ldpc_iters_max = Some(b[30]);
            }
        }
        MAC_SDU => {
            if let Some(row) = rows.get((b[23], rnti, b[22], at)) {
                row.sdus += 1;
                row.sdu_bytes += u32::from(u16_at(b, 26));
                if let Err(i) = row.lcids.binary_search(&b[24]) {
                    row.lcids.insert(i, b[24]);
                }
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::trace::field_offset;

    const MS: i64 = 1_000_000;

    fn rec(type_id: u16, t_ms: i64, flags: u8, fields: &[(&str, u32, usize)]) -> Vec<u8> {
        let mut b = vec![0u8; crate::trace::size(type_id).unwrap()];
        b[0..2].copy_from_slice(&type_id.to_le_bytes());
        let len = b.len() as u16;
        b[2..4].copy_from_slice(&len.to_le_bytes());
        b[7] = flags;
        b[8..16].copy_from_slice(&(t_ms * MS).to_le_bytes());
        for &(name, v, width) in fields {
            let at = field_offset(type_id, name).unwrap_or_else(|| panic!("{name}"));
            b[at..at + width].copy_from_slice(&v.to_le_bytes()[..width]);
        }
        b
    }

    /// sfn.slot at μ = 1, RNTI 0x4601.
    fn at(sfn: u32, slot: u32) -> [(&'static str, u32, usize); 3] {
        [("sfn", sfn, 2), ("slot", slot, 1), ("rnti", 0x4601, 2)]
    }

    fn grant(t: u16, ms: i64, sfn: u32, slot: u32, harq: u32, k: u32) -> Vec<u8> {
        let mut f = at(sfn, slot).to_vec();
        f.extend([
            ("mu", 1, 1),
            ("harq_id", harq, 1),
            ("new_data", 1, 1),
            ("k", k, 1),
            ("prb_len", 20, 2),
            ("tbs", 1000, 4),
        ]);
        rec(t, ms, 0, &f)
    }

    fn with(
        t: u16,
        ms: i64,
        flags: u8,
        sfn: u32,
        slot: u32,
        extra: &[(&str, u32, usize)],
    ) -> Vec<u8> {
        let mut f = at(sfn, slot).to_vec();
        f.push(("mu", 1, 1));
        f.extend_from_slice(extra);
        rec(t, ms, flags, &f)
    }

    fn file(records: &[Vec<u8>]) -> Vec<u8> {
        let body: Vec<u8> = records.concat();
        let mut d = vec![0u8; 24];
        d[0..4].copy_from_slice(crate::trace::MAGIC);
        d[4] = crate::trace::VERSION;
        d[6..8].copy_from_slice(&(records.len() as u16).to_le_bytes());
        d.extend(body);
        let mut f = (d.len() as u32).to_le_bytes().to_vec();
        f.extend(d);
        f
    }

    #[test]
    fn each_transmission_gets_its_outcome_phy_and_sdus_across_the_sfn_wrap() {
        let data = file(&[
            // Uplink HARQ 3 at 100.4, 10.24 s apart: same slot number twice.
            grant(UL_GRANT, 0, 100, 4, 3, 4),
            with(CRC, 3, 0, 100, 4, &[("harq_id", 3, 1), ("ok", 0, 1)]),
            grant(UL_GRANT, 10_240, 100, 4, 3, 4),
            with(
                PUSCH_PHY,
                10_243,
                0,
                100,
                4,
                &[("harq_id", 3, 1), ("ldpc_iters_max", 4, 1)],
            ),
            with(
                CRC,
                10_243,
                0x04,
                100,
                4,
                &[("harq_id", 3, 1), ("ok", 1, 1), ("sinr_cdb", 1234, 2)],
            ),
            with(
                MAC_SDU,
                10_243,
                0,
                100,
                4,
                &[
                    ("harq_id", 3, 1),
                    ("dir", 0, 1),
                    ("lcid", 4, 1),
                    ("len", 300, 2),
                ],
            ),
            with(
                MAC_SDU,
                10_243,
                0,
                100,
                4,
                &[
                    ("harq_id", 3, 1),
                    ("dir", 0, 1),
                    ("lcid", 1, 1),
                    ("len", 20, 2),
                ],
            ),
            // Downlink at the frame's last slot; its HARQ-ACK k1 = 4 slots
            // later is past the SFN's wrap, at 0.3.
            grant(DL_GRANT, 10_250, 1023, 19, 5, 4),
            with(
                HARQ_ACK,
                10_252,
                0,
                0,
                3,
                &[("harq_id", 5, 1), ("ack", 1, 1)],
            ),
        ]);
        let (rows, malformed) = from_file(&data);
        assert_eq!((rows.len(), malformed), (3, 0));
        let (first, second, dl) = (&rows[0], &rows[1], &rows[2]);
        assert_eq!(
            (first.ok, first.sdus, first.ldpc_iters_max),
            (Some(false), 0, None)
        );
        assert_eq!(
            (second.ok, second.sinr_cdb, second.ldpc_iters_max),
            (Some(true), Some(1234), Some(4))
        );
        assert_eq!(
            (second.sdus, second.sdu_bytes, second.lcids.as_slice()),
            (2, 320, &[1, 4][..])
        );
        assert_eq!(
            (dl.dir, dl.ok, dl.t_outcome_ns),
            (1, Some(true), Some(10_252 * MS))
        );
        assert_eq!(
            second.csv().split(',').count(),
            CSV_HEADER.split(',').count()
        );
    }
}
