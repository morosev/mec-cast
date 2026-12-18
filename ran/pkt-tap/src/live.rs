//! Live capture (Linux): one AF_PACKET socket per interface, both
//! directions, kernel timestamps.
//!
//! Each socket is a `SOCK_RAW` packet socket for every protocol, bound to its
//! interface, so the data starts at the link header: Ethernet (and the
//! loopback device's fake one), or the IP header on tun, wwan and rmnet. The
//! kernel stamps each packet with CLOCK_REALTIME where its taps see it: on
//! receive before the IP stack, on transmit just before the driver
//! (`SO_TIMESTAMPNS`). `sll_pkttype` gives the direction.
//!
//! Drops: a full socket buffer drops packets in the kernel, which
//! `PACKET_STATISTICS` counts; the tap reads it every second into
//! `kernel_drops`. An interface that is deleted and created again (a modem
//! reset, a restarted srsUE's tun) gets a new socket at the next tick.

use std::ffi::CString;
use std::io::{self, ErrorKind};
use std::mem;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::sync::atomic::{AtomicBool, Ordering};

use mec_cast_telemetry::{monitor_from_device, Clock, RealtimeClock};

use crate::{Config, Dir, Link, Meta, Stats, Tap};

/// `ARPHRD_RAWIP` (rmnet, some wwan drivers): not in libc.
pub const ARPHRD_RAWIP: u16 = 519;
/// Socket receive buffer asked for: bursts of a 25 Mbit/s point cloud fit.
const RCVBUF: libc::c_int = 16 << 20;
/// Large enough for any IP packet and its link header; GRO can build larger
/// ones, which are cut here (their headers parse, their tail is not needed).
const FRAME_BUF: usize = 65_536 + 1_024;
const POLL_MS: libc::c_int = 200;
/// Packets read from one socket before the others get a turn.
const BURST: usize = 256;
const SECOND_NS: i64 = 1_000_000_000;

/// The link layer an interface's hardware type gives AF_PACKET's raw data.
pub fn link_from_hatype(hatype: u16) -> Option<Link> {
    match hatype {
        libc::ARPHRD_ETHER | libc::ARPHRD_LOOPBACK => Some(Link::Ethernet),
        libc::ARPHRD_NONE | ARPHRD_RAWIP | libc::ARPHRD_PPP => Some(Link::RawIp),
        _ => None,
    }
}

/// The direction of a packet type: only `PACKET_OUTGOING` is sent.
pub fn dir_from_pkttype(pkttype: u8) -> Dir {
    if pkttype == libc::PACKET_OUTGOING {
        Dir::Out
    } else {
        Dir::In
    }
}

struct Sock {
    fd: OwnedFd,
    ifindex: libc::c_int,
    /// A hardware type with no known link layer was reported once.
    warned_hatype: bool,
}

/// Open sockets and the tap they feed.
pub struct Capture {
    names: Vec<String>,
    /// `None` while an interface is gone.
    socks: Vec<Option<Sock>>,
    tap: Tap,
}

/// Capture on `cfg.ifaces` until `stop` is set.
pub fn capture(cfg: &Config, stop: &AtomicBool) -> io::Result<Stats> {
    Capture::open(cfg)?.run(stop)
}

impl Capture {
    /// Open and bind every socket, then the run files. Packets that arrive
    /// from here on are queued for [`Capture::run`].
    pub fn open(cfg: &Config) -> io::Result<Self> {
        if cfg.ifaces.is_empty() {
            return Err(io::Error::new(
                ErrorKind::InvalidInput,
                "TRACE_IFACE is not set: name the interfaces to capture on",
            ));
        }
        let mut socks = Vec::new();
        for name in &cfg.ifaces {
            socks.push(Some(open_sock(name)?));
        }
        let (ptp, enabled, err) = monitor_from_device(cfg.ptp_device.as_deref());
        if cfg.ptp_device.is_some() && !enabled {
            eprintln!(
                "[pkt-tap] PTP_DEVICE set but the monitor is off ({err}); every row will carry ptp=0"
            );
        }
        let tap = Tap::open(cfg, cfg.ifaces.clone(), Some(ptp))?;
        Ok(Self {
            names: cfg.ifaces.clone(),
            socks,
            tap,
        })
    }

