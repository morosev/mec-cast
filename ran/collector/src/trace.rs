//! The OCUDU fork's trace records: receive them, check them, keep them per run.
//!
//! The fork's exporter (`third_party/ocudu`, `lib/mec_cast_trace`) sends the
//! records of `ran/trace/format.md` (v1) as UDP datagrams to this collector, on
//! its own host. [`TraceTap`] receives them on a thread of its own, separate
//! from the metrics loop, and while a run is recorded writes every datagram to
//! `<run>/ran-<node>/trace.rtr.zst`: datagrams back to back, each prefixed by
//! its length as a little-endian u32, as format.md defines a trace file, and
//! compressed with zstd one frame per second ([`TraceFile`]).
//! `python3 ran/trace/records.py --dump` prints one; [`read_file`] reads one,
//! compressed or not.
//!
//! Every datagram is decoded under format.md's rules before it is kept, and
//! the tap counts what the stream says about itself: datagrams lost between
//! the exporter and here (gaps in `seq`), records the exporter's own queues
//! dropped (its `DROPS` records), and exporter restarts (a new `stream_id`).
//!
//! [`decode`] and [`fields`] are the Rust decoder; `tests/trace_vectors.rs`
//! holds them to `ran/trace/record_vectors.json`, as `records.py` is.

use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::{BufWriter, Read, Write};
use std::net::{SocketAddr, UdpSocket};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde_json::{json, Map, Value};

use crate::pdcp::Bearers;
use crate::pdus::{PduSummary, Reassembler};
use mec_cast_telemetry::rows::RowSender;

pub const MAGIC: &[u8; 4] = b"MCTR";
pub const VERSION: u8 = 1;
pub const DATAGRAM_HEADER: usize = 24;
pub const RECORD_HEADER: usize = 16;

/// Where the DU's exporter sends unless `RAN_TRACE_ADDR` says otherwise.
pub const DEFAULT_DU_ADDR: &str = "127.0.0.1:55610";
/// The CU's: off the DU's, so both collectors can share a host.
pub const DEFAULT_CU_ADDR: &str = "127.0.0.1:55611";

/// A field of a record body, as records.py's struct codes.
#[derive(Clone, Copy, Debug)]
enum Kind {
    U8,
    I8,
    U16,
    I16,
    U32,
    I32,
    U64,
    I64,
    /// `snap`: hex, cut to the record's `snap_len`.
    Snap(usize),
    /// `build`: text, NUL-padded.
    Text(usize),
}

impl Kind {
    fn len(self) -> usize {
        match self {
            Kind::U8 | Kind::I8 => 1,
            Kind::U16 | Kind::I16 => 2,
            Kind::U32 | Kind::I32 => 4,
            Kind::U64 | Kind::I64 => 8,
            Kind::Snap(n) | Kind::Text(n) => n,
        }
    }
}

use Kind::*;

macro_rules! body {
    (slot; $($f:tt)*) => {{
        const B: &[(&str, Kind)] = &[("sfn", U16), ("slot", U8), ("mu", U8), $($f)*];
        B
    }};
    ($($f:tt)*) => {{
        const B: &[(&str, Kind)] = &[$($f)*];
        B
    }};
}

const GRANT: &[(&str, Kind)] = body!(slot;
    ("rnti", U16), ("harq_id", U8), ("new_data", U8), ("rv", U8), ("nof_retx", U8), ("k", U8),
    ("order", U8), ("prb_start", U16), ("prb_len", U16), ("sym_start", U8), ("sym_len", U8),
    ("mcs", U8), ("mcs_table", U8), ("layers", U8), ("_pad", U8), ("olla_cdb", I16),
    ("tbs", U32), ("pending", U32));

const PDCP: &[(&str, Kind)] = body!(
    ("drb", U8),
    ("sn_bits", U8),
    ("discarded", U8),
    ("_pad", U8),
    ("count", U32),
    ("sdu_len", U32),
    ("_pad2", U32),
    ("t_rx_ns", I64),
    ("fp", U64)
);

/// format.md's record types: id, name, body. The same table as records.py's TYPES.
/// A record body's fields, in order.
type Body = &'static [(&'static str, Kind)];

