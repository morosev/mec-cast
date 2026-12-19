//! The run files: `packets.csv`, one row per recorded packet, and
//! `stats.csv`, the counters once a second, both under
//! `<RUNS_DIR>/<RUN_ID>/pkt-<site>/`.
//!
//! Files are opened for appending, and the header is written only into an
//! empty file, as `telemetry/src/recorder.rs` does: a tap restarted within a
//! run continues its files. Rows are buffered and written whole, so a reader
//! following the file never sees half a line between writes.

use std::fmt::Display;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use crate::dissect::{Dir, Packet};
use crate::fingerprint;

pub const PACKETS_HEADER: &str = "t_ns,site,iface,dir,len,ip_len,fp,src,dst,proto,sport,dport,\
ip_id,frag_off,mf,encap,teid,pdcp_sn,rtps_writer,rtps_sn,rtps_frag,rtps_size,env_seq,\
rtp_ssrc,rtp_seq,rtp_ts,rtp_m,send_ns,ptp";

pub const STATS_HEADER: &str = "t_ns,seen,recorded,filtered,not_ip,bad_ip,frag_orphans,\
kernel_drops,write_errors,ts_fallback,ptp_offset_ns,ptp_reliable";

/// Buffered rows are written once they reach this size, and at every tick.
const WRITE_AT: usize = 256 * 1024;

/// The counters of one tap, cumulative since it started.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    /// Frames read from the interface or the file.
    pub seen: u64,
    /// Rows written (orphans included).
    pub recorded: u64,
    /// IP packets the filter left out.
    pub filtered: u64,
    /// Frames that hold no IP packet (ARP, LLDP, an unknown link type).
    pub not_ip: u64,
    /// IP headers that are broken or cut short.
    pub bad_ip: u64,
    /// Later fragments whose first fragment this tap did not see (recorded).
    pub frag_orphans: u64,
    /// Packets the kernel dropped before the tap read them (`PACKET_STATISTICS`).
    pub kernel_drops: u64,
    /// Failed writes to the run files; rows are missing after the first.
    pub write_errors: u64,
    /// Packets that came without a kernel timestamp and were stamped on read.
    pub ts_fallback: u64,
}

impl Stats {
    /// The counters on one line, as the tap prints them when a run ends.
    pub fn summary(&self) -> String {
        format!(
            "seen={} recorded={} filtered={} not_ip={} bad_ip={} frag_orphans={} \
             kernel_drops={} write_errors={} ts_fallback={}",
            self.seen,
            self.recorded,
            self.filtered,
            self.not_ip,
            self.bad_ip,
            self.frag_orphans,
            self.kernel_drops,
            self.write_errors,
            self.ts_fallback
        )
    }
}

/// One `packets.csv` row.
pub struct Row<'a> {
    pub t_ns: i64,
    pub site: &'a str,
    pub iface: &'a str,
    pub dir: Dir,
    pub pkt: &'a Packet,
    /// PTP was reliable at the last poll; `None` when not measured (a pcap).
    pub ptp: Option<bool>,
}

/// Append one `packets.csv` line, newline included.
pub fn packet_row(out: &mut Vec<u8>, r: &Row<'_>) {
    let p = r.pkt;
    let t = &p.traced;
    // Writes to a Vec cannot fail.
    let _ = write!(out, "{},", r.t_ns);
    field_str(out, r.site);
    field_str(out, r.iface);
    let _ = write!(
        out,
        "{},{},{},",
        r.dir.as_str(),
        p.outer.total_len,
        t.total_len
    );
    match p.fp {
        Some(fp) => {
            let _ = write!(out, "{},", fingerprint::to_hex(fp));
        }
        None => out.push(b','),
    }
    // IPv4 dotted, IPv6 in its RFC 5952 short form: neither holds a comma.
    let _ = write!(out, "{},{},{},", t.src, t.dst, t.proto);
    field(out, t.sport);
    field(out, t.dport);
    field(out, t.id);
    let _ = write!(out, "{},{},", t.frag_off, u8::from(t.mf));
    let _ = write!(out, "{},", p.encap.map_or("", |e| e.as_str()));
    field(out, p.teid);
    field(out, p.pdcp_sn);
    match &p.rtps {
        Some(s) => {
            for b in s.writer {
                let _ = write!(out, "{b:02x}");
            }
            let _ = write!(out, ",{},", s.sn);
            field(out, s.frag);
            field(out, s.size);
            field(out, s.env_seq);
        }
        None => out.extend_from_slice(b",,,,,"),
    }
    match &p.rtp {
        Some(m) => {
            let _ = write!(out, "{},{},{},{},", m.ssrc, m.seq, m.ts, u8::from(m.marker));
        }
        None => out.extend_from_slice(b",,,,"),
    }
    field(out, p.send_ns());
    if let Some(ok) = r.ptp {
        out.push(if ok { b'1' } else { b'0' });
    }
    out.push(b'\n');
}

