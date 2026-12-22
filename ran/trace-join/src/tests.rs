use super::*;

const MS: i64 = 1_000_000;

fn tap(site: &str, t_ms: i64, out: Option<bool>, encap: Encap, fp: u64) -> TapRow {
    TapRow {
        t_ns: t_ms * MS,
        site: site.into(),
        out,
        encap,
        fp: Some(fp),
        ip_len: 1400,
        datagram: None,
        first_fragment: true,
        frame: None,
        env_seq: None,
        send_ns: None,
        teid: None,
        pdcp_sn: None,
    }
}

/// The one bearer's TEID in most tests.
fn teid_of(dir: Dir) -> u32 {
    match dir {
        Dir::Up => 0x100,
        Dir::Down => 0x200,
    }
}

fn pdcp(dir: Dir, t_rx_ms: i64, t_ms: i64, count: u32, fp: u64) -> PdcpRow {
    PdcpRow {
        dir,
        t_ns: t_ms * MS,
        t_rx_ns: t_rx_ms * MS,
        drb: 1,
        sn_bits: 18,
        count,
        sdu_len: 1400,
        fp: Some(fp),
        discarded: false,
        teid: Some(teid_of(dir)),
    }
}

fn du(dir: u8, first_ms: i64, done_ms: i64, sn: u32) -> PduSummary {
    PduSummary {
        t_first_ns: first_ms * MS,
        t_last_ns: done_ms * MS,
        t_sched_ns: Some((first_ms - 4) * MS),
        t_done_ns: Some(done_ms * MS),
        dir,
        cell: 0,
        ue: 0,
        rnti: 0x4601,
        drb: 1,
        lcid: 4,
        rlc_sn: Some(sn),
        pdcp_hdr: Some(0x80_0000 | sn),
        complete: true,
        len: 1403,
        segments: 3,
        rlc_retx: 0,
        tbs: 3,
        prbs: 150,
        harq_retx: 1,
        mcs_min: Some(6),
        first_slot: None,
        last_slot: None,
        phy_decode_ns: None,
        ldpc_iters_max: None,
        teid: Some(teid_of(if dir == 0 { Dir::Up } else { Dir::Down })),
        grants: Vec::new(),
    }
}

#[test]
fn an_uplink_packet_through_every_stage() {
    let mut j = Joiner::new("ue", 0);
    let mut first = tap("ue", 100, Some(true), Encap::Ip, 7);
    first.send_ns = Some(99 * MS);
    j.tap(first);
    j.tap(tap("ran", 112, Some(true), Encap::F1u, 7));
    j.tap(tap("ran", 113, Some(false), Encap::F1u, 7)); // the same packet arriving: later
    j.pdcp(pdcp(Dir::Up, 113, 114, 0x40_0005, 7)); // COUNT's SN: 5
    j.du(du(0, 105, 111, 5));
    j.tap(tap("core", 115, Some(true), Encap::Gtpu, 7));
    j.tap(tap("core", 116, Some(false), Encap::Ip, 7));
    let mut out = Vec::new();
    j.finish(&mut out);
    assert_eq!(out.len(), 1);
    let p = &out[0];
    assert_eq!(p.dir, Some(Dir::Up));
    let names: Vec<(String, i64)> = p
        .segments()
        .iter()
        .map(|(a, b, d)| (format!("{}-{}", a.name(), b.name()), d / MS))
        .collect();
    assert_eq!(
        names,
        [
            ("app-ue", 1),
            ("ue-du_first", 5),
            ("du_first-du_done", 6),
            ("du_done-f1u", 1),
            ("f1u-cu_rx", 1),
            ("cu_rx-cu_out", 1),
            ("cu_out-n3", 1),
            ("n3-n6", 1),
        ]
        .map(|(a, b)| (a.to_string(), b))
    );
    assert_eq!(
        (p.pdcp_sn, p.du.as_ref().map(|d| d.harq_retx)),
        (Some(5), Some(1))
    );
    assert_eq!(j.stats.du_joined, 1);
}

#[test]
fn a_downlink_du_row_first_and_its_ack_kept_off_the_path() {
    let mut j = Joiner::new("ue", 0);
    // The DU's row comes before the CU-UP's record: it waits for it.
    j.du(du(1, 21, 30, 9));
    j.tap(tap("core", 10, Some(true), Encap::Ip, 8));
    j.tap(tap("core", 11, Some(false), Encap::Gtpu, 8));
    j.pdcp(pdcp(Dir::Down, 12, 13, 9, 8));
    j.tap(tap("ue", 28, Some(false), Encap::Ip, 8));
    let mut out = Vec::new();
    j.finish(&mut out);
    let p = &out[0];
    assert_eq!(p.dir, Some(Dir::Down));
    assert_eq!(p.at(Stage::DuFirst), Some(21 * MS));
    assert_eq!(
        p.at(Stage::DuDone),
        None,
        "downlink: the HARQ-ACK is not on the path"
    );
    let last = p.segments().last().copied().unwrap();
    assert_eq!(
        (last.0, last.1, last.2),
        (Stage::DuFirst, Stage::Ue, 7 * MS)
    );
    assert!(
        p.csv().contains(&format!(",{},", 30 * MS)),
        "the ACK is in the row"
    );
}

