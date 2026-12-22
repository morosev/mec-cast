//! The RAN metrics tap (Phase RAN-1: observe, don't control).
//!
//! OCUDU's DU and CU (srsRAN Project's successor) emit their metrics as JSON
//! reports: the DU per-UE MAC/scheduler KPIs (MCS, PRB utilization, HARQ
//! retx, BSR, CQI, SNR, throughput) plus cell counters, the CU its PDCP, F1-U
//! and control-plane layers. One collector runs beside each of them
//! (`RAN_NODE=du|cu`, [`RanNode`]). This collector:
//!
//! 1. stamps every datagram's arrival on the shared telemetry clock and
//!    records it (kind=Event, site=SITE_RAN) to the per-run CSV — the
//!    arrival cadence itself is a health signal;
//! 2. wraps each parsed KPI object into a logging-service entry
//!    (`service: "mec-cast-ran"`, `trace_id: run_id`, KPIs under
//!    `context.kpi`) and POSTs them in 1 s batches.
//!
//! Parsing is deliberately lenient — the metrics schema varies by version,
//! so anything that is a JSON object is forwarded verbatim under
//! `context.kpi`; only non-JSON datagrams are counted as malformed and
//! dropped.
//!
//! The reports arrive over UDP or the `remote_control` WebSocket, whichever
//! the release speaks — see [`source`].

#[cfg(feature = "admin")]
use mec_cast_telemetry::admin;
pub mod normalise;
pub mod pdcp;
pub mod pdus;
pub mod source;
pub mod tbs;
pub mod trace;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use mec_cast_telemetry::{
    Clock, Modality, PtpMonitor, RealtimeClock, RecorderConfig, Sample, SampleKind, TimingEnvelope,
};
use serde_json::{json, Value};

pub use source::{MetricsSource, SourceKind, Transport};

/// `site` tag for RAN samples in the shared CSV schema.
pub const SITE_RAN: u8 = 2;

/// Which RAN component this collector sits beside: OCUDU's DU (`odu`) or CU
/// (`ocu`). It is the collector's admin node type and names its run folder,
/// so a DU and a CU collector never write into each other's files when
/// `scripts/collect-runs.sh` merges their hosts' runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RanNode {
    Du,
    Cu,
}

impl RanNode {
    /// `RAN_NODE`: `du` (the default, for an empty value) or `cu`.
    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "" | "du" => Ok(RanNode::Du),
            "cu" => Ok(RanNode::Cu),
            other => Err(format!("RAN_NODE={other:?}: expected du or cu")),
        }
    }

    /// The admin's node type, and `context.ran_node` on every entry.
    pub fn as_str(self) -> &'static str {
        match self {
            RanNode::Du => "du",
            RanNode::Cu => "cu",
        }
    }

    /// The run-directory leaf, reported to the admin as `params.out_leaf`.
    pub fn leaf(self) -> &'static str {
        match self {
            RanNode::Du => "ran-du",
            RanNode::Cu => "ran-cu",
        }
    }

    /// Where this component's trace exporter sends unless RAN_TRACE_ADDR
    /// says otherwise (deploy/local-5g/*_zmq.yaml, deploy/lab/ocudu/*.mec-cast.yml).
    pub fn default_trace_addr(self) -> &'static str {
        match self {
            RanNode::Du => trace::DEFAULT_DU_ADDR,
            RanNode::Cu => trace::DEFAULT_CU_ADDR,
        }
    }

    /// Where this component's `remote_control` listens unless
    /// RAN_METRICS_WS says otherwise.
    pub fn default_ws(self) -> &'static str {
        match self {
            RanNode::Du => source::DEFAULT_WS,
            RanNode::Cu => source::DEFAULT_CU_WS,
        }
    }
}

pub struct CollectorConfig {
    pub run_id: String,
    /// The component this collector reads (`RAN_NODE`).
    pub node: RanNode,
    pub logging_url: Option<String>,
    /// The runs base directory. Each run writes `<runs_dir>/<run_id>/ran-du/`
    /// (or `ran-cu/`), derived per session — a collector driven by the admin records many
    /// runs in one process, so the directory cannot be fixed at startup.
    pub runs_dir: PathBuf,
    /// PHC device for `ptp.reliable` (`PTP_DEVICE`). `None` disables it.
    pub ptp_device: Option<String>,
    /// Keep every report verbatim in `<run>/ran-<node>/reports.jsonl`
    /// (`RAN_RAW_REPORTS`, on by default). This is the local record of the
    /// deep source — the logging service holds the same reports, but a run
    /// directory should be whole without it — and it is how a lab capture
    /// becomes a test fixture: copy the file.
    pub raw_reports: bool,
    /// Send each report to the logging service (`RAN_LOGGING`, on by
    /// default). Off, the run directory is still written in full; only the
    /// upload stops. Independent of the xApp's own switch (`KPM_LOGGING`):
    /// either source can feed the logging service alone, so the database
    /// keeps radio data on a deployment with no RIC at all.
    pub log_metrics: bool,
    /// Flush the KPI batch at this interval (or at `max_batch`).
    pub flush_interval: Duration,
    pub max_batch: usize,
    /// The OCUDU fork's trace records (`RAN_TRACE_ADDR`): each run keeps them
    /// in `trace.rtr.zst`. `None` when switched off.
    pub trace: Option<trace::TraceTap>,
}

