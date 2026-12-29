# OCUDU 26.10 observability: source facts for the packet trace

Facts the packet-trace exporter (Phase 2 of the tracing plan) depends on,
read from the fork `third_party/ocudu` at branch `mec-cast` = tag
`release_26_10`, commit `e0db566aac6e6376ddd60e83c84f58698fcc4d70`. References are
`path:line` at that commit; a permalink is
`https://github.com/morosev/mec-cast-ocudu/blob/e0db566aac6e6376ddd60e83c84f58698fcc4d70/<path>#L<line>`.
OCUDU is BSD-3-Clause-Open-MPI (`LICENSE`, `README.md`, the SPDX headers),
a permissive licence: its code could be reused in mec-cast with its notice
kept. This note copies none; it names files, identifiers and config keys.

Everything here is read from the source; nothing was confirmed on a running
DU or CU. The live check is Phase 0 item 2. Section 11 lists what stays open.

## 1. Build and version string

- Every build runs the `gen_build_info` target (`lib/support/versioning/CMakeLists.txt:8-9`),
  which executes `cmake/modules/build_info.cmake.in`. That template runs
  `git log -1 --format=%h` and `git rev-parse --abbrev-ref HEAD` in the source tree
  and writes `hashes.h` (`lib/support/versioning/hashes.h.in`). `get_build_hash()`
  (`lib/support/versioning/build_info.cpp`) returns the hash.
- `--version` prints `OCUDU 5G <app> version 26.10.0 (<hash>)`: `apps/du/du.cpp:74`,
  `apps/cu/cu.cpp:87`, `apps/gnb/gnb.cpp:87`, `apps/cu_cp/cu_cp.cpp:71`,
  `apps/cu_up/cu_up.cpp:76`. The version number comes from `cmake/modules/version.cmake`.
- Consequences:
  - A build from the submodule stamps the fork commit with no patch.
  - It needs git at build time and a repository git will read (`safe.directory`).
  - Uncommitted changes never show; a detached HEAD reports branch `HEAD`.
  - `deploy/lab/ocudu/build.sh` refuses unpinned or dirty trees for this reason,
    and checks `--version` after the build.
- Verified with `deploy/lab/ocudu/build.sh`:
  - **lima VM `ran`** (aarch64, Ubuntu clang 18.1.3, 5 jobs, 7 min on an idle VM;
    the first run's 126 min of wall time included the VM being suspended):
    `odu` prints `OCUDU 5G DU version 26.10.0 (e0db566aac)`, `ocu` the same
    with `CU`, and `gnb` with `gNB`; `schedlog` built. ZeroMQ was linked, and
    UHD was not installed. The submodule stayed clean afterwards.
  - **amd64 Ubuntu 24.04 container** with `libuhd-dev`, configure only (`UHD=on`):
    ZeroMQ and UHD were both found. No full x86_64 build has been run yet.
  - **arm64 Ubuntu 24.04 container** with `libuhd-dev` 4.6.0 (2026-12-29, `UHD=on`,
    f557ac43ae, 4 jobs, 6 min): `odu` links `libuhd.so.4.6.0`. With an X300 config and
    no USRP it stops at `Unable to create radio session`.
- `ENABLE_SCHEDTRACE` fetches FlatBuffers v25.12.19 from GitHub at configure
  time (`lib/scheduler/trace/fbs/CMakeLists.txt`), so the first configure needs network access.

## 2. Binaries, and which one writes which pcap

| Binary | Target | Units linked |
|---|---|---|
| `gnb` | `apps/gnb/CMakeLists.txt:42` | CU-CP + CU-UP + flexible O-DU (dynamic split) |
| `odu` | `apps/du/CMakeLists.txt:36` | flexible O-DU, dynamic split; `odu_split_6/7_2/8` are `EXCLUDE_FROM_ALL` variants (`:46-58`) |
| `ocu` | `apps/cu/CMakeLists.txt:6` | CU-CP **and** CU-UP in one process (`:26-27`) |
| `ocucp`, `ocuup` | `apps/cu_cp/CMakeLists.txt:6`, `apps/cu_up/CMakeLists.txt:6` | one each |
| `odu_low` | `apps/du_low/CMakeLists.txt:29` | split-6 DU-low |
| `schedlog` | `apps/examples/schedlog/CMakeLists.txt` | built only with `ENABLE_SCHEDTRACE` (`apps/examples/CMakeLists.txt`) |

Each unit registers its own `pcap.*` options. OCUDU's `add_option`
(`include/ocudu/support/cli11_utils.h:364-401`) **merges options of the same name**:
in a combined binary, one YAML key sets every unit's copy, including the file name.

| Capture (keys under `pcap:`) | Written by | Default file | Source |
|---|---|---|---|
| MAC `mac_enable`, `mac_type` (`udp` default, or `dlt`) | `odu`, `gnb` | `/tmp/du_mac.pcap` | `du_high_config_cli11_schema.cpp:2827-2829`, `du_high_config.h:1524-1528` |
| RLC `rlc_enable`, `rlc_rb_type` | `odu`, `gnb` | `/tmp/du_rlc.pcap` | `:2824-2826` |
| F1AP `f1ap_enable` | `odu` (DU side), `ocu` (CU-CP side); `gnb` only the CU-CP's | `/tmp/du_f1ap.pcap`, `/tmp/cu_f1ap.pcap` | `:2820-2821`; `cu_cp_unit_config_cli11_schema.cpp:63-64` |
| **F1-U** `f1u_enable` | `odu`: GTP-U at the DU's F1-U gateway (`apps/du/du.cpp:355,378`); `ocu`: the CU-UP's (`apps/cu/cu.cpp:418,440`) | `/tmp/du_f1u.pcap`, `/tmp/cu_f1u.pcap` | DU `:2822-2823`; CU-UP `cu_up_unit_config_cli11_schema.cpp:207-209`, name from `o_cu_up_application_unit_impl.cpp:22` |
| N3 `n3_enable` (GTP-U, every user packet) | `ocu`, `gnb` | `/tmp/cu_ngu.pcap` (`gnb_ngu` in `gnb`) | `cu_up_unit_config_cli11_schema.cpp:205-206`, `o_cu_up_application_unit_impl.cpp:21` |
| NGAP `ngap_enable`, XnAP `xnap_enable` | `ocu`, `gnb` | `/tmp/cu_ngap.pcap`, `/tmp/cu_xnap.pcap` | `cu_cp_unit_config_cli11_schema.cpp:59-62` |
| E1AP `e1ap_enable` | `ocu`: traffic through the CU-UP's writer (`apps/cu/cu.cpp:446`); `gnb`: the CU-CP's (`gnb.cpp:406,452`) | `/tmp/cu_e1ap.pcap` | CU-CP `:65-66`, CU-UP `:210-211` |
| E2AP `e2ap_enable`, `e2ap_{du,cu_cp,cu_up}_filename` | each unit with E2 on | `/tmp/du_e2ap.pcap`, `/tmp/cu_cp_e2ap.pcap`, `/tmp/cu_up_e2ap.pcap` | `o_*_e2_config.h:13`, `o_*_e2_config_cli11_schema.cpp:14-15` |

- **`gnb` has no F1-U capture.** F1-U is the in-process `f1u_local_connector`
  (`gnb.cpp:477`), and the DU's F1 pcaps are switched off (`gnb.cpp:407`,
  `du_high_config.h:1533-1537`). F1-U on the wire exists only in the `odu` + `ocu` split.
