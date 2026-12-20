"""The workflow diagnostics: what is wrong, and what to do about it."""

from __future__ import annotations

from mec_cast_admin.protocol import HelloPayload, NodeState, NodeType, Peer, StatusPayload
from mec_cast_admin.registry import Registry
from mec_cast_admin.state import RunState
from mec_cast_admin.store import Run
from mec_cast_admin.workflow import diagnose


def make_run(state: RunState = RunState.RUNNING) -> Run:
    run = Run(run_id="0190d1f2-0000-7000-8000-000000000000", seq=1)
    run.state = state
    return run


def join(registry: Registry, node_type: NodeType, host: str, **status) -> None:
    """Connect a node and give it a status in one step."""
    node = f"{node_type}-{host}-0"
    registry.on_hello(HelloPayload(node_type=node_type, node_id=node, host=host))
    registry.on_status(
        node,
        StatusPayload(
            node_type=node_type,
            state=status.pop("state", NodeState.RUNNING),
            run_id=status.pop("run_id", "0190d1f2-0000-7000-8000-000000000000"),
            **status,
        ),
    )


def codes(registry: Registry, run: Run | None, **kwargs) -> set[str]:
    return {f.code for f in diagnose(registry, run, **kwargs)}


class TestMissingRoles:
    def test_a_run_with_no_edge_says_so(self):
        registry = Registry()
        join(registry, NodeType.CLIENT, "ue01", streaming=True)
        assert "WF_EDGE_ABSENT" in codes(registry, make_run())

    def test_a_run_with_no_client_says_so(self):
        registry = Registry()
        join(registry, NodeType.EDGE, "mec01", subscribed=True)
        assert "WF_CLIENT_ABSENT" in codes(registry, make_run())

    def test_a_missing_du_or_cu_is_a_warning_not_an_error(self):
        registry = Registry()
        join(registry, NodeType.CLIENT, "ue01", streaming=True)
        join(registry, NodeType.EDGE, "mec01", subscribed=True)
        found = {f.code: f for f in diagnose(registry, make_run())}
        for code in ("WF_DU_ABSENT", "WF_CU_ABSENT"):
            assert code in found and found[code].severity == "warn", code

    def test_nothing_is_reported_when_no_run_is_active(self):
        # An idle platform with no nodes is not a fault.
        assert codes(Registry(), make_run(RunState.DRAFT)) == set()


