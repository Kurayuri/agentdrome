"""Exercise connection changes in an isolated Tk session, with no host or external client."""
import importlib.util
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time
import unittest
from unittest.mock import Mock, patch


class Switch(unittest.TestCase):
    @unittest.skipUnless(importlib.util.find_spec("tkinter") and all(
        shutil.which(name) for name in ("xvfb-run", "Xvfb", "xauth")), "requires Tk and Xvfb")
    def test_cancel_expire_confirm_and_quit_in_the_connection_picker(self):
        with tempfile.TemporaryDirectory() as directory:
            env = {"HOME": directory, "TMPDIR": directory, "PATH": "/usr/bin:/bin",
                   "LANG": "C.UTF-8", "AGENTDROME_TEST_PRIVATE_DESKTOP": directory}
            result = subprocess.run([
                "xvfb-run", "-a", "-s", "-screen 0 1024x768x24 -nolisten tcp",
                sys.executable, "-I", "-B", str(Path(__file__).resolve()), "--private-display", APP, BIN,
            ], cwd=directory, env=env, capture_output=True, text=True, timeout=20)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertNotIn("Traceback", result.stderr)


def session(app, binary):
    if os.environ.get("AGENTDROME_TEST_PRIVATE_DESKTOP") != str(Path.cwd()) or Path.home() != Path.cwd():
        raise SystemExit("Expected a private desktop")
    import tkinter as tk

    sys.path.insert(0, app)
    import agentdrome_taskbar as taskbar
    from desktop_connect import settings
    from desktop_wire import SharedReport

    home = Path.cwd() / "测试 Lab"
    home.mkdir()
    address = "http://127.0.0.1:1234"
    grant = "ads1_" + "C" * 43
    errors, readers, trays = [], [], []

    def probe(*args, **kwargs):
        reader = Mock()
        reader.poll.return_value = None
        readers.append(reader)
        return reader

    class Window(taskbar.Taskbar):
        def __init__(self, *args, **kwargs):
            super().__init__(*args, **kwargs)
            self.tray = Mock()
            trays.append(self.tray)
            self.root.report_callback_exception = self.failed
            self.root.after(60, self.exercise)

        def failed(self, kind, error, traceback):
            errors.append(error.with_traceback(traceback))
            self.close()

        def prompt(self, action):
            def interact():
                dialog, = (child for child in self.root.winfo_children() if isinstance(child, tk.Toplevel))
                assert not dialog.code.get()
                assert dialog.binary.get() == binary and dialog.home.get() == str(home)
                assert dialog.tabs.index("current") == int(not self.shared)
                action(dialog)

            self.root.after(60, interact)
            self.change()

        def exercise(self):
            stage = len(trays)
            assert len(readers) == stage
            if stage == 1:
                def cancel(dialog):
                    self.change()  # Do not stack two pickers.
                    dialog.home.delete(0, "end")
                    dialog.cancel()

                original = self.start
                self.prompt(cancel)
                assert self.start is original and self.probe is readers[0] and not self.closed
                self.tray.close.assert_not_called()
                readers[0].close.assert_not_called()

                def switch(dialog):
                    dialog.tabs.select(0)
                    dialog.url.insert(0, address)
                    dialog.code.insert(0, grant)
                    dialog.ok()

                self.prompt(switch)
                assert self.closed and self.reconnect.shared
            elif stage == 2:
                assert self.shared and self.dashboard.native is None
                now = int(time.time())
                self.show(SharedReport("partial", now, expires=now + 60))

                def escape(dialog):
                    assert dialog.url.get() == address
                    dialog.focus_force()
                    dialog.event_generate("<Escape>")

                self.prompt(escape)
                assert not self.closed and self.probe is readers[1] and self.report.connected

                def expire(dialog):
                    self.root.after_cancel(self.timer)
                    with patch("agentdrome_taskbar.time.time", return_value=now + 61):
                        self.tick()
                    dialog.cancel()

                self.prompt(expire)
                assert self.start is None and self.report.status == "expired" and not self.closed
                self.refresh()
                assert len(readers) == 2

                def restore(dialog):
                    dialog.tabs.select(1)
                    dialog.ok()

                self.prompt(restore)
                assert self.closed and self.reconnect.native == (Path(binary), home)
            else:
                assert stage == 3 and self.dashboard.native == (Path(binary), home)
                self.prompt(lambda _: self.close())  # Tray quit during wait_window.
                assert self.closed and self.reconnect is None
                self.close()
                self.tick()  # A queued callback cannot open another reader or schedule work.
                self.refresh()

    with patch.object(taskbar, "Taskbar", Window), patch("desktop_connect.Probe", side_effect=probe):
        assert taskbar.run(*settings(["--bin", binary, "--home", str(home)])) == 0
    if errors:
        raise errors[0]
    assert len(readers) == len(trays) == 3
    for item in readers + trays:
        item.close.assert_called_once_with()


if __name__ == "__main__":
    if sys.argv[1:2] == ["--private-display"]:
        session(*sys.argv[2:])
    else:
        from support import BIN, ROOT
        APP = BIN.parent / "apps/desktop" if (BIN.parent / "web").is_dir() else ROOT / "apps/desktop"
        unittest.main()
