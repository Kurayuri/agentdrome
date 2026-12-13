"""Local CLI contracts. No real service or network required."""

import argparse
import base64
from contextlib import redirect_stderr, redirect_stdout
from dataclasses import replace
import io
import json
import os
from pathlib import Path
import signal
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT))
from scripts.agentctl import agy_hub as hub, agy_update as update, cli, process, proxy


class CliTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.home = Path(self.tmp.name)
        self.log = self.home / "argv"
        self.env = dict(HOME=str(self.home), PATH=str(self.home) + ":/usr/bin:/bin", LOG=str(self.log))
        self.exe(
            self.home / "codex",
            """echo "$*" >>"$LOG"
if [ "$3" = "version" ]; then
    echo '{"status":"running","cliVersion":"b","appServerVersion":"a"}'
fi
if [ "$3" = "${FAIL_ON:-}" ]; then exit 7; fi
""",
        )

    def exe(self, path, body):
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text("#!/bin/sh\n" + body)
        path.chmod(0o755)

    def cli(self, *args, code=0):
        r = subprocess.run(
            [sys.executable, "-B", str(ROOT / "agentctl"), *args],
            capture_output=True,
            text=True,
            cwd=self.home,
            env=self.env,
            timeout=10,
        )
        self.assertEqual(r.returncode, code, (r.stdout, r.stderr))
        return r

    def test_help_is_safe(self):
        for args in ([], ["agy"], ["codex", "daemon"], ["codex", "provider"]):
            self.assertIn("usage:", self.cli(*args).stdout)
        self.cli("agy", "stop", code=2)
        self.cli("codex", "daemon", "stop", "--bogus", code=2)
        self.assertFalse(self.log.exists())

    def test_english_help_and_diagnostics(self):
        def check_help(parser):
            self.assertTrue(parser.format_help().isascii(), parser.prog)
            for action in parser._actions:
                if isinstance(action, argparse._SubParsersAction):
                    for child in action.choices.values():
                        check_help(child)

        check_help(cli.build_parser())
        missing = self.cli("agy", "hub", "start", "--dry-run", code=1)
        self.assertIn("Run ./agentctl agy hub update", missing.stderr)
        invalid = self.cli("codex", "provider", "switch", "--json", code=2)
        self.assertIn("requires a provider", json.loads(invalid.stdout)["error"])
        self.assertFalse(self.log.exists())

    def test_stop_checks_process_identity_before_signalling(self):
        with subprocess.Popen(["/usr/bin/sleep", "20"]) as child:
            try:
                proc = process.inspect(child.pid)
                self.assertIsNotNone(proc)
                process.send(replace(proc, started=proc.started + 1), signal.SIGTERM)
                with redirect_stdout(io.StringIO()):
                    process.stop([proc], [proc], dry_run=True, label="test child")
                    self.assertIsNone(child.poll())
                    process.stop([proc], [proc], dry_run=False, label="test child")
                self.assertEqual(child.wait(timeout=2), -signal.SIGTERM)
            finally:
                if child.poll() is None:
                    child.kill()

    def test_daemon_commands(self):
        for name, expected in [
            ("start", ["start"]),
            ("stop", ["stop"]),
            ("reload", ["stop", "enable-remote-control", "start"]),
            ("restart", ["stop", "enable-remote-control", "restart"]),
        ]:
            self.cli("codex", "daemon", name)
            self.assertEqual(
                self.log.read_text().splitlines(), ["app-server daemon " + x for x in expected]
            )
            self.log.unlink()
        self.env["FAIL_ON"] = "enable-remote-control"
        self.cli("codex", "daemon", "reload", code=7)
        self.assertEqual(len(self.log.read_text().splitlines()), 2)

    def test_dry_run_does_not_mutate(self):
        self.cli("codex", "daemon", "restart", "--dry-run")
        self.cli("agy", "app", "stop", "--dry-run", "--all")
        self.cli("agy", "hub", "stop", "--dry-run")
        self.assertFalse(self.log.exists())
        self.assertFalse((self.home / ".antigravity-hub-server").exists())

    def test_status(self):
        rows = json.loads(self.cli("status", "--json").stdout)
        self.assertEqual([r["target"] for r in rows], ["daemon", "app", "hub"])
        self.assertEqual(rows[0]["version"], "a")
        self.assertEqual(rows[0]["cliVersion"], "b")
        self.assertEqual(rows[-1]["status"], "stopped")
        self.assertEqual(self.log.read_text(), "app-server daemon version\n")
        self.assertIn("stopped", self.cli("agy", "hub", "status", "--check", code=1).stdout)

    def test_desktop_proxy_and_arg_boundaries(self):
        app = self.home / "Application/antigravity/Antigravity-x64/antigravity"
        self.exe(app, """printf '%s\\n' "$SHELL" "$HTTPS_PROXY" "$NO_PROXY" "$@" >"$LOG" """)
        self.env["PROXY_URL"] = "http://myproxy:80"
        self.cli("agy", "app", "start", "--dry-run")
        self.assertFalse(self.log.exists())
        self.cli("agy", "app", "start", "--", "--some-flag", "a b")
        self.assertEqual(
            self.log.read_text().splitlines(),
            [
                "/bin/sh",
                "http://myproxy:80",
                "localhost,127.0.0.1,::1",
                "--proxy-server=http://myproxy:80",
                "--some-flag",
                "a b",
            ],
        )
        del self.env["PROXY_URL"]
        r = self.cli("agy", "app", "start")
        self.assertIn("No proxy detected", r.stderr)
        self.assertNotIn("proxy-server", self.log.read_text())

    def test_proxy_precedence_and_no_credentials_in_output(self):
        env = dict(
            HTTPS_PROXY="",
            https_proxy="http://foo:88",
            PROXY_URL="http://unused",
            NO_PROXY="corp.test,localhost",
        )
        log = io.StringIO()
        with patch.dict(os.environ, env, clear=True), redirect_stderr(log):
            self.assertEqual(proxy.child_env()[1], env["https_proxy"])
            url = "socks5://user:private@127.0.0.1:1080"
            actual, chosen = proxy.child_env(url)
            self.assertEqual(chosen, url)
            self.assertEqual(actual["https_proxy"], url)
            self.assertEqual(actual["NO_PROXY"], "corp.test,localhost,127.0.0.1,::1")
            self.assertEqual(os.environ["HTTPS_PROXY"], "")
            with self.assertRaises(ValueError):
                proxy.child_env("bad")
        self.assertNotIn("private", log.getvalue())
        self.assertNotIn("user:", log.getvalue())


class HubTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name)
        for key, value in dict(ROOT=self.root, DISC=self.root / "discovery.json").items():
            ctx = patch.object(hub, key, value)
            ctx.start()
            self.addCleanup(ctx.stop)
        self.arch = hub.architecture()[0]
        self.elf = Path("/usr/bin/true").read_bytes()
        self.args = argparse.Namespace(proxy=None, action="start", dry_run=False)
        for ctx in (redirect_stdout(io.StringIO()), redirect_stderr(io.StringIO())):
            ctx.__enter__()
            self.addCleanup(ctx.__exit__, None, None, None)

    def install(self, version, valid=True):
        path = self.root / "bin" / (version + "-" + self.arch) / "language_server"
        path.parent.mkdir(parents=True)
        path.write_bytes(self.elf if valid else b"oops")
        path.chmod(0o700)
        return path

    def test_version_selection_and_lock_owner(self):
        self.install("2.9.0")
        self.install("2.10.0-rc.1")
        expected = self.install("2.10.0")
        self.install("2.11.0", False)
        truncated = self.install("2.12.0")
        truncated.write_bytes(self.elf[:256])
        self.assertEqual(hub.latest(), expected)
        with hub.install_lock():
            owner = self.root / "install.lock.d/pid"
            self.assertEqual(owner.read_text().split()[1], str(os.getpid()))
            with patch.object(hub.time, "monotonic", side_effect=[0, 20]):
                with self.assertRaises(RuntimeError):
                    with hub.install_lock():
                        self.fail("concurrent lock acquired")
            self.assertTrue(owner.exists())
        self.assertFalse(owner.parent.exists())

    def test_pid_reuse_and_foreign_discovery_fail_closed(self):
        hub.DISC.write_text(json.dumps({"pid": os.getpid()}))
        self.args.action = "stop"
        with patch.object(process, "send") as send:
            with self.assertRaisesRegex(RuntimeError, "identity"):
                hub.manage(self.args)
            send.assert_not_called()
            Path(str(hub.DISC) + ".host").write_text(f"another-host {os.getpid()}")
            with self.assertRaisesRegex(RuntimeError, "Another host"):
                hub.manage(self.args)
            send.assert_not_called()

    def test_identity_checks(self):
        binary = self.install("2.39.0")
        proc = process.Process(789, 1, 1, str(binary))
        (self.root / "789").mkdir()
        cmd = self.root / "789/cmdline"
        with patch.object(process, "PROC", self.root):
            for workspace, ok in [("agy-hub-ssh", True), ("other", False)]:
                cmd.write_bytes(
                    b"\0".join(
                        [
                            b"LS",
                            b"--subclient_type",
                            b"hub",
                            b"--persistent_mode",
                            b"--app_data_dir",
                            b"antigravity",
                            b"--workspace_id",
                            workspace.encode(),
                        ]
                    )
                )
                self.assertEqual(hub.matches(proc), ok)
                self.assertEqual(hub.matches(replace(proc, exe=str(binary) + " (deleted)")), ok)
            cmd.write_bytes(b"LS\0--workspace_id\0agy-hub-ssh")
            self.assertFalse(hub.matches(proc))

    def test_start_reuses_and_reload_validates_first(self):
        proc = process.Process(1111, 1, 1, "language_server")
        with patch.object(hub, "discover", return_value=(proc, {}, [proc])), patch.object(
            hub, "healthy", return_value=True
        ), patch.object(process, "stop") as stop, patch.object(hub, "launch") as launch:
            self.assertEqual(hub.manage(self.args), 0)
            self.args.action = "reload"
            with self.assertRaises(RuntimeError):
                hub.manage(self.args)
            launch.assert_not_called()
            stop.assert_not_called()

    def test_failed_start_releases_lock(self):
        self.install("2.40.0")
        with self.assertRaisesRegex(RuntimeError, "startup failed"):
            hub.manage(self.args)
        self.assertFalse((self.root / "install.lock.d").exists())

    def test_check_timeout_keeps_running_status_and_hides_secrets(self):
        binary = self.install("2.40.0")
        proc = process.Process(99999, 1, 1, str(binary))
        data = {"lsVersion": "2.40.0", "csrfToken": "private"}
        with patch.object(hub, "discover", return_value=(proc, data, [proc])), patch.object(
            hub, "healthy", return_value=True
        ), patch.object(hub, "checks", side_effect=TimeoutError("private")), patch.object(
            process, "proxy", return_value=None
        ):
            row = hub.status(check=True)
        self.assertEqual(row["status"], "running")
        self.assertEqual(row["pid"], proc.pid)
        self.assertIn("check failed", row["message"])
        self.assertNotIn("private", json.dumps(row))

    def test_explicit_proxy_reaches_hub(self):
        self.install("2.40.0")
        self.args.proxy = "http://example.test:8080"
        with patch.object(hub, "launch") as launch:
            hub.manage(self.args)
            self.assertEqual(launch.call_args.args[1]["HTTPS_PROXY"], self.args.proxy)

    def test_checksum_and_numeric_release(self):
        src = self.root / "input"
        src.write_bytes(b"123456789")
        self.assertEqual(update.crc32c(src).hex(), "e3069283")
        with patch.object(update, "checksum", side_effect=OSError):
            self.assertEqual(update.crc32c(src).hex(), "e3069283")
        self.assertEqual(
            update.newest(
                [
                    dict(version=v, execution_id="445")
                    for v in ("2.9.0", "3.0.0-beta", "2.11.0", "../4.0.0")
                ]
            ),
            ("2.11.0", "445"),
        )
        with self.assertRaises(ValueError):
            update.newest([dict(version="2.1.0", execution_id="../")])

    def test_first_install_repeat_and_corruption(self):
        src = self.root / "src"
        src.write_bytes(self.elf)
        metadata = dict(
            size=str(len(self.elf)),
            generation="123",
            crc32c=base64.b64encode(update.crc32c(src)).decode(),
        )
        content = self.elf

        def fetch(url, env, output=None, size=None):
            if url == update.RELEASES:
                return [dict(version="2.40.0", execution_id="12345")]
            if not output:
                self.assertIn("unsigned%2Flanguage_server-linux-" + self.arch, url)
                return metadata
            self.assertTrue(url.endswith("?generation=123"))
            output.write_bytes(content)

        with patch.object(update, "fetch", side_effect=fetch) as mocked:
            self.args.dry_run = True
            update.update(self.args)
            self.assertFalse((self.root / "bin").exists())
            self.args.dry_run = False
            first = io.StringIO()
            with redirect_stdout(first):
                update.update(self.args)
            self.assertTrue(first.getvalue().startswith("No compatible SSH Hub is installed."))
            path = hub.latest()
            self.assertEqual(path.read_bytes(), content)
            original = path.stat().st_ino
            again = io.StringIO()
            with redirect_stdout(again):
                update.update(self.args)
            self.assertNotIn("first installation", again.getvalue())
            self.assertIn("matches the installed binary", again.getvalue())
            self.assertEqual(mocked.call_count, 8)
            self.assertEqual(original, path.stat().st_ino)
            for content in (b"short", bytes(len(self.elf)), self.elf[:-3] + b"bad"):
                with self.assertRaises(RuntimeError):
                    update.update(self.args)
                self.assertEqual(path.read_bytes(), self.elf)
            self.assertFalse(list((self.root / "bin").glob(".update-*")))


if __name__ == "__main__":
    unittest.main()
