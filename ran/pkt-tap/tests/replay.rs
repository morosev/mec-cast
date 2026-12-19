//! Pcap replay end to end: crafted captures through `replay_pcap` and the
//! binary, with and without a filter, into `packets.csv` and `stats.csv`.

mod common;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::AtomicBool;

use common::*;
use pkt_tap::{replay_pcap, Config, Stats};

const FP_RTP: &str = "b915ecd5972e3f53";
const MS: i64 = 1_000_000;

fn dir(name: &str) -> PathBuf {
    let d = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("pkt-tap-replay")
        .join(name);
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn config(runs: &Path, vars: &[(&str, &str)]) -> Config {
    let mut map: HashMap<String, String> = vars
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    map.insert("RUNS_DIR".into(), runs.display().to_string());
    Config::from_lookup(|k| map.get(k).cloned()).unwrap()
}

fn rtp_packet() -> Vec<u8> {
    let times = send_times(T0 + 100_000_000, T0 + 104_500_000);
    let payload: Vec<u8> = (0x80..0x98).collect();
    let rtp = rtp(
        0x1234,
        0x5e3c_7a10,
        0x1a2b_3c4d,
        true,
        &[(3, &[0x00, 0x2a]), (12, &times)],
        &payload,
    );
    ipv4(UE, EDGE, 17, 0x1c46, &udp(50000, 50002, &UE, &EDGE, &rtp))
}

fn n3_packet() -> Vec<u8> {
    let g = gtpu(1, &[(0x85, &[0x10, 0x09])], &rtp_packet());
    ipv4(
        CU_N3,
        UPF_N3,
        17,
        0x0101,
        &udp(2152, 2152, &CU_N3, &UPF_N3, &g),
    )
}

fn f1u_packet() -> Vec<u8> {
    let mut sample = envelope(T0 + 160_000_000, T0 + 171_000_000, 77, 0, false);
    sample.extend((0..40).collect::<Vec<u8>>());
    let mut m = rtps_header(&PREFIX_EDGE);
    m.extend_from_slice(&data([0, 0, 0x13, 0x03], 77, true, &[], &sample));
    let inner = ipv4(EDGE, UE, 17, 0x4d4d, &udp(7413, 7411, &EDGE, &UE, &m));
    let mut pdu = pdcp(0x1a2b3, 18);
    pdu.extend_from_slice(&inner);
    let g = gtpu(0x3a7e, &[(0x84, &[0, 0, 0x00, 0x04, 0xd2])], &pdu);
    ipv4(CU, DU, 17, 0x0202, &udp(2152, 2152, &CU, &DU, &g))
}

/// The packets of the captures, in order, and whether each is IP.
fn packets() -> Vec<(&'static str, Vec<u8>)> {
    let datagram = udp(7411, 7413, &UE, &EDGE, &rtps_frag_message());
    let frags = fragments(UE, EDGE, 0x8f21, &datagram, 1500);
    // The middle fragment of a datagram whose first fragment never came.
    let orphan = fragments(UE, EDGE, 0x7777, &datagram, 1500).swap_remove(1);
    let udp6 = udp(
        50000,
        50002,
        &UE6,
        &EDGE6,
        &(0x40..0x54).collect::<Vec<u8>>(),
    );
    let seg = tcp(
        40112,
        7447,
        0x0102_0304,
        &UE,
        &EDGE,
        &(0..32).collect::<Vec<u8>>(),
    );
    vec![
        ("rtp", rtp_packet()),
        ("frag1", frags[0].clone()),
        ("frag2", frags[1].clone()),
        ("frag3", frags[2].clone()),
        ("n3", n3_packet()),
        ("f1u", f1u_packet()),
        ("ipv6", ipv6(UE6, EDGE6, 17, 0x12345, &udp6)),
        ("tcp", ipv4(UE, EDGE, 6, 0x3344, &seg)),
        ("orphan", orphan),
        ("bad_ip", rtp_packet()[..6].to_vec()),
    ]
}

/// An Ethernet capture of `packets()` plus an ARP frame; the last packet
/// 1.5 s after the first, so one stats row falls inside the capture.
fn ethernet_pcap() -> Vec<u8> {
    let mut records: Vec<(i64, Vec<u8>)> = packets()
        .into_iter()
        .enumerate()
        .map(|(i, (_, ip))| (T0 + i as i64 * MS, eth(&[], ethertype_of(&ip), &ip)))
        .collect();
    records.push((T0 + 20 * MS, eth(&[], 0x0806, &[0; 28])));
    let last = records[0].1.clone();
    records.push((T0 + 1_500 * MS, last));
    pcap(1, &records)
}

fn read(path: &Path) -> Vec<HashMap<String, String>> {
    read_csv(&std::fs::read_to_string(path).unwrap())
}

fn row<'a>(
    rows: &'a [HashMap<String, String>],
    key: &str,
    value: &str,
) -> &'a HashMap<String, String> {
    rows.iter()
        .find(|r| r[key] == value)
        .unwrap_or_else(|| panic!("no row with {key}={value}"))
}

