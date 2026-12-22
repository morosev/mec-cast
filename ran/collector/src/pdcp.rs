//! The CU-UP's PDCP records as rows: what the CU's collector sends trace-join.
//!
//! One row per `PDCP_UL` or `PDCP_DL` record of `ran/trace/format.md`. The
//! run keeps the records themselves in `ran-cu/trace.rtr.zst`; this is their
//! form on the wire to trace-join (`mec_cast_telemetry::rows`, kind `pdcp`).
//!
//! [`Bearers`] adds each row's F1-U TEID, from the `CU_BEARER` records before
//! it. With the SN, it finds the DU's row of the PDU, whichever UE's it is,
//! and the PDU on a ciphered F1-U, where the packet taps see no fingerprint.

use std::collections::HashMap;

use crate::trace::{field_offset, Record};

pub const PDCP_UL: u16 = 13;
pub const PDCP_DL: u16 = 14;
pub const CU_BEARER: u16 = 15;
const FLAG_FP: u8 = 0x08;

pub const CSV_HEADER: &str = "t_ns,t_rx_ns,dir,drb,sn_bits,count,sdu_len,fp,discarded,teid";

/// One SDU through the CU-UP's PDCP.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PdcpRecord {
    /// 0 uplink, 1 downlink: the DU's rows' convention.
    pub dir: u8,
    /// Delivered (uplink); sent to F1-U, or discarded (downlink).
    pub t_ns: i64,
    /// From F1-U (uplink), from N3 (downlink).
    pub t_rx_ns: i64,
    pub drb: u8,
    pub sn_bits: u8,
    pub count: u32,
    pub sdu_len: u32,
    pub fp: Option<u64>,
    pub discarded: bool,
    /// The F1-U TEID the PDU travels under: the CU-UP's uplink TEID, or the
    /// DU's downlink one. None until the UE's `CU_BEARER` has been seen.
    pub teid: Option<u32>,
}

/// The CU-UP's bearers, from its `CU_BEARER` records (which the exporter
/// repeats every second): each UE's DRB's F1-U TEIDs.
#[derive(Default)]
pub struct Bearers {
    teids: HashMap<(u16, u8), (u32, u32)>,
}

impl Bearers {
    /// Learn from a `CU_BEARER` record; a PDCP record becomes its row, with
    /// its TEID. Other records give None.
    pub fn feed(&mut self, r: &Record<'_>) -> Option<PdcpRecord> {
        if let Some((key, teids)) = Self::bearer(r) {
            self.teids.insert(key, teids);
            return None;
        }
        let mut p = PdcpRecord::from_record(r)?;
        p.teid = self
            .teids
            .get(&(r.ue, p.drb))
            .map(|&(ul, dl)| if p.dir == 0 { ul } else { dl })
            // 0: the DU's tunnel was not known yet.
            .filter(|teid| *teid != 0);
        Some(p)
    }

    /// Learn a bearer only if it is new: a file's first pass, for the PDCP
    /// records before the bearer's first repeat (a file starts with its run).
    pub fn learn_first(&mut self, r: &Record<'_>) {
        if let Some((key, teids)) = Self::bearer(r) {
            self.teids.entry(key).or_insert(teids);
        }
    }

    fn bearer(r: &Record<'_>) -> Option<((u16, u8), (u32, u32))> {
        if r.type_id != CU_BEARER {
            return None;
        }
        let at = |f: &str| field_offset(CU_BEARER, f).expect("a CU_BEARER field");
        let u32_at = |i: usize| u32::from_le_bytes(r.raw[i..i + 4].try_into().unwrap());
        Some((
            (r.ue, r.raw[at("drb")]),
            (u32_at(at("f1u_ul_teid")), u32_at(at("f1u_dl_teid"))),
        ))
    }
}

struct Offsets {
    drb: usize,
    sn_bits: usize,
    count: usize,
    sdu_len: usize,
    t_rx: usize,
    fp: usize,
    discarded: usize,
}

fn offsets() -> Offsets {
    let at = |t: u16, f: &str| field_offset(t, f).expect("a PDCP field of format.md");
    Offsets {
        drb: at(PDCP_UL, "drb"),
        sn_bits: at(PDCP_UL, "sn_bits"),
        count: at(PDCP_UL, "count"),
        sdu_len: at(PDCP_UL, "sdu_len"),
        t_rx: at(PDCP_UL, "t_rx_ns"),
        fp: at(PDCP_UL, "fp"),
        discarded: at(PDCP_DL, "discarded"),
    }
}

impl PdcpRecord {
    /// The record, if it is a `PDCP_UL` or `PDCP_DL`.
    pub fn from_record(r: &Record<'_>) -> Option<PdcpRecord> {
        if r.type_id != PDCP_UL && r.type_id != PDCP_DL {
            return None;
        }
        thread_local!(static AT: Offsets = offsets());
        AT.with(|o| {
            let b = r.raw;
            let u32_at = |i: usize| u32::from_le_bytes(b[i..i + 4].try_into().unwrap());
            Some(PdcpRecord {
                dir: u8::from(r.type_id == PDCP_DL),
                t_ns: r.t_ns,
                t_rx_ns: i64::from_le_bytes(b[o.t_rx..o.t_rx + 8].try_into().unwrap()),
                drb: b[o.drb],
                sn_bits: b[o.sn_bits],
                count: u32_at(o.count),
                sdu_len: u32_at(o.sdu_len),
                fp: (r.flags & FLAG_FP != 0)
                    .then(|| u64::from_le_bytes(b[o.fp..o.fp + 8].try_into().unwrap())),
                discarded: r.type_id == PDCP_DL && b[o.discarded] != 0,
                teid: None,
            })
        })
    }

    pub fn csv(&self) -> String {
        format!(
            "{},{},{},{},{},{},{},{},{},{}",
            self.t_ns,
            self.t_rx_ns,
            self.dir,
            self.drb,
            self.sn_bits,
            self.count,
            self.sdu_len,
            self.fp.map(|f| format!("{f:016x}")).unwrap_or_default(),
            u8::from(self.discarded),
            self.teid.map(|t| t.to_string()).unwrap_or_default()
        )
    }

    /// A row back, by `CSV_HEADER`'s columns.
    pub fn parse(line: &str) -> Option<PdcpRecord> {
        let f: Vec<&str> = line.trim_end().split(',').collect();
        if f.len() < 9 {
            return None;
        }
        Some(PdcpRecord {
            t_ns: f[0].parse().ok()?,
            t_rx_ns: f[1].parse().ok()?,
            dir: f[2].parse().ok()?,
            drb: f[3].parse().ok()?,
            sn_bits: f[4].parse().ok()?,
            count: f[5].parse().ok()?,
            sdu_len: f[6].parse().ok()?,
            fp: (!f[7].is_empty())
                .then(|| u64::from_str_radix(f[7], 16).ok())
                .flatten(),
            discarded: f[8] == "1",
            teid: f.get(9).and_then(|v| v.parse().ok()),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_row_comes_back() {
        let r = PdcpRecord {
            dir: 1,
            t_ns: 5,
            t_rx_ns: 3,
            drb: 1,
            sn_bits: 18,
            count: 77,
            sdu_len: 1400,
            fp: Some(0xabcdef),
            discarded: true,
            teid: Some(0x3a7e),
        };
        assert_eq!(PdcpRecord::parse(&r.csv()), Some(r.clone()));
        let none = PdcpRecord {
            fp: None,
            teid: None,
            ..r
        };
        assert_eq!(PdcpRecord::parse(&none.csv()), Some(none));
        assert_eq!(CSV_HEADER.split(',').count(), 10);
    }
}
