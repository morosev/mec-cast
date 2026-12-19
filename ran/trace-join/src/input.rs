//! A run folder's rows, read back: the taps' `packets.csv`, and the DU's and
//! CU-UP's `trace.rtr.zst` (the DU's PDU rows derived as its collector derives them).

use std::collections::HashMap;
use std::io;
use std::path::Path;

use ran_collector::pdcp::Bearers;
use ran_collector::trace;

use crate::{Datagram, Encap, Frame, PdcpRow, PduSummary, TapRow};

/// One `packets.csv` line, by the file's own header.
pub struct TapCsv {
    cols: HashMap<String, usize>,
}

impl TapCsv {
    pub fn new(header: &str) -> Self {
        TapCsv {
            cols: header
                .trim_end()
                .split(',')
                .enumerate()
                .map(|(i, c)| (c.to_string(), i))
                .collect(),
        }
    }

    /// One row; None when it has no usable time.
    pub fn row(&self, line: &str) -> Option<TapRow> {
        let f: Vec<&str> = line.trim_end().split(',').collect();
        let get = |name: &str| {
            self.cols
                .get(name)
                .and_then(|i| f.get(*i))
                .copied()
                .filter(|v| !v.is_empty())
        };
        let num = |name: &str| get(name).and_then(|v| v.parse::<u64>().ok());
        let frag_off = num("frag_off").unwrap_or(0);
        let mf = num("mf").unwrap_or(0) == 1;
        let datagram = (frag_off > 0 || mf).then(|| Datagram {
            src: get("src").unwrap_or_default().to_string(),
            dst: get("dst").unwrap_or_default().to_string(),
            proto: num("proto").unwrap_or(0) as u8,
            ip_id: num("ip_id").unwrap_or(0) as u32,
        });
        let frame = match (
            get("rtps_writer"),
            num("rtps_sn"),
            num("rtp_ssrc"),
            num("rtp_ts"),
        ) {
            (Some(w), Some(sn), _, _) => Some(Frame::Rtps {
                writer: w.to_string(),
                sn,
            }),
            (_, _, Some(ssrc), Some(ts)) => Some(Frame::Rtp {
                ssrc: ssrc as u32,
                ts: ts as u32,
            }),
            _ => None,
        };
        Some(TapRow {
            t_ns: get("t_ns")?.parse().ok()?,
            site: get("site").unwrap_or_default().to_string(),
            out: match get("dir") {
                Some("out") => Some(true),
                Some("in") => Some(false),
                _ => None,
            },
            encap: match get("encap") {
                Some("gtpu") => Encap::Gtpu,
                Some("f1u") => Encap::F1u,
                _ => Encap::Ip,
            },
            fp: get("fp").and_then(|v| u64::from_str_radix(v, 16).ok()),
            ip_len: num("ip_len").unwrap_or(0) as u32,
            datagram,
            first_fragment: frag_off == 0,
            frame,
            env_seq: num("env_seq"),
            send_ns: get("send_ns").and_then(|v| v.parse().ok()),
            teid: num("teid").map(|v| v as u32),
            pdcp_sn: num("pdcp_sn").map(|v| v as u32),
        })
    }
}

/// Every tap's rows in a run folder (`pkt-*/packets.csv`), by site.
pub fn taps(run_dir: &Path) -> io::Result<Vec<(String, Vec<TapRow>)>> {
    let mut out = Vec::new();
    let mut dirs: Vec<_> = std::fs::read_dir(run_dir)?
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("pkt-"))
        })
        .collect();
    dirs.sort();
    for d in dirs {
        let Ok(text) = std::fs::read_to_string(d.join("packets.csv")) else {
            continue;
        };
        let mut lines = text.lines();
        let Some(header) = lines.next() else { continue };
        let csv = TapCsv::new(header);
        let rows = lines.filter_map(|l| csv.row(l)).collect();
        let site = d.file_name().unwrap().to_string_lossy()[4..].to_string();
        out.push((site, rows));
    }
    Ok(out)
}

/// The CU-UP's PDCP records in a `trace.rtr.zst`.
pub fn pdcp(data: &[u8]) -> Vec<PdcpRow> {
    let mut out = Vec::new();
    let mut bearers = Bearers::default();
    // The records before a bearer's first repeat take its first TEIDs.
    for frame in trace::frames(data) {
        if let Ok((_, records)) = trace::decode(frame) {
            records.iter().for_each(|r| bearers.learn_first(r));
        }
    }
    for frame in trace::frames(data) {
        let Ok((_, records)) = trace::decode(frame) else {
            continue;
        };
        out.extend(
            records
                .iter()
                .filter_map(|r| bearers.feed(r))
                .map(PdcpRow::from),
        );
    }
    out
}

/// The DU's PDU rows of a `trace.rtr.zst`.
pub fn du(data: &[u8]) -> Vec<PduSummary> {
    ran_collector::pdus::from_file(data).0
}
