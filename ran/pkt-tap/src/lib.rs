//! pkt-tap: one row per IP packet seen on an interface, so a packet can be
//! followed from the UE host's modem interface through F1-U and N3 to the
//! edge's N6, and its delay split into the segments between them.
//!
//! Each row carries the packet's fingerprint (`ran/trace/fingerprint.md`),
//! which every tap, the CU-UP and the Python tools compute alike, and the
//! keys that map it to an application frame: the RTPS writer GUID, writerSN
//! and TimingEnvelope seq, or the RTP SSRC and timestamp.
//!
//! The pipeline is [`Tap`]: [`Tap::packet`] for every frame, [`Tap::tick`]
//! once a second, [`Tap::finish`] at the end. [`replay_pcap`] feeds it from a
//! classic pcap file, `live::capture` (Linux) from AF_PACKET sockets.

#[cfg(all(target_os = "linux", feature = "admin"))]
pub mod control;
pub mod dissect;
pub mod filter;
pub mod fingerprint;
#[cfg(target_os = "linux")]
pub mod live;
pub mod pcap;
pub mod record;

use std::fs::File;
use std::io::{self, BufReader, ErrorKind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use mec_cast_telemetry::{PtpMonitor, PtpQuality};

pub use dissect::{dissect, DecodeCfg, Dir, Encap, Link, Packet, Skip};
pub use filter::{Filter, Verdict};
pub use record::Stats;

use mec_cast_telemetry::rows::RowSender;
use record::{CsvFile, Row, PACKETS_HEADER, STATS_HEADER};

const SECOND_NS: i64 = 1_000_000_000;

/// The tap's configuration, from the environment.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Config {
    /// `TRACE_IFACE`: the interfaces to capture on, comma separated. Live
    /// capture needs at least one; a pcap replay takes at most one, as the
    /// name its rows carry.
    pub ifaces: Vec<String>,
    /// `TRACE_SITE`: where this tap sits (`ue`, `du`, `cu`, `edge`...); names
    /// the directory `pkt-<site>`. Default: the short host name.
    pub site: String,
    /// `TRACE_FILTER`, checked: see [`filter`].
    pub filter: String,
    /// `TRACE_PDCP_SN_BITS` (12 or 18) and `TRACE_RTP_EXT_ID` (1-255).
    pub decode: DecodeCfg,
    /// `RUN_ID`, default `dev-run`.
    pub run_id: String,
    /// `RUNS_DIR`, default `runs`.
    pub runs_dir: PathBuf,
    /// `PTP_DEVICE`, the PHC for the `ptp` column (live only).
    pub ptp_device: Option<String>,
    /// `TRACE_JOIN_ADDR`: trace-join's `host[:port]`, which also gets every
    /// row (best effort, `mec_cast_telemetry::rows`). None: the file only.
    pub join_addr: Option<String>,
}

impl Config {
    /// Read the configuration from the process environment.
    pub fn from_env() -> Result<Self, String> {
        Self::from_lookup(|k| std::env::var(k).ok())
    }

    /// Read the configuration through `get`. An empty variable counts as
    /// unset: compose passes `${VAR:-}`.
    pub fn from_lookup(get: impl Fn(&str) -> Option<String>) -> Result<Self, String> {
        let var = |k: &str| {
            get(k)
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
        };
        let mut ifaces: Vec<String> = Vec::new();
        for name in var("TRACE_IFACE").unwrap_or_default().split(',') {
            let name = name.trim();
            if name.is_empty() {
                continue;
            }
            if ifaces.iter().any(|n| n == name) {
                return Err(format!("TRACE_IFACE names {name} twice"));
            }
            ifaces.push(name.to_string());
        }
        let site = match var("TRACE_SITE") {
            Some(s) if valid_site(&s) => s,
            Some(s) => {
                return Err(format!(
                    "TRACE_SITE `{s}`: use letters, digits, `_`, `.` and `-` only"
                ))
            }
            None => default_site(),
        };
        let filter = var("TRACE_FILTER").unwrap_or_default();
        Filter::parse(&filter)?;
        let pdcp_sn_bits = match var("TRACE_PDCP_SN_BITS").as_deref() {
            None | Some("18") => 18,
            Some("12") => 12,
            Some(v) => return Err(format!("TRACE_PDCP_SN_BITS `{v}`: 12 or 18")),
        };
        let rtp_ext_id = match var("TRACE_RTP_EXT_ID") {
            None => 12,
            Some(v) => v.parse::<u8>().ok().filter(|&id| id >= 1).ok_or_else(|| {
                format!("TRACE_RTP_EXT_ID `{v}`: 1-14 (one-byte form) or up to 255")
            })?,
        };
        Ok(Self {
            ifaces,
            site,
            filter,
            decode: DecodeCfg {
                pdcp_sn_bits,
                rtp_ext_id,
            },
            run_id: var("RUN_ID").unwrap_or_else(|| "dev-run".into()),
            runs_dir: PathBuf::from(var("RUNS_DIR").unwrap_or_else(|| "runs".into())),
            ptp_device: var("PTP_DEVICE"),
            join_addr: var("TRACE_JOIN_ADDR"),
        })
    }

