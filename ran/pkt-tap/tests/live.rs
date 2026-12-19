//! Live capture (Linux) on real interfaces.
//!
//! - Loopback needs CAP_NET_RAW (root, or a default Docker container).
//! - The TUN tests need CAP_NET_ADMIN and `/dev/net/tun` as well, as in
//!   `docker run --cap-add NET_ADMIN --device /dev/net/tun`. They show the
//!   raw-IP path, both directions, IP fragments through the filter, and an
//!   interface that disappears and comes back.
//!
//! Without the permissions (CI runs as a plain user) each test says why it
//! is skipping and passes.

#![cfg(target_os = "linux")]

mod common;

use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::mem;
use std::net::{Ipv4Addr, SocketAddr, UdpSocket};
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use common::*;
use pkt_tap::fingerprint::{fingerprint, to_hex};
use pkt_tap::live::Capture;
use pkt_tap::{Config, Stats};

fn dir(name: &str) -> PathBuf {
    let d = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join("pkt-tap-live")
        .join(name);
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn config(runs: &Path, iface: &str, filter: &str) -> Config {
    let vars: HashMap<&str, String> = [
        ("TRACE_IFACE", iface.to_string()),
        ("TRACE_SITE", "live".to_string()),
        ("TRACE_FILTER", filter.to_string()),
        ("RUN_ID", "run".to_string()),
        ("RUNS_DIR", runs.display().to_string()),
    ]
    .into_iter()
    .collect();
    Config::from_lookup(|k| vars.get(k).cloned()).unwrap()
}

/// Open the capture, or `None` (the test skips) without the permission.
fn open(cfg: &Config) -> Option<Capture> {
    match Capture::open(cfg) {
        Ok(c) => Some(c),
        Err(e) if e.kind() == ErrorKind::PermissionDenied => {
            eprintln!("skipped: {e}");
            None
        }
        Err(e) => panic!("opening the capture: {e}"),
    }
}

struct Running {
    stop: Arc<AtomicBool>,
    handle: JoinHandle<std::io::Result<Stats>>,
}

fn start(capture: Capture) -> Running {
    let stop = Arc::new(AtomicBool::new(false));
    let s = Arc::clone(&stop);
    let handle = thread::spawn(move || capture.run(&s));
    Running { stop, handle }
}

impl Running {
    fn finish(self) -> Stats {
        // Packets sent before this are queued in the socket; give the loop
        // a moment to read them.
        thread::sleep(Duration::from_millis(400));
        self.stop.store(true, Ordering::SeqCst);
        self.handle.join().unwrap().unwrap()
    }
}

fn rows(runs: &Path) -> Vec<HashMap<String, String>> {
    read_csv(&std::fs::read_to_string(runs.join("run/pkt-live/packets.csv")).unwrap())
}

fn now_ns() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos() as i64
}

