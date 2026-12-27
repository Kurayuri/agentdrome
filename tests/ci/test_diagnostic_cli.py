"""Check the separately compiled diagnostics-only CLI without requiring any plugins."""
import argparse
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "framework"))
from platforms import ARCH, SYSTEM, require_native

binary = None


class DiagnosticArchive(unittest.TestCase):
    def test_no_host_access_or_state_initialization(self):
        if binary is None:
            self.skipTest("Run with --bin pointing at the extracted diagnostic CLI")
        with tempfile.TemporaryDirectory(prefix="diagnostic test ") as tmp:
            root = Path(tmp).resolve()
            state = root / "state"
            env = {
                "HOME": str(root), "USERPROFILE": str(root), "LOCALAPPDATA": str(root / "Local"),
                "APPDATA": str(root / "Roaming"), "TMPDIR": tmp, "TMP": tmp, "TEMP": tmp,
                "PATH": "/usr/bin:/bin", "LANG": "C.UTF-8",
            }
            if SYSTEM == "windows":
                env["SystemRoot"] = os.environ["SystemRoot"]
                env["PATH"] = str(Path(env["SystemRoot"]) / "System32")

            def invoke(*args, reject=False):
                process = subprocess.run([binary, *args], cwd=root, env=env, capture_output=True,
                                         timeout=15, stdin=subprocess.DEVNULL)
                if reject:
                    self.assertNotEqual(process.returncode, 0)
                    self.assertIn(b"unsupported_platform", process.stderr)
                else:
                    self.assertEqual(process.returncode, 0, process.stderr[:160])
                return process.stdout

            self.assertIn(b"agentdrome", invoke("--version"))
            self.assertIn(b"Only local platform diagnostics", invoke("--help"))
            info = json.loads(invoke("--home", state, "--json", "platform", "--inspect-state"))
            self.assertEqual((info["platform"], info["arch"]), (SYSTEM, ARCH))
            self.assertEqual(info["host"], "unsupported_platform")
            self.assertEqual(info["state"]["inspection"]["status"], "missing")
            for args in (("init", "--role", "standalone"), ("status",), ("ui",), ("plugin", "list")):
                invoke("--home", state, *args, reject=True)
            self.assertEqual(list(root.iterdir()), [])


if __name__ == "__main__":
    parser = argparse.ArgumentParser(add_help=False)
    parser.add_argument("--bin", type=Path, required=True)
    options, remaining = parser.parse_known_args()
    binary = options.bin.resolve(strict=True)
    require_native(binary)
    unittest.main(argv=[sys.argv[0], *remaining])
