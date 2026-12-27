"""Windows tray integration. All Tk operations stay on its event thread."""
from contextlib import suppress
from queue import Empty, SimpleQueue
import sys


def _pixels(mark):
    """CreateIcon uses bottom-up BGRA. Reuse the small window's opaque icon."""
    pixels = bytearray()
    for y in reversed(range(32)):
        for x in range(32):
            red, green, blue = mark.get(x, y)
            pixels.extend((blue, green, red, 255))
    return bytes(pixels)


def attach(window, *, native, notify):
    """Keep the normal close behavior until Explorer confirms the tray icon."""
    if sys.platform != "win32":
        return None
    try:
        from desktop_win32 import ShellIcon
        events = SimpleQueue()
        dashboard = native is not None
        shell = ShellIcon(events.put, dashboard, _pixels(window.mark))
        return Tray(window, shell, events, dashboard, notify)
    except (ImportError, AttributeError, OSError, RuntimeError, ValueError, TypeError):
        # A missing API or a desktop without a usable shell is not fatal.
        return None


class Tray:
    def __init__(self, window, shell, events, dashboard, notify):
        self.window, self.shell, self.events = window, shell, events
        self.dashboard, self.notify = dashboard, notify
        self.connected = window.report.connected
        self.closed = self.ready = False
        self.timer = window.root.after(150, self._poll)
        try:
            self.shell.start()
        except Exception:
            self.close()
            raise

    def update(self, report):
        if self.closed or report.status == "rate_limited":
            return
        if self.ready and self.notify and self.connected and not report.connected:
            self.shell.disconnected()
        self.connected = report.connected

    def _poll(self):
        self.timer = None
        if self.closed:
            return
        try:
            self._drain()
        except Exception:
            # A failed action must not strand a hidden window. Keep consuming
            # events, including Quit, without printing local exception details.
            if not self.closed:
                with suppress(Exception):
                    self.window.reveal()
        finally:
            if not self.closed:
                try:
                    self.timer = self.window.root.after(150, self._poll)
                except Exception:
                    # The interpreter may already have gone away.
                    self.close()

    def _drain(self):
        # Bound the work of each Tk callback even during repeated clicks.
        for _ in range(16):
            if self.closed:
                return
            try:
                action = self.events.get_nowait()
            except Empty:
                break
            if action == "ready" and not self.ready:
                self.ready = True
                self.window.root.protocol("WM_DELETE_WINDOW", self.window.root.withdraw)
            elif action == "lost":
                self.close()
                self.window.reveal()
                return
            elif self.ready:
                if action == "reveal":
                    self.window.reveal()
                elif action == "refresh":
                    self.window.refresh()
                elif action == "dashboard" and self.dashboard:
                    self.window.open_dashboard()
                elif action == "close":
                    self.close()
                    self.window.close()
                    return

    def close(self):
        if self.closed:
            return
        self.closed = True
        if self.timer is not None:
            with suppress(Exception):
                self.window.root.after_cancel(self.timer)
            self.timer = None
        if self.ready:
            with suppress(Exception):
                self.window.root.protocol("WM_DELETE_WINDOW", self.window.close)
            self.ready = False
        # A failed Tcl cleanup must never leave the Win32 message pump alive.
        self.shell.close()