#[test]
fn loopback_sees_each_datagram_leave_and_arrive() {
    let rx4 = UdpSocket::bind("127.0.0.1:0").unwrap();
    let rx6 = UdpSocket::bind("[::1]:0").ok();
    let mut filter = format!("udp:{}", rx4.local_addr().unwrap().port());
    if let Some(rx6) = &rx6 {
        filter.push_str(&format!(",udp:{}", rx6.local_addr().unwrap().port()));
    } else {
        eprintln!("no ::1 here: IPv4 only");
    }
    let runs = dir("lo");
    let Some(capture) = open(&config(&runs, "lo", &filter)) else {
        return;
    };
    let before = now_ns();
    let running = start(capture);
    let mut sent = 0;
    let tx4 = UdpSocket::bind("127.0.0.1:0").unwrap();
    for i in 0..3u8 {
        tx4.send_to(&[i; 100], rx4.local_addr().unwrap()).unwrap();
        sent += 1;
    }
    if let Some(rx6) = &rx6 {
        let tx6 = UdpSocket::bind("[::1]:0").unwrap();
        tx6.send_to(&[7; 100], rx6.local_addr().unwrap()).unwrap();
        sent += 1;
    }
    let stats = running.finish();
    let after = now_ns();

    let rows = rows(&runs);
    assert_eq!(rows.len(), 2 * sent, "{rows:?}");
    assert_eq!(stats.recorded, 2 * sent as u64);
    assert_eq!(stats.kernel_drops, 0);
    let mut by_fp: HashMap<&str, Vec<&HashMap<String, String>>> = HashMap::new();
    for r in &rows {
        by_fp.entry(r["fp"].as_str()).or_default().push(r);
        let t: i64 = r["t_ns"].parse().unwrap();
        assert!(
            before <= t && t <= after,
            "t_ns {t} outside [{before}, {after}]"
        );
        assert_eq!((r["iface"].as_str(), r["ptp"].as_str()), ("lo", "0"));
        assert!(["127.0.0.1", "::1"].contains(&r["dst"].as_str()), "{r:?}");
    }
    assert_eq!(by_fp.len(), sent);
    for (fp, pair) in by_fp {
        assert_eq!(fp.len(), 16);
        let dirs: Vec<&str> = pair.iter().map(|r| r["dir"].as_str()).collect();
        assert_eq!(dirs, ["out", "in"], "{fp}");
        let t: Vec<i64> = pair.iter().map(|r| r["t_ns"].parse().unwrap()).collect();
        assert!(t[0] <= t[1]);
    }
    let stats_rows =
        read_csv(&std::fs::read_to_string(runs.join("run/pkt-live/stats.csv")).unwrap());
    let last = stats_rows.last().unwrap();
    assert_eq!(last["recorded"], (2 * sent).to_string());
    assert_eq!(last["ptp_reliable"], "0");
}

/// A TUN device, deleted when dropped (it is not persistent).
struct Tun {
    file: File,
    name: String,
}

fn ifreq(name: &str) -> libc::ifreq {
    // SAFETY: plain data; all-zero is valid.
    let mut ifr: libc::ifreq = unsafe { mem::zeroed() };
    for (d, s) in ifr.ifr_name.iter_mut().zip(name.bytes()) {
        *d = s as libc::c_char;
    }
    ifr
}

fn ioctl(fd: libc::c_int, request: libc::c_ulong, ifr: &mut libc::ifreq) -> std::io::Result<()> {
    // SAFETY: ifr is a valid ifreq for these requests.
    let r = unsafe { libc::ioctl(fd, request as libc::Ioctl, ifr as *mut libc::ifreq) };
    if r < 0 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(())
    }
}

/// Create TUN device `name` (IFF_TUN, no packet info), address it and bring
/// it up; `None` (the test skips) without the permission or the device.
fn tun(name: &str, addr: [u8; 4]) -> Option<Tun> {
    let file = match OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(libc::O_NONBLOCK)
        .open("/dev/net/tun")
    {
        Ok(f) => f,
        Err(e) => {
            eprintln!("skipped: /dev/net/tun: {e}");
            return None;
        }
    };
    let mut ifr = ifreq(name);
    ifr.ifr_ifru.ifru_flags = (libc::IFF_TUN | libc::IFF_NO_PI) as libc::c_short;
    if let Err(e) = ioctl(file.as_raw_fd(), libc::TUNSETIFF as libc::c_ulong, &mut ifr) {
        eprintln!("skipped: creating a TUN device: {e} (needs CAP_NET_ADMIN)");
        return None;
    }
    let sock = UdpSocket::bind("0.0.0.0:0").unwrap();
    let fd = sock.as_raw_fd();
    let sin = |a: [u8; 4]| {
        let s = libc::sockaddr_in {
            sin_family: libc::AF_INET as libc::sa_family_t,
            sin_port: 0,
            sin_addr: libc::in_addr {
                s_addr: u32::from_ne_bytes(a),
            },
            sin_zero: [0; 8],
        };
        // SAFETY: sockaddr_in and sockaddr are both 16 bytes of plain data.
        unsafe { mem::transmute::<libc::sockaddr_in, libc::sockaddr>(s) }
    };
    let mut ifr = ifreq(name);
    ifr.ifr_ifru.ifru_addr = sin(addr);
    ioctl(fd, libc::SIOCSIFADDR as libc::c_ulong, &mut ifr).unwrap();
    let mut ifr = ifreq(name);
    ifr.ifr_ifru.ifru_netmask = sin([255, 255, 255, 0]);
    ioctl(fd, libc::SIOCSIFNETMASK as libc::c_ulong, &mut ifr).unwrap();
    let mut ifr = ifreq(name);
    ioctl(fd, libc::SIOCGIFFLAGS as libc::c_ulong, &mut ifr).unwrap();
    // SAFETY: SIOCGIFFLAGS filled the flags member.
    let flags = unsafe { ifr.ifr_ifru.ifru_flags };
    ifr.ifr_ifru.ifru_flags = flags | (libc::IFF_UP | libc::IFF_RUNNING) as libc::c_short;
    ioctl(fd, libc::SIOCSIFFLAGS as libc::c_ulong, &mut ifr).unwrap();
    Some(Tun {
        file,
        name: name.to_string(),
    })
}