impl CollectorConfig {
    pub fn new(run_id: impl Into<String>, runs_dir: impl Into<PathBuf>) -> Self {
        Self {
            run_id: run_id.into(),
            node: RanNode::Du,
            logging_url: None,
            runs_dir: runs_dir.into(),
            ptp_device: None,
            raw_reports: true,
            log_metrics: true,
            flush_interval: Duration::from_secs(1),
            max_batch: 100,
            trace: None,
        }
    }
}

impl CollectorConfig {
    /// What the admin shows as the node's `logging`: `on`, `off` (switched
    /// off with RAN_LOGGING=0) or `no-url` (no LOGGING_URL to send to).
    pub fn logging_state(&self) -> &'static str {
        match (self.log_metrics, &self.logging_url) {
            (false, _) => "off",
            (true, None) => "no-url",
            (true, Some(_)) => "on",
        }
    }
}

/// Where one run's output lands: `<runs_dir>/<run_id>/ran-du/` or `ran-cu/`,
/// the leaf the collector reports to the admin's manifest as `out_leaf`.
pub fn run_dir(runs_dir: &Path, run_id: &str, node: RanNode) -> PathBuf {
    runs_dir.join(run_id).join(node.leaf())
}

/// 16-byte trace id for a run: the UUID's bytes when `run_id` is a UUID —
/// exactly what the ROS nodes put on the wire (`run_trace_id` in
/// `publisher_node.py`) — otherwise its first 16 bytes, zero-padded.
pub fn trace_id(run_id: &str) -> [u8; 16] {
    let hex: Vec<u8> = run_id.bytes().filter(|b| *b != b'-').collect();
    let dashed_ok = run_id.len() == 36
        && [8, 13, 18, 23]
            .iter()
            .all(|&i| run_id.as_bytes()[i] == b'-');
    if (dashed_ok || run_id.len() == 32) && hex.len() == 32 {
        let mut out = [0u8; 16];
        let parsed = (0..16).all(|i| {
            std::str::from_utf8(&hex[2 * i..2 * i + 2])
                .ok()
                .and_then(|h| u8::from_str_radix(h, 16).ok())
                .map(|b| out[i] = b)
                .is_some()
        });
        if parsed {
            return out;
        }
    }
    let mut out = [0u8; 16];
    let src = run_id.as_bytes();
    let n = src.len().min(16);
    out[..n].copy_from_slice(&src[..n]);
    out
}

/// The DU's or CU's own timestamp for a report, in ns since the epoch
/// (`gnb_ts_ns` in the data model: the gNB is the 3GPP node they form).
///
/// srsRAN has written it two ways: seconds as a number (`1754500000.123`,
/// older releases) and an ISO-8601 string with no zone
/// (`2025-11-04T15:51:26.845`, current docs). A zoneless string is read as
/// UTC; a DU or CU host on local time shows up as an offset of whole hours in
/// `network_ns`, which is loud rather than silent. Looked for at the top
/// level, then on the first entry of `cells`.
pub fn report_timestamp_ns(report: &Value) -> Option<i64> {
    let ts = report.get("timestamp").or_else(|| {
        report
            .get("cells")
            .and_then(Value::as_array)
            .and_then(|cells| cells.first())
            .and_then(|cell| cell.get("timestamp"))
    })?;
    match ts {
        // Rounded to the microsecond: an f64 holds epoch seconds to ~1e-7,
        // so nanoseconds would be noise (…123 s reads back as …122999808 ns).
        // srsRAN writes milliseconds.
        Value::Number(n) => n
            .as_f64()
            .filter(|s| s.is_finite() && *s > 0.0)
            .map(|s| (s * 1e6).round() as i64 * 1_000),
        Value::String(text) => parse_iso8601_ns(text),
        _ => None,
    }
}

