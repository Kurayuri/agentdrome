"""Launch ChatGPT with a verified local app-server, preferring the bundled CLI."""

import os
from pathlib import Path
import shutil
import subprocess
import sys

from . import proxy
from .codex_daemon import probe


def ensure_daemon(binary, label, env):
    for attempt in range(2):
        result = probe(binary)
        if result.returncode == 0:
            print("Running Unix-socket app-server found:", result.stdout.strip(), file=sys.stderr)
            return True
        if attempt == 0:
            print(f"Starting the local app-server daemon with {label}: {binary}", file=sys.stderr)
            if subprocess.run([binary, "app-server", "daemon", "start"], env=env).returncode:
                return False
    print(
        f"The daemon start command succeeded, but its Unix socket is not usable with {label}.",
        file=sys.stderr,
    )
    return False


def confirm_fallback(binary):
    version = subprocess.run([binary, "--version"], text=True, capture_output=True, check=True)
    print(f"Codex found in PATH: {binary}\nCodex version: {version.stdout.strip()}", file=sys.stderr)
    if not sys.stdin.isatty():
        raise RuntimeError("Cannot confirm PATH Codex without an interactive terminal")
    print(
        "Use this PATH Codex to connect to or start the local app-server daemon? [y/N] ",
        file=sys.stderr,
        end="",
        flush=True,
    )
    if sys.stdin.readline().strip().lower() != "y":
        raise RuntimeError("PATH Codex was not confirmed")


def start(args):
    launcher = shutil.which("chatgpt")
    if not launcher:
        raise FileNotFoundError("chatgpt command not found in PATH")
    root = Path(launcher).resolve().parent
    app = root / "ChatGPT"
    bundled = root / "resources/codex"
    if not app.is_file() or not os.access(app, os.X_OK):
        raise FileNotFoundError(f"ChatGPT executable not found: {app}")
    no_proxy = bool(getattr(args, "no_proxy", False))
    env, _ = proxy.child_env(args.proxy, disable=no_proxy)
    if args.dry_run:
        print(f"Probe/start {bundled}, confirm PATH fallback if needed, launch {app}")
        return 0

    ready = False
    if bundled.is_file() and os.access(bundled, os.X_OK):
        ready = ensure_daemon(bundled, "bundled Codex", env)
    else:
        print(f"Bundled Codex executable not found: {bundled}", file=sys.stderr)
    if not ready:
        path = shutil.which("codex")
        if not path:
            raise FileNotFoundError("codex command not found in PATH")
        binary = Path(path).resolve()
        if binary == bundled.resolve():
            raise RuntimeError("PATH Codex resolves to the same failed bundled executable")
        confirm_fallback(binary)
        if not ensure_daemon(binary, "PATH Codex", env):
            raise RuntimeError("PATH Codex could not make a reusable local daemon available")

    env = dict(env, CODEX_APP_SERVER_USE_LOCAL_DAEMON="1")
    for name in ("CODEX_CLI_PATH", "CODEX_APP_SERVER_FORCE_CLI"):
        env.pop(name, None)
    cmd = [str(app)]
    if no_proxy:
        cmd.append("--no-proxy-server")
    os.execve(app, [*cmd, *args.app_args], env)