#[test]
fn a_frame_takes_its_later_fragments_and_adds_them_up() {
    let mut j = Joiner::new("ue", 0);
    let d = Datagram {
        src: "10.45.1.2".into(),
        dst: "10.53.1.1".into(),
        proto: 17,
        ip_id: 42,
    };
    let frame = Frame::Rtps {
        writer: "01".repeat(16),
        sn: 77,
    };
    for (i, fp) in [11u64, 12, 13].into_iter().enumerate() {
        let mut r = tap("ue", 100 + i as i64, Some(true), Encap::Ip, fp);
        r.datagram = Some(d.clone());
        r.first_fragment = i == 0;
        if i == 0 {
            r.frame = Some(frame.clone());
            r.env_seq = Some(5);
        }
        j.tap(r);
        j.tap(tap("core", 120 + i as i64, Some(false), Encap::Ip, fp));
    }
    let mut out = Vec::new();
    j.finish(&mut out);
    let mut frames = Frames::new(0);
    out.iter().for_each(|p| frames.add(p));
    let mut rows = Vec::new();
    frames.finish(&mut rows);
    assert_eq!(rows.len(), 1);
    let f = &rows[0];
    assert_eq!((f.packets, f.env_seq, f.dir), (3, Some(5), Some(Dir::Up)));
    assert_eq!(f.first[Stage::Ue.index()], Some(100 * MS));
    assert_eq!(f.last[Stage::N6.index()], Some(122 * MS));
    assert!(f
        .csv()
        .starts_with(&format!("rtps:{}:77,uplink,5,3,", "01".repeat(16))));
}

#[test]
fn windows_polled_before_any_journey_let_nothing_go() {
    // The live join polls a run as soon as its first row comes, before a
    // journey has been released.
    let mut w = Windows::new(1_000_000_000, 3_000_000_000);
    let mut out = Vec::new();
    w.poll(&mut out);
    assert!(out.is_empty());
}

#[test]
fn windows_give_each_segments_percentiles() {
    let mut w = Windows::new(1000 * MS, 0);
    for i in 0..10 {
        let mut p = Journey {
            fp: i,
            dir: Some(Dir::Up),
            ..Journey::default()
        };
        p.see(Stage::Ue, (100 + i as i64) * MS);
        p.see(Stage::N6, (100 + i as i64) * MS + (i as i64 + 1) * MS);
        w.add(&p);
    }
    let mut rows = Vec::new();
    w.finish(&mut rows);
    assert_eq!(rows.len(), 1);
    let r = &rows[0];
    assert_eq!(
        (r.segment(), r.n, r.p50_ns, r.p95_ns, r.max_ns),
        ("ue-n6".into(), 10, 5 * MS, 10 * MS, 10 * MS)
    );
}

#[test]
fn live_a_journey_goes_once_it_settled() {
    let mut j = Joiner::new("ue", 500 * MS);
    j.tap(tap("ue", 100, Some(true), Encap::Ip, 1));
    j.tap(tap("ue", 400, Some(true), Encap::Ip, 2));
    let mut out = Vec::new();
    j.poll(&mut out);
    assert!(out.is_empty());
    j.tap(tap("ue", 700, Some(true), Encap::Ip, 3));
    j.poll(&mut out);
    assert_eq!(out.iter().map(|p| p.fp).collect::<Vec<_>>(), [1]);
}

#[test]
fn twelve_bit_pdcp_sns_join_too() {
    let mut j = Joiner::new("ue", 0);
    let mut row = du(0, 5, 6, 0);
    row.pdcp_hdr = Some(0x8a_bc00); // D/C, SN 0xabc, then the first payload byte
    j.du(row);
    let mut p = pdcp(Dir::Up, 7, 7, 0x1abc, 3);
    p.sn_bits = 12;
    j.pdcp(p);
    assert_eq!(j.stats.du_joined, 1);
}

