"""Single-node rollouts with disposable homes, a fake user manager and real hosts."""
import fcntl
import json
import os
from pathlib import Path
import shlex
import shutil
import socketserver
import sqlite3
import subprocess
import sys
import tempfile
import threading
import unittest

from support import BIN, ROOT, Host, port, until
from v03.source import (
    copy_program, copy_release, digest, linked_plugins, manifest, marked_program, process_program,
)


BUILTINS = "agentdrome-builtins.json"
SYSTEMCTL = """#!/usr/bin/python3
import json, os, socket, sys
with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as sock:
    sock.connect(os.environ["HOME"] + "/control")
    sock.sendall(json.dumps(sys.argv[1:]).encode() + b"\\n")
    code, output = json.loads(sock.makefile().readline())
    print(output, end="")
    sys.exit(code)
"""


class Request(socketserver.StreamRequestHandler):
    def handle(self):
        args = json.loads(self.rfile.readline())
        result = self.server.manager.call(args)
        self.wfile.write(json.dumps(result).encode() + b"\n")


class Manager:
    """Own and reap every process. No real systemd calls, including cleanup."""
    def __init__(self, host, unit):
        self.host = host
        self.unit = unit
        self.service = None
        self.enabled = True
        self.fail = None
        self.after_enable = None
        self.before_start = None
        self.calls = []
        self.override = ""
        self.server = socketserver.UnixStreamServer(str(host.root / "control"), Request)
        self.server.manager = self
        self.thread = threading.Thread(target=self.server.serve_forever, daemon=True)
        self.thread.start()

    def close(self):
        self.server.shutdown()
        self.thread.join()
        self.server.server_close()
        self.stop()

    def stop(self):
        if self.service:
            self.service.terminate()
            self.service.wait(timeout=10)
            self.service = None

    def call(self, args):
        assert args[:2] == ["--user", "--no-pager"]
        op = args[2]
        assert op == "daemon-reload" or args[3] == self.unit.name
        self.calls.append(op)
        if op == self.fail:
            return 1, ""
        if op == "show":
            running = self.service and self.service.poll() is None
            return 0, (
                f"LoadState=loaded\nFragmentPath={self.unit}\nDropInPaths={self.override}\n"
                "NeedDaemonReload=no\n"
                f"ActiveState={'active' if running else 'inactive'}\n"
                f"SubState={'running' if running else 'dead'}\n"
                f"MainPID={self.service.pid if running else 0}\n"
                f"UnitFileState={'enabled' if self.enabled else 'disabled'}\n"
            )
        if op == "start":
            assert not self.service
            if self.before_start:
                hook, self.before_start = self.before_start, None
                hook()
            command = self.unit.read_text().split("ExecStart=:", 1)[1].splitlines()[0]
            args = shlex.split(command.replace("%%", "%"))
            assert Path(args[0]).is_relative_to(self.host.root.parent)
            with (self.host.root / "service.log").open("wb") as log:
                self.service = subprocess.Popen(
                    args, env=self.host.env, cwd=self.host.root, stdin=subprocess.DEVNULL,
                    stdout=subprocess.DEVNULL, stderr=log)
        elif op == "stop":
            self.stop()
        elif op in ("enable", "disable"):
            self.enabled = op == "enable"
            if self.enabled and self.after_enable:
                hook, self.after_enable = self.after_enable, None
                hook()
        else:
            assert op == "daemon-reload"
        return 0, ""


def packages(root, plugins):
    old = root / "old release %h"
    new = root / "new release %h"
    linked = linked_plugins(plugins)
    # Each release must own independent copies of the host and its exact
    # programs. Damaging a candidate must never modify the previous package.
    for folder, title in ((old, "old"), (new, "new")):
        (folder / "web").mkdir(parents=True)
        (folder / "web/index.html").write_text(title)
        copy_release(folder, plugins)
        if linked:
            table = {"format": 1, "host_sha256": digest(folder / "agentdrome"), "plugins": linked}
            (folder / BUILTINS).write_text(json.dumps(table) + "\n", encoding="utf-8")
        # Both installations use the current build even while it shares
        # 0.2.1's version string. Legacy packages are tested separately.
        shutil.copytree(BIN.parent / "runtime/cordis", folder / "runtime/cordis")
    return old, new, manifest(old), manifest(new)


