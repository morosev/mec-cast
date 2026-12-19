//! ran-collector binary: one per RAN component, beside OCUDU's DU or CU.
//!
//! Environment:
//!   RAN_NODE            du | cu (default du): the admin node type, and the
//!                       run folder ran-du/ or ran-cu/
//!   RAN_METRICS_SOURCE  udp | ws | auto (default auto: listen on both, lock
//!                       onto whichever delivers first). OCUDU and srsRAN
//!                       25.04+ speak ws only
//!   RAN_METRICS_ADDR    UDP bind address (default 0.0.0.0:55555 — srsRAN
//!                       <= 24.x `metrics.addr/port`)
//!   RAN_METRICS_WS      the DU's or CU's `remote_control` WebSocket,
//!                       host:port or ws:// URL (default 127.0.0.1:8001 for
//!                       the DU, 127.0.0.1:8011 for the CU)
//!   RAN_TRACE_ADDR      where the OCUDU fork's trace records arrive (UDP;
//!                       default 127.0.0.1:55610 for the DU, 127.0.0.1:55611
//!                       for the CU; `off` switches the trace tap off). Each
//!                       run keeps them in <run>/ran-<node>/trace.rtr.zst
//!   TRACE_JOIN_ADDR     trace-join's host[:port] (port 55620): the DU's PDU
//!                       rows, or the CU-UP's PDCP records, also go there,
//!                       best effort, for the live join (optional)
//!   PTP_DEVICE          PHC for ptp.reliable, e.g. /dev/ptp0 (optional)
//!   RAN_RAW_REPORTS     keep every report in <run>/ran-<node>/reports.jsonl (default 1)
//!   RAN_LOGGING         send every report to the logging service (default 1;
//!                       0 keeps the run directory only). Independent of the
//!                       xApp's KPM_LOGGING: the tap alone can feed it.
//!   RUN_ID              experiment run id (default "dev-run")
//!   LOGGING_URL       mec-cast-logging-service base URL (optional)
//!   RUNS_DIR          base output directory (default "runs")
//!   ADMIN_URL         admin service, e.g. ws://edge:8099/ws/node (optional)
//!
//! With no ADMIN_URL the collector records immediately under the environment's
//! RUN_ID, exactly as it always has. With one, the run lifecycle moves to the
//! admin and RUN_ID is ignored — see ADR-0007.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use ran_collector::source::{self, SourceKind};
use ran_collector::{run, CollectorConfig, RanNode};

/// An unset variable and an empty one mean the same here: compose passes
/// `${VAR:-}`, so "not configured" routinely arrives as "".
fn env(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|s| !s.is_empty())
}

