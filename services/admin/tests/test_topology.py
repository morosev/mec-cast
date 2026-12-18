"""The declared topology: parsing, defaults, and what it tells the rest."""

from __future__ import annotations

import pathlib

import pytest

from mec_cast_admin import topology as topo
from mec_cast_admin.protocol import HelloPayload, NodeState, NodeType, StatusPayload
from mec_cast_admin.registry import Registry
from mec_cast_admin.state import RunState
from mec_cast_admin.store import Run
from mec_cast_admin.workflow import diagnose

REPO = pathlib.Path(__file__).resolve().parents[3]


def make_run(state: RunState = RunState.RUNNING) -> Run:
    run = Run(run_id="0190d1f2-0000-7000-8000-000000000000", seq=1)
    run.state = state
    return run


def join(
    registry: Registry,
    node_type: NodeType,
    host: str,
    instance: int = 0,
    zone: str = "",
) -> str:
    node = f"{node_type}-{host}-{instance}"
    registry.on_hello(HelloPayload(node_type=node_type, node_id=node, host=host, zone=zone))
    registry.on_status(
        node,
        StatusPayload(
            node_type=node_type,
            state=NodeState.RUNNING,
            run_id="0190d1f2-0000-7000-8000-000000000000",
        ),
    )
    return node


def write(tmp_path: pathlib.Path, text: str) -> pathlib.Path:
    path = tmp_path / "topology.yml"
    path.write_text(text, encoding="utf-8")
    return path


class TestDefaults:
    def test_no_path_yields_the_built_in_rules(self):
        spec = topo.load(None)
        assert not spec.declared
        assert spec.required_roles_for("robotics") == (NodeType.CLIENT, NodeType.EDGE)

    def test_a_missing_file_is_not_an_error(self, tmp_path):
        # Declaring is opt-in: an absent file means "the platform's own
        # rules", which is how every deployment behaved before this existed.
        spec = topo.load(tmp_path / "nope.yml")
        assert not spec.declared
        assert spec.required_roles_for("robotics") == (NodeType.CLIENT, NodeType.EDGE)

    def test_the_du_and_cu_are_optional_but_still_reported(self):
        # The combination a single required/optional flag cannot express.
        for role in (NodeType.DU, NodeType.CU):
            spec = topo.TopologySpec().role(role)
            assert spec.required is False, role
            assert spec.absence == "warn", role
            assert spec.max_per_zone == 1, role

    def test_the_renderer_is_optional_and_silent(self):
        render = topo.TopologySpec().role(NodeType.RENDER)
        assert render.required is False
        assert render.absence is None

    def test_a_media_run_needs_the_relay_a_sender_and_a_receiver(self):
        # ADR-0015: no lidar client, no edge -- those are the robotics run's.
        spec = topo.TopologySpec()
        assert spec.required_roles_for("media") == (
            NodeType.RELAY,
            NodeType.SENDER,
            NodeType.RECEIVER,
        )

    def test_the_ran_sources_serve_both_profiles(self):
        spec = topo.TopologySpec()
        for profile in ("robotics", "media"):
            roles = {s.role for s in spec.roles_for(profile)}
            assert {NodeType.DU, NodeType.CU, NodeType.XAPP} <= roles
        assert NodeType.CLIENT not in {s.role for s in spec.roles_for("media")}
        assert NodeType.SENDER not in {s.role for s in spec.roles_for("robotics")}