/// `YYYY-MM-DDTHH:MM:SS[.frac][Z|±HH:MM]`, no dependencies.
fn parse_iso8601_ns(text: &str) -> Option<i64> {
    let text = text.trim();
    let (date, time) = text.split_once(['T', ' '])?;
    let mut d = date.split('-');
    let (y, mo, da): (i64, i64, i64) = (
        d.next()?.parse().ok()?,
        d.next()?.parse().ok()?,
        d.next()?.parse().ok()?,
    );
    // Zone suffix, if any.
    let (clock, offset_s) = if let Some(stripped) = time.strip_suffix('Z') {
        (stripped, 0)
    } else if let Some(pos) = time.rfind(['+', '-']).filter(|&p| p >= 8) {
        let (clock, zone) = time.split_at(pos);
        let sign = if zone.starts_with('-') { -1 } else { 1 };
        let mut z = zone[1..].split(':');
        let zh: i64 = z.next()?.parse().ok()?;
        let zm: i64 = z.next().unwrap_or("0").parse().ok()?;
        (clock, sign * (zh * 3600 + zm * 60))
    } else {
        (time, 0)
    };
    let mut c = clock.split(':');
    let h: i64 = c.next()?.parse().ok()?;
    let mi: i64 = c.next()?.parse().ok()?;
    let sec_text = c.next()?;
    let (whole, frac) = sec_text.split_once('.').unwrap_or((sec_text, ""));
    let sec: i64 = whole.parse().ok()?;
    let frac_ns: i64 = if frac.is_empty() {
        0
    } else {
        let digits: String = frac.chars().take(9).collect();
        let scale = 10i64.pow(9 - digits.len() as u32);
        digits.parse::<i64>().ok()? * scale
    };
    if !(1..=12).contains(&mo) || !(1..=31).contains(&da) || h > 23 || mi > 59 || sec > 60 {
        return None;
    }
    // Howard Hinnant's days_from_civil.
    let y_adj = if mo <= 2 { y - 1 } else { y };
    let era = y_adj.div_euclid(400);
    let yoe = y_adj - era * 400;
    let mp = (mo + 9) % 12;
    let doy = (153 * mp + 2) / 5 + da - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    let secs = days * 86_400 + h * 3600 + mi * 60 + sec - offset_s;
    Some(secs * 1_000_000_000 + frac_ns)
}

/// Final accounting for one collector run.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RunReport {
    pub datagrams: u64,
    pub malformed: u64,
    pub batches_posted: u64,
    pub post_failures: u64,
    pub samples_written: u64,
    /// The trace records' accounting, when the collector has a trace tap.
    pub trace: trace::TraceStats,
}

/// Build one logging-service entry from a raw metrics datagram.
/// Returns `None` when the payload is not a JSON object.
pub fn kpi_entry(raw: &[u8], run_id: &str, recv_ns: i64, node: RanNode) -> Option<Value> {
    let parsed: Value = serde_json::from_slice(raw).ok()?;
    if !parsed.is_object() {
        return None;
    }
    Some(json!({
        "level": "INFO",
        "service": "mec-cast-ran",
        "logger": "ran.collector",
        "message": format!("{} metrics", node.as_str()),
        "trace_id": run_id,
        "context": {
            "run_id": run_id,
            "ran_node": node.as_str(),
            "recv_ns": recv_ns,
            "kpi": parsed,
        }
    }))
}

/// Bounded KPI batcher with time/size-based flushing.
struct Batcher {
    url: Option<String>,
    agent: ureq::Agent,
    buf: Vec<Value>,
    last_flush: Instant,
    flush_interval: Duration,
    max_batch: usize,
    batches_posted: u64,
    post_failures: u64,
}

impl Batcher {
    fn new(cfg: &CollectorConfig) -> Self {
        Self {
            url: cfg
                .logging_url
                .as_ref()
                .filter(|_| cfg.log_metrics)
                .map(|base| format!("{}/api/v1/logs", base.trim_end_matches('/'))),
            agent: ureq::AgentBuilder::new()
                .timeout_connect(Duration::from_millis(500))
                .timeout(Duration::from_secs(2))
                .build(),
            buf: Vec::new(),
            last_flush: Instant::now(),
            flush_interval: cfg.flush_interval,
            max_batch: cfg.max_batch.max(1),
            batches_posted: 0,
            post_failures: 0,
        }
    }

    fn push(&mut self, entry: Value) {
        self.buf.push(entry);
        if self.buf.len() >= self.max_batch {
            self.flush();
        }
    }

    fn maybe_flush(&mut self) {
        if !self.buf.is_empty() && self.last_flush.elapsed() >= self.flush_interval {
            self.flush();
        }
    }