const TYPES: &[(u16, &str, Body)] = &[
    (
        1,
        "STREAM",
        body!(
            ("source", U8),
            ("version", U8),
            ("nof_cells", U8),
            ("_pad", U8),
            ("pid", U32),
            ("build", Text(32))
        ),
    ),
    (2, "SLOT_CLOCK", body!(slot; ("hfn", U16), ("_pad", U16))),
    (3, "DL_GRANT", GRANT),
    (4, "UL_GRANT", GRANT),
    (
        5,
        "DL_GRANT_LC",
        body!(slot; ("rnti", U16), ("harq_id", U8), ("lcid", U8), ("bytes", U32)),
    ),
    (
        6,
        "CRC",
        body!(slot; ("rnti", U16), ("harq_id", U8), ("ok", U8), ("sinr_cdb", I16),
        ("_pad", U16)),
    ),
    (
        7,
        "HARQ_ACK",
        body!(slot; ("rnti", U16), ("harq_id", U8), ("ack", U8)),
    ),
    (8, "SR", body!(slot; ("rnti", U16), ("_pad", U16))),
    (
        9,
        "BSR",
        body!(slot; ("rnti", U16), ("kind", U8), ("lcg", U8), ("bytes", U32)),
    ),
    (
        10,
        "PHR",
        body!(slot; ("rnti", U16), ("ph_db", I8), ("pcmax_dbm", I8)),
    ),
    (
        11,
        "MAC_SDU",
        body!(slot; ("rnti", U16), ("harq_id", U8), ("dir", U8), ("lcid", U8),
        ("snap_len", U8), ("len", U16), ("snap", Snap(16))),
    ),
    (
        12,
        "DU_BEARER",
        body!(
            ("rnti", U16),
            ("drb", U8),
            ("lcid", U8),
            ("rlc_mode", U8),
            ("rlc_sn_bits", U8),
            ("_pad", U16),
            ("f1u_ul_teid", U32),
            ("f1u_dl_teid", U32)
        ),
    ),
    (13, "PDCP_UL", PDCP_UL),
    (14, "PDCP_DL", PDCP),
    (
        15,
        "CU_BEARER",
        body!(
            ("pdu_session", U8),
            ("drb", U8),
            ("_pad", U16),
            ("n3_local_teid", U32),
            ("n3_peer_teid", U32),
            ("f1u_ul_teid", U32),
            ("f1u_dl_teid", U32)
        ),
    ),
    (
        16,
        "DROPS",
        body!(
            ("ring", U16),
            ("_pad", U16),
            ("dropped", U32),
            ("pushed", U32)
        ),
    ),
    (
        17,
        "PUSCH_PHY",
        body!(slot; ("rnti", U16), ("harq_id", U8), ("crc_ok", U8), ("nof_cb", U16),
        ("nof_cb_decoded", U16), ("ldpc_iters_x100", U16), ("ldpc_iters_max", U8),
        ("_pad", U8), ("sinr_cdb", I16), ("evm_x1000", U16), ("ta_ns", I32),
        ("t_start_ns", I64)),
    ),
];

/// PDCP_UL has no `discarded`: its byte is padding.
const PDCP_UL: &[(&str, Kind)] = body!(
    ("drb", U8),
    ("sn_bits", U8),
    ("_pad", U16),
    ("count", U32),
    ("sdu_len", U32),
    ("_pad2", U32),
    ("t_rx_ns", I64),
    ("fp", U64)
);

pub const STREAM: u16 = 1;
pub const DROPS: u16 = 16;

