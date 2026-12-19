//! pkt-tap binary: record every IP packet on an interface (Linux), or in a
//! pcap file, as `<RUNS_DIR>/<RUN_ID>/pkt-<site>/packets.csv`.
//!
//! Usage: `pkt-tap [--pcap FILE]`. Environment:
//!   TRACE_IFACE         interfaces, comma separated (live: required; pcap:
//!                       the name rows carry, default the file name)
//!   TRACE_SITE          ue | du | cu | edge | ...: the `pkt-<site>` directory
//!                       (default: the short host name)
//!   TRACE_FILTER        udp[:P|:A-B], tcp[:P|:A-B], gtpu; comma or space
//!                       separated, OR'ed (default: every IP packet)
//!   TRACE_PDCP_SN_BITS  PDCP SN length on F1-U, 12 or 18 (default 18)
//!   TRACE_RTP_EXT_ID    RTP header extension ID of the send-timestamp
//!                       extension (default 12)
//!   PTP_DEVICE          PHC for the ptp column, e.g. /dev/ptp0 (optional)
//!   RUN_ID              experiment run id (default "dev-run"); ignored under
//!                       the admin, which names the runs
//!   RUNS_DIR            base output directory (default "runs")
//!   TRACE_JOIN_ADDR     trace-join's host[:port] (port 55620): every row also
//!                       goes there, best effort, for the live join (optional)
//!   ADMIN_URL           admin service, e.g. ws://edge:8099/ws/node: live
//!                       capture records only while the admin has a run on

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};

use pkt_tap::{Config, Stats};

static STOP: AtomicBool = AtomicBool::new(false);

const USAGE: &str = "usage: pkt-tap [--pcap FILE]

Records one CSV row per IP packet in <RUNS_DIR>/<RUN_ID>/pkt-<TRACE_SITE>/packets.csv.
Live capture (Linux) reads the interfaces in TRACE_IFACE; --pcap replays a
classic pcap file instead. See ran/pkt-tap/README.md for the variables.";

fn main() -> ExitCode {
    let mut pcap: Option<PathBuf> = None;
    let mut args = std::env::args_os().skip(1);
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--pcap") => match args.next() {
                Some(p) => pcap = Some(PathBuf::from(p)),
                None => return usage("--pcap needs a file"),
            },
            Some("-h" | "--help") => {
                println!("{USAGE}");
                return ExitCode::SUCCESS;
            }
            _ => return usage(&format!("unexpected argument {}", arg.to_string_lossy())),
        }
    }
    let cfg = match Config::from_env() {
        Ok(c) => c,
        Err(e) => {
            eprintln!("[pkt-tap] {e}");
            return ExitCode::from(2);
        }
    };
    on_signal_stop();

    let filter = if cfg.filter.is_empty() {
        "all IP"
    } else {
        cfg.filter.as_str()
    };
    let result = match &pcap {
        Some(path) => {
            eprintln!(
                "[pkt-tap] replaying {} site={} filter={filter} -> {} (run_id={})",
                path.display(),
                cfg.site,
                cfg.out_dir().display(),
                cfg.run_id
            );
            pkt_tap::replay_pcap(path, &cfg, &STOP)
        }
        None => live(&cfg, filter),
    };
    match result {
        Ok(stats) => {
            summary(&stats);
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("[pkt-tap] {e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(target_os = "linux")]
fn live(cfg: &Config, filter: &str) -> std::io::Result<Stats> {
    let admin_url = std::env::var("ADMIN_URL").unwrap_or_default();
    if !admin_url.trim().is_empty() {
        eprintln!(
            "[pkt-tap] capturing on {} site={} filter={filter} -> {}/<run_id>/pkt-{} when the admin starts a run",
            cfg.ifaces.join(","),
            cfg.site,
            cfg.runs_dir.display(),
            cfg.site
        );
        #[cfg(feature = "admin")]
        return pkt_tap::control::capture(cfg, &STOP, admin_url.trim(), &pkt_tap::host_name());
        #[cfg(not(feature = "admin"))]
        return Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "ADMIN_URL is set but this build has no admin feature",
        ));
    }
    eprintln!(
        "[pkt-tap] capturing on {} site={} filter={filter} -> {} (run_id={})",
        cfg.ifaces.join(","),
        cfg.site,
        cfg.out_dir().display(),
        cfg.run_id
    );
    pkt_tap::live::capture(cfg, &STOP)
}

#[cfg(not(target_os = "linux"))]
fn live(_cfg: &Config, _filter: &str) -> std::io::Result<Stats> {
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "live capture needs Linux (AF_PACKET); replay a capture with --pcap FILE",
    ))
}

fn usage(msg: &str) -> ExitCode {
    eprintln!("[pkt-tap] {msg}\n{USAGE}");
    ExitCode::from(2)
}

fn summary(s: &Stats) {
    eprintln!("[pkt-tap] done: {}", s.summary());
}

/// SIGINT and SIGTERM set [`STOP`]; the capture loop notices within 200 ms
/// and writes the last stats row.
fn on_signal_stop() {
    extern "C" fn handler(_: libc::c_int) {
        STOP.store(true, Ordering::SeqCst);
    }
    // SAFETY: the handler only stores to an atomic, which is signal-safe.
    unsafe {
        let h = handler as extern "C" fn(libc::c_int) as *const () as libc::sighandler_t;
        libc::signal(libc::SIGINT, h);
        libc::signal(libc::SIGTERM, h);
    }
}
