"""Optional rolling upgrade with two actual v1 or v2 producers.

No original state directory is opened. Only the binaries and plugins of the
old distribution are needed. Both sites use synthetic metering data.

Set AGENTDROME_OLD_HOST to the absolute path of the 0.1.1 executable and run
python3 -B tests/framework/stress/upgrade.py --bin /path/to/new/agentdrome -v
Use --v2-source when AGENTDROME_OLD_HOST points to the 0.2.0 executable.
"""
import json
import os
from pathlib import Path
import sqlite3
import sys
import tempfile
import unittest
from contextlib import closing
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from managed_usage import transcript
from replacement import sessions
from support import BIN, Host, port, until

V2_SOURCE = "--v2-source" in sys.argv


def queued(host):
    with closing(sqlite3.connect(host.home / "data/sync/delivery.db")) as db:
        return db.execute("SELECT id,node,app,lane,body,hub_id FROM outbox ORDER BY id").fetchall()


def pending(host):
    return sum(host.invoke("telemetry.health", app=app)["pending"] for app in ("codex", "agy"))


def rows(host, node):
    history = host.invoke("telemetry.history", {"node": node.id})["records"]
    keys = ("app", "id", "revision", "input", "output", "cache_read", "cache_write", "cost_usd", "cost_kind")
    return sorted(tuple(record.get(key) for key in keys) for record in history)


def evidence(host, node):
    records = host.invoke("telemetry.history", {"node": node.id})["records"]
    return {(row["app"], row["id"]): (row.get("metadata_v2"), row.get("quote_v2")) for row in records}


