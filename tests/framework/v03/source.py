"""R03. Verify release provenance using the real CLI and disposable packages."""
from contextlib import closing
import hashlib
import json
import os
from pathlib import Path
import shutil
import sqlite3
import subprocess
import sys
import tempfile
import unittest

if __name__ == "__main__":
    sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from host import probe
from support import BIN, Host

LINKED = frozenset({"routing-fixed", "kicker", "lmfpd"})


def process_program(plugin):
    """Only reviewed linked implementations can omit a distribution file."""
    if not plugin["builtin"]:
        return False
    name = plugin["manifest"]["id"]
    if plugin.get("source") != "distribution":
        raise AssertionError(f"Unexpected distribution source for {name}")
    kind = plugin.get("execution")
    if kind == "process_v1":
        return True
    if kind == "builtin" and name in LINKED:
        return False
    raise AssertionError(f"Unexpected distribution execution for {name}: {kind}")


def linked_plugins(plugins):
    ids = sorted(p["manifest"]["id"] for p in plugins if p["builtin"] and not process_program(p))
    if ids and ids != sorted(LINKED):
        raise AssertionError(f"Incomplete linked inventory: {ids}")
    return ids


def copy_program(source, destination):
    """Keep byte-for-byte copies independent, even when the fixture edits one."""
    if destination.exists() or destination.is_symlink():
        raise FileExistsError(destination)
    cp = shutil.which("cp", path="/usr/bin:/bin")
    if cp and sys.platform.startswith("linux"):
        subprocess.run([cp, "--reflink=auto", "--", source, destination], check=True)
    else:
        shutil.copyfile(source, destination)
    if destination.is_symlink() or destination.samefile(source):
        raise AssertionError("Fixture must not modify the build or another release")
    destination.chmod(0o700)


def copy_release(folder, plugins):
    copy_program(BIN, folder / "agentdrome")
    for plugin in plugins:
        if process_program(plugin):
            name = "agentdrome-" + plugin["manifest"]["id"]
            copy_program(BIN.with_name(name), folder / name)


def digest(path):
    value = hashlib.sha256()
    with path.open("rb") as file:
        for block in iter(lambda: file.read(1024 * 1024), b""):
            value.update(block)
    return value.hexdigest()


def manifest(folder):
    sums = folder / "SHA256SUMS"
    sums.write_text("".join(
        f"{digest(file)}  {file.relative_to(folder)}\n"
        for file in sorted(folder.rglob("*")) if file.is_file() and file != sums))
    return digest(sums)


def marked_program(path, description, marker):
    # Record entry before reading the first frame. Discovery alone would
    # trigger this marker. The rollout manager deliberately has no Python
    # in PATH, so use the same explicit interpreter as its systemctl fixture.
    script = probe(description).replace("#!/usr/bin/env python3", "#!/usr/bin/python3")
    path.write_text(script.replace(
        "frame = json.loads(input())",
        f"open({str(marker)!r}, 'a').close()\nframe = json.loads(input())"))
    path.chmod(0o700)


def catalog(host):
    return {row["manifest"]["id"]: row for row in host.json("plugin", "list")}


