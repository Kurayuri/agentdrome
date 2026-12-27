"""M01. Upgrade the real 0.2.1 state and rehearse a stopped cold restoration."""
import json
import shutil
from http.client import IncompleteRead
from unittest.mock import patch

from migration_fixture import LINKED, digest, read, registry, run, sha, switch
import baseline_seed as seed
from gateway_filters import FilterCase, PAYLOAD, STAGES
from name_conflict import plugin, reader
from replacement import sessions
from routing import snapshot
from support import until


def state(host):
    config = registry(host)
    pins = {key: config[key] for key in ("bindings", "grants", "disabled", "installed")}
    for checksum in pins["installed"].values():
        assert checksum and sha(host.home / "installed" / checksum) == checksum
    ledger = read(host, "data/telemetry/ledger.db", "SELECT body FROM entries ORDER BY node,kind,app,id")
    sync = "data/sync/delivery.db"
    batches = read(host, sync, "SELECT id,hub_id,body FROM outbox ORDER BY id")
    cursor = read(host, sync, "SELECT cursor FROM lanes WHERE app='codex' AND lane='usage'")
    assert len(cursor) == 1 and cursor[0][0]
    return dict(registry_sha256=digest(pins), ledger_sha256=digest(ledger),
                cursor_sha256=digest(cursor), batches_sha256=digest(batches),
                batch_sizes=[len(json.loads(body)["records"]) for _, _, body in batches],
                revisions=[json.loads(body)["metric"]["usage"]["revision"] for body, in ledger])


def verify_gateway_upgrade(host, original, *, case=None):
    """Check old consent before any change, then explicitly approve the new adapter."""
    before = host.invoke("proxy.status", app="codex")
    assert before["enabled"] and before["route"] == original
    inventory = host.json("capabilities")
    gateway = plugin(inventory, "gateway")
    assert gateway["source"] == "distribution" and gateway["status"] == "ready"
    version = gateway["manifest"]["version"]
    assert version == inventory["host_version"]
    old = original["adapter"]
    assert old == {"id": "gateway", "version": "0.2.1", "digest": None}
    changed = version != old["version"]
    assert before["ready"] == (not changed)
    if changed:
        if case is not None:
            case.lease(fail=True)
            assert len(case.server.calls) == 1
        args = ["proxy", "enable", "codex", "--provider", original["provider_id"]]
        for pin in original["filters"]:
            args.extend(["--filter", f"{pin['stage']}={pin['id']}"])
        # Neither the installed filters nor the account, endpoint or model
        # may change in this preview. It must not activate the new gateway.
        expected = {**original, "adapter": {**old, "version": version}}
        generation = expected.pop("generation")
        assert host.json(*args)["result"]["after"] == expected
        assert host.invoke("proxy.status", app="codex") == before
        approved = host.json(*args, "--apply")["result"]["after"]
        assert approved["generation"] != generation
        assert approved == {**expected, "generation": approved["generation"]}
        active = host.invoke("proxy.status", app="codex")
        assert active["ready"] and active["route"] == approved
        if case is not None:
            assert len(case.server.calls) == 1
    return {"adapter_before": old["version"], "adapter_after": version,
            "confirmation_required": changed, "filter_pins_preserved": True}


def inspect(host, reference, *, upgraded=False):
    caps = host.json("capabilities")
    assert state(host) == reference
    assert not plugin(caps, "lmfpd")["enabled"]
    assert plugin(caps, "route-probe")["grants"] == ["routing.select"]
    if upgraded:
        for name in LINKED:
            entry = plugin(caps, name)
            assert (entry["source"], entry["execution"]) == ("distribution", "builtin")
        for name in registry(host)["installed"]:
            entry = plugin(caps, name)
            assert (entry["source"], entry["execution"], entry["status"]) == ("installed", "process_v1", "ready")
    assert host.invoke("route.probe", snapshot("chat"), app="codex")["policy"] == "ordered"
    assert host.invoke("route.probe", snapshot("gemini"), app="agy")["policy"] == "fixed"
    for name, case in seed.CASES.items():
        if name == "lmfpd.inspect":
            host.invoke(name, case["input"], app=case["app"], fail=True)
        else:
            seed.verify(name, host.invoke(name, case["input"], app=case.get("app")))
    status = host.invoke("proxy.status", app="codex")
    pin, = status["route"]["filters"]
    assert status["ready"] and pin["digest"] == registry(host)["installed"]["filter-store"]
    assert state(host) == reference


