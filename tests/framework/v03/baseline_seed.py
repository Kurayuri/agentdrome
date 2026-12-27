"""Offline v0.2.1 state for replay and a subsequent in-place upgrade test."""
from contextlib import closing
import hashlib
import json
from pathlib import Path
import secrets
import sqlite3

from replacement import sessions, unpriced_session
from routing import PROBE
from support import BIN, Host


VECTORS = Path(__file__).with_name("baseline_vectors.json")
CASES = json.loads(VECTORS.read_text())
SYNC = {"quota": False}


def verify(capability, result):
    expected = CASES[capability]["expected"]
    if capability == "telemetry.summary":
        # Node IDs are unique to each synthetic home.
        result = {key: result[key] for key in expected}
    if result != expected:
        raise AssertionError(f"Unexpected {capability} result")
    return result


def install(host, executable):
    item = host.json("plugin", "install", executable, "--trust")
    assert not item["builtin"] and not item["enabled"]
    host.json("plugin", "enable", item["manifest"]["id"], "--apply")


def prepare(host):
    """Apply a real revision, retain an unknown price and replay the same input."""
    install(host, BIN.parent / "examples/minimal/python.py")
    host.invoke("pricing.save", {"model": "fixture", "input": "1", "output": "2",
                                 "cache_read": "0.25"}, apply=True)
    sessions(host, inputs=25)
    first = host.invoke("telemetry.sync", SYNC, app="codex", apply=True)
    sessions(host, inputs=20)
    unpriced_session(host)
    second = host.invoke("telemetry.sync", SYNC, app="codex", apply=True)
    replay = host.invoke("telemetry.sync", SYNC, app="codex", apply=True)
    counts = [r["usage"]["records"] for r in (first, second, replay)]
    assert counts == [2, 3, 0]
    observed = {
        name: verify(name, host.invoke(name, case["input"], app=case.get("app")))
        for name, case in CASES.items()
    }
    history = host.invoke("telemetry.history", {"app": "codex"})
    rows = history["records"]
    assert not history["has_more"] and len({row["id"] for row in rows}) == 3
    revisions = [row["revision"] for row in rows]
    assert revisions == [2, 2, 1]
    assert [r["cost_kind"] for r in rows] == ["estimate", "estimate", "unknown"]
    assert "cost_usd" not in rows[-1]
    return {"records_per_sync": counts, "revisions": revisions, "verified": list(observed),
            "summary": observed["telemetry.summary"]}


def permissions(host):
    """An approved callback, an explicit route, a disabled checker and one raw filter."""
    probe = host.root / "route-probe"
    probe.write_text(PROBE)
    probe.chmod(0o700)
    install(host, probe)
    route = CASES["routing.compare"]
    assert host.invoke("route.probe", route["input"], app="codex") == {"denied": True}
    host.json("plugin", "authorize", "route-probe", "--allow", "routing.select", "--apply")
    host.json("plugin", "bind", "routing.select", "routing-fixed", "--app", "codex", "--apply")
    assert host.invoke("route.probe", route["input"], app="codex") == route["expected"]["policies"][0]
    host.json("plugin", "disable", "lmfpd", "--apply")
    host.invoke("lmfpd.inspect", CASES["lmfpd.inspect"]["input"], app="codex", fail=True)

    account = host.invoke("account.save", {
        "app": "codex", "name": "fixture", "kind": "api_key",
        "api_key": "synthetic-" + secrets.token_hex(24), "custody": "local",
    }, apply=True)
    provider = host.invoke("provider.save", {
        "app": "codex", "name": "fixture", "account_id": account["id"],
        "base_url": "http://127.0.0.1:1/v1", "protocol": "responses", "model": "demo",
    }, apply=True)
    program = BIN.with_name("agentdrome-filter-store")
    install(host, program)
    host.json("plugin", "bind", "gateway.filter.request", "filter-store", "--app", "codex", "--apply")
    host.json("proxy", "enable", "codex", "--provider", provider["id"],
              "--filter", "request=filter-store", "--apply")
    status = host.invoke("proxy.status", app="codex")
    pin, = status["route"]["filters"]
    assert status["ready"] and (pin["stage"], pin["id"]) == ("request", "filter-store")
    assert pin["digest"] == hashlib.sha256(program.read_bytes()).hexdigest()
    caps = host.json("capabilities")
    plugins = {p["manifest"]["id"]: p for p in caps["plugins"]}
    assert not plugins["lmfpd"]["enabled"]
    assert plugins["route-probe"]["grants"] == ["routing.select"]
    bindings = {b["capability"]: b["plugin"] for b in caps["bindings"] if b["app"] == "codex"}
    assert bindings["routing.select"] == "routing-fixed"
    assert bindings["gateway.filter.request"] == "filter-store"
    return {"grant": "routing.select", "grantee": "route-probe", "disabled": "lmfpd",
            "route": "routing-fixed", "route_probe_sha256": hashlib.sha256(probe.read_bytes()).hexdigest(),
            "request_filter_sha256": pin["digest"]}


def seed(directory):
    """Create only fresh, non-serving homes. Preserve the undelivered queues for M01."""
    directory.mkdir(parents=True, mode=0o700, exist_ok=False)
    peer = Host(directory, "hub", "hub")
    node = Host(directory, "worker", "node")
    peer.pair(node)
    node.pair(peer, "wss://127.0.0.1:1")
    summary = prepare(node)
    summary.update(permissions(node))
    health = node.invoke("telemetry.health", app="codex")
    assert health["pending"] == 2 and health["staged"] == 0
    assert health["usage"]["checkpoint"]["collector"]["id"] == "usage"
    uri = (node.home / "data/sync/delivery.db").as_uri() + "?mode=ro"
    with closing(sqlite3.connect(uri, uri=True)) as db:
        rows = db.execute("SELECT hub_id,body FROM outbox ORDER BY id").fetchall()
        cursor, = db.execute(
            "SELECT cursor FROM lanes WHERE app='codex' AND lane='usage'").fetchone()
        assert cursor and len(rows) == 2
        assert all(hub.split(":")[0] == peer.id for hub, _ in rows)
        sizes = [len(json.loads(body)["records"]) for _, body in rows]
        assert sizes == [2, 3]
    summary.update(outbox=sizes, cursor_present=True, collector="usage")
    return summary