#[test]
fn live_a_slow_packet_does_not_split_its_frame() {
    // Two packets of one frame leave the UE together; one reaches the core
    // after 50 ms, the other after 139 ms, longer than the frames settle.
    // Another frame's packets, every 20 ms, keep the clock moving.
    let settle = 300 * MS;
    let mut j = Joiner::new("ue", settle);
    let mut frames = Frames::new(settle / 3);
    let mut rows = Vec::new();
    let f = |sn| Frame::Rtps {
        writer: "ab".into(),
        sn,
    };
    let send = |j: &mut Joiner, t: i64, fp: u64, sn: u64, site: &str| {
        let mut r = tap(site, t, Some(true), Encap::Ip, fp);
        r.frame = Some(f(sn));
        j.tap(r);
    };
    send(&mut j, 0, 1, 1, "ue");
    send(&mut j, 1, 2, 1, "ue");
    for t in (20..1000).step_by(20) {
        if t == 60 {
            send(&mut j, 50, 1, 1, "core");
        }
        if t == 140 {
            send(&mut j, 140, 2, 1, "core");
        }
        send(&mut j, t, 100 + t as u64, 2, "ue");
        let mut out = Vec::new();
        j.poll(&mut out);
        out.iter().for_each(|p| frames.add(p));
        frames.poll(&mut rows);
    }
    let mut out = Vec::new();
    j.finish(&mut out);
    out.iter().for_each(|p| frames.add(p));
    frames.finish(&mut rows);
    let first: Vec<_> = rows.iter().filter(|r| r.frame == f(1)).collect();
    assert_eq!(first.len(), 1, "one row for the frame");
    assert_eq!(first[0].packets, 2);
}

#[test]
fn dds_builtin_writers_make_no_frames() {
    let user = Frame::Rtps {
        writer: format!("{}00000102", "01".repeat(12)),
        sn: 1,
    };
    let spdp = Frame::Rtps {
        writer: format!("{}000100c2", "01".repeat(12)),
        sn: 1,
    };
    assert!(user.is_application());
    assert!(!spdp.is_application());
    assert!(Frame::Rtp { ssrc: 1, ts: 2 }.is_application());
}

/// An F1-U row with no fingerprint: a ciphered PDU.
fn ciphered(t_ms: i64, teid: u32, sn: u32) -> TapRow {
    TapRow {
        fp: None,
        teid: Some(teid),
        pdcp_sn: Some(sn),
        ..tap("ran", t_ms, Some(true), Encap::F1u, 0)
    }
}

#[test]
fn a_ciphered_f1u_row_joins_its_record_by_teid_and_sn() {
    let mut j = Joiner::new("ue", 3_000 * MS);
    // Uplink SN 7 and downlink SN 7 share TEID 1, as on the local testbed;
    // the tap row is nearer the uplink one, whose record comes second.
    j.tap(tap("ue", 100, Some(true), Encap::Ip, 0xa));
    j.tap(ciphered(118, 1, 7));
    j.tap(tap("ue", 400, Some(false), Encap::Ip, 0xb));
    let mut down = pdcp(Dir::Down, 395, 130, 7, 0xb);
    down.teid = Some(1);
    j.pdcp(down);
    let mut up = pdcp(Dir::Up, 120, 121, 7, 0xa);
    up.teid = Some(1);
    j.pdcp(up);
    // Another SN, too far from the row: not joined.
    j.tap(ciphered(2_500, 1, 9));
    let mut far = pdcp(Dir::Up, 4_000, 4_001, 9, 0xc);
    far.teid = Some(1);
    j.pdcp(far);

    let mut out = Vec::new();
    j.finish(&mut out);
    assert_eq!(j.stats.tap_no_fp, 2);
    assert_eq!(j.stats.tap_by_teid, 1);
    let a = out.iter().find(|x| x.fp == 0xa).unwrap();
    assert_eq!(a.at(Stage::F1u), Some(118 * MS));
    let b = out.iter().find(|x| x.fp == 0xb).unwrap();
    assert_eq!(b.at(Stage::F1u), None);
}

#[test]
fn a_ciphered_row_waits_until_its_window_has_passed() {
    let mut j = Joiner::new("ue", 3_000 * MS);
    let mut up = pdcp(Dir::Up, 120, 121, 7, 0xa);
    up.teid = Some(1);
    j.pdcp(up);
    j.tap(ciphered(119, 1, 7));
    let mut out = Vec::new();
    j.poll(&mut out);
    assert_eq!(j.stats.tap_by_teid, 0, "a closer record may still come");
    j.tap(tap("ue", 1_200, Some(true), Encap::Ip, 0xd));
    j.poll(&mut out);
    assert_eq!(j.stats.tap_by_teid, 1);
}

