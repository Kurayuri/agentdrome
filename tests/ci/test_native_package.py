"""Packaging tests using non-executable file headers. No cross compiler needed."""
from hashlib import sha256
from pathlib import Path
import runpy
import struct
import subprocess
import tempfile
import unittest
from unittest.mock import Mock, patch

ROOT = Path(__file__).resolve().parents[2]
API = runpy.run_path(str(ROOT / "scripts/check-platforms"))
package = API["diagnostics"]


def sample_windows():
    pe = bytearray(90)
    pe[:2] = b"MZ"
    struct.pack_into("<I4sH", pe, 60, 64, b"PE\0\0", 0x8664)
    struct.pack_into("<HH", pe, 86, 2, 0x20b)
    return bytes(pe)


class NativePackage(unittest.TestCase):
    def test_smoke_covers_also_the_stubs_but_the_package_only_includes_portable_programs(self):
        host = {"id": "host", "features": {"diagnostics-only": []}}
        project = {"packages": [host]}
        for folder, name in (
            ("plugins/usage", "agentdrome-usage"),
            ("plugins/usage", "agentdrome-usage-rescan"),
            ("plugins/usage", "agentdrome-usage-claude"),
            ("plugins/projects", "agentdrome-projects"),
            ("plugins/codex", "agentdrome-codex"),
            ("plugins/codex", "agentdrome-codex-managed"),
            ("plugins/antigravity", "agentdrome-antigravity"),
            ("plugins/antigravity", "agentdrome-agy-managed"),
            ("plugins/analysis", "agentdrome-analysis"),
            ("examples/minimal/rust", "agentdrome-example-rust"),
        ):
            project["packages"].append({"id": name, "manifest_path": str(ROOT / folder / "Cargo.toml"),
                                        "targets": [{"name": name, "kind": ["bin"]}]})
        wanted, shipped, flags = API["release_selection"](project, host, node=True)
        self.assertEqual(len(wanted), 11)
        self.assertEqual(shipped, {"agentdrome", "agentdrome-usage", "agentdrome-usage-rescan",
                                   "agentdrome-analysis", "agentdrome-codex", "agentdrome-antigravity"})
        self.assertEqual(flags, ["--workspace", "--bins"])
        wanted, shipped, flags = API["release_selection"](project, host, node=False)
        self.assertEqual(wanted, {"agentdrome": "host"})
        self.assertEqual(shipped, {"agentdrome"})
        self.assertEqual(flags[-2:], ["--features", "diagnostics-only"])
        with self.assertRaisesRegex(SystemExit, "diagnostics-only"):
            API["release_selection"](project, dict(host, features={}), node=False)
        project["packages"].append(project["packages"][-1])
        with self.assertRaisesRegex(SystemExit, "Duplicate"):
            API["release_selection"](project, host, node=True)

    def test_verify_each_packaged_program_before_publish(self):
        samples = [
            ("x86_64-pc-windows-msvc", sample_windows(), "agentdrome.exe", ".zip"),
            ("aarch64-apple-darwin", struct.pack("<IIII", 0xfeedfacf, 0x100000c, 0, 2).ljust(64, b"\0"),
             "agentdrome", ".tar.gz"),
        ]
        for target, body, executable, suffix in samples:
            with self.subTest(target=target), tempfile.TemporaryDirectory() as tmp:
                binary = Path(tmp) / "build"
                binary.write_bytes(body)
                output = Path(tmp) / "dist"
                attempt = Mock(return_value=("1.2.3", binary, {}))
                archive = output / f"agentdrome-diagnostics-1.2.3-{target}{suffix}"
                checksum = archive.with_name(archive.name + ".sha256")

                def check(program, *, diagnostics_only):
                    self.assertNotEqual(program, binary)
                    self.assertEqual(program.name, executable)
                    self.assertEqual(program.read_bytes(), body)
                    self.assertTrue(diagnostics_only)
                    self.assertFalse(archive.exists())
                    self.assertFalse(checksum.exists())

                smoke = Mock(side_effect=check)
                with patch.dict(package.__globals__, diagnostic_build=attempt, smoke=smoke):
                    package(target, output, True)
                    smoke.assert_called_once()
                    first = archive.read_bytes()
                    self.assertEqual(checksum.read_text(), f"{sha256(first).hexdigest()}  {archive.name}\n")

                    # A failed check must leave the previously published pair untouched.
                    binary.write_bytes(body + b"x")
                    smoke.side_effect = subprocess.CalledProcessError(1, "smoke")
                    with self.assertRaises(subprocess.CalledProcessError):
                        package(target, output, True)
                    self.assertEqual(archive.read_bytes(), first)
                    self.assertEqual(checksum.read_text(), f"{sha256(first).hexdigest()}  {archive.name}\n")
                    self.assertEqual(set(output.iterdir()), {archive, checksum})


if __name__ == "__main__":
    unittest.main()
