#!/usr/bin/env python3
"""trace-sim: the packet-level RAN trace, without a RAN.

Local-testing stand-in for the fork's exporter and two packet taps, as
ran-sim is for the JSON metrics. It plays one UE sending point-cloud frames
uplink over DDS (RTPS) and emits, in real time, what each vantage point
would see of every packet:

* to the DU's collector (``SIM_DU_TRACE``): the exporter's records in
  ran/trace/format.md: ``DU_BEARER``, then per packet a ``UL_GRANT``, the
  ``MAC_SDU`` carrying it (an AM RLC PDU holding the whole PDCP PDU), its
  ``CRC`` and ``PUSCH_PHY``;
* to the CU's collector (``SIM_CU_TRACE``): ``CU_BEARER`` and per packet a
  ``PDCP_UL`` with the packet's fingerprint;
* to trace-join (``SIM_JOIN``): the UE tap's and the core tap's rows
  (``MCTJ1 pkt``, pkt-tap's ``packets.csv`` columns).

So the real collectors decode, reassemble and forward, and the real
trace-join joins and posts, as on a radio. The fingerprints are random:
nothing here is a real IP packet. Every Nth TB (``SIM_HARQ_FAIL``) fails its
first attempt and is retransmitted 8 slots later.

Environment (all optional):

  RUN_ID          the run the tap rows name        (dev-run)
  SIM_DU_TRACE    host:port                        (du-collector:55610)
  SIM_CU_TRACE    host:port                        (cu-collector:55611)
  SIM_JOIN        host:port                        (trace-join:55620)
  SIM_FPS         frames per second                (10)
  SIM_PACKETS     packets per frame                (5)
  SIM_HARQ_FAIL   every Nth TB fails once, 0 off   (7)
  SIM_SECONDS     stop after, 0 runs forever       (0)

Standard library plus ran/trace/records.py.
"""

from __future__ import annotations

import heapq
import os
import random
import socket
import sys
import time
from pathlib import Path

HERE = Path(__file__).resolve().parent
for p in (HERE.parent / "trace", HERE / "trace"):
    if (p / "records.py").exists():
        sys.path.insert(0, str(p))
import records  # noqa: E402

PACKETS_HEADER = (
    "t_ns,site,iface,dir,len,ip_len,fp,src,dst,proto,sport,dport,"
    "ip_id,frag_off,mf,encap,teid,pdcp_sn,rtps_writer,rtps_sn,rtps_frag,rtps_size,env_seq,"
    "rtp_ssrc,rtp_seq,rtp_ts,rtp_m,send_ns,ptp"
)
RNTI = 0x4601
UE = 0
DRB, LCID = 1, 4
SN_BITS = 18
F1U_UL_TEID, F1U_DL_TEID = 0x100, 0x200
#: 30 kHz SCS: 0.5 ms slots, 20 per frame.
SLOT_NS, MU, SLOTS_PER_FRAME = 500_000, 1, 20
#: A user-defined writer (entity kind 0x02): built-in ones (0xc_) are discovery.
WRITER = "0102030405060708090a0b0c.00000102"
IP_LEN = 1400
MS = 1_000_000


def addr(value: str) -> tuple[str, int]:
    host, _, port = value.rpartition(":")
    return host, int(port)


