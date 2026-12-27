"""Check the shipped desktop on a real temporary hub, offline node and termios console."""
import importlib.util
import json
import os
from pathlib import Path
import pty
import re
import select
import shutil
import signal
import ssl
import subprocess
import sys
import tempfile
import threading
import time
import unittest
from unittest.mock import patch

from support import BIN, ROOT, Host, port, until

APP = BIN.parent / "apps/desktop" if (BIN.parent / "web").is_dir() else ROOT / "apps/desktop"
sys.path.insert(0, str(APP))
from desktop_connect import local_source, remote_source
from desktop_model import Report
from desktop_remote import read
from desktop_share import Bridge
from desktop_wire import SharedReport

HELPER = APP / "agentdrome-desktop"


def collect(host):
    sessions = Path(host.env["CODEX_HOME"]) / "sessions"
    sessions.mkdir(parents=True)
    session = "private-session-" + host.id
    rows = [
        {"type": "session_meta", "payload": {"id": session}},
        {"type": "turn_context", "payload": {"model": "private-model"}},
        {"type": "event_msg", "timestamp": int(time.time()), "payload": {
            "type": "token_count", "info": {
                "model": "private-model", "response_id": "private-response-" + host.id,
                "last_token_usage": {"input_tokens": 21, "cached_input_tokens": 2, "output_tokens": 6},
            }
        }},
    ]
    (sessions / "rollout-private.jsonl").write_text("".join(json.dumps(row) + "\n" for row in rows))
    host.invoke("telemetry.sync", {"quota": False}, app="codex", apply=True)


