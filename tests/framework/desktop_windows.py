"""Windows tray tests. No visible icon, real notification, credentials or Tk display."""
import ctypes as c
from pathlib import Path
from queue import SimpleQueue
import sys
from types import SimpleNamespace
import unittest
from unittest.mock import Mock, patch

APP = Path(__file__).resolve().parents[2] / "apps/desktop"
if "--bin" in sys.argv:
    index = sys.argv.index("--bin")
    package = Path(sys.argv[index + 1]).resolve().parent
    del sys.argv[index:index + 2]
    if (package / "web").is_dir():
        APP = package / "apps/desktop"
sys.path.insert(0, str(APP))
from desktop_model import Report
import desktop_win32 as win
import desktop_windows as client


class Mark:
    def get(self, x, y):
        return x, y, 255


class WindowTests(unittest.TestCase):
    def setUp(self):
        self.window = Mock(report=Report("checking", 0), mark=Mark())
        self.root = self.window.root
        self.root.after.return_value = "timer"
        self.shell = Mock()
        self.events = SimpleQueue()

    def tray(self, dashboard=True, notify=False):
        tray = client.Tray(self.window, self.shell, self.events, dashboard, notify)
        self.addCleanup(tray.close)
        return tray

    def test_close_hides_only_after_registration_and_exit_still_terminates(self):
        tray = self.tray()
        self.root.protocol.assert_not_called()
        self.events.put("ready")
        tray._poll()
        self.root.protocol.assert_called_once_with("WM_DELETE_WINDOW", self.root.withdraw)
        self.root.protocol.call_args.args[1]()
        self.window.close.assert_not_called()
        for event in ("reveal", "refresh", "dashboard", "close", "refresh"):
            self.events.put(event)
        tray._poll()
        self.window.reveal.assert_called_once_with()
        self.window.refresh.assert_called_once_with()
        self.window.open_dashboard.assert_called_once_with()
        self.window.close.assert_called_once_with()
        self.shell.close.assert_called_once_with()
        self.root.protocol.assert_called_with("WM_DELETE_WINDOW", self.window.close)
        self.assertTrue(tray.closed)

    def test_loss_of_explorer_recovers_even_when_hidden(self):
        tray = self.tray(dashboard=False)
        self.events.put("ready")
        self.events.put("dashboard")
        self.events.put("lost")
        tray._poll()
        self.window.open_dashboard.assert_not_called()
        self.window.reveal.assert_called_once_with()
        self.root.protocol.assert_called_with("WM_DELETE_WINDOW", self.window.close)
        self.root.after.assert_called_once()
        self.shell.close.assert_called_once_with()
        self.window.close.assert_not_called()

    def test_failed_action_keeps_the_next_quit_click_reachable(self):
        tray = self.tray()
        self.window.open_dashboard.side_effect = OSError("synthetic dashboard failure")
        for action in ("ready", "dashboard", "close"):
            self.events.put(action)
        tray._poll()
        self.window.reveal.assert_called_once_with()
        self.assertEqual(self.root.after.call_count, 2)
        self.root.after.call_args.args[1]()
        self.window.close.assert_called_once_with()
        self.shell.close.assert_called_once_with()
        self.assertIsNone(tray.timer)
        self.assertEqual(self.root.after.call_count, 2)

    def test_destroyed_tk_cannot_block_message_pump_shutdown(self):
        tray = self.tray()
        self.events.put("ready")
        tray._poll()
        self.root.after_cancel.side_effect = RuntimeError("no interpreter")
        self.root.protocol.side_effect = RuntimeError("no window")
        tray.close()
        tray.close()
        self.root.after_cancel.assert_called_once()
        self.assertEqual(self.root.protocol.call_count, 2)
        self.assertIsNone(tray.timer)
        self.assertFalse(tray.ready)
        self.shell.close.assert_called_once_with()

    def test_tk_lost_while_scheduling_the_next_poll_releases_shell(self):
        tray = self.tray()
        self.events.put("ready")
        self.root.after.side_effect = RuntimeError("no interpreter")
        tray._poll()
        self.assertTrue(tray.closed)
        self.shell.close.assert_called_once_with()

    def test_one_generic_notification_per_opted_in_disconnect(self):
        for notify in (False, True):
            with self.subTest(notify=notify):
                tray = self.tray(notify=notify)
                self.events.put("ready")
                tray._poll()
                tray.update(Report("offline", 0))
                tray.update(Report("online", 0))
                tray.update(Report("rate_limited", 0))
                tray.update(Report("rate_limited", 0))
                self.shell.disconnected.assert_not_called()
                self.assertTrue(tray.connected)
                for status in ("online", "partial", "offline", "rate_limited", "timeout", "expired",
                               "partial", "invalid", "offline"):
                    tray.update(Report(status, 0))
                self.assertEqual(self.shell.disconnected.call_count, 2 if notify else 0)
                if notify:
                    self.shell.disconnected.assert_called_with()
                tray.close()
                self.shell.reset_mock()

    def test_unavailable_or_unstartable_api_keeps_normal_window(self):
        with patch.object(client, "sys", SimpleNamespace(platform="win32")), \
                patch.object(win, "ShellIcon") as factory:
            factory.side_effect = OSError()
            self.assertIsNone(client.attach(self.window, native=None, notify=True))
            factory.side_effect = None
            factory.return_value.start.side_effect = RuntimeError()
            self.assertIsNone(client.attach(self.window, native=None, notify=True))
            factory.return_value.close.assert_called_once_with()
            self.root.after_cancel.assert_called_once_with("timer")
            self.root.protocol.assert_not_called()
            self.root.withdraw.assert_not_called()

    def test_native_paths_and_report_never_cross_the_shell_boundary(self):
        with patch.object(client, "sys", SimpleNamespace(platform="win32")), \
                patch.object(win, "ShellIcon") as factory:
            for native in (None, ("fixture-program", "fixture-profile")):
                tray = client.attach(self.window, native=native, notify=False)
                put, dashboard, pixels = factory.call_args.args
                self.assertTrue(callable(put))
                self.assertIs(dashboard, native is not None)
                self.assertEqual(len(pixels), 4096)
                self.assertEqual(pixels[:4], bytes((255, 31, 0, 255)))
                self.assertEqual(pixels[-4:], bytes((255, 0, 31, 255)))
                tray.close()