    /// `<RUNS_DIR>/<RUN_ID>/pkt-<site>`.
    pub fn out_dir(&self) -> PathBuf {
        self.runs_dir
            .join(&self.run_id)
            .join(format!("pkt-{}", self.site))
    }
}

fn valid_site(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
}

/// This machine's name: the admin's node id holds it.
pub fn host_name() -> String {
    hostname()
        .map(|h| h.trim().to_string())
        .filter(|h| !h.is_empty())
        .unwrap_or_else(|| "unknown".into())
}

/// The host name up to its first dot, with anything a directory name should
/// not hold replaced. In a container that is the container's name, so set
/// `TRACE_SITE` there.
fn default_site() -> String {
    let host = hostname().unwrap_or_default();
    let short: String = host
        .split('.')
        .next()
        .unwrap_or_default()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if short.is_empty() {
        "host".into()
    } else {
        short
    }
}

#[cfg(unix)]
fn hostname() -> Option<String> {
    let mut buf = [0u8; 256];
    // SAFETY: the buffer is valid for its length; the scan below stops at its
    // end whether or not gethostname NUL-terminated it.
    let r = unsafe { libc::gethostname(buf.as_mut_ptr().cast(), buf.len()) };
    if r != 0 {
        return None;
    }
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    String::from_utf8(buf[..end].to_vec()).ok()
}

#[cfg(not(unix))]
fn hostname() -> Option<String> {
    std::env::var("COMPUTERNAME").ok()
}

/// What the capture knows about a frame beyond its bytes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Meta {
    /// CLOCK_REALTIME, ns: the kernel's receive or transmit stamp, or the
    /// pcap record's.
    pub t_ns: i64,
    /// Index into the interface names the tap was opened with.
    pub iface: usize,
    /// The direction, when the capture knows it; otherwise the link header's.
    pub dir: Dir,
    pub link: Link,
}

/// The pipeline from frames to run files.
pub struct Tap {
    site: String,
    ifaces: Vec<String>,
    decode: DecodeCfg,
    filter: Filter,
    packets: CsvFile,
    stats_file: CsvFile,
    stats: Stats,
    ptp: Option<PtpMonitor>,
    ptp_last: Option<PtpQuality>,
    write_warned: bool,
    /// The rows, to trace-join as well.
    join: Option<RowSender>,
}

impl Tap {
    /// Open the run files under [`Config::out_dir`]. `ifaces` are the names
    /// rows carry, indexed by [`Meta::iface`]; `ptp` is `None` when the clock
    /// is not this host's now (a pcap replay), which leaves the PTP columns
    /// empty.
    pub fn open(cfg: &Config, ifaces: Vec<String>, ptp: Option<PtpMonitor>) -> io::Result<Self> {
        let dir = cfg.out_dir();
        let filter =
            Filter::parse(&cfg.filter).map_err(|e| io::Error::new(ErrorKind::InvalidInput, e))?;
        let ptp_last = ptp.as_ref().map(PtpMonitor::poll);
        // A join address that does not resolve costs the live join, not the run.
        let join = cfg.join_addr.as_deref().and_then(|addr| {
            match RowSender::new(addr, "pkt", &format!("pkt-{}", cfg.site), PACKETS_HEADER) {
                Ok(mut s) => {
                    s.set_run(&cfg.run_id);
                    Some(s)
                }
                Err(e) => {
                    eprintln!("[pkt-tap] TRACE_JOIN_ADDR {addr}: {e}; rows go to the file only");
                    None
                }
            }
        });
        Ok(Self {
            join,
            site: cfg.site.clone(),
            ifaces,
            decode: cfg.decode,
            filter,
            packets: CsvFile::open(&dir.join("packets.csv"), PACKETS_HEADER)?,
            stats_file: CsvFile::open(&dir.join("stats.csv"), STATS_HEADER)?,
            stats: Stats::default(),
            ptp,
            ptp_last,
            write_warned: false,
        })
    }