#[test]
fn ethernet_capture_without_a_filter() {
    let d = dir("eth");
    let file = d.join("edge-n6.pcap");
    std::fs::write(&file, ethernet_pcap()).unwrap();
    let cfg = config(&d, &[("RUN_ID", "r1"), ("TRACE_SITE", "edge")]);
    let stats = replay_pcap(&file, &cfg, &AtomicBool::new(false)).unwrap();
    assert_eq!(
        stats,
        Stats {
            seen: 12,
            recorded: 10,
            not_ip: 1,
            bad_ip: 1,
            ..Stats::default()
        }
    );

    let out = d.join("r1").join("pkt-edge");
    let rows = read(&out.join("packets.csv"));
    assert_eq!(rows.len(), 10);
    for r in &rows {
        assert_eq!(
            (r["site"].as_str(), r["iface"].as_str()),
            ("edge", "edge-n6")
        );
        assert_eq!((r["dir"].as_str(), r["ptp"].as_str()), ("", ""));
    }
    assert_eq!(rows[0]["t_ns"], T0.to_string());

    let first = row(&rows, "fp", "7e5764f03f5adc65");
    let mut writer: String = PREFIX_UE.iter().map(|b| format!("{b:02x}")).collect();
    writer.push_str("00001203");
    for (k, v) in [
        ("src", "10.45.1.2"),
        ("dst", "10.53.1.1"),
        ("proto", "17"),
        ("sport", "7411"),
        ("dport", "7413"),
        ("ip_id", "36641"),
        ("frag_off", "0"),
        ("mf", "1"),
        ("len", "1500"),
        ("ip_len", "1500"),
        ("rtps_writer", writer.as_str()),
        ("rtps_sn", "57"),
        ("rtps_frag", "1"),
        ("rtps_size", "10000"),
        ("env_seq", "1234"),
        ("send_ns", &(T0 + 101_000_000).to_string()),
        ("encap", ""),
    ] {
        assert_eq!(first[k], v, "first fragment: {k}");
    }
    let middle = row(&rows, "fp", "08da93a2d258c3ef");
    assert_eq!(
        (
            middle["frag_off"].as_str(),
            middle["sport"].as_str(),
            middle["rtps_sn"].as_str()
        ),
        ("1480", "", "")
    );
    assert_eq!(row(&rows, "fp", "ee81ae16117aab6a")["mf"], "0");

    let n3 = row(&rows, "encap", "gtpu");
    for (k, v) in [
        ("teid", "1"),
        ("fp", FP_RTP),
        ("src", "10.45.1.2"),
        ("sport", "50000"),
        ("len", &n3_packet().len().to_string()),
        ("ip_len", &rtp_packet().len().to_string()),
        ("rtp_ssrc", "439041101"),
        ("rtp_seq", "4660"),
        ("rtp_ts", "1581021712"),
        ("rtp_m", "1"),
        ("send_ns", &(T0 + 104_500_000).to_string()),
    ] {
        assert_eq!(n3[k], v, "n3: {k}");
    }
    let f1u = row(&rows, "encap", "f1u");
    for (k, v) in [
        ("teid", "14974"),
        ("pdcp_sn", "107187"),
        ("fp", "e0ef259e5f58c2a1"),
        ("src", "10.53.1.1"),
        ("rtps_sn", "77"),
        ("env_seq", "77"),
        ("send_ns", &(T0 + 171_000_000).to_string()),
    ] {
        assert_eq!(f1u[k], v, "f1u: {k}");
    }
    assert_eq!(row(&rows, "src", "fd00:45::2")["fp"], "b33d49d8d8724c68");
    assert_eq!(row(&rows, "proto", "6")["fp"], "9b86f61e1b461031");
    // The RTP packet, once at the start and once 1.5 s later.
    assert_eq!(
        rows.iter()
            .filter(|r| r["fp"] == FP_RTP && r["encap"].is_empty())
            .count(),
        2
    );

    // A stats row inside the capture (at the packet 1.5 s in) and one at the end.
    let stats_rows = read(&out.join("stats.csv"));
    assert_eq!(stats_rows.len(), 2);
    assert_eq!(stats_rows[0]["t_ns"], (T0 + 1_500 * MS).to_string());
    assert_eq!(stats_rows[0]["seen"], "11");
    let last = &stats_rows[1];
    assert_eq!(
        (last["seen"].as_str(), last["recorded"].as_str()),
        ("12", "10")
    );
    assert_eq!(
        (last["not_ip"].as_str(), last["bad_ip"].as_str()),
        ("1", "1")
    );
    assert_eq!(
        (
            last["ptp_offset_ns"].as_str(),
            last["ptp_reliable"].as_str()
        ),
        ("", "")
    );

    // A second replay into the same run appends, under the one header.
    replay_pcap(&file, &cfg, &AtomicBool::new(false)).unwrap();
    let text = std::fs::read_to_string(out.join("packets.csv")).unwrap();
    assert_eq!(text.matches("t_ns,site").count(), 1);
    assert_eq!(read(&out.join("packets.csv")).len(), 20);
}