    /// Read packets until `stop` is set; then write the last stats row,
    /// which an error also does before it is returned.
    pub fn run(mut self, stop: &AtomicBool) -> io::Result<Stats> {
        let result = self.read_until(stop);
        self.kernel_drops();
        let stats = self.tap.finish(RealtimeClock.now_ns());
        result.map(|()| stats)
    }

    fn read_until(&mut self, stop: &AtomicBool) -> io::Result<()> {
        let mut frame = vec![0u8; FRAME_BUF];
        let mut next_tick = RealtimeClock.now_ns() + SECOND_NS;
        while !stop.load(Ordering::Relaxed) {
            let mut pfds: Vec<libc::pollfd> = Vec::with_capacity(self.socks.len());
            let mut which = Vec::with_capacity(self.socks.len());
            for (i, s) in self.socks.iter().enumerate() {
                if let Some(s) = s {
                    pfds.push(libc::pollfd {
                        fd: s.fd.as_raw_fd(),
                        events: libc::POLLIN,
                        revents: 0,
                    });
                    which.push(i);
                }
            }
            // SAFETY: pfds is a valid array of pfds.len() pollfd.
            let n = unsafe { libc::poll(pfds.as_mut_ptr(), pfds.len() as libc::nfds_t, POLL_MS) };
            if n < 0 {
                let e = io::Error::last_os_error();
                if e.kind() != ErrorKind::Interrupted {
                    return Err(e);
                }
            }
            for (pfd, &i) in pfds.iter().zip(&which) {
                if pfd.revents & libc::POLLERR != 0 {
                    self.socket_error(i);
                }
                if pfd.revents & libc::POLLIN != 0 {
                    self.drain(i, &mut frame);
                }
            }
            let now = RealtimeClock.now_ns();
            if now >= next_tick {
                self.kernel_drops();
                self.reopen_moved();
                self.tap.tick(now);
                next_tick = now + SECOND_NS;
            }
        }
        Ok(())
    }

    /// Read up to [`BURST`] queued packets from socket `i`. A receive error
    /// is reported and leaves the other interfaces capturing.
    fn drain(&mut self, i: usize, frame: &mut [u8]) {
        for _ in 0..BURST {
            let Some(sock) = self.socks[i].as_mut() else {
                return;
            };
            let got = match recv(sock.fd.as_raw_fd(), frame) {
                Ok(Some(g)) => g,
                Ok(None) => return,
                // The interface went down; `reopen_moved` reports it if it goes.
                Err(e) if e.raw_os_error() == Some(libc::ENETDOWN) => return,
                Err(e) => {
                    eprintln!("[pkt-tap] {}: {e}", self.names[i]);
                    return;
                }
            };
            // Queued between socket() and bind(): another interface's.
            if got.addr.sll_ifindex != sock.ifindex {
                continue;
            }
            let Some(link) = link_from_hatype(got.addr.sll_hatype) else {
                if !sock.warned_hatype {
                    sock.warned_hatype = true;
                    eprintln!(
                        "[pkt-tap] {}: hardware type {} has no known link layer; its packets count as not_ip",
                        self.names[i], got.addr.sll_hatype
                    );
                }
                self.tap.count_not_ip();
                continue;
            };
            let t_ns = match got.t_ns {
                Some(t) => t,
                None => {
                    self.tap.count_ts_fallback();
                    RealtimeClock.now_ns()
                }
            };
            let meta = Meta {
                t_ns,
                iface: i,
                dir: dir_from_pkttype(got.addr.sll_pkttype),
                link,
            };
            self.tap.packet(&meta, &frame[..got.len.min(frame.len())]);
        }
    }

    /// A socket error: the interface went down. Reading it clears it; the
    /// socket delivers again once the interface is up.
    fn socket_error(&mut self, i: usize) {
        if let Some(sock) = &self.socks[i] {
            let mut err: libc::c_int = 0;
            let mut len = mem::size_of::<libc::c_int>() as libc::socklen_t;
            // SAFETY: err and len are valid for getsockopt to write.
            unsafe {
                libc::getsockopt(
                    sock.fd.as_raw_fd(),
                    libc::SOL_SOCKET,
                    libc::SO_ERROR,
                    (&mut err as *mut libc::c_int).cast(),
                    &mut len,
                );
            }
            if err != 0 {
                eprintln!(
                    "[pkt-tap] {}: {}",
                    self.names[i],
                    io::Error::from_raw_os_error(err)
                );
            }
        }
    }