class TestParsing:
    def test_nodes_get_derived_ids_matching_the_wire(self, tmp_path):
        spec = topo.load(
            write(
                tmp_path,
                """
nodes:
  - {role: client, host: ue01, instance: 1, zone: zone-a}
""",
            )
        )
        assert spec.declared
        # Exactly what protocol.node_id() builds, or comparison is pointless.
        assert spec.nodes[0].node_id == "client-ue01-1"
        assert spec.nodes[0].zone == "zone-a"

    def test_zones_default_to_one(self, tmp_path):
        spec = topo.load(
            write(
                tmp_path,
                """
nodes:
  - {role: edge, host: mec01}
""",
            )
        )
        assert spec.zones == (topo.DEFAULT_ZONE,)

    def test_role_overrides_merge_rather_than_replace(self, tmp_path):
        # A file naming only the DU must not drop the client/edge rules and
        # leave a fleet with no quorum requirement at all.
        spec = topo.load(
            write(
                tmp_path,
                """
roles:
  du: {required: true}
""",
            )
        )
        assert spec.required_roles_for("robotics") == (NodeType.CLIENT, NodeType.EDGE, NodeType.DU)
        assert spec.role(NodeType.EDGE).required is True

    def test_a_duplicate_node_id_is_refused(self, tmp_path):
        with pytest.raises(topo.TopologyError, match="duplicate"):
            topo.load(
                write(
                    tmp_path,
                    """
nodes:
  - {role: client, host: ue01}
  - {role: client, host: ue01}
""",
                )
            )

    def test_an_unknown_role_is_refused(self, tmp_path):
        with pytest.raises(topo.TopologyError, match="not one of"):
            topo.load(write(tmp_path, "nodes: [{role: sensor, host: ue01}]"))

    def test_a_node_without_a_host_is_refused(self, tmp_path):
        with pytest.raises(topo.TopologyError, match="host"):
            topo.load(write(tmp_path, "nodes: [{role: client}]"))

    def test_malformed_yaml_fails_loudly(self, tmp_path):
        # It must NOT degrade to "nothing declared": that would silently turn
        # every validation finding off, the opposite of what the operator
        # who wrote the file was asking for.
        with pytest.raises(topo.TopologyError):
            topo.load(write(tmp_path, "nodes: [oops\n"))

    def test_the_shipped_example_parses(self):
        # The example is documentation that can rot. Parsing it here means a
        # rename of a role or field breaks the build rather than an operator.
        spec = topo.load(REPO / "deploy/lab/topology.example.yml")
        assert spec.declared
        assert set(spec.zones) == {"zone-a", "zone-b"}
        assert "client-ue-a1-1" in {n.node_id for n in spec.nodes}


class TestValidation:
    def _spec(self, tmp_path) -> topo.TopologySpec:
        return topo.load(
            write(
                tmp_path,
                """
nodes:
  - {role: client, host: ue01, zone: zone-a}
  - {role: edge,   host: mec01, zone: zone-a}
""",
            )
        )

    def test_an_undeclared_node_is_reported(self, tmp_path):
        registry = Registry()
        join(registry, NodeType.CLIENT, "ue01")
        join(registry, NodeType.EDGE, "mec01")
        join(registry, NodeType.CLIENT, "stray")
        codes = {
            f.subject
            for f in diagnose(registry, make_run(), topology=self._spec(tmp_path))
            if f.code == "WF_TOPOLOGY_UNDECLARED"
        }
        assert codes == {"client-stray-0"}

    def test_a_declared_node_that_never_arrives_is_reported(self, tmp_path):
        registry = Registry()
        join(registry, NodeType.CLIENT, "ue01")
        found = [
            f
            for f in diagnose(registry, make_run(), topology=self._spec(tmp_path))
            if f.code == "WF_TOPOLOGY_MISSING"
        ]
        assert [f.subject for f in found] == ["edge-mec01-0"]

    def test_a_matching_fleet_is_silent(self, tmp_path):
        registry = Registry()
        join(registry, NodeType.CLIENT, "ue01")
        join(registry, NodeType.EDGE, "mec01")
        codes = {f.code for f in diagnose(registry, make_run(), topology=self._spec(tmp_path))}
        assert not {c for c in codes if c.startswith("WF_TOPOLOGY")}

    def test_nothing_is_validated_without_a_declaration(self):
        # The default spec declares no nodes, so a fleet of anything is fine.
        registry = Registry()
        join(registry, NodeType.CLIENT, "whatever")
        join(registry, NodeType.EDGE, "elsewhere")
        codes = {f.code for f in diagnose(registry, make_run())}
        assert not {c for c in codes if c.startswith("WF_TOPOLOGY")}


