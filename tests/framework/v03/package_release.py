"""K02–K03. Directory package authority, atomic updates and rollback through a real host."""
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

import cordis_assets

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from support import Host, ROOT, until

if "--require-node" in sys.argv:
    sys.argv.remove("--require-node")
    cordis_assets.REQUIRE_NODE = True
cordis_assets.NODE = os.getenv("AGENTDROME_NODE_BIN")
PACKAGE = "release-test"
IDS = ["first-script", "second-script"]
SDK = (ROOT / "packages/cordis-sdk/index.mjs").read_text()


def save(path, data):
    path.write_bytes(data)
    path.chmod(0o600)


def component(folder, name, version, *, failure="", expanded=False):
    entry = f"{name}.mjs"
    capability = f"{name}.show"
    manifest = {
        "id": name, "name": name, "protocol": 1, "version": version,
        "capabilities": [{"id": capability, "title": "Show", "effect": "read"}],
        "requires": ["test.private"] + (["test.added"] if expanded else []),
    }
    code = SDK + """
import { appendFileSync } from 'node:fs'
export const apply = definePlugin(MANIFEST, ctx => {
  const log = tag => appendFileSync('audit.log', tag + ' ' + ctx.ad.mode + ' VERSION\\n')
  log('enter')
  BREAK
  ctx.effect(() => { log('open'); return () => log('close') })
  ctx.ad.handle('CAPABILITY', () => ({ version:'VERSION', pid:process.pid, mode:ctx.ad.mode }))
})
""".replace("MANIFEST", json.dumps(manifest)).replace("VERSION", version).replace(
        "CAPABILITY", capability).replace("BREAK", failure)
    save(folder / entry, code.encode())
    return {"entry": entry, "runtime": "cordis", "manifest": manifest}


def release(folder, version="1.0.0", *, broken="", expanded=False):
    folder.mkdir(mode=0o700, exist_ok=True)
    components = [
        component(folder, IDS[0], version),
        component(folder, IDS[1], version, failure=broken, expanded=expanded),
    ]
    resources = [{"path": c["entry"], "sha256": hashlib.sha256(
        (folder / c["entry"]).read_bytes()).hexdigest()} for c in components]
    save(folder / "manifest.json", json.dumps({
        "format": 1, "id": PACKAGE, "version": version, "minimum_host": "0.2.1",
        "components": components, "resources": resources,
    }).encode())
    return folder


