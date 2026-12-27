"""Native-runner checks for the standalone desktop. No node, Tk, WSL or account required."""
import contextlib
from dataclasses import replace
from email.message import Message
import hashlib
import http.client
import io
import json
import os
from pathlib import Path
import runpy
import ssl
import subprocess
import sys
import tempfile
import threading
import time
import unittest
from types import SimpleNamespace
from unittest.mock import Mock, patch
import zipfile

ROOT = Path(__file__).resolve().parents[2]
APP = ROOT / "apps/desktop"
if "--bin" in sys.argv:
    index = sys.argv.index("--bin")
    directory = Path(sys.argv[index + 1]).resolve().parent
    del sys.argv[index:index + 2]
    if (directory / "web").is_dir():
        APP = directory / "apps/desktop"
sys.path.insert(0, str(APP))
from desktop_api import View, endpoint
from desktop_connect import Source, local_source, remote_source, settings
from desktop_dashboard import Dashboard
from desktop_model import Jobs, Peers, Report, Usage
from desktop_remote import ROUTE, SCHEME, address, read, valid_code
from desktop_share import Bridge
from desktop_wire import LIMIT, MAX_GRANT, SharedReport, decode, encode, fresh


def sample():
    now = int(time.time())
    return Report("online", now, Usage(now - 600, now + 85800, 3, 120, 5, 22, 0, 1, 0, "0", "0.34"),
                  "manual", Jobs(0, 0, 0, now - 4), Peers(2, 3))


def wait(reader):
    end = time.monotonic() + 25
    while time.monotonic() < end:
        if (result := reader.poll()) is not None:
            return result
        time.sleep(.02)
    raise AssertionError("summary reader did not exit")


class TaskbarActions(unittest.TestCase):
    def test_native_node_uses_the_same_home_for_sharing_and_local_reads(self):
        helper = str(APP / "agentdrome-desktop")
        home = APP / "Example Node"
        args = [helper, "--bin", sys.executable, "--home", str(home)]

        def call(*options):
            with patch.object(sys, "argv", [*args, *options]):
                return launch()

        for platform in ("win32", "darwin"):
            with (self.subTest(platform=platform), patch.object(sys, "platform", platform),
                  patch.object(sys, "path", list(sys.path)), contextlib.redirect_stderr(io.StringIO()),
                  contextlib.redirect_stdout(io.StringIO()) as stdout,
                  patch("desktop_share.share", return_value=0) as share,
                  patch("desktop_connect.refresh", return_value=View(sample())) as read_local):
                launch = runpy.run_path(helper)["main"]
                with self.assertRaises(SystemExit) as result:
                    call("--help")
                self.assertEqual(result.exception.code, 0)
                for option in ("--share", "--minutes", "--all-nodes", "--tray", "--server", "--once"):
                    self.assertIn(option, stdout.getvalue())
                self.assertEqual(call("--once"), 0)
                read_local.assert_called_once_with(Path(sys.executable), home)
                share.assert_not_called()
                self.assertEqual(call("--share=0", "--minutes", "12", "--all-nodes"), 0)
                share.assert_called_once_with(Path(sys.executable), home, 0, 12, True)
                for invalid in (["--minutes", "3"], ["--all-nodes"], ["--share", "5", "--tray"],
                                ["--share", "5", "--once"], ["--share", "5", "--minutes", "0"]):
                    with self.assertRaises(SystemExit) as result:
                        call(*invalid)
                    self.assertEqual(result.exception.code, 2)
                self.assertEqual(share.call_count, 1)

    def test_tray_options_are_explicit_and_exclude_batch_reads(self):
        with patch.object(sys, "platform", "win32"), contextlib.redirect_stderr(io.StringIO()):
            self.assertFalse(settings([])[1].tray)
            self.assertFalse(settings(["--tray"])[1].notify)
            self.assertTrue(settings(["--tray", "--notify"])[1].notify)
            for argv in (["--notify"], ["--tray", "--once"]):
                with self.assertRaises(SystemExit):
                    settings(argv)

    def test_dashboard_revalidates_before_opening_only_a_local_address(self):
        with (patch("desktop_dashboard.refresh", return_value=View(sample(), 43210)) as read_local,
              patch("desktop_dashboard.launch") as launch):
            Dashboard(None).open()
            read_local.assert_not_called()
            local = Dashboard(("program", "state"))
            local.open()
            local.task.join(3)
            read_local.assert_called_once_with("program", "state")
            launch.assert_called_once_with("http://127.0.0.1:43210/#usage")
            launch.reset_mock()
            read_local.return_value = View(Report("offline", 0), 43210)
            local.open()
            local.task.join(3)
            self.assertTrue(local.failed.is_set())
            launch.assert_not_called()

    def test_switching_connections_ignores_late_dashboard_responses(self):
        wait = threading.Event()
        def blocked(*_):
            wait.wait(3)
            return View(sample(), 43210)
        with (patch("desktop_dashboard.refresh", side_effect=blocked) as query,
              patch("desktop_dashboard.launch") as launch):
            local = Dashboard(("program", None))
            local.open()
            local.open()
            local.close()
            wait.set()
            local.task.join(3)
            self.assertFalse(local.task.is_alive())
            query.assert_called_once()
            launch.assert_not_called()


