"""Distribution suites only compose already trusted implementations."""
import json
import tempfile
import unittest

from support import BIN, Host, http


class SuiteTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.host = Host(temp.name, "local", "standalone")
        self.addCleanup(self.host.stop)
        self.host.start()

    def test_shared_members_and_preview(self):
        h = self.host
        self.assertEqual([s["id"] for s in h.json("suite", "list")], ["codex", "agy", "telemetry"])
        h.json("plugin", "disable", "quota", "--apply")
        preview = h.json("suite", "install", "codex")["result"]
        self.assertEqual(preview["enable"], ["quota"])
        self.assertIsNone(h.json("suite", "show", "codex")["installed_version"])
        self.assertTrue(preview["ready"])
        self.assertFalse(preview["changes_bindings"] or preview["changes_grants"])
        h.json("suite", "install", "codex", "--apply")
        h.json("suite", "install", "agy", "--apply")
        info = h.json("suite", "show", "codex")
        grant = next(m for m in info["members"] if m["recommended"] == "quota")
        self.assertEqual(grant["shared_by"], ["agy", "codex"])
        self.assertTrue(grant["compatible"])
        self.assertEqual(grant["missing_grants"], [])
        h.stop()
        h.start()
        removed = h.json("suite", "remove", "codex", "--apply")["result"]
        self.assertIn("quota", removed["retained"])
        self.assertEqual(removed["disable"], [])
        last = h.json("suite", "remove", "agy", "--apply")["result"]
        self.assertEqual(last["disable"], ["quota"])
        self.assertFalse(last["deletes_data"])
        self.assertIsInstance(h.invoke("telemetry.summary"), dict)

    def test_explicit_alternative_and_disabled_choices_survive_upgrade(self):
        h = self.host
        h.json("suite", "install", "codex", "--apply")
        h.json("plugin", "install", BIN.with_name("agentdrome-usage-rescan"),
               "--allow", "runtime.transcripts", "--trust")
        h.json("plugin", "bind", "usage.collect", "usage-rescan", "--app", "codex", "--apply")
        info = h.json("suite", "upgrade", "codex", "--include", "usage-rescan", "--apply")["result"]
        new = next(m for m in info["after"]["members"] if m["recommended"] == "usage")
        self.assertEqual(new["selected"], "usage-rescan")
        self.assertTrue(new["explicit"])
        h.json("plugin", "disable", "quota", "--apply")
        blocked = h.json("suite", "upgrade", "codex")["result"]
        self.assertFalse(blocked["ready"])
        self.assertIn("disabled_by_user", [p["code"] for p in blocked["problems"]])
        h.run("suite", "upgrade", "codex", "--apply", fail=True)
        removed = h.json("suite", "remove", "codex", "--apply")["result"]
        self.assertIn("usage-rescan", removed["retained"])
        selected = h.json("capabilities")["bindings"]
        self.assertIn(("usage.collect", "codex", "usage-rescan"), [
            (b["capability"], b["app"], b["plugin"]) for b in selected])

    def test_optional_members_and_local_only_changes(self):
        h = self.host
        rejected = ["suite", "install", "codex", "--include", "usage-rescan"]
        self.assertFalse(h.json(*rejected)["result"]["ready"])
        h.run(*rejected, "--apply", fail=True)
        h.run("suite", "install", "codex", "--include", "unknown", "--apply", fail=True)
        web = h.endpoint["web"]
        self.assertEqual(http(h.base, "/api/v1/invoke", web, {
            "capability": "plugin.suite", "input": {"action": "install", "id": "codex"}})[0], 403)
        status, _, body = http(h.base, "/api/v1/snapshot", web)
        self.assertEqual(status, 200)
        self.assertEqual(json.loads(body)["suites"], h.json("suite", "list"))
        self.assertIsNone(h.json("suite", "show", "codex")["installed_version"])


if __name__ == "__main__":
    unittest.main()