fn layout(type_id: u16) -> Option<(&'static str, &'static [(&'static str, Kind)])> {
    TYPES
        .iter()
        .find(|(id, _, _)| *id == type_id)
        .map(|(_, name, body)| (*name, *body))
}

/// A record's name, for a type this decoder knows.
pub fn type_name(type_id: u16) -> Option<&'static str> {
    layout(type_id).map(|(name, _)| name)
}

/// Where a known type's field starts in its record, header included.
pub fn field_offset(type_id: u16, field: &str) -> Option<usize> {
    let (_, body) = layout(type_id)?;
    let mut at = RECORD_HEADER;
    for (name, kind) in body {
        if *name == field {
            return Some(at);
        }
        at += kind.len();
    }
    None
}

/// A known type's length in bytes, header included.
pub fn size(type_id: u16) -> Option<usize> {
    layout(type_id)
        .map(|(_, body)| RECORD_HEADER + body.iter().map(|(_, k)| k.len()).sum::<usize>())
}

/// Every known type's name and length: record_vectors.json's "sizes".
pub fn sizes() -> Vec<(&'static str, usize)> {
    TYPES
        .iter()
        .map(|(id, name, _)| (*name, size(*id).unwrap_or(0)))
        .collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DatagramHeader {
    pub source: u8,
    pub nof_records: u16,
    pub stream_id: u32,
    pub seq: u32,
    pub t_ns: i64,
}

/// One record, as it sits in its datagram.
#[derive(Clone, Copy, Debug)]
pub struct Record<'a> {
    pub type_id: u16,
    pub ue: u16,
    pub cell: u8,
    pub flags: u8,
    pub t_ns: i64,
    /// The whole record, header included.
    pub raw: &'a [u8],
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Malformed(pub String);

impl std::fmt::Display for Malformed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

fn u16_at(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}
fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().unwrap())
}
fn i64_at(b: &[u8], at: usize) -> i64 {
    i64::from_le_bytes(b[at..at + 8].try_into().unwrap())
}
fn u64_at(b: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(b[at..at + 8].try_into().unwrap())
}

/// A datagram's header and records, under format.md's rules: a record of an
/// unknown type is returned and may be skipped; an impossible length, a known
/// type shorter than its layout, or bytes after the last record make the whole
/// datagram malformed.
pub fn decode(data: &[u8]) -> Result<(DatagramHeader, Vec<Record<'_>>), Malformed> {
    if data.len() < DATAGRAM_HEADER {
        return Err(Malformed("shorter than the datagram header".into()));
    }
    if &data[..4] != MAGIC {
        return Err(Malformed("bad magic".into()));
    }
    if data[4] != VERSION {
        return Err(Malformed(format!(
            "version {}, this decoder reads {VERSION}",
            data[4]
        )));
    }
    let head = DatagramHeader {
        source: data[5],
        nof_records: u16_at(data, 6),
        stream_id: u32_at(data, 8),
        seq: u32_at(data, 12),
        t_ns: i64_at(data, 16),
    };
    let mut records = Vec::with_capacity(head.nof_records as usize);
    let mut at = DATAGRAM_HEADER;
    for i in 0..head.nof_records {
        if at + RECORD_HEADER > data.len() {
            return Err(Malformed(format!("record {i}: header past the end")));
        }
        let type_id = u16_at(data, at);
        let len = u16_at(data, at + 2) as usize;
        if len < RECORD_HEADER || !len.is_multiple_of(4) || at + len > data.len() {
            return Err(Malformed(format!("record {i}: length {len}")));
        }
        if let Some(need) = size(type_id) {
            if len < need {
                return Err(Malformed(format!(
                    "record {i}: {} needs {need} bytes, has {len}",
                    type_name(type_id).unwrap_or("?")
                )));
            }
        }
        records.push(Record {
            type_id,
            ue: u16_at(data, at + 4),
            cell: data[at + 6],
            flags: data[at + 7],
            t_ns: i64_at(data, at + 8),
            raw: &data[at..at + len],
        });
        at += len;
    }
    if at != data.len() {
        return Err(Malformed(format!(
            "{} bytes after the last record",
            data.len() - at
        )));
    }
    Ok((head, records))
}

/// A known record's fields as records.py's `decode_record` gives them: the
/// header's, then the body's, padding left out. `None` for an unknown type.
pub fn fields(rec: &Record<'_>) -> Option<Map<String, Value>> {
    let (name, body) = layout(rec.type_id)?;
    let mut out = Map::new();
    out.insert("type".into(), json!(name));
    out.insert("ue".into(), json!(rec.ue));
    out.insert("cell".into(), json!(rec.cell));
    out.insert("flags".into(), json!(rec.flags));
    out.insert("t_ns".into(), json!(rec.t_ns));
    let b = rec.raw;
    let mut at = RECORD_HEADER;
    for (field, kind) in body {
        let value = match kind {
            U8 => json!(b[at]),
            I8 => json!(b[at] as i8),
            U16 => json!(u16_at(b, at)),
            I16 => json!(u16_at(b, at) as i16),
            U32 => json!(u32_at(b, at)),
            I32 => json!(u32_at(b, at) as i32),
            U64 => json!(u64_at(b, at)),
            I64 => json!(i64_at(b, at)),
            Snap(n) => {
                let keep = out.get("snap_len").and_then(Value::as_u64).unwrap_or(0) as usize;
                let hex: String = b[at..at + (*n).min(keep)]
                    .iter()
                    .map(|x| format!("{x:02x}"))
                    .collect();
                json!(hex)
            }
            Text(n) => {
                let raw = &b[at..at + n];
                let end = raw.iter().position(|c| *c == 0).unwrap_or(raw.len());
                json!(String::from_utf8_lossy(&raw[..end]))
            }
        };
        if !field.starts_with("_pad") {
            out.insert((*field).into(), value);
        }
        at += kind.len();
    }
    Some(out)
}

