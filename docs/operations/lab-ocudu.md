# mec-cast's OCUDU build on the lab DU and CU

Replaces the `odu` and `ocu` that run the lab's cell with mec-cast's fork,
OCUDU 26.10 plus the trace exporter
([ADR-0016](../architecture/adr/0016-packet-level-ran-tracing.md)). For a lab
that already runs OCUDU split over two hosts, with an X300 or X310 on the DU
host.

**Not yet done in the lab.** The fork ran on the
[local testbed](../guides/local-5g-ocudu.md), whose radio is simulated. Its
UHD build compiles and starts (in an arm64 container, without a USRP). An
x86_64 build, a USRP, and F1 between two hosts are new here. Write down what
differs.

What changes and what does not:

| Stays | Changes |
|---|---|
| Your DU and CU config files, unedited | mec-cast's sections come after them, as further `-c` files |
| The installed `odu` and `ocu` | The fork is built into `~/build/mec-cast-ocudu` and started from there |
| UHD, and the FPGA image in the USRP | Nothing: the fork is built against the UHD you have |
| The core, the SIM, the UE | Nothing |

So going back is starting the old command again. The cell is down only in
steps 5 to 7: a DU restart drops every UE.

## 1. See what is there

On **both** hosts, with the cell running as usual. A clone of its own keeps
`deploy.sh`, which copies into `~/mec-cast`, out of the way:

```bash
git clone https://github.com/morosev/mec-cast.git ~/src/mec-cast
```

```bash
cd ~/src/mec-cast && bash deploy/lab/ocudu/host-check.sh du
```

(`cu` on the CU host.) It changes nothing and does not touch the radio. **Keep
its output:** the command line and the config files under "in use" are what
steps 4 to 8 need, and what you go back to.

Compare the version it prints with 26.10. From an older release, read OCUDU's
changelog first: step 4 finds renamed keys, not changed defaults.

## 2. Install what the build needs

On both hosts:

```bash
sudo apt install -y git cmake make clang pkg-config ccache libfftw3-dev libmbedtls-dev libsctp-dev libyaml-cpp-dev libzmq3-dev
```

