"""Only open the local dashboard after a fresh, successful node query."""
import os
import subprocess
import sys
from threading import Event, Thread

from desktop_api import refresh
from desktop_wire import reader_environment


def launch(url):
    # The URL is produced by View.address from a checked port. Never call
    # 'agentdrome ui' here: its one-use console link is not a desktop shortcut.
    if sys.platform == "win32":
        os.startfile(url)
    elif sys.platform == "darwin":
        subprocess.run(["/usr/bin/open", url], stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                       stderr=subprocess.DEVNULL, env=reader_environment(native=True), timeout=8, check=True)
    else:
        raise OSError("System browser is not available")


class Dashboard:
    """Coalesce clicks and discard pending requests on exit or source change."""
    def __init__(self, native):
        self.native = native
        self.closed = Event()
        self.failed = Event()
        self.task = None

    def open(self):
        if self.native is None or self.closed.is_set() or (self.task and self.task.is_alive()):
            return
        self.failed.clear()
        self.task = Thread(target=self._open, daemon=True)
        self.task.start()

    def _open(self):
        try:
            url = refresh(*self.native).address("usage")
            if not self.closed.is_set():
                launch(url)
        except (OSError, ValueError, subprocess.SubprocessError):
            self.failed.set()

    def close(self):
        self.closed.set()
