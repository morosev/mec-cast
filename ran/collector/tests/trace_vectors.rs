//! The Rust trace decoder against ran/trace/record_vectors.json, the vectors
//! records.py writes and the fork's encoder is held to; and the trace tap end
//! to end, through a socket into a run folder.

use std::net::UdpSocket;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use ran_collector::trace::{self, TraceTap};
use serde_json::Value;

fn vectors() -> Value {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../trace/record_vectors.json");
    serde_json::from_str(&std::fs::read_to_string(&path).expect("record_vectors.json")).unwrap()
}

fn hex(s: &str) -> Vec<u8> {
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
        .collect()
}

#[test]
fn the_sizes_are_the_formats() {
    let v = vectors();
    assert_eq!(v["version"], 1);
    let want = v["sizes"].as_object().unwrap();
    let have = trace::sizes();
    assert_eq!(have.len(), want.len());
    for (name, size) in have {
        assert_eq!(want[name], size, "{name}");
    }
}

#[test]
fn every_record_decodes_to_its_fields() {
    let v = vectors();
    for r in v["records"].as_array().unwrap() {
        let raw = hex(r["hex"].as_str().unwrap());
        // A record alone, in a datagram of its own.
        let mut d = Vec::from(&b"MCTR"[..]);
        d.extend_from_slice(&[1, 1, 1, 0]);
        d.extend_from_slice(&[0; 16]);
        d.extend_from_slice(&raw);
        let (_, recs) = trace::decode(&d).unwrap_or_else(|e| panic!("{}: {e}", r["name"]));
        let fields = trace::fields(&recs[0]).unwrap();
        assert_eq!(Value::Object(fields), r["fields"], "{}", r["name"]);
    }
}

#[test]
fn the_datagrams_decode_and_an_unknown_type_is_kept_as_unknown() {
    let v = vectors();
    for d in v["datagrams"].as_array().unwrap() {
        let raw = hex(d["hex"].as_str().unwrap());
        let (head, recs) = trace::decode(&raw).unwrap();
        assert_eq!(head.source, d["source"].as_u64().unwrap() as u8);
        assert_eq!(head.stream_id, d["stream_id"].as_u64().unwrap() as u32);
        assert_eq!(head.seq, d["seq"].as_u64().unwrap() as u32);
        assert_eq!(head.t_ns, d["t_ns"].as_i64().unwrap());
        let types: Vec<Value> = recs
            .iter()
            .map(|r| match trace::type_name(r.type_id) {
                Some(name) => Value::from(name),
                None => Value::from(r.type_id),
            })
            .collect();
        assert_eq!(Value::Array(types), d["types"], "{}", d["name"]);
    }
}

#[test]
fn every_malformed_datagram_is_refused() {
    let v = vectors();
    for d in v["malformed"].as_array().unwrap() {
        assert!(
            trace::decode(&hex(d["hex"].as_str().unwrap())).is_err(),
            "{}",
            d["name"]
        );
    }
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ran-collector-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn wait_for(tap: &TraceTap, datagrams: u64) {
    let until = Instant::now() + Duration::from_secs(5);
    while tap.stats().datagrams + tap.stats().malformed < datagrams && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// A datagram of `records` with this stream id and seq.
fn datagram(stream_id: u32, seq: u32, records: &[Vec<u8>]) -> Vec<u8> {
    let mut d = Vec::from(&b"MCTR"[..]);
    d.push(1);
    d.push(1);
    d.extend_from_slice(&(records.len() as u16).to_le_bytes());
    d.extend_from_slice(&stream_id.to_le_bytes());
    d.extend_from_slice(&seq.to_le_bytes());
    d.extend_from_slice(&0i64.to_le_bytes());
    for r in records {
        d.extend_from_slice(r);
    }
    d
}

fn record_hex(name: &str) -> Vec<u8> {
    let v = vectors();
    let r = v["records"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["name"] == name)
        .unwrap_or_else(|| panic!("no vector {name}"));
    hex(r["hex"].as_str().unwrap())
}

#[test]
fn a_run_keeps_its_datagrams_and_counts_what_was_lost() {
    let stop = Arc::new(AtomicBool::new(false));
    let tap = TraceTap::spawn("127.0.0.1:0", true, Arc::clone(&stop)).unwrap();
    let to = tap.local_addr();
    let tx = UdpSocket::bind("127.0.0.1:0").unwrap();

    // Before the run: counted, not kept.
    tx.send_to(&datagram(7, 0, &[record_hex("slot_clock")]), to)
        .unwrap();
    wait_for(&tap, 1);

    let dir = scratch("trace-run");
    tap.start(&dir).unwrap();
    let stream = record_hex("stream");
    let drops = record_hex("drops"); // ring 2: 17 dropped of 90 211
    let kept = [
        datagram(
            7,
            1,
            &[stream.clone(), record_hex("ul_grant"), record_hex("crc")],
        ),
        // seq 2 and 3 never arrive.
        datagram(7, 4, &[drops]),
        b"MCTX not a trace datagram".to_vec(),
        // The DU restarted: a new stream, from 0.
        datagram(9, 0, &[stream]),
    ];
    for d in &kept {
        tx.send_to(d, to).unwrap();
    }
    // Run-relative while recording: 3 good and 1 malformed.
    wait_for(&tap, 4);
    let run = tap.stop();

    assert_eq!(run.datagrams, 3);
    assert_eq!(run.records, 5);
    assert_eq!(run.malformed, 1);
    assert_eq!(run.lost, 2);
    assert_eq!(run.exporter_dropped, 17);
    assert_eq!(run.streams, 1, "stream 7 was seen before the run");
    assert_eq!(tap.build(), "ocudu e0db566aac mec-cast");

    // The file holds the three good datagrams, framed, and nothing else.
    let file = std::fs::read(dir.join(trace::FILE_NAME)).unwrap();
    let frames: Vec<&[u8]> = trace::frames(&file).collect();
    assert_eq!(frames.len(), 3);
    assert_eq!(frames[0], &kept[0][..]);
    assert_eq!(frames[2], &kept[3][..]);
    assert_eq!(run.bytes_written, file.len() as u64);

    // The DU's PDU rows: none here (no MAC_SDU), but the file and its header.
    let pdus = std::fs::read_to_string(dir.join(trace::PDU_FILE_NAME)).unwrap();
    assert_eq!(pdus.trim_end(), ran_collector::pdus::CSV_HEADER);

    // After the run: counted again, not kept.
    tx.send_to(&datagram(9, 1, &[record_hex("slot_clock")]), to)
        .unwrap();
    wait_for(&tap, 6);
    assert_eq!(
        std::fs::read(dir.join(trace::FILE_NAME)).unwrap().len(),
        file.len()
    );

    stop.store(true, Ordering::SeqCst);
    tap.join();
    let _ = std::fs::remove_dir_all(&dir);
}
