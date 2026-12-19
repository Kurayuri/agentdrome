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
from scripts.agentctl import (
    agy_app,
    agy_auth,
    agy_hub as hub,
    agy_update as update,
    cli,
    codex_auth,
    codex_daemon,
    process,
    proxy,
)


def make_jwt(claims):
    header = base64.urlsafe_b64encode(b'{"alg":"none"}').decode("ascii").rstrip("=")
    body = (
        base64.urlsafe_b64encode(json.dumps(claims).encode("utf-8")).decode("ascii").rstrip("=")
    )
    return f"{header}.{body}.sig"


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
        for args in (
            [],
            ["agy"],
            ["agy", "auth"],
            ["codex", "auth"],
            ["codex", "daemon"],
            ["codex", "provider"],
        ):
            self.assertIn("usage:", self.cli(*args).stdout)
        self.cli("agy", "stop", code=2)
        self.cli("codex", "daemon", "stop", "--bogus", code=2)
        self.assertFalse(self.log.exists())

    def test_english_help_and_diagnostics(self):
        def check_help(parser):
            help_text = parser.format_help()
            self.assertTrue(help_text.isascii(), parser.prog)
            self.assertNotIn("./agentctl", help_text, parser.prog)
            for action in parser._actions:
                if isinstance(action, argparse._SubParsersAction):
                    for child in action.choices.values():
                        check_help(child)

        check_help(cli.build_parser())
        missing = self.cli("agy", "hub", "start", "--dry-run", code=1)
        self.assertIn("Run agentctl agy hub update", missing.stderr)
        self.assertNotIn("./agentctl", missing.stderr)
        for sub in ("start", "reload", "update"):
            self.cli("agy", "hub", sub, "--proxy", "http://127.0.0.1:7890", "--no-proxy", code=2)
        self.cli("agy", "hub", "stop", "--no-proxy", code=2)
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

        self.env.update(
            HTTPS_PROXY="http://myproxy:80",
            http_proxy="http://myproxy:80",
            ALL_PROXY="socks5://myproxy:1080",
            FTP_PROXY="http://myproxy:21",
            PROXY_URL="http://myproxy:81",
            NO_PROXY="corp.test",
        )
        self.cli("agy", "app", "start", "--proxy", "http://myproxy:80", "--no-proxy", code=2)
        disabled = self.cli("agy", "app", "start", "--no-proxy", "--", "--some-flag", "a b")
        self.assertIn("Proxy disabled (--no-proxy)", disabled.stderr)
        self.assertNotIn("No proxy detected", disabled.stderr)
        self.assertEqual(
            self.log.read_text().splitlines(),
            [
                "/bin/sh",
                "",
                "",
                "--no-proxy-server",
                "--some-flag",
                "a b",
            ],
        )

    def test_proxy_precedence_and_no_credentials_in_output(self):
        env = dict(
            HTTPS_PROXY="",
            https_proxy="http://foo:88",
            HTTP_PROXY="http://foo:80",
            ALL_PROXY="socks5://user:private@foo:1080",
            FTP_PROXY="http://foo:21",
            PROXY_URL="http://unused",
            NO_PROXY="corp.test,localhost",
            no_proxy="internal.test",
        )
        log = io.StringIO()
        with patch.dict(os.environ, env, clear=True), redirect_stderr(log):
            self.assertEqual(proxy.child_env()[1], env["https_proxy"])
            url = "socks5://user:private@127.0.0.1:1080"
            actual, chosen = proxy.child_env(url)
            self.assertEqual(chosen, url)
            self.assertEqual(actual["https_proxy"], url)
            self.assertEqual(actual["NO_PROXY"], "corp.test,localhost,internal.test,127.0.0.1,::1")
            self.assertEqual(os.environ["HTTPS_PROXY"], "")
            disabled_env, disabled_chosen = proxy.child_env(disable=True)
            self.assertIsNone(disabled_chosen)
            for key in proxy.CLEAR_KEYS:
                self.assertNotIn(key, disabled_env)
            self.assertEqual(os.environ["https_proxy"], "http://foo:88")
            with self.assertRaises(ValueError):
                proxy.child_env("bad")
            with self.assertRaises(ValueError):
                proxy.child_env(url, disable=True)
        self.assertIn("Proxy disabled (--no-proxy)", log.getvalue())
        self.assertNotIn("private", log.getvalue())
        self.assertNotIn("user:", log.getvalue())

    def test_codex_daemon_proxy(self):
        env_log = self.home / "env.log"
        self.env["ENV_LOG"] = str(env_log)
        self.exe(
            self.home / "codex",
            """echo "$*" >>"$LOG"
printf '%s|%s|%s|%s\\n' "$3" "${HTTPS_PROXY-}" "${http_proxy-}" "${NO_PROXY-}" >>"$ENV_LOG"
""",
        )
        for action in ("start", "reload", "restart"):
            r = self.cli("codex", "daemon", action)
            self.assertIn("No proxy detected", r.stderr)
        stop = self.cli("codex", "daemon", "stop")
        self.assertNotIn("No proxy detected", stop.stderr)
        self.cli("codex", "daemon", "stop", "--proxy", "http://127.0.0.1:7890", code=2)
        self.cli("codex", "daemon", "stop", "--no-proxy", code=2)

        self.log.unlink()
        env_log.unlink()
        self.cli("codex", "daemon", "reload", "--proxy", "bad", code=2)
        self.cli("codex", "daemon", "reload", "--proxy", "http://127.0.0.1:7890", "--no-proxy", code=2)
        self.assertFalse(self.log.exists())

        self.env.update(
            HTTPS_PROXY="http://127.0.0.1:7890",
            http_proxy="http://127.0.0.1:7890",
            PROXY_URL="http://127.0.0.1:7891",
            NO_PROXY="corp.test",
        )
        dry = self.cli("codex", "daemon", "reload", "--dry-run")
        self.assertIn("Proxy (HTTPS_PROXY) http://127.0.0.1:7890", dry.stderr)
        self.assertFalse(self.log.exists())

        dry_disabled = self.cli("codex", "daemon", "reload", "--no-proxy", "--dry-run")
        self.assertIn("Proxy disabled (--no-proxy)", dry_disabled.stderr)
        self.assertNotIn("No proxy detected", dry_disabled.stderr)
        self.assertFalse(self.log.exists())

        disabled = self.cli("codex", "daemon", "reload", "--no-proxy")
        self.assertIn("Proxy disabled (--no-proxy)", disabled.stderr)
        self.assertEqual(env_log.read_text().splitlines()[-1], "start|||")
        for key in ("HTTPS_PROXY", "http_proxy", "PROXY_URL", "NO_PROXY"):
            del self.env[key]

        url = "http://user:secret@127.0.0.1:7890"
        reloaded = self.cli("codex", "daemon", "reload", "--proxy", url)
        self.assertIn("Proxy (--proxy) http://127.0.0.1:7890", reloaded.stderr)
        self.assertNotIn("secret", reloaded.stderr)
        self.assertNotIn("user:", reloaded.stderr)
        self.assertEqual(
            env_log.read_text().splitlines()[-1],
            f"start|{url}|{url}|localhost,127.0.0.1,::1",
        )

    def test_codex_app_proxy(self):
        install = self.home / "chatgpt-install"
        marker = self.home / "daemon.started"
        self.env["MARKER"] = str(marker)
        self.exe(install / "codex-launcher", "exit 0\n")
        (self.home / "chatgpt").symlink_to(install / "codex-launcher")
        self.exe(
            install / "ChatGPT",
            """printf 'app|%s|%s|%s\\n' "${HTTPS_PROXY-}" "${NO_PROXY-}" "$*" >>"$LOG"
""",
        )
        self.exe(
            install / "resources/codex",
            """if [ "$3" = "version" ]; then
    [ -f "$MARKER" ] || exit 1
    echo '{"status":"running","socketPath":"/mock.sock"}'
    exit 0
fi
if [ "$3" = "start" ]; then
    : >"$MARKER"
    printf 'daemon|%s|%s\\n' "${HTTPS_PROXY-}" "${NO_PROXY-}" >>"$LOG"
    exit 0
fi
exit 1
""",
        )

        self.cli("codex", "app", "start", "--proxy", "bad", code=2)
        self.assertFalse(self.log.exists())

        dry = self.cli(
            "codex", "app", "start", "--proxy", "http://user:secret@127.0.0.1:7890", "--dry-run"
        )
        self.assertIn("Proxy (--proxy) http://127.0.0.1:7890", dry.stderr)
        self.assertNotIn("secret", dry.stderr)
        self.assertFalse(self.log.exists())

        started = self.cli("codex", "app", "start", "--proxy", "http://127.0.0.1:7890", "--", "--flag")
        self.assertIn("Proxy (--proxy) http://127.0.0.1:7890", started.stderr)
        self.assertEqual(
            self.log.read_text().splitlines(),
            [
                "daemon|http://127.0.0.1:7890|localhost,127.0.0.1,::1",
                "app|http://127.0.0.1:7890|localhost,127.0.0.1,::1|--flag",
            ],
        )

        self.log.unlink()
        no_proxy = self.cli("codex", "app", "start")
        self.assertIn("No proxy detected", no_proxy.stderr)

        self.cli("codex", "app", "start", "--proxy", "http://127.0.0.1:7890", "--no-proxy", code=2)
        self.log.unlink()
        marker.unlink()
        self.env.update(
            HTTPS_PROXY="http://127.0.0.1:7890",
            PROXY_URL="http://127.0.0.1:7891",
            NO_PROXY="corp.test",
        )
        disabled = self.cli("codex", "app", "start", "--no-proxy", "--", "--flag")
        self.assertIn("Proxy disabled (--no-proxy)", disabled.stderr)
        self.assertNotIn("No proxy detected", disabled.stderr)
        self.assertEqual(
            self.log.read_text().splitlines(),
            [
                "daemon||",
                "app|||--no-proxy-server --flag",
            ],
        )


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
        self.args = argparse.Namespace(proxy=None, no_proxy=False, action="start", dry_run=False)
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

    def test_no_proxy_clears_inherited_env_for_hub_and_update(self):
        self.install("2.40.0")
        self.args.proxy = None
        self.args.no_proxy = True
        inherited = {
            "HTTPS_PROXY": "http://example.test:8080",
            "http_proxy": "http://example.test:8080",
            "ALL_PROXY": "socks5://example.test:1080",
            "PROXY_URL": "http://example.test:8081",
            "NO_PROXY": "corp.test",
        }
        with patch.dict(os.environ, inherited), patch.object(hub, "launch") as launch:
            hub.manage(self.args)
            passed_env = launch.call_args.args[1]
            for key in proxy.CLEAR_KEYS:
                self.assertNotIn(key, passed_env)

        seen_envs = []

        def fake_fetch(url, env, output=None, size=None):
            seen_envs.append(env)
            if url == update.RELEASES:
                return [dict(version="2.40.0", execution_id="12345")]
            return dict(
                size="123",
                generation="1",
                crc32c=base64.b64encode(b"\x01\x02\x03\x04").decode(),
            )

        self.args.dry_run = True
        with patch.dict(os.environ, inherited), patch.object(update, "fetch", side_effect=fake_fetch):
            update.update(self.args)
        self.assertEqual(len(seen_envs), 2)
        for env in seen_envs:
            for key in proxy.CLEAR_KEYS:
                self.assertNotIn(key, env)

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

    def test_curl_progress_only_for_interactive_downloads(self):
        with patch.object(subprocess, "run") as run, patch.object(sys, "stderr") as stderr:
            run.return_value = subprocess.CompletedProcess([], 0, stdout=b"[]")
            stderr.isatty.return_value = True
            self.assertEqual(update.fetch(update.RELEASES, {}), [])
            self.assertIn("--silent", run.call_args.args[0])
            self.assertEqual(run.call_args.kwargs["stderr"], subprocess.PIPE)

            download = ("https://example.test/file", {}, self.root / "download", 123)
            update.fetch(*download)
            self.assertNotIn("--silent", run.call_args.args[0])
            self.assertIsNone(run.call_args.kwargs["stderr"])

            stderr.isatty.return_value = False
            update.fetch(*download)
            self.assertIn("--silent", run.call_args.args[0])
            self.assertEqual(run.call_args.kwargs["stderr"], subprocess.PIPE)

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