/// What one exporter stream told the tap, for the run being recorded or in total.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TraceStats {
    pub datagrams: u64,
    pub records: u64,
    /// Datagrams that broke format.md's rules: not kept.
    pub malformed: u64,
    /// Datagrams missing from a stream's `seq`: lost between the exporter and here.
    pub lost: u64,
    /// Records the exporter's queues dropped, from its `DROPS` records.
    pub exporter_dropped: u64,
    /// Exporter streams seen: more than one means the DU or CU restarted.
    pub streams: u64,
    /// Bytes kept, as framed before compression.
    pub bytes_written: u64,
    /// Datagrams queued and zstd frames that failed to reach the file.
    pub write_errors: u64,
    /// PDCP PDUs the DU's reassembly completed, and those it let go incomplete.
    pub pdus: u64,
    pub pdus_incomplete: u64,
}

impl TraceStats {
    fn minus(self, base: TraceStats) -> TraceStats {
        TraceStats {
            datagrams: self.datagrams - base.datagrams,
            records: self.records - base.records,
            malformed: self.malformed - base.malformed,
            lost: self.lost - base.lost,
            exporter_dropped: self.exporter_dropped.saturating_sub(base.exporter_dropped),
            streams: self.streams - base.streams,
            bytes_written: self.bytes_written - base.bytes_written,
            write_errors: self.write_errors - base.write_errors,
            pdus: self.pdus - base.pdus,
            pdus_incomplete: self.pdus_incomplete - base.pdus_incomplete,
        }
    }

    /// The admin's counters, `trace_*`: integers, as protocol.py wants them.
    pub fn counters(&self, into: &mut Value) {
        into["trace_datagrams"] = json!(self.datagrams);
        into["trace_records"] = json!(self.records);
        into["trace_malformed"] = json!(self.malformed);
        into["trace_lost"] = json!(self.lost);
        into["trace_exporter_dropped"] = json!(self.exporter_dropped);
        into["trace_streams"] = json!(self.streams);
        into["trace_write_errors"] = json!(self.write_errors);
        into["trace_pdus"] = json!(self.pdus);
        into["trace_pdus_incomplete"] = json!(self.pdus_incomplete);
    }
}

struct Stream {
    last_seq: u32,
    /// The latest `dropped` of each of the exporter's rings.
    dropped: HashMap<u16, u32>,
}

#[derive(Default)]
struct Shared {
    file: Option<TraceFile>,
    total: TraceStats,
    /// `total` when the run being recorded started.
    run_base: TraceStats,
    streams: HashMap<u32, Stream>,
    build: String,
    /// The DU's PDCP PDUs, rebuilt from its MAC_SDU records: None at the CU.
    pdus: Option<Reassembler>,
    pdu_file: Option<BufWriter<File>>,
    rows: Vec<PduSummary>,
    /// trace-join, live: the DU's PDU rows, or the CU-UP's PDCP records.
    join: Option<RowSender>,
    /// The CU-UP's F1-U TEIDs, for its PDCP rows.
    bearers: Bearers,
}

impl Shared {
    /// Count the rows the reassembly let go, and keep them while a run is recorded.
    fn write_rows(&mut self) {
        if self.rows.is_empty() {
            return;
        }
        if let Some(re) = self.pdus.as_mut() {
            re.count(&self.rows);
            self.total.pdus = re.stats.complete;
            self.total.pdus_incomplete = re.stats.incomplete;
        }
        if let Some(join) = self.join.as_mut() {
            for r in &self.rows {
                join.push(&r.csv());
            }
        }
        if let Some(f) = self.pdu_file.as_mut() {
            for r in &self.rows {
                if writeln!(f, "{}", r.csv()).is_err() {
                    self.total.write_errors += 1;
                    break;
                }
            }
        }
        self.rows.clear();
    }