impl Tun {
    /// The IPv4 packets the kernel routed out through the device, waiting
    /// up to a second for `n` of them. (IPv6 router solicitations and MLD
    /// reports the kernel may send on its own are passed over.)
    fn read(&mut self, n: usize) -> Vec<Vec<u8>> {
        let mut out = Vec::new();
        let mut buf = vec![0u8; 65536];
        let deadline = Instant::now() + Duration::from_secs(1);
        while out.len() < n && Instant::now() < deadline {
            match self.file.read(&mut buf) {
                Ok(len) if len > 0 && buf[0] >> 4 == 4 => out.push(buf[..len].to_vec()),
                Ok(_) => {}
                Err(e) if e.kind() == ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(10))
                }
                Err(e) => panic!("reading {}: {e}", self.name),
            }
        }
        out
    }

    /// Hand the kernel a packet as if it had arrived on the device.
    fn inject(&mut self, ip: &[u8]) {
        self.file.write_all(ip).unwrap();
    }
}

const TUN_HOST: [u8; 4] = [10, 99, 7, 1];
const TUN_PEER: [u8; 4] = [10, 99, 7, 2];

#[test]
fn tun_carries_raw_ip_both_ways_and_fragments_pass_the_filter() {
    let name = "pkttap-t1";
    let Some(mut dev) = tun(name, TUN_HOST) else {
        return;
    };
    let runs = dir("tun");
    let Some(capture) = open(&config(&runs, name, "udp:7411")) else {
        return;
    };
    let running = start(capture);

    // Out: one 3000-byte datagram, which the kernel splits for the 1500 MTU.
    let tx = UdpSocket::bind(SocketAddr::from((Ipv4Addr::from(TUN_HOST), 7413))).unwrap();
    tx.send_to(
        &[0x5a; 3000],
        SocketAddr::from((Ipv4Addr::from(TUN_PEER), 7411)),
    )
    .unwrap();
    let out = dev.read(3);
    assert_eq!(out.len(), 3, "fragments read back from the device");
    // A datagram to another port: left out by the filter.
    tx.send_to(&[1; 10], SocketAddr::from((Ipv4Addr::from(TUN_PEER), 9999)))
        .unwrap();
    let _ = dev.read(1);

    // In: a crafted packet, known to the byte.
    let rx = UdpSocket::bind(SocketAddr::from((Ipv4Addr::from(TUN_HOST), 7412))).unwrap();
    rx.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
    let inbound = ipv4(
        TUN_PEER,
        TUN_HOST,
        17,
        0x4242,
        &udp(7411, 7412, &TUN_PEER, &TUN_HOST, b"from the peer"),
    );
    dev.inject(&inbound);
    let stats = running.finish();
    let mut got = [0u8; 64];
    assert_eq!(
        rx.recv(&mut got).ok(),
        Some(13),
        "the kernel took the injected packet"
    );

    let rows = rows(&runs);
    assert_eq!(rows.len(), 4, "{rows:?}");
    // At least the datagram to port 9999; the kernel's own IPv6 chatter too.
    assert!(stats.filtered >= 1);
    assert_eq!(stats.frag_orphans, 0);
    for (r, pkt) in rows[..3].iter().zip(&out) {
        assert_eq!(r["dir"], "out");
        assert_eq!(r["fp"], to_hex(fingerprint(pkt).unwrap()));
        assert_eq!(r["len"], pkt.len().to_string());
        assert_eq!(
            (r["src"].as_str(), r["dst"].as_str()),
            ("10.99.7.1", "10.99.7.2")
        );
    }
    let offsets: Vec<&str> = rows[..3].iter().map(|r| r["frag_off"].as_str()).collect();
    assert_eq!(offsets, ["0", "1480", "2960"]);
    assert_eq!(rows[0]["dport"], "7411");
    assert_eq!(rows[1]["dport"], "");
    assert_eq!(rows[0]["ip_id"], rows[2]["ip_id"]);
    let r = &rows[3];
    assert_eq!(r["dir"], "in");
    assert_eq!(r["fp"], to_hex(fingerprint(&inbound).unwrap()));
    assert_eq!(
        (r["src"].as_str(), r["ip_id"].as_str()),
        ("10.99.7.2", "16962")
    );
}

