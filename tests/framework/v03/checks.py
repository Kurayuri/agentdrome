"""Compare the two local builtin checks against their standalone v1 programs."""
import argparse
from contextlib import closing
from copy import deepcopy
import hashlib
import json
import os
from pathlib import Path
from shlex import quote
import sqlite3
import subprocess
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from support import BIN, ROOT, Host, port, until
from checks import CHECKS, PRIVATE, detection, windows


OPTIONS = argparse.ArgumentParser(add_help=False)
OPTIONS.add_argument("--baseline", type=Path, default=os.getenv("AGENTDROME_BASELINE_DIR"))
OPTIONS.add_argument("--trace", action="store_true", help="also trace cold Linux host invocations")
ARGS, REST = OPTIONS.parse_known_args()
PROGRAMS = Path(os.getenv("AGENTDROME_TEST_PROGRAMS", BIN.parent)).resolve()
REFERENCE = ARGS.baseline.resolve() if ARGS.baseline else PROGRAMS


def kicker_cases():
    yield "initial", windows()
    for age in (-1, 0, 300, 301):
        yield f"age {age}", {**windows(), "observed_at": 1000 - age}
    for tolerance, drift in [(0, 1), (60, -61), (60, -60), (60, 60), (60, 61),
                             (3600, 3600), (3600, 3601)]:
        body = windows()
        body["previous"] = [{"key": "codex.primary", "reset_at": 5000}]
        body["metrics"][0]["reset_at"] += drift
        body["tolerance_seconds"] = tolerance
        yield f"tolerance {tolerance} drift {drift}", body
    for offset in (0, 1):
        yield f"missing anchor {offset}", {
            **windows(), "previous": [{"key": "missing.primary", "reset_at": 940 + offset}]}
    for key, value in [("percent", 1e-9), ("percent", 100), ("reset_at", 1000),
                       ("reset_at", 1001), ("key", "codex.secondary"), ("label", " ")]:
        body = windows()
        body["metrics"][0][key] = value
        yield f"{key} {value}", body
    body = windows()
    body["metrics"] = [{**body["metrics"][0], "key": f"limit-{n}.primary"} for n in range(128)]
    yield "maximum windows", body


def report_cases():
    yield "different model", detection()
    for threshold in (0.9, 0.9001):
        yield f"confidence {threshold}", {
            **detection(), "min_confidence": threshold, "expected_models": ["TEST-B"]}
    for key, value in [("cancelled", True), ("error", PRIVATE), ("schema", "unknown"),
                       ("completed_rounds", 3), ("rounds", [])]:
        data = detection()
        data["report"][key] = value
        yield key, data
    for key, value in [("error", PRIVATE), ("samples", []),
                       ("samples", [{"state": "failed", "output": PRIVATE}]),
                       ("analysis", {"used_outputs": 1, "decision": "not_model", "results": []})]:
        data = detection()
        data["report"]["rounds"][0][key] = value
        yield f"round {key}", data
    for name, value in [("used_outputs", 0), ("probability_status", "unknown"),
                        ("prediction", PRIVATE), ("results", []), ("probability", 1.2)]:
        data = detection()
        data["report"]["rounds"][0]["analysis"][name] = value
        yield f"analysis {name}", data
    for count in (128, 129):
        data = detection()
        data["report"]["rounds"] *= count
        yield f"{count} rounds", data
    for count in (1024, 1025):
        data = detection()
        data["report"]["rounds"][0]["samples"] *= count
        data["report"]["request"]["count"] = count
        yield f"{count} samples", data
    for count in (1, 2):
        data = detection()
        unrelated = deepcopy(data["report"])
        unrelated["request"]["model"] = "other"
        data["report"] = {"schema": "fpd-detection-batch-v1",
                          "results": [unrelated] + [data["report"]] * count}
        yield f"batch with {count} matches", data
    yield "duplicate expectation", {**detection(), "expected_models": ["a", "A"]}


def process(directory, home, name, body=None, **target):
    frame = {"jsonrpc": "2.0", "method": "manifest", "id": 1, "params": {}}
    if body is not None:
        frame["method"] = "invoke"
        frame["params"] = {"node": "here", "local_node": "here", "capability": CHECKS[name],
                           "app": "codex", "instance": "default", "phase": "query",
                           "input": body, **target}
    run = subprocess.run(
        [directory / ("agentdrome-" + name)], input=json.dumps(frame) + "\n", cwd=home,
        env={"HOME": home, "AGENTDROME_HOME": home, "AGENTDROME_PLUGIN_DATA": home,
             "AGENTDROME_HOST": home / "no-host"}, timeout=5, text=True, capture_output=True, check=True)
    if PRIVATE in run.stdout + run.stderr or list(home.iterdir()):
        raise AssertionError("The standalone interpreter exposed input or wrote local files")
    # A callback would add another frame or leave the process waiting for input.
    reply = json.loads(run.stdout)
    if reply.get("id") != 1 or reply.get("jsonrpc") != "2.0" or "method" in reply:
        raise AssertionError("Unexpected standalone reply")
    return reply


def schedule(host):
    uri = (host.home / "host.sqlite3").as_uri() + "?mode=ro"
    with closing(sqlite3.connect(uri, uri=True)) as db:
        return db.execute("SELECT k,v FROM kv WHERE k LIKE 'probes.%' "
                          "OR k LIKE 'management.schedule.%' ORDER BY k").fetchall()