@unittest.skipUnless(sys.platform.startswith("linux"), "Linux user services only")
class ManagedNode(unittest.TestCase):
    home_suffix = ""

    def setUp(self):
        self.addCleanup(os.umask, os.umask(0o077))
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        root = Path(tmp.name)
        h = self.host = Host(root, "node", "hub")
        h.command[2] += self.home_suffix
        h.pair(Host(root, "peer", "node"))
        snapshot = h.json("capabilities")
        self.version = snapshot["host_version"]
        # Damage an actual file while keeping the health gate's required
        # set inclusive of the linked implementations.
        self.enabled = next(p["manifest"]["id"] for p in snapshot["plugins"]
                            if process_program(p) and p["enabled"])
        self.old, self.new, self.before, self.after = packages(root, snapshot["plugins"])
        tools = h.root / "tools"
        tools.mkdir()
        (tools / "systemctl").write_text(SYSTEMCTL)
        (tools / "systemctl").chmod(0o700)
        h.env.update(PATH=str(tools), XDG_CONFIG_HOME=str(h.root / "config"))
        self.port = port()
        self.peer = port()
        while self.peer == self.port:
            self.peer = port()
        args = ("service", "install", "--port", str(self.port), "--peer-listen",
                f"127.0.0.1:{self.peer}", "--web-dir", str(self.old / "web"))
        h.command[0] = str(self.old / "agentdrome")
        self.unit = Path(h.json(*args)["path"])
        self.manager = Manager(h, self.unit)
        self.addCleanup(self.manager.close)
        h.json(*args, "--apply")
        h.command[0] = str(BIN)
        self.unit_text = self.unit.read_text()
        h.json("service", "start", "--apply")
        def ready():
            if self.manager.service.poll() is not None:
                self.fail((h.root / "service.log").read_text()[:300])
            return (h.home / "endpoint.json").is_file()
        until(ready, "initial service")
        self.target = ("--node-id", h.id, "--batch", "pilot-1")
        self.switch = ("rollout", "switch", *self.target, "--release", str(self.new),
                       "--sha256", self.after, "--version", self.version)
        self.resume = ("rollout", "resume", *self.target)
        self.rollback = ("rollout", "rollback", *self.target, "--sha256", self.before)
        self.record = h.home / "rollouts.json"

    def preview(self, *args):
        result = self.host.json(*args)
        self.assertEqual(result["status"], "preview")
        return result["result"]["plan_sha256"]

    def apply(self, *args):
        digest = self.preview(*args)
        return self.host.json(*args, "--apply", "--expect", digest)["result"]


class LegacyService(ManagedNode):
    home_suffix = "/"

    def test_unit_named_after_trailing_slash_cannot_bypass_maintenance(self):
        result = self.host.run(*self.switch, fail=True)
        self.assertIn("canonical service home", result.stderr)
        self.assertNotIn("stop", self.manager.calls)
        self.assertFalse(self.record.exists())
        self.assertEqual(self.host.json("capabilities")["node"]["id"], self.host.id)


