//! trace-join: each packet's path through the RAN.
//!
//!   trace-join RUN_DIR [--ue-site SITE] [--out DIR]     a recorded run, offline
//!   trace-join serve                        live, on the infra host
//!
//! Live, it takes rows over UDP from the packet taps and the DU's and CU's
//! collectors (their TRACE_JOIN_ADDR) and reads, from the environment:
//!   TRACE_JOIN_LISTEN   UDP bind (default 0.0.0.0:55620)
//!   RUNS_DIR            base output directory (default "runs")
//!   LOGGING_URL         logging service; omit to write the run files only
//!   TRACE_UE_SITE       the UE tap's TRACE_SITE (default "ue")
//!   ADMIN_URL           the admin service: node join-<host>-0, its status the
//!                       admin's run's sources and join counts (optional)
//!
//! Reads a run folder (the taps' `pkt-*/packets.csv`, `ran-du/trace.rtr.zst`,
//! `ran-cu/trace.rtr.zst`), joins them, and writes `RUN_DIR/trace-join/`:
//! `journeys.csv` (one row per packet), `frames.csv` (per application frame)
//! and `windows.csv` (each segment's percentiles per second); with a DU trace,
//! `tbs.csv` (one row per transmission, with the frames it carried). Prints a summary.

use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use trace_join::{
    input, path, quantile, tbs, Dir, Frames, Joiner, Journey, Stage, Windows, FRAME_GAP_NS,
    FRAME_HEADER, JOURNEY_HEADER, WINDOW_HEADER,
};

fn write_csv<T>(
    file: &Path,
    header: &str,
    rows: &[T],
    line: impl Fn(&T) -> String,
) -> io::Result<()> {
    let mut out = BufWriter::new(std::fs::File::create(file)?);
    writeln!(out, "{header}")?;
    for r in rows {
        writeln!(out, "{}", line(r))?;
    }
    out.flush()
}

fn env(k: &str) -> Option<String> {
    std::env::var(k).ok().filter(|v| !v.trim().is_empty())
}

fn serve() -> io::Result<()> {
    let mut cfg = trace_join::live::LiveConfig::default();
    if let Some(v) = env("TRACE_JOIN_LISTEN") {
        cfg.listen = v;
    }
    if let Some(v) = env("RUNS_DIR") {
        cfg.runs_dir = PathBuf::from(v);
    }
    cfg.logging_url = env("LOGGING_URL");
    if let Some(v) = env("TRACE_UE_SITE") {
        cfg.ue_site = v;
    }
    cfg.admin_url = env("ADMIN_URL");
    cfg.host = host_name();
    static STOP: AtomicBool = AtomicBool::new(false);
    extern "C" fn on_signal(_: libc::c_int) {
        STOP.store(true, Ordering::SeqCst);
    }
    // SAFETY: the handler only stores to an atomic, which is async-signal-safe.
    unsafe {
        libc::signal(libc::SIGINT, on_signal as *const () as libc::sighandler_t);
        libc::signal(libc::SIGTERM, on_signal as *const () as libc::sighandler_t);
    }
    trace_join::live::serve(&cfg, &STOP)
}