@unittest.skipUnless(sys.platform.startswith("linux"), "Linux release inventory")
class Distribution(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.host = Host(temp.name, "source", "standalone")
        self.addCleanup(self.host.stop)
        self.marker = self.host.root / "unexpected-entry"

    def release(self):
        folder = self.host.root / "release"
        folder.mkdir(mode=0o700)
        self.original = catalog(self.host)
        self.assertEqual(len(self.original), 29)
        self.assertTrue(LINKED.issubset(self.original))
        for name, row in self.original.items():
            self.assertTrue(row["builtin"])
            self.assertEqual(row["status"], "ready")
            self.assertEqual(row["source"], "distribution")
            if not process_program(row):
                self.assertIn(name, LINKED)
                self.assertEqual(row["execution"], "builtin")
                self.assertEqual(row["grants"], [])
        self.assertIn("provider.references", self.original["accounts"]["grants"])
        copy_release(folder, self.original.values())
        return folder

    def check_damage(self, ids):
        issues = self.host.json("plugin", "doctor")["issues"]
        changed = {item["plugin"] for item in issues if item["code"] == "file_changed"}
        self.assertEqual(changed, ids)
        self.assertFalse(self.marker.exists())

    def test_only_reviewed_builtins_can_omit_distribution_files(self):
        row = {"manifest": {"id": "kicker"}, "source": "distribution", "builtin": True}
        for invalid in [row, {**row, "execution": "unknown"},
                        {**row, "execution": "builtin", "source": "installed"},
                        {**row, "execution": "builtin", "manifest": {"id": "accounts"}}]:
            with self.subTest(row=invalid), self.assertRaises(AssertionError):
                process_program(invalid)

    def test_shadow_files_cannot_replace_linked_handlers_or_redefine_native_digests(self):
        from checks import detection, windows
        from routing import snapshot

        h = self.host
        folder = self.release()
        h.command[0] = str(folder / "agentdrome")
        samples = {"routing-fixed": ("routing.compare", snapshot()),
                   "kicker": ("kicker.check", windows()), "lmfpd": ("lmfpd.inspect", detection())}
        processes = {name for name, row in self.original.items() if process_program(row)}
        linked = linked_plugins(self.original.values())
        expected = {}
        for name in linked:
            action, body = samples[name]
            program = folder / ("agentdrome-" + name)
            self.assertFalse(program.exists())
            expected[name] = h.invoke(action, body, app="codex")
            marked_program(program, self.original[name]["manifest"], self.marker)

        # An unrecognized declaration on disk cannot create a host entry.
        fake = {**self.original["accounts"]["manifest"], "id": "unregistered-linked"}
        marked_program(folder / "agentdrome-unregistered-linked", fake, self.marker)
        (folder / "agentdrome-distribution.json").write_text(json.dumps({
            "format": 1, "plugins": [{"id": fake["id"], "manifest": fake, "execution": "builtin"}],
        }))
        manifest(folder)
        self.assertEqual(catalog(h), self.original)
        self.check_damage(set())
        for name, result in expected.items():
            action, body = samples[name]
            self.assertEqual(h.invoke(action, body, app="codex"), result)
        self.assertFalse(self.marker.exists())

        # Cover every executable in this particular build, including the
        # three references while testing a process-only distribution.
        for name in processes:
            with (folder / ("agentdrome-" + name)).open("ab") as program:
                program.write(b"\0")
        manifest(folder)
        rows = catalog(h)
        self.assertEqual({name for name, row in rows.items() if row["status"] == "failed"}, processes)
        for name in linked:
            self.assertEqual(rows[name], self.original[name])
        self.check_damage(processes)

    def test_relocated_release_cannot_redefine_its_programs_with_new_checksums(self):
        h = self.host
        folder = self.release()
        h.command[0] = str(folder / "agentdrome")
        extra = {**self.original["accounts"]["manifest"], "id": "unregistered"}
        marked_program(folder / "agentdrome-unregistered", extra, self.marker)
        before = manifest(folder)
        self.assertEqual(catalog(h), self.original)
        self.assertEqual(h.invoke("account.list")["accounts"], [])
        self.assertFalse(self.marker.exists())

        # Even the exact trusted declaration cannot grant a replacement
        # permission to start. The other rows exercise distinct file checks.
        marked_program(folder / "agentdrome-accounts", self.original["accounts"]["manifest"], self.marker)
        with (folder / "agentdrome-providers").open("ab") as file:
            file.write(b"\0")
        linked = folder / "agentdrome-models"
        linked.unlink()
        linked.symlink_to(BIN.with_name(linked.name))
        wrong = folder / "agentdrome-gateway"
        wrong.unlink()
        copy_program(BIN.with_name("agentdrome-presets"), wrong)
        (folder / "agentdrome-importer").write_bytes(b"")
        self.assertNotEqual(manifest(folder), before)
        self.assertIn(f"{digest(folder / 'agentdrome-accounts')}  agentdrome-accounts",
                      (folder / "SHA256SUMS").read_text().splitlines())
        damaged = {"accounts", "providers", "models", "gateway", "importer"}
        rows = catalog(h)
        self.assertFalse(self.marker.exists())
        self.assertEqual(rows.keys(), self.original.keys())
        for name in damaged:
            with self.subTest(name=name):
                self.assertTrue(rows[name]["builtin"])
                self.assertEqual(rows[name]["source"], "distribution")
                self.assertEqual(rows[name]["status"], "failed")
                self.assertEqual(rows[name]["grants"], [])
        h.invoke("account.list", fail=True)
        self.assertEqual(h.invoke("telemetry.summary")["requests"], 0)
        self.check_damage(damaged)

    def test_live_calls_and_confirmation_check_the_current_bytes(self):
        h = self.host
        folder = self.release()
        h.env["AGENTDROME_PLUGIN_DIR"] = str(folder)
        accounts = folder / "agentdrome-accounts"
        alias = h.root / "private-alias"
        os.link(accounts, alias)
        h.start()
        self.assertEqual(catalog(h), self.original)
        self.assertEqual(h.invoke("account.list")["accounts"], [])
        self.assertEqual(h.invoke("analysis.usage")["total"]["requests"], 0)
        preview = h.json("invoke", "account.save", "--input", "-", stdin=json.dumps(
            {"app": "codex", "name": "Synthetic account", "kind": "native", "custody": "local"}))
        self.assertEqual(preview["status"], "preview")

        # Exercise both a changed inode and a write to the original inode.
        staged = h.root / "replacement"
        marked_program(staged, self.original["analysis"]["manifest"], self.marker)
        staged.replace(folder / "agentdrome-analysis")
        marked_program(alias, self.original["accounts"]["manifest"], self.marker)
        h.run("confirm", preview["operation_id"], fail=True)
        h.invoke("account.list", fail=True)
        h.invoke("analysis.usage", fail=True)
        self.check_damage({"accounts", "analysis"})
        h.stop()
        for name in ("accounts", "analysis"):
            file = folder / ("agentdrome-" + name)
            file.unlink()
            copy_program(BIN.with_name(file.name), file)
        self.assertEqual(catalog(h), self.original)
        self.assertEqual(h.invoke("account.list")["accounts"], [])
        self.assertFalse(self.marker.exists())

    def test_read_only_inventory_and_disabled_plugins_never_start_legacy_discovery(self):
        h = self.host
        name = "older-fixture"
        source = h.root / "fixture"
        marked_program(source, {
            "id": name, "name": name, "protocol": 1, "version": "1",
            "capabilities": [{"id": "fixture.inspect", "title": "Inspect", "effect": "read"}],
        }, self.marker)
        h.json("plugin", "install", source, "--trust")
        self.marker.unlink()

        def forget_manifest():
            with closing(sqlite3.connect(h.home / "host.sqlite3")) as db, db:
                state = json.loads(db.execute("SELECT v FROM kv WHERE k='registry'").fetchone()[0])
                del state["manifests"][name]
                db.execute("UPDATE kv SET v=? WHERE k='registry'", (json.dumps(state),))

        forget_manifest()
        self.assertEqual(h.invoke("telemetry.summary")["requests"], 0)
        self.assertFalse(catalog(h)[name]["enabled"])
        self.assertFalse(self.marker.exists())
        # Re-approve the same file; keep the original disabled intent.
        h.json("plugin", "install", source, "--trust")
        h.json("plugin", "enable", name, "--apply")
        self.marker.unlink()
        forget_manifest()
        h.json("plugin", "doctor")
        h.json("capabilities")
        self.assertTrue(catalog(h)[name]["enabled"])
        self.assertFalse(self.marker.exists())
        # Normal startup can discover previously approved, enabled v1 bytes once.
        self.assertEqual(h.invoke("telemetry.summary")["requests"], 0)
        self.assertTrue(self.marker.exists())
        self.marker.unlink()
        self.assertEqual(catalog(h)[name]["status"], "ready")
        self.assertEqual(h.invoke("telemetry.summary")["requests"], 0)
        self.assertFalse(self.marker.exists())

    def test_live_management_refuses_changed_bytes_but_can_release_authority(self):
        h = self.host
        name = "managed-fixture"
        source = h.root / "fixture"
        marked_program(source, {
            "id": name, "name": name, "protocol": 1, "version": "1",
            "requires": ["provider.references", "provider.resolve"],
            "capabilities": [{"id": "fixture.inspect", "title": "Inspect", "effect": "read"}],
        }, self.marker)
        h.json("plugin", "install", source, "--trust", "--allow", "provider.references")
        h.json("plugin", "enable", name, "--apply")
        self.marker.unlink()
        h.start()
        installed = h.home / "installed" / digest(source)
        installed.write_bytes(source.read_bytes() + b"\n")
        h.run("plugin", "bind", "fixture.inspect", name, "--apply", fail=True)
        h.run("plugin", "authorize", name, "--allow", "provider.resolve", "--apply", fail=True)
        h.json("plugin", "authorize", name, "--apply")
        self.assertEqual(catalog(h)[name]["grants"], [])
        h.json("plugin", "disable", name, "--apply")
        h.run("plugin", "enable", name, "--apply", fail=True)
        self.assertFalse(catalog(h)[name]["enabled"])
        self.assertFalse(self.marker.exists())

    def test_installed_program_cannot_claim_distribution_grants(self):
        self.check_installed_claim("static")

    def test_installed_program_cannot_claim_a_linked_execution_kind(self):
        self.check_installed_claim("builtin")

    def check_installed_claim(self, execution):
        h = self.host
        name = "fixture-reader"
        description = {
            "id": name, "name": "Fixture", "protocol": 1, "version": "1",
            "builtin": True, "source": "distribution", "execution": execution, "sha256": "",
            "requires": ["provider.references"],
            "capabilities": [{"id": "fixture.read", "title": "Read", "effect": "read"}],
        }
        program = h.root / "reader"
        marked_program(program, description, self.marker)
        h.json("plugin", "install", program, "--trust")
        self.assertTrue(self.marker.exists())
        h.json("plugin", "enable", name, "--apply")
        row = catalog(h)[name]
        self.assertFalse(row["builtin"])
        self.assertEqual(row["source"], "installed")
        self.assertEqual(row["execution"], "process_v1")
        self.assertEqual(row["grants"], [])
        self.assertEqual(row["missing_grants"], ["provider.references"])
        self.assertFalse(h.invoke("fixture.read", {"action": "callback"})["accepted"])
        h.json("plugin", "authorize", name, "--allow", "provider.references", "--apply")
        self.assertTrue(h.invoke("fixture.read", {"action": "callback"})["accepted"])

        # An empty digest in a previously approved installation must fail
        # closed, even when there is a cached manifest and an explicit grant.
        self.marker.unlink()
        with closing(sqlite3.connect(h.home / "host.sqlite3")) as db, db:
            registry = json.loads(db.execute("SELECT v FROM kv WHERE k='registry'").fetchone()[0])
            self.assertEqual(registry["installed"][name], digest(program))
            registry["installed"][name] = ""
            db.execute("UPDATE kv SET v=? WHERE k='registry'", (json.dumps(registry),))
        h.invoke("fixture.read", {"action": "callback"}, fail=True)
        isolated = catalog(h)[name]
        self.assertEqual(isolated["status"], "failed")
        self.assertEqual(isolated["source"], "installed")
        self.assertFalse(isolated["builtin"])
        self.assertEqual(h.invoke("telemetry.summary")["requests"], 0)
        self.assertFalse(self.marker.exists())


if __name__ == "__main__":
    unittest.main()