#[test]
fn a_tun_that_comes_back_is_captured_again() {
    let name = "pkttap-t2";
    let Some(mut dev) = tun(name, [10, 99, 8, 1]) else {
        return;
    };
    let runs = dir("tun-back");
    let Some(capture) = open(&config(&runs, name, "")) else {
        return;
    };
    let running = start(capture);
    let first = ipv4(
        [10, 99, 8, 2],
        [10, 99, 8, 1],
        17,
        1,
        &udp(1, 2, &[10, 99, 8, 2], &[10, 99, 8, 1], b"one"),
    );
    dev.inject(&first);
    // Delete the device; past the next tick, make it again.
    drop(dev);
    thread::sleep(Duration::from_millis(1300));
    let Some(mut dev) = tun(name, [10, 99, 8, 1]) else {
        panic!("the TUN device could be made once but not twice");
    };
    thread::sleep(Duration::from_millis(1300));
    let second = ipv4(
        [10, 99, 8, 2],
        [10, 99, 8, 1],
        17,
        2,
        &udp(1, 2, &[10, 99, 8, 2], &[10, 99, 8, 1], b"two"),
    );
    dev.inject(&second);
    running.finish();

    let fps: Vec<String> = rows(&runs)
        .iter()
        .filter(|r| r["dir"] == "in" && r["proto"] == "17")
        .map(|r| r["fp"].clone())
        .collect();
    assert_eq!(
        fps,
        [first, second].map(|p| to_hex(fingerprint(&p).unwrap())),
        "both devices' packets"
    );
}

/// An interface that does not exist yet when the tap starts (srsUE's tun
/// before the UE attaches) is captured once it appears.
#[test]
fn a_tun_made_after_the_tap_starts_is_captured() {
    let name = "pkttap-t3";
    // Can this host make one at all? Without CAP_NET_ADMIN, skip.
    if tun(name, [10, 99, 9, 1]).is_none() {
        return;
    }
    let runs = dir("tun-late");
    let Some(capture) = open(&config(&runs, name, "")) else {
        return;
    };
    let running = start(capture);
    let mut dev = tun(name, [10, 99, 9, 1]).expect("the TUN device, again");
    thread::sleep(Duration::from_millis(1300));
    let pkt = ipv4(
        [10, 99, 9, 2],
        [10, 99, 9, 1],
        17,
        3,
        &udp(1, 2, &[10, 99, 9, 2], &[10, 99, 9, 1], b"late"),
    );
    dev.inject(&pkt);
    running.finish();
    let fps: Vec<String> = rows(&runs)
        .iter()
        .filter(|r| r["dir"] == "in" && r["proto"] == "17")
        .map(|r| r["fp"].clone())
        .collect();
    assert_eq!(fps, [to_hex(fingerprint(&pkt).unwrap())]);
}

