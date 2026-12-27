"""B02. Compare the linked fixed policy with isolated ProcessV1 decisions."""
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from routing import A, B, C, POLICIES, PROBE, PROGRAMS, snapshot
from support import BIN, ROOT, Host


def references():
    frozen = os.environ.get("AGENTDROME_BASELINE_DIR")
    programs = {}
    for policy in POLICIES:
        directory = Path(frozen) if frozen else (PROGRAMS if policy == "fixed" else BIN.parent)
        programs[policy] = (directory / f"agentdrome-routing-{policy}").resolve(strict=True)
    if frozen:
        inventory = json.loads((ROOT / "docs/v0.3/baseline-inventory.json").read_text())
        for policy, path in programs.items():
            expected = inventory["programs"][f"agentdrome-routing-{policy}"]["sha256"]
            if hashlib.sha256(path.read_bytes()).hexdigest() != expected:
                raise ValueError(f"Unverified R01 program for {policy}")
    return programs


def cases():
    for protocol in ("chat", "responses", "anthropic", "gemini"):
        yield protocol, snapshot(protocol)
    for age in (59, 60):
        data = snapshot()
        data["candidates"][0]["last_failure_at"] = data["now"] - age
        yield f"breaker-{age}", data
    for key, value in (("protocol", "chat"), ("model", "other"), ("health", "unhealthy")):
        data = snapshot()
        data["candidates"][0][key] = value
        yield key, data
    yield "none", dict(snapshot(), model="unavailable")
    data = snapshot()
    data["candidates"][0].update(health="unknown", failures=0)
    data["candidates"].reverse()
    yield "unknown-last", data
    yield "request", dict(data, request_id=B)
    yield "session", dict(data, session_hash="a" * 64)
    yield "preferred", dict(data, session_hash="a" * 64, preferred={"id": C, "revision": 1})
    previous = dict(id=C, revision=1, stream_started=False, possibly_billed=False)
    for state in ("unsubmitted", "rejected", "submitted", "unknown", "failed", "cancelled", "success"):
        yield state, dict(snapshot(), attempts=[dict(previous, state=state)])
    rejected = dict(previous, state="rejected")
    yield "no-retry", dict(snapshot(), allow_retry=False, attempts=[rejected])
    for flag in ("possibly_billed", "stream_started"):
        yield flag, dict(snapshot(), attempts=[rejected, {**rejected, "id": A, flag: True}])


class Fixed(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.programs = references()

    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.host = Host(tmp.name, "routing", "standalone")
        self.addCleanup(self.host.stop)
        self.host.start()
        info = next(p for p in self.host.json("plugin", "list") if p["manifest"]["id"] == "routing-fixed")
        self.assertEqual((info["source"], info["execution"], info["status"]),
                         ("distribution", "builtin", "ready"))
        program = self.root / "probe"
        program.write_text(PROBE)
        program.chmod(0o700)
        self.host.json("plugin", "install", program, "--trust")
        self.host.json("plugin", "enable", "route-probe", "--apply")
        self.assertTrue(self.host.invoke("route.probe", snapshot(), app="codex")["denied"])
        self.host.json("plugin", "authorize", "route-probe", "--allow", "routing.select", "--apply")

    def v1(self, policy, capability, app, data):
        params = dict(node="local", local_node="local", app=app, instance="default",
                      phase="query", input=data, capability=capability)
        frame = dict(jsonrpc="2.0", id=1, method="invoke", params=params)
        with tempfile.TemporaryDirectory(dir=self.root) as home:
            env = dict(HOME=home, AGENTDROME_HOME=home, AGENTDROME_HOST="test", AGENTDROME_PLUGIN_DATA=home)
            res = subprocess.run([self.programs[policy]], input=json.dumps(frame) + "\n", env=env,
                                 text=True, capture_output=True, cwd=home, check=True, timeout=5)
            self.assertEqual(list(Path(home).iterdir()), [])
        reply = json.loads(res.stdout)
        self.assertEqual((reply["jsonrpc"], reply["id"]), ("2.0", 1))
        return reply

    def test_private_selection_and_local_comparison_match_all_three_processes(self):
        h = self.host
        self.assertIn("forbidden", h.invoke("routing.select", snapshot(), app="codex", fail=True))
        for label, data in cases():
            with self.subTest(case=label):
                app = "agy" if data["protocol"] == "gemini" else "codex"
                result = h.invoke("routing.compare", data, app=app)
                expected = self.v1("fixed", "routing.compare", app, data)["result"]
                self.assertEqual(result, expected)
                self.assertFalse(result["network"])
                self.assertEqual([p["policy"] for p in result["policies"]], POLICIES)
                for plan in result["policies"]:
                    reply = self.v1(plan["policy"], "routing.select", app, data)
                    # Whole-array equality includes selection, rejection order and every reason.
                    self.assertEqual(plan, reply["result"])
                self.assertEqual(h.invoke("route.probe", data, app=app), result["policies"][0])

    def test_invalid_data_never_disables_a_healthy_policy(self):
        h = self.host
        for change in ({"id": B}, {"revision": 2}, {"weight": 0}, {"model": "private input"},
                       {"api_key": "private input"}, {"last_failure_at": 1001}):
            with self.subTest(change=change):
                data = snapshot()
                data["candidates"][0].update(change)
                self.assertIn("error", self.v1("fixed", "routing.compare", "codex", data))
                error = h.invoke("routing.compare", data, app="codex", fail=True)
                self.assertNotIn("private input", error)
                self.assertTrue(h.invoke("route.probe", data, app="codex")["denied"])
        self.assertEqual(h.invoke("route.probe", snapshot(), app="codex")["policy"], "fixed")
        self.assertFalse(h.invoke("routing.compare", snapshot(), app="codex")["network"])

    def test_process_alternatives_keep_independent_application_bindings(self):
        h = self.host
        for policy in ("ordered", "weighted"):
            plugin = f"routing-{policy}"
            result = h.json("plugin", "install", BIN.with_name("agentdrome-" + plugin), "--trust")
            self.assertEqual((result["enabled"], result["execution"]), (False, "process_v1"))
            h.json("plugin", "enable", plugin, "--apply")
            h.json("plugin", "bind", "routing.select", plugin, "--app", "codex", "--apply")
            self.assertEqual(h.invoke("route.probe", snapshot(), app="codex")["policy"], policy)
            self.assertEqual(h.invoke("route.probe", snapshot("gemini"), app="agy")["policy"], "fixed")
        h.json("plugin", "disable", "routing-fixed", "--apply")
        self.assertTrue(h.invoke("route.probe", snapshot("gemini"), app="agy")["denied"])
        self.assertEqual(h.invoke("route.probe", snapshot(), app="codex")["policy"], "weighted")
        h.json("plugin", "enable", "routing-fixed", "--apply")
        h.json("plugin", "bind", "routing.select", "routing-fixed", "--app", "codex", "--apply")
        self.assertEqual(h.invoke("route.probe", snapshot(), app="codex")["policy"], "fixed")
        h.json("plugin", "authorize", "route-probe", "--apply")
        self.assertTrue(h.invoke("route.probe", snapshot(), app="codex")["denied"])


if __name__ == "__main__":
    unittest.main()