class ReadOnlySummary(unittest.TestCase):
    def setUp(self):
        self.snapshot = Mock(side_effect=sample)
        self.server = Bridge(0, self.snapshot, 120, ledger=True)
        self.port = self.server.server_address[1]
        self.url = f"http://127.0.0.1:{self.port}"
        self.code = self.server.code
        self.thread = threading.Thread(target=self.server.serve, daemon=True)
        self.thread.start()
        self.addCleanup(self.stop)

    def stop(self):
        self.server.revoke()
        self.thread.join(5)
        self.server.server_close()
        self.assertFalse(self.thread.is_alive())

    def test_only_the_fixed_query_can_trigger_a_read(self):
        self.assertTrue(valid_code(self.code))
        auth = ("Authorization", SCHEME + self.code)
        for method, route, headers in [
            ("POST", ROUTE, [auth]), ("GET", "/api/v1/snapshot", [auth]),
            ("GET", ROUTE + "?node=anything", [auth]), ("GET", ROUTE, []),
            ("GET", ROUTE, [("Authorization", "Bearer " + "a" * 64)]),
            ("GET", ROUTE, [auth, auth]), ("GET", ROUTE, [auth, ("Origin", "https://example.invalid")]),
            ("GET", ROUTE, [auth, ("Content-Length", "12")]),
            ("GET", ROUTE, [auth, ("Transfer-Encoding", "chunked")]),
        ]:
            client = http.client.HTTPConnection("127.0.0.1", self.port, timeout=4)
            try:
                client.putrequest(method, route)
                for field, value in headers:
                    client.putheader(field, value)
                client.endheaders()
                resp = client.getresponse()
                self.assertIn(resp.status, (400, 401))
                self.assertEqual(resp.read(), b"")
                self.assertIn("no-store", resp.headers["Cache-Control"])
            finally:
                client.close()
        self.snapshot.assert_not_called()
        self.assertEqual(read(self.url, self.code).scope, "ledger")
        self.assertEqual(read(self.url, self.code).status, "rate_limited")
        self.snapshot.assert_called_once()

    def test_busy_bridge_is_distinct_from_outage_and_only_blocks_readers_temporarily(self):
        start = remote_source(self.url, self.code)
        self.server.next_read = time.monotonic() + 30
        limited = Report("rate_limited", 0)
        self.assertEqual(wait(start()), limited)
        self.snapshot.assert_not_called()
        self.server.next_read = 0
        self.assertEqual(wait(start()).status, "online")
        self.snapshot.assert_called_once()
        with patch("desktop_remote.connection") as connect:
            connect.return_value.getresponse.return_value.status = 503
            self.assertEqual(read(self.url, self.code), Report("unavailable", 0))
        now = int(time.time())
        for code, shared in [(None, True), (1, False), (0, True)]:
            self.assertEqual(decode(encode(limited), code, now, shared=shared).status, "invalid")
        self.assertEqual(decode(encode(replace(limited, checked_at=now)), 1, now, shared=True).status, "invalid")

    def test_denied_or_revoked_during_refresh_withholds_output(self):
        self.assertEqual(read(self.url, "ads1_" + "A" * 43).status, "expired")
        self.snapshot.assert_not_called()

        def revoke():
            self.server.revoke()
            return sample()

        self.snapshot.side_effect = revoke
        self.assertEqual(read(self.url, self.code), Report("expired", 0))
        self.snapshot.assert_called_once()
        self.thread.join(5)
        self.assertFalse(self.thread.is_alive())

    def test_monotonic_expiry_checked_again_after_query(self):
        def overrun():
            self.server.deadline = time.monotonic() - 1
            return sample()

        self.snapshot.side_effect = overrun
        self.assertEqual(read(self.url, self.code), Report("expired", 0))

    def test_projection_removes_expired_or_out_of_scope_values(self):
        data = sample()
        now = data.checked_at
        report = SharedReport(**vars(data), expires=now + 1)
        self.assertEqual(decode(encode(report), None, now, shared=True), report)
        self.assertEqual(fresh(report, now + 1), Report("expired", 0))
        self.assertEqual(decode(encode(report), 0, now).status, "invalid")
        for raw in [
            encode(data), encode(replace(report, expires=now + MAX_GRANT + 1)),
            encode(replace(report, scope="private")), encode(report).replace(b"{", b'{"extra":1,', 1),
            encode(report).replace(b"{", b'{"scope":"node",', 1),
            encode(report) + b"\n" + encode(report), b" " * LIMIT + encode(report),
        ]:
            self.assertEqual(decode(raw, None, now, shared=True), Report("invalid", 0))

    def test_windows_gui_matches_once_for_legacy_home_checks_only_on_native(self):
        base = {"SystemRoot": r"C:\Windows", "USERPROFILE": r"C:\Users\Test",
                "LOCALAPPDATA": r"C:\Users\Test\AppData\Local", "TEMP": r"C:\Temp", "TMP": r"C:\Tmp"}
        native = {**base, "HOME": r"C:\Legacy", "XDG_STATE_HOME": r"C:\State"}
        windows = SimpleNamespace(name="nt", environ={**native, "WSLENV": "HOME", "TEST_SECRET": "private"})
        with patch("desktop_wire.os", windows), patch("desktop_api.os", windows), \
                patch("desktop_api.subprocess.run") as run, patch("desktop_wire.subprocess.Popen") as start, \
                patch("desktop_wire.threading.Thread"), patch("desktop_connect.native_paths", return_value=("binary", None)):
            run.return_value.stdout = b'{"version":1,"host":"enabled","state":{"status":"blocked"}}'
            with self.assertRaises(ValueError):
                endpoint("binary", None)
            self.assertEqual(run.call_args.kwargs["env"], native)
            local_source(None, None)()
            self.assertEqual(start.call_args.kwargs["env"], run.call_args.kwargs["env"])
            Source("WSL", ("wsl.exe",))()
            self.assertEqual(start.call_args.kwargs["env"], base)
            remote_source(self.url, self.code)()
            self.assertEqual(start.call_args.kwargs["env"], base)

    def test_native_resolution_cannot_fall_back_to_another_profile(self):
        with tempfile.TemporaryDirectory() as temp:
            home = Path(temp).resolve()
            selection = {"status": "candidate", "location": {"path": str(home)}}
            result = {"host": "enabled", "version": 1, "state": selection}
            with patch("desktop_api.subprocess.run") as run:
                run.side_effect = [Mock(stdout=json.dumps(result).encode()),
                                   Mock(stdout=b"http://127.0.0.1:42/#token=" + b"a" * 64 + b"\r\n")]
                self.assertEqual(endpoint("binary", None)[0], 42)
                self.assertEqual(run.call_args_list[0].args[0], ["binary", "platform", "--json"])
                self.assertEqual(run.call_args_list[1].args[0], ["binary", "--home", home, "ui"])
                for bad in ({**result, "host": "unsupported_platform"}, {**result, "state": {"status": "blocked"}}):
                    run.reset_mock()
                    run.side_effect = [Mock(stdout=json.dumps(bad).encode())]
                    with self.assertRaises(ValueError):
                        endpoint("binary", None)
                    run.assert_called_once()

    def test_only_https_or_explicit_forward_no_untrusted_code(self):
        self.assertEqual(address("https://Center.Example:9443/"), ("https", "center.example", 9443))
        self.assertEqual(address("https://[::1]"), ("https", "::1", 443))
        for url in ["http://center.example", "http://localhost:80", "http://127.0.0.1", "https://",
                    "https://bad.example:", "https://user:code@host", "http://127.0.0.1:65536",
                    "http://127.0.0.1:8123#", "https://localhost?code=", "https://host\n.invalid",
                    "https://host:0", "https://host/path", "https://[::1%zone]"]:
            with self.assertRaises(ValueError):
                address(url)
        for grant in ["a" * 64, "ads1_" + "a" * 42, self.code + "\n", ""]:
            with self.assertRaises(ValueError):
                remote_source(self.url, grant)
        with patch("desktop_remote.http.client.HTTPSConnection") as tls:
            response = tls.return_value.getresponse.return_value
            response.status = 302
            self.assertEqual(read("https://example.invalid", self.code), Report("invalid", 0))
            tls.assert_called_once()
            tls.return_value.request.assert_called_once()
            response.read.assert_not_called()
            context = tls.call_args.kwargs["context"]
            self.assertTrue(context.check_hostname)
            self.assertEqual(context.verify_mode, ssl.CERT_REQUIRED)
            response.status = 200
            response.headers = Message()
            response.headers["Content-Type"] = "application/json"
            response.headers["Content-Length"] = str(LIMIT + 1)
            self.assertEqual(read("https://example.invalid", self.code), Report("invalid", 0))
            response.read.assert_not_called()

    def test_isolated_reader_shares_no_grant_in_argv_or_result(self):
        with patch.dict(os.environ, {"HTTP_PROXY": "http://127.0.0.1:1", "WSLENV": "SYNTHETIC"}):
            start = remote_source(self.url, self.code)
            probe = start()
            self.addCleanup(probe.close)
            self.assertNotIn(self.code, " ".join(probe.process.args))
            self.assertNotIn("wsl.exe", " ".join(probe.process.args))
            result = wait(probe)
        self.assertEqual(result.status, "online")
        self.assertEqual((result.scope, result.usage.requests, result.usage.estimated_usd), ("ledger", 3, "0.34"))
        self.assertNotIn(self.code.encode(), probe.raw)
        self.assertLessEqual(len(probe.raw), LIMIT)

    def test_standalone_archive_can_connect_without_a_host(self):
        with tempfile.TemporaryDirectory() as temp:
            directory = Path(temp).resolve()
            command = [sys.executable, "-I", "-B", ROOT / "apps/desktop/package_desktop.py",
                       "--output-dir", directory]
            subprocess.run(command, cwd=temp, capture_output=True, timeout=20, check=True)
            archive, = directory.glob("*.zip")
            expected = hashlib.sha256(archive.read_bytes()).hexdigest()
            self.assertEqual(archive.with_suffix(".zip.sha256").read_text(), f"{expected}  {archive.name}\n")
            subprocess.run(command, cwd=temp, capture_output=True, timeout=20, check=True)
            self.assertEqual(expected, hashlib.sha256(archive.read_bytes()).hexdigest())
            with zipfile.ZipFile(archive) as package:
                package.extractall(temp)
            client = directory / archive.stem
            for line in (client / "SHA256SUMS").read_text().splitlines():
                checksum, name = line.split("  ", 1)
                self.assertEqual(hashlib.sha256((client / name).read_bytes()).hexdigest(), checksum)
            self.assertTrue((client / "Agentdrome.command").is_file())
            self.assertTrue((client / "Agentdrome.pyw").is_file())
            for name in ("desktop_dashboard", "desktop_appkit", "desktop_macos", "desktop_win32", "desktop_windows"):
                self.assertTrue((client / (name + ".py")).is_file())
            self.assertFalse((client / "desktop_share.py").exists())
            guide = (client / "README.zh-CN.md").read_text(encoding="utf-8")
            self.assertNotIn("docs/framework/desktop.md", guide)
            for launch in (r'py -3 -I .\apps\desktop\agentdrome-desktop --home "$env:LOCALAPPDATA\Agentdrome-Lab"',
                           'python3 -I ./apps/desktop/agentdrome-desktop --home "$HOME/Library/Application Support/Agentdrome-Lab"'):
                self.assertIn(launch + " --share 8765 --minutes 60", guide)
            help_text = subprocess.run([sys.executable, "-I", "-B", "-X", "utf8", client / "agentdrome_taskbar.py", "--help"],
                                       cwd=temp, capture_output=True, timeout=10, check=True).stdout
            self.assertIn(b"--server", help_text)
            self.assertNotIn(b"--share", help_text)
            result = subprocess.run([
                sys.executable, "-I", "-B", client / "agentdrome_taskbar.py", "--once",
                "--server", self.url, "--code-stdin",
            ], input=(self.code + "\n").encode(), cwd=temp, capture_output=True, timeout=20)
            self.assertEqual(result.returncode, 0)
            self.assertEqual(result.stderr, b"")
            self.assertEqual(json.loads(result.stdout)["usage"]["requests"], 3)
            self.assertNotIn(self.code.encode(), result.stdout)


if __name__ == "__main__":
    unittest.main()