    fn exporter_dropped(&self) -> u64 {
        self.streams
            .values()
            .flat_map(|s| s.dropped.values())
            .map(|d| u64::from(*d))
            .sum()
    }

    fn take(&mut self, data: &[u8]) {
        let (head, records) = match decode(data) {
            Ok(d) => d,
            Err(_) => {
                self.total.malformed += 1;
                return;
            }
        };
        self.total.datagrams += 1;
        self.total.records += records.len() as u64;
        let fresh = !self.streams.contains_key(&head.stream_id);
        let stream = self.streams.entry(head.stream_id).or_insert(Stream {
            last_seq: head.seq.wrapping_sub(1),
            dropped: HashMap::new(),
        });
        if fresh {
            self.total.streams += 1;
            // A datagram lost before the first one seen is not knowable.
            if head.seq != 0 {
                stream.last_seq = head.seq.wrapping_sub(1);
            }
        }
        let gap = head.seq.wrapping_sub(stream.last_seq);
        // A gap that large is a reordered or repeated datagram, not loss.
        if gap > 1 && gap < 1 << 31 {
            self.total.lost += u64::from(gap - 1);
        }
        if gap < 1 << 31 {
            stream.last_seq = head.seq;
        }
        for r in &records {
            match r.type_id {
                DROPS => {
                    stream.dropped.insert(u16_at(r.raw, 16), u32_at(r.raw, 20));
                }
                STREAM if self.build.is_empty() || fresh => {
                    if let Some(Value::String(b)) = fields(r).and_then(|f| f.get("build").cloned())
                    {
                        self.build = b;
                    }
                }
                _ => {}
            }
        }
        if let Some(re) = self.pdus.as_mut() {
            for r in &records {
                re.feed(r, &mut self.rows);
            }
        } else if let Some(join) = self.join.as_mut() {
            for r in &records {
                if let Some(p) = self.bearers.feed(r) {
                    join.push(&p.csv());
                }
            }
        }
        self.write_rows();
        self.total.exporter_dropped = self.exporter_dropped();
        if let Some(file) = self.file.as_mut() {
            match file.push(data) {
                Ok(()) => self.total.bytes_written += 4 + data.len() as u64,
                // A full disk must not stop the run: the metrics still flow.
                Err(_) => self.total.write_errors += 1,
            }
        }
    }
}

/// The trace receiver: one thread on one UDP socket, recording into the run
/// that [`TraceTap::start`] names. Cheap to clone; all clones share the thread.
#[derive(Clone)]
pub struct TraceTap {
    shared: Arc<Mutex<Shared>>,
    addr: SocketAddr,
    thread: Arc<Mutex<Option<JoinHandle<()>>>>,
}

/// The trace file's name in a run's `ran-<node>/` folder.
pub const FILE_NAME: &str = "trace.rtr.zst";
/// Its name before it was compressed: runs recorded then still read.
pub const PLAIN_FILE_NAME: &str = "trace.rtr";
/// zstd's level: its fastest, a third of the size on this data.
const ZSTD_LEVEL: i32 = 1;
/// A frame is written at the latest when this much is waiting.
const FRAME_MAX: usize = 8 << 20;
const ZSTD_MAGIC: [u8; 4] = [0x28, 0xb5, 0x2f, 0xfd];

/// A trace file being written: the datagrams of each second, framed as
/// format.md says, become one zstd frame appended to the file. Concatenated
/// frames are one valid zstd stream; a crash loses the second not yet written.
pub struct TraceFile {
    file: File,
    pending: Vec<u8>,
}

impl TraceFile {
    pub fn append(path: &Path) -> std::io::Result<TraceFile> {
        let file = OpenOptions::new().create(true).append(true).open(path)?;
        Ok(TraceFile {
            file,
            pending: Vec::with_capacity(1 << 20),
        })
    }

    /// Queue one datagram; it reaches the file at the next [`flush`](Self::flush).
    pub fn push(&mut self, datagram: &[u8]) -> std::io::Result<()> {
        self.pending
            .extend_from_slice(&(datagram.len() as u32).to_le_bytes());
        self.pending.extend_from_slice(datagram);
        if self.pending.len() >= FRAME_MAX {
            self.flush()?;
        }
        Ok(())
    }

