"""Simulated WSL transport. No real distribution, desktop, credentials or user HOME."""
from dataclasses import asdict, replace
import importlib.util
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time
import unittest
from unittest.mock import patch

from support import BIN, ROOT, Host, until

APP = BIN.parent / "apps/desktop" if (BIN.parent / "web").is_dir() else ROOT / "apps/desktop"
sys.path.insert(0, str(APP))
from desktop_model import Jobs, Peers, Report, Usage
from desktop_wsl import LIMIT, MAX_AGE, Probe, command, decode, fresh

NOW = 1_800_000_000
REPORT = Report("online", NOW, Usage(NOW - 3600, NOW + 82800, 31, 22, 3, 1, 0, 2, 1, "1.5", "0"),
                "both", Jobs(1, 0, 0, NOW - 19), Peers(1, 2))


def encode(report):
    return json.dumps(asdict(report)).encode() + b"\n"


class Taskbar(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.home = Path(temporary.name)
        self.wsl = self.home / "wsl.exe"
        fake = patch("desktop_wsl.system_wsl", return_value=self.wsl)
        fake.start()
        self.addCleanup(fake.stop)

    def script(self, body):
        self.wsl.write_text("#!/usr/bin/python3 -I\n" + body)
        self.wsl.chmod(0o700)

    def test_fixed_exec_and_explicit_distribution(self):
        argv = command("Local Test", "/opt/Agentdrome Release/", "/home/Test User/state")
        self.assertEqual(argv, (str(self.wsl), "--distribution", "Local Test", "--exec",
                                "/opt/Agentdrome Release/apps/desktop/agentdrome-desktop", "--once",
                                "--bin", "/opt/Agentdrome Release/agentdrome", "--home", "/home/Test User/state"))
        for bad in ("", "-e", "Ubuntu;date", "user@host", "../other", "Ubuntu\n"):
            with self.assertRaises(ValueError):
                command(bad, "/opt/distro")
        for bad in ("", "relative", "/", "/a/../b", "//share/release", "https://remote.invalid",
                    "C:/distro", "/bad\0dir", "/bad\ndir", '/bad"dir', r"/a\b"):
            with self.assertRaises(ValueError):
                command("Ubuntu", bad)
            with self.assertRaises(ValueError):
                command("Ubuntu", "/opt/release", bad)
        result = subprocess.run([sys.executable, "-I", APP / "agentdrome_taskbar.py",
                                 "--distribution", "Ubuntu", "--release", "/opt/distro"],
                                capture_output=True, cwd=self.home, env={"HOME": str(self.home)})
        self.assertEqual(result.returncode, 2)
        self.assertIn(b"Windows", result.stderr)

    def test_strict_projection_and_expiry_including_the_linux_day_boundary(self):
        self.assertEqual(decode(encode(REPORT), 0, NOW), REPORT)
        grouped = replace(REPORT, usage=replace(REPORT.usage, prompt_model_groups=3))
        self.assertEqual(decode(encode(grouped), 0, NOW), grouped)
        partial = replace(REPORT, usage=None, status="partial")
        self.assertEqual(decode(encode(partial), 0, NOW), partial)
        for status in ("offline", "expired", "invalid"):
            self.assertEqual(decode(encode(Report(status, NOW)), 1, NOW), Report(status, 0))
        self.assertEqual(decode(encode(REPORT), 1, NOW).status, "invalid")
        self.assertEqual(decode(b"", 2, NOW).status, "unavailable")
        for at in (NOW - 10, NOW + MAX_AGE + 1):
            self.assertEqual(decode(encode(REPORT), 0, at), Report("stale", 0))
        boundary = replace(REPORT, usage=replace(REPORT.usage, start=NOW - 86399, end=NOW + 1))
        self.assertEqual(fresh(boundary, NOW + 1), Report("stale", 0))
        tomorrow = replace(REPORT, usage=replace(REPORT.usage, start=NOW, end=NOW + 86400))
        self.assertEqual(decode(encode(tomorrow), 0, NOW - 1), Report("stale", 0))
        self.assertEqual(decode(encode(tomorrow), 0, NOW), tomorrow)
        legacy = asdict(REPORT)
        legacy["usage"].pop("prompt_model_groups", None)
        self.assertEqual(decode(json.dumps(legacy).encode(), 0, NOW), REPORT)
        for key, value in (("unknown_requests", 32), ("recorded_usd", "private"),
                           ("unknown_token_requests", 3), ("prompt_model_groups", 32),
                           ("prompt_model_groups", True), ("unknown_requests", 31)):
            changed = {**legacy, "usage": {**legacy["usage"], key: value}}
            self.assertEqual(decode(json.dumps(changed).encode(), 0, NOW), Report("invalid", 0))
        for row in (replace(REPORT, schedule="private"), replace(REPORT, status="expired"),
                    replace(REPORT, jobs=Jobs(False, 0, 0, None)), replace(REPORT, peers=Peers(5, 1))):
            self.assertEqual(decode(encode(row), 0, NOW), Report("invalid", 0))
        raw = encode(REPORT)
        for malformed in (raw + raw, raw.replace(b"{", b'{"status":"online",', 1),
                          raw.replace(b"{", b'{"extra":"private",', 1), b"\xff", b"{}", b"[]",
                          b" " * LIMIT + raw):
            self.assertEqual(decode(malformed, 0, NOW), Report("invalid", 0))

    def test_limits_and_timeout_end_only_our_reader(self):
        argv = command("Local", "/opt/distro")
        self.script("import sys\nprint('x' * 90000)\n")
        probe = Probe(argv)
        self.assertEqual(until(probe.poll, "bounded output"), Report("invalid", 0))
        self.assertEqual(len(probe.raw), LIMIT + 1)
        self.script("import time\ntime.sleep(20)\n")
        probe = Probe(argv)
        probe.deadline = time.monotonic()
        self.assertEqual(probe.poll(), Report("timeout", 0))
        probe.reader.join(3)
        self.assertFalse(probe.reader.is_alive())
        self.assertIsNotNone(probe.process.poll())

    def test_only_the_fixed_linux_helper_reads_a_real_disposable_host(self):
        host = Host(self.home, "private-node", "standalone")
        self.addCleanup(host.stop)
        package = self.home / "Linux Package"
        desktop = package / "apps/desktop"
        desktop.mkdir(parents=True)
        (desktop / "agentdrome-desktop").symlink_to(APP / "agentdrome-desktop")
        (package / "agentdrome").symlink_to(BIN)
        self.script("""import os, sys
assert sys.argv[1:4] == ["--distribution", "Local Test", "--exec"]
assert not any(k in os.environ for k in ("WSLENV", "AGENTDROME_HOME", "TEST_SECRET", "HTTP_PROXY"))
os.execve(sys.argv[4], sys.argv[4:], {"HOME":os.getcwd(),"LANG":"C.UTF-8","PATH":"/usr/bin:/bin"})
""")
        argv = command("Local Test", str(package), str(host.home))
        host.start()
        with patch.dict(os.environ, {"WSLENV":"TEST_SECRET", "AGENTDROME_HOME":"private",
                                     "TEST_SECRET":"private", "HTTP_PROXY":"http://127.0.0.1:1"}):
            probe = Probe(argv)
            view = until(probe.poll, "WSL helper")
        self.assertEqual(view.status, "online")
        self.assertEqual(view.usage.requests, 0)
        self.assertEqual(view.schedule, "manual")
        for value in ("private", str(host.home), host.endpoint["web"], host.id):
            self.assertNotIn(value.encode(), probe.raw)
        self.assertIsNone(host.process.poll())
        host.stop()
        self.assertEqual(until(Probe(argv).poll, "offline helper"), Report("offline", 0))
        host.start()
        recovered = until(Probe(argv).poll, "reconnected helper")
        self.assertEqual(recovered.status, "online")
        self.assertEqual(recovered.usage.requests, 0)
        self.assertIsNone(host.process.poll())

    @unittest.skipUnless(importlib.util.find_spec("tkinter") and all(
        shutil.which(name) for name in ("xvfb-run", "Xvfb", "xauth")), "requires Tk and Xvfb")
    def test_titles_and_window_clear_stale_values_on_a_private_display(self):
        env = {"HOME": str(self.home), "PATH": "/usr/bin:/bin", "TMPDIR": str(self.home),
               "LANG": "C.UTF-8", "XDG_RUNTIME_DIR": str(self.home)}
        result = subprocess.run(
            ["xvfb-run", "-a", "-s", "-screen 0 1024x768x24 -nolisten tcp",
             sys.executable, "-I", "-B", "-c", WINDOW, str(APP)],
            env=env, cwd=self.home, timeout=15, capture_output=True)
        self.assertEqual(result.returncode, 0, result.stderr.decode())


WINDOW = r"""
import sys, tkinter as tk, time
from dataclasses import replace
from unittest.mock import Mock
sys.path.insert(0, sys.argv[1])
from agentdrome_taskbar import STATES, Taskbar
from desktop_model import Jobs, Report, Usage, local_day
root = tk.Tk()
reader = Mock()
reader.poll.return_value = None
start = Mock(return_value=reader)
window = Taskbar(root, start, 60)
window.refresh()
start.assert_called_once()
now = int(time.time())
valid = Report("online", now, Usage(*local_day(now), 1234, 55, 12, 0, 0, 0, 0, "5", "2"),
               "both", Jobs(1, 0, 0, now - 1))
window.show(replace(valid, status="partial", peers=None))
root.update_idletasks()
assert window.brand.winfo_width() < window.badge.winfo_x()
assert "部分缺失" in root.title()
window.show(replace(valid, usage=replace(valid.usage, prompt_model_groups=3)))
root.update_idletasks()
assert "今日计量 1,234 条" in root.title() and "请求" not in root.title()
assert "3 条 Grok Build 汇总" in window.groups.cget("text")
assert window.groups.winfo_ismapped()
for state in ("offline", "expired", "invalid", "timeout", "stale", "unavailable"):
    window.show(valid)
    root.update_idletasks()
    assert not window.groups.winfo_ismapped()
    assert "1,234" in root.title() and "采集异常" in root.title()
    assert "67" in window.rows["tokens"].cget("text")
    assert window.brand.winfo_width() < window.badge.winfo_x() and root.winfo_reqheight() < 600
    if state == "stale":
        window.show(Report("online", now - 300, valid.usage, valid.schedule, valid.jobs))
        root.after_cancel(window.timer)
        window.tick()
    else:
        window.show(Report(state, 0))
    assert "1,234" not in root.title() and STATES[state][0] in root.title()
    assert all(v.cget("text") == "—" for v in window.rows.values())
window.close()
reader.close.assert_called_once()
"""

if __name__ == "__main__":
    unittest.main()
