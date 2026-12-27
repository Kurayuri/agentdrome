"""Replace only Codex, then fail a ledger cutover in the same offline node home."""
from pathlib import Path
import tempfile
import unittest

from managed_usage import transcript
from replacement import sessions, unpriced_session
from support import BIN, Host
from telemetry import alternate_fixture


# The destination acknowledges the restore, then changes one AGY row on readback.
BAD_READBACK = """
original = example.export
def changed(state, data):
    page = original(state, data)
    for row in page["rows"]:
        usage = row["metric"]["usage"]
        if usage["app"] == "agy":
            usage["input"] += 1
            break
    return page
example.export = changed
"""


class CollectorContinuity(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.host = Host(tmp.name, "local", "standalone")
        h = self.host
        h.json("plugin", "install", BIN.with_name("agentdrome-usage-rescan"),
               "--allow", "runtime.transcripts", "--trust")
        h.json("plugin", "install", alternate_fixture(h.root, "bad-ledger", BAD_READBACK), "--trust")
        h.json("plugin", "bind", "usage.collect", "usage", "--app", "agy", "--apply")
        h.invoke("pricing.save", {"model": "fixture", "input": "1", "output": "2",
                                  "cache_read": "0.25"}, apply=True)

    def sync(self, app, owner, count):
        result = self.host.invoke("telemetry.sync", {"quota": False}, app=app, apply=True)
        self.assertEqual(result["usage"]["records"], count)
        checkpoint = self.host.invoke("telemetry.health", app=app)["usage"]["checkpoint"]
        self.assertEqual(checkpoint["collector"]["id"], owner)

    def bindings(self):
        rows = self.host.json("capabilities")["bindings"]
        owners = {(b["capability"], b["app"], b["instance"]): b["plugin"] for b in rows}
        self.assertEqual(len(owners), len(rows))
        return owners

    def ledger(self, *agy, extended=False):
        history = self.host.invoke("telemetry.history")
        self.assertFalse(history["has_more"])
        rows = {r["id"]: r for r in history["records"]}
        self.assertEqual(len(rows), len(history["records"]))
        expected = {f"codex_session:thread-v1:demo:{i}": (2, 19, 3, 1, 0, "estimate", "0.00002525")
                    for i in (1, 2)}
        if extended:
            expected["codex_session:thread-v1:demo:3"] = (1, 19, 3, 1, 0, "estimate", "0.00002525")
        expected["codex_session:thread-v1:unpriced:1"] = (1, 7, 5, 2, 3, "unknown", None)
        expected.update({f"agy:{stage}:2": (1, 8, 2, 4, 0, "unknown", None) for stage in agy})
        fields = ("revision", "input", "output", "cache_read", "cache_write", "cost_kind", "cost_usd")
        self.assertEqual({key: tuple(row.get(k) for k in fields) for key, row in rows.items()}, expected)
        cost = "0.00007575" if extended else "0.0000505"
        totals = {"requests": len(expected), "recorded_usd": "0", "estimated_usd": cost,
                  "cost_usd": cost, "unknown_requests": 1 + len(agy), "unknown_token_requests": 0}
        for i, field in enumerate(fields[1:5], start=1):
            totals[field] = sum(row[i] for row in expected.values())
        summary = self.host.invoke("telemetry.summary")
        self.assertEqual({k: summary[k] for k in totals}, totals)
        return rows, summary

    def test_failed_ledger_readback_preserves_scoped_collectors_and_history(self):
        h = self.host
        agy = Path(h.env["AGENTDROME_AGY_HOME"])
        sessions(h, inputs=25)
        self.sync("codex", "usage", 2)
        sessions(h, inputs=20)
        unpriced_session(h)
        self.sync("codex", "usage", 3)
        transcript("agy", agy, "before")
        self.sync("agy", "usage", 1)
        original = self.ledger("before")
        bindings = self.bindings()
        self.assertEqual(bindings["telemetry.summary", "", ""], "telemetry")
        self.assertEqual(bindings["usage.collect", "agy", "default"], "usage")

        h.json("plugin", "bind", "usage.collect", "usage-rescan", "--app", "codex", "--apply")
        bindings["usage.collect", "codex", "default"] = "usage-rescan"
        self.assertEqual(self.bindings(), bindings)
        self.sync("codex", "usage-rescan", 3)
        self.assertEqual(self.ledger("before"), original)
        transcript("agy", agy, "switched")
        self.sync("agy", "usage", 1)
        live = self.ledger("before", "switched")

        replace = ("plugin", "replace", "telemetry", "bad-ledger")
        self.assertEqual(h.json(*replace)["records"], 5)
        self.assertIn("Destination rows differ", h.run(*replace, "--apply", fail=True).stderr)
        self.assertEqual(h.json(*replace)["destination_records"], 5)
        self.assertEqual(self.bindings(), bindings)
        self.assertEqual(self.ledger("before", "switched"), live)
        self.sync("codex", "usage-rescan", 0)
        sessions(h, count=3)
        self.sync("codex", "usage-rescan", 1)
        transcript("agy", agy, "recovered")
        self.sync("agy", "usage", 1)
        self.ledger("before", "switched", "recovered", extended=True)


if __name__ == "__main__":
    unittest.main()