#[test]
fn cooked_capture_with_a_filter() {
    let d = dir("sll");
    let file = d.join("ue.pcap");
    // Linux cooked capture: the uplink packets outgoing, the rest incoming.
    let records: Vec<(i64, Vec<u8>)> = packets()
        .into_iter()
        .enumerate()
        .map(|(i, (name, ip))| {
            let pkttype = if name == "f1u" { 0 } else { 4 };
            (T0 + i as i64 * MS, sll(pkttype, ethertype_of(&ip), &ip))
        })
        .collect();
    std::fs::write(&file, pcap(113, &records)).unwrap();
    let cfg = config(
        &d,
        &[
            ("RUN_ID", "r2"),
            ("TRACE_SITE", "ue"),
            ("TRACE_IFACE", "wwan0"),
            ("TRACE_FILTER", "udp:7400-7600,gtpu"),
        ],
    );
    let stats = replay_pcap(&file, &cfg, &AtomicBool::new(false)).unwrap();
    // Recorded: three fragments, N3, F1-U and the orphan. Filtered: RTP,
    // IPv6 and TCP.
    assert_eq!(
        stats,
        Stats {
            seen: 10,
            recorded: 6,
            filtered: 3,
            bad_ip: 1,
            frag_orphans: 1,
            ..Stats::default()
        }
    );
    let rows = read(&d.join("r2").join("pkt-ue").join("packets.csv"));
    let fps: Vec<&str> = rows.iter().map(|r| r["fp"].as_str()).collect();
    assert_eq!(fps.len(), 6);
    for want in [
        "7e5764f03f5adc65",
        "08da93a2d258c3ef",
        "ee81ae16117aab6a",
        FP_RTP,
        "e0ef259e5f58c2a1",
    ] {
        assert!(fps.contains(&want), "{want} missing from {fps:?}");
    }
    let orphan = row(&rows, "ip_id", "30583");
    assert_eq!(orphan["frag_off"], "1480");
    for r in &rows {
        assert_eq!(r["iface"], "wwan0");
        let want = if r["encap"] == "f1u" { "in" } else { "out" };
        assert_eq!(r["dir"], want);
    }
}

#[test]
fn a_truncated_last_record_ends_the_replay() {
    let d = dir("truncated");
    let file = d.join("cut.pcap");
    let mut bytes = pcap(101, &[(T0, rtp_packet()), (T0 + MS, rtp_packet())]);
    bytes.truncate(bytes.len() - 10);
    std::fs::write(&file, bytes).unwrap();
    let cfg = config(&d, &[("RUN_ID", "r3"), ("TRACE_SITE", "x")]);
    let stats = replay_pcap(&file, &cfg, &AtomicBool::new(false)).unwrap();
    assert_eq!((stats.seen, stats.recorded), (1, 1));
}

#[test]
fn pcapng_is_refused_with_advice() {
    let d = dir("pcapng");
    let file = d.join("x.pcapng");
    let mut ng = vec![0x0a, 0x0d, 0x0d, 0x0a];
    ng.extend_from_slice(&[0; 60]);
    std::fs::write(&file, ng).unwrap();
    let cfg = config(&d, &[("RUN_ID", "r4"), ("TRACE_SITE", "x")]);
    let e = replay_pcap(&file, &cfg, &AtomicBool::new(false)).unwrap_err();
    assert!(e.to_string().contains("editcap"), "{e}");
}

#[test]
fn a_stop_request_ends_the_replay_at_once() {
    let d = dir("stop");
    let file = d.join("s.pcap");
    std::fs::write(&file, ethernet_pcap()).unwrap();
    let cfg = config(&d, &[("RUN_ID", "r5"), ("TRACE_SITE", "x")]);
    let stats = replay_pcap(&file, &cfg, &AtomicBool::new(true)).unwrap();
    assert_eq!(stats.seen, 0);
    // The files exist, with their headers and the final stats row.
    assert_eq!(read(&d.join("r5").join("pkt-x").join("stats.csv")).len(), 1);
}

