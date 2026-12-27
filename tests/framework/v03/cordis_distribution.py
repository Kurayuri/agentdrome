"""J01. Exercise the extracted source or the installed Linux runtime in isolation."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import runpy
import shlex
import shutil
import subprocess
import sys
import tarfile
import tempfile
import unittest

if __name__ == "__main__":
    sys.path.insert(0, str(Path(__file__).resolve().parents[1]))

from support import BIN, ROOT, Host


CORDIS = runpy.run_path(str(ROOT / "scripts/cordis.py"))
RUNTIME = Path("runtime/cordis")


def license_check(test, runtime, source):
    """Match full license text to the locked archives, including attribution."""
    packages = json.loads((runtime / "package-lock.json").read_bytes())["packages"]
    test.assertEqual(packages[""]["engines"]["node"], "24.x")
    test.assertEqual(packages["node_modules/@deepseek-ai/cordis"]["version"], "4.3.0")
    for name, record in packages.items():
        if not name:
            continue
        test.assertEqual(record["license"], "MIT")
        test.assertTrue(record["resolved"].startswith("file:vendor/"))
        with tarfile.open(source / record["resolved"].removeprefix("file:")) as archive:
            license_text = archive.extractfile("package/LICENSE").read()
        test.assertIn(b"Copyright", license_text)
        test.assertIn(b"Permission is hereby granted", license_text)
        test.assertEqual((runtime / name / "LICENSE").read_bytes(), license_text)


class Source(unittest.TestCase):
    def test_rebuild_from_archive_without_node_or_npm(self):
        expected = {path.relative_to(ROOT) for path in CORDIS["source_files"]()}
        with tempfile.TemporaryDirectory() as temp, tarfile.open(options.source, "r:gz") as archive:
            # Extract only the allowlisted inputs. Missing build inputs cannot
            # be supplied by the checkout, local node_modules or npm caches.
            sandbox = Path(temp)
            tree = sandbox / "source"
            names = set()
            for item in archive:
                path = Path(*Path(item.name).parts[1:])
                self.assertNotIn("node_modules", path.parts)
                if item.isdir() or not (path.is_relative_to("runtime") or path in expected):
                    continue
                self.assertIn(path, expected)
                self.assertTrue(item.isfile())
                self.assertNotIn(path, names)
                names.add(path)
                dest = tree / path
                dest.parent.mkdir(parents=True, exist_ok=True)
                dest.write_bytes(archive.extractfile(item).read())
            self.assertEqual(names, expected)
            runtime = sandbox / "install" / RUNTIME
            tools = sandbox / "empty"
            tools.mkdir()
            env = {"PATH": str(tools), "HOME": str(sandbox), "LANG": "C.UTF-8"}
            for command in ("build", "verify"):
                subprocess.run([sys.executable, "-I", "-B", tree / "scripts/cordis.py", command,
                                "--output", runtime], cwd=sandbox, env=env, check=True, timeout=15)
            CORDIS["verify"](runtime)
            license_check(self, runtime, tree / RUNTIME)


class RuntimeHost(Host):
    """Apply the fixture PATH before the first command, including init."""
    def __init__(self, root, name, tools):
        self.search = str(tools)
        super().__init__(root, name, "standalone")

    def run(self, *args, **kwargs):
        self.env["PATH"] = self.search
        return super().run(*args, **kwargs)


class Installation(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.sandbox = Path(temp.name)
        self.tools = self.sandbox / "tools"
        self.tools.mkdir()
        self.marker = self.sandbox / "node-called"

    def host(self, name="isolated"):
        host = RuntimeHost(self.sandbox, name, self.tools)
        self.addCleanup(host.stop)
        return host

    def test_distribution_inventory_and_licenses(self):
        runtime = BIN.parent / RUNTIME
        files = CORDIS["verify"](runtime)
        license_check(self, runtime, ROOT / RUNTIME)
        if options.release:
            sums = runtime / "SHA256SUMS"
            files["SHA256SUMS"] = hashlib.sha256(sums.read_bytes()).hexdigest()
            inventory = {}
            for row in (BIN.parent / "SHA256SUMS").read_text().splitlines():
                sha, name = row.split("  ", 1)
                if name.startswith("runtime/"):
                    self.assertNotIn(name, inventory)
                    inventory[name] = sha
            self.assertEqual(inventory, {str(RUNTIME / name): sha for name, sha in files.items()})
            self.assertFalse((BIN.parent / "agentdrome-distribution.json").exists())
            self.assertIn("docs/framework/cordis-runtime.md", (BIN.parent / "README.md").read_text())

    def test_no_node_and_unused_node_leave_v1_and_ledger_available(self):
        host = self.host()
        self.assertIsNone(shutil.which("node", path=host.env["PATH"]))
        result = host.run("plugin", "runtime", fail=True)
        self.assertIn("node", (result.stdout + result.stderr).lower())
        self.assertEqual(host.invoke("account.list")["accounts"], [])
        self.assertEqual(host.invoke("telemetry.summary")["requests"], 0)
        host.start()
        self.assertEqual(host.invoke("analysis.usage")["total"]["requests"], 0)
        host.stop()
        # A failure to access Node must not be silently swallowed by normal
        # operations. Record any attempt, including a mere version check.
        fake = self.tools / "node"
        fake.write_text("#!/bin/sh\n: > " + shlex.quote(str(self.marker)) + "\nexit 9\n")
        fake.chmod(0o700)
        host = self.host("unused")
        self.assertEqual(host.invoke("analysis.usage")["total"]["requests"], 0)
        host.start()
        self.assertEqual(host.invoke("telemetry.summary")["requests"], 0)
        host.stop()
        self.assertFalse(self.marker.exists())
        host.run("plugin", "runtime", fail=True)
        self.assertTrue(self.marker.exists(), "The probe must actually detect the fixture node")

    def test_node24_detection_explicit_path_and_no_fallback(self):
        node = os.getenv("AGENTDROME_NODE_BIN", shutil.which("node"))
        if node:
            self.assertTrue(Path(node).is_absolute())
        version = subprocess.check_output([node, "--version"], text=True, timeout=10).strip() if node else ""
        if not re.fullmatch(r"v24\.\d+\.\d+", version) and not options.require_node:
            self.skipTest("Supply Node.js 24 for positive detection")
        self.assertRegex(version, r"^v24\.\d+\.\d+$")
        host = self.host()
        expected = {"node": version, "cordis": "4.3.0"}
        (self.tools / "node").symlink_to(Path(node).resolve())
        self.assertEqual(host.json("plugin", "runtime"), expected)
        host.env["AGENTDROME_NODE_BIN"] = str(self.tools / "missing")
        host.run("plugin", "runtime", fail=True)
        (self.tools / "node").unlink()
        host.env["AGENTDROME_NODE_BIN"] = str(Path(node).resolve())
        self.assertEqual(host.json("plugin", "runtime"), expected)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__, add_help=False)
    parser.add_argument("--source", type=Path)
    parser.add_argument("--release", action="store_true")
    parser.add_argument("--require-node", action="store_true")
    options, rest = parser.parse_known_args()
    unittest.main(argv=[sys.argv[0], *rest], defaultTest="Source" if options.source else "Installation")