def slot_of(t_ns: int) -> tuple[int, int]:
    n = t_ns // SLOT_NS
    return (n // SLOTS_PER_FRAME) % 1024, n % SLOTS_PER_FRAME


def pdu_header(sn: int) -> bytes:
    """18-bit SN, D/C = 1: the same three bytes for AM RLC (SI = 00) and PDCP."""
    return bytes([0x80 | (sn >> 16) & 0x3, (sn >> 8) & 0xFF, sn & 0xFF])


class Sim:
    def __init__(self, env: dict[str, str]):
        self.run_id = env.get("RUN_ID") or "dev-run"
        self.du = addr(env.get("SIM_DU_TRACE") or "du-collector:55610")
        self.cu = addr(env.get("SIM_CU_TRACE") or "cu-collector:55611")
        self.join = addr(env.get("SIM_JOIN") or "trace-join:55620")
        self.fps = float(env.get("SIM_FPS") or 10)
        self.per_frame = int(env.get("SIM_PACKETS") or 5)
        self.fail_every = int(env.get("SIM_HARQ_FAIL") or 7)
        self.seconds = float(env.get("SIM_SECONDS") or 0)
        self.sock = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        self.rng = random.Random(42)
        self.events: list[tuple[int, int, str, object]] = []
        self.order = 0
        self.seq = {"du": 0, "cu": 0, "ue": 0, "core": 0}
        self.stream = self.rng.getrandbits(32)
        self.count = 0
        self.harq = 0
        self.tb = 0
        self.frame = 0

    def at(self, t_ns: int, dest: str, item: object) -> None:
        self.order += 1
        heapq.heappush(self.events, (t_ns, self.order, dest, item))

    def bearers(self, t_ns: int) -> None:
        self.at(
            t_ns,
            "du",
            {
                "type": "DU_BEARER",
                "t_ns": t_ns,
                "ue": UE,
                "rnti": RNTI,
                "drb": DRB,
                "lcid": LCID,
                "rlc_mode": 4,
                "rlc_sn_bits": SN_BITS,
                "f1u_ul_teid": F1U_UL_TEID,
                "f1u_dl_teid": F1U_DL_TEID,
            },
        )
        self.at(
            t_ns,
            "cu",
            {
                "type": "CU_BEARER",
                "t_ns": t_ns,
                "ue": UE,
                "pdu_session": 1,
                "drb": DRB,
                "n3_local_teid": 0x300,
                "n3_peer_teid": 0x400,
                "f1u_ul_teid": F1U_UL_TEID,
                "f1u_dl_teid": F1U_DL_TEID,
            },
        )

    def tap(self, t_ns: int, site: str, fp: int, sn: int, send_ns: int | None) -> None:
        row = [
            str(t_ns), site, "sim", "out" if site == "ue" else "in", str(IP_LEN), str(IP_LEN),
            f"{fp:016x}", "10.45.0.2", "10.53.1.20", "17", "7400", "7411",
            str(sn & 0xFFFF), "0", "0", "ip", "", "",
            WRITER, str(self.frame), "", "", "" if send_ns is None else str(self.frame),
            "", "", "", "", "" if send_ns is None else str(send_ns), "0",
        ]
        self.at(t_ns, site, ",".join(row))

    def packet(self, t0: int, i: int) -> None:
        """One uplink IP packet, UE app to N6."""
        fp = self.rng.getrandbits(64) | 1
        sn = self.count % (1 << SN_BITS)
        self.count += 1
        self.tap(t0, "ue", fp, sn, t0 - 300_000 if i == 0 else None)
        sfn, slot = slot_of(t0 + 3 * MS)
        h = self.harq
        self.harq = (self.harq + 1) % 16
        self.tb += 1
        fails = self.fail_every and self.tb % self.fail_every == 0
        tbs = IP_LEN + 64
        grant = {
            "type": "UL_GRANT",
            "ue": UE,
            "cell": 0,
            "mu": MU,
            "rnti": RNTI,
            "harq_id": h,
            "new_data": 1,
            "k": 4,
            "prb_len": 52,
            "sym_len": 14,
            "mcs": 9,
            "tbs": tbs,
        }
        self.at(t0 + MS, "du", {**grant, "t_ns": t0 + MS, "sfn": sfn, "slot": slot})
        t_rx = t0 + 3 * MS + 500_000
        if fails:
            self.at(
                t_rx,
                "du",
                {"type": "CRC", "t_ns": t_rx, "ue": UE, "cell": 0, "sfn": sfn, "slot": slot,
                 "mu": MU, "rnti": RNTI, "harq_id": h, "ok": 0, "flags": 0x04, "sinr_cdb": 210},
            )
            # The retransmission, 8 slots on.
            sfn, slot = slot_of(t0 + 7 * MS)
            self.at(
                t0 + 5 * MS,
                "du",
                {**grant, "t_ns": t0 + 5 * MS, "sfn": sfn, "slot": slot, "new_data": 0,
                 "rv": 2, "nof_retx": 1},
            )
            t_rx = t0 + 7 * MS + 500_000
        self.at(
            t_rx,
            "du",
            {"type": "PUSCH_PHY", "t_ns": t_rx, "sfn": sfn, "slot": slot, "mu": MU,
             "rnti": RNTI, "harq_id": h, "crc_ok": 1, "nof_cb": 1, "nof_cb_decoded": 1,
             "ldpc_iters_x100": 200, "ldpc_iters_max": 2, "flags": 0x04, "sinr_cdb": 230,
             "t_start_ns": t_rx - 80_000},
        )
        self.at(
            t_rx,
            "du",
            {"type": "MAC_SDU", "t_ns": t_rx, "ue": UE, "cell": 0, "sfn": sfn, "slot": slot,
             "mu": MU, "rnti": RNTI, "harq_id": h, "dir": 0, "lcid": LCID, "snap_len": 7,
             "len": IP_LEN + 6, "snap": (pdu_header(sn) + pdu_header(sn) + b"\x45").hex()
             + "00" * 9},
        )
        self.at(
            t_rx,
            "du",
            {"type": "CRC", "t_ns": t_rx, "ue": UE, "cell": 0, "sfn": sfn, "slot": slot,
             "mu": MU, "rnti": RNTI, "harq_id": h, "ok": 1, "flags": 0x04, "sinr_cdb": 230},
        )
        t_cu = t_rx + 600_000
        self.at(
            t_cu + 100_000,
            "cu",
            {"type": "PDCP_UL", "t_ns": t_cu + 100_000, "ue": UE, "flags": 0x08, "drb": DRB,
             "sn_bits": SN_BITS, "count": sn, "sdu_len": IP_LEN, "t_rx_ns": t_cu, "fp": fp},
        )
        self.tap(t_cu + 700_000, "core", fp, sn, None)

    def send(self, batch: dict[str, list]) -> None:
        for dest, items in batch.items():
            if not items:
                continue
            seq = self.seq[dest]
            self.seq[dest] += 1
            if dest in ("du", "cu"):
                data = records.encode_datagram(
                    1 if dest == "du" else 2,
                    self.stream + (dest == "cu"),
                    seq,
                    time.time_ns(),
                    [records.encode_record(r) for r in items],
                )
                self.sock.sendto(data, self.du if dest == "du" else self.cu)
            else:
                text = f"MCTJ1 pkt {self.run_id} pkt-{dest}-sim {seq}\n{PACKETS_HEADER}\n"
                self.sock.sendto((text + "\n".join(items) + "\n").encode(), self.join)

    def run(self) -> None:
        start = time.time_ns()
        next_frame = next_bearers = start + 100 * MS
        print(
            f"[trace-sim] run {self.run_id}: {self.fps:g} frames/s x {self.per_frame} packets "
            f"-> du {self.du} cu {self.cu} join {self.join}",
            flush=True,
        )
        while not self.seconds or time.time_ns() - start < self.seconds * 1e9:
            now = time.time_ns()
            while next_bearers <= now + 50 * MS:
                self.bearers(next_bearers)
                next_bearers += 1000 * MS
            while next_frame <= now + 50 * MS:
                for i in range(self.per_frame):
                    self.packet(next_frame + i * 200_000, i)
                self.frame += 1
                next_frame += int(1e9 / self.fps)
            batch: dict[str, list] = {k: [] for k in self.seq}
            while self.events and self.events[0][0] <= now:
                _, _, dest, item = heapq.heappop(self.events)
                batch[dest].append(item)
            try:
                self.send(batch)
            except OSError as e:  # a peer not up yet: best effort, as the exporter
                print(f"[trace-sim] send: {e}", file=sys.stderr, flush=True)
            time.sleep(0.01)


def main() -> int:
    try:
        Sim(dict(os.environ)).run()
    except KeyboardInterrupt:
        pass
    return 0


if __name__ == "__main__":
    sys.exit(main())