- In `ocu`, `e1ap_enable` makes both units open `/tmp/cu_e1ap.pcap`. Only the
  CU-UP's writer carries traffic. Set a distinct `e1ap_filename` if the empty
  second writer gets in the way.
- Record timestamps are wall-clock at write time on the pcap backend executor
  (`lib/pcap/pcap_file_writer.cpp:82-85`, deferred in
  `lib/pcap/backend_pcap_writer.cpp:109,124`). They are not slot times.

## 3. The `SCHED` logger level

- **`log.mac_level`** sets both `MAC` and `SCHED`
  (`apps/units/flexible_o_du/o_du_high/du_high/du_high_logger_registrator.h:20-24`).
  The key is defined at `du_high_config_cli11_schema.cpp:105`, and the registrator is
  called from `apps/units/flexible_o_du/o_du_high/o_du_high_unit_logger_registrator.h:28`.
- **`log.all_level`**, when given and not `warning`, becomes the default of every
  `*_level` key not set explicitly, except `lib_level`
  (`apps/helpers/logger/logger_appconfig_cli11_schema.cpp:46-79`).
- The other DU-high keys (`du_high_config_cli11_schema.cpp:105-130`) are `rlc_level`, `f1ap_level`,
  `f1u_level`, `gtpu_level`, `ntn_level`, `du_level`, `hex_max_size`, `broadcast_enabled`
  (→ `log_broadcast_messages`, `du_high_config_translators.cpp:1498`),
  `f1ap_json_enabled` and `high_latency_diagnostics_enabled`.

## 4. The MAC pcap slot field (30 kHz)

- The writer packs `(SFN << 4) | sub_frame_number` into 16 bits under tag `0x04`
  (`lib/pcap/mac_pcap_impl.cpp:105-110`; `lib/pcap/mac_pcap_impl.h:17`). The context has
  no slot field (`include/ocudu/pcap/mac_pcap.h:37-50`).
- The MAC fills it with `subframe_index()`, which is 0..9 (`include/ocudu/ran/slot_point.h:112-113`):
  UL at `lib/mac/mac_ul/pdu_rx_handler.cpp:539`, DL at `lib/mac/mac_dl/mac_cell_pcap_writer.cpp:74,93,112,137`.
- **So the field never overflows, but it cannot carry a 30 kHz slot.** Both slots of
  a subframe get the same value, and the slot within the subframe is lost.
  At 15 kHz (the VM) slot = subframe. Matching the exporter's MAC sub-PDUs to the
  MAC pcap must therefore key on SFN, subframe, RNTI and HARQ id, plus order.
- The UL context always says FDD (`pdu_rx_handler.cpp:531`); DL uses the cell's
  duplex mode (`mac_cell_pcap_writer.cpp:69`).

## 5. Threads: where the executors run

OCUDU code runs on **strands**: sequential task queues over a shared worker pool.
A strand never runs two of its tasks at once, but consecutive tasks may run on
different OS threads. **A per-OS-thread buffer (`thread_local`) is therefore wrong
for an exporter; a per-strand buffer is right.**

- **One worker pool, `main_pool`**, with real-time priority max−2
  (`apps/services/worker_manager/worker_manager.cpp:329-347`).
  - Its default size is the available CPUs minus up to 3 spare (`:268-290`, `:277`);
    `expert_execution.threads.main_pool.nof_threads` overrides it.
  - It has four queues (`:339-345`):
    - `rt_prio_exec`: upper PHY DL and MAC scheduling;
    - `high_prio_exec`: control plane and timers;
    - `medium_prio_exec`: pcap writing and the CU-UP;
    - `low_prio_exec`: data received from other nodes.
- **DU-high** (`worker_manager.cpp:243-265`):
  - **Per cell, one priority strand on `rt_prio_exec`** (`:250`;
    `lib/du/du_high/du_high_executor_mapper.cpp:104-161`). `slot_ind_exec`, `mac_cell_exec`
    and `rlc_lower_exec` are its three priority levels (`:119-133`, type at `:153`). So the slot
    indication, the scheduler, DL TB assembly and the RLC pull of a cell never run concurrently.
  - **Per cell, one UE strand on `medium_prio_exec`** (policy `per_cell`, one strand,
    `worker_manager.cpp:252-256`; `pcell_ue_executor_mapper`, `du_high_executor_mapper.cpp:294-365`).
    Its levels are ctrl, UL and DL (`:211-220`): `mac_ul_pdu_executor` is the UL level (`:343-347`),
    and `f1u_dl_pdu_executor` the DL level (`:335-339`).
  - The F1-U socket reader runs on `low_prio_exec` (`worker_manager.cpp:257`), and DU control
    on `high_prio_exec` (`:259`).
