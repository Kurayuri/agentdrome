"""Local caller management with disposable state. No upstream requests."""
import json
import tempfile
import unittest

from host import probe
from support import Host


class Callers(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.host = h = Host(tmp.name, "office", "standalone")
        account = h.invoke("account.save", {
            "name": "fixture", "app": "codex", "kind": "api_key", "custody": "local",
            "api_key": "synthetic-placeholder",
        }, apply=True)
        self.provider = {"name": "fixture", "app": "codex", "protocol": "responses",
                         "account_id": account["id"], "model": "demo",
                         "base_url": "https://example.invalid/v1"}
        p = h.invoke("provider.save", self.provider, apply=True)
        self.pin = {"id": p["id"], "revision": p["revision"]}
        self.rule = {"caller": "build", "revision": 0, "providers": [self.pin],
                     "models": ["demo"], "daily_budget": 100, "concurrency": 2}

    def test_preview_edit_and_revoke_without_a_live_provider(self):
        h = self.host
        preview = h.invoke("caller.save", self.rule, app="codex")
        self.assertIsNone(preview["before"])
        self.assertEqual(preview["after"], dict(self.rule, revision=1, enabled=True))
        self.assertEqual(h.invoke("caller.list", app="codex")["callers"], [])
        self.assertFalse((h.home / "data/callers/callers.sqlite3").exists())
        self.assertEqual(h.invoke("caller.save", self.rule, app="codex", apply=True), preview)
        self.assertEqual(h.invoke("caller.list", app="agy")["callers"], [])
        h.invoke("caller.save", self.rule, app="codex", apply=True, fail=True)
        updates = dict(self.rule, revision=1, daily_budget=20)
        edit = h.invoke("caller.save", updates, app="codex", apply=True)
        self.assertEqual(edit["before"], preview["after"])
        self.assertEqual(edit["after"], dict(updates, revision=2, enabled=True))
        h.invoke("caller.revoke", {"caller": "build", "revision": 1}, app="codex", fail=True)
        target = {"caller": "build", "revision": 2}
        p = h.invoke("provider.save", dict(self.provider, id=self.pin["id"], name="updated"), apply=True)
        h.invoke("caller.save", dict(updates, revision=2), app="codex", fail=True)
        revoke = h.invoke("caller.revoke", target, app="codex")
        h.invoke("provider.remove", {"id": p["id"]}, apply=True)
        self.assertEqual(h.invoke("caller.revoke", target, app="codex", apply=True), revoke)
        self.assertEqual(revoke["after"], dict(edit["after"], enabled=False, revision=3))
        state = h.invoke("caller.list", app="codex")
        self.assertEqual(state["to"] - state["from"], 86400)
        self.assertEqual(state["callers"], [dict(revoke["after"], used=0, remaining=20,
                                                  active=0, clock_skew=False)])
        log = h.invoke("caller.audit", {"caller": "build", "limit": 1}, app="codex")
        self.assertEqual(log, {"app": "codex", "caller": "build", "entries": []})
        for item in ("synthetic-placeholder", "example.invalid", self.provider["account_id"]):
            self.assertNotIn(item, json.dumps([preview, edit, revoke, state, log]))

    def test_local_management_and_host_only_admission(self):
        h = self.host
        entry = next(p for p in h.json("plugin", "list") if p["manifest"]["id"] == "callers")
        self.assertTrue(entry["builtin"])
        self.assertEqual(entry["manifest"]["requires"], ["provider.get"])
        self.assertFalse(entry.get("grants"))
        self.assertFalse(entry["manifest"].get("permissions"))
        caps = {c["id"]: c["visibility"] for c in entry["manifest"]["capabilities"]}
        self.assertEqual(caps, {"caller." + name: visibility for visibility, names in [
            ("local", ["list", "save", "revoke", "audit"]),
            ("private", ["check", "reserve", "finish"])] for name in names})
        private = ["caller.check", "caller.reserve", "caller.finish"]
        program = h.root / "report"
        program.write_text(probe({"id": "report", "name": "Report", "version": "1", "protocol": 1,
                                  "requires": private, "capabilities": [{
                                      "id": "report.inspect", "effect": "read", "title": "Inspect"}]}))
        h.json("plugin", "install", program, "--trust")
        for name in private:
            self.assertIn("forbidden", h.invoke(name, app="codex", fail=True))
            h.run("plugin", "authorize", "report", "--allow", name, "--apply", fail=True)
        h.run("plugin", "unbind", "caller.save", "callers", "--apply", fail=True)
        h.run("plugin", "bind", "caller.reserve", "callers", "--app", "codex", "--apply", fail=True)
        h.invoke("caller.save", self.rule, app="agy", fail=True)
        h.invoke("caller.audit", {"caller": "build", "limit": 101}, app="codex", fail=True)
        for change in [{"providers": []}, {"providers": [self.pin, dict(self.pin, revision=4)]},
                       {"providers": [dict(self.pin, revision=0)]}, {"models": ["*"]},
                       {"models": []}, {"concurrency": 0}, {"daily_budget": 0}, {"extra": "unsafe"}]:
            h.invoke("caller.save", {**self.rule, **change}, app="codex", apply=True, fail=True)
        self.assertEqual(h.invoke("caller.list", app="codex")["callers"], [])


if __name__ == "__main__":
    unittest.main()
