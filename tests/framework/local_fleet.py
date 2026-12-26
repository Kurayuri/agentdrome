"""A hub and two synthetic agents, with no real provider or account reads."""
import json
import os
import sqlite3
import tempfile
import unittest
from contextlib import closing
from pathlib import Path
from unittest.mock import patch

from support import Host, http, port, until


def native(host):
    for name, text in {
        "mock-codex": """
case "$*" in
    'app-server daemon version') echo '{"status":"stopped","appServerVersion":"synthetic"}' ;;
    *) echo "$*" >> "$HOME/unexpected"; exit 2 ;;
esac
""",
        "mock-agy": """
case "$*" in
    'help login') echo '--status' ;;
    'login --status') echo 'private-client-id'; exit 0 ;;
    *) echo "$*" >> "$HOME/unexpected"; exit 2 ;;
esac
""",
    }.items():
        exe = host.root / name
        exe.write_text("#!/bin/sh\n" + text)
        exe.chmod(0o700)


def row(report, host):
    return next(item for item in report["nodes"] if item["node"]["id"] == host.id)


class FleetOverview(unittest.TestCase):
    def setUp(self):
        storage = tempfile.TemporaryDirectory()
        self.addCleanup(storage.cleanup)
        self.path = storage.name

    def create(self, name, role):
        host = Host(self.path, name, role)
        self.addCleanup(host.stop)
        native(host)
        return host

    def test_standalone_and_disconnected_nodes(self):
        host = self.create("laptop", "standalone")
        report = host.json("fleet")
        self.assertEqual(len(report["nodes"]), 1)
        local = row(report, host)
        self.assertEqual(local["mode"], "live")
        version = host.run("--version").stdout.split()[-1]
        self.assertEqual(local["observation"]["host_version"], version)
        self.assertEqual(host.json("capabilities")["host_version"], version)
        self.assertIsNone(local["comparison"])
        self.assertFalse(local["observation"]["partial"])
        self.assertTrue(local["observation"]["at"] > 0)
        readings = {(e["app"], e["instance"], e["kind"]): e for e in local["observation"]["entries"]}
        self.assertEqual(readings[("codex", "default", "runtime")]["subject"], "daemon")
        self.assertEqual(readings[("codex", "default", "runtime")]["status"], "stopped")
        self.assertEqual(readings[("agy", "default", "runtime")]["subject"], "hub")
        self.assertEqual(readings[("agy", "default", "account")]["status"], "authenticated")
        self.assertEqual(readings[("agy", "default", "account")]["subject"], "cli")
        self.assertEqual(readings[("codex", "desktop", "runtime")]["subject"], "desktop")
        self.assertEqual(readings[("agy", "desktop", "runtime")]["subject"], "desktop")
        self.assertNotIn("private-client-id", json.dumps(report))
        self.assertFalse((host.root / "unexpected").exists())
        self.assertEqual(host.invoke("telemetry.quota")["observations"], [])

    def test_only_authorized_online_targets_are_queried_and_history_survives_restart(self):
        hub = self.create("center", "hub")
        first = self.create("first", "node")
        second = self.create("second", "node")
        first.json("plugin", "disable", "antigravity", "--apply")
        bind = "127.0.0.1:" + str(port())
        for worker in [first, second]:
            hub.pair(worker)
            worker.pair(hub, "wss://" + bind)
        hub.start("--peer-listen", bind)
        early = hub.json("fleet")
        self.assertEqual(row(early, first)["mode"], "unknown")
        self.assertIsNone(row(early, first)["observation"])
        for worker in [first, second]:
            worker.start()
            until(lambda: hub.online(worker), "both peers")
        hub.run("--node", first.id, "fleet", fail=True)
        report = hub.json("fleet")
        self.assertEqual(len(report["nodes"]), 3)
        self.assertTrue(all(item["mode"] == "live" for item in report["nodes"]))
        version = hub.run("--version").stdout.split()[-1]
        self.assertTrue(all(item["observation"]["host_version"] == version for item in report["nodes"]))
        self.assertTrue(row(report, first)["comparison"]["host_match"])
        target = "runtime.status/agy/default"
        changed = {item["target"]: item for item in row(report, first)["comparison"]["changes"]}
        self.assertEqual(changed[target]["hub"], {"state": "ready", "versions": [1]})
        self.assertEqual(changed[target]["node"], {"state": "disabled", "versions": [1]})
        self.assertNotIn(target, [c["target"] for c in row(report, second)["comparison"]["changes"]])
        with closing(sqlite3.connect(hub.home / "host.sqlite3")) as db:
            saved = db.execute("SELECT v FROM kv WHERE k='fleet.observations.v1'").fetchone()[0]
        self.assertNotIn("public", json.loads(saved)[hub.id])
        for hidden in ("runtime.diagnostics", "runtime.launch", "account.resolve", "private-client-id",
                       "input_schema", "output_schema", "grants", "synthetic"):
            self.assertNotIn(hidden, saved)
            self.assertNotIn(hidden, json.dumps(report))
        restricted = row(first.json("fleet"), hub)
        self.assertEqual(restricted["mode"], "restricted")
        self.assertIsNone(restricted["observation"])
        self.assertIsNone(restricted["comparison"])
        self.assertEqual(http(hub.base, "/api/v1/fleet?node=" + first.id, hub.endpoint["web"])[0], 400)
        self.assertEqual(http(hub.base, "/api/v1/fleet", hub.endpoint["cli"])[0], 401)
        observed = row(report, first)["observation"]
        first.stop()
        until(lambda: not hub.online(first), "disconnected first peer")
        code, _, body = http(hub.base, "/api/v1/fleet", hub.endpoint["web"])
        self.assertEqual(code, 200)
        cached = json.loads(body)
        self.assertEqual(row(cached, first)["mode"], "historical")
        self.assertEqual(row(cached, first)["observation"], observed)
        self.assertEqual(row(cached, second)["mode"], "live")
        # Recompute against the current hub, retaining the peer's original
        # observation and time while disconnected.
        hub.json("plugin", "disable", "antigravity", "--apply")
        adjusted = row(hub.json("fleet"), first)
        self.assertEqual(adjusted["mode"], "historical")
        self.assertEqual(adjusted["observation"], observed)
        self.assertNotIn(target, [c["target"] for c in adjusted["comparison"]["changes"]])
        self.assertIn("offline", hub.invoke("runtime.stop", app="codex", target=first.id,
                                            apply=True, fail=True))
        hub.stop()
        hub.start("--peer-listen", bind)
        self.assertEqual(row(hub.json("fleet"), first)["observation"], observed)
        first.start()
        until(lambda: hub.online(first), "reconnected first peer")
        self.assertEqual(row(hub.json("fleet"), first)["mode"], "live")
        for host in [first, second, hub]:
            self.assertFalse((host.root / "unexpected").exists())
            self.assertFalse(any(item["capability"] in ("runtime.stop", "quota.collect", "telemetry.sync")
                                 for item in host.json("audit")["entries"]))

    @unittest.skipUnless(os.getenv("AGENTDROME_OLD_HOST"), "set AGENTDROME_OLD_HOST to the 0.1.1 binary")
    def test_legacy_peer_does_not_report_a_host_version(self):
        hub = self.create("center", "hub")
        with patch("support.BIN", Path(os.environ["AGENTDROME_OLD_HOST"]).resolve(strict=True)):
            legacy = self.create("legacy", "node")
        bind = "127.0.0.1:" + str(port())
        hub.pair(legacy)
        legacy.pair(hub, "wss://" + bind)
        hub.start("--peer-listen", bind)
        legacy.start()
        until(lambda: hub.online(legacy), "legacy peer online")
        self.assertNotIn("host_version", hub.json("--node", legacy.id, "capabilities"))
        old = row(hub.json("fleet"), legacy)
        self.assertEqual(old["mode"], "live")
        self.assertIsNone(old["observation"]["host_version"])
        self.assertIsNone(old["comparison"]["host_match"])
        self.assertGreater(old["comparison"]["total"], 0)
        self.assertFalse((legacy.root / "unexpected").exists())


if __name__ == "__main__":
    unittest.main()