- **CU-UP: one `cu_up_strand` on `medium_prio_exec` for everything except crypto**
  (`lib/cu_up/cu_up_executor_mapper.cpp:169-188`). The per-UE ctrl/UL/DL executors are levels of
  that one strand. The crypto executor is the bare pool, so ciphering and integrity run in
  parallel on any worker. The NG-U, Xn-U and F1-U readers run on `low_prio_exec` (`:195-207`).
- **Background work:**
  - the metrics strand runs on `medium_prio_exec` (`worker_manager.cpp:377-380`);
  - the pcap strands also run on `medium_prio_exec` (`:212`);
  - the schedtrace consumer runs on `low_prio_exec` (`worker_manager.h:93`, passed at `apps/du/du.cpp:309-315`).

## 6. Hook sites

| Hook | Site | Runs on | Data there |
|---|---|---|---|
| MAC slot indication | `lib/mac/mac_dl/mac_cell_processor.cpp:207-218` | the PHY/FAPI caller, which re-dispatches onto the cell's `slot_ind_exec` (`:212`) | `mac_cell_timing_context{sl_tx (slot_point_extended), time_point (system_clock)}` (`include/ocudu/mac/mac_cell_timing_context.h`) |
| Per-slot work | `mac_cell_processor::handle_slot_indication_impl`, `:341-446` | cell strand | scheduler at `:367`; DL assembly at `:410`; DL pcap after the critical path at `:444` |
| Scheduler decisions | `lib/scheduler/cell_scheduler.cpp:165` (`result_logger`) and `:166` (`cell_tracer`, schedtrace), in `cell_scheduler::run_slot` (`:94`) | cell strand | the slot's `sched_result`, and the decision latency |
| Scheduler inputs | `lib/scheduler/cell_event_manager.cpp` | cell strand: other threads queue events through `cell_event_dispatcher` (`:27`); `run_slot` (`:381`) drains them at `cell_scheduler.cpp:122` | see the next table |
| MAC UL demux | `lib/mac/mac_ul/mac_ul_processor.cpp:108-133` forks each PDU onto `mac_ul_pdu_executor(ue)` (`:125`), then `pdu_rx_handler::handle_rx_pdu` (`pdu_rx_handler.cpp:74`) | the cell's UE strand, UL level | pcap `:78`; sub-PDU unpack `:85`; `handle_sdu` (`:159-181`) has the LCID (`:169`), length (`:177`) and payload (`:180`, handed to RLC by `on_new_sdu`); the BSR, C-RNTI and PHR CEs are at `:245-291` |
| MAC DL TB assembly | `mac_cell_processor::assemble_dl_data_request` (`:510`); new TX at `:533` → `dl_sch_pdu_assembler::assemble_newtx_pdu` (`lib/mac/mac_dl/dl_sch_pdu_assembler.cpp:307`); retx at `:543` re-sends the stored TB | cell strand | per logical channel (`:330-335`): `assemble_sdus` (`:352`) has RLC write its PDU in place (`on_new_tx_sdu`, `:383`). The LCID is `sched_lch.lcid` and the length is the return value. CEs are at `assemble_ce` (`:434`); the payload is in the TB buffer |
| PDCP TX (DL) | `lib/pdcp/pdcp_entity_tx.cpp`: `handle_sdu` `:209` assigns COUNT; crypto off-load at `:364` (`apply_security` `:719`); back at `:775` to `apply_reordering` `:372` → `write_data_pdu_to_lower_layers` `:431` | the CU-UP strand, except `apply_security` (pool, parallel) | SDU at `:209`, PDU in COUNT order at `:431` |
| PDCP RX (UL) | `lib/pdcp/pdcp_entity_rx.cpp`: `handle_pdu` `:192` → `handle_data_pdu` `:300` (arrival time); crypto off-load at `:375` (`apply_security` `:383`); back at `:444` to `apply_reordering` `:456` → `deliver_sdu` `:567` (`upper_dn.on_new_sdu`, `:579`) | same | PDU at `:300`; SDU in order at `:579`; the reordering delay is recorded at `:896` |
| DU bearer setup | `odu::create_drb` (`lib/du/du_high/du_manager/du_ue/du_bearer.cpp:115-172`), called from `procedures/ue_configuration_procedure.cpp:180,217` | DU control (UE ctrl level) | DRB id and LCID; DL F1-U TEID allocated at `:125`; UL tunnel from the CU-UP at `:140`; F1-U gateway bearer at `:142-150`; DL tunnel info returned to F1AP at `:163-164` |
| CU-UP bearer setup | `pdu_session_manager_impl::setup_pdu_session` (`lib/cu_up/pdu_session_manager_impl.cpp:58`) and `handle_drb_to_setup_item` (`:201`) | the CU-UP strand | N3 local TEID at `:77`; UPF tunnel logged at `:89-93`; N3 demux entry at `:136`; F1-U UL TEID at `:357-362`, stored at `:396`; DU DL TEID attached on modification at `:530-546` |

Scheduler inputs (all in `lib/scheduler/cell_event_manager.cpp`):

| Event | Queued by | Logged (`ev_logger.enqueue`) | In schedtrace |
|---|---|---|---|
| CRC | `handle_crc_indication` `:435` | `handle_ue_crc` (`:456`): `:483`, `:500` | no |
| BSR | `handle_ul_bsr_indication` `:591` | `:599` | no |
| PHR | `handle_ul_phr_indication` `:605` | `:613` | no |
| SR | `handle_uci_indication` `:732` | `handle_uci_pdu` (`:748`): `:779`; UCI timeout (`:876`): `:901` | yes |
| HARQ-ACK | same | `handle_harq_ind` (`:815`): `:850` | yes |
| CSI | same | `handle_csi` (`:865`): `:873` | yes |

The event structs are in `lib/scheduler/logging/scheduler_event_logger.h`; the
CRC event, for example, is at `:55-64`.

