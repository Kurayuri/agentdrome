"""A report consumes public ledger contracts and never owns collection state."""
import json
import tempfile
import unittest

from support import EXAMPLES, Host


class DashboardViews(unittest.TestCase):
    def test_add_switch_and_remove_views_independently_of_the_scanner(self):
        with tempfile.TemporaryDirectory() as root:
            host = Host(root, "desktop", "standalone")
            sessions = host.root / ".codex" / "sessions"
            sessions.mkdir(parents=True)

            def collect(name):
                rows = [
                    {"type": "session_meta", "payload": {"id": name}},
                    {"type": "turn_context", "payload": {"model": "fixture-model"}},
                    {"type": "event_msg", "timestamp": 123, "payload": {"type": "token_count",
                     "info": {"last_token_usage": {"input_tokens": 3, "output_tokens": 2}}}},
                ]
                (sessions / f"rollout-{name}.jsonl").write_text("\n".join(map(json.dumps, rows)))
                host.invoke("telemetry.sync", {"usage": True, "quota": False}, app="codex", apply=True)

            collect("one")
            filters = {"from": 120, "to": 124, "app": "codex"}
            reference = host.invoke("telemetry.summary", filters)
            host.json("plugin", "install", str(EXAMPLES / "sample-dashboard/plugin.py"), "--trust")
            host.invoke("report.sample", fail=True)
            host.json("plugin", "enable", "sample-dashboard", "--apply")
            manifest = next(p["manifest"] for p in host.json("capabilities")["plugins"]
                            if p["manifest"]["id"] == "sample-dashboard")
            advertised = manifest["capabilities"][0]["output_schema"]["x-presentation"]
            brief_entry, fee_entry = manifest["navigation"]
            self.assertEqual(brief_entry["group"], "data")
            self.assertNotIn("group_label", brief_entry)
            self.assertEqual((fee_entry["group"], fee_entry["group_label"]), ("charges", "费用明细"))
            for entry, view in zip(manifest["navigation"], advertised["views"], strict=True):
                self.assertEqual(entry["view"], view["id"])
                self.assertEqual(entry["capabilities"], ["report.sample"])
            self.assertEqual(host.invoke("report.sample"), advertised)
            self.assertEqual(advertised["version"], 1)
            brief, history = advertised["views"]
            self.assertEqual({c["type"] for c in brief["components"]}, {"cards", "chart", "table", "detail"})
            self.assertEqual(host.invoke(brief["query"], filters), reference)
            host.json("plugin", "disable", "usage", "--apply")
            self.assertEqual(host.invoke(brief["query"], filters), reference)
            rows = host.invoke(history["query"], filters)["records"]
            self.assertEqual([(r["input"], r["output"]) for r in rows], [(3, 2)])
            host.json("plugin", "disable", "sample-dashboard", "--apply")
            host.json("plugin", "uninstall", "sample-dashboard", "--apply")
            host.invoke("report.sample", fail=True)
            self.assertEqual(host.invoke("telemetry.summary", filters), reference)
            host.json("plugin", "enable", "usage", "--apply")
            collect("two")
            self.assertEqual(host.invoke("telemetry.summary", filters)["requests"], 2)
            self.assertEqual(host.invoke("telemetry.quota")["observations"], [])


if __name__ == "__main__":
    unittest.main()