#[test]
fn a_transmission_names_the_frames_it_carried_and_so_do_its_harq_attempts() {
    use ran_collector::tbs::TbRow;
    let frame = |sn| Frame::Rtps {
        writer: "0303".into(),
        sn,
    };
    let tb = |t_ms: i64, harq_id: u8, new_data: bool| TbRow {
        t_ns: t_ms * MS,
        rnti: 0x4601,
        harq_id,
        new_data,
        ..TbRow::default()
    };
    // HARQ 1 fails at 10 and gets through at 18; HARQ 2 holds the end of
    // frame 7 and the start of 8; HARQ 1's next TB is nobody's.
    let tbs = [
        tb(10, 1, true),
        tb(11, 2, true),
        tb(18, 1, false),
        tb(20, 1, true),
    ];
    let mut j = Joiner::new("ue", 0);
    let mut packet = |fp, sn: u32, frame_sn, seq, grants: &[(u8, i64)]| {
        let mut t = tap("ue", 1, Some(true), Encap::Ip, fp);
        t.frame = Some(frame(frame_sn));
        t.env_seq = seq;
        j.tap(t);
        j.pdcp(pdcp(Dir::Up, 30, 31, sn, fp));
        let mut row = du(0, 11 + i64::from(sn), 25, sn);
        row.grants = grants.iter().map(|&(h, ms)| (h, ms * MS)).collect();
        j.du(row);
    };
    packet(0xa, 0, 7, Some(70), &[(1, 18)]);
    // Without a seq of its own, as a frame's later packets are.
    packet(0xb, 1, 7, None, &[(2, 11)]);
    packet(0xc, 2, 8, Some(80), &[(2, 11)]);

    let (mut journeys, mut rows) = (Vec::new(), Vec::new());
    j.finish(&mut journeys);
    let mut frames = Frames::new(FRAME_GAP_NS);
    journeys.iter().for_each(|j| frames.add(j));
    frames.finish(&mut rows);
    let got: Vec<String> = tbs::frames_of(&tbs, &journeys, &rows)
        .iter()
        .map(tbs::TbFrames::csv)
        .collect();
    assert_eq!(
        got,
        [
            "rtps:0303:7,70",
            "rtps:0303:7 rtps:0303:8,70 80",
            "rtps:0303:7,70",
            ","
        ]
    );
}

/// Each journey's RNTI, by its fingerprint.
fn rntis(j: &mut Joiner) -> Vec<(u64, Option<u16>)> {
    let mut out = Vec::new();
    j.finish(&mut out);
    let mut got: Vec<_> = out
        .iter()
        .map(|j| (j.fp, j.du.as_ref().map(|d| d.rnti)))
        .collect();
    got.sort_unstable();
    got
}

#[test]
fn two_ues_with_the_same_drb_and_sn_at_the_same_time_stay_apart() {
    for dir in [Dir::Up, Dir::Down] {
        let row = |ue: u16| {
            let mut r = du(u8::from(dir == Dir::Down), 20, 25, 7);
            r.rnti = 0x4601 + ue;
            r.teid = Some(teid_of(dir) + u32::from(ue));
            r
        };
        let record = |ue: u32| {
            let mut p = pdcp(dir, 26, 27, 7, 0xa0 + u64::from(ue));
            p.teid = Some(teid_of(dir) + ue);
            p
        };
        let right = [(0xa0, Some(0x4601)), (0xa1, Some(0x4602))];
        // Whichever side comes first, and in either order of the UEs.
        let mut j = Joiner::new("ue", 0);
        [1, 0].map(row).into_iter().for_each(|r| j.du(r));
        [0, 1].map(record).into_iter().for_each(|p| j.pdcp(p));
        assert_eq!(rntis(&mut j), right);
        let mut j = Joiner::new("ue", 0);
        [0, 1].map(record).into_iter().for_each(|p| j.pdcp(p));
        [1, 0].map(row).into_iter().for_each(|r| j.du(r));
        assert_eq!(rntis(&mut j), right);
    }
}

#[test]
fn a_repeated_sn_joins_the_closest_in_time_and_no_teid_joins_nothing() {
    let mut j = Joiner::new("ue", 0);
    // Offline every CU-UP record comes first: SN 7 at 26 ms, and again 20 s on.
    j.pdcp(pdcp(Dir::Up, 26, 27, 7, 0xa));
    j.pdcp(pdcp(Dir::Up, 20_026, 20_027, 7, 0xb));
    let mut second = du(0, 20_020, 20_025, 7);
    second.rnti = 0x4602;
    j.du(second);
    j.du(du(0, 20, 25, 7));
    // Too far from any record, and one whose bearer had no TEID.
    j.pdcp(pdcp(Dir::Up, 26, 27, 8, 0xc));
    j.du(du(0, 15_000, 15_005, 8));
    j.pdcp(pdcp(Dir::Up, 26, 27, 9, 0xd));
    let mut unknown = du(0, 20, 25, 9);
    unknown.teid = None;
    j.du(unknown);
    assert_eq!((j.stats.du_joined, j.stats.du_no_teid), (2, 1));
    assert_eq!(
        rntis(&mut j),
        [
            (0xa, Some(0x4601)),
            (0xb, Some(0x4602)),
            (0xc, None),
            (0xd, None)
        ]
    );
}