class TestSilentFailures:
    def test_a_qos_mismatch_is_detected(self):
        # The failure the node docstrings call out: publisher best_effort and
        # subscriber reliable deliver nothing, with no error anywhere.
        registry = Registry()
        join(
            registry, NodeType.CLIENT, "ue01", streaming=True, params={"reliability": "best_effort"}
        )
        join(
            registry,
            NodeType.EDGE,
            "mec01",
            subscribed=True,
            params={"reliability": "reliable"},
            peers=[Peer(peer_id="/mec_cast_lidar_client")],
        )
        found = [f for f in diagnose(registry, make_run()) if f.code == "WF_QOS_MISMATCH"]
        assert found
        assert "best_effort" in found[0].message and "reliable" in found[0].message

    def test_matching_qos_is_not_reported(self):
        registry = Registry()
        join(registry, NodeType.CLIENT, "ue01", streaming=True, params={"reliability": "reliable"})
        join(
            registry,
            NodeType.EDGE,
            "mec01",
            subscribed=True,
            params={"reliability": "reliable"},
            peers=[Peer(peer_id="/mec_cast_lidar_client")],
        )
        assert "WF_QOS_MISMATCH" not in codes(registry, make_run())

    def test_a_publisher_with_no_subscriber_is_only_reported_after_the_grace(self):
        registry = Registry()
        join(registry, NodeType.CLIENT, "ue01", streaming=True)
        join(registry, NodeType.EDGE, "mec01", subscribed=True, peers=[])
        # It has only just started streaming: innocent.
        assert "WF_NO_PEER" not in codes(registry, make_run())

        client = registry.get("client-ue01-0")
        client.streaming_since -= 30.0  # now it has been streaming a while
        assert "WF_NO_PEER" in codes(registry, make_run())

    def test_the_no_peer_remedy_names_the_middleware_the_nodes_run(self):
        for params, says, not_says in (
            ({"middleware": "dds", "transport": "udp"}, "Discovery Server", "Zenoh"),
            ({"middleware": "zenoh", "transport": "tcp"}, "Zenoh router", "Discovery"),
        ):
            registry = Registry()
            join(registry, NodeType.CLIENT, "ue01", streaming=True, params=params)
            join(registry, NodeType.EDGE, "mec01", subscribed=True, peers=[], params=params)
            registry.get("client-ue01-0").streaming_since -= 30.0
            found = [f for f in diagnose(registry, make_run()) if f.code == "WF_NO_PEER"]
            assert found, params
            assert says in found[0].remedy and not_says not in found[0].remedy, found[0].remedy

    def test_frames_leaving_but_not_arriving_is_detected(self):
        registry = Registry()
        join(registry, NodeType.CLIENT, "ue01", streaming=True, counters={"frames_published": 100})
        join(
            registry,
            NodeType.EDGE,
            "mec01",
            subscribed=True,
            peers=[Peer(peer_id="/mec_cast_lidar_client")],
            counters={"frames": 50},
        )
        registry.snapshot_counters()
        # Next pass: the client advances, the edge does not.
        registry.on_status(
            "client-ue01-0",
            StatusPayload(
                node_type=NodeType.CLIENT,
                state=NodeState.RUNNING,
                streaming=True,
                run_id=make_run().run_id,
                counters={"frames_published": 200},
            ),
        )
        assert "WF_NO_FRAMES" in codes(registry, make_run())

    def test_a_first_pass_is_never_read_as_flat(self):
        # With no previous sample there is nothing to compare against, and
        # guessing produces exactly the false positive this guards.
        registry = Registry()
        join(registry, NodeType.CLIENT, "ue01", streaming=True, counters={"frames_published": 100})
        join(
            registry,
            NodeType.EDGE,
            "mec01",
            subscribed=True,
            peers=[Peer(peer_id="/x")],
            counters={"frames": 100},
        )
        assert "WF_NO_FRAMES" not in codes(registry, make_run())


class TestRanCollectors:
    def test_a_silent_collector_is_reported(self):
        registry = Registry()
        join(registry, NodeType.DU, "du01", counters={"datagrams": 10})
        registry.snapshot_counters()
        registry.on_status(
            "du-du01-0",
            StatusPayload(
                node_type=NodeType.DU,
                state=NodeState.RUNNING,
                run_id=make_run().run_id,
                counters={"datagrams": 10},
            ),
        )
        assert "WF_DU_SILENT" in codes(registry, make_run())

    def test_a_counter_reset_at_run_start_is_not_silence(self):
        """Idle count 120, then the run's own count restarting at 9: a reset,
        not a flat counter. This raised the silent finding on a collector receiving
        at full rate, on the first pass after every run start."""
        registry = Registry()
        join(
            registry,
            NodeType.DU,
            "du01",
            state=NodeState.IDLE,
            run_id=None,
            counters={"datagrams": 120},
        )
        registry.snapshot_counters()
        registry.on_status(
            "du-du01-0",
            StatusPayload(
                node_type=NodeType.DU,
                state=NodeState.RUNNING,
                run_id=make_run().run_id,
                counters={"datagrams": 9},
            ),
        )
        assert "WF_DU_SILENT" not in codes(registry, make_run())

    def test_a_busy_collector_is_not_reported(self):
        registry = Registry()
        join(registry, NodeType.DU, "du01", counters={"datagrams": 10})
        registry.snapshot_counters()
        registry.on_status(
            "du-du01-0",
            StatusPayload(
                node_type=NodeType.DU,
                state=NodeState.RUNNING,
                run_id=make_run().run_id,
                counters={"datagrams": 99},
            ),
        )
        assert "WF_DU_SILENT" not in codes(registry, make_run())

    def test_a_silent_cu_collector_is_reported_as_the_cu(self):
        # Each component's collector is judged on its own: the finding and
        # its remedy name the CU and its config, not the DU's.
        registry = Registry()
        join(registry, NodeType.CU, "cu01", counters={"datagrams": 4})
        registry.snapshot_counters()
        registry.on_status(
            "cu-cu01-0",
            StatusPayload(
                node_type=NodeType.CU,
                state=NodeState.RUNNING,
                run_id=make_run().run_id,
                counters={"datagrams": 4},
            ),
        )
        found = {f.code: f for f in diagnose(registry, make_run())}
        assert "WF_CU_SILENT" in found
        assert "cu.mec-cast.yml" in found["WF_CU_SILENT"].remedy
        assert "WF_DU_SILENT" not in found