    fn flush(&mut self) {
        self.last_flush = Instant::now();
        if self.buf.is_empty() {
            return;
        }
        let batch = Value::Array(std::mem::take(&mut self.buf));
        let Some(url) = &self.url else { return };
        match self
            .agent
            .post(url)
            .set("Content-Type", "application/json")
            .send_string(&batch.to_string())
        {
            Ok(_) => self.batches_posted += 1,
            Err(_) => self.post_failures += 1,
        }
    }
}

/// Everything one run owns: the recorder, the KPI batcher, and the trace id.
///
/// Extracted from `run` so a collector driven by the admin can start and stop
/// recording without restarting the process. `run` itself keeps one session
/// for its whole life, which is exactly what it did before.
pub struct RunSession {
    run_id: String,
    node: RanNode,
    out_dir: PathBuf,
    sender: mec_cast_telemetry::SampleSender,
    handle: mec_cast_telemetry::RecorderHandle,
    batcher: Batcher,
    trace_id: [u8; 16],
    /// Clock health for the KPI entries. The recorder gets a disabled one:
    /// its snapshots are never uploaded here (`logging_url = None`), so the
    /// entries are where `ptp` has to be.
    ptp: PtpMonitor,
    ptp_enabled: bool,
    ptp_error: String,
    raw: Option<std::io::BufWriter<std::fs::File>>,
    /// `kpi.csv`: the normalised rows (ran/schema/metrics.md).
    kpi: std::io::BufWriter<std::fs::File>,
    /// Latest per-report UE throughput sum, `(dl, ul)` bit/s, for the admin's
    /// cross-source parity check.
    last_throughput: Option<(f64, f64)>,
    /// OCUDU's DU UE index -> (cell, RNTI), so its RLC rows name the RNTI.
    ue_index: normalise::UeIndex,
    /// The trace tap, recording into this run's `trace.rtr.zst` until `stop`.
    trace: Option<trace::TraceTap>,
    report: RunReport,
}

/// One report as one JSONL line. srsRAN sends single-line JSON, but nothing
/// guarantees a WebSocket frame is not pretty-printed, and a line break inside
/// a record would split it in two.
fn jsonl_line(payload: &[u8]) -> Vec<u8> {
    if !payload.contains(&b'\n') && !payload.contains(&b'\r') {
        return payload.to_vec();
    }
    match serde_json::from_slice::<Value>(payload) {
        Ok(v) => v.to_string().into_bytes(),
        // Not JSON: escape it rather than lose it; it is counted malformed.
        Err(_) => Value::String(String::from_utf8_lossy(payload).into_owned())
            .to_string()
            .into_bytes(),
    }
}

impl RunSession {
    /// Open a session for `run_id`, writing under `<cfg.runs_dir>/<run_id>/ran-<node>/`.
    pub fn start(run_id: &str, cfg: &CollectorConfig) -> std::io::Result<Self> {
        let out_dir = run_dir(&cfg.runs_dir, run_id, cfg.node);
        let mut rec_cfg = RecorderConfig::new(run_id.to_string(), "mec-cast-ran", out_dir.clone());
        rec_cfg.logging_url = None; // KPI entries go through the batcher instead
        let (sender, handle) = mec_cast_telemetry::spawn_recorder(rec_cfg, PtpMonitor::disabled())?;

        let (ptp, ptp_enabled, ptp_error) =
            mec_cast_telemetry::monitor_from_device(cfg.ptp_device.as_deref());
        if cfg.ptp_device.as_deref().is_some_and(|d| !d.is_empty()) && !ptp_enabled {
            eprintln!(
                "[ran-collector] PTP_DEVICE set but the monitor is off ({ptp_error}); \
                 every entry will carry ptp.reliable=false"
            );
        }

        let raw = if cfg.raw_reports {
            // The recorder has already created out_dir. Append, as the CSV
            // does: a node that rejoins a run continues the same record.
            let file = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(out_dir.join("reports.jsonl"))?;
            Some(std::io::BufWriter::new(file))
        } else {
            None
        };

        let kpi_path = out_dir.join("kpi.csv");
        let kpi_new = std::fs::metadata(&kpi_path)
            .map(|m| m.len() == 0)
            .unwrap_or(true);
        let mut kpi = std::io::BufWriter::new(
            std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(&kpi_path)?,
        );
        if kpi_new {
            use std::io::Write;
            writeln!(kpi, "{}", normalise::KPI_CSV_HEADER)?;
        }

        // The trace records are kept beside the reports. A file that cannot
        // be opened costs the trace, not the run.
        let trace = cfg
            .trace
            .as_ref()
            .and_then(|t| match t.start(&out_dir, run_id) {
                Ok(()) => Some(t.clone()),
                Err(e) => {
                    eprintln!("[ran-collector] cannot open {}: {e}", trace::FILE_NAME);
                    None
                }
            });

        Ok(Self {
            trace,
            run_id: run_id.to_string(),
            node: cfg.node,
            out_dir,
            raw,
            kpi,
            last_throughput: None,
            ue_index: normalise::UeIndex::new(),
            sender,
            handle,
            batcher: Batcher::new(cfg),
            trace_id: trace_id(run_id),
            ptp,
            ptp_enabled,
            ptp_error,
            report: RunReport::default(),
        })
    }

