"""Linux process and socket discovery. Signal only pinned, same-user identities."""

from dataclasses import dataclass
import os
from pathlib import Path
import platform
import signal
import time

from .proxy import configured, endpoint

PROC = Path("/proc")


@dataclass(frozen=True)
class Process:
    pid: int
    started: int
    ppid: int
    exe: str

    @property
    def identity(self):
        return self.pid, self.started


def inspect(pid):
    base = PROC / str(pid)
    try:
        # A name may contain spaces and parentheses.
        fields = (base / "stat").read_bytes().rsplit(b") ", 1)[1].split()
        if fields[0] in (b"Z", b"X", b"x"):
            return None
        uid = str(os.getuid()).encode()
        uids = (base / "status").read_bytes().split(b"\nUid:", 1)[1].splitlines()[0].split()
        if uids[:2] != [uid, uid]:
            return None
        try:
            exe = os.readlink(base / "exe")
        except PermissionError:
            # Sandboxed Electron children can still be tracked by parent and
            # start time. Never use an untrusted argv[0] to select a root.
            exe = ""
        return Process(pid, int(fields[19]), int(fields[1]), exe)
    except (OSError, IndexError, ValueError):
        return None


def processes():
    for path in PROC.iterdir():
        if path.name.isdigit():
            try:
                if path.stat().st_uid != os.getuid():
                    continue
            except OSError:
                continue
            proc = inspect(int(path.name))
            if proc:
                yield proc


def environ(pid):
    try:
        entries = (PROC / str(pid) / "environ").read_bytes().split(b"\0")
        return dict(os.fsdecode(x).split("=", 1) for x in entries if b"=" in x)
    except OSError:
        return None


def started_at(proc):
    if proc is None:
        return None
    try:
        ticks = os.sysconf(os.sysconf_names["SC_CLK_TCK"])
        for line in (PROC / "stat").read_text().splitlines():
            if line.startswith("btime "):
                return int(line.split()[1]) + proc.started / ticks
    except (OSError, ValueError, KeyError, IndexError, ZeroDivisionError):
        return None
    return None


def desktop_dbus():
    runtime = Path(f"/run/user/{os.getuid()}")
    bus = runtime / "bus"
    try:
        if bus.is_socket() and bus.stat().st_uid == os.getuid():
            return runtime, f"unix:path={bus}"
    except OSError:
        pass
    return None, None


def proxy(pid):
    env = environ(pid)
    if env is None:
        return "unknown"
    _, value = configured(env)
    return (endpoint(value) or "configured") if value else None


def has_socket(pid, inodes):
    try:
        for fd in (PROC / str(pid) / "fd").iterdir():
            try:
                if os.readlink(fd) in inodes:
                    return True
            except OSError:
                continue
    except OSError:
        pass
    return False


def unix_listener(path):
    try:
        rows = (PROC / "net/unix").read_text(errors="replace").splitlines()
    except OSError:
        return None
    paths = {path, os.path.realpath(path)}
    sockets = set()
    for row in rows:
        fields = row.split(maxsplit=7)
        if len(fields) == 8 and fields[7] in paths and fields[3] == "00010000":
            sockets.add("socket:[" + fields[6] + "]")
    if sockets:
        return next((p.pid for p in processes() if has_socket(p.pid, sockets)), None)


def owns_loopback(pid, port):
    # Do not send a discovery token to an unrelated HTTP listener.
    if type(port) is not int or not 0 < port <= 65535:
        return False
    rows = (PROC / "net/tcp").read_text().splitlines()[1:]
    sockets = {
        f"socket:[{cols[9]}]"
        for row in rows
        if (cols := row.split()) and cols[1] == f"0100007F:{port:04X}" and cols[3] == "0A"
    }
    return bool(sockets) and has_socket(pid, sockets)


def same(proc):
    current = inspect(proc.pid)
    return current and current.identity == proc.identity and current.exe == proc.exe


def tree(roots, snapshot):
    found = {p.pid: p for p in roots}
    while True:
        new = [
            p
            for p in snapshot
            if p.ppid in found and p.pid not in found and p.started >= found[p.ppid].started
        ]
        if not new:
            return list(found.values())
        found.update((p.pid, p) for p in new)


def _pidfd_syscall(number, *args):
    # Some Conda builds omit both wrappers. x86-64 and arm64 use the same
    # Linux syscall numbers. Never fall back to signalling an unpinned PID.
    import ctypes

    if platform.system() != "Linux" or platform.machine() not in ("x86_64", "aarch64", "arm64"):
        raise RuntimeError("This platform needs Python with pidfd support")
    libc = ctypes.CDLL(None, use_errno=True)
    result = libc.syscall(number, *args)
    if result == -1:
        error = ctypes.get_errno()
        raise OSError(error, os.strerror(error))
    return result


def send(proc, sig):
    try:
        fd = os.pidfd_open(proc.pid) if hasattr(os, "pidfd_open") else _pidfd_syscall(434, proc.pid, 0)
        try:
            if same(proc):
                if hasattr(signal, "pidfd_send_signal"):
                    signal.pidfd_send_signal(fd, sig)
                else:
                    _pidfd_syscall(424, fd, int(sig), None, 0)
        finally:
            os.close(fd)
    except ProcessLookupError:
        pass


def stop(roots, snapshot, dry_run, *, label):
    """Let the primary process shut down its children before escalation."""
    targets = tree(roots, snapshot)
    if not targets:
        print(f"{label} is already stopped.")
        return
    action = "Would stop" if dry_run else "Stopping"
    print(f"{action} {label} (PIDs {', '.join(str(p.pid) for p in targets)})", flush=True)
    if dry_run:
        return
    if any(p.pid in (1, os.getpid()) for p in targets):
        raise RuntimeError("Refusing to stop the process tree containing this command")
    for batch, sig, wait in (
        (roots, signal.SIGTERM, 5),
        (targets, signal.SIGTERM, 2),
        (targets, signal.SIGKILL, 2),
    ):
        for proc in batch:
            if same(proc):
                send(proc, sig)
        deadline = time.monotonic() + wait
        while time.monotonic() < deadline:
            if not any(same(p) for p in targets):
                return
            time.sleep(0.1)
    remaining = [p.pid for p in targets if same(p)]
    if remaining:
        raise RuntimeError(f"{label} still has running processes {remaining}")