- **`SLOT_CLOCK` needs no real-time hook.** The MAC keeps a lock-free
  slot↔`system_clock` mapper, one 64-bit atomic updated once per subframe
  (`lib/mac/mac_dl/mac_subframe_time_mapper_impl.h:15-86`). Any thread can read it
  through `mac_subframe_time_mapper` (`include/ocudu/mac/mac_subframe_time_mapper.h:37-59`,
  exposed by `du_high::get_subframe_time_mapper()`, `include/ocudu/du/du_high/du_high.h:63`).
  The exporter's sender thread can poll it.
- **What that time means:** in the SDR (split 8) lower PHY it is
  `system_clock::now()` plus the TTI advance, taken when DL baseband processing
  crosses the slot boundary (`lib/phy/lower/processors/downlink/downlink_processor_baseband_impl.cpp:131-134`).
  It is not the radio's sample timestamp. It is host-clock time with processing
  jitter and a constant lead over the air (Phase 4: slot↔air-time alignment).

## 7. Emitting records from those threads

What OCUDU already has:

- **Queue policies** (`include/ocudu/adt/detail/concurrent_queue_params.h:23-30`):
  `lockfree_spsc`, `lockfree_mpmc`, `locking_mpmc`, `locking_mpsc`,
  `moodycamel_lockfree_mpmc` and `moodycamel_lockfree_bounded_mpmc`. The wait policies are at `:37`.
- **schedtrace, the closest model** (`lib/scheduler/trace/`). It is already on in mec-cast's build (`ENABLE_SCHEDTRACE`).
  - **Queue.** There is one `cell_event_channel` per cell (`cell_event_channel.h:23-130`). It is a
    `lockfree_spsc` queue of pooled FlatBuffer builders (`:27`), whose producer is the cell strand.
  - **Producer.** The producer builds each event in place, and `commit()` try-pushes it (`:66-81`).
    When the queue is full, the event is dropped and its builder reused, so the producer never blocks.
    Only the cell-stop event retries (`:86-88`).
  - **Annotation.** The slot hook is marked `OCUDU_RTSAN_NONBLOCKING` (`lib/scheduler/logging/cell_event_tracer.h:45`).
    That is `[[clang::nonblocking]]` under Clang's real-time sanitizer (`include/ocudu/support/rtsan.h:18`),
    switched on with `-DENABLE_RTSAN=ON` (`CMakeLists.txt:61`).
  - **Consumer.** A timer on the low-priority pool drains each channel every `flush_period_ms`
    (`event_trace_writer_registry.cpp:47-57`). It writes size-prefixed buffers to
    `<path>/schedtrace_cell<N>.bin` (`scheduler_event_tracer.cpp:20-35`).
  - **Queue size** is period_ms × slots per ms × 2 + 64 events (`event_trace_writer_registry.cpp:18-25`):
    264 at 30 kHz with the default 50 ms.
  - **Keys** are `trace.schedtrace.enabled` (default false), `path` (`/tmp`) and
    `flush_period_ms` (50) (`du_high_config_cli11_schema.cpp:141-156`, `du_high_config.h:70-76`),
    all `odu`/`gnb` only.
  - **Coverage.** It records each slot's full decision (`fbs/slot_decision.fbs:279-293`: PDCCHs, UE
    PDSCHs and PUSCHs, PUCCHs, SSB, CSI-RS, PRACH, SRS and failed attempts). It also records RACH,
    HARQ-ACK, SR and CSI as inputs (`fbs/slot_input.fbs:105-110`), with a µs wall-clock timestamp
    per event (`fbs/cell_event.fbs:17-21`).
  - **It lacks** CRC, BSR, PHR and DL buffer state, and everything outside the scheduler.
- **ocudulog** queues log entries in a bounded MPMC queue (`include/ocudu/ocudulog/detail/support/work_queue.h:17-20`,
  rigtorp) drained by one backend thread (`lib/ocudulog/backend_worker.h:19`). Formatting is deferred
  to that thread, but each entry still captures its format arguments, which is too heavy per packet.
- **pcap** copies each PDU and defers it onto a pcap strand on `medium_prio_exec`. It drops the PDU
  with a warning when the strand's queue is full (`lib/pcap/backend_pcap_writer.cpp:100-128`).

**Recommendation: schedtrace's pattern, with mec-cast's record format.**

1. **One fixed-capacity `lockfree_spsc` ring per producing strand**, holding
   fixed-size records that are encoded in place: no heap allocation and no formatting on the
   producer. The rings, and the hooks that feed them:
   - DU, per cell, cell strand: the slot clock, the scheduler result, the events and the DL assembly;
   - DU, per cell, UE strand: the UL demux;
   - CU-UP, the strand: PDCP after reordering (`:431`, `:579`);
   - control strands: bearer setup, rare enough for one `lockfree_mpmc` queue.

   Never hook `apply_security`: it runs in parallel.
2. **On the hot path: try-push, a drop counter, and never block or retry.** Mark the push path
   `OCUDU_RTSAN_NONBLOCKING`, and run one lab build with `ENABLE_RTSAN` to prove it.
3. **One consumer off the real-time queue.** Either a periodic task on `low_prio_exec`, as
   schedtrace does, or a dedicated non-RT thread. It drains every ring and sends the
   records (UDP or file), with the drop counters as records of their own.
4. **Payload: copy a bounded snap of the first bytes, not the whole TB or SDU.** Recover
   the slot time from the subframe time mapper on the consumer side, rather than
   reading clocks on the cell strand.
5. **Schedtrace itself** could carry the scheduler part: enable it and decode it with
   `schedlog`. Its FlatBuffers schema is OCUDU's, though, so mec-cast would not own that
   format. Whether to add CRC/BSR/PHR there or in the mec-cast ring is a Phase 2 decision.

## 8. Config keys: which belong to `odu`, which to `ocu`

A key is accepted only by the binary whose units register it. Keys of the same name inside one
binary are merged (§2), so in `ocu` one key can set both CU-CP and CU-UP.