class TestConsistency:
    def test_a_node_on_the_wrong_run_is_reported(self):
        registry = Registry()
        join(registry, NodeType.EDGE, "mec01", subscribed=True, run_id="some-other-run")
        assert "WF_RUN_MISMATCH" in codes(registry, make_run())

    def test_version_skew_is_reported(self):
        registry = Registry()
        registry.on_hello(
            HelloPayload(
                node_type=NodeType.EDGE,
                node_id="edge-mec01-0",
                host="mec01",
                version={"sha": "aaaaaaa", "tag": ""},
            )
        )
        assert "WF_VERSION_SKEW" in codes(registry, make_run(), admin_sha="bbbbbbb")

    def test_matching_versions_are_not_reported(self):
        registry = Registry()
        registry.on_hello(
            HelloPayload(
                node_type=NodeType.EDGE,
                node_id="edge-mec01-0",
                host="mec01",
                version={"sha": "aaaaaaa", "tag": ""},
            )
        )
        assert "WF_VERSION_SKEW" not in codes(registry, make_run(), admin_sha="aaaaaaa")

    def test_a_lost_participant_is_reported(self):
        registry = Registry()
        join(registry, NodeType.CLIENT, "ue01", streaming=True)
        join(registry, NodeType.EDGE, "mec01", subscribed=True, peers=[Peer(peer_id="/x")])
        lost = registry.get("edge-mec01-0")
        lost.last_seen -= 120.0  # silent for two minutes
        assert "WF_PARTICIPANT_LOST" in codes(registry, make_run())

    def test_a_node_that_said_goodbye_is_not_reported_as_lost(self):
        # A clean exit is not a crash and must not read as one.
        registry = Registry()
        join(registry, NodeType.CLIENT, "ue01", streaming=True)
        join(registry, NodeType.EDGE, "mec01", subscribed=True)
        registry.on_goodbye("edge-mec01-0")
        registry.get("edge-mec01-0").last_seen -= 120.0
        assert "WF_PARTICIPANT_LOST" not in codes(registry, make_run())


class TestContract:
    def test_every_finding_carries_an_actionable_remedy(self):
        # A diagnostic that says something is wrong without saying what to do
        # costs attention and returns nothing.
        registry = Registry()
        join(
            registry, NodeType.CLIENT, "ue01", streaming=True, params={"reliability": "best_effort"}
        )
        join(registry, NodeType.EDGE, "mec01", subscribed=False, params={"reliability": "reliable"})
        findings = diagnose(registry, make_run(), admin_sha="zzz")
        assert findings
        for finding in findings:
            assert finding.remedy.strip(), finding.code
            assert finding.message.strip(), finding.code
            assert finding.severity in {"error", "warn", "info"}

    def test_errors_sort_before_warnings(self):
        registry = Registry()
        join(registry, NodeType.CLIENT, "ue01", streaming=True)
        findings = diagnose(registry, make_run())
        severities = [f.severity for f in findings]
        assert severities == sorted(severities, key=lambda s: {"error": 0, "warn": 1}[s])

    def test_findings_are_serialisable(self):
        registry = Registry()
        join(registry, NodeType.CLIENT, "ue01", streaming=True)
        for finding in diagnose(registry, make_run()):
            assert set(finding.to_dict()) == {
                "code",
                "severity",
                "subject",
                "message",
                "remedy",
                "zone",
                # robotics | media | None: which of the page's tabs shows it.
                "profile",
            }


