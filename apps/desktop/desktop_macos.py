"""Optional status menu and per-run macOS alerts for the read-only Tk window."""
from contextlib import ExitStack, suppress
import subprocess
import sys
import time

# Only fixed strings cross into the menu or Notification Center. A report
# contains more than its state. Never keep the report or convert it to text.
LABELS = {
    "checking": "读取中", "online": "在线", "partial": "部分缺失",
    "stale": "摘要过期", "expired": "授权失效", "offline": "服务离线",
    "invalid": "摘要无效", "timeout": "读取超时", "unavailable": "暂不可用",
    "rate_limited": "刷新限流",
}
NOTICES = {
    "offline": 'display notification "摘要暂时无法连接，请检查小窗。" with title "Agentdrome"',
    "expired": 'display notification "摘要或授权已过期，请检查小窗。" with title "Agentdrome"',
}


class Notifications:
    """At most one delivery in flight and one alert per issue until recovery."""

    def __init__(self, enabled):
        self.enabled = enabled
        self.alerted = set()
        self.pending = self.process = None

    def update(self, status):
        if not self.enabled or status in ("checking", "rate_limited"):
            return
        if status in ("online", "partial"):
            self.alerted.clear()
            self.pending = None
            return
        issue = "expired" if status in ("expired", "stale") else "offline"
        if issue not in self.alerted:
            self.alerted.add(issue)
            self.pending = issue
            self.poll()

    def poll(self):
        if self.process:
            code = self.process.poll()
            if code is None and time.monotonic() < self.deadline:
                return
            if code != 0:
                self.close()
                return
            self.process = None
        if self.pending and self.enabled:
            script = NOTICES[self.pending]
            self.pending = None
            try:
                self.process = subprocess.Popen(
                    ["/usr/bin/osascript", "-l", "AppleScript", "-e", script],
                    stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                    cwd="/", env={"PATH": "/usr/bin:/bin", "LC_CTYPE": "UTF-8"}, close_fds=True,
                )
                self.deadline = time.monotonic() + 5
            except OSError:
                self.enabled = False

    def close(self):
        self.enabled = False
        self.pending = None
        if self.process:
            if self.process.poll() is None:
                self.process.kill()
            self.process.wait()
            self.process = None


class Status:
    def __init__(self, window, menu, *, dashboard, notify):
        self.window = window
        self.root = window.root
        self.menu = menu
        self.dashboard = dashboard
        self.notifications = Notifications(notify)
        self.closed = self.connected = self.can_refresh = False
        self.timer = None
        self.cleanup = ExitStack()
        self.cleanup.callback(menu.close)
        self.cleanup.callback(self.notifications.close)

    def install(self):
        root = self.root
        # A crowded menu bar can hide even a logically visible status item.
        # Keep Dock reopen and the application's real Quit action available.
        for name, action in (("::tk::mac::ReopenApplication", self.window.reveal),
                             ("::tk::mac::Quit", self.window.close)):
            if root.tk.call("info", "commands", name):
                raise OSError("Aqua event handler already in use")
            root.tk.createcommand(name, action)
            self.cleanup.callback(root.tk.deletecommand, name)
        previous = root.protocol("WM_DELETE_WINDOW")
        dismiss = root.register(self.hide)
        self.cleanup.callback(root.deletecommand, dismiss)
        root.protocol("WM_DELETE_WINDOW", dismiss)
        self.cleanup.callback(root.protocol, "WM_DELETE_WINDOW", previous)
        self.timer = root.after(200, self.tick)
        self.present(self.window.report.status)

    def hide(self):
        try:
            if not self.closed and self.menu.visible():
                self.root.withdraw()
                return
        except OSError:
            pass
        self.window.close()

    def present(self, status):
        self.connected = status in ("online", "partial")
        self.can_refresh = self.window.start is not None
        self.menu.update(LABELS.get(status, "暂不可用"), refresh=self.can_refresh, connected=self.connected)
        self.notifications.update(status)

    def update(self, report):
        if not self.closed:
            try:
                self.present(report.status)
            except OSError:
                self.close()
                self.window.reveal()

    def tick(self):
        self.timer = None
        if self.closed:
            return
        try:
            if not self.menu.visible():
                raise OSError("macOS status item disappeared")
            self.notifications.poll()
            action = self.menu.poll()
        except OSError:
            self.close()
            self.window.reveal()
            return
        if action == "quit":
            self.close()
            self.window.close()
            return
        try:
            if action == "reveal":
                self.window.reveal()
            elif action == "refresh" and self.can_refresh:
                self.window.refresh()
            elif action == "dashboard" and self.dashboard and self.connected:
                self.window.open_dashboard()
        except Exception:
            # Keep the ordinary window accessible if an action fails. Do not
            # let Tk log the exception, which may include a local path.
            if not self.closed:
                with suppress(Exception):
                    self.window.reveal()
        finally:
            if not self.closed:
                try:
                    self.timer = self.root.after(200, self.tick)
                except Exception:
                    self.close()

    def close(self):
        if self.closed:
            return
        self.closed = True
        if self.timer is not None:
            with suppress(Exception):
                self.root.after_cancel(self.timer)
            self.timer = None
        # Even when the Tcl interpreter is already going away, run every
        # cleanup handler, including notification reaping and AppKit release.
        with suppress(Exception):
            self.cleanup.close()


def attach(window, *, native, notify):
    """Leave the ordinary window in charge if this Tk lacks a usable status bar."""
    if sys.platform != "darwin":
        return None
    status = None
    try:
        if window.root.tk.call("tk", "windowingsystem") != "aqua":
            return None
        from desktop_appkit import Menu
        dashboard = native is not None
        menu = Menu(dashboard=dashboard)
        status = Status(window, menu, dashboard=dashboard, notify=notify)
        status.install()
        return status
    except Exception:
        # Missing framework, unsupported selector or a partial Tk installation.
        # No UI failure should prevent reading the ordinary local summary.
        if status:
            status.close()
        return None