class Sharing(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.dir = Path(folder.name)
        self.hub = Host(self.dir, "synthetic-hub", "hub")
        self.addCleanup(self.hub.stop)

    @staticmethod
    def command(host, *args):
        return [HELPER, "--bin", BIN, "--home", host.home, "--share", "0", *args]

    def start(self, host, *args):
        master, terminal = pty.openpty()
        self.addCleanup(os.close, master)
        try:
            process = subprocess.Popen(
                self.command(host, *args), cwd=self.dir, env=host.env, stdin=subprocess.DEVNULL,
                stdout=terminal, stderr=subprocess.PIPE)
        finally:
            os.close(terminal)

        def stop():
            if process.poll() is None:
                process.terminate()
                process.wait(10)
            self.assertNotIn(b"ads1_", process.stderr.read())
            process.stderr.close()

        self.addCleanup(stop)
        data = b""
        end = time.monotonic() + 25
        while time.monotonic() < end:
            if not select.select([master], [], [], .5)[0]:
                continue
            try:
                data += os.read(master, 1024)
            except OSError:
                break
            address = re.search(rb"http://127[.]0[.]0[.]1:\d+", data)
            key = re.search(rb"ads1_[A-Za-z0-9_-]{43}", data)
            if address and key:
                return process, address[0].decode(), key[0].decode()
        self.fail("no temporary grant was issued")

    def test_disabled_by_default_requires_terminal_and_valid_scope(self):
        host = self.hub
        host.start()
        for args, code in [([], 1), (["--minutes", "0"], 2), (["--minutes", "1441"], 2),
                           (["--once"], 2), (["--tray"], 2), (["--notify"], 2)]:
            result = subprocess.run(self.command(host, *args), env=host.env, cwd=self.dir,
                                    capture_output=True, timeout=15)
            self.assertEqual(result.returncode, code)
            self.assertNotIn(b"ads1_", result.stdout + result.stderr)
        standalone = Host(self.dir, "single", "standalone")
        self.addCleanup(standalone.stop)
        standalone.start()
        master, terminal = pty.openpty()
        self.addCleanup(os.close, master)
        self.addCleanup(os.close, terminal)
        refused = subprocess.run(self.command(standalone, "--all-nodes"), env=standalone.env,
                                 cwd=self.dir, stdout=terminal, stderr=subprocess.PIPE, timeout=20)
        self.assertEqual(refused.returncode, 1)
        self.assertNotIn(b"ads1_", refused.stderr)

    @unittest.skipUnless(shutil.which("openssl"), "needs openssl for an ephemeral localhost certificate")
    def test_tls_requires_a_trusted_origin_for_the_exact_summary_path(self):
        cert, secret = self.dir / "fixture.pem", self.dir / "fixture.key"
        subprocess.run([
            "openssl", "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "1",
            "-keyout", secret, "-out", cert, "-subj", "/CN=127.0.0.1",
            "-addext", "subjectAltName=IP:127.0.0.1",
        ], cwd=self.dir, env=self.hub.env, timeout=20, check=True, capture_output=True)
        context = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        context.load_cert_chain(cert, secret)
        with Bridge(0, lambda: Report("partial", int(time.time())), 60) as server:
            server.socket = context.wrap_socket(server.socket, server_side=True)
            thread = threading.Thread(target=server.serve, daemon=True)
            thread.start()
            try:
                url = f"https://127.0.0.1:{server.server_address[1]}"
                self.assertEqual(read(url, server.code), Report("invalid", 0))
                with patch.dict(os.environ, {"SSL_CERT_FILE": str(cert), "SSL_CERT_DIR": str(self.dir)}):
                    result = read(url, server.code)
                    self.assertIsInstance(result, SharedReport)
                    self.assertEqual(result.scope, "node")
            finally:
                server.revoke()
                thread.join(5)
                self.assertFalse(thread.is_alive())

    def test_hub_scope_is_explicit_and_private_across_reconnect_and_identity_changes(self):
        hub = self.hub
        worker = Host(self.dir, "synthetic-worker", "node")
        self.addCleanup(worker.stop)
        address = f"127.0.0.1:{port()}"
        hub.pair(worker)
        worker.pair(hub, "wss://" + address)
        collect(hub)
        collect(worker)
        hub.start("--peer-listen", address)
        worker.start()
        until(lambda: hub.invoke("telemetry.summary")["requests"] == 2, "worker delivery")
        worker.stop()
        until(lambda: not hub.online(worker), "worker offline")

        native = local_source(BIN, hub.home)()
        self.addCleanup(native.close)
        native_view = until(native.poll, "direct native viewer")
        self.assertEqual(native_view.status, "online")
        self.assertEqual(native_view.usage.requests, 1)

        local, url, grant = self.start(hub)
        center, service, key = self.start(hub, "--all-nodes", "--minutes", "15")
        self.assertNotEqual(grant, key)
        self.assertEqual(read(service, grant), Report("expired", 0))
        local_view = read(url, grant)
        self.assertEqual(local_view.scope, "node")
        self.assertEqual(local_view.usage, native_view.usage)

        source = remote_source(service, key)
        probe = source()
        self.addCleanup(probe.close)
        summary = until(probe.poll, "standalone viewer")
        self.assertIsInstance(summary, SharedReport)
        self.assertEqual(summary.scope, "ledger")
        self.assertEqual((summary.peers.online, summary.peers.total), (0, 1))
        self.assertEqual(summary.usage.requests, 2)
        expected = hub.invoke("telemetry.summary", {"channel": "sessions",
                              "from": summary.usage.start, "to": summary.usage.end})
        for field in ("requests", "input", "output", "cache_read", "unknown_requests",
                      "recorded_usd", "estimated_usd"):
            self.assertEqual(getattr(summary.usage, field), expected[field])
        for private in (key, grant, "private-", "synthetic-", str(self.dir), hub.id, worker.id,
                        hub.endpoint["web"], hub.endpoint["cli"]):
            self.assertNotIn(private.encode(), probe.raw)
        local.send_signal(signal.SIGINT)
        self.assertEqual(local.wait(10), 0)
        self.assertEqual(read(url, grant), Report("offline", 0))
        self.assertIsNone(hub.process.poll())

        def wait_for_status(status):
            def query():
                result = read(service, key)
                return result if result.status == status else None
            return until(query, "bridge " + status)

        hub.stop()
        self.assertIsNone(wait_for_status("offline").usage)
        hub.start("--peer-listen", address)
        self.assertEqual(wait_for_status("online").usage, summary.usage)
        hub.stop()
        hub.home.rename(self.dir / "old-state")
        new = hub.json("init", "--role", "hub", "--name", "other")
        self.assertNotEqual(new["id"], hub.id)
        hub.start()
        self.assertIsNone(wait_for_status("expired").usage)
        self.assertEqual(center.wait(10), 0)
        self.assertIsNone(hub.process.poll())

    @unittest.skipUnless(importlib.util.find_spec("tkinter") and all(
        shutil.which(name) for name in ("xvfb-run", "Xvfb", "xauth")), "requires Tk and Xvfb")
    def test_source_chooser_bounded_retry_and_expiry_during_an_outage(self):
        env = {"HOME": str(self.dir), "PATH": "/usr/bin:/bin", "TMPDIR": str(self.dir),
               "LANG": "C.UTF-8", "XDG_RUNTIME_DIR": str(self.dir)}
        result = subprocess.run(
            ["xvfb-run", "-a", "-s", "-screen 0 1024x768x24 -nolisten tcp",
             sys.executable, "-I", "-B", "-c", WINDOW, str(APP), str(BIN)],
            env=env, cwd=self.dir, timeout=20, capture_output=True)
        self.assertEqual(result.returncode, 0, result.stderr.decode())


WINDOW = r"""
import sys, tkinter as tk, time
from unittest.mock import Mock, patch
sys.path.insert(0, sys.argv[1])
from agentdrome_taskbar import Taskbar
from desktop_connect import choose
from desktop_model import Jobs, Peers, Report, Usage
from desktop_wire import SharedReport

root = tk.Tk()
root.withdraw()
def select_remote():
    dialog = root.winfo_children()[0]
    assert dialog.code.cget("show")
    dialog.code.insert(0, "a" * 64)
    dialog.ok()
    assert dialog.error.cget("text") and not dialog.result
    dialog.code.delete(0, "end")
    dialog.code.insert(0, "ads1_" + "A" * 43)
    dialog.ok()
root.after(100, select_remote)
source = choose(root, "http://127.0.0.1:1234")
assert source.shared and "--server" in source.args
reader = Mock()
reader.poll.return_value = None
with patch("desktop_connect.Probe", return_value=reader):
    window = Taskbar(root, source, 60, source.label)
root.deiconify()
now = int(time.time())
summary = SharedReport("online", now, Usage(now - 600, now + 85800, 91, 888, 72, 2, 0, 2, 0, "0", "3"),
                       "manual", Jobs(0, 0, 0, now - 12), Peers(2, 3), "ledger", now + 300)
window.show(summary)
root.update_idletasks()
assert "中心全部来源" in window.brand.cget("text")
assert window.brand.winfo_width() < window.badge.winfo_x()
assert "2 / 3" in window.rows["peers"].cget("text")
assert "到期" in window.note.cget("text")

def tick():
    root.after_cancel(window.timer)
    window.tick()

limited = Report("rate_limited", 0)
with (patch("agentdrome_taskbar.random.randrange", return_value=3),
      patch("agentdrome_taskbar.time.monotonic", return_value=1000) as clock,
      patch("desktop_connect.Probe", return_value=reader) as start):
    window.tray = Mock()
    reader.poll.return_value = limited
    tick()
    window.tray.update.assert_called_once_with(limited)
    assert window.retrying and window.next_read == 1005
    assert window.report == summary and "限流" in window.badge.cget("text")
    assert window.button.instate(["disabled"])
    window.refresh()
    start.assert_not_called()
    with patch("agentdrome_taskbar.time.time", return_value=now + 91):
        tick()
        assert window.report.status == "stale"
        assert all(row.cget("text") == "—" for row in window.rows.values())
    clock.return_value = 1005
    tick()
    start.assert_called_once()
    tick()
    assert window.report == limited and not window.retrying and window.next_read == 1065
    window.refresh()
    start.assert_called_once()
    clock.return_value = 1065
    reader.poll.return_value = summary
    tick()
    tick()
    assert start.call_count == 2 and window.report == summary
    assert not window.button.instate(["disabled"])
    reader.poll.return_value = None
    window.refresh()

window.show(Report("offline", 0))
assert all(row.cget("text") == "—" for row in window.rows.values())
with patch("agentdrome_taskbar.time.time", return_value=now + 301):
    root.after_cancel(window.timer)
    window.tick()
reader.close.assert_called_once()
assert window.start is None and window.report.status == "expired"
assert window.button.instate(["disabled"])
root.after(100, lambda: next(c for c in root.winfo_children() if isinstance(c, tk.Toplevel)).cancel())
window.change()
assert window.start is None and not window.closed and window.reconnect is None
window.close()

for cancel in ("close", "change", "expired", "deadline"):
    root = tk.Tk()
    root.withdraw()
    reader = Mock()
    reader.poll.return_value = limited
    with (patch("desktop_connect.Probe", return_value=reader) as start,
          patch("agentdrome_taskbar.random.randrange", return_value=0),
          patch("agentdrome_taskbar.time.monotonic", return_value=1000) as clock):
        window = Taskbar(root, source, 60, source.label)
        window.show(summary)
        tick()
        assert window.retrying and window.next_read == 1002
        if cancel == "change":
            def renew():
                dialog = next(c for c in root.winfo_children() if isinstance(c, tk.Toplevel))
                assert not dialog.code.get()
                dialog.code.insert(0, "ads1_" + "B" * 43)
                dialog.ok()
            root.after(100, renew)
            window.change()
            assert window.closed and window.reconnect.shared
        elif cancel == "close":
            window.close()
        elif cancel == "expired":
            window.show(Report("expired", 0))
        else:
            clock.return_value = 1003
            with patch("agentdrome_taskbar.time.time", return_value=summary.expires):
                tick()
        assert window.start is None and not window.retrying
        clock.return_value = 1004
        window.refresh()
        start.assert_called_once()
        if cancel in ("expired", "deadline"):
            assert window.report.status == "expired"
            window.close()

root = tk.Tk()
root.withdraw()
def select_native():
    dialog = root.winfo_children()[0]
    dialog.tabs.select(1)
    dialog.binary.delete(0, "end")
    dialog.binary.insert(0, sys.argv[2])
    dialog.ok()
root.after(100, select_native)
native = choose(root)
assert not native.shared and "--bin" in native.args
root.destroy()
"""


if __name__ == "__main__":
    unittest.main()
