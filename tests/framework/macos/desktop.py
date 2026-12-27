"""Aqua status items and notifications, without opening a GUI or sending any messages."""
from itertools import count
from pathlib import Path
import subprocess
import sys
from types import SimpleNamespace
import unittest
from unittest.mock import MagicMock, Mock, call, patch

sys.path.insert(0, str(Path(__file__).resolve().parents[3] / "apps/desktop"))
import desktop_appkit as appkit
import desktop_macos as desktop
from desktop_model import Report

REOPEN, QUIT = "::tk::mac::ReopenApplication", "::tk::mac::Quit"
PRIVATE = "private-synthetic-marker"


class Tk:
    system = "aqua"
    dismiss = "ordinary-close"

    def __init__(self):
        self.tk = self
        self.commands = {}
        self.timers = {}
        self.next_id = count()
        self.withdraw = Mock()

    def call(self, *args):
        if args == ("tk", "windowingsystem"):
            return self.system
        assert args[:2] == ("info", "commands")
        return args[2] if args[2] in self.commands else ""

    def createcommand(self, name, callback):
        assert name not in self.commands
        self.commands[name] = callback

    def deletecommand(self, name):
        del self.commands[name]

    def register(self, callback):
        self.createcommand("dismiss", callback)
        return "dismiss"

    def protocol(self, name, value=None):
        assert name == "WM_DELETE_WINDOW"
        if value is None:
            return self.dismiss
        self.dismiss = value

    def after(self, delay, callback):
        assert delay > 0
        token = next(self.next_id)
        self.timers[token] = callback
        return token

    def after_cancel(self, token):
        del self.timers[token]

    def advance(self):
        assert len(self.timers) == 1
        self.timers.popitem()[1]()


