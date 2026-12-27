"""Offline diagnostics packaging with synthetic headers. Never runs a build or a packaged tool."""
import argparse
from contextlib import redirect_stderr, redirect_stdout
import hashlib
import io
import json
import os
from pathlib import Path
import runpy
import shlex
import struct
import subprocess
import sys
import tarfile
import tempfile
import unittest
from unittest.mock import patch
import zipfile


SCRIPT = Path(__file__).resolve().parents[2] / "scripts/check-platforms"
main = runpy.run_path(str(SCRIPT))["main"]
WINDOWS = "x86_64-pc-windows-gnu"
MACOS = "aarch64-apple-darwin"


def pe():
    data = bytearray(90)
    data[:2] = b"MZ"
    struct.pack_into("<I4sH", data, 60, 64, b"PE\0\0", 0x8664)
    struct.pack_into("<HH", data, 86, 2, 0x20b)
    return bytes(data)


def macho():
    return struct.pack("<IIII", 0xfeedfacf, 0x100000c, 0, 2).ljust(64, b"\0")


def digest(data):
    return hashlib.sha256(data).hexdigest()


class DiagnosticBundle(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory(prefix="diagnostic bundle ")
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name).resolve()
        self.binary = self.root / "fixture"
        (self.root / "plugin.dll").write_bytes(b"not included")
        self.dest = self.root / "output"
        self.calls = []
        self.host = {"name": "agentdrome", "id": "fixture-id", "version": "0.0.1",
                     "features": {"diagnostics-only": []}}
        self.artifact = {"reason": "compiler-artifact", "package_id": self.host["id"],
                         "target": {"name": "agentdrome", "kind": ["bin"]},
                         "executable": str(self.binary)}

    def fake_cargo(self, cmd, **kwargs):
        self.calls.append((cmd, kwargs))
        self.assertEqual(cmd[0], "cargo")
        self.assertEqual(cmd[2:4], ("--locked", "--offline"))
        if cmd[1] == "metadata":
            project = {"packages": [self.host], "target_directory": str(self.root / "target")}
            return subprocess.CompletedProcess(cmd, 0, stdout=json.dumps(project))
        self.assertEqual(cmd[1], "build")
        return subprocess.CompletedProcess(cmd, 0, stdout=json.dumps(self.artifact))

    def package(self, target):
        env = dict(HOME=str(self.root), USERPROFILE=str(self.root),
                   CARGO_HOME=str(self.root / "cargo home"), RUSTUP_HOME=str(self.root / "rustup"))
        args = [str(SCRIPT), "diagnostics", "--output-dir", str(self.dest), "--target", target]
        with (patch.dict(os.environ, env, clear=True), patch.object(sys, "argv", args),
              patch.dict(main.__globals__, ROOT=self.root, require_target=lambda _: None),
              patch("subprocess.run", side_effect=self.fake_cargo),
              redirect_stderr(io.StringIO()), redirect_stdout(io.StringIO())):
            main()

    def test_only_host_guide_and_checksums_are_reproducible(self):
        for target, data, suffix, exe in [
            (WINDOWS, pe(), ".zip", "agentdrome.exe"),
            (MACOS, macho(), ".tar.gz", "agentdrome"),
        ]:
            with self.subTest(target=target):
                self.binary.write_bytes(data)
                self.package(target)
                path = self.dest / f"agentdrome-diagnostics-0.0.1-{target}{suffix}"
                expected = path.read_bytes()
                os.utime(self.binary, (1, 1))
                self.package(target)
                self.assertEqual(path.read_bytes(), expected)
                sidecar = Path(str(path) + ".sha256")
                self.assertEqual(sidecar.read_text(), f"{digest(expected)}  {path.name}\n")
                members = [exe, "README.zh-CN.md", "SHA256SUMS"]
                if target == WINDOWS:
                    with zipfile.ZipFile(path) as archive:
                        self.assertEqual(archive.namelist(), members)
                        self.assertEqual(archive.getinfo(exe).date_time, (1980, 1, 1, 0, 0, 0))
                        binary, readme, sums = map(archive.read, members)
                else:
                    with tarfile.open(path, "r:gz") as archive:
                        self.assertEqual(archive.getnames(), members)
                        self.assertEqual(archive.getmember(exe).mode, 0o755)
                        self.assertTrue(all(e.isfile() and not e.mtime for e in archive))
                        binary, readme, sums = (archive.extractfile(e).read() for e in members)
                self.assertEqual(binary, data)
                self.assertEqual(sums.decode(), f"{digest(data)}  {exe}\n{digest(readme)}  README.zh-CN.md\n")
                for text in (target, exe, "platform", "未附发布者签名", "不要使用管理员", "节点功能未开放"):
                    self.assertIn(text, readme.decode())
                self.assertNotIn(str(self.root), readme.decode())
                command, kwargs = self.calls[-1]
                self.assertEqual(command[4:11], ("--target", target, "--release", "-p",
                                                "agentdrome", "--bin", "agentdrome"))
                flags = kwargs["env"]["CARGO_ENCODED_RUSTFLAGS"].split("\x1f")
                self.assertIn(f"--remap-path-prefix={self.root}=/agentdrome", flags)
                self.assertIn(f"--remap-path-prefix={self.root / 'cargo home'}=/cargo", flags)
                if target == WINDOWS:
                    self.assertIn("-Clink-arg=-Wl,--no-insert-timestamp", flags)

    def test_msvc_symbol_reference_omits_build_directories(self):
        target = "x86_64-pc-windows-msvc"
        self.binary.write_bytes(pe())
        self.package(target)
        env = self.calls[-1][1]["env"]
        flags = env["CARGO_ENCODED_RUSTFLAGS"].split("\x1f")
        self.assertIn("-Clink-arg=/PDBALTPATH:%_PDB%", flags)
        self.assertIn("-Clink-arg=/Brepro", flags)
        self.assertIn(f"/clang:-ffile-prefix-map={self.root / 'cargo home'}=/cargo",
                      shlex.split(env["AWS_LC_SYS_CFLAGS"]))
        self.binary.write_bytes(pe() + b"RSDS" + bytes(20) + str(self.root).encode() + b"\\host.pdb\0")
        with self.assertRaisesRegex(SystemExit, "CodeView") as failure:
            self.package(target)
        self.assertNotIn(str(self.root), str(failure.exception))

    def test_rejects_wrong_output_or_embedded_build_paths_before_publication(self):
        for data in (pe()[:30], macho(), pe() + str(self.root).encode(),
                     pe() + str(self.root).encode("utf-16-le")):
            self.binary.write_bytes(data)
            with self.assertRaises(SystemExit):
                self.package(WINDOWS)
        self.binary.write_bytes(pe())
        with self.assertRaises(SystemExit):
            self.package("aarch64-pc-windows-msvc")
        self.artifact["package_id"] = "other-host"
        with self.assertRaises(SystemExit):
            self.package(WINDOWS)
        self.assertFalse(self.dest.exists())

    def test_bundle_read_back_failure_preserves_previous_output(self):
        self.binary.write_bytes(pe())
        self.package(WINDOWS)
        initial = {p.name: p.read_bytes() for p in self.dest.iterdir()}
        self.binary.write_bytes(pe() + b"new build")
        with (patch.dict(main.__globals__, diagnostic_archive=lambda *_: [("wrong", b"")]),
              self.assertRaisesRegex(SystemExit, "read-back")):
            self.package(WINDOWS)
        self.assertEqual({p.name: p.read_bytes() for p in self.dest.iterdir()}, initial)

    def test_no_linux_or_implicit_diagnostic_target(self):
        with self.assertRaises(SystemExit):
            self.package("x86_64-unknown-linux-gnu")
        with (patch.object(sys, "argv", [str(SCRIPT), "diagnostics"]),
              redirect_stderr(io.StringIO()), self.assertRaises(SystemExit)):
            main()
        self.assertEqual(self.calls, [])


if __name__ == "__main__":
    parser = argparse.ArgumentParser(add_help=False)
    parser.add_argument("--bin")  # Accepted for scripts/framework integration only.
    _, remaining = parser.parse_known_args()
    unittest.main(argv=[sys.argv[0], *remaining])