class NodeRollout(ManagedNode):
    def test_linked_inventory_is_checked_before_stopping_even_with_new_outer_digest(self):
        h = self.host
        path = self.new / BUILTINS
        linked = linked_plugins(h.json("plugin", "list"))
        if not linked:
            self.assertFalse(path.exists())
            # Without linked evidence, even a future builtin ID needs its
            # original program. A fresh package checksum cannot waive it.
            (self.new / "agentdrome-kicker").unlink()
            missing = (*self.switch[:-3], manifest(self.new), *self.switch[-2:])
            h.run(*missing, "--apply", "--expect", self.preview(*missing), fail=True)
            self.assertNotIn("stop", self.manager.calls)
            self.assertFalse(self.record.exists())
            return
        table = json.loads(path.read_text(encoding="utf-8"))
        self.assertEqual(table["plugins"], linked)
        self.assertEqual(table["host_sha256"], digest(self.new / "agentdrome"))
        for name in linked:
            self.assertFalse((self.new / ("agentdrome-" + name)).exists())

        def switch():
            return (*self.switch[:-3], manifest(self.new), "--version", "0.3.0")

        self.preview(*switch())
        for change in ({"host_sha256": "0" * 64}, {"plugins": [*linked[:-1], "unknown"]}):
            with self.subTest(change=change):
                path.write_text(json.dumps({**table, **change}), encoding="utf-8")
                h.run(*switch(), fail=True)
        path.unlink()
        h.run(*switch(), fail=True)
        self.assertNotIn("stop", self.manager.calls)
        self.assertFalse(self.record.exists())
        self.assertTrue(self.manager.enabled)
        self.assertEqual(self.unit_text, self.unit.read_text())

    def test_runtime_inventory_checked_before_stopping_even_with_new_outer_digest(self):
        h = self.host
        runtime = self.new / "runtime/cordis"

        def switch(version):
            return (*self.switch[:-3], manifest(self.new), "--version", version)

        self.preview(*switch(self.version))
        original = runtime.stat().st_mode & 0o777
        runtime.chmod(original | 0o020)
        result = h.run(*switch(self.version), fail=True)
        self.assertIn("unsafe distribution directory", result.stderr)
        runtime.chmod(original)
        extra = runtime / "unexpected.mjs"
        extra.write_text("throw new Error()")
        h.run(*switch(self.version), fail=True)
        extra.unlink()
        entry = runtime / "bootstrap.mjs"
        entry.write_text("// replaced")
        h.run(*switch(self.version), fail=True)
        entry.unlink()
        h.run(*switch(self.version), fail=True)
        (self.new / "runtime").rename(h.root / "runtime")
        h.run(*switch("0.2.2"), fail=True)
        # A development version cannot override positive evidence that
        # this package was built after Cordis.
        current = h.json("plugin", "list")
        linked = linked_plugins(current)
        if linked:
            result = h.run(*switch("0.2.1"), fail=True)
            self.assertIn("missing the Cordis runtime", result.stderr)
            (self.new / BUILTINS).unlink()
        # Recreate the complete pre-Cordis layout. When R01 is supplied,
        # verify and use the original host and all its default executables.
        if frozen := os.environ.get("AGENTDROME_BASELINE_DIR"):
            inventory = json.loads((ROOT / "docs/v0.3/baseline-inventory.json").read_text())
            names = ["agentdrome-" + p["manifest"]["id"] for p in current if p["builtin"]]
            for name in ["agentdrome", *names]:
                file = self.new / name
                file.unlink(missing_ok=True)
                copy_program(Path(frozen) / file.name, file)
                self.assertEqual(digest(file), inventory["programs"][file.name]["sha256"])
        else:
            programs = Path(os.environ.get("AGENTDROME_TEST_PROGRAMS", BIN.parent))
            for name in linked:
                program = "agentdrome-" + name
                copy_program(programs / program, self.new / program)
        self.assertFalse((self.new / BUILTINS).exists())
        self.assertFalse((self.new / "runtime").exists())
        self.preview(*switch("0.2.1"))
        self.assertNotIn("stop", self.manager.calls)
        self.assertFalse(self.record.exists())
        self.assertTrue(self.manager.enabled)

    def test_untrusted_release_or_changed_service_never_stops(self):
        h = self.host
        h.run("--node", h.id, *self.switch, fail=True)
        h.run(*self.switch[:3], "another", *self.switch[4:], fail=True)
        wrong = (*self.switch[:3], "30000000-0000-4000-8000-000000000000", *self.switch[4:])
        h.run(*wrong, "--apply", "--expect", self.preview(*wrong), fail=True)
        h.run(*self.switch[:-3], "0" * 64, *self.switch[-2:], fail=True)
        lower = (*self.switch[:-1], "0.0.1")
        h.run(*lower, "--apply", "--expect", self.preview(*lower), fail=True)
        self.manager.override = "/not-managed.conf"
        h.run(*self.switch, fail=True)
        self.manager.override = ""
        endpoint = h.home / "endpoint.json"
        saved = h.root / "held-endpoint"
        endpoint.rename(saved)
        digest = self.preview(*self.switch)
        self.assertFalse(endpoint.exists())
        saved.rename(endpoint)
        stale = (*self.switch[:5], "pilot-2", *self.switch[6:])
        h.run(*stale, "--apply", "--expect", digest, fail=True)
        self.record.symlink_to(h.home / "host.sqlite3")
        h.run(*self.switch, "--apply", "--expect", digest, fail=True)
        self.record.unlink()
        plugin = self.new / ("agentdrome-" + self.enabled)
        plugin.rename(h.root / "missing")
        incomplete = (*self.switch[:-3], manifest(self.new), *self.switch[-2:])
        h.run(*incomplete, "--apply", "--expect", self.preview(*incomplete), fail=True)
        (h.root / "missing").rename(plugin)
        self.assertEqual(manifest(self.new), self.after)
        marker = h.root / "unexpected"
        (self.new / "agentdrome").write_text(f"#!/bin/sh\n: > '{marker}'\n")
        h.run(*self.switch, "--apply", "--expect", digest, fail=True)
        self.assertFalse(marker.exists())
        self.assertFalse(self.record.exists())
        self.assertNotIn("stop", self.manager.calls)
        self.assertTrue(self.manager.enabled)
        self.assertEqual(self.unit_text, self.unit.read_text())

    def test_failed_reload_can_resume_without_double_writes(self):
        h = self.host
        self.assertEqual(self.apply(*self.switch)["stage"], "stopped")
        self.assertIsNone(self.manager.service)
        self.assertFalse(self.manager.enabled)
        h.run("service", "start", "--apply", fail=True)
        h.run("capabilities", fail=True)
        alias = h.root.parent / "alias"
        alias.symlink_to(h.root)
        h.command[2] = str(alias / "state")
        h.run("capabilities", fail=True)
        h.run("service", "install", "--apply", fail=True)
        h.command[2] = str(h.home) + "/"
        h.run("capabilities", fail=True)
        h.run("service", "install", "--apply", fail=True)
        h.command[2] = str(h.root.parent / "peer/state")
        self.assertNotEqual(h.json("capabilities")["node"]["id"], h.id)
        h.command[2] = str(h.home)
        self.assertFalse((h.home / "endpoint.json").exists())
        h.run("rollout", "resume", "--node-id", h.id, "--batch", "other", fail=True)
        with (h.home / "host.lock").open("rb") as lock:
            fcntl.flock(lock, fcntl.LOCK_EX)
            h.run(*self.resume, fail=True)
        plan = self.preview(*self.resume)
        self.manager.fail = "daemon-reload"
        h.run(*self.resume, "--apply", "--expect", plan, fail=True)
        self.assertEqual(self.unit_text, self.unit.read_text())
        self.assertEqual(h.json("rollout", "status")["history"][-1]["status"], "failed")
        self.assertIsNone(self.manager.service)
        self.manager.fail = None
        result = self.apply(*self.resume)
        self.assertEqual(result["status"], "applied")
        self.assertTrue(self.manager.enabled)
        self.assertIn(f"serve --port {self.port} --peer-listen 127.0.0.1:{self.peer}", self.unit.read_text())
        self.assertIn('new release %%h/web"', self.unit.read_text())
        self.assertEqual(h.json("capabilities")["node"]["id"], h.id)
        self.assertEqual(self.manager.calls.count("start"), 2)
        self.assertEqual(self.record.stat().st_mode & 0o777, 0o600)
        self.assertNotIn(str(h.root.parent), self.record.read_text())
        self.assertEqual(json.loads(self.record.read_text()), [result])

    def test_version_mismatch_never_launches_candidate_and_preserves_disabled_startup(self):
        h = self.host
        self.manager.enabled = False
        self.apply(*self.switch[:-1], "999.0.0")
        h.run(*self.resume, "--apply", "--expect", self.preview(*self.resume), fail=True)
        self.assertEqual(self.manager.calls.count("start"), 1)
        self.assertEqual(self.unit_text, self.unit.read_text())
        self.apply(*self.rollback)
        self.assertEqual(self.apply(*self.resume)["status"], "rolled_back")
        self.assertFalse(self.manager.enabled)

    def test_interrupted_stop_can_be_cancelled_without_switching(self):
        h = self.host
        self.manager.fail = "stop"
        h.run(*self.switch, "--apply", "--expect", self.preview(*self.switch), fail=True)
        self.assertTrue(self.manager.enabled)
        self.assertEqual(h.json("rollout", "status")["history"][-1]["status"], "failed")
        self.manager.fail = None
        self.apply(*self.rollback)
        self.assertEqual(self.apply(*self.resume)["status"], "rolled_back")
        self.assertEqual(self.unit_text, self.unit.read_text())
        self.assertTrue(self.manager.enabled)

    def test_failed_cleanup_still_disables_automatic_startup(self):
        h, manager = self.host, self.manager
        self.apply(*self.switch)
        self.apply(*self.rollback)

        def exit_and_reject_stop():
            manager.stop()
            manager.fail = "stop"

        manager.after_enable = exit_and_reject_stop
        h.run(*self.resume, "--apply", "--expect", self.preview(*self.resume), fail=True)
        self.assertEqual(manager.calls[-2:], ["stop", "disable"])
        self.assertFalse(manager.enabled)
        self.assertIsNone(manager.service)
        row = h.json("rollout", "status")["history"][-1]
        self.assertEqual((row["action"], row["stage"], row["status"]),
                         ("rollback", "starting", "failed"))

    def test_legacy_plan_without_plugin_evidence_can_be_inspected_but_not_reused(self):
        h = self.host
        enabled = sorted(p["manifest"]["id"] for p in h.json("capabilities")["plugins"]
                         if p["builtin"] and p["enabled"])
        self.apply(*self.switch)
        private = self.unit.parent / ("." + self.unit.name + ".rollout") / "current.json"
        saved = json.loads(private.read_text())
        self.assertEqual(saved["plan"].pop("enabled_builtins"), enabled)
        self.assertNotIn("enabled_builtins", self.record.read_text())
        private.write_text(json.dumps(saved))
        self.assertEqual(h.json("rollout", "status")["history"][-1]["stage"], "stopped")
        for args in (self.resume, self.rollback):
            self.assertIn("no enabled plugin inventory", h.run(*args, fail=True).stderr)
        h.run("capabilities", fail=True)
        self.assertFalse(self.manager.enabled)
        self.assertIsNone(self.manager.service)

    def test_health_rejects_lost_plugin_even_when_the_program_exists(self):
        self.assertTrue((self.new / ("agentdrome-" + self.enabled)).is_file())
        self.check_lost_plugin(self.enabled)

    def test_health_rejects_a_lost_checker_in_either_package_layout(self):
        linked = linked_plugins(self.host.json("plugin", "list"))
        self.assertEqual((self.new / BUILTINS).is_file(), "kicker" in linked)
        self.check_lost_plugin("kicker")

    def check_lost_plugin(self, name):
        h = self.host
        self.apply(*self.switch)

        def change_registry_at_startup():
            # Only this disposable host: model a candidate that drops an
            # existing registration during startup despite a complete package.
            with sqlite3.connect(h.home / "host.sqlite3") as db:
                state = json.loads(db.execute("SELECT v FROM kv WHERE k='registry'").fetchone()[0])
                state["disabled"].append(name)
                db.execute("UPDATE kv SET v=? WHERE k='registry'", (json.dumps(state),))

        self.manager.before_start = change_registry_at_startup
        result = h.run(*self.resume, "--apply", "--expect", self.preview(*self.resume), fail=True)
        self.assertIn("lost an enabled bundled plugin", result.stderr)
        self.assertEqual(h.json("rollout", "status")["history"][-1]["status"], "failed")
        self.assertFalse(self.manager.enabled)
        self.assertIsNone(self.manager.service)
        self.assertIn("data changed", h.run(*self.resume, fail=True).stderr)

    def test_recomputed_package_checksum_cannot_authorize_a_replacement(self):
        h = self.host
        name = "agentdrome-" + self.enabled
        original = next(row["manifest"] for row in h.json("plugin", "list")
                        if row["manifest"]["id"] == self.enabled)
        marker = h.root / "unexpected-entry"
        marked_program(self.new / name, original, marker)
        updated = manifest(self.new)
        self.assertNotEqual(updated, self.after)
        self.assertEqual(manifest(self.old), self.before)
        # The caller explicitly accepts the changed package. Only the
        # candidate host can verify its own linked program inventory.
        switch = (*self.switch[:-3], updated, *self.switch[-2:])
        self.assertEqual(self.apply(*switch)["stage"], "stopped")
        result = h.run(*self.resume, "--apply", "--expect", self.preview(*self.resume), fail=True)
        self.assertFalse(marker.exists())
        self.assertIn("check enabled bundled plugins", result.stderr)
        self.assertEqual(self.manager.calls[-2:], ["stop", "disable"])
        self.assertFalse(self.manager.enabled)
        self.assertIsNone(self.manager.service)
        row = h.json("rollout", "status")["history"][-1]
        self.assertEqual((row["stage"], row["status"]), ("starting", "failed"))

    def test_interrupted_enable_recovers_only_after_confirmed_disable_and_resume(self):
        h, manager = self.host, self.manager
        # Cancel a failed stop so this retry may legitimately reuse the
        # original database without passing restored data to an old host.
        manager.fail = "stop"
        h.run(*self.switch, "--apply", "--expect", self.preview(*self.switch), fail=True)
        manager.fail = None
        self.apply(*self.rollback)
        enabled, release = threading.Event(), threading.Event()

        def hold_reply():
            enabled.set()
            release.wait(30)

        manager.after_enable = hold_reply
        args = [*h.command, *self.resume, "--apply", "--expect", self.preview(*self.resume)]
        with subprocess.Popen(args, cwd=h.root, env=h.env, stdin=subprocess.DEVNULL,
                              stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL) as command:
            try:
                self.assertTrue(enabled.wait(30))
            finally:
                command.terminate()
                command.wait(timeout=10)
                release.set()
        manager.stop()
        self.assertTrue(manager.enabled)
        row = h.json("rollout", "status")["history"][-1]
        self.assertEqual((row["stage"], row["status"]), ("starting", "running"))

        # An automatic restart cannot use an abandoned Starting record.
        manager.call(["--user", "--no-pager", "start", self.unit.name])
        self.assertNotEqual(manager.service.wait(timeout=10), 0)
        self.assertIn("maintenance", (h.root / "service.log").read_text())
        manager.stop()
        self.assertIn("service disable", h.run(*self.resume, fail=True).stderr)
        h.run("service", "start", "--apply", fail=True)
        h.run("service", "enable", "--apply", fail=True)
        h.run("capabilities", fail=True)
        self.assertEqual(h.json("service", "disable")["status"], "preview")
        self.assertTrue(manager.enabled)
        h.json("service", "disable", "--apply")
        self.assertFalse(manager.enabled)
        self.assertEqual(self.apply(*self.resume)["status"], "rolled_back")
        self.assertTrue(manager.enabled)
        self.assertEqual(self.unit_text, self.unit.read_text())

    def test_rollback_requires_verified_old_data_and_preserves_newer_writes(self):
        h = self.host
        archive, key = str(h.root / "cold.archive"), str(h.root / "backup.key")
        self.apply(*self.switch)
        self.apply("recovery", "backup", archive, "--key-file", key, "--create-key")
        self.assertEqual(self.apply(*self.resume)["status"], "applied")
        latest = h.home / "data/after-upgrade"
        latest.write_text("preserve this offline")
        self.assertEqual(self.apply(*self.rollback)["stage"], "restoring")
        h.run(*self.resume, fail=True)
        self.assertIsNone(self.manager.service)
        self.assertIn("new release", self.unit.read_text())
        sealed = h.root / "sealed"
        h.home.rename(sealed)
        self.assertEqual(h.json("rollout", "status")["history"][-1]["stage"], "restoring")
        alias = h.root.parent / "held-home-alias"
        alias.symlink_to(h.root)
        for spelling in (str(h.home) + "/", str(alias / "state")):
            h.command[2] = spelling
            h.run("capabilities", fail=True)
            h.run("service", "install", "--apply", fail=True)
        self.assertFalse(h.home.exists())
        h.command[2] = str(sealed)
        self.apply("recovery", "restore", archive, "--key-file", key, "--to", str(h.home))
        h.command[2] = str(h.home)
        h.run(*self.resume, fail=True)
        wrong = h.root / "wrong.key"
        wrong.write_bytes(bytes(32))
        h.run(*self.resume, "--key-file", str(wrong), fail=True)
        data = h.home / "data/drift"
        data.write_text("post-restore")
        h.run(*self.resume, "--key-file", key, fail=True)
        data.unlink()
        self.assertEqual(self.apply(*self.resume, "--key-file", key)["status"], "rolled_back")
        self.assertEqual(self.unit_text, self.unit.read_text())
        self.assertTrue(self.manager.enabled)
        self.assertEqual(h.json("capabilities")["node"]["id"], h.id)
        self.assertEqual((sealed / "data/after-upgrade").read_text(), "preserve this offline")
        self.assertEqual([r["status"] for r in json.loads(self.record.read_text())],
                         ["applied", "rolled_back"])


if __name__ == "__main__":
    unittest.main()