class Adapter(unittest.TestCase):
    def setUp(self):
        self.root = Tk()
        self.window = Mock(root=self.root, report=Report("checking", 0), start=PRIVATE)
        self.platform = self.mock(desktop, "sys")
        self.platform.platform = "darwin"
        self.create = self.mock(appkit, "Menu")
        self.menu = self.create.return_value
        self.menu.visible.return_value = True
        self.menu.poll.return_value = None
        self.spawn = self.mock(subprocess, "Popen")
        self.spawn.return_value.poll.return_value = 0

    def mock(self, owner, name):
        change = patch.object(owner, name)
        self.addCleanup(change.stop)
        return change.start()

    def attach(self, local=False, notify=False):
        status = desktop.attach(self.window, native=(PRIVATE, PRIVATE) if local else None, notify=notify)
        self.assertIsNotNone(status)
        self.addCleanup(status.close)
        self.window.close.side_effect = status.close
        return status

    def click(self, action):
        self.menu.poll.return_value = action
        self.root.advance()

    def empty(self):
        self.assertEqual(self.root.dismiss, "ordinary-close")
        self.assertFalse(self.root.commands)
        self.assertFalse(self.root.timers)
        self.menu.close.assert_called_once_with()

    def test_load_only_on_aqua_and_leave_existing_window_on_failure(self):
        self.platform.platform = "linux"
        self.assertIsNone(desktop.attach(self.window, native=None, notify=True))
        self.platform.platform = "darwin"
        self.root.system = "x11"
        self.assertIsNone(desktop.attach(self.window, native=None, notify=True))
        self.create.assert_not_called()
        self.root.system = "aqua"
        self.create.side_effect = OSError("unsupported")
        self.assertIsNone(desktop.attach(self.window, native=None, notify=True))
        self.assertEqual(self.root.dismiss, "ordinary-close")
        self.window.close.assert_not_called()
        self.spawn.assert_not_called()

    def test_partial_install_undoes_all_handlers(self):
        self.menu.update.side_effect = OSError()
        self.assertIsNone(desktop.attach(self.window, native=None, notify=True))
        self.empty()
        self.spawn.assert_not_called()

    def test_existing_quit_handler_is_not_replaced(self):
        previous = self.root.commands[QUIT] = Mock()
        self.assertIsNone(desktop.attach(self.window, native=None, notify=False))
        self.assertIs(self.root.commands.pop(QUIT), previous)
        self.empty()

    def test_window_close_hides_dock_reopens_and_quit_releases_the_menu(self):
        status = self.attach()
        self.root.commands[self.root.dismiss]()
        self.root.withdraw.assert_called_once_with()
        self.window.close.assert_not_called()
        self.root.commands[REOPEN]()
        self.window.reveal.assert_called_once_with()
        self.root.commands[QUIT]()
        status.close()
        self.empty()

    def test_menu_activity_goes_through_the_existing_window_and_respects_state(self):
        status = self.attach(local=True)
        self.create.assert_called_once_with(dashboard=True)
        self.click("dashboard")
        self.window.open_dashboard.assert_not_called()
        status.update(Report("partial", 123))
        self.click("dashboard")
        self.window.open_dashboard.assert_called_once_with()
        self.click("refresh")
        self.window.refresh.assert_called_once_with()
        self.click("reveal")
        self.window.reveal.assert_called_once_with()
        status.update(Report("offline", 124))
        self.click("dashboard")
        self.window.open_dashboard.assert_called_once_with()
        self.click("quit")
        self.window.close.assert_called_once_with()
        self.empty()
        self.spawn.assert_not_called()

    def test_failed_action_restores_window_and_keeps_quit_reachable(self):
        status = self.attach(local=True)
        status.update(Report("online", 123))
        self.root.commands[self.root.dismiss]()
        self.window.open_dashboard.side_effect = OSError("synthetic dashboard failure")
        self.click("dashboard")
        self.window.reveal.assert_called_once_with()
        self.click("quit")
        self.window.close.assert_called_once_with()
        self.empty()

    def test_tk_lost_while_scheduling_the_next_poll_releases_menu(self):
        status = self.attach()
        self.root.after = Mock(side_effect=RuntimeError("no interpreter"))
        self.root.advance()
        self.assertTrue(status.closed)
        self.empty()

    def test_remote_has_no_dashboard_or_refresh_after_expiry(self):
        status = self.attach()
        self.create.assert_called_once_with(dashboard=False)
        status.update(Report("online", 123))
        self.click("dashboard")
        self.window.open_dashboard.assert_not_called()
        self.window.start = None
        status.update(Report("expired", 0))
        self.menu.update.assert_called_with("授权失效", refresh=False, connected=False)
        self.click("refresh")
        self.window.refresh.assert_not_called()
        self.spawn.assert_not_called()

    def test_disappearing_item_restores_window_and_ordinary_close(self):
        status = self.attach()
        self.root.commands[self.root.dismiss]()
        self.menu.visible.return_value = False
        self.root.advance()
        self.window.reveal.assert_called_once_with()
        self.empty()
        status.update(Report("online", 123))
        self.menu.update.assert_called_once()

    def test_runtime_failure_releases_menu(self):
        status = self.attach()
        self.menu.update.side_effect = OSError("lost AppKit endpoint")
        status.update(Report("online", 123))
        self.window.reveal.assert_called_once_with()
        self.empty()

    def test_only_generic_alerts_under_a_clean_environment_once_until_recovery(self):
        status = self.attach(local=True, notify=True)
        status.update(Report("online", 0))
        status.update(Report("rate_limited", 0))
        self.spawn.assert_not_called()
        for state in ("offline", "rate_limited", "timeout", "checking", "invalid", "stale", "expired", "partial", "expired"):
            status.update(SimpleNamespace(status=state, usage=PRIVATE, address=PRIVATE))
        self.assertEqual(self.spawn.call_count, 3)
        messages = ["offline", "expired", "expired"]
        for (args, kwargs), alert in zip(self.spawn.call_args_list, messages):
            self.assertEqual(args, (["/usr/bin/osascript", "-l", "AppleScript", "-e", desktop.NOTICES[alert]],))
            for stream in ("stdin", "stdout", "stderr"):
                self.assertEqual(kwargs[stream], subprocess.DEVNULL)
            self.assertEqual(set(kwargs["env"]), {"PATH", "LC_CTYPE"})
            self.assertEqual(kwargs["cwd"], "/")
            self.assertTrue(kwargs["close_fds"])
        self.assertNotIn(PRIVATE, str(self.spawn.mock_calls) + str(self.menu.mock_calls))

    def test_notification_shutdown_reaps_inflight_process_even_if_tk_is_gone(self):
        status = self.attach(notify=True)
        child = self.spawn.return_value
        child.poll.return_value = None
        status.update(Report("offline", 0))
        status.update(Report("expired", 0))
        self.spawn.assert_called_once()
        self.root.after_cancel = Mock(side_effect=RuntimeError("gone"))
        status.close()
        child.kill.assert_called_once_with()
        child.wait.assert_called_once_with()
        self.menu.close.assert_called_once_with()

    def test_timeout_stops_notifications_but_keeps_menu(self):
        status = self.attach(notify=True)
        child = self.spawn.return_value
        child.poll.return_value = None
        with patch.object(desktop.time, "monotonic", side_effect=[0, 6]):
            status.update(Report("offline", 0))
            self.root.advance()
        child.kill.assert_called_once()
        child.wait.assert_called_once()
        status.update(Report("online", 123))
        status.update(Report("expired", 0))
        self.spawn.assert_called_once()
        self.click("refresh")
        self.window.refresh.assert_called_once()

    def test_refused_delivery_never_launches_an_alternative_sender(self):
        status = self.attach(notify=True)
        self.spawn.side_effect = OSError("unavailable")
        status.update(Report("offline", 0))
        status.update(Report("expired", 0))
        self.spawn.assert_called_once()
        self.menu.close.assert_not_called()


