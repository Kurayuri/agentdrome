"""Disposable hosts, explicit loopback-only HTTP and a minimal inherited environment."""
import json
import os
from pathlib import Path
import socket
import subprocess
import sys
import time
from urllib.error import HTTPError
from urllib.request import ProxyHandler, Request, build_opener

ROOT = Path(__file__).resolve().parents[2]
EXAMPLES = Path(os.getenv("AGENTDROME_TEST_EXAMPLES", ROOT / "examples")).resolve(strict=True)
BIN = ROOT / "target/debug/agentdrome"
if "--bin" in sys.argv:
    index = sys.argv.index("--bin")
    BIN = Path(sys.argv[index + 1]).resolve(strict=True)
    del sys.argv[index:index + 2]


def until(test, reason, seconds=20):
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        value = test()
        if value:
            return value
        time.sleep(.2)
    raise AssertionError("Timed out waiting for " + reason)


def port():
    with socket.socket() as probe:
        probe.bind(("127.0.0.1", 0))
        return probe.getsockname()[1]


def http(base, route, token=None, payload=None, extra=None):
    assert base.startswith("http://127.0.0.1:")
    headers = dict(extra or {})
    if token:
        headers["Authorization"] = "Bearer " + token
    body = None
    if payload is not None:
        headers["Content-Type"] = "application/json"
        body = json.dumps(payload).encode()
    req = Request(base + route, data=body, headers=headers)
    try:
        response = build_opener(ProxyHandler({})).open(req, timeout=20)
    except HTTPError as failure:
        response = failure
    with response:
        return response.status, response.headers, response.read()


class Host:
    def __init__(self, root, name, role):
        self.root = Path(root) / name
        self.root.mkdir(mode=0o700)
        self.home = self.root / "state"
        self.env = {
            "PATH": "/usr/bin:/bin", "LANG": "C.UTF-8", "HOME": str(self.root),
            "AGENTDROME_HOME": str(self.home), "CODEX_HOME": str(self.root / ".codex"),
            "AGENTDROME_CODEX_BIN": str(self.root / "mock-codex"),
            "AGENTDROME_AGY_BIN": str(self.root / "mock-agy"),
            "AGENTDROME_AGY_HOME": str(self.root / ".gemini"),
        }
        if sys.platform == "win32":
            system = Path(os.environ["SystemRoot"])
            for folder in ("Local", "Roaming", "Temp"):
                (self.root / folder).mkdir(mode=0o700)
            self.env.update(
                SystemRoot=str(system), PATH=str(system / "System32"), USERPROFILE=str(self.root),
                LOCALAPPDATA=str(self.root / "Local"), APPDATA=str(self.root / "Roaming"),
                TEMP=str(self.root / "Temp"), TMP=str(self.root / "Temp"),
            )
        self.command = [str(BIN), "--home", str(self.home), "--json"]
        self.process = None
        self.identity = self.json("init", "--role", role, "--name", name)
        self.id = self.identity["id"]

    def run(self, *args, stdin=None, fail=False):
        completed = subprocess.run(
            [*self.command, *args], input=stdin, capture_output=True, encoding="utf-8", cwd=self.root,
            env=self.env, timeout=45, check=False)
        if (completed.returncode == 0) == fail:
            raise AssertionError(f"Unexpected exit {completed.returncode} for {args[0]}: "
                                 + completed.stderr[:300])
        return completed

    def json(self, *args, stdin=None):
        return json.loads(self.run(*args, stdin=stdin).stdout)

    def invoke(self, capability, body=None, *, app=None, apply=False, target=None, fail=False):
        args = ["invoke", capability, "--input", "-"]
        if app:
            args.extend(["--app", app])
        if target:
            args.extend(["--node", target])
        if apply:
            args.append("--apply")
        result = self.run(*args, stdin=json.dumps(body or {}), fail=fail)
        if fail:
            return result.stderr
        data = json.loads(result.stdout)
        if apply and data["status"] != "ok":
            raise AssertionError("Unconfirmed " + capability)
        return data["result"]

    def start(self, *args, web_port=0):
        assert self.process is None
        endpoint = self.home / "endpoint.json"
        previous = endpoint.read_bytes() if endpoint.is_file() else b""
        self.process = subprocess.Popen(
            [*self.command, "serve", "--port", str(web_port), *args], cwd=self.root, env=self.env,
            stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, encoding="utf-8")

        def ready():
            if self.process.poll() is not None:
                raise AssertionError("Service exited: " + self.process.stderr.read()[:300])
            return endpoint.is_file() and endpoint.read_bytes() != previous

        until(ready, "loopback listener")
        self.endpoint = json.loads(endpoint.read_bytes())
        self.base = "http://127.0.0.1:" + str(self.endpoint["port"])
        # The Windows platform tests check native ACLs. POSIX mode bits
        # cannot express those checks on NTFS.
        if sys.platform != "win32":
            assert (endpoint.stat().st_mode & 0o077) == 0
        return self

    def stop(self):
        if self.process is not None:
            process = self.process
            self.process = None
            process.terminate()
            try:
                process.wait(timeout=10)
            except subprocess.TimeoutExpired:
                process.kill()
                process.wait(timeout=5)
                raise
            finally:
                self.output = process.stderr.read()
                process.stderr.close()

    def pair(self, other, address=None):
        public = self.root / ("peer-" + other.id)
        other.json("pair", "export", str(public))
        assert "private" not in public.read_text(encoding="utf-8")
        endpoint = ["--endpoint", address] if address else []
        self.json("pair", "add", str(public), *endpoint)

    def online(self, other):
        return any(n["id"] == other.id and n["online"] for n in self.json("nodes"))

    def quota_plugin(self):
        program = EXAMPLES / "sample-quota/plugin.py"
        self.json("plugin", "install", str(program), "--trust")
        self.json("plugin", "enable", "sample-quota", "--apply")
        self.json("plugin", "bind", "quota.collect", "sample-quota", "--app", "codex",
                  "--instance", "default", "--apply")