class LocalChecks(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        if ARGS.baseline:
            cls.inventory = json.loads((ROOT / "docs/v0.3/baseline-inventory.json").read_text())
            for name in CHECKS:
                program = REFERENCE / ("agentdrome-" + name)
                digest = hashlib.sha256(program.read_bytes()).hexdigest()
                if digest != cls.inventory["programs"][program.name]["sha256"]:
                    raise AssertionError("Expected the frozen R01 program for " + name)

    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.home = Path(temp.name) / "standalone"
        self.home.mkdir()
        self.host = Host(temp.name, "target", "node")
        self.addCleanup(self.host.stop)
        self.marker = self.host.root / "unexpected-launch"
        trap = self.host.root / "mock-client"
        trap.write_text(f"#!/bin/sh\n: > {quote(str(self.marker))}\nexit 1\n")
        trap.chmod(0o700)
        self.host.env.update(AGENTDROME_CODEX_BIN=str(trap), AGENTDROME_LMFPD_BIN=str(trap))
        self.addCleanup(self.assert_no_launch)

    def assert_no_launch(self):
        self.assertFalse(self.marker.exists(), "A check started a native program")

    def reference(self, name, body=None, **target):
        return process(REFERENCE, self.home, name, body, **target)

    def test_local_only_manifests_match_the_process_contract(self):
        plugins = {p["manifest"]["id"]: p for p in self.host.json("plugin", "list")}
        for name, capability in CHECKS.items():
            plugin = plugins[name]
            self.assertTrue(plugin["builtin"])
            self.assertEqual((plugin["source"], plugin["execution"], plugin["status"]),
                             ("distribution", "builtin", "ready"))
            self.assertEqual(plugin["grants"], [])
            original = self.reference(name)["result"]
            if ARGS.baseline:
                raw = json.dumps(original, sort_keys=True, separators=(",", ":")).encode()
                metadata = self.inventory["programs"]["agentdrome-" + name]
                self.assertEqual(hashlib.sha256(raw).hexdigest(), metadata["manifest_sha256"])
            manifest = plugin["manifest"]
            self.assertEqual(manifest, {**original, "version": manifest["version"]})
            self.assertEqual(manifest["permissions"], [])
            self.assertEqual(manifest["requires"], [])
            self.assertEqual([(c["id"], c["visibility"], c["effect"])
                              for c in manifest["capabilities"]], [(capability, "local", "read")])

    def test_offline_results_and_refusals_match_without_creating_probe_work(self):
        host = self.host.start()
        before = schedule(host)
        for name, cases in [("kicker", kicker_cases), ("lmfpd", report_cases)]:
            for label, body in cases():
                with self.subTest(plugin=name, case=label):
                    reference = self.reference(name, body)
                    if "error" in reference:
                        message = host.invoke(CHECKS[name], body, app="codex", fail=True)
                        self.assertIn(reference["error"]["message"], message)
                        self.assertNotIn(PRIVATE, message)
                    else:
                        result = host.invoke(CHECKS[name], body, app="codex")
                        self.assertFalse(result["network"])
                        self.assertEqual(result, reference["result"])
                        self.assertNotIn(PRIVATE, json.dumps(result))
        self.assertEqual(schedule(host), before)
        self.assertNotIn(PRIVATE, json.dumps(host.json("audit")))

    def test_other_instances_and_paired_remote_callers_cannot_use_checks(self):
        node = self.host
        hub = Host(node.root.parent, "hub", "hub")
        self.addCleanup(hub.stop)
        address = "127.0.0.1:" + str(port())
        hub.pair(node)
        node.pair(hub, "wss://" + address)
        hub.start("--peer-listen", address)
        node.start()
        until(lambda: hub.online(node), "target connected")
        before = schedule(node)
        for name, body in [("kicker", windows()), ("lmfpd", detection())]:
            for wrong in [{"instance": "custom"}, {"app": "agy"}, {"node": "peer"},
                          {"phase": "preview"}, {"phase": "apply"}]:
                self.assertIn("error", self.reference(name, body, **wrong))
            for option in [("--app", "codex", "--instance", "custom"), ("--app", "agy")]:
                denied = node.run("invoke", CHECKS[name], *option, "--input", "-",
                                  stdin=json.dumps(body), fail=True)
                self.assertIn("unavailable", denied.stderr)
                self.assertNotIn(PRIVATE, denied.stderr + denied.stdout)
            denied = hub.invoke(CHECKS[name], body, app="codex", target=node.id, fail=True)
            self.assertIn("forbidden", denied)
            self.assertNotIn(PRIVATE, denied)
        self.assertEqual(schedule(node), before)

    if ARGS.trace:
        def test_cold_host_does_not_spawn_children_or_contact_network(self):
            for name, body in [("kicker", windows()), ("lmfpd", detection())]:
                trace = self.host.root / (name + ".trace")
                result = subprocess.run(
                    ["strace", "-f", "-qq", "-e", "trace=execve,execveat,connect,sendto,sendmsg",
                     "-o", trace, *self.host.command, "invoke", CHECKS[name], "--app", "codex",
                     "--input", "-"], env=self.host.env, cwd=self.host.root, input=json.dumps(body),
                    text=True, capture_output=True, check=True, timeout=30)
                self.assertFalse(json.loads(result.stdout)["result"]["network"])
                events = trace.read_text().splitlines()
                self.assertEqual(sum("execve" in event for event in events), 1)
                self.assertFalse(any("AF_INET" in event for event in events))


if __name__ == "__main__":
    unittest.main(argv=[sys.argv[0], *REST])