    fn kernel_drops(&mut self) {
        for s in self.socks.iter().flatten() {
            let n = read_drops(s.fd.as_raw_fd());
            self.tap.add_kernel_drops(n);
        }
    }

    /// An interface that was deleted no longer delivers to its socket; when
    /// one by that name exists again, bind a new socket to it.
    fn reopen_moved(&mut self) {
        for (i, name) in self.names.iter().enumerate() {
            let now = ifindex(name);
            let before = self.socks[i].as_ref().map(|s| s.ifindex);
            if now == before {
                continue;
            }
            if let Some(s) = self.socks[i].take() {
                self.tap.add_kernel_drops(read_drops(s.fd.as_raw_fd()));
            }
            match now {
                None => eprintln!("[pkt-tap] {name}: interface gone; waiting for it"),
                Some(_) => match open_sock(name) {
                    Ok(s) => {
                        eprintln!("[pkt-tap] {name}: interface back; capturing again");
                        self.socks[i] = Some(s);
                    }
                    Err(e) => eprintln!("[pkt-tap] {name}: {e}"),
                },
            }
        }
    }
}

fn ifindex(name: &str) -> Option<libc::c_int> {
    let c = CString::new(name).ok()?;
    // SAFETY: c is a valid NUL-terminated string.
    let idx = unsafe { libc::if_nametoindex(c.as_ptr()) };
    libc::c_int::try_from(idx).ok().filter(|&i| i > 0)
}

fn open_sock(name: &str) -> io::Result<Sock> {
    let ifindex = ifindex(name)
        .ok_or_else(|| io::Error::new(ErrorKind::NotFound, format!("no interface named {name}")))?;
    let proto = (libc::ETH_P_ALL as u16).to_be();
    // SAFETY: plain socket(2) call; the result is checked before use.
    let fd = unsafe {
        libc::socket(
            libc::AF_PACKET,
            libc::SOCK_RAW | libc::SOCK_NONBLOCK | libc::SOCK_CLOEXEC,
            libc::c_int::from(proto),
        )
    };
    if fd < 0 {
        let e = io::Error::last_os_error();
        return Err(if e.kind() == ErrorKind::PermissionDenied {
            io::Error::new(
                e.kind(),
                format!(
                    "AF_PACKET socket: {e}: capture needs CAP_NET_RAW \
                     (root, `setcap cap_net_raw+ep`, or a container with NET_RAW)"
                ),
            )
        } else {
            e
        });
    }
    // SAFETY: fd is a fresh descriptor that nothing else owns.
    let fd = unsafe { OwnedFd::from_raw_fd(fd) };
    setsockopt(&fd, libc::SOL_SOCKET, libc::SO_TIMESTAMPNS, 1)?;
    // Past rmem_max needs CAP_NET_ADMIN; without it, take what is allowed.
    if setsockopt(&fd, libc::SOL_SOCKET, libc::SO_RCVBUFFORCE, RCVBUF).is_err() {
        let _ = setsockopt(&fd, libc::SOL_SOCKET, libc::SO_RCVBUF, RCVBUF);
    }
    // SAFETY: sockaddr_ll is plain data; all-zero is a valid value.
    let mut sll: libc::sockaddr_ll = unsafe { mem::zeroed() };
    sll.sll_family = libc::AF_PACKET as u16;
    sll.sll_protocol = proto;
    sll.sll_ifindex = ifindex;
    // SAFETY: sll is a valid sockaddr_ll of the length passed.
    let r = unsafe {
        libc::bind(
            fd.as_raw_fd(),
            (&sll as *const libc::sockaddr_ll).cast(),
            mem::size_of::<libc::sockaddr_ll>() as libc::socklen_t,
        )
    };
    if r != 0 {
        let e = io::Error::last_os_error();
        return Err(io::Error::new(e.kind(), format!("binding to {name}: {e}")));
    }
    // Reading the statistics resets them: count from the bind on.
    read_drops(fd.as_raw_fd());
    Ok(Sock {
        fd,
        ifindex,
        warned_hatype: false,
    })
}