fn main() -> std::io::Result<()> {
    // `ran-collector pdus FILE`: a DU trace file's PDU rows, on stdout.
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some("pdus") {
        let Some(path) = args.get(2) else {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "usage: ran-collector pdus <ran-du/trace.rtr.zst>",
            ));
        };
        let data = ran_collector::trace::read_file(std::path::Path::new(path))?;
        let (rows, malformed) = ran_collector::pdus::from_file(&data);
        use std::io::Write as _;
        let mut out = std::io::BufWriter::new(std::io::stdout().lock());
        writeln!(out, "{}", ran_collector::pdus::CSV_HEADER)?;
        for r in &rows {
            writeln!(out, "{}", r.csv())?;
        }
        eprintln!(
            "[ran-collector] {} PDUs, {malformed} malformed datagrams",
            rows.len()
        );
        return Ok(());
    }
    // `ran-collector tbs FILE`: a DU trace file's transmissions, on stdout.
    if args.get(1).map(String::as_str) == Some("tbs") {
        let Some(path) = args.get(2) else {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "usage: ran-collector tbs <ran-du/trace.rtr.zst>",
            ));
        };
        let data = ran_collector::trace::read_file(std::path::Path::new(path))?;
        let (rows, malformed) = ran_collector::tbs::from_file(&data);
        use std::io::Write as _;
        let mut out = std::io::BufWriter::new(std::io::stdout().lock());
        writeln!(out, "{}", ran_collector::tbs::CSV_HEADER)?;
        for r in &rows {
            writeln!(out, "{}", r.csv())?;
        }
        eprintln!(
            "[ran-collector] {} transmissions, {malformed} malformed datagrams",
            rows.len()
        );
        return Ok(());
    }
    let invalid = |e| std::io::Error::new(std::io::ErrorKind::InvalidInput, e);
    let node = RanNode::parse(&env("RAN_NODE").unwrap_or_default()).map_err(invalid)?;
    let kind =
        SourceKind::parse(&env("RAN_METRICS_SOURCE").unwrap_or_default()).map_err(invalid)?;
    let udp = env("RAN_METRICS_ADDR").unwrap_or_else(|| "0.0.0.0:55555".into());
    let ws = env("RAN_METRICS_WS").unwrap_or_else(|| node.default_ws().into());
    // Empty RUN_ID is how the lab compose says "the admin names the runs";
    // standalone, it falls back to dev-run exactly as an unset one always did.
    let run_id = env("RUN_ID").unwrap_or_else(|| "dev-run".into());
    let runs_dir = env("RUNS_DIR").unwrap_or_else(|| "runs".into());

    let mut cfg = CollectorConfig::new(run_id.clone(), runs_dir);
    cfg.node = node;
    cfg.logging_url = env("LOGGING_URL");
    cfg.ptp_device = env("PTP_DEVICE");
    cfg.raw_reports = !matches!(
        env("RAN_RAW_REPORTS").as_deref(),
        Some("0" | "false" | "no")
    );
    cfg.log_metrics = !matches!(env("RAN_LOGGING").as_deref(), Some("0" | "false" | "no"));

    let stop = Arc::new(AtomicBool::new(false));
    let trace_addr = env("RAN_TRACE_ADDR").unwrap_or_else(|| node.default_trace_addr().into());
    if !matches!(trace_addr.as_str(), "off" | "0" | "false" | "no") {
        let join_addr = env("TRACE_JOIN_ADDR");
        let source = format!("{}-{}", node.as_str(), hostname());
        let tap = ran_collector::trace::TraceTap::spawn(
            &trace_addr,
            node == RanNode::Du,
            join_addr.as_deref().map(|a| (a, source.as_str())),
            Arc::clone(&stop),
        )?;
        if let (Some(a), true) = (&join_addr, tap.joins()) {
            eprintln!("[ran-collector] trace rows also to trace-join at {a}");
        }
        eprintln!("[ran-collector] trace records on udp {}", tap.local_addr());
        cfg.trace = Some(tap);
    }

    let metrics = source::open(kind, &udp, &ws)?;
    eprintln!(
        "[ran-collector] node={} source={} udp={udp} ws={ws} (run_id={run_id}) logging={}",
        node.as_str(),
        kind.as_str(),
        cfg.logging_state()
    );

    {
        let stop = Arc::clone(&stop);
        ctrlc_handler(move || stop.store(true, Ordering::SeqCst));
    }

    let admin_url = std::env::var("ADMIN_URL").unwrap_or_default();
    let trace = cfg.trace.clone();
    let report = if admin_url.is_empty() {
        run(metrics, cfg, &stop)?
    } else {
        #[cfg(feature = "admin")]
        {
            let host = hostname();
            eprintln!("[ran-collector] admin at {admin_url} (host={host})");
            // The admin names the runs; each session derives its own
            // <runs_dir>/<run_id>/ran-<node>/ from the base cfg carries.
            ran_collector::run_with_admin(
                metrics,
                cfg,
                Arc::clone(&stop),
                mec_cast_telemetry::admin::AdminConfig::new(admin_url, node.as_str(), host, 0),
            )?
        }
        #[cfg(not(feature = "admin"))]
        {
            eprintln!("[ran-collector] ADMIN_URL set but this build has no admin feature");
            run(metrics, cfg, &stop)?
        }
    };
    stop.store(true, Ordering::SeqCst);
    if let Some(t) = trace {
        t.join();
    }
    eprintln!("[ran-collector] done: {report:?}");
    Ok(())
}

/// This machine's name, for the stable node id the admin addresses and the
/// trace rows' source.
fn hostname() -> String {
    std::fs::read_to_string("/etc/hostname")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| std::env::var("HOSTNAME").ok())
        .unwrap_or_else(|| "unknown".into())
}

/// Minimal SIGINT/SIGTERM hook without external crates.
fn ctrlc_handler<F: Fn() + Send + Sync + 'static>(f: F) {
    use std::sync::OnceLock;
    static HANDLER: OnceLock<Box<dyn Fn() + Send + Sync>> = OnceLock::new();
    let _ = HANDLER.set(Box::new(f));

    extern "C" fn trampoline(_: libc::c_int) {
        if let Some(h) = HANDLER.get() {
            h();
        }
    }
    // SAFETY: installing a signal handler that only flips an atomic flag.
    unsafe {
        let handler = trampoline as extern "C" fn(libc::c_int) as *const () as libc::sighandler_t;
        libc::signal(libc::SIGINT, handler);
        libc::signal(libc::SIGTERM, handler);
    }
}
