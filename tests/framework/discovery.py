"""Source-only installation, independent replay, and optional 0.1.1 upgrade rehearsal."""
import os
import sqlite3
import tempfile
import unittest

from support import BIN, EXAMPLES, Host, port, until

SAMPLE = EXAMPLES / "sample-usage/plugin.py"


class Discovery(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.folder = tmp.name
        self.address = "127.0.0.1:" + str(port())

    def host(self, name, role):
        host = Host(self.folder, name, role)
        self.addCleanup(host.stop)
        return host

    def install(self, host):
        host.json("plugin", "install", SAMPLE, "--trust")
        host.json("plugin", "enable", "sample-usage", "--apply")

    def pair(self, hub, node):
        hub.pair(node)
        node.pair(hub, "wss://" + self.address)

    def test_only_usage_is_required_and_ambiguous_source_is_not_selected(self):
        local = self.host("sample", "standalone")
        self.install(local)
        plan = local.invoke("telemetry.sync", app="sample")
        self.assertTrue(plan["usage"])
        self.assertFalse(plan["quota"])
        self.assertEqual(local.invoke("telemetry.sync", app="sample", apply=True)["usage"]["records"], 1)
        self.assertEqual(local.invoke("telemetry.sync", app="sample", apply=True)["usage"]["records"], 0)
        alternative = local.root / "other"
        alternative.write_text(SAMPLE.read_text().replace("sample-usage", "sample-other"))
        alternative.chmod(0o700)
        local.json("plugin", "install", alternative, "--trust")
        local.json("plugin", "enable", "sample-other", "--apply")
        local.invoke("telemetry.sync", app="sample", fail=True)
        local.json("plugin", "bind", "usage.collect", "sample-other", "--app", "sample", "--apply")
        info = local.invoke("telemetry.health", app="sample")
        self.assertTrue(info["usage"]["rescan_required"])
        self.assertEqual(local.invoke("telemetry.sync", app="sample", apply=True)["usage"]["records"], 1)
        self.assertEqual(local.invoke("telemetry.summary")["requests"], 1)

    def test_schedule_upload_after_uninstall_and_lost_ack(self):
        hub = self.host("center", "hub")
        node = self.host("worker", "node")
        self.pair(hub, node)
        self.install(node)
        node.env.update(AGENTDROME_SYNC_SECONDS="60", AGENTDROME_SYNC_QUOTA="0")
        node.start()
        health = lambda: node.invoke("telemetry.health", app="sample")
        until(lambda: health()["pending"] == 1, "scheduled collection on a third application")
        cp = health()["usage"]["checkpoint"]
        self.assertEqual((cp["source_id"], cp["generation"], cp["cursor_version"]), ("example", "demo", 1))
        self.assertEqual(cp["collector"]["id"], "sample-usage")
        node.json("plugin", "disable", "sample-usage", "--apply")
        node.json("plugin", "uninstall", "sample-usage", "--apply")
        node.stop()
        db = sqlite3.connect(node.home / "data/sync/delivery.db")
        # The next delete is the LOCAL ack. Abort it after the hub has already
        # committed the record. Recovery must replay the exact same batch.
        with db:
            db.execute("CREATE TRIGGER no_ack BEFORE DELETE ON outbox BEGIN SELECT RAISE(ABORT,'lost ack'); END")
        hub.start("--peer-listen", self.address)
        node.start()
        rows = lambda: hub.invoke("telemetry.history", {"app": "sample"})["records"]
        until(rows, "upload without a parser on either side")
        self.assertEqual(health()["pending"], 1)
        with db:
            db.execute("DROP TRIGGER no_ack")
        db.close()
        until(lambda: not health()["pending"], "idempotent receipt after reconnect")
        self.assertEqual(len(rows()), 1)
        self.assertEqual(rows()[0]["node"], node.id)
        self.assertEqual(rows()[0]["metadata_v2"]["response_tier"], "default")
        self.assertEqual(hub.invoke("telemetry.summary", {"app": "sample"})["input"], 17)

    @unittest.skipUnless(os.getenv("AGENTDROME_OLD_HOST"), "set AGENTDROME_OLD_HOST to the 0.1.1 binary")
    def test_v2_waits_for_old_hub_then_resumes(self):
        hub = self.host("old", "hub")
        node = self.host("new", "node")
        self.pair(hub, node)
        self.install(node)
        hub.command[0] = os.environ["AGENTDROME_OLD_HOST"]
        hub.start("--peer-listen", self.address)
        node.start()
        node.invoke("telemetry.sync", app="sample", apply=True)
        health = lambda: node.invoke("telemetry.health", app="sample")
        until(lambda: health().get("last_error") == "upgrade_hub", "upgrade notice")
        self.assertEqual(health()["pending"], 1)
        self.assertEqual(node.invoke("telemetry.summary")["requests"], 1)
        self.assertEqual(hub.invoke("telemetry.summary")["requests"], 0)
        hub.stop()
        hub.command[0] = str(BIN)
        hub.start("--peer-listen", self.address)
        until(lambda: not health()["pending"], "compatible receiver")
        self.assertEqual(hub.invoke("telemetry.summary")["requests"], 1)


if __name__ == "__main__":
    unittest.main()