    pub fn out_dir(&self) -> &Path {
        &self.out_dir
    }

    /// Latest UE throughput sum `(dl, ul)` in bit/s, if any report had one.
    pub fn last_throughput(&self) -> Option<(f64, f64)> {
        self.last_throughput
    }

    /// `(enabled, error)` for the admin status.
    pub fn ptp_status(&self) -> (bool, &str) {
        (self.ptp_enabled, &self.ptp_error)
    }

    pub fn run_id(&self) -> &str {
        &self.run_id
    }

    pub fn report(&self) -> RunReport {
        let mut report = self.report;
        report.batches_posted = self.batcher.batches_posted;
        report.post_failures = self.batcher.post_failures;
        if let Some(t) = &self.trace {
            report.trace = t.stats();
        }
        report
    }

    /// Record one report: timing sample plus a KPI entry for the batch.
    ///
    /// The DU's or CU's own timestamp, when the report has one, goes in `send_ns`,
    /// so the CSV's `network_ns` is the metrics pipeline's lag — same host
    /// in the lab, so valid without PTP. Arrival stays in `recv_ns`.
    pub fn record(&mut self, payload: &[u8], recv_ns: i64) {
        self.report.datagrams += 1;
        if let Some(raw) = self.raw.as_mut() {
            use std::io::Write;
            // A full disk must not stop the measurement; the CSV and the
            // logging service still have the report.
            let _ = raw.write_all(&jsonl_line(payload));
            let _ = raw.write_all(b"\n");
        }
        let entry = kpi_entry(payload, &self.run_id, recv_ns, self.node);
        let gnb_ts_ns = entry
            .as_ref()
            .and_then(|e| report_timestamp_ns(&e["context"]["kpi"]));

        let mut envelope =
            TimingEnvelope::new(Modality::Generic, self.report.datagrams, self.trace_id);
        envelope.send_ns = gnb_ts_ns.unwrap_or(0);
        envelope.recv_ns = recv_ns;
        self.sender.try_record(Sample {
            envelope,
            kind: SampleKind::Event,
            site: SITE_RAN,
            payload_bytes: payload.len() as u32,
            aux_ns: 0,
            encode_ns: 0,
            decode_ns: 0,
        });
        match entry {
            Some(mut entry) => {
                let rows =
                    normalise::normalise_json_with(&entry["context"]["kpi"], &mut self.ue_index);
                {
                    use std::io::Write;
                    for row in &rows {
                        let _ = writeln!(self.kpi, "{}", row.csv_line(recv_ns));
                    }
                }
                if let Some(t) = normalise::ue_throughput(&rows) {
                    self.last_throughput = Some(t);
                }
                entry["context"]["norm"] =
                    Value::Array(rows.iter().map(normalise::RanSample::to_json).collect());
                let ptp = self.ptp.poll();
                entry["context"]["gnb_ts_ns"] = json!(gnb_ts_ns);
                entry["context"]["ptp"] = json!({
                    "offset_ns": ptp.offset_ns,
                    "reliable": ptp.reliable,
                });
                self.batcher.push(entry);
            }
            None => self.report.malformed += 1,
        }
    }

    pub fn maybe_flush(&mut self) {
        self.batcher.maybe_flush();
        {
            use std::io::Write;
            let _ = self.kpi.flush();
        }
        if let Some(raw) = self.raw.as_mut() {
            use std::io::Write;
            let _ = raw.flush();
        }
    }

    /// Flush, drain the recorder, and return the final accounting.
    pub fn stop(mut self) -> RunReport {
        self.batcher.flush();
        {
            use std::io::Write;
            let _ = self.kpi.flush();
        }
        if let Some(mut raw) = self.raw.take() {
            use std::io::Write;
            let _ = raw.flush();
        }
        let mut report = self.report();
        if let Some(t) = self.trace.take() {
            report.trace = t.stop();
        }
        drop(self.sender);
        report.samples_written = self.handle.shutdown().samples_written;
        report
    }
}

