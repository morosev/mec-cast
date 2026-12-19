//! Run control by the admin service (ADR-0007), for live capture.
//!
//! With `ADMIN_URL` set, the tap opens its sockets at once but records only
//! while the admin has a run on: `run.start` opens
//! `<RUNS_DIR>/<run_id>/pkt-<site>/`, `run.stop` finishes it. Between runs it
//! reads its sockets and drops what it reads, so their queues never fill.
//! `RUN_ID` is ignored. The node is `pkt-<host>-<site>`: a host may run one
//! tap per site.

use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::TryRecvError;
use std::sync::Arc;
use std::time::{Duration, Instant};

use mec_cast_telemetry::admin::{self, AdminConfig, Command};
use serde_json::{json, Value};

use crate::live::Capture;
use crate::{Config, Stats};

const NODE_TYPE: &str = "pkt";
const STATUS_EVERY: Duration = Duration::from_secs(2);

/// Capture under the admin's control until `stop` is set. Returns the
/// counters of the last run recorded.
pub fn capture(cfg: &Config, stop: &AtomicBool, url: &str, host: &str) -> io::Result<Stats> {
    let mut capture = Capture::open_idle(cfg)?;
    let mut admin_cfg = AdminConfig::new(url, NODE_TYPE, host, 0);
    admin_cfg.node_id = format!("{NODE_TYPE}-{host}-{}", cfg.site);
    eprintln!("[pkt-tap] admin at {url} as {}", admin_cfg.node_id);
    let admin_stop = Arc::new(AtomicBool::new(false));
    let (handle, commands) = admin::spawn(admin_cfg, Arc::clone(&admin_stop));

    let mut last = Stats::default();
    let mut last_status = Instant::now();
    let mut failure = None;
    let result = capture.run_with(stop, |c| {
        let mut report = None;
        // A command changes what the admin should see now.
        let mut send_now = false;
        loop {
            let command = commands.try_recv();
            send_now |= command.is_ok();
            match command {
                Ok(Command::Start { run_id }) => {
                    if c.recording().map(|(id, _)| id) == Some(run_id.as_str()) {
                        continue;
                    }
                    match c.start(&run_id) {
                        Ok(previous) => {
                            if let Some(s) = previous {
                                last = s;
                            }
                            eprintln!("[pkt-tap] recording run {run_id}");
                            handle.set_identity("running", Some(&run_id));
                        }
                        Err(e) => {
                            eprintln!("[pkt-tap] cannot start run {run_id}: {e}");
                            failure = Some(e.to_string());
                        }
                    }
                }
                Ok(Command::Stop) => {
                    if let Some(s) = c.stop() {
                        eprintln!("[pkt-tap] run stopped: {}", s.summary());
                        last = s;
                        report = Some(stats_json(&s));
                    }
                    handle.set_identity("idle", None);
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    stop_all(&admin_stop);
                    break;
                }
            }
        }
        if send_now || last_status.elapsed() >= STATUS_EVERY {
            last_status = Instant::now();
            handle.status(status(c, failure.as_deref(), report.unwrap_or(json!({}))));
        }
    });
    if let Some(s) = capture.stop() {
        last = s;
    }
    handle.goodbye(None, stats_json(&last));
    stop_all(&admin_stop);
    let admin_report = handle.shutdown();
    eprintln!("[pkt-tap] admin: {admin_report:?}");
    result.map(|()| last)
}

fn stop_all(flag: &AtomicBool) {
    flag.store(true, Ordering::SeqCst);
}

fn status(c: &Capture, failure: Option<&str>, report: Value) -> Value {
    let cfg = c.config();
    let params = json!({
        "site": cfg.site,
        "ifaces": cfg.ifaces.join(","),
        "filter": cfg.filter,
        "pdcp_sn_bits": cfg.decode.pdcp_sn_bits,
        "rtp_ext_id": cfg.decode.rtp_ext_id,
        "ptp_device": cfg.ptp_device,
        // The admin's manifest names each participant's directory from this.
        "out_leaf": format!("pkt-{}", cfg.site),
    });
    let (state, run_id, counters) = match c.recording() {
        Some((id, s)) => ("running", Some(id), stats_json(&s)),
        None => ("idle", None, json!({})),
    };
    let mut payload = admin::status_payload(
        NODE_TYPE,
        state,
        run_id,
        params,
        Vec::new(),
        counters,
        report,
    );
    payload["last_error"] = json!(failure);
    payload
}

/// The counters as the admin takes them: integers only.
pub fn stats_json(s: &Stats) -> Value {
    json!({
        "seen": s.seen,
        "recorded": s.recorded,
        "filtered": s.filtered,
        "not_ip": s.not_ip,
        "bad_ip": s.bad_ip,
        "frag_orphans": s.frag_orphans,
        "kernel_drops": s.kernel_drops,
        "write_errors": s.write_errors,
        "ts_fallback": s.ts_fallback,
    })
}