/// Append one `stats.csv` line; `ptp` is `(offset_ns, reliable)` when measured.
pub fn stats_row(out: &mut Vec<u8>, t_ns: i64, s: &Stats, ptp: Option<(i64, bool)>) {
    let _ = write!(
        out,
        "{t_ns},{},{},{},{},{},{},{},{},{},",
        s.seen,
        s.recorded,
        s.filtered,
        s.not_ip,
        s.bad_ip,
        s.frag_orphans,
        s.kernel_drops,
        s.write_errors,
        s.ts_fallback
    );
    match ptp {
        Some((offset, reliable)) => {
            let _ = write!(out, "{offset},{}", u8::from(reliable));
        }
        None => out.push(b','),
    }
    out.push(b'\n');
}

fn field<T: Display>(out: &mut Vec<u8>, v: Option<T>) {
    if let Some(v) = v {
        let _ = write!(out, "{v}");
    }
    out.push(b',');
}

/// A text field, quoted as RFC 4180 asks when it holds a comma, a quote or a
/// line break (an interface name may; a pcap file name easily does).
fn field_str(out: &mut Vec<u8>, s: &str) {
    if s.contains([',', '"', '\n', '\r']) {
        out.push(b'"');
        out.extend_from_slice(s.replace('"', "\"\"").as_bytes());
        out.push(b'"');
    } else {
        out.extend_from_slice(s.as_bytes());
    }
    out.push(b',');
}

/// A CSV file that is appended to in whole lines.
pub struct CsvFile {
    path: PathBuf,
    file: File,
    buf: Vec<u8>,
}