class TestRenderer:
    """The renderer is optional, so only a *starved* one is a fault."""

    def _registry_with(self, render_frames_second: int) -> Registry:
        registry = Registry()
        join(registry, NodeType.CLIENT, "ue01", streaming=True, counters={"frames_published": 100})
        join(
            registry,
            NodeType.EDGE,
            "mec01",
            subscribed=True,
            peers=[Peer(peer_id="/mec_cast_lidar_client")],
            counters={"frames": 100},
        )
        join(registry, NodeType.RENDER, "ue01", subscribed=True, counters={"frames": 10})
        registry.snapshot_counters()
        # Second pass: the edge keeps processing; the renderer may or may not
        # be receiving.
        registry.on_status(
            "edge-mec01-0",
            StatusPayload(
                node_type=NodeType.EDGE,
                state=NodeState.RUNNING,
                subscribed=True,
                run_id=make_run().run_id,
                peers=[Peer(peer_id="/mec_cast_lidar_client")],
                counters={"frames": 200},
            ),
        )
        registry.on_status(
            "render-ue01-0",
            StatusPayload(
                node_type=NodeType.RENDER,
                state=NodeState.RUNNING,
                subscribed=True,
                run_id=make_run().run_id,
                counters={"frames": render_frames_second},
            ),
        )
        return registry

    def test_a_starved_renderer_is_detected(self):
        # The edge is processing but sending nothing down — publish_result is
        # off by default, which is exactly the trap this catches.
        found = [
            f
            for f in diagnose(self._registry_with(10), make_run())
            if f.code == "WF_RENDER_STARVED"
        ]
        assert found
        assert "publish_result" in found[0].remedy

    def test_a_fed_renderer_is_not_reported(self):
        assert "WF_RENDER_STARVED" not in codes(self._registry_with(60), make_run())

    def test_a_missing_renderer_is_not_reported_at_all(self):
        # Unlike the DU and CU there is not even a warning: a run with no viewer is
        # the normal case, not a degraded one.
        registry = Registry()
        join(registry, NodeType.CLIENT, "ue01", streaming=True)
        join(registry, NodeType.EDGE, "mec01", subscribed=True)
        assert not any("RENDER" in c for c in codes(registry, make_run()))

    def test_a_cross_host_renderer_loses_the_ptp_free_round_trip(self):
        # ADR-0009: e2e_ns at site 2 is PTP-free only while capture and
        # process_done are stamped on the same host's clock. A renderer on a
        # UE with no lidar client silently loses that property — the split
        # zone of the extended-model diagram.
        registry = Registry()
        join(registry, NodeType.CLIENT, "ue01", streaming=True)
        join(registry, NodeType.EDGE, "mec01", subscribed=True)
        join(registry, NodeType.RENDER, "ue02", subscribed=True)
        found = [f for f in diagnose(registry, make_run()) if f.code == "WF_RENDER_CROSS_HOST"]
        assert found and found[0].severity == "warn"
        assert "ue02" in found[0].message
        assert "ptp" in found[0].remedy.lower()

    def test_a_co_located_renderer_is_not_flagged(self):
        # Same host as a client: the round trip stays on one clock.
        registry = Registry()
        join(registry, NodeType.CLIENT, "ue01", streaming=True)
        join(registry, NodeType.EDGE, "mec01", subscribed=True)
        join(registry, NodeType.RENDER, "ue01", subscribed=True)
        assert "WF_RENDER_CROSS_HOST" not in codes(registry, make_run())

    def test_no_clients_at_all_is_not_a_cross_host_finding(self):
        # With zero clients there is no host to be "co-located" with; that
        # situation is WF_CLIENT_ABSENT's to report, not this finding's.
        registry = Registry()
        join(registry, NodeType.EDGE, "mec01", subscribed=True)
        join(registry, NodeType.RENDER, "ue02", subscribed=True)
        assert "WF_RENDER_CROSS_HOST" not in codes(registry, make_run())