class TestMermaid:
    def test_nothing_declared_draws_nothing(self):
        assert topo.to_mermaid(topo.TopologySpec()) == ""

    def test_zones_become_subgraphs_with_the_data_path(self, tmp_path):
        spec = topo.load(
            write(
                tmp_path,
                """
nodes:
  - {role: client, host: ue01,  zone: zone-a}
  - {role: du,     host: du01,  zone: zone-a}
  - {role: cu,     host: cu01,  zone: zone-a}
  - {role: edge,   host: mec01, zone: zone-a}
""",
            )
        )
        out = topo.to_mermaid(spec)
        assert 'subgraph ZONE0["zone-a"]' in out
        # client -> DU -> CU -> edge, the user plane's own order.
        assert "N_client_ue01_0 --> N_du_du01_0" in out
        assert "N_du_du01_0 --> N_cu_cu01_0" in out
        assert "N_cu_cu01_0 --> N_edge_mec01_0" in out
        assert "N_du_du01_0 --> N_edge_mec01_0" not in out

    def test_an_undeclared_cu_is_skipped_not_a_dead_end(self, tmp_path):
        spec = topo.load(
            write(
                tmp_path,
                """
nodes:
  - {role: client, host: ue01,  zone: zone-a}
  - {role: du,     host: du01,  zone: zone-a}
  - {role: edge,   host: mec01, zone: zone-a}
""",
            )
        )
        out = topo.to_mermaid(spec)
        assert "N_client_ue01_0 --> N_du_du01_0" in out
        assert "N_du_du01_0 --> N_edge_mec01_0" in out

    def test_several_clients_fan_in_rather_than_chaining(self, tmp_path):
        # The bug a live run caught: walking a flat role-ordered list and
        # joining consecutive pairs drew client-0 --> client-1, a link that
        # does not exist. Each client reaches the DU independently.
        spec = topo.load(
            write(
                tmp_path,
                """
nodes:
  - {role: client, host: ue01, instance: 0, zone: zone-a}
  - {role: client, host: ue01, instance: 1, zone: zone-a}
  - {role: du,     host: du01, zone: zone-a}
  - {role: edge,   host: mec01, zone: zone-a}
""",
            )
        )
        out = topo.to_mermaid(spec)
        assert "N_client_ue01_0 --> N_client_ue01_1" not in out
        assert "N_client_ue01_0 --> N_du_du01_0" in out
        assert "N_client_ue01_1 --> N_du_du01_0" in out

    def test_a_zone_with_no_ran_sends_clients_straight_to_the_edge(self, tmp_path):
        # The local topology: no radio, so the hop must not be dropped.
        spec = topo.load(
            write(
                tmp_path,
                """
nodes:
  - {role: client, host: ue01, zone: zone-a}
  - {role: edge,   host: mec01, zone: zone-a}
""",
            )
        )
        assert "N_client_ue01_0 --> N_edge_mec01_0" in topo.to_mermaid(spec)

    def test_the_renderer_hangs_off_the_edge_downlink(self, tmp_path):
        spec = topo.load(
            write(
                tmp_path,
                """
nodes:
  - {role: client, host: ue01, zone: zone-a}
  - {role: edge,   host: mec01, zone: zone-a}
  - {role: render, host: ue01, zone: zone-a}
""",
            )
        )
        # Dotted: the downlink only exists when publish_result is on.
        assert "N_edge_mec01_0 -.-> N_render_ue01_0" in topo.to_mermaid(spec)

    def test_ids_are_mermaid_safe(self, tmp_path):
        # Hyphens in a node_id break mermaid identifiers.
        spec = topo.load(write(tmp_path, "nodes: [{role: edge, host: mec-01}]"))
        out = topo.to_mermaid(spec)
        assert "N_edge_mec_01_0" in out
        assert "edge-mec-01-0[" not in out


class TestZoneOnTheWire:
    """`zone` is additive under the extra="ignore" rule — no version bump."""

    def _spec(self, tmp_path) -> topo.TopologySpec:
        return topo.load(
            write(
                tmp_path,
                """
nodes:
  - {role: client, host: ue01, zone: zone-a}
  - {role: edge,   host: mec01, zone: zone-a}
""",
            )
        )

    def test_a_node_in_the_wrong_zone_is_reported(self, tmp_path):
        # ZONE set wrong on the host, or the wrong compose file deployed. The
        # node works perfectly; its samples just land in the wrong bucket.
        registry = Registry()
        join(registry, NodeType.CLIENT, "ue01", zone="zone-b")
        join(registry, NodeType.EDGE, "mec01", zone="zone-a")
        found = [
            f
            for f in diagnose(registry, make_run(), topology=self._spec(tmp_path))
            if f.code == "WF_TOPOLOGY_ZONE_MISMATCH"
        ]
        assert [f.subject for f in found] == ["client-ue01-0"]
        assert "ZONE=zone-a" in found[0].remedy

    def test_a_node_that_reports_no_zone_is_not_reported(self, tmp_path):
        # Every node predating this field, and every deployment that never
        # sets ZONE. Silence is required or the finding fires fleet-wide the
        # moment anyone writes a topology file.
        registry = Registry()
        join(registry, NodeType.CLIENT, "ue01")
        join(registry, NodeType.EDGE, "mec01")
        codes = {f.code for f in diagnose(registry, make_run(), topology=self._spec(tmp_path))}
        assert "WF_TOPOLOGY_ZONE_MISMATCH" not in codes

    def test_a_matching_zone_is_silent(self, tmp_path):
        registry = Registry()
        join(registry, NodeType.CLIENT, "ue01", zone="zone-a")
        join(registry, NodeType.EDGE, "mec01", zone="zone-a")
        codes = {f.code for f in diagnose(registry, make_run(), topology=self._spec(tmp_path))}
        assert not {c for c in codes if c.startswith("WF_TOPOLOGY")}

    def test_the_registry_keeps_what_the_node_reported(self):
        registry = Registry()
        node = join(registry, NodeType.EDGE, "mec01", zone="zone-b")
        assert registry.online()[0].zone == "zone-b"
        assert node in {r.node_id for r in registry.online()}