def upgrade(m):
    hub, host = m.create("origin", "hub"), m.create("worker", "node")
    hub.pair(host)
    host.pair(hub, "wss://127.0.0.1:1")
    with patch.object(seed, "BIN", m.r01):
        samples = seed.prepare(host)
        options = seed.permissions(host)
    seed.install(host, m.r01.with_name("agentdrome-routing-ordered"))
    host.json("plugin", "bind", "routing.select", "routing-ordered", "--app", "codex", "--apply")
    original = state(host)
    assert original["batch_sizes"] == [2, 3] and sorted(original["revisions"]) == [1, 2, 2]
    inspect(host, original)
    route = host.invoke("proxy.status", app="codex")["route"]
    # Include synthetic native client inputs as well as the stopped host's
    # identity, private files and all SQLite sidecars. No live service copies.
    backup, latest = m.root / "sealed", m.root / "increment"
    shutil.copytree(host.root, backup)
    m.record("M01.1-R01", **original, totals=samples["summary"], codex="ordered", agy="fixed",
             **{k: v for k, v in options.items() if k != "route"})

    switch(host, m.candidate)
    assert state(host) == original
    gateway = verify_gateway_upgrade(host, route)
    inspect(host, original, upgraded=True)
    m.record("M01.2-upgrade", **original, linked=LINKED, codex="ordered", agy="fixed",
             old_installed_programs=registry(host)["installed"], gateway=gateway)

    # A fresh measurement is retained with the upgraded copy, never fed to
    # an older reader or silently lost by restoring just a stale binding.
    sessions(host, count=3)
    host.invoke("telemetry.sync", seed.SYNC, app="codex", apply=True)
    advanced = state(host)
    assert advanced["batch_sizes"] == [2, 3, 1] and len(advanced["revisions"]) == 4
    assert advanced["cursor_sha256"] != original["cursor_sha256"]
    host.root.rename(latest)
    shutil.copytree(backup, host.root)
    switch(host, m.r01)
    inspect(host, original)
    m.record("M01.3-cold-rollback", **original)
    host.root.rename(m.root / "restored")
    latest.rename(host.root)
    switch(host, m.candidate)
    assert host.invoke("telemetry.summary")["requests"] == 4
    assert state(host) == advanced
    m.record("M01.4-preserved-increment", **advanced)

    # Damage just the disposable installed copy. No header or discovery call
    # may run it in order to decide whether it is still the approved program.
    checksum = registry(host)["installed"]["route-probe"]
    marker = host.root / "untrusted-start"
    file = host.home / "installed" / checksum
    file.chmod(0o700)
    file.write_text(f"#!/bin/sh\n: > '{marker}'\n")
    host.invoke("route.probe", snapshot(), app="codex", fail=True)
    issues = host.json("plugin", "doctor")["issues"]
    assert any(i.get("plugin") == "route-probe" and i["code"] == "file_changed" for i in issues)
    assert not marker.exists() and registry(host)["installed"]["route-probe"] == checksum
    m.record("M01.5-changed-digest", expected_sha256=checksum, launches=0)


def filters(m):
    case = FilterCase()
    case.host = host = m.create("filters")
    case.server = case.upstream()
    try:
        host.start()
        provider = case.provider()
        for stage, name in STAGES:
            case.install(stage, name, program=m.r01.with_name("agentdrome-" + name))
        confirmed = case.configure(provider, STAGES)
        expected = {**json.loads(PAYLOAD), "store": False, "metadata": {"user_id": "preserve"}}

        stream = (b'event: response.completed\ndata: {"type":"response.completed",'
                  b'"response":{"status":"completed","model":"demo",'
                  b'"usage":{"input_tokens":2,"output_tokens":3}}}\n\ndata: [DONE]\n\n')

        def request(pins):
            case.server.reply = 200, "text/event-stream", stream, False
            status = host.invoke("proxy.status", app="codex")
            assert status["ready"] and status["route"]["filters"] == pins
            assert case.request(case.lease(), body=PAYLOAD) == (200, stream)
            assert json.loads(case.server.calls[-1][1]) == expected
            case.rows(len(case.server.calls))
            assert case.newest()["filters"] == pins

        request(confirmed)
        original = host.invoke("proxy.status", app="codex")["route"]
        previous_session = case.lease()
        host.stop()
        switch(host, m.candidate)
        host.start()
        assert case.request(previous_session, body=PAYLOAD)[0] == 401
        assert len(case.server.calls) == 1
        gateway = verify_gateway_upgrade(host, original, case=case)
        request(confirmed)
        expired = case.lease()
        replacement = m.candidate.with_name("agentdrome-filter-store")
        assert sha(replacement) != confirmed[0]["digest"]
        inspection = host.json("plugin", "inspect", replacement, "--trust")
        # Stage bindings require an explicit uninstall/install. A development
        # build may also have the same version string as the old release.
        assert not inspection["in_place"] and "use_family_migration" in inspection["reasons"]
        host.json("plugin", "disable", "filter-store", "--apply")
        host.json("plugin", "unbind", "gateway.filter.request", "filter-store",
                  "--app", "codex", "--apply")
        host.json("plugin", "uninstall", "filter-store", "--apply")
        case.install("request", "filter-store", program=replacement)
        blocked = host.invoke("proxy.status", app="codex")
        assert not blocked["ready"] and blocked["route"]["filters"] == confirmed
        case.lease(fail=True)
        assert case.request(expired, body=PAYLOAD)[0] == 403
        assert len(case.server.calls) == 2
        renewed = case.configure(provider, STAGES)
        assert renewed[0]["digest"] == sha(replacement) and renewed[1:] == confirmed[1:]
        request(renewed)
        assert len(case.server.calls) == 3
        case.server.reply = 200, "text/event-stream", b'data: {"type":"start"}\n\ndata: invalid\n\n', False
        with case.assertRaises(IncompleteRead) as error:
            case.request(case.lease(), body=PAYLOAD)
        assert b"invalid" not in error.exception.partial
        until(lambda: case.newest().get("filter_failure") == "event", "stream denial audit")
        assert len(case.server.calls) == 4
        m.record("M01.6-filter-consent", original=confirmed, reconfirmed=renewed, gateway=gateway,
                 prior_session_status=401,
                 previous_lease_status=403, approved_streams=3, blocked_calls_sent=0,
                 malformed_stream="rejected", upstream_calls=4)
    finally:
        host.stop()
        case.doCleanups()


