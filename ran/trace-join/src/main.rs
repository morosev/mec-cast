//! trace-join: each packet's path through the RAN.
//!
//!   trace-join RUN_DIR [--ue-site SITE]
//!
//! Reads a run folder (the taps' `pkt-*/packets.csv`, `ran-du/trace.rtr`,
//! `ran-cu/trace.rtr`), joins them, and writes `RUN_DIR/trace-join/`:
//! `journeys.csv` (one row per packet), `frames.csv` (per application frame)
//! and `windows.csv` (each segment's percentiles per second). Prints a summary.

use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};

use trace_join::{
    input, path, quantile, Dir, Frames, Joiner, Journey, Stage, Windows, FRAME_HEADER,
    JOURNEY_HEADER, WINDOW_HEADER,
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

fn main() -> io::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut run_dir: Option<PathBuf> = None;
    let mut ue_site = "ue".to_string();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--ue-site" => ue_site = it.next().cloned().unwrap_or_default(),
            "-h" | "--help" => {
                eprintln!("usage: trace-join RUN_DIR [--ue-site SITE]");
                return Ok(());
            }
            other => run_dir = Some(PathBuf::from(other)),
        }
    }
    let Some(run_dir) = run_dir else {
        eprintln!("usage: trace-join RUN_DIR [--ue-site SITE]");
        std::process::exit(2);
    };

    let mut joiner = Joiner::new(&ue_site, 0);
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
        let file = run_dir.join(format!("ran-{node}/trace.rtr"));
        let Ok(data) = std::fs::read(&file) else {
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
        }
    }

    let mut journeys = Vec::new();
    joiner.finish(&mut journeys);
    let (mut frames, mut windows) = (Frames::new(0), Windows::new(1_000_000_000, 0));
    for j in &journeys {
        frames.add(j);
        windows.add(j);
    }
    let (mut frame_rows, mut window_rows) = (Vec::new(), Vec::new());
    frames.finish(&mut frame_rows);
    windows.finish(&mut window_rows);

    let out = run_dir.join("trace-join");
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

    let s = joiner.stats;
    println!(
        "{} journeys, {} frames; DU rows joined to the CU-UP {}/{}; tap rows without a fingerprint {}",
        journeys.len(),
        frame_rows.len(),
        s.du_joined,
        s.du_rows,
        s.tap_no_fp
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
