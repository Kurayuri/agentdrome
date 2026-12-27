"""Release table inputs and Cargo artifact selection without a cross toolchain."""
import hashlib
import json
import os
from pathlib import Path
import runpy
import sys
import tarfile
import tempfile
import unittest
from unittest.mock import patch


ROOT = Path(__file__).resolve().parents[2]
API = runpy.run_path(str(ROOT / "scripts/distribution.py"))


class DistributionBuild(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.root = Path(folder.name)

    def test_default_order_and_target_filtering(self):
        linux = list(API["bundled"]("linux"))
        stubs = {"reader", "session-migration", "mcp", "resources", "projects"}
        self.assertTrue(stubs <= set(linux))
        for os_name in ("macos", "windows"):
            desktop = list(API["bundled"](os_name))
            self.assertEqual(desktop, [name for name in linux if name not in stubs])
            self.assertTrue({"codex", "antigravity"} <= set(desktop))
            self.assertFalse({"usage-rescan", "extra-usage", "native-example"} & set(desktop))

    @unittest.skipUnless(sys.platform == "linux" and hasattr(tarfile, "data_filter"), "Linux release")
    def test_extracted_directories_keep_the_release_mode_under_different_umasks(self):
        framework = runpy.run_path(str(ROOT / "scripts/framework"))
        source = self.root / "release"
        (source / "runtime/cordis").mkdir(parents=True)
        (source / "runtime/cordis/bootstrap.mjs").write_text("export {}")
        archive = self.root / "release.tar.gz"
        framework["archive"](source, archive)
        self.addCleanup(os.umask, os.umask(0o002))
        for mask in (0o002, 0o022, 0o077):
            with self.subTest(mask=oct(mask)), tarfile.open(archive) as bundle:
                os.umask(mask)
                output = self.root / oct(mask)
                bundle.extractall(output, filter=framework["release_member"])
                for name in ("release", "release/runtime", "release/runtime/cordis"):
                    self.assertEqual((output / name).stat().st_mode & 0o777, 0o755)
                unsafe = bundle.getmember("release/runtime").replace(mode=0o775)
                with self.assertRaisesRegex(ValueError, "directory mode"):
                    framework["release_member"](unsafe, output)

    def test_non_matching_package_or_duplicate_cannot_supply_a_cargo_bin(self):
        name = "agentdrome-balance"
        wanted = {name: "quota-package-id"}
        for windows in (True, False):
            path = self.root / (name + (".exe" if windows else ""))
            path.touch()
            record = {"reason": "compiler-artifact", "target": {"kind": ["bin"], "name": name},
                      "package_id": wanted[name], "executable": str(path)}
            line = json.dumps(record) + "\n"
            parse = API["artifacts"]
            self.assertEqual(parse(line, wanted, windows=windows), {name: path})
            for bad in (line * 2, json.dumps(dict(record, package_id="other")), ""):
                with self.assertRaises(SystemExit):
                    parse(bad, wanted, windows=windows)
            path.unlink()
            with self.assertRaises(SystemExit):
                parse(line, wanted, windows=windows)

    def test_cross_build_never_runs_discovery(self):
        with patch("subprocess.check_output", return_value="host: native"):
            with self.assertRaisesRegex(SystemExit, "native target"):
                API["build"]({}, target="other", env={})

    @unittest.skipUnless(sys.platform == "linux", "uses an executable v1 Python fixture")
    def test_binding_uses_fresh_v1_identity_and_excludes_other_artifacts(self):
        program = self.root / "agentdrome-balance"
        reply = {"id": "balance", "protocol": 1, "capabilities": [], "version": "fixture"}
        script = '''#!/usr/bin/env python3
import json, os
assert json.loads(input()) == {"jsonrpc":"2.0","id":1,"method":"manifest","params":{}}
assert os.getcwd() == os.environ["HOME"]
assert "AGENTDROME_DISTRIBUTION" not in os.environ
print(json.dumps({"jsonrpc":"2.0","id":1,"result":RESULT}))
'''
        program.write_text(script.replace("RESULT", repr(reply)))
        program.chmod(0o700)
        other = self.root / "agentdrome-optional"
        other.touch()
        programs = {program.name: program, other.name: other}
        bind = API["bind"]
        with patch.dict(bind.__globals__, bundled=lambda _: ["balance"], BUILTINS=()):
            (self.root / "agentdrome-distribution.json").write_text("old table")
            table, _ = bind(programs, "native", self.root)
            item = {"id": "balance", "sha256": hashlib.sha256(program.read_bytes()).hexdigest(),
                    "manifest": reply}
            self.assertEqual(json.loads(table.read_bytes()), {"format": 1, "target": "native", "plugins": [item], "builtins": []})
            with patch.dict(bind.__globals__, BUILTINS=("missing",)):
                with self.assertRaisesRegex(SystemExit, "Missing builtin"):
                    bind(programs, "native", self.root)
            with patch.dict(bind.__globals__, BUILTINS=("balance",)):
                table, _ = bind(programs, "native", self.root)
                self.assertEqual(json.loads(table.read_bytes())["builtins"], ["balance"])
            with self.assertRaisesRegex(SystemExit, "Missing native"):
                bind({}, "native", self.root)
            for invalid in (dict(reply, id="other"), dict(reply, protocol=2)):
                program.write_text(script.replace("RESULT", repr(invalid)))
                with self.assertRaisesRegex(SystemExit, "identity or protocol"):
                    bind(programs, "native", self.root)


if __name__ == "__main__":
    unittest.main()
