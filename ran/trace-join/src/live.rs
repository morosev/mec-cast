//! The live join: rows arrive over UDP (`mec_cast_telemetry::rows`) from the
//! packet taps, the DU's collector and the CU's, and leave as run files on
//! this host and as entries for the logging service.
//!
//! Each run named in the datagrams gets its own [`Joiner`], [`Frames`] and
//! [`Windows`], and writes `<RUNS_DIR>/<run_id>/trace-join/` as the offline
//! mode does. A run ends when no row for it has come for `idle_end`: what is
//! still open is let go then.

use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::{self, BufWriter, Write};
use std::net::UdpSocket;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use mec_cast_telemetry::rows::RowDatagram;
use ran_collector::pdcp::PdcpRecord;
use serde_json::{json, Value};

use crate::input::TapCsv;
use crate::{
    path, Dir, FrameRow, Frames, Joiner, PduSummary, Stage, WindowRow, Windows, FRAME_GAP_NS,
    FRAME_HEADER, JOURNEY_HEADER, STAGES, WINDOW_HEADER,
};

pub struct LiveConfig {
    pub listen: String,
    pub runs_dir: PathBuf,
    /// The logging service's base URL; None: run files only.
    pub logging_url: Option<String>,
    pub ue_site: String,
    /// How long a journey waits for more rows: the DU's downlink rows come
    /// 0.5 s after their packet, and every source batches its rows.
    pub settle: Duration,
    pub window: Duration,
    pub idle_end: Duration,
    /// The admin service (ADR-0007); None: no control plane.
    pub admin_url: Option<String>,
    pub host: String,
}

impl Default for LiveConfig {
    fn default() -> Self {
        LiveConfig {
            listen: format!("0.0.0.0:{}", mec_cast_telemetry::rows::DEFAULT_PORT),
            runs_dir: PathBuf::from("runs"),
            logging_url: None,
            ue_site: "ue".into(),
            settle: Duration::from_secs(3),
            window: Duration::from_secs(1),
            idle_end: Duration::from_secs(10),
            admin_url: None,
            host: "unknown".into(),
        }
    }
}

/// One sender's datagrams, by its `seq`.
#[derive(Default, Clone, Copy, Debug)]
pub struct SourceStats {
    pub datagrams: u64,
    pub rows: u64,
    pub lost: u64,
    last_seq: Option<u32>,
}

/// One run's accounting.
#[derive(Default, Clone, Debug)]
pub struct RunStats {
    pub sources: HashMap<String, SourceStats>,
    pub bad_rows: u64,
    pub journeys: u64,
    pub frames: u64,
    pub windows: u64,
    pub posted: u64,
    pub post_failures: u64,
    /// Packets the CU-UP saw; of those, the ones a tap saw too, and the ones
    /// the DU's rows covered: the join rates the admin judges.
    pub with_cu: u64,
    pub with_cu_tap: u64,
    pub with_cu_du: u64,
}

struct Outputs {
    journeys: BufWriter<File>,
    frames: BufWriter<File>,
    windows: BufWriter<File>,
}

fn open_csv(path: &Path, header: &str) -> io::Result<BufWriter<File>> {
    let fresh = std::fs::metadata(path).map_or(true, |m| m.len() == 0);
    let mut f = BufWriter::new(OpenOptions::new().create(true).append(true).open(path)?);
    if fresh {
        writeln!(f, "{header}")?;
    }
    Ok(f)
}

impl Outputs {
    fn open(dir: &Path) -> io::Result<Outputs> {
        std::fs::create_dir_all(dir)?;
        Ok(Outputs {
            journeys: open_csv(&dir.join("journeys.csv"), JOURNEY_HEADER)?,
            frames: open_csv(&dir.join("frames.csv"), FRAME_HEADER)?,
            windows: open_csv(&dir.join("windows.csv"), WINDOW_HEADER)?,
        })
    }

    fn flush(&mut self) {
        let _ = self.journeys.flush();
        let _ = self.frames.flush();
        let _ = self.windows.flush();
    }
}