/// Receive loop. Returns when `stop` is set (checked between reads; the
/// socket must have a read timeout so the loop can observe it).
///
/// This is the standalone path: the run id comes from the environment and
/// recording begins immediately. Unchanged by the admin work.
pub fn run(
    mut source: Box<dyn MetricsSource>,
    cfg: CollectorConfig,
    stop: &AtomicBool,
) -> std::io::Result<RunReport> {
    let mut session = RunSession::start(&cfg.run_id.clone(), &cfg)?;
    let clock = RealtimeClock;

    while !stop.load(Ordering::SeqCst) {
        if let Some(report) = source.next()? {
            session.record(&report, clock.now_ns());
        }
        session.maybe_flush();
    }
    Ok(session.stop())
}

/// Receive loop driven by the admin service.
///
/// Recording starts and stops on command rather than at process start, so the
/// collector can sit idle between runs. Datagrams arriving while idle are
/// counted but not recorded — and that count is exactly what lets the admin
/// tell "the DU (or CU) is sending nothing" from "we are simply not recording".
#[cfg(feature = "admin")]
pub fn run_with_admin(
    mut source: Box<dyn MetricsSource>,
    cfg: CollectorConfig,
    stop: std::sync::Arc<AtomicBool>,
    admin_cfg: admin::AdminConfig,
) -> std::io::Result<RunReport> {
    use std::sync::mpsc::TryRecvError;

    let (handle, commands) = admin::spawn(admin_cfg, std::sync::Arc::clone(&stop));

    let clock = RealtimeClock;
    let mut session: Option<RunSession> = None;
    let mut total = RunReport::default();
    let mut idle_datagrams: u64 = 0;
    let mut last_status = Instant::now();

    while !stop.load(Ordering::SeqCst) {
        match commands.try_recv() {
            Ok(admin::Command::Start { run_id }) => {
                if session.as_ref().map(RunSession::run_id) != Some(run_id.as_str()) {
                    if let Some(previous) = session.take() {
                        total = accumulate(total, previous.stop());
                    }
                    match RunSession::start(&run_id, &cfg) {
                        Ok(new) => {
                            eprintln!("[ran-collector] recording run {run_id}");
                            session = Some(new);
                            handle.set_identity("running", Some(&run_id));
                        }
                        Err(e) => eprintln!("[ran-collector] cannot start run {run_id}: {e}"),
                    }
                }
                send_status(
                    &handle,
                    cfg.node,
                    &session,
                    source.as_ref(),
                    cfg.logging_state(),
                    idle_datagrams,
                    cfg.trace.as_ref(),
                    serde_json::json!({}),
                );
            }
            Ok(admin::Command::Stop) => {
                let report = match session.take() {
                    Some(active) => {
                        let report = active.stop();
                        total = accumulate(total, report);
                        report
                    }
                    None => RunReport::default(),
                };
                handle.set_identity("idle", None);
                send_status(
                    &handle,
                    cfg.node,
                    &session,
                    source.as_ref(),
                    cfg.logging_state(),
                    idle_datagrams,
                    cfg.trace.as_ref(),
                    report_json(&report),
                );
            }
            Err(TryRecvError::Empty) => {}
            Err(TryRecvError::Disconnected) => break,
        }

        if let Some(report) = source.next()? {
            match session.as_mut() {
                Some(active) => active.record(&report, clock.now_ns()),
                None => idle_datagrams += 1,
            }
        }
        if let Some(active) = session.as_mut() {
            active.maybe_flush();
        }

        if last_status.elapsed() >= Duration::from_secs(2) {
            last_status = Instant::now();
            send_status(
                &handle,
                cfg.node,
                &session,
                source.as_ref(),
                cfg.logging_state(),
                idle_datagrams,
                cfg.trace.as_ref(),
                serde_json::json!({}),
            );
        }
    }

    if let Some(active) = session.take() {
        total = accumulate(total, active.stop());
    }
    handle.goodbye(None, report_json(&total));
    let admin_report = handle.shutdown();
    eprintln!("[ran-collector] admin: {admin_report:?}");
    Ok(total)
}

/// The admin's `counters` are `dict[str, int]` (protocol.py): a float is
/// rejected and takes the whole status frame with it, so the collector would
/// look silent. Whole bit/s, as integers.
#[cfg_attr(not(feature = "admin"), allow(dead_code))]
fn throughput_counters(counters: &mut Value, dl: f64, ul: f64) {
    counters["ue_dl_throughput_bps"] = json!(dl.round() as i64);
    counters["ue_ul_throughput_bps"] = json!(ul.round() as i64);
}

