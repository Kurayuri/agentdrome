"""M02. Real mixed Linux hosts, loopback mTLS and two one-way reply losses."""
import json

from migration_fixture import digest, read, run, switch
from migration_loopback import loopback
from replacement import sessions
from support import ROOT, port, until

QUEUE = "data/sync/delivery.db"
LEDGER = "data/telemetry/ledger.db"


def pending(host, app="codex"):
    return read(host, QUEUE, "SELECT id,hub_id,body FROM outbox WHERE app=? ORDER BY id", (app,))


def history(host, node, app="codex"):
    rows = host.invoke("telemetry.history", {"node": node.id, "app": app})["records"]
    assert all(row["node"] == node.id for row in rows)
    assert len(rows) == len({row["id"] for row in rows})
    return sorted(rows, key=lambda row: row["at"])


def collect(host, count, inputs):
    sessions(host, count=count, inputs=inputs)
    result = host.invoke("telemetry.sync", {"quota": False}, app="codex", apply=True)
    assert result["usage"]["records"] == 1
    rows = history(host, host)
    assert len(rows) == count and all(r["input"] == inputs - 1 and r["output"] == 3 for r in rows)
    return rows


def online(hub, node):
    until(lambda: hub.online(node) and node.online(hub), "mutual TLS connection", seconds=45)


def drained(hub, node, expected):
    until(lambda: not pending(node), "receipt for pinned batch", seconds=45)
    assert history(hub, node) == expected


def attach(hub, node, endpoint):
    hub.pair(node)
    node.pair(hub, endpoint)


def probe(node):
    # This inert observer increments a counter only during a confirmed refresh.
    source = (ROOT / "examples/sample-quota/plugin.py").read_text()
    file, marker = node.root / "counter", node.root / "applied"
    line = '        raise ValueError("Expected a confirmed refresh")'
    assert source.count(line) == 1
    file.write_text(source.replace(line, line + f'\n    with open({str(marker)!r}, "a") as log: log.write("1")'))
    file.chmod(0o700)
    node.json("plugin", "install", file, "--trust")
    node.json("plugin", "enable", "sample-quota", "--apply")
    node.json("plugin", "bind", "quota.collect", "sample-quota", "--app", "codex",
              "--instance", "default", "--apply")
    return marker


def command(hub, node, relay, marker):
    relay.cut_after("to-hub", lambda: marker.exists() and marker.read_text() == "1")
    hub.invoke("quota.collect", target=node.id, app="codex", apply=True, fail=True)
    assert relay.disconnected.wait(10)
    until(lambda: not hub.online(node), "offline control target")
    error = hub.invoke("quota.collect", target=node.id, app="codex", apply=True, fail=True)
    assert "offline" in error
    relay.reconnect()
    online(hub, node)
    assert hub.json("--node", node.id, "status")["node"]["id"] == node.id
    check_command(node, marker)


def check_command(node, marker):
    assert marker.read_text() == "1"
    audit = node.json("audit")["entries"]
    assert sum(row["capability"] == "quota.collect" and row["status"] == "ok" for row in audit) == 1


def lost_receipt(m, hub, node, relay):
    # Suppress only after durable ingest. The optional v2 capability round trip
    # must complete normally. Never edit the receipt, queue or receiver ledger.
    def written():
        return read(hub, LEDGER, "SELECT count(*) FROM entries WHERE node=?", (node.id,)) == [(2,)]

    relay.cut_after("to-node", written)
    local = collect(node, 2, 20)
    assert relay.disconnected.wait(30)
    assert history(hub, node) == local
    batch, = pending(node)
    assert batch[1].startswith(hub.id + ":")
    assert len(json.loads(batch[2])["records"]) == 1
    before = read(hub, LEDGER, "SELECT stamp FROM metadata")
    relay.reconnect()
    online(hub, node)
    drained(hub, node, local)
    assert read(hub, LEDGER, "SELECT stamp FROM metadata") == before
    m.record("M02.4-lost-receipt", batch_sha256=digest(batch), committed=len(local),
             ledger_sha256=digest(local), after_reconnect=2, pending=0, stamp_sha256=digest(before))


