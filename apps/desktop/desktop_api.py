"""Read-only local console client. No service startup or direct database access."""
from dataclasses import dataclass
import http.client
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import time

from desktop_model import Jobs, Peers, Report, Usage, local_day, require, schedule

SUMMARY = "telemetry.summary"
MAX_BODY = 8 * 1024 * 1024
INVALID = (ValueError, TypeError, LookupError, AttributeError, RecursionError, ArithmeticError)
UNAVAILABLE = (OSError, http.client.HTTPException, subprocess.SubprocessError)


@dataclass(frozen=True)
class View:
    report: Report
    port: int | None = None

    def address(self, page):
        require(self.report.connected and page in ("usage", "settings"))
        require(type(self.port) is int and 1 <= self.port <= 65535)
        return f"http://127.0.0.1:{self.port}/#{page}"


class Expired(Exception):
    pass


def default_binary():
    here = Path(__file__).resolve().parent
    name = "agentdrome.exe" if os.name == "nt" else "agentdrome"
    if here.name != "desktop" or here.parent.name != "apps":
        # A separate desktop ZIP must never look outside its own directory.
        return here / name
    root = here.parent.parent
    packaged = root / name
    if packaged.is_file() or not (root / "apps/agentdrome/Cargo.toml").is_file():
        return packaged
    return root / "target" / "debug" / name


def default_home():
    if directory := os.getenv("AGENTDROME_HOME"):
        return Path(directory).absolute()
    if sys.platform in ("darwin", "win32"):
        # The host alone checks legacy locations and resolves native defaults.
        return None
    state = Path(os.getenv("XDG_STATE_HOME", ""))
    root = state if state.is_absolute() else Path.home() / ".local" / "state"
    return root / "agentdrome"


def endpoint(binary, home):
    env = {key: os.environ[key] for key in ("HOME", "XDG_STATE_HOME", "SystemRoot", "USERPROFILE",
                                            "LOCALAPPDATA", "TEMP", "TMP") if key in os.environ}
    if os.name != "nt":
        env.update(PATH="/usr/bin:/bin", LANG="C.UTF-8")

    def query(*args):
        return subprocess.run(
            [binary, *args], stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
            timeout=5, check=True, env=env, creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0),
        ).stdout

    if home is None:
        platform = json.loads(query("platform", "--json"))
        require(platform["version"] == 1 and platform["host"] == "enabled"
                and platform["state"]["status"] == "candidate")
        home = Path(platform["state"]["location"]["path"])
        require(home.is_absolute())
    if not home.is_dir():
        raise FileNotFoundError()
    # Only 'ui' checks that a service already holds the host lock. Ordinary
    # CLI queries would otherwise initialize a direct host when it was down.
    output = query("--home", home, "ui")
    match = re.fullmatch(rb"http://127[.]0[.]0[.]1:([1-9][0-9]{0,4})/#token=([0-9a-fA-F]{64})(?:\r?\n)?", output)
    require(match and int(match[1]) <= 65535)
    return int(match[1]), match[2].decode("ascii")


def _request(port, token, route, body=None):
    # HTTPConnection contacts this literal address directly. There is no
    # redirect handling, cookie jar, proxy discovery or browser handoff here.
    connection = http.client.HTTPConnection("127.0.0.1", port, timeout=5)
    try:
        connection.request("GET" if body is None else "POST", "/api/v1/" + route,
                           None if body is None else json.dumps(body).encode("ascii"),
                           {"Authorization": "Bearer " + token, "Cache-Control": "no-store",
                            "Content-Type": "application/json", "Connection": "close"})
        response = connection.getresponse()
        if response.status == 401:
            raise Expired()
        require(response.status == 200 and response.headers.get_content_type() == "application/json")
        raw = response.read(MAX_BODY + 1)
        require(len(raw) <= MAX_BODY)
        data = json.loads(raw)
        require(isinstance(data, dict))
        if body is None:
            return data
        require(data["status"] == "ok" and isinstance(data["result"], dict))
        return data["result"]
    finally:
        connection.close()


def summary_plugin(snapshot):
    """Accept only an unambiguous global v1 read with local filtering."""
    family = {SUMMARY}
    for group in snapshot.get("groups", []):
        if SUMMARY in group["members"]:
            require(group["scope"] == "global")
            family.update(group["members"])
    pinned = set()
    for binding in snapshot["bindings"]:
        if binding["capability"] in family:
            require(not binding.get("app") and not binding.get("instance"))
            pinned.add(binding["plugin"])
    ready = []
    for plugin in snapshot["plugins"]:
        manifest = plugin["manifest"]
        if (plugin["enabled"] is not True or plugin["status"] != "ready"
                or manifest["protocol"] != 1 or manifest.get("apps")
                or (manifest.get("instances") and "default" not in manifest["instances"])):
            continue
        for cap in manifest["capabilities"]:
            if (cap["id"] == SUMMARY and cap["effect"] == "read" and cap["version"] == 1
                    and cap["visibility"] in ("public", "local")):
                fields = cap["input_schema"].get("properties", {})
                if all(name in fields for name in ("node", "from", "to")):
                    ready.append((manifest["id"], "channel" in fields))
    matches = [r for r in ready if not pinned or r[0] in pinned]
    require(len(pinned) <= 1 and len(matches) == 1)
    return matches[0]


def optional(read):
    try:
        return read()
    except INVALID:
        # A missing report can leave the rest of the summary usable.
        # Transport failures and expired logins invalidate the entire view.
        return None


def local_snapshot(binary, home):
    port, token = endpoint(binary, home)
    snapshot = _request(port, token, "snapshot")
    node = snapshot["node"]["id"]
    require(isinstance(node, str) and node and snapshot["node"]["online"] is True)
    return port, token, snapshot


def refresh(binary, home, *, expected_node=None, ledger=False):
    now = int(time.time())
    try:
        port, token, snapshot = local_snapshot(binary, home)
        node = snapshot["node"]["id"]
        if ((expected_node is not None and node != expected_node)
                or (ledger and snapshot["node"]["role"] != "hub")):
            raise Expired()

        def summary():
            plugin, channel = summary_plugin(snapshot)
            window = local_day(now)
            params = {"from": window[0], "to": window[1]}
            if not ledger:
                params["node"] = node
            else:
                require(channel)
            if channel:
                params["channel"] = "sessions"
            # Only the ledger filter uses the observed node. An empty outer
            # target always routes locally, even if the snapshot is stale.
            result = _request(port, token, "invoke", {
                "node": "", "capability": SUMMARY, "instance": "default",
                "input": params, "expected_plugin": plugin,
            })
            return Usage.parse(result, None if ledger else node, window)

        peers = optional(lambda: Peers.parse(snapshot["nodes"], node))
        collection = optional(lambda: schedule(_request(port, token, "local", {"action": "collection"})))
        jobs = optional(lambda: Jobs.parse(_request(port, token, "local", {"action": "jobs"})))
        usage = optional(summary)
        status = "partial" if None in (peers, collection, jobs, usage) else "online"
        report = Report(status, now, usage, collection, jobs, peers)
        return View(report.current_usage(time.time()), port)
    except Expired:
        return View(Report("expired", now))
    except UNAVAILABLE:
        return View(Report("offline", now))
    except INVALID:
        return View(Report("invalid", now))
