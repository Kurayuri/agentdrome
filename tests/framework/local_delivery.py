"""The local console can inspect history and queues without running a collector."""
import json
import sqlite3
import tempfile
import unittest

from replacement import sessions
from support import Host


class LocalDelivery(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.host = Host(temporary.name, "local", "standalone")
        self.addCleanup(self.host.stop)

    def test_empty_read_is_side_effect_free_and_diagnostics_are_opt_in(self):
        h = self.host
        self.assertEqual(h.invoke("telemetry.sources")["items"], [])
        self.assertNotIn("diagnostics", h.invoke("telemetry.health", app="codex"))
        report = h.invoke("telemetry.health", {"diagnostics": True}, app="codex")
        self.assertEqual(report["diagnostics"]["items"], [])
        for name in ("ledger.db", "delivery.db", "gateway.db"):
            self.assertEqual(list(h.home.rglob(name)), [])
        h.invoke("telemetry.sources", {"from": 123, "to": 123}, fail=True)
        h.invoke("telemetry.health", {"diagnostics": True, "limit": 101}, app="codex", fail=True)

    def test_source_scope_and_inspection_preserve_committed_data_and_frozen_uploads(self):
        h = self.host
        sessions(h)
        h.invoke("telemetry.sync", {"usage": True, "quota": False}, app="codex", apply=True)
        history = h.invoke("telemetry.history")
        self.assertEqual(len(history["records"]), 2)
        queue, = h.home.rglob("delivery.db")
        ledger, = h.home.rglob("ledger.db")
        with sqlite3.connect(queue) as db:
            batch = json.dumps({"records": [{"at": 5, "id": "private-test-event"}]})
            db.execute("INSERT INTO outbox(node,app,lane,body,hub_id) VALUES(?, 'codex','usage',?,?)",
                       (h.id, batch, "private-previous-centre"))
        before = queue.read_bytes(), ledger.read_bytes()
        result = h.invoke("telemetry.sources", {"node": h.id, "app": "codex", "from": 1700000001,
                                               "to": 1700000002})
        self.assertEqual(result["stamp"], history["snapshot"])
        row, = result["items"]
        self.assertEqual((row["first_at"], row["last_at"]), (1700000001, 1700000001))
        self.assertEqual((row["channel"], row["raw_rows"], row["detail_rows"],
                          row["visible_rows"], row["excluded_rows"]), ("sessions", 1, 1, 1, 0))
        self.assertEqual(h.invoke("telemetry.sources", {"node": "not-this-node"})["items"], [])
        result = h.invoke("telemetry.health", {"diagnostics": True}, app="codex")
        lane, = result["diagnostics"]["items"]
        self.assertEqual((lane["pending"], lane["paused"], lane["first_pending_at"]), (1, 1, 5))
        self.assertIsNotNone(lane["last_success"])
        self.assertNotIn("private-", json.dumps(result))
        self.assertEqual((queue.read_bytes(), ledger.read_bytes()), before)
        self.assertEqual(h.invoke("telemetry.history"), history)


if __name__ == "__main__":
    unittest.main()