def inherited(host, name, *, unregister):
    # This plugin was legal on 0.1.1. Let the program itself create the file
    # during a real call, and use the historical CLI to control registration.
    data = host.home / "data" / name / "history"
    marker = host.root / (name + "-ran")
    program = host.root / name
    program.write_text(reader(name, marker).replace("    action = call",
        f'    open({str(data)!r}, "x").write("synthetic")\n    action = call'))
    program.chmod(0o700)
    host.json("plugin", "install", program, "--trust", "--allow", "provider.references")
    host.json("plugin", "enable", name, "--apply")
    if not unregister:
        host.json("plugin", "bind", "old.report", name, "--apply")
    assert host.invoke("old.report", {"action": "read"})["accepted"]
    if unregister:
        host.json("plugin", "disable", name, "--apply")
        host.json("plugin", "uninstall", name, "--apply")
    assert data.read_text() == "synthetic"
    marker.unlink()


def isolated(host, name, code):
    row = plugin(host.json("capabilities"), name)
    assert row["status"] == "failed"
    issues = host.json("plugin", "doctor")["issues"]
    assert any(i.get("plugin") == name and i["code"] == code for i in issues)
    action = {"kicker": "kicker.check", "lmfpd": "lmfpd.inspect", "routing-fixed": "routing.compare"}[name]
    case = seed.CASES[action]
    host.invoke(action, case["input"], app=case["app"], fail=True)
    assert (host.home / "data" / name / "history").read_text() == "synthetic"
    assert not (host.root / (name + "-ran")).exists()


def conflicts(m):
    host = m.create("registered", program=m.legacy)
    inherited(host, "kicker", unregister=False)
    for binary in (m.r01, m.candidate):
        switch(host, binary)
        isolated(host, "kicker", "bundled_name_conflict")
        config = registry(host)
        assert config["grants"]["kicker"] == ["provider.references"]
        assert any(b["plugin"] == "kicker" and b["capability"] == "old.report" for b in config["bindings"])
        host.invoke("old.report", {"action": "read"}, fail=True)
        assert not (host.root / "kicker-ran").exists()
    host.json("plugin", "disable", "kicker", "--apply")
    host.json("plugin", "unbind", "old.report", "kicker", "--apply")
    host.json("plugin", "uninstall", "kicker", "--apply")
    isolated(host, "kicker", "retained_external_data")
    (host.home / "data/kicker").rename(host.root / "archive")
    active = plugin(host.json("capabilities"), "kicker")
    assert active["status"] == "ready" and active["execution"] == "builtin" and not active["grants"]
    assert (host.root / "archive/history").read_text() == "synthetic"
    m.record("M01.7-name-conflict", legacy_started_after_upgrade=0, private_data_preserved=True)

    host = m.create("retained", program=m.legacy)
    for name in LINKED:
        inherited(host, name, unregister=True)
    switch(host, m.r01)
    original = host.json("capabilities")
    assert all(plugin(original, name)["status"] == "ready" for name in LINKED)
    switch(host, m.candidate)
    for name in LINKED:
        isolated(host, name, "retained_external_data")
    assert host.invoke("account.list")["accounts"] == []
    assert host.invoke("telemetry.summary")["requests"] == 0
    for name in LINKED:
        (host.home / "data" / name).rename(host.root / ("archive-" + name))
    restored = host.json("capabilities")
    assert all(plugin(restored, name)["status"] == "ready" for name in LINKED)
    m.record("M01.8-retained-data", legacy_unregistered=LINKED, quarantined=LINKED,
             available_after_archival=LINKED, independent_stores=["accounts", "telemetry"])


def exercise(m):
    upgrade(m)
    filters(m)
    conflicts(m)


if __name__ == "__main__":
    run(__doc__, exercise)