/// One run being joined.
pub struct Run {
    pub id: String,
    joiner: Joiner,
    frames: Frames,
    windows: Windows,
    out: Option<Outputs>,
    parsers: HashMap<String, TapCsv>,
    last_rx: Instant,
    pub stats: RunStats,
}

impl Run {
    pub fn new(id: &str, cfg: &LiveConfig) -> Run {
        let settle = cfg.settle.as_nanos() as i64;
        let out = match Outputs::open(&cfg.runs_dir.join(id).join("trace-join")) {
            Ok(o) => Some(o),
            Err(e) => {
                eprintln!("[trace-join] run {id}: cannot write its files: {e}");
                None
            }
        };
        Run {
            id: id.to_string(),
            joiner: Joiner::new(&cfg.ue_site, settle),
            frames: Frames::new(FRAME_GAP_NS),
            windows: Windows::new(cfg.window.as_nanos() as i64, settle / 3),
            out,
            parsers: HashMap::new(),
            last_rx: Instant::now(),
            stats: RunStats::default(),
        }
    }

    /// One datagram's rows.
    pub fn take(&mut self, d: &RowDatagram<'_>) {
        self.last_rx = Instant::now();
        let src = self.stats.sources.entry(d.source.to_string()).or_default();
        src.datagrams += 1;
        src.rows += d.rows.len() as u64;
        if let Some(last) = src.last_seq {
            let gap = d.seq.wrapping_sub(last);
            if gap > 1 && gap < 1 << 31 {
                src.lost += u64::from(gap - 1);
            }
        }
        src.last_seq = Some(d.seq);
        let mut bad = 0u64;
        match d.kind {
            "pkt" => {
                let csv = self
                    .parsers
                    .entry(d.header.to_string())
                    .or_insert_with(|| TapCsv::new(d.header));
                let rows: Vec<_> = d.rows.iter().map(|l| csv.row(l)).collect();
                for r in rows {
                    match r {
                        Some(r) => self.joiner.tap(r),
                        None => bad += 1,
                    }
                }
            }
            "pdu" => {
                for l in &d.rows {
                    match PduSummary::parse(l) {
                        Some(r) => self.joiner.du(r),
                        None => bad += 1,
                    }
                }
            }
            "pdcp" => {
                for l in &d.rows {
                    match PdcpRecord::parse(l) {
                        Some(r) => self.joiner.pdcp(r.into()),
                        None => bad += 1,
                    }
                }
            }
            _ => bad += d.rows.len() as u64,
        }
        self.stats.bad_rows += bad;
    }

    /// Let go of what settled; the logging entries for it.
    pub fn poll(&mut self, all: bool) -> Vec<Value> {
        let mut journeys = Vec::new();
        if all {
            self.joiner.finish(&mut journeys);
        } else {
            self.joiner.poll(&mut journeys);
        }
        for j in &journeys {
            self.frames.add(j);
            self.windows.add(j);
        }
        let (mut frames, mut windows) = (Vec::new(), Vec::new());
        if all {
            self.frames.finish(&mut frames);
            self.windows.finish(&mut windows);
        } else {
            self.frames.poll(&mut frames);
            self.windows.poll(&mut windows);
        }
        self.stats.journeys += journeys.len() as u64;
        for j in &journeys {
            if j.at(Stage::CuRx).is_some() {
                self.stats.with_cu += 1;
                let tapped = [Stage::Ue, Stage::F1u, Stage::N3, Stage::N6]
                    .iter()
                    .any(|s| j.at(*s).is_some());
                self.stats.with_cu_tap += u64::from(tapped);
                self.stats.with_cu_du += u64::from(j.du.is_some());
            }
        }
        self.stats.frames += frames.len() as u64;
        self.stats.windows += windows.len() as u64;
        if let Some(out) = self.out.as_mut() {
            for j in &journeys {
                let _ = writeln!(out.journeys, "{}", j.csv());
            }
            for f in &frames {
                let _ = writeln!(out.frames, "{}", f.csv());
            }
            for w in &windows {
                let _ = writeln!(out.windows, "{}", w.csv());
            }
            out.flush();
        }
        let mut entries: Vec<Value> = frames.iter().map(|f| frame_entry(&self.id, f)).collect();
        entries.extend(window_entries(&self.id, &windows));
        entries
    }