class AppKit(unittest.TestCase):
    def setUp(self):
        self.api = MagicMock()
        self.api.get.side_effect = lambda obj, selector: selector
        self.api.make_entry.side_effect = count(1)
        self.api.text.side_effect = lambda label: label
        self.api.selector.side_effect = lambda name: name
        self.api.flag.return_value = True

    def create(self, dashboard):
        with patch.object(appkit, "Cocoa", return_value=self.api), patch.object(appkit, "ID"):
            return appkit.Menu(dashboard=dashboard)

    def test_menu_target_and_selector_are_fixed_and_only_known_senders_dispatch(self):
        menu = self.create(True)
        self.addCleanup(menu.close)
        self.assertEqual(menu.entries, {2: "reveal", 3: "refresh", 4: "dashboard", 5: "quit"})
        actions = [c.args[-2] for c in self.api.make_entry.call_args_list]
        self.assertEqual(actions, [None] + [b"addObject:"] * 4)
        self.api.set.assert_has_calls([call(i, b"setTarget:", menu.events) for i in menu.entries], any_order=True)
        self.api.count.side_effect = [1, 1, 0]
        self.api.at.side_effect = [3, 42]
        self.assertEqual([menu.poll(), menu.poll(), menu.poll()], ["refresh", None, None])
        self.assertEqual(self.api.remove.call_count, 2)
        menu.update("在线", refresh=True, connected=False)
        self.api.toggle.assert_called_with(4, b"setEnabled:", False)
        menu.close()
        menu.close()
        self.assertEqual(self.api.send.call_count, 3)
        self.assertFalse(menu.visible())

    def test_remote_omits_the_dashboard(self):
        menu = self.create(False)
        self.addCleanup(menu.close)
        self.assertNotIn("dashboard", menu.entries.values())
        self.assertNotIn("看板", str(self.api.make_entry.call_args_list))

    def test_invisible_item_is_not_left_installed(self):
        self.api.flag.return_value = False
        with self.assertRaises(OSError):
            self.create(False)
        self.assertEqual(self.api.send.call_count, 3)

    @unittest.skipUnless(sys.platform == "darwin", "macOS frameworks")
    def test_foundation_action_queue_and_appkit_selectors_without_a_gui(self):
        api = appkit.Cocoa()
        with api.pool():
            for name, selector in ((b"NSStatusItem", b"isVisible"), (b"NSStatusItem", b"button"),
                                   (b"NSStatusBar", b"statusItemWithLength:"),
                                   (b"NSMenu", b"addItemWithTitle:action:keyEquivalent:")):
                self.assertTrue(api.responds(api.cls(name), api.selector(selector)))
            events = api.get(api.cls(b"NSMutableOrderedSet"), b"new")
            try:
                sender = api.text("synthetic")
                api.set(events, b"addObject:", sender)
                api.set(events, b"addObject:", sender)
                self.assertEqual(api.count(events, b"count"), 1)
                self.assertEqual(api.at(events, b"objectAtIndex:", 0), sender)
                api.remove(events, b"removeObjectAtIndex:", 0)
                self.assertEqual(api.count(events, b"count"), 0)
            finally:
                api.send(events, b"release")


if __name__ == "__main__":
    unittest.main()
