//! The shared fingerprint vectors (`ran/trace/fingerprint_vectors.json`),
//! which `ran/trace/fingerprint.py` checks too: every implementation must
//! give these values.

use pkt_tap::fingerprint::{fingerprint, fnv1a64, input, to_hex};
use pkt_tap::{dissect, DecodeCfg, Encap, Link};
use serde_json::Value;

const PATH: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../trace/fingerprint_vectors.json"
);
const T0: i64 = 1_797_465_600_000_000_000;

fn vectors() -> Value {
    let text = std::fs::read_to_string(PATH).expect("fingerprint_vectors.json");
    let v: Value = serde_json::from_str(&text).expect("valid JSON");
    assert_eq!(v["version"], 1);
    v
}

fn bytes(v: &Value) -> Vec<u8> {
    let s = v.as_str().expect("hex string");
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).expect("hex"))
        .collect()
}

#[test]
fn fnv1a64_primitives() {
    for c in vectors()["fnv1a64"].as_array().unwrap() {
        let got = format!("{:016x}", fnv1a64(&bytes(&c["input_hex"])));
        assert_eq!(got, c["hash"].as_str().unwrap());
    }
}

#[test]
fn packets() {
    let v = vectors();
    let list = v["packets"].as_array().unwrap();
    assert!(list.len() >= 15);
    for p in list {
        let name = p["name"].as_str().unwrap();
        let ip = bytes(&p["ip_hex"]);
        let want_input = p["input_hex"].as_str().map(str::to_string);
        let got_input = input(&ip).map(|i| format!("{i:?}"));
        assert_eq!(got_input, want_input, "{name}: input");
        let want = p["fingerprint"].as_str().map(str::to_string);
        assert_eq!(fingerprint(&ip).map(to_hex), want, "{name}: fingerprint");
    }
}

#[test]
fn same_pairs() {
    let v = vectors();
    let fp_of = |name: &str| {
        v["packets"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["name"] == name)
            .map(|p| fingerprint(&bytes(&p["ip_hex"])))
            .unwrap_or_else(|| panic!("no packet {name}"))
    };
    for pair in v["same"].as_array().unwrap() {
        let (a, b) = (pair[0].as_str().unwrap(), pair[1].as_str().unwrap());
        assert!(fp_of(a).is_some(), "{a}");
        assert_eq!(fp_of(a), fp_of(b), "{a} vs {b}");
    }
}

#[test]
fn encapsulated() {
    for e in vectors()["encapsulated"].as_array().unwrap() {
        let name = e["name"].as_str().unwrap();
        let ip = bytes(&e["ip_hex"]);
        let cfg = DecodeCfg {
            pdcp_sn_bits: e["pdcp_sn_bits"].as_u64().map_or(18, |b| b as u8),
            ..DecodeCfg::default()
        };
        let pkt = dissect(Link::RawIp, &ip, T0, &cfg).unwrap_or_else(|s| panic!("{name}: {s:?}"));
        assert_eq!(pkt.teid.map(u64::from), e["teid"].as_u64(), "{name}: teid");
        assert_eq!(
            pkt.pdcp_sn.map(u64::from),
            e["pdcp_sn"].as_u64(),
            "{name}: pdcp_sn"
        );
        let want_encap = if e["pdcp_sn_bits"].is_null() {
            Encap::Gtpu
        } else {
            Encap::F1u
        };
        assert_eq!(pkt.encap, Some(want_encap), "{name}: encap");
        let want = e["fingerprint"].as_str().map(str::to_string);
        assert_eq!(pkt.fp.map(to_hex), want, "{name}: fingerprint");
        // The vector's offset is where the inner packet starts.
        if let Some(at) = e["inner_offset"].as_u64() {
            assert_eq!(
                fingerprint(&ip[at as usize..]).map(to_hex),
                want,
                "{name}: offset"
            );
        }
    }
}