@unittest.skipUnless(os.getenv("AGENTDROME_OLD_HOST"), "requires an earlier release")
class RollingUpgrade(unittest.TestCase):
    def test_inventory_commands_and_identity_across_a_stopped_upgrade(self):
        """Exercise the upgrade guide without touching a user's service manager."""
        old = Path(os.environ["AGENTDROME_OLD_HOST"]).resolve(strict=True)
        self.assertNotEqual(old, BIN)
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        with patch("support.BIN", old):
            hub = Host(tmp.name, "inventory", "hub")
            worker = Host(tmp.name, "offline", "node")
        self.addCleanup(hub.stop)
        hub.pair(worker)
        hub.start()
        self.assertIn(worker.id, {row["id"] for row in hub.json("nodes")})
        for command in [("status",), ("plugin", "list"), ("capabilities",),
                        ("invoke", "telemetry.summary")]:
            hub.json(*command)
        self.assertIn("stopped host", hub.run("pair", "list", fail=True).stderr)
        hub.stop()
        before = hub.json("pair", "export", str(hub.root / "before.json"))
        self.assertEqual(before["id"], hub.id)
        self.assertRegex(before["fingerprint"], r"^[0-9a-f]{64}$")

        hub.command[0] = str(BIN)
        after = hub.json("pair", "export", str(hub.root / "after.json"))
        self.assertEqual(after["fingerprint"], before["fingerprint"])
        self.assertEqual(after["id"], before["id"])
        hub.start()
        for command in [("plugin", "doctor"), ("capabilities",), ("collection", "status"),
                        ("quota", "status"), ("fleet",)]:
            hub.json(*command)
        for app in ("codex", "agy"):
            hub.invoke("telemetry.health", {"diagnostics": True}, app=app)
            hub.json("proxy", "history", app)
        for channel in ("sessions", "gateway"):
            self.assertEqual(hub.invoke("telemetry.summary", {"channel": channel})["requests"], 0)

    def test_hub_first_then_one_old_one_new_node(self):
        old = Path(os.environ["AGENTDROME_OLD_HOST"]).resolve(strict=True)
        self.assertNotEqual(old, BIN)
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        with patch("support.BIN", old):
            hub = Host(tmp.name, "hub", "hub")
            nodes = [Host(tmp.name, n, "node") for n in ["worker-1", "worker-2"]]
        for host in (hub, *nodes):
            self.addCleanup(host.stop)
        address = f"127.0.0.1:{port()}"
        baseline = {}
        original = {}
        for n in nodes:
            hub.pair(n)
            n.pair(hub, "wss://" + address)
            sessions(n)
            transcript("agy", n.root / ".gemini", "first")
            n.quota_plugin()
            rate = {"model": "fixture", "input": "2", "output": "8", "cache_read": "1"}
            n.invoke("pricing.save", rate, apply=True)
            n.invoke("telemetry.sync", app="codex", apply=True)
            n.invoke("telemetry.sync", {"quota": False}, app="agy", apply=True)
            baseline[n.id] = rows(n, n)
            self.assertEqual(len(baseline[n.id]), 3)
            self.assertTrue(any(row[-2] and float(row[-2]) > 0 for row in baseline[n.id]))
            self.assertEqual(pending(n), 3)
            self.assertEqual(len(queued(n)), 3)
            pending_json = json.dumps(queued(n))
            if V2_SOURCE:
                self.assertIn("metadata_v2", pending_json)
                self.assertIn("quote_v2", pending_json)
                original[n.id] = evidence(n, n)
                self.assertEqual(len(original[n.id]), 3)
                self.assertTrue(any(meta and quote for meta, quote in original[n.id].values()))
            else:
                self.assertNotIn("metadata_v2", pending_json)

        # Start the upgraded reader first. One node keeps its old writer, the
        # other reopens existing queues and scanner state with the new host.
        legacy, canary = nodes
        before = queued(canary)
        hub.command[0] = canary.command[0] = str(BIN)
        self.assertEqual(rows(canary, canary), baseline[canary.id])
        self.assertEqual(pending(canary), 3)
        self.assertEqual(queued(canary), before)
        hub.start("--peer-listen", address)
        for n in nodes:
            n.start()
            until(lambda: hub.online(n), "paired node reconnects")
            until(lambda: pending(n) == 0, "mixed-version acknowledgement", seconds=40)
            self.assertEqual(rows(hub, n), baseline[n.id])
            if V2_SOURCE:
                self.assertEqual(evidence(hub, n), original[n.id])
            self.assertEqual(len(hub.invoke("telemetry.quota", {"node": n.id})["observations"]), 1)

        # A cold restart with the same directory must keep the original
        # destination and effective manual pricing when it upgrades too.
        legacy.stop()
        legacy.command[0] = str(BIN)
        legacy.start()
        until(lambda: hub.online(legacy), "second upgraded node reconnects")
        for n in nodes:
            n.invoke("telemetry.sync", {"quota": False}, app="codex", apply=True)
            n.invoke("telemetry.sync", {"quota": False}, app="agy", apply=True)
            self.assertEqual(rows(n, n), baseline[n.id])
            if V2_SOURCE:
                self.assertEqual(evidence(n, n), original[n.id])
            sessions(n, count=3)
            n.invoke("telemetry.sync", {"quota": False}, app="codex", apply=True)
            until(lambda: pending(n) == 0, "deliver a new v2 record", seconds=40)
            local = rows(n, n)
            self.assertEqual(len(local), 4)
            self.assertTrue(set(baseline[n.id]).issubset(local))
            self.assertEqual(rows(hub, n), local)
            self.assertEqual(len({row[-2] for row in local if row[0] == "codex"}), 1)
            self.assertEqual(len(hub.invoke("telemetry.quota", {"node": n.id})["observations"]), 1)
            # Compare the actual v2 payload too. The compact v1 projection in
            # rows() would also match if a relay dropped all the new evidence.
            old_ids = {(r[0], r[1]) for r in baseline[n.id]}
            recent = []
            for site in (n, hub):
                history = site.invoke("telemetry.history", {"node": n.id})["records"]
                (new,) = [r for r in history if (r["app"], r["id"]) not in old_ids]
                self.assertTrue(new["metadata_v2"])
                self.assertTrue(new["quote_v2"])
                recent.append(new)
            self.assertEqual(*recent)
        self.assertEqual(hub.invoke("telemetry.summary")["requests"], 8)


if __name__ == "__main__":
    if V2_SOURCE:
        sys.argv.remove("--v2-source")
    unittest.main()