fn setsockopt(
    fd: &OwnedFd,
    level: libc::c_int,
    name: libc::c_int,
    value: libc::c_int,
) -> io::Result<()> {
    // SAFETY: value is a valid c_int of the length passed.
    let r = unsafe {
        libc::setsockopt(
            fd.as_raw_fd(),
            level,
            name,
            (&value as *const libc::c_int).cast(),
            mem::size_of::<libc::c_int>() as libc::socklen_t,
        )
    };
    if r == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Packets dropped since the last read (which resets the kernel's count).
fn read_drops(fd: libc::c_int) -> u64 {
    // SAFETY: tpacket_stats is plain data; all-zero is a valid value.
    let mut st: libc::tpacket_stats = unsafe { mem::zeroed() };
    let mut len = mem::size_of::<libc::tpacket_stats>() as libc::socklen_t;
    // SAFETY: st and len are valid for getsockopt to write.
    let r = unsafe {
        libc::getsockopt(
            fd,
            libc::SOL_PACKET,
            libc::PACKET_STATISTICS,
            (&mut st as *mut libc::tpacket_stats).cast(),
            &mut len,
        )
    };
    if r == 0 {
        u64::from(st.tp_drops)
    } else {
        0
    }
}

struct Received {
    /// The packet's full length; more than the buffer when it was cut.
    len: usize,
    addr: libc::sockaddr_ll,
    t_ns: Option<i64>,
}

/// One packet, its address and its kernel timestamp; `None` when none is queued.
fn recv(fd: libc::c_int, frame: &mut [u8]) -> io::Result<Option<Received>> {
    // SAFETY: plain data; all-zero is valid.
    let mut addr: libc::sockaddr_ll = unsafe { mem::zeroed() };
    // u64 keeps the control buffer aligned for cmsghdr.
    let mut control = [0u64; 16];
    let mut iov = libc::iovec {
        iov_base: frame.as_mut_ptr().cast(),
        iov_len: frame.len(),
    };
    // SAFETY: plain data; all-zero is valid.
    let mut msg: libc::msghdr = unsafe { mem::zeroed() };
    msg.msg_name = (&mut addr as *mut libc::sockaddr_ll).cast();
    msg.msg_namelen = mem::size_of::<libc::sockaddr_ll>() as libc::socklen_t;
    msg.msg_iov = &mut iov;
    msg.msg_iovlen = 1;
    msg.msg_control = control.as_mut_ptr().cast();
    msg.msg_controllen = mem::size_of_val(&control) as _;
    // MSG_TRUNC: return the packet's real length even if the buffer is shorter.
    // SAFETY: msg points at buffers that live across the call.
    let n = unsafe { libc::recvmsg(fd, &mut msg, libc::MSG_TRUNC) };
    if n < 0 {
        let e = io::Error::last_os_error();
        return match e.kind() {
            ErrorKind::WouldBlock | ErrorKind::Interrupted => Ok(None),
            _ => Err(e),
        };
    }
    let mut t_ns = None;
    // SAFETY: msg was filled by recvmsg; the CMSG macros walk its control
    // buffer within msg_controllen.
    unsafe {
        let mut c = libc::CMSG_FIRSTHDR(&msg);
        while !c.is_null() {
            if (*c).cmsg_level == libc::SOL_SOCKET && (*c).cmsg_type == libc::SCM_TIMESTAMPNS {
                let ts: libc::timespec = std::ptr::read_unaligned(libc::CMSG_DATA(c).cast());
                // time_t and c_long are i64 on 64-bit Linux, i32 on some 32-bit.
                #[allow(clippy::unnecessary_cast)]
                let ns = ts.tv_sec as i64 * SECOND_NS + ts.tv_nsec as i64;
                t_ns = Some(ns);
            }
            c = libc::CMSG_NXTHDR(&msg, c);
        }
    }
    Ok(Some(Received {
        len: n as usize,
        addr,
        t_ns,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hardware_types() {
        assert_eq!(link_from_hatype(1), Some(Link::Ethernet));
        assert_eq!(link_from_hatype(772), Some(Link::Ethernet));
        assert_eq!(link_from_hatype(0xfffe), Some(Link::RawIp));
        assert_eq!(link_from_hatype(519), Some(Link::RawIp));
        assert_eq!(link_from_hatype(512), Some(Link::RawIp));
        assert_eq!(link_from_hatype(803), None);
    }

    #[test]
    fn only_outgoing_is_out() {
        assert_eq!(dir_from_pkttype(4), Dir::Out);
        for t in [0, 1, 2, 3, 5] {
            assert_eq!(dir_from_pkttype(t), Dir::In);
        }
    }
}