class TestClockSkew:
    """Unsynchronised clocks, caught by arithmetic rather than by PTP.

    A one-way delay cannot be negative. When one is, the sending host's clock
    is ahead of the receiver's and the whole skew lands in every cross-host
    figure -- while frames keep flowing and the page stays green. That gap
    between "healthy" and "correct" is what this finding closes.
    """

    def test_a_node_reporting_negative_delays_is_an_error(self):
        registry = Registry()
        join(registry, NodeType.CLIENT, "ue01", streaming=True)
        join(
            registry,
            NodeType.EDGE,
            "mec01",
            counters={"frames": 800, "negative_delays": 412},
        )

        found = [f for f in diagnose(registry, make_run()) if f.code == "WF_CLOCK_SKEW"]
        assert found, "negative delays must raise the finding"
        assert found[0].severity == "error"
        assert "412" in found[0].message
        # The remedy has to name the tool, or it costs attention without
        # saving any.
        assert "verify-ptp.sh" in found[0].remedy

    def test_synchronised_clocks_say_nothing(self):
        registry = Registry()
        join(registry, NodeType.CLIENT, "ue01", streaming=True)
        join(registry, NodeType.EDGE, "mec01", counters={"frames": 800})
        assert "WF_CLOCK_SKEW" not in codes(registry, make_run())

    def test_zero_is_not_skew(self):
        # The counter is always present once a recorder exists; only a
        # non-zero value means anything.
        registry = Registry()
        join(registry, NodeType.CLIENT, "ue01", streaming=True)
        join(
            registry,
            NodeType.EDGE,
            "mec01",
            counters={"frames": 800, "negative_delays": 0},
        )
        assert "WF_CLOCK_SKEW" not in codes(registry, make_run())


class TestE2Xapp:
    """The xApp findings, and the two RAN sources checked against each other."""

    RUN = make_run().run_id

    def test_an_xapp_without_an_e2_node_says_how_to_connect_one(self):
        registry = Registry()
        join(registry, NodeType.XAPP, "ric01", params={"adapter": "osc", "e2_connected": False})
        found = [f for f in diagnose(registry, make_run()) if f.code == "WF_XAPP_NO_E2"]
        assert found and "36421" in found[0].remedy

    def test_a_silent_subscription_is_reported(self):
        registry = Registry()
        join(
            registry,
            NodeType.XAPP,
            "ric01",
            params={"e2_connected": True},
            counters={"indications": 5},
        )
        registry.snapshot_counters()
        registry.on_status(
            "xapp-ric01-0",
            StatusPayload(
                node_type=NodeType.XAPP,
                state=NodeState.RUNNING,
                run_id=self.RUN,
                params={"e2_connected": True},
                counters={"indications": 5},
            ),
        )
        assert "WF_KPM_SILENT" in codes(registry, make_run())

    def test_an_absent_xapp_is_silent_by_default(self):
        registry = Registry()
        join(registry, NodeType.CLIENT, "ue01", streaming=True)
        join(registry, NodeType.EDGE, "mec01", subscribed=True)
        assert not {c for c in codes(registry, make_run()) if "XAPP" in c}

    def _both(self, json_dl: int, kpm_dl: int) -> set[str]:
        registry = Registry()
        join(
            registry,
            NodeType.DU,
            "du01",
            counters={"datagrams": 1, "ue_dl_throughput_bps": json_dl},
        )
        join(
            registry,
            NodeType.XAPP,
            "ric01",
            params={"e2_connected": True},
            counters={"indications": 1, "ue_dl_throughput_bps": kpm_dl},
        )
        return codes(registry, make_run())

    def test_sources_that_agree_are_not_reported(self):
        assert "WF_RAN_SOURCES_DISAGREE" not in self._both(100_000_000, 92_000_000)

    def test_a_kpm_scale_error_is_reported(self):
        # The failure the catalogue's "verify" column exists for: KPM in
        # kbit/s read as bit/s is off by exactly 1000.
        assert "WF_RAN_SOURCES_DISAGREE" in self._both(100_000_000, 100_000)

    def test_near_idle_traffic_is_not_compared(self):
        assert "WF_RAN_SOURCES_DISAGREE" not in self._both(50_000, 5_000)