On the DU host, UHD's headers must belong to the UHD that drives the radio
today. An X3x0 refuses a UHD whose FPGA image does not match ("Expected FPGA
compatibility number …"), and moving to another UHD means flashing it.
`host-check.sh` lists the libraries and headers it found:

| It found | Do |
|---|---|
| Library and headers under `/usr/local` | Nothing: cmake looks there first |
| Library under `/usr/lib` (Ubuntu's or Ettus's package), no headers | `sudo apt install libuhd-dev`, and check that apt only **adds** it and upgrades no `libuhd` |
| Another prefix, such as `/opt/uhd` | Put `UHD_DIR=/opt/uhd` before the build command in step 3 |
| A library built from source without headers | Reinstall that same version; do not add Ubuntu's beside it |

## 3. Build

On the DU host:

```bash
cd ~/src/mec-cast && UHD=on bash deploy/lab/ocudu/build.sh
```

On the CU host, which has no radio:

```bash
cd ~/src/mec-cast && UHD=off TARGETS="ocu" bash deploy/lab/ocudu/build.sh
```

Build on each host: OCUDU compiles for the CPU it is built on. The build takes
the CPUs, so do not run it beside a cell that is in use, or limit it with
`JOBS=2`. It must end with `--version` naming the commit mec-cast pins, and on
the DU with `links … libuhd.so…`. Check that it is the library from step 1:

```bash
ldd ~/build/mec-cast-ocudu/apps/du/odu | grep uhd
```

## 4. Check the configuration without starting anything

OCUDU reads several `-c` files. The last one wins, key by key, and a list is
replaced as a whole. mec-cast's files hold only the metrics, `remote_control`
and the trace exporter, so your cell, addresses and radio stay as they are. If
your config already sets `remote_control`, ours moves it to 127.0.0.1, port
8001 on the DU and 8011 on the CU.

On the DU host, with your own file in place of `/path/to/du.yml`:

```bash
cd ~/src/mec-cast/deploy/lab/ocudu && ~/build/mec-cast-ocudu/apps/du/odu -c /path/to/du.yml -c du.mec-cast.yml -c trace.on.yml --dryrun; echo "exit $?"
```

On the CU host:

```bash
cd ~/src/mec-cast/deploy/lab/ocudu && ~/build/mec-cast-ocudu/apps/cu/ocu -c /path/to/cu.yml -c cu.mec-cast.yml -c trace.on.yml --dryrun; echo "exit $?"
```

Both must print `exit 0`. `INI was not able to parse <key>` names a key this
release does not know: fix that key in a copy of your file. The dry run reads
the files and stops there. It does not check values against each other, and it
opens neither the radio nor F1.

## 5. Start the cell on the fork, tracing off

Stop the DU, then the CU, the way you do today. Then start them the way you do
today (same user, same `sudo`, same priorities), with the fork's binary and one
more file. **The CU first:**

```bash
cd ~/src/mec-cast/deploy/lab/ocudu && sudo ~/build/mec-cast-ocudu/apps/cu/ocu -c /path/to/cu.yml -c cu.mec-cast.yml
```

Then the DU, once the CU is connected to the AMF:

```bash
cd ~/src/mec-cast/deploy/lab/ocudu && sudo ~/build/mec-cast-ocudu/apps/du/odu -c /path/to/du.yml -c du.mec-cast.yml
```

Attach the UE and compare with what you had: it registers, gets its address,
pings the edge, and an uplink `iperf3` gives about the same rate.

| You see | Cause |
|---|---|
| `Factory for radio type uhd not found` | The build has no UHD. Repeat step 3 with `UHD=on` |
| `Unable to create radio session`, no other reason | The USRP did not answer at the `addr=` in `device_args`: cable, address, or another program holds it |
| `Expected FPGA compatibility number` | Built against another UHD than the radio's. Step 2; do not flash the USRP to get past it |
| The DU connects and the cell is refused | PLMN or TAC of DU and CU differ: a file other than the two above is in the command |
| `Real-time failure` lines in the DU's log | The governor, the MTU or the network buffers: the WARN lines of `host-check.sh`. `third_party/ocudu/scripts/ocudu_performance` sets the first and the last, until the next boot |

**If the cell does not come up, go back** by starting the old commands, and
keep `/tmp/du.log` and `/tmp/cu.log` (or the files your configs name).

## 6. The collectors

From your workstation, with [PTP](deploy-manual.md#ptp--before-trusting-any-cross-host-number)
locked on both hosts and `infra` deployed:

```bash
INFRA_HOST=<infra> bash deploy/lab/deploy.sh cu <user@cu-host>
```

```bash
INFRA_HOST=<infra> bash deploy/lab/deploy.sh du <user@du-host>
```

Then on each host, `RAN_BIN` naming the fork's binary (`cu`, `ocu` on the CU
host):

```bash
cd ~/mec-cast && INFRA_HOST=<infra> RAN_BIN=~/build/mec-cast-ocudu/apps/du/odu bash deploy/lab/ran-check.sh du
```

The WebSocket port is open and the admin shows the node online. A host that ran
the old `gnb` role needs
[one more step](deploy-manual.md#once-a-host-that-ran-the-gnb-role) first.

## 7. What the exporter costs

The exporter's hooks sit in the DU's real-time threads. Its cost has not been
measured on a real radio, so measure it before the first campaign: the same
run with tracing off and on, at the highest uplink load you will use.

1. Tracing off, as in step 5: a 3-minute run from the admin page.
2. Stop the DU and the CU. Start them again, CU first, with
   `-c trace.on.yml` as the last file. Attach the UE and repeat the run.
3. Do both once more. One pair says little on a radio.

Compare the runs, on the DU host:

```bash
cd ~/mec-cast && for r in <run off> <run on>; do echo "$r"; awk -F, '$6 ~ /^cell\.late_(ul|dl)_harqs$/ {s[$6]+=$7} $6=="cell.max_latency" && $7+0>m {m=$7+0} END {for (k in s) print "  " k, s[k]; print "  cell.max_latency", m, "us"}' runs/$r/ran-du/kpi.csv; done
```

- Late HARQs, the scheduler's longest decision, and the lines
  `Real-time failure` in the DU's log (`grep -c 'Real-time failure' /tmp/du.log`,
  or the file your config names; copy it away between runs) must not rise with
  tracing on. If they do, leave it off and record the numbers. `mec_cast_trace.mac: false` and
  `phy: false` in a copy of `trace.on.yml` drop the busiest records, and with
  them the transport blocks of each packet.
- The admin must not raise `WF_TRACE_LOSS`, which means records were lost
  between OCUDU and the collector.

## 8. The packet taps, and one traced run

The exporter covers the inside of the DU and the CU. The
[packet taps](deploy-manual.md#the-packet-taps) cover the links, F1-U and N3
among them. Deploy `cu`, `du`, `ue` and `edge` again with `TRACE_IFACE` set,
then make one short run on `dds/udp`. trace-join on the infra host must join
it: no `WF_TRACE_*` finding on the admin page, and path delays in the
dashboard. The F1-U section compares the two hosts' clocks, so it is only as
good as their PTP.

## 9. Keep it, or go back

If a systemd unit starts your DU and CU, change its `ExecStart` in a drop-in
(`sudo systemctl edit <unit>`), with full paths instead of `~`. The old line
stays in the unit, and `sudo systemctl revert <unit>` brings it back.

Record in [lab-topology.md](lab-topology.md) the `--version` line of both
binaries, the UHD version and the result of step 7. After each update of
mec-cast that moves the `third_party/ocudu` pin, repeat steps 3 to 5 on both
hosts: DU and CU must be the same commit.

RAN control is separate. It needs `du.ran-control.yml` and
`cu.ran-control.yml`, edited for your network, and the same slice in the core
and the subscriber:
[the DU and CU](deploy-manual.md#the-du-and-cu--metrics-taps-e2-and-the-ric).
