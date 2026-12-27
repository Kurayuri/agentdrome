"""Offline SDK package, real J01 pipe and synthetic invocation-bound services."""
import argparse
import hashlib
import json
from pathlib import Path
import runpy
import shutil
import subprocess
import sys
import tempfile
import unittest


ROOT = Path(__file__).resolve().parents[3]
WORK = ROOT / "target/v03-cordis-sdk"
SDK = ROOT / "packages/cordis-sdk"
EXAMPLE = ROOT / "examples/cordis-minimal"
PACKAGE = EXAMPLE / "plugin"
FILES = ["manifest.json", "plugin.mjs"]
NODE = None
REQUIRE_NODE = False


class Shipped(unittest.TestCase):
    def test_clean_standalone_entry_and_canonical_hashes(self):
        self.assertEqual({p.name for p in PACKAGE.iterdir()}, {*FILES, "SHA256SUMS"})
        for file in PACKAGE.iterdir():
            self.assertTrue(file.is_file() and file.resolve() == file and file.stat().st_nlink == 1)
        expected = "".join(hashlib.sha256((PACKAGE / name).read_bytes()).hexdigest() + "  " + name + "\n"
                           for name in FILES)
        self.assertEqual((PACKAGE / "SHA256SUMS").read_bytes(), expected.encode())
        self.assertEqual(json.loads((PACKAGE / "manifest.json").read_bytes()),
                         json.loads((EXAMPLE / "manifest.json").read_bytes()))
        entry = (PACKAGE / "plugin.mjs").read_text()
        self.assertNotRegex(entry, r"\b(?:import|require)\b")
        self.assertNotIn("node_modules", entry)
        self.assertNotIn(str(ROOT), entry)


