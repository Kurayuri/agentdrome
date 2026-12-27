"""Native diagnostics only. No node startup, credential access or agent discovery."""
import argparse
import json
import os
from pathlib import Path
import platform
import runpy
import struct
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]
SYSTEM = {"linux": "linux", "darwin": "macos", "win32": "windows"}.get(sys.platform)
ARCH = {"amd64": "x86_64", "arm64": "aarch64"}.get(
    platform.machine().lower(), platform.machine().lower())
SUFFIX = ".exe" if SYSTEM == "windows" else ""
BIN = ROOT / "target" / "debug" / ("agentdrome" + SUFFIX)
verify_binary = runpy.run_path(str(ROOT / "scripts/check-platforms"))["verify_binary"]


def require_native(binary):
    # Never turn an emulator or a compatibility layer into native evidence.
    if SYSTEM == "linux":
        with binary.open("rb") as stream:
            header = stream.read(20)
        cpu = {"x86_64": 62, "aarch64": 183}.get(ARCH)
        if (header[:4] != b"\x7fELF"
                or cpu and (header[4:6] != b"\x02\x01" or header[18:] != struct.pack("<H", cpu))):
            raise SystemExit("Linux diagnostics require a native ELF build")
    elif SYSTEM in {"windows", "macos"} and ARCH in {"x86_64", "aarch64"}:
        os_target = "pc-windows-msvc" if SYSTEM == "windows" else "apple-darwin"
        verify_binary(binary, f"{ARCH}-{os_target}")
    else:
        raise SystemExit("No native platform test for this system")