| Concern | `odu` | `ocu` | Source |
|---|---|---|---|
| Metric layers (`metrics.layers.*`) | `enable_sched`, `enable_sched_ue`, `enable_mac`, `enable_rlc`, `enable_du_proc` (DU-high); `enable_du_low`; `enable_ru` | CU-CP: `enable_ngap`, `enable_rrc`, `enable_pdcp` (parsed but has no effect in 26.10); CU-UP: `enable_pdcp`, `enable_nrup_cu`, `enable_e1ap`, `skip_cu_up_executor`. The two `enable_pdcp` keys merge | `du_high_config_cli11_schema.cpp:2882-2907`; `du_low_config_cli11_schema.cpp:408-413`; `ru_sdr_config_cli11_schema.cpp:255-256`; `cu_cp_unit_config_cli11_schema.cpp:1071-1090`; `cu_up_unit_config_cli11_schema.cpp:214-238` |
| Both binaries | `enable_executor`, `enable_app_usage` (registered by the resource-usage and buffer-pool services, so merged) | same | `executor_metrics_config_cli11_schema.cpp:17-28`; `app_resource_usage_config_cli11_schema.cpp:14-27`; `buffer_pool_appconfig_cli11_schema.cpp:24-25` |
| Periods (`metrics.periodicity.*`, ms) | `du_report_period` (1000) | `cu_cp_report_period` (1000), `cu_up_report_period` (1000) | `du_high_config.h:1504`, `cu_cp_unit_config.h:509`, `cu_up_unit_config.h:32` |
| Both | `executors_report_period`, `app_usage_report_period` (1000) | same | `apps/services/metrics/metrics_appconfig.h:13` |
| Outputs (`metrics.*`) | `enable_json`, `enable_log`, `enable_verbose`; `autostart_stdout_metrics` (odu only) | `enable_json`, `enable_log`, `enable_verbose` | `apps/helpers/metrics/metrics_config_cli11_schema.cpp`; `apps/du/du_appconfig_cli11_schema.cpp:22-27` |
| `remote_control.*` | `enabled` (false), `bind_addr` (127.0.0.1), `port` (**8001**) | same keys, **same default port** | `remote_control_appconfig.h:14-17`; `du_appconfig_cli11_schema.cpp:112`, `cu_appconfig_cli11_schema.cpp:54` |
| `e2.*` | `enable_du_e2` | `enable_cu_cp_e2`, `enable_cu_up_e2` (two E2 nodes, two SCTP associations) | `o_du_high_e2_config_cli11_schema.cpp:25`, `o_cu_cp_e2_config_cli11_schema.cpp:25`, `o_cu_up_e2_config_cli11_schema.cpp:21` |
| `e2.*`, shared (merged in `ocu`) | `addrs` (127.0.0.1), `port` (36421), `bind_addrs` (127.0.0.1), `e2sm_kpm_enabled`, `e2sm_rc_enabled`, `e2sm_ccc_enabled` | same | `apps/helpers/e2/e2_cli11_schema.cpp:17-36`, `e2_appconfig.h:17-31` |
| `pcap.*` | `mac_*`, `rlc_*`, `f1ap_*` (DU), `f1u_*` (DU), `e2ap_enable`, `e2ap_du_filename` | `ngap_*`, `xnap_*`, `f1ap_*` (CU-CP), `e1ap_*` (both units), `n3_*`, `f1u_*` (CU-UP), `e2ap_enable`, `e2ap_cu_cp_filename`, `e2ap_cu_up_filename` | §2 |
| `log.*`, both | `filename` (`/tmp/du.log`), `all_level`, `lib_level`, `hex_max_size` | `filename` (`/tmp/cu.log`), same | `apps/du/du_appconfig.h:59`, `apps/cu/cu_appconfig.h:45`, `logger_appconfig_cli11_schema.cpp:24-42` |
| `log.*` levels | `mac_level` (MAC and SCHED), `rlc_level`, `f1ap_level`, `f1u_level`, `gtpu_level`, `du_level`, `ntn_level`; `phy_level`, `hal_level` (DU-low); `radio_level`, `phy_level` (RU) | CU-CP: `pdcp_level`, `rrc_level`, `ngap_level`, `xnap_level`, `nrppa_level`, `e1ap_level`, `f1ap_level`, `cu_level`, `sec_level`; CU-UP: `pdcp_level`, `sdap_level`, `gtpu_level`, `e1ap_level`, `f1u_level`, `cu_level`, `sec_level`, `rohc_level` (the same names merge) | `du_high_config_cli11_schema.cpp:105-130`; `du_low_config_cli11_schema.cpp:17-18`; `ru_sdr_config_cli11_schema.cpp:167-168`; `cu_cp_unit_config_cli11_schema.cpp:33-52`; `cu_up_unit_config_cli11_schema.cpp:183-190` |
| Slices the core is told about | — | `cu_cp.amf.supported_tracking_areas[].plmn_list[].tai_slice_support_list[]` {`sst`, `sd`} | `cu_cp_unit_config_cli11_schema.cpp:70-90,110,145-150` |
| Scheduler slices (what RC rewrites) | `cell_cfg.slicing[]` {`sst`, `sd`, `sched_cfg` {`min_prb_policy_ratio`, `max_prb_policy_ratio`, `ded_prb_policy_ratio`, `priority`}}, or per cell `cells[].slicing` | — | `du_high_config_cli11_schema.cpp:2365-2405,2731` |
| Cell, radio, PLMN/TAC broadcast | `cell_cfg.*`, `ru_sdr.*`, `gnb_id`, `gnb_id_bit_length`, `gnb_du_id` | `cu_cp.*` (incl. `amf`, `inactivity_timer`), `cu_up.*`, `gnb_id`, `gnb_id_bit_length` | `du_high_config_cli11_schema.cpp:3004-3010`; `cu_cp_unit_config_cli11_schema.cpp:786,842,1094-1097` |
| schedtrace | `trace.schedtrace.*`, `trace.layers.du_high_enable` | `trace.layers.cu_up_enable` | `du_high_config_cli11_schema.cpp:133-156`; `cu_up_unit_config_cli11_schema.cpp:240-245` |

E2 service models are split by node, so KPM metrics must be subscribed from the node that owns them:

