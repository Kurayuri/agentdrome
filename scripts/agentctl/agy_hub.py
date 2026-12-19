"""Control the native, persistent Antigravity SSH workspace on this host."""

from contextlib import contextmanager
import hashlib
import http.client
import json
import os
from pathlib import Path
import platform
import re
import socket
import stat
import struct
import subprocess
import time
import uuid

from . import process, proxy

WORKSPACE = "agy-hub-ssh"
DISCOVERY = "ls_" + hashlib.sha256(WORKSPACE.encode()).hexdigest()[:16] + ".json"
RELEASE = re.compile(r"(\d+\.\d+\.\d+)(?:-([A-Za-z0-9][A-Za-z0-9._-]*))?")
ROOT = Path.home() / ".antigravity-hub-server"
DISC = Path.home() / ".gemini/antigravity/daemon" / DISCOVERY


def architecture():
    name = platform.machine()
    if name == "x86_64":
        return "x64", 62
    if name in ("aarch64", "arm64"):
        return "arm64", 183
    raise RuntimeError(f"Unsupported CPU architecture {name}")


def compatible(path):
    with path.open("rb") as stream:
        head = stream.read(64)
        if len(head) != 64 or head[:7] != b"\x7fELF\x02\x01\x01":
            return False
        kind, machine = struct.unpack_from("<HH", head, 16)
        (offset,) = struct.unpack_from("<Q", head, 32)
        size, count = struct.unpack_from("<HH", head, 54)
        length = os.fstat(stream.fileno()).st_size
        if (
            kind not in (2, 3)
            or machine != architecture()[1]
            or size != 56
            or not 0 < count <= 1024
            or offset + count * size > length
        ):
            return False
        # A partially downloaded ELF can have a valid header but missing segments.
        stream.seek(offset)
        executable = False
        for _ in range(count):
            header = stream.read(size)
            if len(header) != size:
                return False
            segment, flags, start, _, _, filesz, _, _ = struct.unpack("<II6Q", header)
            if segment == 1:
                if start + filesz > length:
                    return False
                executable |= bool(flags & 1 and filesz)
        return executable


def latest():
    arch, _ = architecture()
    releases = {}
    for binary in (ROOT / "bin").glob("*/language_server"):
        name = binary.parent.name
        if not RELEASE.fullmatch(name):
            continue
        if name.endswith("-arm64" if arch == "x64" else "-x64"):
            continue
        if binary.resolve() != (ROOT / "bin").resolve() / name / binary.name:
            continue
        if not binary.is_file() or not os.access(binary, os.X_OK):
            continue
        try:
            if not compatible(binary):
                continue
        except OSError:
            continue
        # GNU version sort puts a '~' prerelease before the corresponding final release.
        version = re.sub(r"-(?:x64|arm64)$", "", name).replace("-", "~", 1)
        releases[version + "\t" + name] = binary
    if not releases:
        return None
    ordered = subprocess.run(
        ["sort", "-V"],
        input="\n".join(releases) + "\n",
        capture_output=True,
        text=True,
        check=True,
        env=dict(os.environ, LC_ALL="C"),
    )
    return releases[ordered.stdout.splitlines()[-1]]


def version(binary):
    return re.sub(r"-(?:x64|arm64)$", "", binary.parent.name)


def log_path(binary):
    return ROOT / "data" / f"ls-{version(binary)}.log"


@contextmanager
def install_lock():
    # Same mkdir/owner protocol as the App's SSH bootstrap. Never break someone else's lock.
    lock = ROOT / "install.lock.d"
    ROOT.mkdir(mode=0o700, parents=True, exist_ok=True)
    current = process.inspect(os.getpid())
    if not current:
        raise RuntimeError("Cannot determine the install lock owner's process start time")
    owner = f"{socket.gethostname()} {current.pid} {current.started}\n"
    deadline = time.monotonic() + 15
    while True:
        try:
            lock.mkdir(mode=0o700)
            break
        except FileExistsError:
            if time.monotonic() >= deadline:
                raise RuntimeError(f"Timed out waiting for the Hub install lock at {lock}")
            time.sleep(0.2)
    record = lock / "pid"
    try:
        record.write_text(owner)
        yield
    finally:
        if record.exists() and record.read_text() == owner:
            record.unlink()
            lock.rmdir()