class Isolated(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        node = NODE or shutil.which("node")
        if node:
            cls.node = Path(node).resolve()
            result = subprocess.run([cls.node, "--version"], env={}, capture_output=True, timeout=5)
            if not result.returncode and result.stdout.startswith(b"v24."):
                return
        if REQUIRE_NODE:
            raise RuntimeError("Cordis SDK tests need a local Node.js 24")
        raise unittest.SkipTest("No local Node.js 24")

    def setUp(self):
        WORK.mkdir(parents=True, exist_ok=True)
        temp = tempfile.TemporaryDirectory(dir=WORK.resolve())
        self.addCleanup(temp.cleanup)
        self.directory = Path(temp.name)

    def run_node(self, *args, data=None, status=0):
        env = {"HOME": str(self.directory), "TMPDIR": str(self.directory), "PATH": ""}
        result = subprocess.run([self.node, *args], env=env, cwd=self.directory, input=data,
                                capture_output=True, timeout=30)
        self.assertEqual(result.returncode, status, result.stderr[:500])
        return result


class Runtime(Isolated):
    def setUp(self):
        super().setUp()
        self.runtime = self.directory / "runtime/cordis"
        runpy.run_path(str(ROOT / "scripts/cordis.py"))["build"](self.runtime)
        self.entry = self.directory / "plugin.mjs"
        shutil.copyfile(PACKAGE / "plugin.mjs", self.entry)

    def test_real_j01_without_any_proxy_or_compiler(self):
        manifest = json.loads((PACKAGE / "manifest.json").read_bytes())
        sha = hashlib.sha256(self.entry.read_bytes()).hexdigest()
        address = dict(app="demo", instance="default", generation="9")
        caps = [cap["id"] for cap in manifest["capabilities"]]
        for mode in ["cli", "service"]:
            with self.subTest(mode=mode):
                requests = [
                    ("hello", dict(protocol=1, mode=mode, sha256=sha, plugin=manifest["id"])),
                    ("mount", dict(address, entry=str(self.entry), capabilities=caps)),
                    ("invoke", dict(address, capability="brief.show", input={})),
                    ("invoke", dict(address, capability="brief.help", input={})),
                    ("unmount", address),
                    ("invoke", dict(address, capability="brief.help", input={})),
                ]
                wire = "".join(json.dumps(dict(jsonrpc="2.0", id=i, method=method, params=params)) + "\n"
                               for i, (method, params) in enumerate(requests, 1))
                child = self.run_node(self.runtime / "bootstrap.mjs", data=wire.encode())
                replies = [json.loads(line) for line in child.stdout.splitlines()]
                self.assertEqual([r["id"] for r in replies], list(range(1, len(requests) + 1)))
                self.assertEqual(replies[0]["result"]["cordis"], "4.3.0")
                self.assertEqual(replies[1]["result"]["status"], "ready")
                self.assertEqual(replies[1]["result"]["capabilities"], caps)
                self.assertEqual(replies[2]["error"]["data"]["code"], "invoke_failed")
                self.assertIn("telemetry.summary", replies[3]["result"]["message"])
                self.assertEqual(replies[4]["result"]["status"], "disposed")
                self.assertEqual(replies[5]["error"]["data"]["code"], "stale_generation")

    def test_real_cordis_synthetic_services_and_disposal(self):
        self.run_node(SDK / "test/contract.mjs", self.runtime, self.entry)


class Builder(Isolated):
    @classmethod
    def setUpClass(cls):
        super().setUpClass()
        if not (ROOT / "apps/web/node_modules/typescript").is_dir() and not REQUIRE_NODE:
            raise unittest.SkipTest("No local Web TypeScript compiler")

    def setUp(self):
        super().setUp()
        self.source = self.directory / "index.mts"
        self.manifest = self.directory / "manifest.json"
        self.output = self.directory / "out"
        for file in [self.source, self.manifest]:
            shutil.copyfile(EXAMPLE / file.name, file)

    def rejected(self, reason):
        result = self.run_node(SDK / "build.mjs", self.source, "--output", self.output, status=1)
        self.assertIn(reason, result.stderr.decode())
        self.assertFalse(self.output.exists())

    def test_rebuild_identical_from_javascript_and_typescript(self):
        self.run_node(SDK / "build.mjs", self.source, "--output", self.output)
        for file in PACKAGE.iterdir():
            self.assertEqual((self.output / file.name).read_bytes(), file.read_bytes())
        self.run_node(SDK / "build.mjs", EXAMPLE / "index.mjs", "--check", self.output)
        marker = self.output / "private.txt"
        marker.write_bytes(b"keep")
        result = self.run_node(SDK / "build.mjs", self.source, "--output", self.output, status=1)
        self.assertIn(b"Output differs", result.stderr)
        self.assertEqual(marker.read_bytes(), b"keep")

    def test_rejects_linked_parents_and_added_bom(self):
        alias = self.directory / "alias"
        alias.symlink_to(self.directory, target_is_directory=True)
        result = self.run_node(SDK / "build.mjs", self.source, "--output", alias / "out", status=1)
        self.assertIn(b"Linked output", result.stderr)
        self.assertFalse(self.output.exists())
        shutil.copytree(PACKAGE, self.output)
        entry = self.output / "plugin.mjs"
        entry.write_bytes(b"\xef\xbb\xbf" + entry.read_bytes())
        result = self.run_node(SDK / "build.mjs", self.source, "--check", self.output, status=1)
        self.assertIn(b"Output differs", result.stderr)

    def test_rejects_invalid_manifest_and_missing_phase(self):
        for change, error in [
            ({"inject": ["unknown"]}, "invalid_inject"),
            ({"inject": ["telemetry.summary"] * 2}, "invalid_inject"),
            ({"id": "brief.help"}, "invalid_manifest"),
            ({"id": "plugin.reserved"}, "invalid_manifest"),
            ({"version": 2}, "invalid_manifest"),
            ({"effect": "write"}, "unsupported_effect"),
            ({"effect": "refresh"}, "unsupported_effect"),
            ({"output_schema": []}, "output_schema"),
            ({"source": "builtin"}, "capabilities"),
        ]:
            with self.subTest(change=change):
                manifest = json.loads((EXAMPLE / self.manifest.name).read_bytes())
                manifest["capabilities"][0].update(change)
                self.manifest.write_text(json.dumps(manifest))
                self.rejected(error)

    def test_rejects_dependencies_types_and_links(self):
        original = self.source.read_text()
        for line, error in [
            ("import 'extra'", "Only SDK"),
            ("import('./other.mjs')", "self-contained"),
            ("const result: number = 'x'", "TS2322"),
        ]:
            with self.subTest(line=line):
                self.source.write_text(original + "\n" + line + "\n")
                self.rejected(error)
        self.source.unlink()
        self.source.symlink_to(EXAMPLE / self.source.name)
        self.rejected("ordinary, unlinked")

    def test_compiler_does_not_evaluate_source(self):
        self.source.write_text("throw new Error('plugin executed at build time')\n" + self.source.read_text())
        self.run_node(SDK / "build.mjs", self.source, "--output", self.output)
        self.assertIn("plugin executed at build time", (self.output / "plugin.mjs").read_text())


if __name__ == "__main__":
    parser = argparse.ArgumentParser(add_help=False)
    parser.add_argument("--node")
    parser.add_argument("--require-node", action="store_true")
    args, rest = parser.parse_known_args()
    NODE = args.node
    REQUIRE_NODE = args.require_node
    unittest.main(argv=[sys.argv[0], *rest])