class Diagnostics(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory(prefix="platform test ")
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name).resolve()
        self.assertIsNotNone(SYSTEM)
        self.env = {
            "HOME": str(self.root), "USERPROFILE": str(self.root),
            "LOCALAPPDATA": str(self.root / "Local"), "LANG": "C.UTF-8",
            "TEMP": str(self.root), "TMP": str(self.root), "TMPDIR": str(self.root),
            "AGENTDROME_PLUGIN_DIR": str(self.root / "absent"),
            "AGENTDROME_VAULT_KEY_FILE": str(self.root / "must-not-read"),
        }
        if SYSTEM == "windows":
            self.env["SystemRoot"] = os.environ["SystemRoot"]
            self.env["PATH"] = str(Path(os.environ["SystemRoot"]) / "System32")
        else:
            self.env["PATH"] = "/usr/bin:/bin"

    def invoke(self, *args, binary=None, stdin="", fail=False):
        result = subprocess.run([binary or BIN, *args], env=self.env, cwd=self.root,
                                input=stdin, capture_output=True, encoding="utf-8", timeout=15)
        self.assertEqual(result.returncode == 0, not fail, result.stderr[:320])
        return result

    def report(self, *args):
        result = self.invoke("--json", "platform", *args)
        self.assertEqual(len(result.stdout.splitlines()), 1)
        self.assertNotIn("must-not-read", result.stdout + result.stderr)
        report = json.loads(result.stdout)
        self.assertEqual(report["version"], 1)
        self.assertEqual(report["platform"], SYSTEM)
        self.assertEqual(report["arch"], ARCH)
        self.assertEqual(report["host"], "enabled")
        expected = {key: SYSTEM == "linux" for key in (
            "process_ownership", "native_ipc", "private_credential_file",
            "user_service", "node_upgrade")}
        self.assertEqual(report["compiled"], dict(expected, private_state=True, os_credential_store=False))
        return report["state"]

    def test_local_paths_and_precedence_do_not_initialize_a_node(self):
        self.invoke("--version")
        self.assertNotIn("Only local platform diagnostics", self.invoke("--help").stdout)
        self.invoke("--node", "other", "platform", fail=True)
        default, source = {
            "linux": (self.root / ".local/state/agentdrome", "user_state"),
            "macos": (self.root / "Library/Application Support/Agentdrome", "application_support"),
            "windows": (self.root / "Local/Agentdrome", "local_app_data"),
        }[SYSTEM]
        self.assertEqual(self.report(), {"status": "candidate", "location": {
            "path": str(default), "source": source}})
        self.env["XDG_STATE_HOME"] = str(self.root / "previous")
        if SYSTEM == "linux":
            self.assertEqual(self.report()["location"]["path"],
                             str(self.root / "previous/agentdrome"))
        self.env["AGENTDROME_HOME"] = str(self.root / "override")
        self.assertEqual(self.report()["location"], {
            "path": str(self.root / "override"), "source": "explicit"})
        self.assertEqual(self.report("--home", "chosen")["location"]["path"],
                         str(self.root / "chosen"))
        self.assertEqual(list(self.root.iterdir()), [])

    def test_inspection_requires_an_absolute_local_directory_and_never_creates_one(self):
        self.invoke("--node", "other", "platform", "--inspect-state", fail=True)
        for path, reason in (("relative", "unsupported_path"),
                             (self.root / ".." / "other", "unsupported_path"),
                             (self.root.joinpath(*(["x"] * 65)), "too_deep")):
            report = self.report("--inspect-state", "--home", path)
            self.assertEqual(report["status"], "blocked")
            self.assertEqual(report["inspection"], {"status": reason, "acl_checked": False})
        self.assertEqual(self.report("--inspect-state")["inspection"]["status"], "missing")
        self.assertEqual(list(self.root.iterdir()), [])

    def assert_windows_inspection(self, report):
        classified = {
            "owner_match_dacl_unrestricted", "owner_match_dacl_empty",
            "owner_match_dacl_limited", "owner_match_dacl_other_grant",
        }
        # A temporary directory can inherit complex rules. Elevated creators
        # can also get Administrators as the owner instead of their own SID.
        status = report["inspection"]["status"]
        self.assertIn(status, classified | {"owner_match_acl_unverified", "owner_mismatch"})
        self.assertEqual(report["inspection"], {"status": status, "acl_checked": status in classified})
        self.assertEqual(report["status"], "blocked")

    def test_existing_state_inspection_is_read_only(self):
        state = self.root / "selected"
        state.mkdir(mode=0o700)
        self.env["AGENTDROME_HOME"] = str(state)
        marker = state / "host.db"
        marker.write_bytes(b"must-not-read")
        self.assertNotIn("inspection", self.report())
        report = self.report("--inspect-state")
        if SYSTEM == "windows":
            self.assert_windows_inspection(report)
        elif SYSTEM == "macos":
            self.assertEqual(report["inspection"], {"status": "owner_mode_match_acl_unverified",
                                                    "acl_checked": False})
            self.assertEqual(report["status"], "blocked")
        else:
            self.assertEqual(report["inspection"], {"status": "owner_mode_match", "acl_checked": False})
            self.assertEqual(report["status"], "candidate")
        for file in (marker, marker / "child"):
            report = self.report("--inspect-state", "--home", file)
            self.assertEqual(report["inspection"]["status"], "not_directory")
        if SYSTEM != "windows":
            state.chmod(0o750)
            report = self.report("--inspect-state")
            self.assertEqual(report["status"], "blocked")
            self.assertEqual(report["inspection"]["status"], "mode_mismatch")
            self.assertEqual(state.stat().st_mode & 0o777, 0o750)
        self.assertEqual(list(state.iterdir()), [marker])
        self.assertEqual(marker.read_bytes(), b"must-not-read")

    @unittest.skipUnless(SYSTEM == "windows", "Windows owner and DACL comparisons")
    def test_windows_permissions_require_explicit_selection_and_never_authorize(self):
        state = self.root / "Local/Agentdrome"
        state.mkdir(parents=True)
        implicit = self.report("--inspect-state")
        self.assertEqual(implicit["inspection"], {"status": "permissions_unverified", "acl_checked": False})
        self.assertEqual(implicit["status"], "blocked")
        explicit = self.report("--inspect-state", "--home", state)
        self.assert_windows_inspection(explicit)
        self.env["AGENTDROME_HOME"] = str(state)
        self.assertEqual(self.report("--inspect-state"), explicit)
        self.assertEqual(list(state.iterdir()), [])

    @unittest.skipUnless(SYSTEM == "macos", "macOS explicit ancestor diagnostics")
    def test_macos_shared_ancestors_do_not_override_legacy_or_default_selection(self):
        default = self.root / "Library/Application Support/Agentdrome"
        default.mkdir(parents=True, mode=0o700)
        initial = self.report("--inspect-state")
        self.assertEqual(initial["status"], "blocked")
        self.assertEqual(initial["inspection"], {
            "status": "owner_mode_match_acl_unverified", "acl_checked": False})

        shared = self.root / "shared"
        shared.mkdir(mode=0o700)
        private = shared / "selected"
        private.mkdir(mode=0o700)
        self.env["XDG_STATE_HOME"] = str(shared)
        old = shared / "agentdrome"
        for mode in (0o770, 0o702):
            shared.chmod(mode)
            for path in (private, old):
                report = self.report("--inspect-state", "--home", path)
                self.assertEqual(report["status"], "blocked")
                self.assertEqual(report["inspection"], {
                    "status": "ancestor_mode_mismatch", "acl_checked": False})
            self.assertEqual(shared.stat().st_mode & 0o777, mode)
            self.assertEqual(self.report("--inspect-state"), initial)
            self.assertFalse(old.exists())
        old.mkdir(mode=0o700)
        self.assertIn("--home", self.report("--inspect-state")["message"])
        self.assertEqual(list(private.iterdir()), [])
        self.assertEqual(list(default.iterdir()), [])

    @unittest.skipIf(SYSTEM == "windows", "creating symlinks may require privileges")
    def test_inspection_stops_at_links_including_dangling_ancestors(self):
        linked, target = self.root / "link", self.root / "target"
        linked.symlink_to(target, target_is_directory=True)
        for path in (linked, linked / "descendant", str(linked) + "/"):
            report = self.report("--inspect-state", "--home", path)
            self.assertEqual(report["inspection"]["status"], "link_or_reparse_point")
            self.assertEqual(report["status"], "blocked")
        self.assertFalse(target.exists())
        target.mkdir(mode=0o700)
        report = self.report("--inspect-state", "--home", str(linked) + "/")
        self.assertEqual(report["inspection"]["status"], "link_or_reparse_point")
        self.assertEqual(list(target.iterdir()), [])

    @unittest.skipUnless(SYSTEM == "windows", "Windows directory junctions")
    def test_windows_inspection_stops_at_a_junction(self):
        target = self.root / "target"
        target.mkdir()
        junction = self.root / "junction"
        powershell = Path(self.env["SystemRoot"]) / "System32/WindowsPowerShell/v1.0/powershell.exe"
        # Resolve both ends without relying on the spawned process' current directory.
        command = ("$ErrorActionPreference='Stop'; New-Item -ItemType Junction "
                   "-Path $env:AD_TEST_LINK -Target $env:AD_TEST_TARGET | Out-Null")
        subprocess.run([powershell, "-NoLogo", "-NoProfile", "-NonInteractive", "-Command", command],
                       env=dict(os.environ, AD_TEST_LINK=str(junction), AD_TEST_TARGET=str(target)),
                       stdout=subprocess.DEVNULL, check=True, timeout=30)
        try:
            self.assertTrue(junction.samefile(target))
            for path in (junction, junction / "child"):
                report = self.report("--inspect-state", "--home", path)
                self.assertEqual(report["status"], "blocked")
                self.assertEqual(report["inspection"]["status"], "link_or_reparse_point")
        finally:
            junction.rmdir()
        self.assertEqual(list(target.iterdir()), [])

    @unittest.skipIf(SYSTEM == "linux", "Linux already owns its state backend")
    def test_legacy_state_requires_a_choice_before_opening_a_node(self):
        old = self.root / ".local/state/agentdrome"
        old.mkdir(parents=True)
        marker = old / "host.lock"
        marker.write_bytes(b"untouched")
        before = set(self.root.rglob("*"))
        state = self.report()
        self.assertEqual(state["status"], "blocked")
        self.assertIn("--home", state["message"])
        self.assertEqual(self.report("--home", old)["location"]["path"], str(old))
        for command in (("init", "--role", "node"), ("status",), ("ui",), ("plugin", "list")):
            result = self.invoke(*command, fail=True)
            self.assertIn("--home", result.stderr)
        self.assertEqual(before, set(self.root.rglob("*")))
        self.assertEqual(marker.read_bytes(), b"untouched")

    def test_linux_backends_gate_the_manifest_before_publishing_permissions(self):
        self.env.update(AGENTDROME_HOME=str(self.root), AGENTDROME_HOST=str(BIN),
                        AGENTDROME_PLUGIN_DATA=str(self.root / "missing"))
        wire = json.dumps({"jsonrpc": "2.0", "method": "manifest", "id": 1}) + "\n"
        for plugin, capability in (
            ("reader", "sessions.search"), ("session-migration", "session_migration.list"),
            ("mcp", "mcp.list"), ("resources", "resources.list"), ("projects", "projects.list"),
            ("extra-usage", "usage.collect"),
            *((f"usage-{app}", "usage.collect")
              for app in ("claude", "gemini", "opencode", "pi", "grokbuild")),
        ):
            with self.subTest(plugin=plugin):
                binary = BIN.with_name("agentdrome-" + plugin + SUFFIX)
                require_native(binary)
                result = self.invoke(binary=binary, stdin=wire, fail=SYSTEM != "linux")
                if SYSTEM == "linux":
                    manifest = json.loads(result.stdout)["result"]
                    self.assertEqual(manifest["id"], plugin)
                    self.assertIn(capability, {c["id"] for c in manifest["capabilities"]})
                else:
                    self.assertEqual(result.stdout, "")
                    self.assertIn("unsupported_platform", result.stderr)
                    self.assertNotIn(str(self.root), result.stderr)
                self.assertEqual(list(self.root.iterdir()), [])

    def test_default_scanners_only_request_available_profile_discovery(self):
        wire = json.dumps({"jsonrpc": "2.0", "method": "manifest", "id": 1}) + "\n"
        for plugin in ("usage", "usage-rescan"):
            with self.subTest(plugin=plugin):
                binary = BIN.with_name("agentdrome-" + plugin + SUFFIX)
                require_native(binary)
                result = self.invoke(binary=binary, stdin=wire)
                manifest = json.loads(result.stdout)["result"]
                self.assertEqual(manifest["id"], plugin)
                expected = ["runtime.transcripts"] if SYSTEM == "linux" else []
                self.assertEqual(manifest["requires"], expected)
                self.assertEqual(list(self.root.iterdir()), [])

    @unittest.skipIf(SYSTEM == "linux", "the Linux adapters have their own lifecycle suite")
    def test_desktop_adapters_only_offer_local_default_profile_commands(self):
        self.env.update(AGENTDROME_HOME=str(self.root), AGENTDROME_HOST=str(BIN),
                        AGENTDROME_PLUGIN_DATA=str(self.root / "missing"))
        frame = {"jsonrpc": "2.0", "method": "manifest", "id": 1}
        wire = json.dumps(frame) + "\n"
        for plugin, app in (("codex", "codex"), ("antigravity", "agy")):
            binary = BIN.with_name("agentdrome-" + plugin + SUFFIX)
            require_native(binary)
            manifest = json.loads(self.invoke(binary=binary, stdin=wire).stdout)["result"]
            self.assertEqual(manifest["id"], plugin)
            self.assertFalse(manifest["permissions"] or manifest["requires"])
            self.assertEqual(manifest["apps"], [app])
            self.assertEqual(manifest["instances"], ["default"])
            self.assertEqual({c["id"]: c["effect"] for c in manifest["capabilities"]}, {
                "runtime.status": "read", "account.status": "read", "account.login": "read",
                "account.verify": "read", "quota.collect": "refresh"})
            self.assertTrue(all(c["visibility"] == "local" for c in manifest["capabilities"]))
            call = dict(frame, method="invoke", params={
                "app": app, "instance": "default", "node": "fixture", "capability": "runtime.status",
                "phase": "query", "input": {}, "local_node": "fixture"})
            data = self.invoke(binary=binary, stdin=json.dumps(call) + "\n")
            status = json.loads(data.stdout)["result"]
            self.assertEqual(status["status"], "unavailable")
            self.assertEqual(status["reason"], "client_not_configured")
        self.assertEqual(list(self.root.iterdir()), [])