class FakeKeyringItem:
    def __init__(self, secret, *, created=1000, modified=2000, locked=False):
        self._secret = secret
        self._created = created
        self._modified = modified
        self._locked = locked
        self.unlock_called = False

    def is_locked(self):
        return self._locked

    def unlock(self):
        self.unlock_called = True
        raise AssertionError("agentctl must never unlock a keyring item")

    def get_created(self):
        return self._created

    def get_modified(self):
        return self._modified

    def get_secret(self):
        if self._locked:
            raise AssertionError("must not read secret of locked item")
        return self._secret


class FakeKeyringCollection:
    def __init__(self, items_by_user, *, locked=False):
        self._items = items_by_user
        self._locked = locked
        self.unlock_called = False

    def is_locked(self):
        return self._locked

    def unlock(self):
        self.unlock_called = True
        raise AssertionError("agentctl must never unlock a keyring collection")

    def search_items(self, attrs):
        if attrs.get("service") != "gemini":
            return []
        return list(self._items.get(attrs.get("username"), []))


class FakeSecretStorage:
    class _Conn:
        def __init__(self):
            self.closed = False
            self.timeout = None

            class _Sock:
                def settimeout(sock_self, val):
                    self.timeout = val

            self.sock = _Sock()

        def close(self):
            self.closed = True

    def __init__(self, collection):
        self.collection = collection
        self.conn = self._Conn()

    def dbus_init(self):
        return self.conn

    def get_default_collection(self, conn):
        return self.collection


class AgyAuthTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.root = Path(self.tmp.name)
        self.gemini = self.root / ".gemini"
        self.config = self.root / ".config/antigravity"
        self.gemini.mkdir(parents=True)
        self.config.mkdir(parents=True)
        for target, attr, val in (
            (agy_auth, "GEMINI_DIR", self.gemini),
            (agy_auth, "CONFIG_DIR", self.config),
        ):
            ctx = patch.object(target, attr, val)
            ctx.start()
            self.addCleanup(ctx.stop)

    def test_parse_token_payload_redacts_secrets_and_parses_nanoseconds(self):
        jwt = make_jwt({"email": "jwt-user@example.com"})
        payload = json.dumps(
            {
                "auth_method": "consumer",
                "user_tier": "pro",
                "id_token": jwt,
                "token": {
                    "access_token": "ya29.super-secret-access",
                    "refresh_token": "1//super-secret-refresh",
                    "expiry": "2099-12-16T11:08:38.951659642+08:00",
                },
            }
        ).encode("utf-8")
        parsed = agy_auth.parse_token_payload(payload)
        self.assertEqual(parsed["status"], "ok")
        self.assertEqual(parsed["email"], "jwt-user@example.com")
        self.assertEqual(parsed["userTier"], "pro")
        self.assertFalse(parsed["expired"])
        self.assertTrue(parsed["hasRefreshToken"])
        dumped = json.dumps(parsed)
        self.assertNotIn("super-secret-access", dumped)
        self.assertNotIn("super-secret-refresh", dumped)
        self.assertNotIn(jwt, dumped)

        prefixed = "go-keyring-base64:" + base64.b64encode(
            json.dumps({"id_token_email": "direct@example.com", "expiry": "2000-01-01T00:00:00Z"}).encode()
        ).decode("ascii")
        parsed2 = agy_auth.parse_token_payload(prefixed)
        self.assertEqual(parsed2["email"], "direct@example.com")
        self.assertTrue(parsed2["expired"])
        self.assertFalse(parsed2["hasRefreshToken"])
        self.assertEqual(agy_auth.parse_token_payload("not-json"), {"status": "malformed"})

    def test_policy_resolution_adc_ssh_dbus_and_marker(self):
        adc = agy_auth.resolve_policy({"AGY_ADC_AUTH": "true"})
        self.assertEqual(adc["mode"], "adc")
        adc_cfg = agy_auth.resolve_policy({}, config_adc=True)
        self.assertEqual(adc_cfg["mode"], "adc")

        ssh = agy_auth.resolve_policy(
            {"SSH_CONNECTION": "1 2 3 4", "DBUS_SESSION_BUS_ADDRESS": "unix:path=/tmp"},
            unified_flag=True,
        )
        self.assertEqual(ssh["slot"], "unified")
        self.assertEqual(ssh["backend"], "file")
        self.assertIn("ssh_session", ssh["reasons"])

        ok = agy_auth.resolve_policy(
            {"DBUS_SESSION_BUS_ADDRESS": "unix:path=/"},
            unified_flag=False,
        )
        self.assertEqual(ok["slot"], "legacy")
        self.assertEqual(ok["backend"], "keyring")
        self.assertEqual(ok["reasons"], [])

        marked = agy_auth.resolve_policy(
            {"DBUS_SESSION_BUS_ADDRESS": "unix:path=/"},
            keyring_unavailable=True,
        )
        self.assertEqual(marked["backend"], "file")
        self.assertIn("keyring_unavailable_marker", marked["reasons"])

    def test_locked_keyring_never_unlocks(self):
        col = FakeKeyringCollection({}, locked=True)
        fake = FakeSecretStorage(col)
        with patch.object(agy_auth, "_import_secretstorage", return_value=fake):
            result = agy_auth.read_keyring_slots("unix:path=/", "unified")
        self.assertEqual(result["state"], "locked")
        self.assertFalse(col.unlock_called)
        self.assertTrue(fake.conn.closed)

        locked_item = FakeKeyringItem(b"{}", locked=True)
        col2 = FakeKeyringCollection({"antigravity-unified": [locked_item]}, locked=False)
        fake2 = FakeSecretStorage(col2)
        with patch.object(agy_auth, "_import_secretstorage", return_value=fake2):
            result2 = agy_auth.read_keyring_slots("unix:path=/", "unified")
        self.assertEqual(result2["state"], "ok")
        self.assertTrue(result2["slots"]["unified"]["locked"])
        self.assertFalse(locked_item.unlock_called)

    def test_slot_mismatch_and_hub_drift_detection(self):
        (self.gemini / "antigravity-unified-session").write_text("")
        scope = self.config / "credential-user-scope"
        scope.write_text("0123456789abcdef\n")
        os.utime(scope, (5000, 5000))

        u_payload = json.dumps(
            {
                "id_token_email": "unified@example.com",
                "auth_method": "consumer",
                "token": {"access_token": "tok-u-secret", "refresh_token": "ref-u-secret"},
            }
        ).encode()
        l_payload = json.dumps(
            {
                "id_token_email": "legacy@example.com",
                "auth_method": "consumer",
                "token": {"access_token": "tok-l-secret", "refresh_token": "ref-l-secret"},
            }
        ).encode()
        col = FakeKeyringCollection(
            {
                "antigravity-unified": [FakeKeyringItem(u_payload, created=1000, modified=2000)],
                "antigravity": [FakeKeyringItem(l_payload, created=3000, modified=4000)],
            }
        )
        fake = FakeSecretStorage(col)
        proc = process.Process(4242, 100, 1, "/fake/language_server")
        hub_env = {"SSH_CONNECTION": "1 2 3 4"}
        shell_env = {"SSH_CONNECTION": "1 2 3 4"}

        with patch.dict(os.environ, shell_env, clear=True), patch.object(
            agy_auth, "_import_secretstorage", return_value=fake
        ), patch.object(agy_auth, "_is_container_or_wsl", return_value=False), patch.object(
            process, "desktop_dbus", return_value=(Path("/run/user/1000"), "unix:path=/")
        ), patch.object(
            hub, "discover", return_value=(proc, {"lsVersion": "2.41.1"}, [proc])
        ), patch.object(
            hub, "healthy", return_value=True
        ), patch.object(
            hub,
            "request",
            side_effect=[
                {"authResult": {"hasValidAuth": True, "sessionGeneration": "1"}},
                {"clientModelConfigs": [{"id": "m1"}]},
            ],
        ), patch.object(
            process, "environ", return_value=hub_env
        ), patch.object(
            process, "started_at", return_value=3500.0
        ), patch.object(
            agy_app, "status", return_value={"status": "stopped", "pid": None}
        ):
            info = agy_auth.status()

        self.assertTrue(info["authenticated"])
        self.assertEqual(info["activeSlot"], "unified")
        self.assertEqual(info["activeAccount"], "unified@example.com")
        joined = "\n".join(info["warnings"])
        self.assertIn("Inactive legacy keyring slot (legacy@example.com) was modified more recently", joined)
        self.assertIn("Running Hub bypassed Keyring", joined)
        self.assertIn("changed after Hub started", joined)
        self.assertIn("Current shell has SSH session variables", joined)
        self.assertIn("Run agentctl agy hub reload", joined)
        self.assertNotIn("./agentctl", joined)

        text = agy_auth.format_text(info)
        self.assertTrue(text.isascii())
        for secret in ("tok-u-secret", "ref-u-secret", "tok-l-secret", "ref-l-secret"):
            self.assertNotIn(secret, text)
            self.assertNotIn(secret, json.dumps(info))

    def test_agy_cli_fallback_when_secretstorage_missing(self):
        completed = subprocess.CompletedProcess(
            ["agy", "login", "--status"],
            0,
            stdout="Signed in as cli-user@example.com (Google OAuth).\n",
            stderr="",
        )
        with patch.object(agy_auth, "_import_secretstorage", return_value=None), patch.object(
            agy_auth.shutil, "which", return_value="/usr/bin/agy"
        ), patch.dict(os.environ, {"SSH_CONNECTION": "1 2 3 4"}, clear=True), patch.object(
            agy_auth.subprocess, "run", return_value=completed
        ) as run:
            result = agy_auth.read_keyring_slots("unix:path=/run/user/1000/bus", "legacy")
        self.assertEqual(result["backend"], "agy-cli")
        self.assertEqual(result["slots"]["legacy"]["email"], "cli-user@example.com")
        self.assertEqual(result["slots"]["unified"]["status"], "uninspected")
        passed_env = run.call_args.kwargs["env"]
        self.assertNotIn("SSH_CONNECTION", passed_env)
        self.assertEqual(passed_env["DBUS_SESSION_BUS_ADDRESS"], "unix:path=/run/user/1000/bus")


class CodexAuthTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory()
        self.addCleanup(self.tmp.cleanup)
        self.codex_dir = Path(self.tmp.name) / ".codex"
        self.codex_dir.mkdir(parents=True)
        ctx = patch.object(codex_auth, "CODEX_DIR", self.codex_dir)
        ctx.start()
        self.addCleanup(ctx.stop)

    def test_local_auth_and_secret_redaction(self):
        jwt = make_jwt(
            {
                "email": "codex-user@example.com",
                "exp": 4102444800,
                "https://api.openai.com/auth": {"chatgpt_plan_type": "plus"},
            }
        )
        (self.codex_dir / "auth.json").write_text(
            json.dumps(
                {
                    "auth_mode": "chatgpt",
                    "OPENAI_API_KEY": "sk-secret-api-key",
                    "last_refresh": "2026-12-14T05:38:45Z",
                    "tokens": {
                        "id_token": jwt,
                        "access_token": "ey-secret-access",
                        "refresh_token": "rt-secret-refresh",
                        "account_id": "acct-123",
                    },
                }
            )
        )
        with patch.object(codex_daemon, "status", return_value={"status": "stopped"}):
            info = codex_auth.status()
        self.assertTrue(info["authenticated"])
        self.assertEqual(info["activeAccount"], "codex-user@example.com")
        self.assertEqual(info["planType"], "plus")
        text = codex_auth.format_text(info)
        self.assertTrue(text.isascii())
        for secret in ("sk-secret-api-key", "ey-secret-access", "rt-secret-refresh", jwt):
            self.assertNotIn(secret, text)
            self.assertNotIn(secret, json.dumps(info))

    def test_daemon_account_read_and_drift_detection(self):
        jwt = make_jwt({"email": "file-user@example.com", "exp": 4102444800})
        (self.codex_dir / "auth.json").write_text(
            json.dumps({"auth_mode": "chatgpt", "tokens": {"id_token": jwt, "refresh_token": "rt"}})
        )
        requests_made = []

        class FakeClient:
            def __enter__(self):
                return self

            def __exit__(self, *exc):
                return False

            def request(self, method, params):
                requests_made.append((method, params))
                return {
                    "account": {
                        "type": "chatgpt",
                        "email": "daemon-user@example.com",
                        "planType": "pro",
                        "workspaceName": None,
                    },
                    "requiresOpenaiAuth": True,
                    "workspaceRouting": {"chatgptAccountId": "acct-daemon"},
                }

        class FakeSocketModule:
            class AppServerClient:
                @staticmethod
                def connect(sock, timeout):
                    return FakeClient()

        daemon_row = {"status": "running", "pid": 1234, "version": "0.178.0", "socketPath": "/tmp/mock.sock"}
        with patch.object(codex_daemon, "status", return_value=daemon_row), patch.object(
            codex_daemon, "socket_api", return_value=FakeSocketModule
        ), patch.object(process, "inspect", return_value=None):
            info = codex_auth.status()
            compact = codex_auth.check_daemon(daemon_row)

        self.assertEqual(requests_made[0], ("account/read", {"refreshToken": False}))
        self.assertTrue(info["authenticated"])
        self.assertEqual(info["activeAccount"], "daemon-user@example.com")
        self.assertEqual(compact["authAccount"], "daemon-user@example.com")
        self.assertEqual(compact["authPlan"], "pro")
        self.assertTrue(any("differs from ~/.codex/auth.json" in w for w in info["warnings"]))

    def test_custom_provider_requires_openai_auth_false(self):
        (self.codex_dir / "config.toml").write_text(
            """model_provider = "custom"

[model_providers.custom]
name = "Custom Proxy"
base_url = "https://user:secret@api.example.test:8443/v1?token=abc"
requires_openai_auth = false
experimental_bearer_token = "sk-provider-secret-token"
"""
        )
        with patch.object(codex_daemon, "status", return_value={"status": "stopped"}):
            info = codex_auth.status()
        self.assertTrue(info["authenticated"])
        self.assertEqual(info["authType"], "custom_provider")
        self.assertEqual(info["provider"]["baseUrl"], "https://api.example.test:8443")
        self.assertEqual(info["warnings"], [])
        dumped = json.dumps(info)
        self.assertNotIn("sk-provider-secret-token", dumped)
        self.assertNotIn("user:secret", dumped)
        self.assertNotIn("token=abc", dumped)

    def test_cli_auth_and_status_check_contracts(self):
        fake_codex = {
            "product": "codex",
            "authenticated": True,
            "authType": "chatgpt",
            "activeAccount": "c@example.com",
            "planType": "plus",
            "requiresOpenaiAuth": True,
            "provider": {"modelProvider": "openai", "custom": False},
            "daemon": {"status": "stopped"},
            "localAuth": {"present": True, "status": "ok", "email": "c@example.com"},
            "warnings": [],
        }
        fake_agy = {
            "product": "agy",
            "authenticated": False,
            "activeSlot": "legacy",
            "activeSource": "keyring/legacy",
            "activeAccount": None,
            "activeAuthMethod": None,
            "activeUserTier": None,
            "unifiedFlagPresent": False,
            "desktopPolicy": {"mode": "oauth", "slot": "legacy", "backend": "keyring", "reasons": []},
            "shellPolicy": {"mode": "oauth", "slot": "legacy", "backend": "keyring", "reasons": []},
            "keyring": {"state": "ok", "backend": "secretstorage", "slots": {}},
            "files": {},
            "hub": {"status": "stopped"},
            "app": {"status": "stopped"},
            "warnings": ["No stored credential found for active legacy slot (keyring)."],
        }
        out = io.StringIO()
        with patch.object(codex_auth, "status", return_value=fake_codex), patch.object(
            agy_auth, "status", return_value=fake_agy
        ), redirect_stdout(out):
            rc = cli.main(["auth", "--json"])
        self.assertEqual(rc, 1)
        payload = json.loads(out.getvalue())
        self.assertEqual([r["product"] for r in payload], ["codex", "agy"])

        out2 = io.StringIO()
        with patch.object(codex_auth, "status", return_value=fake_codex), redirect_stdout(out2):
            rc2 = cli.main(["codex", "auth", "status"])
        self.assertEqual(rc2, 0)
        self.assertIn("c@example.com", out2.getvalue())

        out3 = io.StringIO()
        err3 = io.StringIO()
        with patch.object(
            codex_daemon,
            "status",
            return_value={
                "product": "codex",
                "target": "daemon",
                "status": "running",
                "version": "0.178.0",
                "pid": 11,
                "proxy": None,
                "authenticated": True,
                "authAccount": "c@example.com",
                "authPlan": "plus",
                "requiresOpenaiAuth": True,
                "authWarnings": [],
            },
        ), patch.object(
            agy_app, "status", return_value={"product": "agy", "target": "app", "status": "stopped"}
        ), patch.object(
            hub,
            "status",
            return_value={
                "product": "agy",
                "target": "hub",
                "status": "running",
                "version": "2.41.1",
                "pid": 22,
                "proxy": None,
                "authenticated": True,
                "models": 20,
                "authAccount": "a@example.com",
                "authSlot": "legacy",
                "authWarnings": ["sample drift warning"],
            },
        ), redirect_stdout(out3), redirect_stderr(err3):
            rc3 = cli.main(["status", "--check"])
        self.assertEqual(rc3, 0)
        self.assertIn("AUTH", out3.getvalue())
        self.assertIn("c@example.com (plus)", out3.getvalue())
        self.assertIn("a@example.com (legacy)", out3.getvalue())
        self.assertIn("sample drift warning", err3.getvalue())


if __name__ == "__main__":
    unittest.main()