    pub fn idle(&self, idle_end: Duration) -> bool {
        self.last_rx.elapsed() >= idle_end
    }
}

fn norm(metric: String, value: i64, unit: &str, t_ns: i64) -> Value {
    json!({"metric": metric, "value": value, "unit": unit, "t_ns": t_ns})
}

/// One logging entry per frame: its packets and, between consecutive stages,
/// the time from one stage's last packet to the next stage's last packet.
pub fn frame_entry(run_id: &str, f: &FrameRow) -> Value {
    let dir = f.dir.unwrap_or(Dir::Up);
    let start = f.first.iter().flatten().min().copied().unwrap_or(0);
    let seen: Vec<(Stage, i64)> = path(dir)
        .iter()
        .filter_map(|s| f.last[*s as usize].map(|t| (*s, t)))
        .collect();
    let mut rows: Vec<Value> = seen
        .windows(2)
        .map(|w| {
            norm(
                format!("frame.{}-{}_ns", w[0].0.name(), w[1].0.name()),
                w[1].1 - w[0].1,
                "ns",
                start,
            )
        })
        .collect();
    // The frame's whole time in the network: its first packet at the first
    // stage seen after the application, to its last packet at the last stage.
    let net: Vec<(Stage, i64)> = path(dir)
        .iter()
        .filter(|s| **s != Stage::App)
        .filter_map(|s| f.first[*s as usize].map(|t| (*s, t)))
        .collect();
    if let (Some(first), Some(last)) = (net.first(), seen.last()) {
        rows.push(norm(
            "frame.network_ns".into(),
            last.1 - first.1,
            "ns",
            start,
        ));
    }
    for (name, v) in [
        ("frame.packets", f.packets),
        ("frame.tbs", f.tbs),
        ("frame.prbs", f.prbs),
        ("frame.harq_retx", f.harq_retx),
        ("frame.rlc_retx", f.rlc_retx),
    ] {
        rows.push(norm(name.into(), i64::from(v), "count", start));
    }
    let stages: serde_json::Map<String, Value> = STAGES
        .iter()
        .filter_map(|s| {
            let i = *s as usize;
            f.first[i].map(|a| {
                (
                    s.name().to_string(),
                    json!({"first_ns": a, "last_ns": f.last[i]}),
                )
            })
        })
        .collect();
    json!({
        "level": "INFO",
        "service": "mec-cast-ran-trace",
        "logger": "ran.trace_join",
        "message": format!("{} frame {}", dir.name(), f.frame),
        "trace_id": run_id,
        "context": {
            "run_id": run_id,
            "kind": "frame",
            "dir": dir.name(),
            "frame": f.frame.to_string(),
            "env_seq": f.env_seq,
            "packets": f.packets,
            "with_cu": f.with_cu,
            "with_du": f.with_du,
            "stages": stages,
            "norm": rows,
        }
    })
}

/// One logging entry per window and direction: each segment's percentiles.
pub fn window_entries(run_id: &str, windows: &[WindowRow]) -> Vec<Value> {
    let mut by: Vec<((i64, Dir), Vec<&WindowRow>)> = Vec::new();
    for w in windows {
        match by.iter_mut().find(|(k, _)| *k == (w.start_ns, w.dir)) {
            Some((_, v)) => v.push(w),
            None => by.push(((w.start_ns, w.dir), vec![w])),
        }
    }
    by.into_iter()
        .map(|((start, dir), rows)| {
            let mut norm_rows = Vec::new();
            for w in &rows {
                let seg = w.segment();
                norm_rows.push(norm(format!("path.{seg}.p50_ns"), w.p50_ns, "ns", start));
                norm_rows.push(norm(format!("path.{seg}.p95_ns"), w.p95_ns, "ns", start));
                norm_rows.push(norm(format!("path.{seg}.max_ns"), w.max_ns, "ns", start));
                norm_rows.push(norm(
                    format!("path.{seg}.packets"),
                    i64::from(w.n),
                    "count",
                    start,
                ));
            }
            json!({
                "level": "INFO",
                "service": "mec-cast-ran-trace",
                "logger": "ran.trace_join",
                "message": format!("{} path, {} segments", dir.name(), rows.len()),
                "trace_id": run_id,
                "context": {
                    "run_id": run_id,
                    "kind": "window",
                    "dir": dir.name(),
                    "window_start_ns": start,
                    "norm": norm_rows,
                }
            })
        })
        .collect()
}