    /// Dissect, filter and record one frame.
    pub fn packet(&mut self, meta: &Meta, frame: &[u8]) {
        self.stats.seen += 1;
        let pkt = match dissect(meta.link, frame, meta.t_ns, &self.decode) {
            Ok(p) => p,
            Err(Skip::NotIp) => {
                self.stats.not_ip += 1;
                return;
            }
            Err(Skip::BadIp) => {
                self.stats.bad_ip += 1;
                return;
            }
        };
        match self.filter.verdict(&pkt, meta.t_ns) {
            Verdict::Filtered => {
                self.stats.filtered += 1;
                return;
            }
            Verdict::Orphan => self.stats.frag_orphans += 1,
            Verdict::Record => {}
        }
        let dir = if meta.dir == Dir::Unknown {
            pkt.link_dir
        } else {
            meta.dir
        };
        let row = Row {
            t_ns: meta.t_ns,
            site: &self.site,
            iface: self.ifaces.get(meta.iface).map_or("", String::as_str),
            dir,
            pkt: &pkt,
            ptp: self.ptp_last.map(|q| q.reliable),
        };
        let start = self.packets.buf().len();
        record::packet_row(self.packets.buf(), &row);
        if let Some(join) = self.join.as_mut() {
            if let Ok(line) = std::str::from_utf8(&self.packets.buf()[start..]) {
                join.push(line);
            }
        }
        self.stats.recorded += 1;
        let r = self.packets.end_row();
        self.check(r);
    }

    /// A frame the capture cannot hand over: a link layer it does not know.
    pub fn count_not_ip(&mut self) {
        self.stats.seen += 1;
        self.stats.not_ip += 1;
    }

    /// Packets the kernel dropped before the tap read them.
    pub fn add_kernel_drops(&mut self, n: u64) {
        self.stats.kernel_drops += n;
    }

    /// A packet came without a kernel timestamp and was stamped on read.
    pub fn count_ts_fallback(&mut self) {
        self.stats.ts_fallback += 1;
    }

    /// Once a second: forget old fragments, poll PTP, append a stats row,
    /// and write out the buffered rows.
    pub fn tick(&mut self, now_ns: i64) {
        self.filter.purge(now_ns);
        if let Some(m) = &self.ptp {
            self.ptp_last = Some(m.poll());
        }
        let r = self.packets.flush();
        self.check(r);
        if let Some(join) = self.join.as_mut() {
            join.flush();
        }
        let ptp = self.ptp_last.map(|q| (q.offset_ns, q.reliable));
        record::stats_row(self.stats_file.buf(), now_ns, &self.stats, ptp);
        let r = self.stats_file.flush();
        self.check(r);
    }

    /// The last stats row; everything written out.
    pub fn finish(mut self, now_ns: i64) -> Stats {
        self.tick(now_ns);
        self.stats
    }

    pub fn stats(&self) -> Stats {
        self.stats
    }

    pub fn packets_path(&self) -> &Path {
        self.packets.path()
    }

    fn check(&mut self, r: io::Result<()>) {
        if let Err(e) = r {
            self.stats.write_errors += 1;
            if !self.write_warned {
                self.write_warned = true;
                eprintln!(
                    "[pkt-tap] writing {}: {e}; rows are being lost (counted in write_errors)",
                    self.packets.path().display()
                );
            }
        }
    }
}