fn bin(d: &Path, args: &[&str], vars: &[(&str, &str)]) -> std::process::Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_pkt-tap"));
    cmd.args(args).env("RUNS_DIR", d).env("RUN_ID", "bin");
    for var in [
        "TRACE_IFACE",
        "TRACE_SITE",
        "TRACE_FILTER",
        "TRACE_PDCP_SN_BITS",
        "TRACE_RTP_EXT_ID",
        "PTP_DEVICE",
    ] {
        cmd.env_remove(var);
    }
    for (k, v) in vars {
        cmd.env(k, v);
    }
    cmd.output().unwrap()
}

#[test]
fn the_binary_replays_a_pcap() {
    let d = dir("bin");
    let file = d.join("n6.pcap");
    std::fs::write(&file, ethernet_pcap()).unwrap();
    let out = bin(
        &d,
        &["--pcap", file.to_str().unwrap()],
        &[("TRACE_SITE", "edge"), ("TRACE_FILTER", "gtpu")],
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "{stderr}");
    // N3, F1-U, and the orphan fragment, which no filter can rule out.
    assert!(stderr.contains("recorded=3"), "{stderr}");
    assert!(stderr.contains("frag_orphans=1"), "{stderr}");
    let rows = read(&d.join("bin").join("pkt-edge").join("packets.csv"));
    let encaps: Vec<&str> = rows.iter().map(|r| r["encap"].as_str()).collect();
    assert_eq!(encaps, ["gtpu", "f1u", ""]);

    let help = bin(&d, &["--help"], &[]);
    assert!(help.status.success());
    assert!(String::from_utf8_lossy(&help.stdout).contains("--pcap"));
    assert_eq!(bin(&d, &["--bogus"], &[]).status.code(), Some(2));
    assert_eq!(bin(&d, &["--pcap"], &[]).status.code(), Some(2));
    let bad = bin(
        &d,
        &["--pcap", file.to_str().unwrap()],
        &[("TRACE_FILTER", "icmp")],
    );
    assert_eq!(bad.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&bad.stderr).contains("icmp"));
}

#[cfg(not(target_os = "linux"))]
#[test]
fn live_capture_needs_linux() {
    let d = dir("nolive");
    let out = bin(&d, &[], &[("TRACE_IFACE", "en0"), ("TRACE_SITE", "x")]);
    assert_eq!(out.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&out.stderr).contains("--pcap"));
}

/// OCUDU's own F1-U and N3 pcaps (exported PDU, link type 252), cut from a
/// live split run in the local testbed: a ping's echo request and reply.
/// The CU-UP's F1-U and N3 records of each packet have one fingerprint.
#[test]
fn ocudu_f1u_and_n3_pcaps_join_on_the_fingerprint() {
    let d = dir("ocudu");
    let testdata = Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata");
    let mut by_site = HashMap::new();
    for site in ["f1u", "n3"] {
        let cfg = config(&d, &[("TRACE_SITE", site)]);
        let pcap = testdata.join(format!("ocudu_cu_{site}.pcap"));
        let stats = replay_pcap(&pcap, &cfg, &AtomicBool::new(false)).unwrap();
        assert_eq!((stats.not_ip, stats.bad_ip), (0, 0));
        by_site.insert(site, read(&cfg.out_dir().join("packets.csv")));
    }
    let (f1u, n3) = (&by_site["f1u"], &by_site["n3"]);

    // The first F1-U record is a DL Data Delivery Status: no PDCP PDU.
    assert_eq!(f1u[0]["encap"], "f1u");
    assert_eq!(
        (f1u[0]["fp"].as_str(), f1u[0]["pdcp_sn"].as_str()),
        ("", "")
    );
    // The PDUs have no addresses of their own: the outer ones are empty.
    assert_eq!(f1u[0]["src"], "0.0.0.0");

    for (f, n) in f1u[1..].iter().zip(n3) {
        assert_eq!((f["encap"].as_str(), n["encap"].as_str()), ("f1u", "gtpu"));
        assert_eq!(f["pdcp_sn"], "0");
        assert!(!f["fp"].is_empty());
        assert_eq!(f["fp"], n["fp"]);
        assert_eq!((&f["src"], &f["dst"]), (&n["src"], &n["dst"]));
    }
    assert_eq!(n3[0]["src"], "10.45.1.2"); // the UE: uplink first
}