#[cfg(feature = "admin")]
fn accumulate(mut total: RunReport, one: RunReport) -> RunReport {
    total.datagrams += one.datagrams;
    total.malformed += one.malformed;
    total.batches_posted += one.batches_posted;
    total.post_failures += one.post_failures;
    total.samples_written += one.samples_written;
    let (t, o) = (&mut total.trace, one.trace);
    t.datagrams += o.datagrams;
    t.records += o.records;
    t.malformed += o.malformed;
    t.lost += o.lost;
    t.exporter_dropped += o.exporter_dropped;
    t.streams += o.streams;
    t.bytes_written += o.bytes_written;
    t.write_errors += o.write_errors;
    t.pdus += o.pdus;
    t.pdus_incomplete += o.pdus_incomplete;
    total
}

#[cfg(feature = "admin")]
fn report_json(report: &RunReport) -> Value {
    json!({
        "samples_written": report.samples_written,
        "datagrams": report.datagrams,
        "malformed": report.malformed,
        "batches_posted": report.batches_posted,
        "post_failures": report.post_failures,
        "trace_datagrams": report.trace.datagrams,
        "trace_records": report.trace.records,
        "trace_lost": report.trace.lost,
        "trace_exporter_dropped": report.trace.exporter_dropped,
        "trace_pdus": report.trace.pdus,
    })
}