/// The end of a run: what was joined, for the log.
fn summary_entry(run: &Run) -> Value {
    let s = &run.stats;
    let sources: serde_json::Map<String, Value> = s
        .sources
        .iter()
        .map(|(k, v)| {
            (
                k.clone(),
                json!({"datagrams": v.datagrams, "rows": v.rows, "lost": v.lost}),
            )
        })
        .collect();
    let j = run.joiner.stats;
    json!({
        "level": "INFO",
        "service": "mec-cast-ran-trace",
        "logger": "ran.trace_join",
        "message": format!("run joined: {} packets, {} frames", s.journeys, s.frames),
        "trace_id": run.id,
        "context": {
            "run_id": run.id,
            "kind": "summary",
            "journeys": s.journeys,
            "frames": s.frames,
            "du_rows": j.du_rows,
            "du_joined": j.du_joined,
            "du_no_teid": j.du_no_teid,
            "pdcp_rows": j.pdcp_rows,
            "tap_rows": j.tap_rows,
            "tap_no_fp": j.tap_no_fp,
            "tap_by_teid": j.tap_by_teid,
            "bad_rows": s.bad_rows,
            "sources": sources,
        }
    })
}

struct Poster {
    url: Option<String>,
    agent: ureq::Agent,
}

impl Poster {
    fn new(base: Option<&str>) -> Poster {
        Poster {
            url: base.map(|b| format!("{}/api/v1/logs", b.trim_end_matches('/'))),
            agent: ureq::AgentBuilder::new()
                .timeout_connect(Duration::from_millis(500))
                .timeout(Duration::from_secs(2))
                .build(),
        }
    }

    /// Post in batches of at most 200; true when every batch went through.
    fn post(&self, entries: Vec<Value>) -> (u64, u64) {
        let Some(url) = &self.url else { return (0, 0) };
        let (mut ok, mut failed) = (0, 0);
        for chunk in entries.chunks(200) {
            match self
                .agent
                .post(url)
                .set("Content-Type", "application/json")
                .send_string(&Value::Array(chunk.to_vec()).to_string())
            {
                Ok(_) => ok += chunk.len() as u64,
                Err(_) => failed += chunk.len() as u64,
            }
        }
        (ok, failed)
    }
}

/// A run's counters as the admin takes them: integers only.
pub fn counters(s: &RunStats, j: &crate::JoinStats) -> Value {
    let sum = |f: fn(&SourceStats) -> u64| s.sources.values().map(f).sum::<u64>();
    json!({
        "datagrams": sum(|v| v.datagrams),
        "rows": sum(|v| v.rows),
        "rows_lost": sum(|v| v.lost),
        "bad_rows": s.bad_rows,
        "journeys": s.journeys,
        "frames": s.frames,
        "windows": s.windows,
        "posted": s.posted,
        "post_failures": s.post_failures,
        "with_cu": s.with_cu,
        "with_cu_tap": s.with_cu_tap,
        "with_cu_du": s.with_cu_du,
        "tap_rows": j.tap_rows,
        "tap_no_fp": j.tap_no_fp,
        "tap_by_teid": j.tap_by_teid,
        "pdcp_rows": j.pdcp_rows,
        "du_rows": j.du_rows,
        "du_joined": j.du_joined,
        "du_no_teid": j.du_no_teid,
    })
}

const NODE_TYPE: &str = "join";
const STATUS_EVERY: Duration = Duration::from_secs(2);
/// Ended runs whose counters the admin may still ask for.
const KEEP_ENDED: usize = 8;