/// `route:<addr>` names the interface the route to that address leaves by:
/// here, the first prefix route in this host's main table.
#[test]
fn a_route_names_the_interface() {
    let table = std::fs::read_to_string("/proc/net/route").unwrap();
    let Some((iface, dest)) = table.lines().skip(1).find_map(|l| {
        let f: Vec<&str> = l.split_whitespace().collect();
        let dest = u32::from_str_radix(f.get(1)?, 16).ok()?;
        (dest != 0).then(|| (f[0].to_string(), dest))
    }) else {
        eprintln!("skipped: no prefix route in the main table");
        return;
    };
    let addr = Ipv4Addr::from(dest.to_ne_bytes());
    let runs = dir("route");
    let Some(capture) = open(&config(&runs, &format!("route:{addr}"), "")) else {
        return;
    };
    assert_eq!(capture.config().ifaces, [iface]);
}

/// Under run control (as the admin drives it): packets between runs are
/// dropped, and each run's directory holds only its own.
#[test]
fn runs_started_and_stopped_while_capturing_get_their_own_packets() {
    let rx = UdpSocket::bind("127.0.0.1:0").unwrap();
    let to = rx.local_addr().unwrap();
    let runs = dir("control");
    let cfg = config(&runs, "lo", &format!("udp:{}", to.port()));
    let mut capture = match Capture::open_idle(&cfg) {
        Ok(c) => c,
        Err(e) if e.kind() == ErrorKind::PermissionDenied => {
            eprintln!("skipped: {e}");
            return;
        }
        Err(e) => panic!("opening the capture: {e}"),
    };
    let (commands, inbox) = std::sync::mpsc::channel::<Option<&'static str>>();
    let stop = Arc::new(AtomicBool::new(false));
    let s = Arc::clone(&stop);
    let handle = thread::spawn(move || {
        let mut finished = Vec::new();
        capture
            .run_with(&s, |c| {
                while let Ok(cmd) = inbox.try_recv() {
                    let previous = match cmd {
                        Some(run_id) => c.start(run_id).unwrap(),
                        None => c.stop(),
                    };
                    finished.extend(previous);
                }
            })
            .unwrap();
        assert!(capture.recording().is_none());
        finished
    });
    let tx = UdpSocket::bind("127.0.0.1:0").unwrap();
    let send = |n: usize| {
        for _ in 0..n {
            tx.send_to(&[7; 64], to).unwrap();
        }
        // Read before the next command arrives.
        thread::sleep(Duration::from_millis(400));
    };
    send(2); // idle: dropped
    commands.send(Some("a")).unwrap();
    thread::sleep(Duration::from_millis(400));
    send(3);
    commands.send(Some("b")).unwrap(); // finishes a
    thread::sleep(Duration::from_millis(400));
    send(4);
    commands.send(None).unwrap(); // finishes b
    thread::sleep(Duration::from_millis(400));
    send(1); // idle again: dropped
    stop.store(true, Ordering::SeqCst);
    let finished = handle.join().unwrap();

    // On lo each datagram is seen twice, leaving and arriving.
    let recorded: Vec<u64> = finished.iter().map(|s| s.recorded).collect();
    assert_eq!(recorded, [6, 8]);
    for (run, n) in [("a", 6), ("b", 8)] {
        let csv = std::fs::read_to_string(runs.join(run).join("pkt-live/packets.csv")).unwrap();
        assert_eq!(read_csv(&csv).len(), n, "run {run}");
    }
    assert!(
        !runs.join("run").exists(),
        "RUN_ID is not used under run control"
    );
}