/// Peers are the UEs in the last metrics datagram; until one has been parsed
/// there are none to report.
#[cfg(feature = "admin")]
#[allow(clippy::too_many_arguments)]
fn send_status(
    handle: &admin::AdminHandle,
    node: RanNode,
    session: &Option<RunSession>,
    source: &dyn MetricsSource,
    logging: &str,
    idle_datagrams: u64,
    trace: Option<&trace::TraceTap>,
    report: Value,
) {
    // `bind` predates the WebSocket source and stays: it is what an operator
    // reads to know where the DU or CU must send, so it names whichever
    // endpoint the collector is actually using (or both, while auto is still
    // listening).
    let mut params = source.describe();
    let bind = match (
        params["udp"].as_str(),
        params["ws"].as_str(),
        source.transport(),
    ) {
        (_, Some(ws), Some(Transport::Ws)) => ws.to_string(),
        (Some(udp), _, Some(Transport::Udp)) => udp.to_string(),
        (Some(udp), Some(ws), None) => format!("{udp} | {ws}"),
        (Some(udp), None, _) => udp.to_string(),
        (None, Some(ws), _) => ws.to_string(),
        (None, None, _) => String::new(),
    };
    params["bind"] = json!(bind);
    params["logging"] = json!(logging);
    // The admin's manifest names each participant's directory from this.
    params["out_leaf"] = json!(node.leaf());
    if let Some(t) = trace {
        // Where the exporter must send, and which build is sending.
        params["trace_bind"] = json!(t.local_addr().to_string());
        params["trace_build"] = json!(t.build());
    }
    if let Some(active) = session {
        let (enabled, error) = active.ptp_status();
        params["ptp_enabled"] = json!(enabled);
        params["ptp_error"] = json!(error);
        params["out_dir"] = json!(active.out_dir().display().to_string());
    }
    let (state, run_id, mut counters) = match session {
        Some(active) => {
            let r = active.report();
            ("running", Some(active.run_id()), {
                let mut c = json!({
                    "datagrams": r.datagrams,
                    "malformed": r.malformed,
                    "batches_posted": r.batches_posted,
                    "post_failures": r.post_failures,
                });
                // The admin compares this with the xApp's KPM figure
                // (WF_RAN_SOURCES_DISAGREE): same quantity, two sources.
                if let Some((dl, ul)) = active.last_throughput() {
                    throughput_counters(&mut c, dl, ul);
                }
                c
            })
        }
        None => (
            "idle",
            None,
            json!({"datagrams": idle_datagrams, "malformed": 0}),
        ),
    };
    // Running, the run's trace accounting; idle, the process's.
    if let Some(t) = trace {
        t.stats().counters(&mut counters);
    }
    handle.status(admin::status_payload(
        node.as_str(),
        state,
        run_id,
        params,
        Vec::new(),
        counters,
        report,
    ));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kpi_entry_wraps_valid_json() {
        let raw = br#"{"ue_list":[{"pci":1,"rnti":17921,"dl_mcs":27,"cqi":15}]}"#;
        let entry = kpi_entry(raw, "run-1", 123, RanNode::Du).unwrap();
        assert_eq!(entry["service"], "mec-cast-ran");
        assert_eq!(entry["message"], "du metrics");
        assert_eq!(entry["context"]["ran_node"], "du");
        assert_eq!(entry["trace_id"], "run-1");
        assert_eq!(entry["context"]["recv_ns"], 123);
        assert_eq!(entry["context"]["kpi"]["ue_list"][0]["dl_mcs"], 27);
    }

    #[test]
    fn kpi_entry_rejects_non_json_and_non_objects() {
        assert!(kpi_entry(b"not json at all", "r", 0, RanNode::Du).is_none());
        assert!(kpi_entry(b"[1,2,3]", "r", 0, RanNode::Du).is_none());
        assert!(kpi_entry(b"42", "r", 0, RanNode::Du).is_none());
    }

    #[test]
    fn a_uuid_run_id_becomes_its_bytes_as_the_ros_nodes_do() {
        let id = trace_id("01a12130-4ca3-7000-9336-2633eada131d");
        assert_eq!(id[0], 0x01);
        assert_eq!(id[1], 0xa1);
        assert_eq!(id[15], 0x1d);
        // Uppercase from macOS uuidgen is the same UUID.
        assert_eq!(trace_id("01A12130-4CA3-7000-9336-2633EADA131D"), id);
    }

    #[test]
    fn a_non_uuid_run_id_keeps_the_prefix_fallback() {
        let id = trace_id("dev-run");
        assert_eq!(&id[..7], b"dev-run");
        assert!(id[7..].iter().all(|b| *b == 0));
    }

    #[test]
    fn throughput_counters_are_integers_the_admin_accepts() {
        let mut c = json!({});
        throughput_counters(&mut c, 118_234_567.5, 21_345_678.4);
        assert!(c["ue_dl_throughput_bps"].is_i64());
        assert_eq!(c["ue_dl_throughput_bps"], 118_234_568);
        assert_eq!(c["ue_ul_throughput_bps"], 21_345_678);
    }

    #[test]
    fn a_report_is_always_one_jsonl_line() {
        assert_eq!(jsonl_line(br#"{"a":1}"#), br#"{"a":1}"#.to_vec());
        assert_eq!(jsonl_line(b"{\n  \"a\": 1\n}"), br#"{"a":1}"#.to_vec());
        assert_eq!(jsonl_line(b"not\njson"), br#""not\njson""#.to_vec());
    }

    #[test]
    fn each_run_and_node_writes_its_own_directory() {
        let base = Path::new("runs");
        assert_eq!(run_dir(base, "a", RanNode::Du), Path::new("runs/a/ran-du"));
        assert_eq!(run_dir(base, "a", RanNode::Cu), Path::new("runs/a/ran-cu"));
        assert_ne!(
            run_dir(base, "a", RanNode::Du),
            run_dir(base, "b", RanNode::Du)
        );
    }

    #[test]
    fn ran_node_parses_du_cu_and_defaults_to_du() {
        assert_eq!(RanNode::parse(""), Ok(RanNode::Du));
        assert_eq!(RanNode::parse("du"), Ok(RanNode::Du));
        assert_eq!(RanNode::parse(" CU "), Ok(RanNode::Cu));
        assert!(RanNode::parse("gnb").is_err());
        assert_eq!(RanNode::Cu.as_str(), "cu");
        assert_eq!(RanNode::Cu.leaf(), "ran-cu");
        // Distinct ports, so the two collectors can share a host.
        assert_eq!(RanNode::Du.default_ws(), "127.0.0.1:8001");
        assert_eq!(RanNode::Cu.default_ws(), "127.0.0.1:8011");
    }

    #[test]
    fn both_srsran_timestamp_shapes_parse() {
        let old = serde_json::json!({"timestamp": 1754500000.123});
        assert_eq!(report_timestamp_ns(&old), Some(1_754_500_000_123_000_000));
        let new = serde_json::json!({"timestamp": "2025-11-04T15:51:26.845"});
        assert_eq!(report_timestamp_ns(&new), Some(1_762_271_486_845_000_000));
        let nested = serde_json::json!({"cells": [{"timestamp": "2025-11-04T15:51:26.845Z"}]});
        assert_eq!(
            report_timestamp_ns(&nested),
            Some(1_762_271_486_845_000_000)
        );
        let zoned = serde_json::json!({"timestamp": "2025-11-04T17:51:26.845+02:00"});
        assert_eq!(report_timestamp_ns(&zoned), Some(1_762_271_486_845_000_000));
        assert_eq!(report_timestamp_ns(&serde_json::json!({})), None);
        assert_eq!(
            report_timestamp_ns(&serde_json::json!({"timestamp": "soon"})),
            None
        );
    }

    #[test]
    fn kpi_entry_is_lenient_about_unknown_schemas() {
        // Schema drift across srsRAN versions must not break ingestion.
        let raw = br#"{"totally":{"new":{"schema":true}},"v":"99.9"}"#;
        let entry = kpi_entry(raw, "r", 1, RanNode::Cu).unwrap();
        assert_eq!(entry["context"]["ran_node"], "cu");
        assert_eq!(entry["context"]["kpi"]["totally"]["new"]["schema"], true);
    }
}
