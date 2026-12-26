"""Preflight and cutover with real scanners, synthetic sessions, no user home."""
import json
from pathlib import Path
import sqlite3
import tempfile
import unittest

from support import BIN, Host


def sessions(host, count=2, inputs=20):
    folder = Path(host.env["CODEX_HOME"]) / "sessions"
    folder.mkdir(parents=True, exist_ok=True)
    with (folder / "rollout-sample.jsonl").open("w") as stream:
        print(json.dumps({"type": "session_meta", "payload": {"id": "demo"}}), file=stream)
        print(json.dumps({"type": "turn_context", "payload": {"model": "fixture"}}), file=stream)
        for i in range(1, count + 1):
            usage = {"input_tokens": inputs * i, "output_tokens": 3 * i, "cached_input_tokens": i}
            event = {"type": "event_msg", "timestamp": 1700000000 + i,
                     "payload": {"type": "token_count", "info": {"total_token_usage": usage}}}
            print(json.dumps(event), file=stream)


class Replacement(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.node = Host(tmp.name, "local", "standalone")
        self.addCleanup(self.node.stop)
        self.node.json("plugin", "install", BIN.with_name("agentdrome-usage-rescan"),
                       "--allow", "runtime.transcripts", "--trust")
        self.forward = ["plugin", "bind", "usage.collect", "usage-rescan", "--app", "codex"]
        self.back = ["plugin", "bind", "usage.collect", "usage", "--app", "codex"]
        self.node.invoke("pricing.save", {"model": "fixture", "input": "1", "output": "2",
                                        "cache_read": "0.25"}, apply=True)

    def sync(self):
        return self.node.invoke("telemetry.sync", {"quota": False}, app="codex", apply=True)["usage"]

    def history(self):
        return self.node.invoke("telemetry.history")["records"]

    def active(self):
        return self.node.invoke("telemetry.health", app="codex")["usage"]["checkpoint"]["collector"]["id"]

    def test_rebuild_and_rollback_preserve_high_revision_and_accounting(self):
        h = self.node
        sessions(h, inputs=25)
        self.sync()
        sessions(h, inputs=20)
        self.sync()
        original = self.history()
        self.assertEqual([r["revision"] for r in original], [2, 2])
        self.assertGreater(float(original[0]["cost_usd"]), 0)
        h.invoke("pricing.save", {"model": "fixture", "input": "0", "output": "0",
                                  "cache_read": "0"}, apply=True)
        proposal = h.json(*self.forward)["result"]
        self.assertTrue(proposal["enable_on_apply"])
        self.assertEqual(proposal["review"]["comparison"]["higher_revisions"], 2)
        self.assertEqual(proposal["review"]["comparison"]["price_differences"], 2)
        self.assertEqual(self.active(), "usage")
        self.assertEqual(self.sync()["records"], 0)
        self.assertEqual(h.json(*self.forward, "--apply")["result"], proposal)
        self.assertEqual(self.sync()["records"], 2)
        self.assertEqual(self.active(), "usage-rescan")
        self.assertEqual(self.history(), original)
        self.assertEqual(self.sync()["records"], 0)
        # Only remove the new cache in this disposable home.
        cache = next((h.home / "data/usage-rescan").glob("codex-*.db"))
        cache.unlink()
        self.assertEqual(self.sync()["records"], 2)
        self.assertEqual(self.history(), original)
        sessions(h, count=3)
        self.assertEqual(self.sync()["records"], 1)
        self.assertEqual(len(self.history()), 3)
        self.assertEqual(self.history()[1:], original)
        h.json(*self.back, "--apply")
        self.sync()
        self.assertEqual(self.active(), "usage")
        self.assertEqual(self.history()[1:], original)
        h.invoke("telemetry.sync", {"quota": False}, app="agy", apply=True)
        checkpoint = h.invoke("telemetry.health", app="agy")["usage"]["checkpoint"]
        self.assertEqual(checkpoint["collector"]["id"], "usage")

    def test_reject_changed_counters_and_staged_batch_without_displacing_source(self):
        h = self.node
        sessions(h)
        self.sync()
        original = self.history()
        sessions(h, inputs=30)
        review = h.json(*self.forward)["result"]["review"]
        self.assertEqual(review["comparison"]["conflicts"], 2)
        self.assertFalse(review["safe"])
        h.run(*self.forward, "--apply", fail=True)
        self.assertEqual(self.history(), original)
        self.assertEqual(self.active(), "usage")
        sessions(h, count=3)
        # Simulate interruption between staging and local acknowledgement.
        with sqlite3.connect(h.home / "data/sync/delivery.db") as db:
            db.execute("CREATE TRIGGER no_ack BEFORE UPDATE OF cursor ON lanes BEGIN SELECT RAISE(ABORT,'stop'); END")
        h.invoke("telemetry.sync", {"quota": False}, app="codex", apply=True, fail=True)
        blocked = h.json(*self.forward)["result"]["review"]
        self.assertEqual(blocked["reason"], "staged_batch")
        h.run(*self.forward, "--apply", fail=True)
        self.assertEqual(self.active(), "usage")
        with sqlite3.connect(h.home / "data/sync/delivery.db") as db:
            db.execute("DROP TRIGGER no_ack")
        self.sync()
        h.json(*self.forward, "--apply")
        self.sync()
        self.assertEqual(len(self.history()), 3)


if __name__ == "__main__":
    unittest.main()
