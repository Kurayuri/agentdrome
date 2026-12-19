"""Codex daemon lifecycle and access to the standalone socket client."""

import importlib.util
import json
from pathlib import Path
import shutil
import subprocess
import sys

from . import process, proxy


def socket_api():
    path = Path(__file__).resolve().parents[2] / "codex-sock-cli.py"
    spec = importlib.util.spec_from_file_location("agentctl_codex_socket", path)
    module = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = module
    spec.loader.exec_module(module)
    return module


def probe(binary):
    return subprocess.run(
        [binary, "app-server", "daemon", "version"], capture_output=True, text=True, timeout=15
    )


def status(check=False):
    binary = shutil.which("codex")
    info = dict(product="codex", target="daemon", cliPath=binary, status="unknown")
    if not binary:
        return dict(info, status="unavailable", message="Cannot find codex in PATH")
    result = probe(binary)
    try:
        data = json.loads(result.stdout)
    except ValueError:
        data = {}
    if not isinstance(data, dict) or not data.get("status"):
        return dict(info, message=f"Cannot determine daemon status (exit {result.returncode})")
    info.update({k: data.get(k) for k in ("status", "cliVersion", "socketPath", "managedCodexPath")})
    info["version"] = data.get("appServerVersion")
    if info["status"] == "running" and info["socketPath"]:
        pid = process.unix_listener(info["socketPath"])
        if pid:
            info.update(pid=pid, proxy=process.proxy(pid))
        if check:
            from . import codex_auth

            try:
                info.update(codex_auth.check_daemon(info))
            except (OSError, RuntimeError, ValueError, KeyError) as exc:
                info["message"] = f"Daemon auth check failed ({type(exc).__name__})"
    return info


def manage(args):
    # Preserve both historical sequences, including the remote-control side effect.
    steps = {
        "reload": ("stop", "enable-remote-control", "start"),
        "restart": ("stop", "enable-remote-control", "restart"),
    }.get(args.action, (args.action,))
    env = None
    if args.action != "stop":
        env, _ = proxy.child_env(args.proxy, disable=bool(getattr(args, "no_proxy", False)))
    if len(steps) > 1:
        print(
            "This stops the daemon and enables remote control. Running tasks may be interrupted.",
            file=sys.stderr,
        )
    for step in steps:
        cmd = ["codex", "app-server", "daemon", step]
        print(" ".join(cmd), file=sys.stderr)
        if not args.dry_run:
            subprocess.run(cmd, check=True, env=env)
    return 0