/// Replay a classic pcap file through a [`Tap`]. Rows carry the record
/// timestamps; a stats row is written per second of capture time, and the
/// PTP columns stay empty. A truncated last record ends the replay with a
/// warning; `stop` ends it early.
pub fn replay_pcap(path: &Path, cfg: &Config, stop: &AtomicBool) -> io::Result<Stats> {
    if cfg.ifaces.len() > 1 {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "TRACE_IFACE: a pcap replay takes one name",
        ));
    }
    let mut reader = pcap::Reader::new(BufReader::with_capacity(1 << 20, File::open(path)?))?;
    let iface = cfg.ifaces.first().cloned().unwrap_or_else(|| {
        path.file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default()
    });
    let mut tap = Tap::open(cfg, vec![iface], None)?;
    let mut buf = Vec::new();
    let mut next_tick: Option<i64> = None;
    let mut last_t = 0;
    let mut failure = None;
    while !stop.load(Ordering::Relaxed) {
        match reader.next_into(&mut buf) {
            Ok(Some(rec)) => {
                let due = *next_tick.get_or_insert(rec.t_ns + SECOND_NS);
                if rec.t_ns >= due {
                    tap.tick(rec.t_ns);
                    next_tick = Some(rec.t_ns + SECOND_NS);
                }
                let meta = Meta {
                    t_ns: rec.t_ns,
                    iface: 0,
                    dir: Dir::Unknown,
                    link: reader.link,
                };
                tap.packet(&meta, &buf);
                last_t = rec.t_ns;
            }
            Ok(None) => break,
            Err(e) if e.kind() == ErrorKind::UnexpectedEof => {
                eprintln!("[pkt-tap] {}: {e}; stopping there", path.display());
                break;
            }
            Err(e) => {
                failure = Some(e);
                break;
            }
        }
    }
    let stats = tap.finish(last_t);
    match failure {
        Some(e) => Err(e),
        None => Ok(stats),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    fn cfg(vars: &[(&str, &str)]) -> Result<Config, String> {
        let map: HashMap<String, String> = vars
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        Config::from_lookup(|k| map.get(k).cloned())
    }

    #[test]
    fn defaults() {
        let c = cfg(&[]).unwrap();
        assert!(c.ifaces.is_empty());
        assert!(valid_site(&c.site), "{}", c.site);
        assert_eq!(c.filter, "");
        assert_eq!(c.decode, DecodeCfg::default());
        assert_eq!(c.run_id, "dev-run");
        assert_eq!(c.runs_dir, PathBuf::from("runs"));
        assert_eq!(c.ptp_device, None);
    }

    #[test]
    fn empty_means_unset() {
        let c = cfg(&[
            ("RUN_ID", ""),
            ("RUNS_DIR", " "),
            ("TRACE_SITE", ""),
            ("PTP_DEVICE", ""),
            ("TRACE_PDCP_SN_BITS", ""),
        ])
        .unwrap();
        assert_eq!(c.run_id, "dev-run");
        assert_eq!(c.runs_dir, PathBuf::from("runs"));
        assert_eq!(c.ptp_device, None);
        assert_eq!(c.decode.pdcp_sn_bits, 18);
    }

    #[test]
    fn everything_set() {
        let c = cfg(&[
            ("TRACE_IFACE", " f1u0, n3 ,"),
            ("TRACE_SITE", "cu"),
            ("TRACE_FILTER", "udp:7400-7600,gtpu"),
            ("TRACE_PDCP_SN_BITS", "12"),
            ("TRACE_RTP_EXT_ID", "5"),
            ("RUN_ID", "01a16014-5386-7000-a6d6-93c35f5fd215"),
            ("RUNS_DIR", "/data/runs"),
            ("PTP_DEVICE", "/dev/ptp0"),
        ])
        .unwrap();
        assert_eq!(c.ifaces, ["f1u0", "n3"]);
        assert_eq!(c.decode.pdcp_sn_bits, 12);
        assert_eq!(c.decode.rtp_ext_id, 5);
        assert_eq!(
            c.out_dir(),
            PathBuf::from("/data/runs/01a16014-5386-7000-a6d6-93c35f5fd215/pkt-cu")
        );
        assert_eq!(c.ptp_device.as_deref(), Some("/dev/ptp0"));
    }

    #[test]
    fn bad_values_are_refused() {
        for vars in [
            [("TRACE_SITE", "ue/1")],
            [("TRACE_SITE", "ue 1")],
            [("TRACE_FILTER", "icmp")],
            [("TRACE_PDCP_SN_BITS", "7")],
            [("TRACE_RTP_EXT_ID", "0")],
            [("TRACE_RTP_EXT_ID", "256")],
            [("TRACE_IFACE", "eth0,eth0")],
        ] {
            assert!(cfg(&vars).is_err(), "{vars:?}");
        }
    }

    #[test]
    fn the_default_site_is_a_valid_one() {
        assert!(valid_site(&default_site()));
    }
}
