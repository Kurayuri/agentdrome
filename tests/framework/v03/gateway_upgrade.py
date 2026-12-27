"""Prepare a private 0.2.1 home for the gateway-upgrade Chromium rehearsal."""
import json
import os
from pathlib import Path
import re
import sys
from tempfile import TemporaryDirectory

from migration_fixture import R01, registry, release, sha
from support import Host


class Legacy(Host):
    """Use createHost's already isolated HOME and exact future state path."""

    def __init__(self, program):
        self.root = Path.cwd()
        self.home = self.root / "state"
        assert self.root == Path(os.environ["HOME"]) and self.root.name.startswith("agentdrome-browser-")
        assert not self.root.stat().st_mode & 0o077 and not os.path.lexists(self.home)
        self.env = {
            "PATH": "/usr/bin:/bin", "LANG": "C.UTF-8", "HOME": str(self.root), "TMPDIR": str(self.root / "tmp"),
            "AGENTDROME_HOME": str(self.home), "CODEX_HOME": str(self.root / ".codex"),
            "AGENTDROME_CODEX_HOME": str(self.root / ".codex"), "AGENTDROME_AGY_HOME": str(self.root / ".gemini"),
            "AGENTDROME_CODEX_BIN": str(self.root / "mock-codex"), "AGENTDROME_AGY_BIN": str(self.root / "mock-agy"),
        }
        self.command = [str(program), "--home", str(self.home), "--json"]
        self.json("init", "--role", "node", "--name", "Gateway migration")


def prepare(program, options):
    endpoint = options["endpoint"]
    assert re.fullmatch(r"http://127\.0\.0\.1:[1-9]\d{0,4}/v1", endpoint)
    host = Legacy(program)
    account = host.invoke("account.save", {
        "app": "codex", "name": "Offline fixture", "kind": "api_key",
        "api_key": options["credential"], "custody": "local",
    }, apply=True)
    provider = host.invoke("provider.save", {
        "app": "codex", "name": "Offline fixture", "account_id": account["id"],
        "base_url": endpoint, "protocol": "responses", "model": "gateway-demo",
    }, apply=True)
    source = program.with_name("agentdrome-filter-store")
    installed = host.json("plugin", "install", source, "--trust")
    assert not installed["builtin"] and not installed["enabled"]
    host.json("plugin", "enable", "filter-store", "--apply")
    host.json("plugin", "bind", "gateway.filter.request", "filter-store", "--app", "codex", "--apply")
    host.json("proxy", "enable", "codex", "--provider", provider["id"], "--filter", "request=filter-store", "--apply")
    status = host.invoke("proxy.status", app="codex")
    route = status["route"]
    assert status["ready"] and route["adapter"] == {"id": "gateway", "version": "0.2.1", "digest": None}
    pin, = route["filters"]
    assert (pin["id"], pin["stage"], pin["digest"]) == ("filter-store", "request", sha(source))
    assert registry(host)["installed"]["filter-store"] == sha(source)
    return route


if __name__ == "__main__":
    if not __debug__ or sys.platform != "linux" or len(sys.argv) != 2:
        raise SystemExit("Run via apps/web/test/v03/gateway-upgrade.mjs on Linux with assertions enabled")
    with TemporaryDirectory(prefix="old-", dir=Path.cwd()) as private:
        binary, _ = release(Path(sys.argv[1]), Path(private) / "r01", R01)
        print(json.dumps(prepare(binary, json.load(sys.stdin))))
