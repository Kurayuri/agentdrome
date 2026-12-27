"""Offline Codex checks with synthetic records, no upstream and no model clients."""
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

from support import BIN, Host


PRIVATE = "unreviewed private text"
CHECKS = {"kicker": "kicker.check", "lmfpd": "lmfpd.inspect"}
# The v1 oracles may live outside an extracted release. They must never
# become an implicit installation source for the host under test.
PROGRAMS = Path(os.getenv("AGENTDROME_TEST_PROGRAMS", BIN.parent)).resolve(strict=True)


def windows():
    return {
        "now": 1000, "observed_at": 950, "previous": [],
        "metrics": [
            {"key": "codex.primary", "label": PRIVATE, "percent": 0, "reset_at": 5000,
             "unit": None, "used": None, "remaining": None, "total": None},
            {"key": "codex.secondary", "label": "Weekly", "percent": 1.5, "reset_at": 9000},
        ],
    }


def detection():
    return {
        "requested_model": "test-a", "expected_models": [],
        "report": {
            "schema": "fpd-detection-v1", "request": {"model": "test-a", "count": 1},
            "rounds": [{
                "samples": [{"state": "complete", "output": PRIVATE}],
                "analysis": {
                    "prediction": "test-b", "probability": 0.9,
                    "probability_status": "reference_calibrated", "used_outputs": 1,
                    "evidence": {"reason": PRIVATE},
                    "results": [{"model": "test-b", "probability": 0.9, "score": 12.4}],
                },
            }],
        },
    }


class Checks(unittest.TestCase):
    def process(self, name, data, **changes):
        params = {"capability": CHECKS[name], "node": "local", "local_node": "local",
                  "app": "codex", "instance": "default", "phase": "query", "input": data,
                  **changes}
        frame = {"jsonrpc": "2.0", "method": "invoke", "id": 1, "params": params}
        with tempfile.TemporaryDirectory() as home:
            run = subprocess.run(
                [PROGRAMS / ("agentdrome-" + name)], input=json.dumps(frame) + "\n",
                cwd=home, text=True, capture_output=True, timeout=5, check=True,
                env={"HOME": home, "AGENTDROME_HOME": home, "AGENTDROME_PLUGIN_DATA": home,
                     "AGENTDROME_HOST": str(Path(home) / "no-host")},
            )
            self.assertEqual(list(Path(home).iterdir()), [])
        self.assertEqual(len(run.stdout.splitlines()), 1)
        self.assertNotIn(PRIVATE, run.stderr + run.stdout)
        return json.loads(run.stdout)

    def test_scope_and_no_callbacks_or_files(self):
        for name, data in [("kicker", windows()), ("lmfpd", detection())]:
            with self.subTest(plugin=name):
                result = self.process(name, data)["result"]
                self.assertFalse(result["network"])
                for bad in [{"node": "peer"}, {"local_node": ""}, {"app": "agy"},
                            {"instance": "custom"}, {"phase": "apply"}, {"phase": "preview"},
                            {"input": {**data, PRIVATE: PRIVATE}}]:
                    self.assertIn("error", self.process(name, data, **bad))

    def test_reject_incomplete_observations_and_never_infer_a_failed_run(self):
        for field, value in [("key", "wallet"), ("percent", None), ("reset_at", 1000),
                             ("remaining", 0), ("key", "codex.primary")]:
            data = windows()
            data["metrics"][1][field] = value
            self.assertIn("error", self.process("kicker", data))
        for field, value in [("samples", []), ("error", PRIVATE)]:
            data = detection()
            data["report"]["rounds"][0][field] = value
            result = self.process("lmfpd", data)["result"]
            self.assertEqual(result["status"], "inconclusive")
            self.assertIsNone(result["predicted_model"])
        data = detection()
        data["report"]["rounds"][0]["analysis"]["prediction"] = PRIVATE
        self.assertEqual(self.process("lmfpd", data)["result"]["status"], "inconclusive")

    def test_independent_install_disable_and_restart(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        host = Host(tmp.name, "checks", "standalone")
        self.addCleanup(host.stop)
        installed = {p["manifest"]["id"]: p for p in host.json("plugin", "list")}
        for name, action in CHECKS.items():
            plugin = installed.get(name)
            if not plugin and PROGRAMS == BIN.parent:
                # Also run against a development host built before registration.
                plugin = host.json("plugin", "install", BIN.with_name("agentdrome-" + name), "--trust")
            self.assertIsNotNone(plugin, f"Missing checker registration: {name}")
            manifest = plugin["manifest"]
            self.assertEqual(manifest["apps"], ["codex"])
            self.assertEqual(manifest["instances"], ["default"])
            self.assertEqual(manifest["permissions"], [])
            self.assertEqual(manifest["requires"], [])
            self.assertEqual([(c["id"], c["effect"], c["visibility"]) for c in manifest["capabilities"]],
                             [(action, "read", "local")])
            if not plugin["enabled"]:
                host.json("plugin", "enable", name, "--apply")

        # CLI invocations each start a fresh local process. Only the caller's
        # anchors cross that boundary. No read ever schedules or runs a job.
        def check(name, data):
            result = host.invoke(CHECKS[name], data, app="codex")
            self.assertEqual(result, self.process(name, data)["result"])
            return result

        body = windows()
        first = check("kicker", body)
        self.assertEqual(first["candidates"], [{"key": "codex.primary", "reset_at": 5000}])
        body["previous"] = first["windows"]
        body["metrics"][0]["reset_at"] += 60
        body["metrics"][1]["percent"] = 0
        second = check("kicker", body)
        self.assertEqual(second["windows"], first["windows"])
        self.assertEqual(second["candidates"], [])
        host.invoke("kicker.check", body, app="agy", fail=True)
        host.invoke("kicker.check", {**body, "observed_at": 699}, app="codex", fail=True)
        host.json("plugin", "disable", "kicker", "--apply")
        host.invoke("kicker.check", body, app="codex", fail=True)

        report = detection()
        self.assertEqual(check("lmfpd", report)["status"], "mismatch")
        report["min_confidence"] = 0.91
        self.assertEqual(check("lmfpd", report)["reason"], "low_confidence")
        host.json("plugin", "disable", "lmfpd", "--apply")
        host.invoke("lmfpd.inspect", report, app="codex", fail=True)

        host.json("plugin", "enable", "kicker", "--apply")
        self.assertEqual(check("kicker", body), second)
        host.invoke("lmfpd.inspect", report, app="codex", fail=True)


if __name__ == "__main__":
    unittest.main()