def matches(proc):
    # An atomic in-place update can leave a running version on its old inode.
    path = Path(proc.exe.removesuffix(" (deleted)"))
    if (
        path.name != "language_server"
        or path.parent.parent != (ROOT / "bin").resolve()
        or not RELEASE.fullmatch(path.parent.name)
    ):
        return False
    try:
        argv = (process.PROC / str(proc.pid) / "cmdline").read_bytes().split(b"\0")
    except FileNotFoundError:
        return False
    argv = [os.fsdecode(s) for s in argv if s]
    # Use the last value of each Go flag, including --name=value syntax.
    flags = {}
    args = iter(argv[1:])
    for arg in args:
        name, sep, value = arg.partition("=")
        if name == "--persistent_mode":
            flags[name] = value if sep else "true"
        elif name in ("--workspace_id", "--app_data_dir", "--subclient_type"):
            flags[name] = value if sep else next(args, None)
    return (
        flags.get("--workspace_id") == WORKSPACE
        and flags.get("--app_data_dir") == "antigravity"
        and flags.get("--subclient_type") == "hub"
        and flags.get("--persistent_mode") == "true"
    )


def read_discovery():
    try:
        st = DISC.lstat()
    except FileNotFoundError:
        return {}
    if not stat.S_ISREG(st.st_mode) or st.st_uid != os.getuid() or st.st_size > 65536:
        raise RuntimeError("The Hub discovery file has an unexpected type or owner")
    data = json.loads(DISC.read_bytes())
    if not isinstance(data, dict) or type(data.get("pid")) is not int or data["pid"] <= 1:
        raise RuntimeError("The Hub discovery file has no valid PID")
    return data


def discover():
    data = read_discovery()
    pid = data.get("pid")
    note = Path(str(DISC) + ".host")
    if pid and note.exists():
        fields = note.read_text().split()
        if len(fields) == 2 and fields[1] == str(pid) and fields[0] != socket.gethostname():
            raise RuntimeError(
                "Another host owns the Hub in this shared home directory. Refusing to take over."
            )
    snapshot = list(process.processes())
    found = [p for p in snapshot if matches(p)]
    if len(found) > 1 or (found and found[0].pid != pid):
        raise RuntimeError(
            "The running SSH Hub does not match the discovery record. Refusing to start or stop a process."
        )
    if not found and pid and (process.PROC / str(pid)).exists():
        raise RuntimeError("Cannot verify the identity of the Hub PID. Refusing to proceed.")
    return (found[0] if found else None), data, snapshot


def request(proc, data, method=None):
    """Only use the local listener owned by this exact server."""
    if not process.same(proc) or not process.owns_loopback(proc.pid, data.get("httpPort")):
        raise RuntimeError("Cannot verify that the Hub owns the local listening port")
    conn = http.client.HTTPConnection("127.0.0.1", data["httpPort"], timeout=5 if method else 2)
    try:
        if method:
            conn.request(
                "POST",
                "/exa.language_server_pb.LanguageServerService/" + method,
                b"{}",
                {
                    "Content-Type": "application/json",
                    "Connect-Protocol-Version": "1",
                    "x-codeium-csrf-token": data["csrfToken"],
                },
            )
        else:
            conn.request("GET", "/healthz")
        result = conn.getresponse()
        if result.status != 200:
            raise RuntimeError(f"Hub HTTP {result.status}")
        return json.loads(result.read()) if method else True
    finally:
        conn.close()


def healthy(proc, data):
    try:
        return request(proc, data)
    except (OSError, RuntimeError, http.client.HTTPException):
        return False


def checks(proc, data):
    auth = request(proc, data, "GetAuthStatus").get("authResult") or {}
    response = request(proc, data, "GetCascadeModelConfigData")
    authenticated = auth.get("hasValidAuth", False) is True
    models = len(response.get("clientModelConfigs") or [])
    info = {
        "authenticated": authenticated,
        "models": models,
    }
    from . import agy_auth

    info.update(agy_auth.hub_summary(proc, data, auth, models))
    return info


def status(check=False):
    binary = latest()
    result = dict(
        product="agy", target="hub", status="stopped", latest=binary.parent.name if binary else None
    )
    proc, data, _ = discover()
    if proc:
        ok = healthy(proc, data)
        result.update(
            status="running" if ok else "unhealthy",
            health=ok,
            pid=proc.pid,
            version=data.get("lsVersion"),
            path=proc.exe,
            proxy=process.proxy(proc.pid),
            log=str(log_path(Path(proc.exe))),
        )
        if ok and check:
            try:
                result.update(checks(proc, data))
            except (OSError, RuntimeError, ValueError, KeyError, http.client.HTTPException) as exc:
                result["message"] = f"Hub sign-in or model check failed ({type(exc).__name__})"
    return result


