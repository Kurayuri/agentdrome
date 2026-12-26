"""Ledger retention with disposable loopback hosts. No real state or upstream."""
from contextlib import closing
import os
from pathlib import Path
import sqlite3
import tempfile
import unittest
from unittest.mock import patch

from replacement import sessions
from support import BIN, EXAMPLES, Host, port, until

DAY = 86400
START = 1700000000 // DAY * DAY


def command(node, mode):
    return ("ledger", "maintain", "--node-id", node.id, "--app", "codex",
            "--mode", mode, "--channel", "sessions", "--retain-days", "30",
            "--from", str(START), "--to", str(START + DAY))


def sync(host, count):
    sessions(host, count=count)
    return host.invoke("telemetry.sync", {"quota": False}, app="codex", apply=True)


class Maintain(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.hub = Host(self.temp.name, "hub", "hub")
        self.addCleanup(self.hub.stop)

    def test_cli_preview_confirmation_backup_conflicts_and_unsupported_ledger(self):
        h = self.hub.start()
        sync(h, 3)
        h.invoke("telemetry.backup", {"name": "before"}, apply=True)
        original = h.invoke("telemetry.summary")
        preview = h.json(*command(h, "compact"))
        self.assertTrue(preview["result"]["safe"])
        self.assertEqual(preview["result"]["details"], 3)
        self.assertEqual(preview["result"]["rollups"], 1)
        self.assertFalse(preview["result"]["verified"])
        self.assertEqual(h.invoke("telemetry.summary"), original)
        sync(h, 4)
        h.run("confirm", preview["operation_id"], fail=True)
        self.assertEqual(h.invoke("telemetry.summary")["requests"], 4)
        compact = h.json(*command(h, "compact"), "--apply")["result"]
        self.assertTrue(compact["verified"])
        self.assertEqual(compact["before"], compact["after"])
        self.assertEqual(h.invoke("telemetry.summary", {"kind": "daily"})["requests"], 4)
        self.assertEqual(h.invoke("telemetry.summary", {"kind": "detail"})["requests"], 0)
        aggregate = h.invoke("analysis.usage", {"kind": "daily", "app": "codex"})["total"]
        for key, value in compact["before"].items():
            self.assertEqual(aggregate[key], value)
        review = h.invoke("telemetry.recover", {"name": "before"})
        self.assertEqual(review["conflicts"], 3)
        self.assertFalse(review["safe"])
        h.invoke("telemetry.recover", {"name": "before"}, apply=True, fail=True)
        # A v1/v2 ledger cannot claim to preserve v3 exclusion markers.
        h.json("plugin", "install", EXAMPLES / "alternate-telemetry/plugin.py", "--trust")
        transfer = ("plugin", "replace", "telemetry", "alternate-telemetry")
        self.assertFalse(h.json(*transfer)["schema_compatible"])
        h.run(*transfer, "--apply", fail=True)
        self.assertEqual(h.invoke("telemetry.export")["schema"], 3)
        # A successful collector change may revisit every local event.
        h.json("plugin", "install", BIN.with_name("agentdrome-usage-rescan"),
               "--trust", "--allow", "runtime.transcripts")
        replace = ("plugin", "bind", "usage.collect", "usage-rescan", "--app", "codex")
        check = h.json(*replace)["result"]["review"]
        self.assertTrue(check["safe"])
        self.assertEqual(check["comparison"]["new"], 0)
        h.json(*replace, "--apply")
        sync(h, 5)
        self.assertEqual(h.invoke("telemetry.summary")["requests"], 5)
        self.assertEqual(h.invoke("telemetry.summary", {"kind": "detail"})["requests"], 1)
        h.json(*command(h, "purge"), "--apply")
        self.assertEqual(h.invoke("telemetry.summary")["requests"], 0)
        replay = h.json(*command(h, "purge"))["result"]
        self.assertEqual(replay["reason"], "no_matches")
        self.assertFalse(replay["safe"])
        h.run(*command(h, "purge"), "--apply", fail=True)
        sync(h, 6)
        self.assertEqual(h.invoke("telemetry.summary")["requests"], 1)

    def reconnect(self, binary):
        hub = self.hub
        with patch("support.BIN", binary):
            worker = Host(self.temp.name, "worker", "node")
        self.addCleanup(worker.stop)
        address = "127.0.0.1:" + str(port())
        hub.pair(worker)
        worker.pair(hub, "wss://" + address)
        sync(worker, 2)
        database = worker.home / "data/sync/delivery.db"
        # Simulate losing the acknowledgement after the hub has committed.
        with closing(sqlite3.connect(database)) as db, db:
            db.execute("CREATE TRIGGER hold BEFORE DELETE ON outbox "
                       "BEGIN SELECT RAISE(ABORT,'ack lost'); END")
        hub.start("--peer-listen", address)
        worker.start()
        def total():
            return hub.invoke("telemetry.summary", {"node": worker.id})["requests"]
        def pending():
            return worker.invoke("telemetry.health", app="codex")["pending"]
        until(lambda: total() == 2, "hub persisted the first two details")
        worker.stop()
        self.assertEqual(pending(), 1)
        hub.json(*command(worker, "purge"), "--apply")
        self.assertEqual(total(), 0)
        hub.stop()
        # Same UTC day but a different ID must survive, along with the
        # worker's three originals, even if its old batch is resent first.
        sync(worker, 3)
        self.assertEqual(pending(), 2)
        with closing(sqlite3.connect(database)) as db, db:
            db.execute("DROP TRIGGER hold")
        hub.start("--peer-listen", address)
        worker.start()
        until(lambda: hub.online(worker), "paired worker reconnect")
        until(lambda: pending() == 0, "hub acknowledges old and new batches", seconds=40)
        self.assertEqual(total(), 1)
        self.assertEqual(worker.invoke("telemetry.summary")["requests"], 3)
        arrived = hub.invoke("telemetry.history")["records"]
        self.assertEqual(arrived[0]["at"], 1700000003)
        # Neither side can submit this local operation to the other node.
        scope = {"mode": "purge", "node": worker.id, "app": "codex", "channel": "sessions",
                 "from": START, "to": START + DAY, "retain_days": 30}
        worker.invoke("telemetry.maintain", scope, target=hub.id, fail=True)
        hub.invoke("telemetry.maintain", scope, target=worker.id, fail=True)
        self.assertEqual(total(), 1)
        self.assertEqual(worker.invoke("telemetry.summary")["requests"], 3)

    @unittest.skipUnless(os.getenv("AGENTDROME_OLD_HOST"), "requires original 0.1.1 release")
    def test_old_ledger_upgrades_but_an_old_writer_cannot_ignore_markers(self):
        old = Path(os.environ["AGENTDROME_OLD_HOST"]).resolve(strict=True)
        with patch("support.BIN", old):
            host = Host(self.temp.name, "local", "standalone")
        self.addCleanup(host.stop)
        sync(host, 2)
        host.command[0] = str(BIN)
        preview = host.json(*command(host, "compact"))["result"]
        self.assertTrue(preview["safe"])
        self.assertEqual(host.invoke("telemetry.export")["schema"], 1)
        host.json(*command(host, "compact"), "--apply")
        maintained = host.invoke("telemetry.export")
        self.assertEqual(maintained["schema"], 3)
        # Reopen the same disposable directory with the actual v1 writer.
        host.command[0] = str(old)
        sessions(host, 3)
        host.invoke("telemetry.sync", {"quota": False}, app="codex", apply=True, fail=True)
        host.command[0] = str(BIN)
        self.assertEqual(host.invoke("telemetry.export"), maintained)
        sync(host, 3)
        self.assertEqual(host.invoke("telemetry.summary")["requests"], 3)
        self.assertEqual(host.invoke("telemetry.summary", {"kind": "daily"})["requests"], 2)

    def test_replayed_v2_does_not_resurrect_deleted_events(self):
        self.reconnect(BIN)

    @unittest.skipUnless(os.getenv("AGENTDROME_OLD_HOST"), "requires original 0.1.1 release")
    def test_replayed_v1_does_not_resurrect_deleted_events(self):
        self.reconnect(Path(os.environ["AGENTDROME_OLD_HOST"]).resolve(strict=True))


if __name__ == "__main__":
    unittest.main()