class TestPacketTaps:
    def _tap(self, registry: Registry, before: dict, after: dict) -> None:
        join(registry, NodeType.PKT, "ran01", counters=before, params={"site": "du"})
        registry.snapshot_counters()
        registry.on_status(
            "pkt-ran01-0",
            StatusPayload(
                node_type=NodeType.PKT,
                state=NodeState.RUNNING,
                run_id=make_run().run_id,
                counters=after,
                params={"site": "du", "ifaces": "lo"},
            ),
        )

    def test_a_tap_losing_packets_is_reported(self):
        registry = Registry()
        self._tap(
            registry,
            {"seen": 10, "kernel_drops": 0, "write_errors": 0},
            {"seen": 900, "kernel_drops": 37, "write_errors": 0},
        )
        found = {f.code: f for f in diagnose(registry, make_run())}
        assert "WF_PKT_DROPS" in found
        assert "kernel_drops 37" in found["WF_PKT_DROPS"].message
        assert "WF_PKT_SILENT" not in found

    def test_a_tap_seeing_nothing_is_reported(self):
        registry = Registry()
        self._tap(registry, {"seen": 5}, {"seen": 5})
        assert codes(registry, make_run()) >= {"WF_PKT_SILENT"}

    def test_a_busy_clean_tap_is_not_reported(self):
        registry = Registry()
        self._tap(
            registry,
            {"seen": 5, "kernel_drops": 2},
            {"seen": 500, "kernel_drops": 2},
        )
        found = codes(registry, make_run())
        assert not found & {"WF_PKT_DROPS", "WF_PKT_SILENT"}

    def test_taps_are_optional_and_serve_both_profiles(self):
        from mec_cast_admin.protocol import serves

        assert serves(NodeType.PKT, "robotics") and serves(NodeType.PKT, "media")
        registry = Registry()
        join(registry, NodeType.CLIENT, "ue01", streaming=True)
        assert "WF_PKT_ABSENT" not in codes(registry, make_run())


class TestTraceRecords:
    def _collector(self, registry: Registry, before: dict, after: dict) -> None:
        join(registry, NodeType.DU, "ran01", counters=before)
        registry.snapshot_counters()
        registry.on_status(
            "du-ran01-0",
            StatusPayload(
                node_type=NodeType.DU,
                state=NodeState.RUNNING,
                run_id=make_run().run_id,
                counters=after,
            ),
        )

    def test_lost_trace_records_are_reported(self):
        registry = Registry()
        self._collector(
            registry,
            {"datagrams": 3, "trace_lost": 0, "trace_exporter_dropped": 4},
            {"datagrams": 9, "trace_lost": 2, "trace_exporter_dropped": 4},
        )
        found = {f.code: f for f in diagnose(registry, make_run())}
        assert "WF_TRACE_LOSS" in found
        assert "trace_lost 2" in found["WF_TRACE_LOSS"].message
        assert "trace_exporter_dropped" not in found["WF_TRACE_LOSS"].message

    def test_a_collector_without_trace_counters_is_not_reported(self):
        registry = Registry()
        self._collector(registry, {"datagrams": 3}, {"datagrams": 9})
        assert "WF_TRACE_LOSS" not in codes(registry, make_run())