fn main() -> io::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("serve") {
        return serve();
    }
    let mut run_dir: Option<PathBuf> = None;
    let mut ue_site = "ue".to_string();
    let mut out_dir: Option<PathBuf> = None;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--ue-site" => ue_site = it.next().cloned().unwrap_or_default(),
            "--out" => out_dir = it.next().map(PathBuf::from),
            "-h" | "--help" => {
                eprintln!(
                    "usage: trace-join RUN_DIR [--ue-site SITE] [--out DIR] | trace-join serve"
                );
                return Ok(());
            }
            other => run_dir = Some(PathBuf::from(other)),
        }
    }
    let Some(run_dir) = run_dir else {
        eprintln!("usage: trace-join RUN_DIR [--ue-site SITE] [--out DIR] | trace-join serve");
        std::process::exit(2);
    };

    let mut joiner = Joiner::new(&ue_site, 0);
    let mut tb_rows = Vec::new();
    let mut ue_packets = [0u64; 2];
    for (site, rows) in input::taps(&run_dir)? {
        eprintln!("[trace-join] pkt-{site}: {} rows", rows.len());
        for r in rows {
            if r.site == ue_site && r.fp.is_some() {
                match r.out {
                    Some(true) => ue_packets[0] += 1,
                    Some(false) => ue_packets[1] += 1,
                    None => {}
                }
            }
            joiner.tap(r);
        }
    }
    for (node, load) in [("cu", true), ("du", false)] {
        let file = ran_collector::trace::find_file(&run_dir.join(format!("ran-{node}")));
        let Ok(data) = ran_collector::trace::read_file(&file) else {
            eprintln!("[trace-join] no {}", file.display());
            continue;
        };
        if load {
            let rows = input::pdcp(&data);
            eprintln!("[trace-join] ran-cu: {} PDCP records", rows.len());
            rows.into_iter().for_each(|r| joiner.pdcp(r));
        } else {
            let rows = input::du(&data);
            eprintln!("[trace-join] ran-du: {} PDU rows", rows.len());
            rows.into_iter().for_each(|r| joiner.du(r));
            tb_rows = ran_collector::tbs::from_file(&data).0;
        }
    }

    let mut journeys = Vec::new();
    joiner.finish(&mut journeys);
    // In the order the live join lets them go, so that frames group the same.
    journeys.sort_by_key(|j| j.updated);
    let (mut frames, mut windows) = (Frames::new(FRAME_GAP_NS), Windows::new(1_000_000_000, 0));
    let (mut frame_rows, mut window_rows) = (Vec::new(), Vec::new());
    for j in &journeys {
        frames.add(j);
        frames.poll(&mut frame_rows);
        windows.add(j);
    }
    frames.finish(&mut frame_rows);
    windows.finish(&mut window_rows);

    // The live service writes RUN_DIR/trace-join on the infra host: --out
    // keeps an offline join beside it rather than over it.
    let out = out_dir.unwrap_or_else(|| run_dir.join("trace-join"));
    std::fs::create_dir_all(&out)?;
    write_csv(
        &out.join("journeys.csv"),
        JOURNEY_HEADER,
        &journeys,
        Journey::csv,
    )?;
    write_csv(&out.join("frames.csv"), FRAME_HEADER, &frame_rows, |f| {
        f.csv()
    })?;
    write_csv(&out.join("windows.csv"), WINDOW_HEADER, &window_rows, |w| {
        w.csv()
    })?;
    if !tb_rows.is_empty() {
        let carried = tbs::frames_of(&tb_rows, &journeys, &frame_rows);
        let rows: Vec<_> = tb_rows.iter().zip(&carried).collect();
        write_csv(
            &out.join("tbs.csv"),
            &format!("{},{}", ran_collector::tbs::CSV_HEADER, tbs::FRAME_COLUMNS),
            &rows,
            |(tb, frames)| format!("{},{}", tb.csv(), frames.csv()),
        )?;
    }

    let s = joiner.stats;
    println!(
        "{} journeys, {} frames; DU rows joined to the CU-UP {}/{} ({} without a TEID); tap rows without a fingerprint {}, \
         of which joined by TEID and PDCP SN {}",
        journeys.len(),
        frame_rows.len(),
        s.du_joined,
        s.du_rows,
        s.du_no_teid,
        s.tap_no_fp,
        s.tap_by_teid
    );
    summary(&journeys, &ue_packets);
    println!("wrote {}", out.display());
    Ok(())
}

/// Per direction: how many of the UE's packets each stage saw, then each
/// segment over the whole run.
fn summary(journeys: &[Journey], ue_packets: &[u64; 2]) {
    for (i, dir) in [Dir::Up, Dir::Down].into_iter().enumerate() {
        let js: Vec<&Journey> = journeys
            .iter()
            .filter(|j| j.dir == Some(dir) && j.at(Stage::Ue).is_some())
            .collect();
        if js.is_empty() {
            continue;
        }
        println!("\n{} — {} packets at the UE tap", dir.name(), ue_packets[i]);
        let seen: Vec<String> = path(dir)
            .iter()
            .map(|s| {
                format!(
                    "{} {}",
                    s.name(),
                    js.iter().filter(|j| j.at(*s).is_some()).count()
                )
            })
            .collect();
        println!("  seen at: {}", seen.join(", "));
        let mut segs: Vec<((Stage, Stage), Vec<i64>)> = Vec::new();
        for j in &js {
            for (a, b, d) in j.segments() {
                match segs.iter_mut().find(|(k, _)| *k == (a, b)) {
                    Some((_, v)) => v.push(d),
                    None => segs.push(((a, b), vec![d])),
                }
            }
        }
        let pos = |s: Stage| path(dir).iter().position(|x| *x == s).unwrap_or(99);
        segs.sort_by_key(|((a, b), _)| (pos(*a), pos(*b)));
        println!(
            "  {:<22} {:>7} {:>10} {:>10} {:>10}",
            "segment", "n", "p50 ms", "p95 ms", "max ms"
        );
        for ((a, b), mut v) in segs {
            v.sort_unstable();
            let ms = |x: i64| x as f64 / 1e6;
            println!(
                "  {:<22} {:>7} {:>10.3} {:>10.3} {:>10.3}",
                format!("{}-{}", a.name(), b.name()),
                v.len(),
                ms(quantile(&v, 0.5)),
                ms(quantile(&v, 0.95)),
                ms(*v.last().unwrap())
            );
        }
    }
}

/// This machine's name, for the admin's node id.
fn host_name() -> String {
    std::fs::read_to_string("/etc/hostname")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| std::env::var("HOSTNAME").ok())
        .unwrap_or_else(|| "unknown".into())
}