- **DU node:**
  - KPM: `CQI`, `RSRP`, `RSRQ`, `RRU.PrbAvail/Used/Tot{Dl,Ul}`, `DRB.UEThpDl/Ul`,
    `DRB.RlcSduTransmittedVolumeDL/UL`, `DRB.RlcPacketDropRateDl`, `DRB.RlcSduDelayDl`,
    `DRB.AirIfDelayUl`, `DRB.RlcDelayUl` and `RACH.PreambleDedCell`
    (`lib/e2/e2sm/e2sm_kpm/e2sm_kpm_du_meas_provider_impl.cpp:15-87`).
  - **RC control, including the slice PRB quota** (`lib/e2/common/e2_du_factory.cpp:52-70`).
    It matches the policy's PLMN/SST/SD against `cell_cfg.slicing`.
- **CU-CP node:** the `RRC.*` and `UECNTX.*` counters (`e2sm_kpm_cu_meas_provider_impl.cpp:15-50`).
- **CU-UP node:** `DRB.PdcpReordDelayUl` and `DRB.PacketSuccessRateUlgNBUu`,
  **at E2-node level only, not per UE** (`:218-228`; the levels enum is `include/ocudu/e2/e2sm/e2sm_kpm.h:13-15`).
  So a UE-level (style 2) subscription to it is refused by every node.

## 9. Minimal F1 / ZMQ settings for `ocu` + `odu` on one host

**The F1 defaults already pair up, so neither file needs an F1 key on one host.**

| | `odu` default | `ocu` default | Source |
|---|---|---|---|
| F1-C | connects to `f1ap.addrs` 127.0.10.1, binds `f1ap.bind_addrs` 127.0.10.2 | CU-CP listens on `cu_cp.f1ap.bind_addrs` 127.0.10.1 | `apps/du/du_appconfig.h:25-35`; `apps/cu/cu_appconfig.h:24-31` |
| F1-U | `f1u.socket[0].bind_addr` 127.0.10.2 when no socket is listed | `cu_up.f1u.socket[0].bind_addr` 127.0.10.1 when none is listed | `apps/du/du_appconfig_cli11_schema.cpp:124-131`; `apps/cu/cu.cpp:183-187`, `apps/helpers/f1u/f1u_appconfig.h:17` |
| F1-U ports | `f1u.bind_port`/`peer_port` 2152 | `cu_up.f1u.bind_port`/`peer_port` 2152 | `f1u_appconfig.h:29-31`, `f1u_cli11_schema.cpp:28-41` |

- On Linux all of 127.0.0.0/8 is on `lo`, so 127.0.10.1 and .2 work without setup.
  The two GTP-U sockets share port 2152 but bind different addresses.
- The peers learn each other's F1-U tunnel (address and TEID) from F1AP and E1AP
  (§6, bearer setup), so no F1-U peer address is configured.
- E1 inside `ocu` is an in-process connector (`apps/cu/cu.cpp:446`) and needs no keys.

What must still be set or kept consistent:

1. **Split the `gnb` file by owner (§8).**
   - `ocu`: `cu_cp` (with `amf`, its `supported_tracking_areas` and the slice list) and `cu_up`.
   - `odu`: `ru_sdr`, `cell_cfg` (with `slicing`), `f1ap` and `f1u`.
   - Both: `log`, `pcap`, `metrics`, `e2` and `remote_control`, with the per-binary keys above.
2. **ZMQ stays in `odu` unchanged**: the `ru_sdr` block of the local testbed (`device_driver: zmq`, the
   `tx_port`/`rx_port` pair to srsUE, `base_srate` = `srate`, gains 0). Nothing about the radio moves to `ocu`.
3. **N3 binds to `cu_cp.amf.bind_addrs[0]`** unless `cu_up.ngu.socket` is set (`apps/cu/cu.cpp:176-182`).
   With the testbed's AMF bind (10.53.1.1), N3 lands on the Docker bridge, as it does in `gnb`.
   `cu_up.plmn_list` defaults to the PLMNs of the supported TAs (`:188-199`).
4. **gNB id:** `gnb_id`/`gnb_id_bit_length` must agree (both default 411/22:
   `cu_cp_unit_config.h:519`, `du_high_config.h:1689`).
   - The CU-CP rejects F1 Setup if the cell's NCI does not carry its gNB-ID
     (`lib/cu_cp/du_processor/du_configuration_manager.cpp:567-576`).
   - It also rejects it if `cell_cfg.plmn` is not among its supported PLMNs (`:578-581`).
   - A cell without a TAC is refused as well (`:16-29`).
5. **`remote_control.port`:** both binaries default to 127.0.0.1:8001, so on one host give
   them different ports, or different bind addresses.
6. **E2 on both sides**, if the RIC is used:
   - `odu`: `e2.enable_du_e2` (KPM throughput and RC slice control live there);
   - `ocu`: `e2.enable_cu_cp_e2` and/or `e2.enable_cu_up_e2`. Each is its own E2 node towards the same RIC.
7. **Start order:** start `ocu` first. Otherwise set `f1ap.retry_connection: true` in `odu`:
   by default the DU exits when F1-C setup fails (`du_appconfig.h:30-34`).

## 10. remote_control JSON: the layers mec-cast does not read yet

**Transport.** The remote control is a WebSocket server (`apps/services/remote_control/remote_server.cpp`).
- Commands are `{"cmd": ...}` objects; `metrics_subscribe` and `metrics_unsubscribe` exist only with
  `metrics.enable_json: true` (`:95-160`).
- Every metrics message is one JSON text frame pushed to all subscribers (`:241-252`).
- Every message carries `"timestamp"`. Each layer below is its own message, once per period of its
  binary (§8).

**Already read by mec-cast:** `du.du_high.mac.dl[]`, `cells[]` (scheduler) and `rlc_metrics`
(`apps/helpers/metrics/json_generators/o_du_high.cpp:14-26`, `du_high/scheduler.cpp:152-153`,
`du_high/rlc.cpp:67-68`; sent by `du_metrics_consumers.cpp:29-40`).