/// trace-join as an admin node. It joins whatever runs send it rows; the
/// admin's run.start only names the run its status reports on.
struct Control {
    handle: mec_cast_telemetry::admin::AdminHandle,
    commands: std::sync::mpsc::Receiver<mec_cast_telemetry::admin::Command>,
    stop: std::sync::Arc<AtomicBool>,
    run: Option<String>,
    last_status: Instant,
    ended: Vec<(String, Value, Vec<String>)>,
}

impl Control {
    fn spawn(url: &str, host: &str) -> Control {
        let cfg = mec_cast_telemetry::admin::AdminConfig::new(url, NODE_TYPE, host, 0);
        eprintln!("[trace-join] admin at {url} as {}", cfg.node_id);
        let stop = std::sync::Arc::new(AtomicBool::new(false));
        let (handle, commands) =
            mec_cast_telemetry::admin::spawn(cfg, std::sync::Arc::clone(&stop));
        Control {
            handle,
            commands,
            stop,
            run: None,
            last_status: Instant::now() - STATUS_EVERY,
            ended: Vec::new(),
        }
    }

    /// The admin's run's counters and sources: open, or ended lately.
    fn of(&self, runs: &HashMap<String, Run>) -> (Value, Vec<String>) {
        let Some(id) = &self.run else {
            return (json!({}), Vec::new());
        };
        if let Some(r) = runs.get(id) {
            let mut sources: Vec<String> = r.stats.sources.keys().cloned().collect();
            sources.sort();
            return (counters(&r.stats, &r.joiner.stats), sources);
        }
        self.ended
            .iter()
            .find(|(e, _, _)| e == id)
            .map(|(_, c, s)| (c.clone(), s.clone()))
            .unwrap_or_else(|| (json!({}), Vec::new()))
    }

    fn ended(&mut self, run: &Run) {
        let mut sources: Vec<String> = run.stats.sources.keys().cloned().collect();
        sources.sort();
        self.ended.push((
            run.id.clone(),
            counters(&run.stats, &run.joiner.stats),
            sources,
        ));
        if self.ended.len() > KEEP_ENDED {
            self.ended.remove(0);
        }
    }

    fn tick(&mut self, cfg: &LiveConfig, runs: &HashMap<String, Run>) {
        use mec_cast_telemetry::admin::Command;
        let mut report = json!({});
        let mut send_now = false;
        while let Ok(c) = self.commands.try_recv() {
            send_now = true;
            match c {
                Command::Start { run_id } => {
                    eprintln!("[trace-join] admin run {run_id}");
                    self.handle.set_identity("running", Some(&run_id));
                    self.run = Some(run_id);
                }
                Command::Stop => {
                    // Rows still come for a few seconds; the run's files and
                    // its summary entry follow when they stop.
                    report = self.of(runs).0;
                    self.handle.set_identity("idle", None);
                    self.run = None;
                }
            }
        }
        if !send_now && self.last_status.elapsed() < STATUS_EVERY {
            return;
        }
        self.last_status = Instant::now();
        let (counters, sources) = self.of(runs);
        let params = json!({
            "listen": cfg.listen,
            "logging": cfg.logging_url.is_some(),
            "ue_site": cfg.ue_site,
            "sources": sources,
            "open_runs": runs.len(),
            // The admin's manifest names each participant's directory from this.
            "out_leaf": "trace-join",
        });
        let state = if self.run.is_some() {
            "running"
        } else {
            "idle"
        };
        self.handle
            .status(mec_cast_telemetry::admin::status_payload(
                NODE_TYPE,
                state,
                self.run.as_deref(),
                params,
                Vec::new(),
                counters,
                report,
            ));
    }

    fn shutdown(self, runs: &HashMap<String, Run>) {
        let final_report = self.of(runs).0;
        self.handle.goodbye(self.run.as_deref(), final_report);
        self.stop.store(true, Ordering::SeqCst);
        let r = self.handle.shutdown();
        eprintln!("[trace-join] admin: {r:?}");
    }
}