    /// Write what is queued as one zstd frame.
    pub fn flush(&mut self) -> std::io::Result<()> {
        if self.pending.is_empty() {
            return Ok(());
        }
        let frame = zstd::bulk::compress(&self.pending, ZSTD_LEVEL);
        self.pending.clear();
        self.file.write_all(&frame?)
    }
}

/// A trace file's framed datagrams, whether it is zstd (by its magic) or
/// plain. A compressed file cut short, by a crash, yields what was whole.
pub fn read_file(path: &Path) -> std::io::Result<Vec<u8>> {
    let raw = std::fs::read(path)?;
    if !raw.starts_with(&ZSTD_MAGIC) {
        return Ok(raw);
    }
    let mut out = Vec::new();
    let mut dec = zstd::stream::read::Decoder::new(&raw[..])?;
    if let Err(e) = dec.read_to_end(&mut out) {
        if out.is_empty() {
            return Err(e);
        }
        eprintln!(
            "[ran-collector] {}: {e}; read what was whole",
            path.display()
        );
    }
    Ok(out)
}

/// The run folder's trace file: the compressed one, or one from before.
pub fn find_file(node_dir: &Path) -> std::path::PathBuf {
    let zst = node_dir.join(FILE_NAME);
    if zst.exists() {
        zst
    } else {
        node_dir.join(PLAIN_FILE_NAME)
    }
}
/// The DU's PDU rows, beside it.
pub const PDU_FILE_NAME: &str = "pdus.csv";

impl TraceTap {
    /// Bind `addr` and start receiving. Datagrams arriving while no run is
    /// recorded are checked and counted, and not kept.
    /// With `pdus` (the DU), it also rebuilds each PDCP PDU and keeps one row
    /// per PDU in the run's `pdus.csv` ([`crate::pdus`]).
    ///
    /// With `join` (trace-join's address, `TRACE_JOIN_ADDR`), the run's rows
    /// also go there as they come: the DU's PDU rows, or the CU-UP's PDCP
    /// records ([`crate::pdcp`]), named by `source`.
    pub fn spawn(
        addr: &str,
        pdus: bool,
        join: Option<(&str, &str)>,
        stop: Arc<AtomicBool>,
    ) -> std::io::Result<TraceTap> {
        // A join address that does not resolve costs the live join, not the
        // run: the trace file is the record (pkt-tap does the same).
        let join = join.and_then(|(to, source)| {
            let (kind, header) = if pdus {
                ("pdu", crate::pdus::CSV_HEADER)
            } else {
                ("pdcp", crate::pdcp::CSV_HEADER)
            };
            RowSender::new(to, kind, source, header)
                .map_err(|e| {
                    eprintln!(
                        "[ran-collector] TRACE_JOIN_ADDR {to}: {e}; trace rows go to the file only"
                    );
                })
                .ok()
        });
        let socket = UdpSocket::bind(addr)?;
        socket.set_read_timeout(Some(Duration::from_millis(200)))?;
        set_receive_buffer(&socket, 4 << 20);
        let local = socket.local_addr()?;
        let shared = Arc::new(Mutex::new(Shared {
            pdus: pdus.then(Reassembler::new),
            join,
            ..Shared::default()
        }));
        let thread = {
            let shared = Arc::clone(&shared);
            std::thread::Builder::new()
                .name("trace-tap".into())
                .spawn(move || receive(socket, shared, stop))?
        };
        Ok(TraceTap {
            shared,
            addr: local,
            thread: Arc::new(Mutex::new(Some(thread))),
        })
    }

    /// The bound address: where the exporter must send.
    pub fn local_addr(&self) -> SocketAddr {
        self.addr
    }

    /// Whether its rows also go to trace-join.
    pub fn joins(&self) -> bool {
        self.shared
            .lock()
            .map(|s| s.join.is_some())
            .unwrap_or(false)
    }

    /// Start keeping datagrams in `<out_dir>/trace.rtr.zst`, appending as
    /// the other run files do. Stops a previous run's file first.
    pub fn start(&self, out_dir: &Path, run_id: &str) -> std::io::Result<()> {
        let file = TraceFile::append(&out_dir.join(FILE_NAME))?;
        let mut s = self.shared.lock().unwrap();
        if let Some(mut old) = s.file.take() {
            let _ = old.flush();
        }
        if let Some(mut old) = s.pdu_file.take() {
            let _ = old.flush();
        }
        if s.pdus.is_some() {
            let path = out_dir.join(PDU_FILE_NAME);
            let fresh = std::fs::metadata(&path).map_or(true, |m| m.len() == 0);
            let mut f = BufWriter::new(OpenOptions::new().create(true).append(true).open(path)?);
            if fresh {
                writeln!(f, "{}", crate::pdus::CSV_HEADER)?;
            }
            s.pdu_file = Some(f);
        }
        s.file = Some(file);
        s.run_base = s.total;
        if let Some(join) = s.join.as_mut() {
            join.set_run(run_id);
        }
        Ok(())
    }