| Layer | Binary, enabling keys | Message | Writer |
|---|---|---|---|
| DU `du_proc` | `odu`, `enable_du_proc` | **none: log only** | `du_procedure_metrics_consumers.cpp:10-25` (log consumer); the JSON consumer never sends it (`du_metrics_consumers.cpp:29-40`) |
| `du_low` (upper PHY) | `odu`, `enable_du_low` | `{"du_low": {"dl": {...}, "ul": {...}}}`: one aggregate, no PCI | `json_generators/o_du_low.cpp:299-306`; dl blocks `:101-135`, ul `:248-285`; sent by `o_du_low_metrics_consumers.cpp:19-21` |
| `ru`, SDR (ZMQ/UHD) | `odu`, `enable_ru` | **none: stdout and log only** | `ru_metrics_consumers.cpp:28-33` handles only `ofh::metrics`; SDR is printed at `flexible_o_du_metrics_consumers.cpp:35-63` |
| `ru`, Open Fronthaul | `odu` (split 7.2), `enable_ru` | `{"ru": {"ofh": {"timing_stats": {...}, "cells": [...]}}}` | `json_generators/ru/ofh.cpp:199-215` |
| Executors | both, `enable_executor` | `{"executor_metrics": {name, nof_executes, nof_defers, enqueue_avg, enqueue_max, task_avg, task_max, cpu_load, nof_vol_ctxt_switch, nof_invol_ctxt_switch}}`, one message per executor; the times are in µs | `json_generators/executors.cpp:15-37` |
| App usage | both, `enable_app_usage` | `{"app_resource_usage": {cpu_usage_percent, mem_total_mb, mem_usage_percent, power_consumption_watts}}` | `json_generators/resource_usage.cpp:18-37` |
| Buffer pool | both, `enable_app_usage` (same key) | `{"buffer_pool": {"central_cache_size": n}}` | `apps/services/buffer_pool/metrics/buffer_pool_metrics_consumer.h:48-54` |
| CU-UP `pdcp` | `ocu`, CU-UP `enable_pdcp` | `{"cu-up": {"pdcp": {"dl": {...}, "ul": {...}}}}`: each side has average/min/max_latency_us, average_throughput_mbps and cpu_usage_percent, **summed over every bearer: no per-UE or per-DRB breakdown** | `json_generators/cu_up/pdcp.cpp:15-75`; sent on a timer by `cu_up_pdcp_metrics_consumers.cpp:100-117` |
| CU-UP `nrup` | `ocu`, `enable_nrup_cu` | `{"cu-up": {"nrup": {"dl": null, "ul": null}}}`: **the generators are empty TODOs in 26.10** | `json_generators/cu_up/f1u.cpp:12-41` |
| CU-UP `e1ap` | `ocu`, `enable_e1ap` | **none**: logged only, and only with `metrics.enable_log` | `cu_up_unit_config_translators.cpp:14,48-53` |
| CU-CP `ngap`, `rrc` | `ocu`, `enable_ngap`, `enable_rrc` | `{"cu-cp": {"id": "srs-cu-cp", "ngaps": {"ngap": [...], ...}, "rrcs": {"du": [...], ...}}}` | `json_generators/cu_cp/cu_cp_json_helper.cpp:135-150`; ngap entries `:61-77`, per-DU rrc entries `:90-130` |
| CU-CP `pdcp` | `ocu`, CU-CP `enable_pdcp` | **none**: the flag reaches no consumer | the only users are the schema and the YAML writer (`cu_cp_unit_config_yaml_writer.cpp:444`) |

Quirks seen in the writers:

- **CU-CP `pdu_session_management`.** Each `ngap[]` entry keeps only the **last** S-NSSAI: the
  loop overwrites the same keys (`cu_cp_json_helper.cpp:40-47`).
- **CU-CP id.** The id string is the fixed `"srs-cu-cp"` (`:145`).
- **`mem_total_mb`** is the process's memory use, converted from bytes (`resource_usage.cpp:21`).
  It is not the host's total memory.

## 11. Not settled, and why

- **Seen live only over ZMQ.** §12 is the VM, with srsUE. The lab's USRP, a COTS modem and an
  F1 between two hosts have not run.
- **x86_64.** Only `--configure-only` ran there, in a container. The first full x86_64 build will
  be the lab's.
- **Executor choice for bearer setup.** The CU-UP's E1AP procedures run on the CU-UP
  strand (§5), and the DU's run on the UE ctrl level. Which of the DU's control strands
  executes `create_drb` was not traced past `ue_configuration_procedure.cpp`. It does not
  change the recommendation in §7: these are rare events for an MPMC queue.
- **Slot time.** How far the mapper's time leads the air is not settled from the
  source; it belongs to Phase 4.

## 12. Seen live (December 2026)