class Release(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.host = Host(temp.name, "release", "standalone")
        self.addCleanup(self.host.stop)
        self.initial = release(self.host.root / "old")
        self.new = self.host.root / "candidate"

    def package(self, *args):
        return self.host.json("plugin", "package", *args)

    def confirm(self, command, target, preview=None, *, fail=False):
        preview = preview or self.package(command, target)
        flags = [] if command == "uninstall" else ["--trust"]
        result = self.host.run("plugin", "package", command, target, *flags, "--apply",
                               "--expect", preview["confirmation"], fail=fail)
        if not fail:
            self.assertTrue(json.loads(result.stdout)["applied"])
        return result

    def records(self):
        return {row["manifest"]["id"]: row for row in self.host.json("plugin", "list")
                if row["manifest"]["id"] in IDS}

    def activate(self):
        self.host.env["AGENTDROME_NODE_BIN"] = cordis_assets.node24()
        self.host.start()
        self.confirm("install", self.initial)
        for name in IDS:
            self.host.json("plugin", "enable", name, "--apply")
        self.check_version("1.0.0")

    def check_version(self, version):
        packages, = self.package("list")["packages"]
        self.assertEqual(packages["active"]["manifest"]["version"], version)
        for name in IDS:
            reply = self.host.invoke(f"{name}.show")
            self.assertEqual((reply["version"], reply["mode"]), (version, "service"))

    def test_retry_and_diagnostics_target_only_the_reviewed_worker(self):
        node = cordis_assets.node24()
        host = self.host
        missing = host.root / "node-not-installed"
        host.env["AGENTDROME_NODE_BIN"] = str(missing)
        host.run("plugin", "retry", IDS[0], "--apply", fail=True)
        host.start()
        self.confirm("install", self.initial)
        for name in IDS:
            host.json("plugin", "enable", name, "--apply")

        def waiting():
            status = host.json("plugin", "doctor")["scripts"]
            self.assertEqual(status["mode"], "service")
            return {r["plugin"] for r in status["plugins"] if r["state"] == "waiting_runtime"
                    and r["retryable"] and r["last_error"] == "cordis_node_missing"} == set(IDS)

        until(waiting, "both scripts waiting for Node")
        self.assertEqual(host.json("plugin", "retry", IDS[0])["status"], "preview")
        self.assertEqual(host.json("plugin", "retry", IDS[0], "--apply")["state"],
                         "waiting_runtime")
        missing.symlink_to(node)
        self.assertTrue(waiting())
        self.assertFalse(list((host.home / "cordis").glob("*/audit.log")))
        ready = host.json("plugin", "retry", IDS[0], "--apply")
        self.assertEqual(ready["state"], "ready")
        host.run("plugin", "retry", IDS[0], "--apply", fail=True)
        self.assertEqual(host.invoke(IDS[0] + ".show")["mode"], "service")
        report = host.json("plugin", "doctor")
        workers = {r["plugin"]: r for r in report["scripts"]["plugins"]}
        self.assertEqual(workers[IDS[1]]["state"], "waiting_runtime")
        metrics = {r["plugin"]: r for r in report["metrics"]["plugins"]}
        first = metrics[IDS[0]]
        self.assertEqual((first["runtime"], first["calls"], first["succeeded"],
                          first["active"], first["restarts"]), ("cordis", 1, 1, 0, 1))
        self.assertFalse((host.home / "cordis" / IDS[1] / "audit.log").exists())
        host.json("plugin", "disable", IDS[1], "--apply")
        host.run("plugin", "retry", IDS[1], "--apply", fail=True)
        host.stop()
        host.start()
        self.assertFalse(self.records()[IDS[1]]["enabled"])
        self.assertEqual(host.invoke(IDS[0] + ".show")["mode"], "service")
        self.assertFalse((host.home / "cordis" / IDS[1] / "audit.log").exists())

    def test_approval_pins_files_and_registry_and_grants_no_execution(self):
        self.host.env["AGENTDROME_NODE_BIN"] = "/missing/agentdrome-test-node"
        first = self.package("inspect", self.initial)
        self.assertEqual(first["action"], "install")
        self.assertFalse((self.host.home / "packages").exists())
        self.host.run("plugin", "package", "install", self.initial, "--expect",
                      first["confirmation"], "--apply", fail=True)
        path = self.initial / "first-script.mjs"
        save(path, path.read_bytes() + b"\n")
        self.confirm("install", self.initial, first, fail=True)
        self.assertFalse(self.records())
        release(self.initial)
        second = self.package("install", self.initial)
        self.host.json("plugin", "disable", "kicker", "--apply")
        self.confirm("install", self.initial, second, fail=True)
        self.confirm("install", self.initial)
        self.assertTrue(all(not r["enabled"] and not r["grants"] for r in self.records().values()))
        self.assertFalse((self.host.home / "cordis").exists())
        self.host.run("plugin", "uninstall", IDS[0], "--apply", fail=True)
        self.assertEqual(len(self.records()), 2)

    def test_failed_second_component_restores_the_whole_previous_release(self):
        self.activate()
        release(self.new, "2.0.0", broken="throw new Error('test failure')")
        self.confirm("install", self.new, fail=True)
        self.check_version("1.0.0")
        self.assertNotIn("previous", self.package("list")["packages"][0])
        self.host.stop()
        self.host.start()
        self.check_version("1.0.0")

    def test_rollback_grant_expansion_and_private_data_retention(self):
        self.activate()
        self.host.json("plugin", "authorize", IDS[1], "--allow", "test.private", "--apply")
        upgraded = release(self.new, "2.0.0")
        self.confirm("install", upgraded)
        self.check_version("2.0.0")
        self.assertEqual(self.records()[IDS[1]]["grants"], [])
        self.confirm("rollback", PACKAGE)
        self.check_version("1.0.0")
        self.assertEqual(self.records()[IDS[1]]["grants"], [])
        release(self.new, "3.0.0", expanded=True)
        self.confirm("install", self.new)
        records = self.records()
        self.assertTrue(records[IDS[0]]["enabled"])
        self.assertFalse(records[IDS[1]]["enabled"])
        self.assertEqual(records[IDS[1]]["grants"], [])
        self.host.run("plugin", "package", "uninstall", PACKAGE, fail=True)
        self.host.json("plugin", "disable", IDS[0], "--apply")
        self.confirm("uninstall", PACKAGE)
        self.assertEqual(self.records(), {})
        for name in IDS:
            self.assertTrue((self.host.home / "cordis" / name / "audit.log").is_file())

    def test_interrupted_upgrade_cannot_publish_half_a_directory(self):
        self.activate()
        release(self.new, "2.0.0", broken="const end = Date.now() + 4000; while (Date.now() < end) {}")
        plan = self.package("install", self.new)
        marker = self.host.home / "cordis" / IDS[1] / "audit.log"
        with subprocess.Popen([*self.host.command, "plugin", "package", "install", self.new,
                               "--expect", plan["confirmation"], "--trust", "--apply"],
                              env=self.host.env, cwd=self.host.root, stdout=subprocess.PIPE,
                              stderr=subprocess.PIPE) as request:
            try:
                until(lambda: "enter service 2.0.0" in marker.read_text(), "second candidate startup")
                self.host.process.kill()
                self.host.process.wait(timeout=8)
                request.communicate(timeout=8)
                self.assertNotEqual(request.returncode, 0)
            finally:
                if request.poll() is None:
                    request.kill()
                    request.wait(timeout=8)
        self.host.stop()
        self.host.start()
        self.check_version("1.0.0")


if __name__ == "__main__":
    unittest.main()