fn log_run(run: &Run, end: bool) {
    let s = &run.stats;
    let lost: u64 = s.sources.values().map(|v| v.lost).sum();
    let rows: u64 = s.sources.values().map(|v| v.rows).sum();
    eprintln!(
        "[trace-join] run {}{}: {} sources, {rows} rows ({lost} datagrams lost), {} packets, {} frames, DU rows joined {}/{}, {} entries posted ({} failed)",
        run.id,
        if end { " ended" } else { "" },
        s.sources.len(),
        s.journeys,
        s.frames,
        run.joiner.stats.du_joined,
        run.joiner.stats.du_rows,
        s.posted,
        s.post_failures
    );
}

/// Receive, join and post until `stop` is set; every open run is let go then.
pub fn serve(cfg: &LiveConfig, stop: &AtomicBool) -> io::Result<()> {
    let socket = UdpSocket::bind(&cfg.listen)?;
    socket.set_read_timeout(Some(Duration::from_millis(100)))?;
    set_receive_buffer(&socket, 8 << 20);
    eprintln!(
        "[trace-join] listening on udp {}; runs in {}; logging {}",
        socket.local_addr()?,
        cfg.runs_dir.display(),
        cfg.logging_url.as_deref().unwrap_or("off")
    );
    let poster = Poster::new(cfg.logging_url.as_deref());
    let mut runs: HashMap<String, Run> = HashMap::new();
    let mut buf = vec![0u8; 65_536];
    let (mut last_poll, mut last_log) = (Instant::now(), Instant::now());
    let mut strangers = 0u64;
    let mut control = cfg
        .admin_url
        .as_deref()
        .map(|u| Control::spawn(u, &cfg.host));
    loop {
        let stopping = stop.load(Ordering::SeqCst);
        if !stopping {
            match socket.recv(&mut buf) {
                Ok(n) => match std::str::from_utf8(&buf[..n])
                    .ok()
                    .and_then(RowDatagram::parse)
                {
                    Some(d) if !d.run_id.is_empty() => {
                        runs.entry(d.run_id.to_string())
                            .or_insert_with(|| {
                                eprintln!("[trace-join] run {}: rows arriving", d.run_id);
                                Run::new(d.run_id, cfg)
                            })
                            .take(&d);
                    }
                    _ => strangers += 1,
                },
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                    ) => {}
                Err(e) => {
                    eprintln!("[trace-join] socket: {e}");
                    std::thread::sleep(Duration::from_millis(200));
                }
            }
        }
        if stopping || last_poll.elapsed() >= Duration::from_millis(500) {
            last_poll = Instant::now();
            let mut ended = Vec::new();
            for (id, run) in runs.iter_mut() {
                let end = stopping || run.idle(cfg.idle_end);
                let mut entries = run.poll(end);
                if end {
                    entries.push(summary_entry(run));
                    ended.push(id.clone());
                }
                let (ok, failed) = poster.post(entries);
                run.stats.posted += ok;
                run.stats.post_failures += failed;
            }
            for id in ended {
                if let Some(run) = runs.remove(&id) {
                    log_run(&run, true);
                    if let Some(c) = control.as_mut() {
                        c.ended(&run);
                    }
                }
            }
        }
        if let Some(c) = control.as_mut() {
            c.tick(cfg, &runs);
        }
        if last_log.elapsed() >= Duration::from_secs(10) {
            last_log = Instant::now();
            runs.values().for_each(|r| log_run(r, false));
            if strangers > 0 {
                eprintln!("[trace-join] {strangers} datagrams that were not rows");
            }
        }
        if stopping {
            if let Some(c) = control {
                c.shutdown(&runs);
            }
            return Ok(());
        }
    }
}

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

#[cfg(test)]
mod tests {
    use super::*;

    const HDR: &str = "t_ns,site,iface,dir,len,ip_len,fp,src,dst,proto,sport,dport,ip_id,frag_off,mf,encap,teid,pdcp_sn,rtps_writer,rtps_sn,rtps_frag,rtps_size,env_seq,rtp_ssrc,rtp_seq,rtp_ts,rtp_m,send_ns,ptp";