The fork (`e0db566aac`) in the lima VM, srsUE over ZMQ, every source in §2, §3 and §10
switched on, then iperf3 UDP at 10 Mbit/s each way. Run once as the single `gnb` and once as
`ocu` + `odu` split with the configs of `deploy/local-5g/` (§9's defaults, unchanged). The
captures stay in the VM (`~/captures/2026-12-19-*`); the trimmed JSON is the collector's
fixtures `srsran_26.10.0.lab.jsonl` (DU) and `srsran_26.10.0.cu.lab.jsonl` (CU).

- **Every key of §8 was accepted, and every layer of §10 behaved as read:** the DU's `du`,
  `cells`, `rlc_metrics` and `du_low`, the CU's `cu-up` (PDCP only) and `cu-cp`, both binaries'
  `executor_metrics`, `app_resource_usage` and `buffer_pool`. `du_proc`, `ru` (SDR), E1AP and
  NR-U sent no JSON. At a 100 ms period, about 10 DU reports a second arrived.
- **The split needs no F1 keys** (§9): `ocu` printed `F1-C: Listening … 127.0.10.1, port
  38472`, and `odu` `F1-C: Connection to CU-CP on 127.0.10.1:38472 completed`. Throughput
  matched the single `gnb`.
- **pcaps.** All link type 252 (exported PDU). In the split, `du_f1u.pcap` and `cu_f1u.pcap`
  held the same number of records (36 564), and N3 32 628, for 40 s of traffic.
  - The F1-U and N3 records carry the bare GTP-U PDU: a dissector-name tag `gtp`, no
    address or port tags, no direction. Stamps are microseconds, taken when the pcap
    writer takes the PDU.
  - The DU's and the CU's F1-U records hold the same bytes with different stamps, so the
    pcaps alone already time F1-U.
  - **The PDCP SN on F1-U is 18 bits** (OCUDU's default `qos[].pdcp.{tx,rx}.sn`), with no
    MAC-I on the DRB and no ciphering: every N3 packet's inner IP packet was found in the
    CU's F1-U pcap by its fingerprint, 32 628 of 32 628. 3 936 F1-U records carry only a
    DL Data Delivery Status.
- **Packet taps through a whole run.** `pkt-tap` on `tun_srsue`, on `lo` (F1-U) and on
  the core's bridge (N3, N6), under the admin, for a 35 s robotics run (5000 points at
  10 Hz, Zenoh/TCP): 99.5 % of the uplink packets and all the downlink ones were found at
  all four points. Medians, uplink and downlink:
  - F1-U, 3.5 µs and 3.5 µs;
  - the CU-UP, 51 µs and 46 µs;
  - the core from N3 to N6, 28 µs and 21 µs;
  - the air with the DU, over ZMQ, 182 ms (a saturated uplink) and 8.4 ms.
- **`timestamp`** is an ISO 8601 string in UTC without a zone suffix, at millisecond
  resolution, not a number.
- **EVM** is a plain ratio: the RMS error against a unit-power constellation
  (`lib/phy/upper/channel_modulation/evm_calculator_generic_impl.cpp`). **BLER** is a ratio
  too. The CU-CP's RRC resume counters arrive as plain counts.
- **The first CU-UP PDCP report after start can be garbage** (`ul.average_throughput_mbps`
  343 597, latency 2e-8 µs) in the single `gnb`. It did not recur in the split.
- **Scheduler log** (`log.mac_level: debug`): per slot, `Slot decisions` with each grant's
  HARQ id, PRB range, symbols, TBS, rv, `nrtx`, OLLA offset and k1/k2, and the UL DCI line
  carries the **PUSCH MCS** too. Separately: HARQ-ACK, CSI, `Failed to allocate PUSCH. Cause:
  No space`. About 1.8 MB/s of log with everything at info and MAC at debug.
- **PHY log at info** has one line per PUSCH: CRC, LDPC iterations, SINR and decode time.
- **schedtrace** decodes with `schedlog` (83 000 lines from 50 s). `schedlog` stamps each
  line with its own decode time and prints `pci=0` for the cell the log calls `pci=1`: join
  on slot numbers, not on its printed times.
- **The event tracer** writes Chrome-trace spans per executor (`slot_ind_exec`,
  `ue_ul_exec`, `cu_up_ue_ul_exec`…) with `"pid": {}`, which some viewers reject.
- **Capacity on this testbed:** downlink 10 Mbit/s without loss; uplink about 6 Mbit/s,
  PUSCH at QPSK and an SINR near 0 dB with srsUE's ZMQ gains.
- **The mec-cast trace exporter** (the fork's `lib/mec_cast_trace`, v1 records of
  [ran/trace/format.md](../../ran/trace/format.md)), on in `odu` and `ocu`, for 25 s of
  pings across the link (400 of 1 200 bytes at 25 a second):
  - nothing was dropped: no ring drops, no datagram gaps, and every datagram decoded
    under `records.py`'s strict rules (DU 3 660 datagrams and 18 705 records, CU 434
    and 929);
  - each of the 402 uplink and 402 downlink PDCP SDUs carried the fingerprint of the
    packet on the UE's tun interface;
  - each UL `MAC_SDU` (1 569) met its `UL_GRANT`, each DL one (1 194) its `DL_GRANT`,
    and each `UL_GRANT` (1 971) its `CRC`, on cell, RNTI, HARQ process and slot;
  - a `MAC_SDU`'s 16-byte snap holds the RLC AM header (18-bit SN), the PDCP header and
    the start of the IP header;
  - the CU-UP held an SDU for a median of 5 µs uplink and 3.5 µs downlink;
  - `SLOT_CLOCK` came every 10.3 ms (9.7 to 11.2): ZMQ's slots run slower than real time;
  - OCUDU sends a BSR in almost every PUSCH (6 685 records), and its BSR indication has
    no slot;
  - the bearer records, sent at attach before anyone listened, are now repeated every
    second.
- **Through ran-collector** (the `trace.rtr` of a 30 s robotics run, 5 000-point clouds at
  10 Hz over DDS/UDP, uplink saturated): DU 3 818 datagrams and 94 636 records, CU 3 746
  and 13 543, with no datagram lost, no queue drop and none malformed. Every packet on the
  UE's tun interface downlink (4 527) had its `PDCP_DL`; uplink 8 749 of 8 910 had their
  `PDCP_UL`. The other 161 were all sent in the run's last 0.5 s and were still queued
  for the saturated uplink (p95 0.47 s from the UE to the CU-UP) when the run stopped.
- **The DU's PDU rows** (ran-collector's `pdus.csv`, from the same run's trace): 8 902
  uplink PDCP PDUs, 8 900 complete, and 4 605 downlink. Of the complete ones, 8 889 and
  4 599 matched a CU-UP record on PDCP SN and length. A 1 400-byte DDS packet took two to
  four TBs uplink (three for 75 %); 1.4 % of PDUs needed a HARQ retransmission. Uplink, for 8 749 packets
  followed from the UE's tun: queueing in the UE before its first grant p50 101 ms
  (p95 462); grant to the last segment demultiplexed p50 5.4 ms; DU to the CU-UP's PDCP
  50 µs; PDCP delivery 0. Downlink, PDCP to the DU's first TB 0.7 ms and the TB to its
  HARQ-ACK 8.2 ms. For 55 uplink packets the first grant came before the packet reached
  the UE's tun: the UE filled a TB granted earlier.
- **Joined per frame** (trace-join, a DDS run of 5 000 points at 5 Hz): every frame's 44
  IP fragments mapped to its RTPS sample. Of 149 frames, 145 were followed from the UE tap
  to N6. From the first packet at the UE to the last at N6 took p50 173.88 ms, against the
  edge's own `network_ns` of 174.35 ms for the same frames; a frame needed 185 TBs (p50).
