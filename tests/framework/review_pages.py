"""Collector previews can span processes. A cached preview never authorizes a cutover."""
import json
import tempfile
import unittest

from support import EXAMPLES, Host


# This fixture has more than one slice but a single event per page. Page 1
# can be changed independently of the collector executable and generation.
FIXTURE = '''
    from pathlib import Path
    n = int((params["input"].get("cursor") or "demo:0").split(":")[1]) + 1
    marker = Path("marker").read_text() if Path("marker").exists() else ""
    event = {**EVENT, "id":f"event-{n}"}
    if marker == "change" and n == 1:
        event["input"] = 42
    if marker == "duplicate" and n == 33:
        event["id"] = "event-1"
    return {"source_id":"paged","cursor_version":1,"generation":"epoch",
            "records":[event],"cursor":f"demo:{n}","remaining":33-n,
            "has_more": n < 33, "deferred":0}
'''


class PagedReview(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        h = self.host = Host(temp.name, "local", "standalone")
        self.addCleanup(h.stop)
        source = (EXAMPLES / "sample-usage/plugin.py").read_text().replace("sample-usage", "paged")
        source = source[:source.index("    # The prefix")] + FIXTURE + source[source.index('if __name__'):]
        program = h.root / "paged"
        program.write_text(source)
        h.json("plugin", "install", program, "--trust")
        self.control = h.home / "data/paged/marker"
        self.cmd = ("plugin", "bind", "usage.collect", "paged", "--app", "sample")
        h.start()

    def first(self):
        h = self.host
        op = h.json(*self.cmd)
        result = op["result"]["review"]
        self.assertFalse(result["safe"])
        self.assertTrue(result["continuable"])
        self.assertEqual(result["records"], 32)
        self.assertNotIn("event-1", json.dumps(result))
        h.run("confirm", op["operation_id"], fail=True)
        self.assertFalse((h.home / "data/sync/delivery.db").exists())
        self.assertEqual(h.invoke("telemetry.summary")["requests"], 0)

    def test_resume_rejects_a_duplicate_from_an_earlier_slice(self):
        self.first()
        h = self.host
        h.stop()
        self.control.write_text("duplicate")
        h.start()
        result = h.json(*self.cmd)["result"]["review"]
        self.assertEqual(result["reason"], "duplicate_event")
        self.assertFalse(result["safe"])
        self.control.write_text("")
        self.first()

    def test_cold_revalidation_discards_a_stale_prefix_and_automatic_apply_completes(self):
        self.first()
        h = self.host
        op = h.json(*self.cmd)
        self.assertTrue(op["result"]["review"]["safe"])
        self.assertEqual(op["result"]["review"]["records"], 33)
        self.control.write_text("change")
        h.run("confirm", op["operation_id"], fail=True)
        self.assertFalse(next(p["enabled"] for p in h.json("plugin", "list") if p["manifest"]["id"]=="paged"))
        result = h.json(*self.cmd,"--apply")["result"]["review"]
        self.assertTrue(result["safe"])
        self.assertNotEqual(result["digest"], op["result"]["review"]["digest"])
        self.assertEqual(h.invoke("telemetry.summary")["requests"], 0)

    def test_change_of_price_version_invalidates_partial_preview(self):
        self.first()
        h = self.host
        h.invoke("pricing.save", {"model":"fixture-model","input":"1","output":"2","cache_read":"0"}, apply=True)
        result = h.json(*self.cmd)["result"]["review"]
        self.assertFalse(result["safe"])
        self.assertEqual(result["reason"], "scanner_or_price_changed")
        self.first()


if __name__ == "__main__":
    unittest.main()