class TestUeIdentity:
    """A client's RAN identity hint, and what it lets a policy and a run say."""

    TEXT = """
nodes:
  - {role: client, host: ue-a1, zone: zone-a, ue: {e2_ue_id: 0, rnti: 17921}}
  - {role: client, host: ue-a2, zone: zone-a}
  - {role: edge,   host: edge-a, zone: zone-a}
"""

    def test_a_client_may_declare_its_ue_ids(self, tmp_path):
        spec = topo.load(write(tmp_path, self.TEXT))
        assert spec.find("client-ue-a1-0").ue == {"e2_ue_id": 0, "rnti": 17921}
        assert spec.find("client-ue-a2-0").ue is None
        assert spec.to_dict()["nodes"][0]["ue"]["rnti"] == 17921

    @pytest.mark.parametrize(
        "bad",
        [
            "{role: edge, host: e, ue: {e2_ue_id: 0}}",  # not a client
            "{role: client, host: u, ue: {imsi: 1}}",  # unknown key
            "{role: client, host: u, ue: {e2_ue_id: -1}}",
            "{role: client, host: u, ue: {rnti: true}}",
        ],
    )
    def test_a_malformed_hint_is_refused_at_load(self, tmp_path, bad):
        with pytest.raises(topo.TopologyError):
            topo.load(write(tmp_path, f"nodes:\n  - {bad}\n"))

    def _orchestrator(self, tmp_path):
        from mec_cast_admin.config import Settings
        from mec_cast_admin.orchestrator import Orchestrator
        from mec_cast_admin.store import JsonRunStore

        settings = Settings(
            runs_dir=str(tmp_path / "runs"),
            topology_path=str(write(tmp_path, self.TEXT)),
            min_free_gb_start=0,
            min_free_gb_abort=0,
        )
        return Orchestrator(settings, JsonRunStore(settings.runs_dir))

    def test_a_policy_naming_a_client_resolves_to_its_e2_id(self, tmp_path):
        orch = self._orchestrator(tmp_path)
        run = orch.create_run(
            params={"ran_policy": {"ue": "client-ue-a1-0", "max_prb_ratio": 30}}, zone="zone-a"
        )
        policy = run.params["ran_policy"]
        assert policy["ue"] == 0 and policy["ue_node"] == "client-ue-a1-0"

    @pytest.mark.parametrize(
        ("ue", "why"),
        [
            ("client-nobody-0", "neither an E2 UE id nor a node"),
            ("edge-edge-a-0", "not a client"),
            ("client-ue-a2-0", "has no `ue:"),
        ],
    )
    def test_an_unresolvable_client_is_refused_with_the_reason(self, tmp_path, ue, why):
        from mec_cast_admin.orchestrator import OrchestratorError

        orch = self._orchestrator(tmp_path)
        with pytest.raises(OrchestratorError, match=why):
            orch.create_run(params={"ran_policy": {"ue": ue}}, zone="zone-a")

    def test_a_run_freezes_the_ue_map_it_started_under(self, tmp_path):
        import asyncio

        from mec_cast_admin.state import Action
        from mec_cast_admin.store import Run

        orch = self._orchestrator(tmp_path)
        run = orch.create_run(zone="zone-a")
        asyncio.run(orch.act(run.run_id, Action.START))
        assert run.ue_map == {"client-ue-a1-0": {"e2_ue_id": 0, "rnti": 17921}}
        again = Run.from_manifest(run.to_manifest())
        assert again.ue_map == run.ue_map, "run.json must carry it"
