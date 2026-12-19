//! Rows over UDP: how the RAN's vantage points feed trace-join live.
//!
//! The packet taps, the DU's collector and the CU's each keep their rows in
//! a CSV file of the run. [`RowSender`] also sends them, best effort, to
//! trace-join on the infra host, in the same CSV form. One datagram is text:
//!
//! ```text
//! MCTJ1 <kind> <run_id> <source> <seq>
//! <the CSV header of the kind's file>
//! <row>
//! <row>…
//! ```
//!
//! `kind` names the file (`pkt`: `packets.csv`; `pdu`: the DU's `pdus.csv`;
//! `pdcp`: the CU-UP's PDCP records), `source` the sender, and `seq` counts
//! its datagrams from 0, so the receiver sees what was lost. Carrying the
//! header in each datagram lets the receiver read the rows by name, as it
//! reads the files. Nothing is acknowledged or resent.

use std::io;
use std::net::{SocketAddr, ToSocketAddrs, UdpSocket};
use std::time::{Duration, Instant};

pub const MAGIC: &str = "MCTJ1";
/// Where trace-join listens unless told otherwise.
pub const DEFAULT_PORT: u16 = 55620;
/// The largest datagram sent: under a 9000-byte jumbo frame, and fragmented
/// on a 1500-byte LAN, which the infra host's link carries well.
pub const MAX_DATAGRAM: usize = 8000;

/// Sends one kind of row to trace-join, in datagrams of whole rows.
pub struct RowSender {
    socket: UdpSocket,
    to: SocketAddr,
    kind: String,
    source: String,
    header: String,
    run_id: String,
    buf: String,
    rows_in_buf: usize,
    seq: u32,
    last_flush: Instant,
    /// Datagrams sent, and those the socket refused.
    pub sent: u64,
    pub errors: u64,
    pub rows: u64,
}

impl RowSender {
    /// `addr` is trace-join's `host:port` (a bare host takes [`DEFAULT_PORT`]).
    pub fn new(addr: &str, kind: &str, source: &str, header: &str) -> io::Result<RowSender> {
        let with_port = if addr
            .rsplit_once(':')
            .is_some_and(|(_, p)| p.parse::<u16>().is_ok())
        {
            addr.to_string()
        } else {
            format!("{addr}:{DEFAULT_PORT}")
        };
        let to = with_port
            .to_socket_addrs()?
            .next()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "no address"))?;
        let bind = if to.is_ipv4() { "0.0.0.0:0" } else { "[::]:0" };
        let socket = UdpSocket::bind(bind)?;
        socket.set_nonblocking(true)?;
        Ok(RowSender {
            socket,
            to,
            kind: kind.to_string(),
            source: source.to_string(),
            header: header.trim_end().to_string(),
            run_id: String::new(),
            buf: String::with_capacity(MAX_DATAGRAM),
            rows_in_buf: 0,
            seq: 0,
            last_flush: Instant::now(),
            sent: 0,
            errors: 0,
            rows: 0,
        })
    }

    pub fn to(&self) -> SocketAddr {
        self.to
    }

    /// The run the rows belong to; rows sent before the first are dropped.
    pub fn set_run(&mut self, run_id: &str) {
        if run_id != self.run_id {
            self.flush();
            self.run_id = run_id.to_string();
        }
    }

    fn head(&self) -> String {
        format!(
            "{MAGIC} {} {} {} {}\n{}\n",
            self.kind, self.run_id, self.source, self.seq, self.header
        )
    }

    /// One row, without its newline.
    pub fn push(&mut self, row: &str) {
        if self.run_id.is_empty() {
            return;
        }
        let row = row.trim_end();
        if self.buf.is_empty() {
            self.buf = self.head();
        }
        if self.buf.len() + row.len() + 1 > MAX_DATAGRAM && self.rows_in_buf > 0 {
            self.flush();
            self.buf = self.head();
        }
        self.buf.push_str(row);
        self.buf.push('\n');
        self.rows_in_buf += 1;
        self.rows += 1;
    }

    /// Send what is buffered.
    pub fn flush(&mut self) {
        self.last_flush = Instant::now();
        if self.rows_in_buf == 0 {
            self.buf.clear();
            return;
        }
        match self.socket.send_to(self.buf.as_bytes(), self.to) {
            Ok(_) => self.sent += 1,
            Err(_) => self.errors += 1,
        }
        self.seq = self.seq.wrapping_add(1);
        self.buf.clear();
        self.rows_in_buf = 0;
    }

    /// Send what is buffered if `period` passed since the last datagram.
    pub fn flush_if_due(&mut self, period: Duration) {
        if self.last_flush.elapsed() >= period {
            self.flush();
        }
    }
}

/// A received datagram, read back.
#[derive(Debug, PartialEq, Eq)]
pub struct RowDatagram<'a> {
    pub kind: &'a str,
    pub run_id: &'a str,
    pub source: &'a str,
    pub seq: u32,
    pub header: &'a str,
    pub rows: Vec<&'a str>,
}

impl<'a> RowDatagram<'a> {
    pub fn parse(text: &'a str) -> Option<RowDatagram<'a>> {
        let mut lines = text.lines();
        let mut head = lines.next()?.split(' ');
        if head.next()? != MAGIC {
            return None;
        }
        let (kind, run_id, source) = (head.next()?, head.next()?, head.next()?);
        let seq = head.next()?.parse().ok()?;
        let header = lines.next()?;
        Some(RowDatagram {
            kind,
            run_id,
            source,
            seq,
            header,
            rows: lines.filter(|l| !l.is_empty()).collect(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_go_out_in_whole_datagrams_and_come_back() {
        let rx = UdpSocket::bind("127.0.0.1:0").unwrap();
        rx.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let mut tx = RowSender::new(
            &rx.local_addr().unwrap().to_string(),
            "pkt",
            "pkt-h-ue",
            "a,b",
        )
        .unwrap();
        tx.push("1,2"); // no run yet: dropped
        tx.set_run("r1");
        let long = "x".repeat(3000);
        for i in 0..3 {
            tx.push(&format!("{i},{long}"));
        }
        tx.flush();
        let mut buf = vec![0u8; 65536];
        let mut got = Vec::new();
        for _ in 0..2 {
            let n = rx.recv(&mut buf).unwrap();
            let text = String::from_utf8(buf[..n].to_vec()).unwrap();
            assert!(n <= MAX_DATAGRAM);
            let d = RowDatagram::parse(&text).unwrap();
            assert_eq!(
                (d.kind, d.run_id, d.source, d.header),
                ("pkt", "r1", "pkt-h-ue", "a,b")
            );
            got.push((d.seq, d.rows.len()));
        }
        assert_eq!(got, [(0, 2), (1, 1)]);
        assert_eq!((tx.sent, tx.rows), (2, 3));
    }

    #[test]
    fn a_stranger_is_not_a_datagram() {
        assert_eq!(RowDatagram::parse("MCTR\x01"), None);
        assert_eq!(RowDatagram::parse("MCTJ1 pkt r s x\nh\n"), None);
    }
}
