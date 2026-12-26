"""An ungrouped trusted reader may change code, never its reviewed authority."""
import hashlib
import json
import tempfile
import unittest

from host import probe
from support import Host, http

READER_ID = "fixture-version-reader"


def program(version, **fields):
    manifest = {"id": READER_ID, "protocol": 1, "version": version, "name": "Reader",
                "capabilities": [{"id": "example.read", "title": "reader", "effect": "read"}],
                "apps": ["example"], "requires": ["provider.references"], **fields}
    return probe(manifest).replace('"UNRELATED_SECRET" not in os.environ', repr(version))


class ReleaseTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        h = self.host = Host(temp.name, "local", "standalone")
        self.addCleanup(h.stop)
        h.start()
        self.file = h.root / "reader"
        self.file.write_text(program("1"))
        h.json("plugin", "install", self.file, "--trust")
        h.json("plugin", "enable", READER_ID, "--apply")
        h.json("plugin", "bind", "example.read", READER_ID, "--app", "example", "--apply")
        self.upgrade = ["plugin", "upgrade", READER_ID, self.file, "--trust"]
        self.up = h.home / "installed" / hashlib.sha256(program("2").encode()).hexdigest()

    def version(self):
        return self.host.invoke("example.read", {"action": "version"}, app="example")["accepted"]

    def test_migration_endpoints_are_never_bindings_or_plugin_grants(self):
        h = self.host
        endpoints = ("pricing.export", "pricing.restore", "provider.snapshot", "provider.restore",
                     "delivery.export", "delivery.restore", "telemetry.restore")
        self.assertFalse(any(row.get("capability") in endpoints
                             for row in h.json("plugin", "doctor")["issues"]))
        for endpoint in endpoints:
            h.invoke(endpoint, fail=True)
            owner = {"provider": "providers", "delivery": "sync"}.get(
                endpoint.split(".")[0], endpoint.split(".")[0])
            h.run("plugin", "bind", endpoint, owner, "--apply", fail=True)
            self.file.write_text(program("1", id="migration-reader", requires=[endpoint]))
            h.run("plugin", "install", self.file, "--trust", "--allow", endpoint, fail=True)
        self.assertEqual(self.version(), "1")

    def test_pinned_reader_survives_restart_and_damage(self):
        h = self.host
        self.file.write_text(program("2"))
        h.run("plugin", "inspect", self.file, fail=True)
        report = h.json("plugin", "inspect", self.file, "--trust")
        self.assertEqual(report["sha256"], self.up.name)
        self.assertTrue(report["in_place"])
        self.assertEqual(report["bindings"][0]["app"], "example")
        self.assertTrue(report["dependencies"][0]["needs_grant"])
        self.assertFalse(report["dependencies"][0]["granted"])
        self.assertFalse(self.up.exists())
        preview = h.json(*self.upgrade)
        self.assertEqual(preview["status"], "preview")
        self.assertEqual(self.version(), "1")
        h.json("confirm", preview["operation_id"])
        self.assertEqual(self.version(), "2")
        self.up.write_text("corrupt")
        issues = h.json("plugin", "doctor")["issues"]
        self.assertIn("file_changed", [i["code"] for i in issues])
        h.stop()
        h.start()
        self.assertIn("unavailable", h.invoke("example.read", app="example", fail=True))
        h.json("plugin", "rollback", READER_ID, "--apply")
        self.assertEqual(self.version(), "1")
        h.run("plugin", "rollback", READER_ID, "--apply", fail=True)
        self.assertEqual(self.version(), "1")

    def test_rejected_upgrades_do_not_change_bindings_or_files(self):
        h = self.host
        h.run("plugin", "upgrade", READER_ID, self.file, fail=True)
        for change in [{"protocol": 7}, {"id": "other"}, {"apps": ["other"]},
                       {"permissions": ["fs.read"]}, {"requires": []},
                       {"capabilities": [{"id": "example.read", "title": "reader", "effect": "write"}]}]:
            self.file.write_text(program("2", **change))
            h.run(*self.upgrade, "--apply", fail=True)
        self.file.write_text(program("2"))
        change = h.json(*self.upgrade)
        self.file.write_text(program("3"))
        h.run("confirm", change["operation_id"], fail=True)
        self.assertFalse(self.up.exists())
        self.assertEqual(self.version(), "1")
        self.file.write_text(program("2"))
        h.json(*self.upgrade, "--apply")
        h.json("plugin", "rollback", READER_ID, "--apply")
        self.assertEqual(self.version(), "1")
        self.assertTrue(h.json("plugin", "rollback", READER_ID)["result"]["in_place"])

    def test_diagnostics_are_local_and_informational(self):
        h = self.host
        token = h.endpoint["web"]
        h.json("plugin", "disable", READER_ID, "--apply")
        status, _, body = http(h.base, "/api/v1/plugins/doctor", token)
        self.assertEqual(status, 200)
        self.assertEqual(json.loads(body), h.json("plugin", "doctor"))
        codes = [row["code"] for row in json.loads(body)["issues"] if row.get("plugin") == READER_ID]
        self.assertIn("missing_grants", codes)
        self.assertIn("unavailable_binding", codes)
        self.assertEqual(http(h.base, "/api/v1/plugins/doctor?node=other", token)[0], 400)
        self.assertEqual(http(h.base, "/api/v1/plugins/doctor")[0], 401)
        for action in ("upgrade", "rollback", "inspect"):
            status = http(h.base, "/api/v1/invoke", token, {"capability": "plugin." + action})[0]
            self.assertIn(status, (400, 403))
        h.json("plugin", "unbind", "example.read", READER_ID, "--app", "example", "--apply")
        h.json("plugin", "enable", READER_ID, "--apply")
        self.file.write_text(program("1", id="reader2"))
        h.json("plugin", "install", self.file, "--trust")
        h.json("plugin", "enable", "reader2", "--apply")
        self.assertTrue(any(i["code"] == "ambiguous" and i.get("capability") == "example.read"
                            for i in h.json("plugin", "doctor")["issues"]))


if __name__ == "__main__":
    unittest.main()