impl CsvFile {
    /// Open `path` for appending (creating its directory), writing `header`
    /// if the file is empty.
    pub fn open(path: &Path, header: &str) -> io::Result<Self> {
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        let mut file = OpenOptions::new().append(true).create(true).open(path)?;
        if file.metadata()?.len() == 0 {
            file.write_all(header.as_bytes())?;
            file.write_all(b"\n")?;
        }
        Ok(Self {
            path: path.to_path_buf(),
            file,
            buf: Vec::with_capacity(WRITE_AT + 4096),
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The buffer to append one whole line to; then call [`Self::end_row`].
    pub fn buf(&mut self) -> &mut Vec<u8> {
        &mut self.buf
    }

    /// Write the buffered lines once there are enough of them.
    pub fn end_row(&mut self) -> io::Result<()> {
        if self.buf.len() >= WRITE_AT {
            self.flush()
        } else {
            Ok(())
        }
    }

    /// Write every buffered line. On failure the lines are dropped, so a full
    /// disk does not also fill memory.
    pub fn flush(&mut self) -> io::Result<()> {
        if self.buf.is_empty() {
            return Ok(());
        }
        let r = self.file.write_all(&self.buf);
        self.buf.clear();
        r
    }
}

/// Rows still buffered when a file is dropped (an error ended the capture)
/// are written out, as far as the disk allows.
impl Drop for CsvFile {
    fn drop(&mut self) {
        let _ = self.flush();
    }
}

#[cfg(test)]
mod tests {
    use std::net::{IpAddr, Ipv4Addr};

    use super::*;
    use crate::dissect::{Encap, IpInfo, Rtp, Rtps};

    fn ip() -> IpInfo {
        IpInfo {
            src: IpAddr::V4(Ipv4Addr::new(10, 45, 1, 2)),
            dst: IpAddr::V4(Ipv4Addr::new(10, 53, 1, 1)),
            proto: 17,
            total_len: 1500,
            id: Some(0x8f21),
            frag_off: 0,
            mf: true,
            sport: Some(7411),
            dport: Some(7413),
        }
    }

    fn line(r: &Row<'_>) -> String {
        let mut out = Vec::new();
        packet_row(&mut out, r);
        String::from_utf8(out).unwrap()
    }

    #[test]
    fn rows_have_as_many_fields_as_the_header() {
        let columns = PACKETS_HEADER.split(',').count();
        assert_eq!(columns, 29);
        let bare = Packet {
            link_dir: Dir::Unknown,
            outer: ip(),
            traced: ip(),
            fp: None,
            encap: None,
            teid: None,
            pdcp_sn: None,
            rtps: None,
            rtp: None,
        };
        let full = Packet {
            fp: Some(0x7e57_64f0_3f5a_dc65),
            encap: Some(Encap::F1u),
            teid: Some(0x3a7e),
            pdcp_sn: Some(0x1a2b3),
            rtps: Some(Rtps {
                writer: [0xab; 16],
                sn: 57,
                frag: Some(1),
                size: Some(10000),
                env_seq: Some(1234),
                send_ns: Some(1_797_465_600_101_000_000),
            }),
            rtp: Some(Rtp {
                ssrc: 0x1a2b_3c4d,
                seq: 0x1234,
                ts: 0x5e3c_7a10,
                marker: true,
                capture_ns: None,
                send_ns: None,
            }),
            ..bare
        };
        for (pkt, ptp) in [(&bare, None), (&full, Some(true))] {
            let row = Row {
                t_ns: 1,
                site: "ue1",
                iface: "wwan0",
                dir: Dir::Out,
                pkt,
                ptp,
            };
            let l = line(&row);
            assert!(l.ends_with('\n'));
            assert_eq!(l.trim_end().split(',').count(), columns, "{l}");
        }
        let l = line(&Row {
            t_ns: 1_797_465_600_000_000_001,
            site: "ue1",
            iface: "wwan0",
            dir: Dir::Out,
            pkt: &full,
            ptp: Some(true),
        });
        assert_eq!(
            l,
            "1797465600000000001,ue1,wwan0,out,1500,1500,7e5764f03f5adc65,10.45.1.2,10.53.1.1,17,\
             7411,7413,36641,0,1,f1u,14974,107187,abababababababababababababababab,57,1,10000,1234,\
             439041101,4660,1581021712,1,1797465600101000000,1\n"
        );
    }

    #[test]
    fn awkward_interface_names_are_quoted() {
        let mut out = Vec::new();
        field_str(&mut out, "cap,ture \"1\"");
        assert_eq!(out, b"\"cap,ture \"\"1\"\"\",");
    }

    #[test]
    fn stats_rows_leave_ptp_empty_when_unmeasured() {
        let s = Stats {
            seen: 5,
            recorded: 3,
            filtered: 1,
            not_ip: 1,
            ..Stats::default()
        };
        let mut out = Vec::new();
        stats_row(&mut out, 7, &s, None);
        stats_row(&mut out, 8, &s, Some((-120, true)));
        let text = String::from_utf8(out).unwrap();
        let columns = STATS_HEADER.split(',').count();
        for l in text.lines() {
            assert_eq!(l.split(',').count(), columns, "{l}");
        }
        assert_eq!(text, "7,5,3,1,1,0,0,0,0,0,,\n8,5,3,1,1,0,0,0,0,0,-120,1\n");
    }

    #[test]
    fn the_header_goes_into_an_empty_file_only() {
        let dir = std::env::temp_dir().join(format!("pkt-tap-record-{}", std::process::id()));
        let path = dir.join("nested").join("packets.csv");
        let _ = fs::remove_dir_all(&dir);
        for n in 0..2 {
            let mut f = CsvFile::open(&path, "a,b").unwrap();
            f.buf().extend_from_slice(format!("{n},x\n").as_bytes());
            f.end_row().unwrap();
            f.flush().unwrap();
        }
        assert_eq!(fs::read_to_string(&path).unwrap(), "a,b\n0,x\n1,x\n");
        fs::remove_dir_all(&dir).unwrap();
    }
}
