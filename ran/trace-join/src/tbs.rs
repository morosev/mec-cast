//! The application frames each transmission carried: `tbs.csv`'s last columns.
//!
//! A PDCP PDU's row names the grants of the TBs that carried it, and its
//! journey names its frame. Offline only, as `tbs.csv` is.

use std::collections::HashMap;

use ran_collector::tbs::TbRow;

use crate::{Frame, FrameRow, Journey};

/// Follow `ran_collector::tbs::CSV_HEADER`'s columns.
pub const FRAME_COLUMNS: &str = "frame,env_seq";

/// One transmission's frames, oldest data first; none for a TB without
/// application data, or whose contents the DU never decoded.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TbFrames {
    pub frames: Vec<Frame>,
    /// `TimingEnvelope.seq` of those frames that have one.
    pub env_seqs: Vec<u64>,
}

impl TbFrames {
    /// Both columns, each space-separated.
    pub fn csv(&self) -> String {
        let frames: Vec<String> = self.frames.iter().map(Frame::to_string).collect();
        let seqs: Vec<String> = self.env_seqs.iter().map(u64::to_string).collect();
        format!("{},{}", frames.join(" "), seqs.join(" "))
    }
}

/// Each of `tbs`'s frames, in the same order.
///
/// Only the attempt that carried a `MAC_SDU` is named by the PDUs. The other
/// attempts of its HARQ chain sent the same TB, so they get the same frames:
/// uplink the failed ones before it, downlink the retransmissions after it.
pub fn frames_of(tbs: &[TbRow], journeys: &[Journey], frames: &[FrameRow]) -> Vec<TbFrames> {
    // Attempts of one TB share a chain; new data on a HARQ process starts one.
    let mut chain_of = Vec::with_capacity(tbs.len());
    let mut chains: Vec<Vec<Frame>> = Vec::new();
    let mut current: HashMap<(u8, u8, u16, u8), usize> = HashMap::new();
    let mut by_grant = HashMap::new();
    for tb in tbs {
        let process = (tb.dir, tb.cell, tb.rnti, tb.harq_id);
        if tb.new_data || !current.contains_key(&process) {
            current.insert(process, chains.len());
            chains.push(Vec::new());
        }
        let chain = current[&process];
        chain_of.push(chain);
        by_grant.insert((process, tb.t_ns), chain);
    }

    let mut carried: Vec<_> = journeys
        .iter()
        .filter_map(|j| {
            let frame = j.frame.as_ref().filter(|f| f.is_application())?;
            Some((j.du.as_ref()?, frame))
        })
        .collect();
    carried.sort_by_key(|(du, _)| (du.t_first_ns, du.rlc_sn));
    for (du, frame) in carried {
        for &(harq, t_ns) in &du.grants {
            if let Some(&chain) = by_grant.get(&((du.dir, du.cell, du.rnti, harq), t_ns)) {
                if !chains[chain].contains(frame) {
                    chains[chain].push(frame.clone());
                }
            }
        }
    }

    // Only a frame's first packet has its seq, so it comes from the frame.
    let seqs: HashMap<&Frame, u64> = frames
        .iter()
        .filter_map(|f| Some((&f.frame, f.env_seq?)))
        .collect();
    chain_of
        .into_iter()
        .map(|chain| TbFrames {
            env_seqs: chains[chain]
                .iter()
                .filter_map(|f| seqs.get(f).copied())
                .collect(),
            frames: chains[chain].clone(),
        })
        .collect()
}
