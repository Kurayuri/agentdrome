"""Read one bounded, typed report from the selected local WSL distribution."""
import json
import os
from pathlib import Path, PurePosixPath
import re
import subprocess
import threading
import time

from desktop_labels import SCHEDULE
from desktop_model import Jobs, Peers, Report, Usage, count, money, require

LIMIT = 4096
TIMEOUT = 20
MAX_AGE = 90


def system_wsl():
    # Never resolve wsl.exe via PATH, a working directory or a user option.
    import ctypes
    directory = ctypes.create_unicode_buffer(32768)
    size = ctypes.windll.kernel32.GetSystemDirectoryW(directory, len(directory))
    if not 0 < size < len(directory):
        raise OSError()
    return Path(directory.value) / "wsl.exe"


def linux_path(value):
    path = PurePosixPath(value)
    require(path.root == "/" and ".." not in path.parts and len(path.parts) > 1
            and len(value) <= 2048 and value.isprintable()
            and not any(c in value for c in '\\"'))
    return str(path)


def command(distribution, release, home=None):
    require(re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9_. -]{0,127}", distribution)
            and not distribution.endswith(" "))
    root = linux_path(release)
    extra = ("--home", linux_path(home)) if home is not None else ()
    return (str(system_wsl()), "--distribution", distribution, "--exec",
            root + "/apps/desktop/agentdrome-desktop", "--once", "--bin", root + "/agentdrome", *extra)


def unique(items):
    result = dict(items)
    require(len(result) == len(items))
    return result


def fresh(report, now):
    if report.connected and (not -5 <= now - report.checked_at <= MAX_AGE
                             or report.usage and now >= report.usage.end):
        return Report("stale", 0)
    return report


def decode(raw, code, now):
    """No free text, extra fields, non-finite values or stderr reach the view."""
    if not raw and code:
        return Report("unavailable", 0)
    try:
        require(0 < len(raw) <= LIMIT and len(raw.splitlines()) == 1)
        data = json.loads(raw.decode("utf-8"), object_pairs_hook=unique)
        require(isinstance(data, dict) and data.keys() == Report.__dataclass_fields__.keys())
        status, checked = data["status"], count(data["checked_at"])
        fields = data["usage"], data["schedule"], data["jobs"], data["peers"]
        if status in ("offline", "expired", "invalid"):
            require(code == 1 and all(v is None for v in fields))
            return Report(status, 0)
        require(code == 0 and status == ("partial" if None in fields else "online"))
        usage, schedule, jobs, peers = fields
        require(schedule in SCHEDULE)
        if usage is not None:
            usage = Usage(**usage)
            require(count(usage.start) <= checked < count(usage.end)
                    and 20 * 3600 <= usage.end - usage.start <= 28 * 3600)
            for n in (usage.requests, usage.input, usage.output, usage.cache_read, usage.cache_write):
                count(n)
            require(count(usage.unknown_requests) <= usage.requests)
            if usage.unknown_token_requests is not None:
                require(count(usage.unknown_token_requests) <= usage.requests)
            money(usage.recorded_usd)
            money(usage.estimated_usd)
        if jobs is not None:
            jobs = Jobs(**jobs)
            for n in (jobs.failed, jobs.running, jobs.uncertain):
                count(n)
            if jobs.last_success is not None:
                require(count(jobs.last_success) <= now + 5)
        if peers is not None:
            peers = Peers(**peers)
            require(count(peers.online) <= count(peers.total))
        return fresh(Report(status, checked, usage, schedule, jobs, peers), now)
    except (ValueError, TypeError, LookupError, RecursionError, OverflowError):
        return Report("invalid", 0)


class Probe:
    """The UI only polls. The reader drains at most one small report."""
    def __init__(self, argv):
        self.deadline = time.monotonic() + TIMEOUT
        # In particular, do not forward WSLENV or caller-supplied tokens.
        env = {key: os.environ[key] for key in ("SystemRoot", "USERPROFILE", "LOCALAPPDATA",
                                               "TEMP", "TMP") if key in os.environ}
        self.process = subprocess.Popen(
            argv, cwd=Path(argv[0]).parent, env=env, shell=False,
            creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0),
            stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
        self.raw = b""
        self.reader = threading.Thread(target=self._read, daemon=True)
        self.reader.start()

    def _read(self):
        try:
            with self.process.stdout as stream:
                self.raw = stream.read(LIMIT + 1)
        except OSError:
            pass
        if len(self.raw) > LIMIT:
            self.close()
        self.process.wait()

    def close(self):
        if self.process.poll() is None:
            try:
                self.process.kill()  # Only our one-shot reader, never the WSL distribution.
            except OSError:
                pass

    def poll(self):
        if time.monotonic() >= self.deadline:
            self.close()
            return Report("timeout", 0)
        if self.reader.is_alive():
            return None
        return decode(self.raw, self.process.returncode, int(time.time()))
