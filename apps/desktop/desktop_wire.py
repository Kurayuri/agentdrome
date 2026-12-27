"""Fixed, bounded wire contract shared by local, delegated and WSL readers."""
from dataclasses import asdict, dataclass
import json
import os
from pathlib import Path
import subprocess
import threading
import time

from desktop_labels import SCHEDULE
from desktop_model import Jobs, Peers, Report, Usage, count, require

LIMIT = 4096
TIMEOUT = 20
MAX_AGE = 90
MAX_GRANT = 24 * 3600
MIN_PERIOD = 2


@dataclass(frozen=True)
class SharedReport(Report):
    scope: str = "node"
    expires: int = 0


def encode(report):
    data = asdict(report)
    if report.usage and not report.usage.prompt_model_groups:
        del data["usage"]["prompt_model_groups"]
    raw = json.dumps(data, separators=(",", ":"), allow_nan=False).encode("ascii")
    require(len(raw) < LIMIT)
    return raw


def unique(items):
    result = dict(items)
    require(len(result) == len(items))
    return result


def fresh(report, now):
    if isinstance(report, SharedReport) and report.expires <= now:
        return Report("expired", 0)
    if report.connected and (not -5 <= now - report.checked_at <= MAX_AGE
                             or report.usage and not report.usage.contains(now)):
        return Report("stale", 0)
    return report


def decode(raw, code, now, *, shared=False):
    """No free text, extra fields, non-finite values or stderr reach the view."""
    if not raw and code:
        return Report("unavailable", 0)
    try:
        require(0 < len(raw) <= LIMIT and len(raw.splitlines()) == 1)
        data = json.loads(raw.decode("utf-8"), object_pairs_hook=unique)
        require(isinstance(data, dict))
        status, checked = data["status"], count(data["checked_at"])
        fields = data["usage"], data["schedule"], data["jobs"], data["peers"]
        if status in ("offline", "expired", "invalid", "stale", "timeout", "unavailable", "rate_limited"):
            # Only our shared one-shot reader may translate HTTP 429 into this
            # state. Never schedule retries at the request of an HTTP 200 body.
            if status == "rate_limited":
                require(shared and code == 1 and checked == 0)
            require(data.keys() == Report.__dataclass_fields__.keys())
            require(code in (1, None) and all(v is None for v in fields))
            return Report(status, 0)
        kind = SharedReport if shared else Report
        require(data.keys() == kind.__dataclass_fields__.keys())
        require(code in (0, None) and status == ("partial" if None in fields else "online"))
        usage, schedule, jobs, peers = fields
        require(schedule in SCHEDULE)
        if usage is not None:
            usage = Usage(**usage)
            require(count(usage.start) <= checked < count(usage.end)
                    and 20 * 3600 <= usage.end - usage.start <= 28 * 3600)
        if jobs is not None:
            jobs = Jobs(**jobs)
            for n in (jobs.failed, jobs.running, jobs.uncertain):
                count(n)
            if jobs.last_success is not None:
                require(count(jobs.last_success) <= now + 5)
        if peers is not None:
            peers = Peers(**peers)
            require(count(peers.online) <= count(peers.total))
        if shared:
            require(data["scope"] in ("node", "ledger") and checked < count(data["expires"]) <= checked + MAX_GRANT)
            return fresh(SharedReport(status, checked, usage, schedule, jobs, peers,
                                      data["scope"], data["expires"]), now)
        return fresh(Report(status, checked, usage, schedule, jobs, peers), now)
    except (ValueError, TypeError, LookupError, RecursionError, OverflowError):
        return Report("invalid", 0)


def reader_environment(*, native):
    # Only native readers must see the same legacy locations as the host.
    # Never pass WSLENV, caller-supplied tokens or proxy settings.
    keys = ("SystemRoot", "USERPROFILE", "LOCALAPPDATA", "TEMP", "TMP")
    if native:
        keys += ("HOME", "XDG_STATE_HOME")
    env = {key: os.environ[key] for key in keys if key in os.environ}
    if os.name != "nt":
        env.update(PATH="/usr/bin:/bin", LANG="C.UTF-8")
    return env


class Probe:
    """The UI only polls. The reader drains at most one small report."""
    def __init__(self, argv, *, code=None, native=False):
        self.deadline = time.monotonic() + TIMEOUT
        self.shared = code is not None
        env = reader_environment(native=native and not self.shared)
        self.process = subprocess.Popen(
            argv, cwd=Path(argv[0]).parent, env=env, shell=False,
            creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0),
            stdin=subprocess.PIPE if self.shared else subprocess.DEVNULL,
            stdout=subprocess.PIPE, stderr=subprocess.DEVNULL)
        if self.shared:
            try:
                with self.process.stdin as stream:
                    stream.write(code.encode("ascii") + b"\n")
            except OSError:
                self.close()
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
                self.process.kill()  # Only our one-shot reader.
            except OSError:
                pass

    def poll(self):
        if time.monotonic() >= self.deadline:
            self.close()
            return Report("timeout", 0)
        if self.reader.is_alive():
            return None
        return decode(self.raw, self.process.returncode, int(time.time()), shared=self.shared)
