"""A distribution adding a name previously installed by its user must not take over that ID."""
from contextlib import closing
import hashlib
import json
import os
from pathlib import Path
import sqlite3
import tempfile
import unittest
from unittest.mock import patch

from host import probe
from support import BIN, Host
from v03.source import LINKED, copy_program, process_program


def reader(name, marker):
    source = probe({"id": name, "name": "Old reader", "version": "1", "protocol": 1,
                    "requires": ["provider.references"],
                    "capabilities": [{"id": "old.report", "title": "Old report", "effect": "read"}]})
    return source.replace("frame = json.loads(input())",
                          f"open({str(marker)!r}, 'w').close()\nframe = json.loads(input())")


def plugin(snapshot, name):
    return next(row for row in snapshot["plugins"] if row["manifest"]["id"] == name)


class NameConflict(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = tmp.name

    def test_reviewed_names_cannot_be_replaced_by_installing_an_external_program(self):
        h = Host(self.root, "reserved", "standalone")
        initial = h.json("capabilities")
        for name in sorted(LINKED):
            with self.subTest(name=name):
                executable = h.root / ("agentdrome-" + name)
                marker = h.root / (name + "-inspected")
                executable.write_text(reader(name, marker))
                executable.chmod(0o700)
                # Explicit inspection may run the supplied file. It cannot
                # change the distribution entry, regardless of its backend.
                h.run("plugin", "install", executable, "--trust", fail=True)
                self.assertTrue(marker.is_file())
                marker.unlink()
                snapshot = h.json("capabilities")
                self.assertEqual(plugin(snapshot, name), plugin(initial, name))
                self.assertEqual(snapshot["bindings"], initial["bindings"])
                self.assertFalse(marker.exists())

    def test_reservation_covers_discovery_bindings_and_data_until_archived(self):
        h = Host(self.root, "studio", "standalone")
        old_marker = h.root / "external-started"
        new_marker = h.root / "bundled-started"
        executable = h.root / "external"
        executable.write_text(reader("display", old_marker))
        executable.chmod(0o700)
        package = h.root / "distribution"
        package.mkdir(mode=0o700)
        for p in h.json("plugin", "list"):
            binary = "agentdrome-" + p["manifest"]["id"]
            if process_program(p) and binary != "agentdrome-display":
                copy_program(BIN.with_name(binary), package / binary)
        bundled = package / "agentdrome-display"
        bundled.write_text(reader("display", new_marker))
        bundled.chmod(0o700)
        h.env["AGENTDROME_PLUGIN_DIR"] = str(package)

        # Recreate an older registration without cached manifests. Even manifest
        # discovery on either executable would touch one of our markers.
        digest = hashlib.sha256(executable.read_bytes()).hexdigest()
        folder = h.home / "installed"
        folder.mkdir(mode=0o700, exist_ok=True)
        (folder / digest).write_bytes(executable.read_bytes())
        (folder / digest).chmod(0o700)
        data = h.home / "data/display"
        data.mkdir(mode=0o700, parents=True)
        (data / "history").write_text("keep this")
        with closing(sqlite3.connect(h.home / "host.sqlite3")) as db, db:
            state = json.loads(db.execute("SELECT v FROM kv WHERE k='registry'").fetchone()[0])
            state.pop("initialized", None)
            state.pop("manifests", None)
            state["installed"] = {"display": digest}
            state["grants"] = {"display": ["provider.references"]}
            state["bindings"] = [row for row in state["bindings"] if row["plugin"] != "display"]
            state["bindings"].append({"capability": "old.report", "plugin": "display",
                                      "app": "", "instance": ""})
            db.execute("UPDATE kv SET v=? WHERE k='registry'", (json.dumps(state),))

        snapshot = h.json("capabilities")
        before = plugin(snapshot, "display")
        self.assertFalse(before["builtin"])
        self.assertEqual(before["status"], "failed")
        self.assertEqual(before["grants"], ["provider.references"])
        self.assertEqual([b["capability"] for b in snapshot["bindings"] if b["plugin"] == "display"],
                         ["old.report"])
        def codes():
            return [i["code"] for i in h.json("plugin", "doctor")["issues"] if i.get("plugin") == "display"]

        self.assertIn("bundled_name_conflict", codes())
        self.assertEqual(h.invoke("telemetry.summary")["requests"], 0)
        h.invoke("old.report", {"action": "read"}, fail=True)
        h.run("plugin", "upgrade", "display", executable, "--trust", "--apply", fail=True)
        h.run("plugin", "rollback", "display", "--apply", fail=True)
        h.run("plugin", "authorize", "display", "--allow", "provider.references", "--apply", fail=True)
        h.run("plugin", "enable", "display", "--apply", fail=True)
        self.assertFalse(old_marker.exists() or new_marker.exists())
        # Only the explicitly supplied trusted file may now be inspected.
        inspection = h.json("plugin", "inspect", executable, "--trust")
        self.assertFalse(inspection["in_place"])
        self.assertIn("bundled_name_conflict", inspection["reasons"])
        h.run("plugin", "install", executable, "--trust", fail=True)
        old_marker.unlink()
        h.json("plugin", "disable", "display", "--apply")
        h.run("plugin", "uninstall", "display", "--apply", fail=True)
        h.json("plugin", "unbind", "old.report", "display", "--apply")
        h.json("plugin", "uninstall", "display", "--apply")
        held = plugin(h.json("capabilities"), "display")
        self.assertTrue(held["builtin"])
        self.assertEqual(held["status"], "failed")
        self.assertIn("归档", held["error"])
        self.assertIn("retained_external_data", codes())
        self.assertFalse(old_marker.exists() or new_marker.exists())
        self.assertEqual((data / "history").read_text(), "keep this")
        archive = h.root / "archived-display"
        data.rename(archive)
        del h.env["AGENTDROME_PLUGIN_DIR"]
        restored = h.json("capabilities")
        self.assertEqual(plugin(restored, "display")["status"], "ready")
        self.assertEqual(plugin(restored, "display").get("grants", []), [])
        self.assertEqual([b["capability"] for b in restored["bindings"] if b["plugin"] == "display"],
                         ["display.resolve"])
        self.assertEqual((archive / "history").read_text(), "keep this")

    @unittest.skipUnless(os.getenv("AGENTDROME_OLD_HOST"), "set AGENTDROME_OLD_HOST to the 0.1.1 binary")
    def test_real_legacy_registration_does_not_prevent_host_start(self):
        old = Path(os.environ["AGENTDROME_OLD_HOST"]).resolve(strict=True)
        with patch("support.BIN", old):
            h = Host(self.root, "legacy", "standalone")
        source = h.root / "old-reader"
        source.write_text(reader("analysis", h.root / "discovered"))
        h.json("plugin", "install", source, "--trust", "--allow", "provider.references")
        h.command[0] = str(BIN)
        old = plugin(h.json("capabilities"), "analysis")
        self.assertEqual(old["status"], "failed")
        self.assertIn("同名", old["error"])
        h.json("plugin", "uninstall", "analysis", "--apply")
        current = plugin(h.json("capabilities"), "analysis")
        self.assertTrue(current["builtin"])
        self.assertEqual(current["status"], "ready")
        self.assertEqual(h.invoke("analysis.usage")["total"]["requests"], 0)


if __name__ == "__main__":
    unittest.main()