def change_hub(m, hub, node, relay):
    node.stop()
    original = collect(node, 3, 20)
    saved = pending(node)
    assert len(saved) == 1 and saved[0][1].startswith(hub.id + ":")
    second = m.create("other", "hub", program=m.candidate)
    address = "127.0.0.1:" + str(port())
    node.json("pair", "remove", hub.id)
    attach(second, node, "wss://" + address)
    second.start("--peer-listen", address)
    node.start()
    online(second, node)
    status = node.invoke("telemetry.health", app="codex")
    assert status["pending"] == status["paused"] == 1 and status["last_error"] == "hub_binding_changed"
    assert not history(second, node) and pending(node) == saved
    current = collect(node, 4, 20)
    assert current[:3] == original
    until(lambda: pending(node) == saved, "second hub accepting only its new batch")
    assert history(second, node) == current[3:]
    assert history(hub, node) == original[:2]
    m.record("M02.5-change-hub", paused_before=digest(saved), paused_after=digest(pending(node)),
             old_batches_on_other_hub=0, fresh_rows=1)

    node.stop()
    node.json("pair", "remove", second.id)
    # Reuse the original export. A matching display name is insufficient.
    node.json("pair", "add", node.root / ("peer-" + hub.id), "--endpoint", relay.address)
    node.start()
    online(hub, node)
    drained(hub, node, original)
    assert history(second, node) == current[3:]
    replay = node.invoke("telemetry.sync", {"quota": False}, app="codex", apply=True)
    assert replay["usage"]["records"] == 0 and not pending(node)
    assert history(hub, node) + history(second, node) == current
    m.record("M02.6-return", origin=3, second=1, local=4, replay_records=0,
             combined_sha256=digest(current))


def rolling(m):
    hub = m.create("center", "hub")
    stable, node = m.create("stable", "node"), m.create("pilot", "node")
    marker = probe(node)
    with loopback() as relay:
        listener = "127.0.0.1:" + str(relay.target)
        attach(hub, node, relay.address)
        attach(hub, stable, "wss://" + listener)
        hub.start("--peer-listen", listener)
        stable.start()
        node.start()
        online(hub, stable)
        online(hub, node)
        original = collect(stable, 1, 16)
        drained(hub, stable, original)
        hub.stop()
        until(lambda: not node.online(hub), "pilot sees stopped hub")
        local = collect(node, 1, 20)
        batch, = pending(node)
        assert batch[1].startswith(hub.id + ":")
        switch(hub, m.candidate)
        hub.start("--peer-listen", listener)
        online(hub, node)
        online(hub, stable)
        drained(hub, node, local)
        assert history(hub, stable) == original
        m.record("M02.1-center-first", preserved_history=digest(original), offline_batch=digest(batch),
                 pilot_before_upgrade=digest(local), old_nodes_online=2)

        node.stop()
        switch(node, m.candidate)
        node.start()
        online(hub, node)
        online(hub, stable)
        assert history(node, node) == history(hub, node) == local
        updated = collect(stable, 2, 16)
        drained(hub, stable, updated)
        m.record("M02.2-one-pilot", pilot_rows=1, unchanged_node_rows=2, unchanged_node=digest(updated))
        command(hub, node, relay, marker)
        m.record("M02.3-lost-command-reply", applied=1, offline_refused=1, replayed=0)
        lost_receipt(m, hub, node, relay)
        change_hub(m, hub, node, relay)
        assert history(hub, stable) == updated
        check_command(node, marker)
        node.stop()
        stable.stop()
        hub.stop()


def old_center(m):
    hub = m.create("old", "hub", program=m.legacy)
    node = m.create("sender", "node", program=m.candidate)
    address = "127.0.0.1:" + str(port())
    attach(hub, node, "wss://" + address)
    node.json("plugin", "install", ROOT / "examples/sample-usage/plugin.py", "--trust")
    node.json("plugin", "enable", "sample-usage", "--apply")
    node.invoke("telemetry.sync", {"quota": False}, app="sample", apply=True)
    batch, = pending(node, "sample")
    local = history(node, node, "sample")
    assert len(local) == 1 and local[0]["metadata_v2"]["response_tier"] == "default"
    hub.start("--peer-listen", address)
    node.start()
    online(hub, node)
    until(lambda: node.invoke("telemetry.health", app="sample").get("last_error") == "upgrade_hub",
          "incompatible v2 receiver", seconds=45)
    assert hub.invoke("telemetry.summary")["requests"] == 0
    assert pending(node, "sample") == [batch]
    m.record("M02.7-old-center-refuses-v2", recipient="0.1.1", last_error="upgrade_hub",
             local_rows=1, old_hub_rows=0, retained_batch=digest(batch))
    hub.stop()
    switch(hub, m.candidate)
    hub.start("--peer-listen", address)
    online(hub, node)
    until(lambda: not pending(node, "sample"), "receiver upgrade", seconds=45)
    assert history(hub, node, "sample") == local
    assert hub.invoke("telemetry.summary")["input"] == 17
    m.record("M02.8-resume", recovered_batch=digest(batch), delivered=1, pending=0)


def exercise(m):
    rolling(m)
    old_center(m)


if __name__ == "__main__":
    run(__doc__, exercise)