class NativeApiTests(unittest.TestCase):
    def fixture(self, dashboard=True):
        self.api = api = Mock()
        api.instance.return_value = 101
        api.create.return_value = 102
        api.icon.return_value = 103
        api.menu.return_value = 104
        api.created.return_value = 0xc010
        api.receive.return_value = 0
        api.notify.return_value = 1
        self.events = []
        with patch.object(win, "Api", return_value=api):
            return win.ShellIcon(self.events.append, dashboard, client._pixels(Mark()))

    def test_real_flags_restart_restore_and_teardown(self):
        worker = self.fixture()
        observed = []

        def notify(operation, pointer):
            data = pointer._obj
            observed.append((operation, data.flags, data.version, data.tip, data.info))
            return 1

        def dispatch(*_):
            worker._message(worker.window, worker.taskbar_created, 0, 0)
            worker._message(worker.window, win.DISCONNECTED, 0, 0)
            worker._message(worker.window, win.ICON_MESSAGE, 0, (1 << 16) | win.NIN_KEYSELECT)

        self.api.dispatch.side_effect = dispatch
        self.api.receive.side_effect = [1, 0]
        self.api.notify.side_effect = notify
        worker._run()
        self.assertEqual(self.events, ["ready", "reveal", "lost"])
        self.assertEqual([line[0] for line in observed],
                         [win.NIM_ADD, win.NIM_SETVERSION] * 2 + [win.NIM_MODIFY, win.NIM_DELETE])
        self.assertEqual(observed[1][2], 4)
        self.assertEqual(observed[0][3], "Agentdrome")
        self.assertEqual(observed[-2][4], "连接已中断，请打开摘要检查连接。")
        self.assertEqual(observed[-2][1], win.NIF_INFO | win.NIF_REALTIME)
        self.api.destroy_menu.assert_called_once_with(104)
        self.api.destroy_icon.assert_called_once_with(103)
        self.api.destroy.assert_called_once_with(102)
        self.api.unregister.assert_called_once()

    def test_context_menu_and_enter_on_non_native_source(self):
        worker = self.fixture(dashboard=False)
        worker.window, worker.menu, worker.taskbar_created = 102, 104, 0xc010
        self.assertEqual([label for _, label in worker.entries], ["打开摘要", "刷新", "退出"])
        self.api.track.side_effect = [1, 2, 3, 4, 0]
        for _ in range(5):
            worker._message(102, win.ICON_MESSAGE, 0, (1 << 16) | win.WM_CONTEXTMENU)
        worker._message(102, win.ICON_MESSAGE, 0, (1 << 16) | win.NIN_KEYSELECT)
        worker._message(102, win.ICON_MESSAGE, 0, (2 << 16) | win.NIN_SELECT)
        self.assertEqual(self.events, ["reveal", "refresh", "close", "reveal"])
        self.assertEqual(self.api.notify.call_args.args[0], win.NIM_SETFOCUS)

    def test_failure_before_ready_removes_partially_registered_icon(self):
        worker = self.fixture()
        self.api.notify.side_effect = [1, 0, 1]
        worker._run()
        self.assertEqual(self.events, ["lost"])
        self.assertEqual(self.api.notify.call_args.args[0], win.NIM_DELETE)
        self.api.destroy.assert_called_once_with(102)
        self.api.unregister.assert_called_once()

    @unittest.skipUnless(sys.platform == "win32", "requires user32")
    def test_real_windows_class_icon_menu_and_message_loop_without_explorer(self):
        self.assertEqual(c.sizeof(win.NotifyIconData), 976 if c.sizeof(c.c_void_p) == 8 else 956)
        events = SimpleQueue()
        worker = win.ShellIcon(events.put, True, client._pixels(Mark()))
        # No notification reaches Explorer, including on a logged-in machine.
        worker.api.notify = Mock(return_value=1)
        worker.start()
        try:
            self.assertEqual(events.get(timeout=5), "ready")
            self.assertTrue(worker.api.post(worker.window, win.ICON_MESSAGE, 0,
                                            (1 << 16) | win.NIN_KEYSELECT))
            self.assertEqual(events.get(timeout=5), "reveal")
        finally:
            worker.close()
            worker.thread.join(5)
        self.assertFalse(worker.thread.is_alive())
        self.assertEqual(worker.api.notify.call_args.args[0], win.NIM_DELETE)


if __name__ == "__main__":
    unittest.main()
