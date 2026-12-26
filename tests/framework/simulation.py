"""No account, network or running service. Exercise the SDK binary and disposable CLI."""
from copy import deepcopy
import json
from pathlib import Path
import subprocess
import tempfile
import unittest
import uuid

from support import BIN, Host


def example(protocol="chat"):
    public = {"protocol": protocol, "health": "healthy", "model": "demo", "intents": ["general"]}
    request = {"protocol": protocol, "model": "demo", "alternatives": ["code-model"],
               "intent": "code", "input": 100, "output": 25}
    return {
        "version": 1, "fixed": 1,
        "pools": [{"id": 1, "since": 0, "spent": 0, "remaining": 125, "reset_at": 900}],
        "candidates": [
            {**public, "id": 1, "health": "unhealthy", "rates": {"input": "3", "output": "4"}},
            {**public, "id": 2, "rates": {"input": "1", "output": "2"}},
            {**public, "id": 3, "model": "code-model", "intents": ["code"], "pool_id": 1},
        ],
        "requests": [{**request, "at": 100}, {**request, "at": 101}],
    }


class Simulation(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.temp = temp.name
        self.h = Host(self.temp, "sandbox", "standalone")
        self.program = BIN.with_name("agentdrome-simulation")
        info = next((p for p in self.h.json("plugin", "list")
                     if p["manifest"]["id"] == "simulation"), None)
        if info is None:
            info = self.h.json("plugin", "install", self.program, "--trust")
        if not info["enabled"]:
            self.h.json("plugin", "enable", "simulation", "--apply")
        self.manifest = info["manifest"]

    def process(self, body, **scope):
        params = {"capability": "simulation.compare", "app": "codex", "instance": "default",
                  "node": "n", "local_node": "n", "input": body, "phase": "query", **scope}
        frame = {"jsonrpc": "2.0", "id": "fixture", "method": "invoke", "params": params}
        with tempfile.TemporaryDirectory(dir=self.temp) as home:
            result = subprocess.run(
                [self.program], input=json.dumps(frame) + "\n", cwd=home, capture_output=True,
                env={"HOME": home, "AGENTDROME_HOME": home,
                     "AGENTDROME_HOST": "test", "AGENTDROME_PLUGIN_DATA": home},
                text=True, timeout=10, check=True)
            self.assertEqual(list(Path(home).iterdir()), [])
        self.assertEqual(len(result.stdout.splitlines()), 1, "unexpected SDK callback")
        self.assertNotIn("private input", result.stdout + result.stderr)
        return json.loads(result.stdout)

    def simulate(self, body, **options):
        return self.h.invoke("simulation.compare", body, app=options.pop("app", "codex"), **options)

    def test_matches_executable_and_does_not_replace_production_routing(self):
        self.assertEqual(self.manifest["permissions"], [])
        self.assertEqual(self.manifest["requires"], [])
        self.assertEqual([(c["id"], c["visibility"], c["effect"])
                          for c in self.manifest["capabilities"]],
                         [("simulation.compare", "local", "read")])
        body = example()
        result = self.simulate(body)
        self.assertFalse(result["network"])
        self.assertEqual(result, self.process(body)["result"])
        self.assertEqual(result, self.simulate(body))
        self.assertEqual(result, self.simulate(example("gemini"), app="agy"))
        self.assertEqual(result, self.simulate(example("anthropic")))
        self.assertEqual(result, self.simulate(example("responses")))
        plans = result["policies"]
        self.assertEqual([p["policy"] for p in plans], ["fixed", "ordered", "adaptive"])
        self.assertEqual([p["switches"] for p in plans], [0, 0, 1])
        self.assertEqual([p["estimated_usd"] for p in plans], ["0.0008", "0.0003", "0.00015"])
        self.assertEqual([p["unknown_requests"] for p in plans], [0, 0, 1])
        self.assertIsNone(plans[2]["decisions"][0]["estimated_usd"])
        self.assertEqual(plans[2]["decisions"][1]["candidates"][2]["reason"], "quota_insufficient")
        self.assertEqual([d["provider_id"] for d in plans[2]["decisions"]], [3, 2])

        # Check each baseline directly against the installed G04 comparison.
        grants = [{"id": str(uuid.UUID(int=c["id"])), "revision": 1} for c in body["candidates"]]
        routes = [{**g, "model": c["model"], "protocol": c["protocol"], "health": c["health"]}
                  for g, c in zip(grants, body["candidates"])]
        snap = {"version": 1, "protocol": "chat", "model": "demo", "now": 100,
                "fixed": grants[0]["id"], "authorized": grants, "candidates": routes}
        original = self.h.invoke("routing.compare", snap, app="codex")
        for i, plan in enumerate(original["policies"][:2]):
            selected = plan["candidates"][0]
            decision = plans[i]["decisions"][0]
            self.assertEqual(decision["provider_id"], uuid.UUID(selected["id"]).int)
            self.assertEqual(decision["reason"], selected["reason"])
        self.h.json("plugin", "disable", "simulation", "--apply")
        self.simulate(body, fail=True)
        self.assertEqual(original, self.h.invoke("routing.compare", snap, app="codex"))
        self.h.json("plugin", "enable", "simulation", "--apply")
        self.assertEqual(self.simulate(body), result)

    def test_rejects_foreign_scope_and_raw_input_without_echo_or_callbacks(self):
        body = example()
        for options in [{"node": "peer"}, {"local_node": ""}, {"instance": "work"},
                        {"phase": "apply"}, {"capability": "routing.select"}, {"app": "agy"}]:
            self.assertIn("error", self.process(body, **options))
        for path, value in [
            (("requests", 0, "messages"), ["private input"]),
            (("requests", 0, "intent"), "private input"),
            (("requests", 0, "intent"), {"code": None}),
            (("candidates", 1, "intents"), [{"general": None}]),
            (("requests", 1, "at"), 1),
            (("requests", 1, "alternatives"), ["demo"]),
            (("candidates", 0, "api_key"), "private input"),
            (("candidates", 0, "base_url"), "private input"),
            (("candidates", 0, "model"), "private input"),
            (("candidates", 0, "rates"), {"input": "private input"}),
            (("candidates", 0, "id"), 2),
            (("candidates", 2, "pool_id"), 8),
            (("script",), "private input"),
        ]:
            bad = deepcopy(body)
            target = bad
            for part in path[:-1]:
                target = target[part]
            target[path[-1]] = value
            self.assertIn("error", self.process(bad))
            self.assertNotIn("private input", self.simulate(bad, fail=True))

    def test_maximum_batch_is_bounded_and_reproducible(self):
        body = example()
        maximum = {"input": 10**9, "output": 10**9, "cache_read": 10**9, "cache_write": 10**9}
        prices = {name: "9999999.999999999999" for name in maximum}
        models = ["demo-" + str(i) for i in range(8)]
        body["candidates"] = [{**body["candidates"][1], "id": i + 1, "model": name, "rates": prices}
                              for i, name in enumerate(models)]
        body["requests"] = [{**body["requests"][0], **maximum, "model": models[0],
                             "alternatives": models[1:], "at": i} for i in range(128)]
        result = self.simulate(body)
        self.assertEqual(result, self.process(body)["result"])
        for plan in result["policies"]:
            self.assertEqual(plan["selected"], 128)
            self.assertEqual(plan["unknown_requests"], 0)
            self.assertEqual(plan["estimated_usd"], "5119999999999.999999488")
        body["requests"].append(body["requests"][-1])
        self.simulate(body, fail=True)


if __name__ == "__main__":
    unittest.main()