class ArtifactChecks(unittest.TestCase):
    def test_wrong_architecture_platform_and_truncation_are_rejected(self):
        pe = bytearray(90)
        pe[:2] = b"MZ"
        struct.pack_into("<I4sH", pe, 60, 64, b"PE\0\0", 0x8664)
        struct.pack_into("<HH", pe, 86, 2, 0x20b)
        macho = struct.pack("<IIII", 0xfeedfacf, 0x100000c, 0, 2).ljust(64, b"\0")
        with tempfile.TemporaryDirectory() as folder:
            file = Path(folder) / "fixture"
            for data, target, wrong in (
                (pe, "x86_64-pc-windows-gnu", "aarch64-pc-windows-msvc"),
                (macho, "aarch64-apple-darwin", "x86_64-apple-darwin"),
            ):
                file.write_bytes(data)
                verify_binary(file, target)
                with self.assertRaises(SystemExit):
                    verify_binary(file, wrong)
                with self.assertRaises(SystemExit):
                    verify_binary(file, "x86_64-apple-darwin" if data == pe else "aarch64-pc-windows-msvc")
                file.write_bytes(data[:20])
                with self.assertRaises(SystemExit):
                    verify_binary(file, target)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(add_help=False)
    parser.add_argument("--bin", type=Path, default=BIN)
    options, remaining = parser.parse_known_args()
    BIN = options.bin.resolve(strict=True)
    require_native(BIN)
    unittest.main(argv=[sys.argv[0], *remaining])
