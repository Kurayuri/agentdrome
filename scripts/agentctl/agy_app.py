"""The Electron application owns its own language server, separate from SSH."""

import json
import os
from pathlib import Path
import re
import struct
from urllib.parse import urlsplit

from . import process, proxy


def executable():
    return (Path.home() / "Application/antigravity/Antigravity-x64/antigravity").resolve()


def targets():
    root = executable().parent
    snapshot = list(process.processes())
    paths = {
        str(root / name)
        for name in ("antigravity", "resources/bin/language_server", "chrome_crashpad_handler")
    }
    members = [p for p in snapshot if p.exe in paths]
    ids = {p.pid for p in members}
    return [p for p in members if p.ppid not in ids], snapshot


def installed_version():
    # Electron's version file identifies the runtime. Read the app's package
    # metadata from the ASAR index without starting Electron or unpacking it.
    try:
        with (executable().parent / "resources/app.asar").open("rb") as archive:
            _, offset, _, length = struct.unpack("<4I", archive.read(16))
            if not 0 < length <= 8 * 1024 * 1024:
                return None
            package = json.loads(archive.read(length))["files"]["package.json"]
            size = int(package["size"])
            if not 0 < size <= 1024 * 1024:
                return None
            archive.seek(8 + offset + int(package["offset"]))
            value = json.loads(archive.read(size))["version"]
            if isinstance(value, str) and re.fullmatch(r"[\w.+-]+", value):
                return value
    except (OSError, KeyError, TypeError, ValueError, struct.error):
        return None


def last_logged_version():
    log = Path(os.environ.get("XDG_CONFIG_HOME") or Path.home() / ".config")
    try:
        with (log / "Antigravity/logs/language_server.log").open("rb") as stream:
            match = re.search(rb"Language server version: ([0-9.]+)", stream.read(8192))
            if match:
                return match[1].decode()
    except OSError:
        pass


def status():
    roots, _ = targets()
    app = next((p for p in roots if p.exe == str(executable())), None)
    return dict(
        product="agy",
        target="app",
        status="running" if app else "helpers-only" if roots else "stopped",
        path=str(executable()),
        pid=app.pid if app else None,
        pids=[p.pid for p in roots],
        proxy=process.proxy(app.pid) if app else None,
        version=installed_version(),
        lastLoggedVersion=last_logged_version(),
    )


def start(args):
    app = executable()
    if not app.is_file() or not os.access(app, os.X_OK):
        raise FileNotFoundError(f"Cannot find an executable Antigravity app at {app}")
    no_proxy = bool(getattr(args, "no_proxy", False))
    env, value = proxy.child_env(args.proxy, disable=no_proxy)
    env["SHELL"] = "/bin/sh"
    cmd = [str(app)]
    if no_proxy:
        cmd.append("--no-proxy-server")
    elif value:
        if urlsplit(value).username is not None:
            raise ValueError("Electron does not support credentials in --proxy-server")
        cmd.append("--proxy-server=" + proxy.endpoint(value).replace("socks5h://", "socks5://"))
    if args.dry_run:
        print(f"Launch {app}")
        return 0
    os.execve(app, [*cmd, *args.app_args], env)


def stop(args):
    if args.all:
        from . import agy_hub

        agy_hub.manage(args)
    roots, snapshot = targets()
    process.stop(roots, snapshot, args.dry_run, label="Antigravity desktop app")