class TestTraceJoin:
    RUN = "0190d1f2-0000-7000-8000-000000000000"

    def _fleet(self, join_status: dict | None, join_before: dict | None = None) -> Registry:
        """A UE tap and a DU collector recording, and trace-join if given."""
        registry = Registry()
        join(registry, NodeType.PKT, "ue01", counters={"recorded": 10}, params={"site": "ue"})
        join(registry, NodeType.DU, "du01", counters={"datagrams": 1, "trace_records": 10})
        if join_status is not None:
            join(registry, NodeType.JOIN, "infra01", counters=join_before or {}, params={})
        registry.snapshot_counters()
        registry.on_status(
            "pkt-ue01-0",
            StatusPayload(
                node_type=NodeType.PKT,
                state=NodeState.RUNNING,
                run_id=self.RUN,
                counters={"recorded": 900},
                params={"site": "ue"},
            ),
        )
        registry.on_status(
            "du-du01-0",
            StatusPayload(
                node_type=NodeType.DU,
                state=NodeState.RUNNING,
                run_id=self.RUN,
                counters={"datagrams": 2, "trace_records": 800},
            ),
        )
        if join_status is not None:
            registry.on_status(
                "join-infra01-0",
                StatusPayload(
                    node_type=NodeType.JOIN,
                    state=NodeState.RUNNING,
                    run_id=self.RUN,
                    counters=join_status["counters"],
                    params={"sources": join_status["sources"]},
                ),
            )
        return registry

    def _found(self, registry: Registry) -> dict:
        return {f.code: f for f in diagnose(registry, make_run())}

    def test_trace_rows_with_no_joiner_are_reported(self):
        found = self._found(self._fleet(None))
        assert "WF_JOIN_ABSENT" in found
        assert "pkt-ue01-0" in found["WF_JOIN_ABSENT"].message

    def test_a_source_that_sends_nothing_is_named(self):
        found = self._found(
            self._fleet({"sources": ["du-du01"], "counters": {"rows_lost": 0}}, {"rows_lost": 0})
        )
        assert "WF_JOIN_NO_ROWS" in found
        assert "pkt-ue01-0" in found["WF_JOIN_NO_ROWS"].message
        assert "du-du01-0" not in found["WF_JOIN_NO_ROWS"].message

    def test_lost_rows_and_a_low_join_rate_are_reported(self):
        counters = {"rows_lost": 3, "with_cu": 1000, "with_cu_tap": 990, "with_cu_du": 400}
        found = self._found(
            self._fleet({"sources": ["pkt-ue", "du-du01"], "counters": counters}, {"rows_lost": 0})
        )
        assert "WF_JOIN_LOSS" in found
        assert "WF_JOIN_LOW" in found
        assert "40% joined the DU's rows" in found["WF_JOIN_LOW"].message
        assert "a tap" not in found["WF_JOIN_LOW"].message

    def test_a_joiner_that_joins_everything_is_quiet(self):
        counters = {"rows_lost": 0, "with_cu": 1000, "with_cu_tap": 995, "with_cu_du": 985}
        found = self._found(
            self._fleet({"sources": ["pkt-ue", "du-du01"], "counters": counters}, {"rows_lost": 0})
        )
        assert not {c for c in found if c.startswith("WF_JOIN")}

    def test_too_few_packets_say_nothing_yet(self):
        counters = {"with_cu": 100, "with_cu_tap": 0, "with_cu_du": 0}
        found = self._found(self._fleet({"sources": ["pkt-ue", "du-du01"], "counters": counters}))
        assert "WF_JOIN_LOW" not in found