    fn pkt(t_ms: i64, site: &str, dir: &str, encap: &str, fp: &str, frame: bool) -> String {
        let (writer, sn, seq, send) = if frame {
            (
                "01".repeat(16),
                "9",
                "4",
                format!("{}", (t_ms - 1) * 1_000_000),
            )
        } else {
            (String::new(), "", "", String::new())
        };
        format!(
            "{},{site},x,{dir},1400,1400,{fp},10.45.1.2,10.53.1.1,17,1,2,5,0,0,{encap},,,{writer},{sn},,,{seq},,,,,{send},",
            t_ms * 1_000_000
        )
    }

    fn datagram(kind: &str, header: &str, seq: u32, rows: &[String]) -> String {
        format!(
            "MCTJ1 {kind} run-1 src-{kind} {seq}\n{header}\n{}\n",
            rows.join("\n")
        )
    }

    #[test]
    fn a_run_joins_live_and_writes_its_files_and_entries() {
        let dir = std::env::temp_dir().join(format!("trace-join-live-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let cfg = LiveConfig {
            runs_dir: dir.clone(),
            ..LiveConfig::default()
        };
        let mut run = Run::new("run-1", &cfg);
        let fp = "00000000000000aa";
        let taps = datagram(
            "pkt",
            HDR,
            0,
            &[
                pkt(100, "ue", "out", "", fp, true),
                pkt(140, "core", "in", "", fp, false),
            ],
        );
        // seq 1 lost: counted.
        let pdcp = PdcpRecord {
            dir: 0,
            t_ns: 131_000_000,
            t_rx_ns: 130_000_000,
            drb: 1,
            sn_bits: 18,
            count: 3,
            sdu_len: 1400,
            fp: Some(0xaa),
            discarded: false,
            teid: Some(1),
        };
        let cu = datagram("pdcp", ran_collector::pdcp::CSV_HEADER, 2, &[pdcp.csv()]);
        for text in [&taps, &cu] {
            run.take(&RowDatagram::parse(text).unwrap());
        }
        assert_eq!(run.stats.sources["src-pdcp"].lost, 0);
        run.take(
            &RowDatagram::parse(&datagram("pdcp", ran_collector::pdcp::CSV_HEADER, 5, &[]))
                .unwrap(),
        );
        assert_eq!(run.stats.sources["src-pdcp"].lost, 2);

        let entries = run.poll(true);
        let kinds: Vec<&str> = entries
            .iter()
            .map(|e| e["context"]["kind"].as_str().unwrap())
            .collect();
        assert_eq!(kinds, ["frame", "window"]);
        let frame = &entries[0]["context"];
        assert_eq!(frame["env_seq"], 4);
        let metrics: Vec<&str> = frame["norm"]
            .as_array()
            .unwrap()
            .iter()
            .map(|n| n["metric"].as_str().unwrap())
            .collect();
        assert!(metrics.contains(&"frame.ue-cu_rx_ns"), "{metrics:?}");
        let net = frame["norm"]
            .as_array()
            .unwrap()
            .iter()
            .find(|n| n["metric"] == "frame.network_ns")
            .unwrap();
        assert_eq!(
            net["value"], 40_000_000,
            "the UE's first packet to N6's last"
        );
        let window = &entries[1]["context"]["norm"];
        assert!(window
            .as_array()
            .unwrap()
            .iter()
            .any(|n| n["metric"] == "path.app-ue.p50_ns" && n["value"] == 1_000_000));

        let c = counters(&run.stats, &run.joiner.stats);
        assert_eq!(
            (c["with_cu"].as_u64(), c["with_cu_tap"].as_u64()),
            (Some(1), Some(1))
        );
        assert_eq!(c["rows_lost"], 2);

        let journeys = std::fs::read_to_string(dir.join("run-1/trace-join/journeys.csv")).unwrap();
        assert_eq!(journeys.lines().count(), 2);
        assert!(journeys
            .lines()
            .nth(1)
            .unwrap()
            .starts_with("00000000000000aa,uplink,rtps:"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