    /// Stop keeping datagrams; the run's accounting.
    pub fn stop(&self) -> TraceStats {
        let mut s = self.shared.lock().unwrap();
        // The PDUs still open go into this run's file, as they stand.
        let s = &mut *s;
        if let Some(re) = s.pdus.as_mut() {
            re.finish(&mut s.rows);
        }
        s.write_rows();
        if let Some(join) = s.join.as_mut() {
            join.set_run("");
        }
        if let Some(mut file) = s.pdu_file.take() {
            let _ = file.flush();
        }
        if let Some(mut file) = s.file.take() {
            if file.flush().is_err() {
                s.total.write_errors += 1;
            }
        }
        s.total.minus(s.run_base)
    }

    /// The run's accounting so far, or since the process started when idle.
    pub fn stats(&self) -> TraceStats {
        let s = self.shared.lock().unwrap();
        if s.file.is_some() {
            s.total.minus(s.run_base)
        } else {
            s.total
        }
    }

    /// The exporter's build string, from its latest new stream's `STREAM` record.
    pub fn build(&self) -> String {
        self.shared.lock().unwrap().build.clone()
    }

    /// Wait for the receiver to end (after `stop` was set).
    pub fn join(&self) {
        if let Some(t) = self.thread.lock().unwrap().take() {
            let _ = t.join();
        }
    }
}

fn receive(socket: UdpSocket, shared: Arc<Mutex<Shared>>, stop: Arc<AtomicBool>) {
    let mut buf = vec![0u8; 65_536];
    let mut last_flush = Instant::now();
    while !stop.load(Ordering::SeqCst) {
        match socket.recv(&mut buf) {
            Ok(n) => {
                let mut s = shared.lock().unwrap();
                s.take(&buf[..n]);
                if let Some(join) = s.join.as_mut() {
                    join.flush_if_due(Duration::from_millis(100));
                }
            }
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) => {}
            Err(e) => {
                eprintln!("[ran-collector] trace socket: {e}");
                std::thread::sleep(Duration::from_millis(200));
            }
        }
        if last_flush.elapsed() >= Duration::from_secs(1) {
            last_flush = Instant::now();
            let mut s = shared.lock().unwrap();
            let s = &mut *s;
            if let Some(f) = s.file.as_mut() {
                if f.flush().is_err() {
                    s.total.write_errors += 1;
                }
            }
            if let Some(f) = s.pdu_file.as_mut() {
                let _ = f.flush();
            }
        }
    }
    let mut s = shared.lock().unwrap();
    let s = &mut *s;
    if let Some(f) = s.file.as_mut() {
        if f.flush().is_err() {
            s.total.write_errors += 1;
        }
    }
}

/// A larger receive buffer rides out the sender's bursts (one per flush
/// period). Best effort: the kernel caps it at net.core.rmem_max.
fn set_receive_buffer(socket: &UdpSocket, bytes: i32) {
    #[cfg(unix)]
    {
        use std::os::unix::io::AsRawFd;
        // SAFETY: setsockopt on a socket this function borrows, with a valid int.
        unsafe {
            libc::setsockopt(
                socket.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_RCVBUF,
                &bytes as *const i32 as *const libc::c_void,
                std::mem::size_of::<i32>() as libc::socklen_t,
            );
        }
    }
    #[cfg(not(unix))]
    let _ = (socket, bytes);
}

/// The trace files of a run folder, one datagram at a time: the framing of
/// format.md. Stops at the first truncated frame.
pub fn frames(data: &[u8]) -> impl Iterator<Item = &[u8]> {
    let mut at = 0usize;
    std::iter::from_fn(move || {
        if at + 4 > data.len() {
            return None;
        }
        let n = u32_at(data, at) as usize;
        if at + 4 + n > data.len() {
            return None;
        }
        let frame = &data[at + 4..at + 4 + n];
        at += 4 + n;
        Some(frame)
    })
}
