"""Preflight and cutover with real scanners, synthetic sessions, no user home."""
import json
from pathlib import Path
import sqlite3
import tempfile
import unittest

from managed_usage import transcript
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


def unpriced_session(host):
    file = Path(host.env["CODEX_HOME"]) / "sessions/rollout-unpriced.jsonl"
    usage = {"input_tokens": 12, "output_tokens": 5, "cached_input_tokens": 2, "cache_write_input_tokens": 3}
    rows = [
        {"type": "session_meta", "payload": {"id": "unpriced"}},
        {"type": "turn_context", "payload": {"model": "fixture-unpriced"}},
        {"type": "event_msg", "timestamp": 1699999999, "payload": {"type": "token_count",
         "info": {"last_token_usage": usage}}},
    ]
    file.write_text("".join(json.dumps(row) + "\n" for row in rows))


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

    def history(self, app="codex"):
        return self.node.invoke("telemetry.history", {"app": app})["records"]

    def summary(self):
        return self.node.invoke("telemetry.summary", {"app": "codex"})

    def active(self):
        return self.node.invoke("telemetry.health", app="codex")["usage"]["checkpoint"]["collector"]["id"]

    def agy_bindings(self):
        return [b for b in self.node.json("capabilities")["bindings"]
                if b["capability"] == "usage.collect" and b["app"] == "agy"]

    def collect_agy(self, stage, codex_owner):
        h = self.node
        self.assertEqual(self.agy_bindings(), self.pinned)
        self.assertEqual(h.invoke("telemetry.sync", app="codex")["usage_collector"], codex_owner)
        transcript("agy", Path(h.env["AGENTDROME_AGY_HOME"]), stage)
        result = h.invoke("telemetry.sync", {"quota": False}, app="agy", apply=True)
        self.assertEqual(result["usage"]["records"], 1)
        checkpoint = h.invoke("telemetry.health", app="agy")["usage"]["checkpoint"]
        self.assertEqual(checkpoint["collector"]["id"], "usage")
        rows = self.history("agy")
        current = {row["id"]: row for row in rows}
        key = f"agy:{stage}:2"
        self.assertEqual(len(rows), len(self.agy_history) + 1)
        self.assertEqual(set(current), set(self.agy_history) | {key})
        self.assertEqual({k: current[k] for k in self.agy_history}, self.agy_history)
        self.assertEqual([current[key][k] for k in ("input", "output", "cache_read", "cache_write")],
                         [8, 2, 4, 0])
        self.agy_history = current

    def test_rebuild_and_rollback_preserve_high_revision_and_accounting(self):
        h = self.node
        h.env["AGENTDROME_SYNC_SECONDS"] = "0"
        h.start()
        h.json("plugin", "bind", "usage.collect", "usage", "--app", "agy", "--apply")

        self.pinned = self.agy_bindings()
        self.assertEqual([b["plugin"] for b in self.pinned], ["usage"])
        self.agy_history = {}

        sessions(h, inputs=25)
        self.sync()
        sessions(h, inputs=20)
        unpriced_session(h)
        self.sync()
        original = self.history()
        self.assertEqual(len({r["id"] for r in original}), 3)
        self.assertEqual([r["revision"] for r in original], [2, 2, 1])
        self.assertEqual([r["cost_kind"] for r in original], ["estimate", "estimate", "unknown"])
        self.assertNotIn("cost_usd", original[-1])

        before = self.summary()
        expected = {"requests": 3, "input": 45, "output": 11, "cache_read": 4, "cache_write": 3,
                    "recorded_usd": "0", "estimated_usd": "0.0000505", "cost_usd": "0.0000505",
                    "unknown_requests": 1, "unknown_token_requests": 0}
        self.assertEqual({k: before[k] for k in expected}, expected)
        h.invoke("pricing.save", {"model": "fixture", "input": "0", "output": "0",
                                  "cache_read": "0"}, apply=True)
        draft = h.json(*self.forward)
        self.assertTrue(draft["result"]["review"]["safe"])
        self.collect_agy("preview", "usage")
        # AGY advanced the shared ledger after the preview. The previous
        # confirmation must not publish a binding against a different stamp.
        self.assertIn("conflict", h.run("confirm", draft["operation_id"], fail=True).stderr)
        self.assertEqual(self.history(), original)
        self.assertEqual(self.summary(), before)
        fresh = h.json(*self.forward)
        proposal = fresh["result"]
        self.assertNotEqual(proposal["review"]["snapshot"], draft["result"]["review"]["snapshot"])
        self.assertTrue(proposal["enable_on_apply"])
        self.assertEqual(proposal["review"]["comparison"]["higher_revisions"], 2)
        self.assertEqual(proposal["review"]["comparison"]["price_differences"], 2)
        self.assertEqual(self.active(), "usage")
        self.assertEqual(self.sync()["records"], 0)
        self.assertEqual(h.json("confirm", fresh["operation_id"])["result"], proposal)
        self.assertEqual(self.sync()["records"], 3)
        self.assertEqual(self.active(), "usage-rescan")
        self.collect_agy("candidate", "usage-rescan")
        self.assertEqual(self.history(), original)
        self.assertEqual(self.summary(), before)
        self.assertEqual(self.sync()["records"], 0)
        # Only remove the new cache in this disposable home.
        cache = next((h.home / "data/usage-rescan").glob("codex-*.db"))
        cache.unlink()
        self.assertEqual(self.sync()["records"], 3)
        self.assertEqual(self.history(), original)
        self.assertEqual(self.summary(), before)
        sessions(h, count=3)
        self.assertEqual(self.sync()["records"], 1)
        extended = self.history()
        self.assertEqual(len(extended), 4)
        self.assertEqual(extended[1:], original)
        self.assertEqual(extended[0]["cost_usd"], "0")
        after = self.summary()
        self.assertEqual({k: after[k] for k in expected}, {**expected, "requests": 4, "input": 64,
                                                          "output": 14, "cache_read": 5})
        h.json(*self.back, "--apply")
        self.sync()
        self.assertEqual(self.active(), "usage")
        self.collect_agy("rollback", "usage")
        self.assertEqual(self.history(), extended)
        self.assertEqual(self.summary(), after)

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
