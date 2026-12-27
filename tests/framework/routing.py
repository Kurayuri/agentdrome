"""Offline policy comparison, private process RPC and application-scoped bindings."""
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

from support import BIN, Host


A = "10000000-0000-4000-a000-000000000001"
B = "10000000-0000-4000-a000-000000000002"
C = "10000000-0000-4000-a000-000000000003"
POLICIES = ["fixed", "ordered", "weighted"]
# Only the fixed policy loses its release binary. Exercise the installable
# alternatives from the actual package even when the oracle is elsewhere.
PROGRAMS = Path(os.getenv("AGENTDROME_TEST_PROGRAMS", BIN.parent)).resolve(strict=True)


def snapshot(protocol="responses"):
    grants = [{"id": key, "revision": 1} for key in (A, B, C)]
    candidates = [{**grant, "health": "healthy", "protocol": protocol, "model": "demo"}
                  for grant in grants]
    candidates[0].update(failures=3, last_failure_at=999)
    candidates[1].update(quota_percent=0)
    candidates[2].update(weight=4)
    return {"version": 1, "protocol": protocol, "model": "demo", "fixed": A, "now": 1000,
            "authorized": grants, "candidates": candidates, "allow_retry": True}


# A local test caller needs a specific host grant even though selection is read-only.
PROBE = '''#!/usr/bin/python3
import json, sys
request = json.loads(input())
if request["method"] == "manifest":
    reply = {"id":"route-probe", "name":"Local test caller", "version":"1", "protocol":1,
             "apps":["codex","agy"], "instances":["default"], "requires":["routing.select"],
             "capabilities":[{"id":"route.probe","effect":"read","visibility":"local","title":"Probe"}]}
else:
    params = {"capability":"routing.select", "input":request["params"]["input"]}
    print(json.dumps({"jsonrpc":"2.0","method":"host.call","id":2,"params":params}), flush=True)
    response = json.loads(input())
    reply = response.get("result", {"denied":True})
print(json.dumps({"jsonrpc":"2.0","id":request["id"],"result":reply}))
'''