def child_env(explicit, *, disable=False):
    env, _ = proxy.child_env(explicit, disable=disable)
    runtime, bus = process.desktop_dbus()
    # Match a local desktop session when started manually from SSH. No copying credentials.
    if bus:
        env.update(DBUS_SESSION_BUS_ADDRESS=bus, XDG_RUNTIME_DIR=str(runtime))
        for key in ("SSH_CONNECTION", "SSH_CLIENT", "SSH_TTY"):
            env.pop(key, None)
    for key in (
        "SSH_AUTH_SOCK",
        "SSH_AGENT_PID",
        "DISPLAY",
        "XAUTHORITY",
        "ANTIGRAVITY_CSRF_TOKEN",
        "ANTIGRAVITY_LS_ADDRESS",
    ):
        env.pop(key, None)
    return env


def launch(binary, env):
    log = log_path(binary)
    log.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
    token = str(uuid.uuid4())
    env = dict(
        env,
        ANTIGRAVITY_SERVER_CSRF_TOKEN=token,
        ANTIGRAVITY_VSCODE_HOST="1",
        AGY_REQUIRE_AUTHENTICATED_UI_BOOTSTRAP="1",
        ANTIGRAVITY_ENABLE_CREDENTIAL_IMPORT="1",
    )
    cmd = [
        str(binary),
        "--standalone",
        "--override_ide_name",
        "antigravity",
        "--subclient_type",
        "hub",
        "--override_ide_version",
        version(binary),
        "--override_user_agent_name",
        "antigravity",
        "--https_server_port",
        "0",
        "--app_data_dir",
        "antigravity",
        "--api_server_url",
        "https://generativelanguage.googleapis.com",
        "--cloud_code_endpoint",
        "https://daily-cloudcode-pa.googleapis.com",
        "--enable_sidecars",
        "--persistent_mode",
        "--workspace_id",
        WORKSPACE,
    ]
    fd = os.open(log, os.O_WRONLY | os.O_CREAT | os.O_APPEND | os.O_NOFOLLOW, 0o600)
    with os.fdopen(fd, "ab") as stream:
        child = subprocess.Popen(
            cmd,
            cwd=Path.home(),
            env=env,
            stdin=subprocess.DEVNULL,
            stdout=stream,
            stderr=subprocess.STDOUT,
            start_new_session=True,
            umask=0o077,
        )
    try:
        deadline = time.monotonic() + 25
        while time.monotonic() < deadline and child.poll() is None:
            try:
                data = read_discovery()
            except (FileNotFoundError, json.JSONDecodeError):
                data = {}
            if data.get("pid") == child.pid and data.get("csrfToken") == token:
                proc = process.inspect(child.pid)
                if proc and proc.exe == str(binary.resolve()) and matches(proc) and healthy(proc, data):
                    print(f"SSH Hub {version(binary)} is ready (PID {child.pid}). Log file {log}")
                    return
            time.sleep(0.2)
        raise RuntimeError(f"Hub startup failed or timed out. Check {log}")
    except BaseException:
        if child.poll() is None:
            child.terminate()
            try:
                child.wait(5)
            except subprocess.TimeoutExpired:
                child.kill()
                child.wait()
        raise


def transition(args):
    proc, data, snapshot = discover()
    if args.action == "stop":
        process.stop([proc] if proc else [], snapshot, args.dry_run, label="SSH Hub")
        return 0
    if args.action == "start" and proc:
        if not healthy(proc, data):
            raise RuntimeError(
                "The existing SSH Hub failed its health check. Run agentctl agy hub reload to replace it."
            )
        print(
            f"Reusing SSH Hub (PID {proc.pid}) with its current proxy. Run agentctl agy hub reload to change the version or proxy."
        )
        return 0
    binary = latest()
    if not binary:
        raise RuntimeError("No compatible Hub is installed. Run agentctl agy hub update first.")
    env = child_env(args.proxy, disable=bool(getattr(args, "no_proxy", False)))
    print(f"Selected {binary}", flush=True)
    if proc:
        process.stop([proc], snapshot, args.dry_run, label="SSH Hub")
    if args.dry_run:
        return 0
    if discover()[0]:
        raise RuntimeError("Another SSH Hub started. Cancelling duplicate launch.")
    launch(binary, env)
    return 0


def manage(args):
    if args.dry_run:
        return transition(args)
    with install_lock():
        return transition(args)