class Routing(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.host = Host(tmp.name, "standalone", "standalone")

    def process(self, policy, body, **extra):
        params = {"capability": "routing.select", "app": "codex", "instance": "default",
                  "node": "n", "local_node": "n", "input": body, "phase": "query", **extra}
        frame = {"jsonrpc": "2.0", "id": 1, "method": "invoke", "params": params}
        with tempfile.TemporaryDirectory(dir=self.root) as home:
            directory = PROGRAMS if policy == "fixed" else BIN.parent
            run = subprocess.run([directory / ("agentdrome-routing-" + policy)],
                                 env={"HOME": home, "AGENTDROME_HOME": home,
                                      "AGENTDROME_HOST": "test", "AGENTDROME_PLUGIN_DATA": home},
                                 input=json.dumps(frame) + "\n", cwd=home, capture_output=True,
                                 text=True, timeout=5, check=True)
            self.assertEqual(list(Path(home).iterdir()), [])
        self.assertEqual(len(run.stdout.splitlines()), 1)
        self.assertNotIn("private input", run.stdout + run.stderr)
        return json.loads(run.stdout)

    def test_local_comparison_matches_the_three_processes_without_installing_them(self):
        body = snapshot()
        self.assertIn("forbidden", self.host.invoke("routing.select", body, app="codex", fail=True))
        result = self.host.invoke("routing.compare", body, app="codex")
        self.assertFalse(result["network"])
        self.assertEqual([p["policy"] for p in result["policies"]], POLICIES)
        self.assertEqual([p["candidates"][0]["id"] for p in result["policies"]], [A, B, C])
        for plan in result["policies"]:
            self.assertEqual(self.process(plan["policy"], body)["result"], plan)
        self.assertEqual(self.host.invoke("routing.compare", body, app="codex"), result)
        self.host.invoke("routing.compare", body, app="agy", fail=True)
        self.assertEqual(self.host.invoke("routing.compare", snapshot("gemini"), app="agy")
                         ["policies"], result["policies"])

    def test_untrusted_unknown_stale_and_duplicate_candidates_are_rejected(self):
        body = snapshot()
        for change in [{"id": B}, {"id": "10000000-0000-4000-a000-000000000004"},
                       {"revision": 2}, {"model": "private input"}, {"api_key": "private input"}]:
            altered = snapshot()
            altered["candidates"][0].update(change)
            self.host.invoke("routing.compare", altered, app="codex", fail=True)
            for policy in POLICIES:
                self.assertIn("error", self.process(policy, altered))
        for extra in [{"node": "another"}, {"phase": "apply"}, {"local_node": ""}]:
            self.assertIn("error", self.process("fixed", body, **extra))
        for extra in [{"session_hash": "private input"}, {"messages": ["private input"]},
                      {"authorized": body["authorized"][1:]}]:
            self.assertIn("error", self.process("ordered", {**body, **extra}))

    def test_retry_requires_a_proven_safe_outcome_and_a_new_authorized_route(self):
        body = snapshot()
        rejected = {"id": A, "revision": 1, "state": "rejected",
                    "stream_started": False, "possibly_billed": False}
        for previous in ["unsubmitted", "rejected"]:
            body["attempts"] = [{**rejected, "state": previous}]
            plans = self.host.invoke("routing.compare", body, app="codex")["policies"]
            self.assertEqual([p["decision"] for p in plans], ["stop", "retry", "retry"])
            self.assertTrue(all(c["id"] != A for plan in plans for c in plan["candidates"]))
        for change in [{"state": "unknown"}, {"state": "cancelled"}, {"stream_started": True},
                       {"possibly_billed": True}, {"state": "failed"}, {"state": "success"}]:
            body["attempts"] = [{**rejected, **change}]
            for plan in self.host.invoke("routing.compare", body, app="codex")["policies"]:
                self.assertEqual((plan["decision"], plan["candidates"]), ("stop", []))

    def test_enabling_the_alternatives_does_not_change_explicit_per_application_bindings(self):
        host = self.host
        program = self.root / "probe"
        program.write_text(PROBE)
        program.chmod(0o700)
        host.json("plugin", "install", program, "--trust")
        host.json("plugin", "enable", "route-probe", "--apply")
        self.assertTrue(host.invoke("route.probe", snapshot(), app="codex")["denied"])
        host.json("plugin", "authorize", "route-probe", "--allow", "routing.select", "--apply")

        def active(app="codex"):
            body = snapshot("gemini" if app == "agy" else "chat")
            return host.invoke("route.probe", body, app=app)["policy"]

        self.assertEqual(active(), "fixed")
        for policy in ["routing-ordered", "routing-weighted"]:
            plugin = host.json("plugin", "install", BIN.with_name("agentdrome-" + policy), "--trust")
            self.assertEqual(plugin["missing_grants"], [])
            self.assertEqual(plugin["manifest"]["permissions"], [])
            host.json("plugin", "enable", policy, "--apply")
        self.assertEqual((active(), active("agy")), ("fixed", "fixed"))
        for policy in ["ordered", "weighted", "fixed"]:
            args = ("plugin", "bind", "routing.select", "routing-" + policy, "--app", "codex")
            preview = host.json(*args)["result"]
            self.assertEqual(preview["binding"]["instance"], "default")
            self.assertEqual(preview, host.json(*args, "--apply")["result"])
            self.assertEqual((active(), active("agy")), (policy, "fixed"))
            if policy == "ordered":
                host.json("plugin", "disable", "routing-ordered", "--apply")
                self.assertTrue(host.invoke("route.probe", snapshot(), app="codex")["denied"])
                self.assertEqual(active("agy"), "fixed")
                host.json("plugin", "enable", "routing-ordered", "--apply")
                self.assertEqual(active(), policy)
        host.json("plugin", "authorize", "route-probe", "--apply")
        self.assertTrue(host.invoke("route.probe", snapshot(), app="codex")["denied"])


if __name__ == "__main__":
    unittest.main()
