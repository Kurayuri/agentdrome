"""Read-only service health and bounded rollout history from temporary homes."""
from contextlib import closing
import json
import os
from pathlib import Path
import pty
import sqlite3
import subprocess
import tempfile
import unittest
from unittest.mock import patch
from uuid import uuid4

from local_fleet import native, row
from support import BIN, Host, http, port, until


def rollout(host, batch, **updates):
    return dict({"id": str(uuid4()), "node_id": host.id, "batch": batch,
                 "from_version": None, "to_version": "0.2.0", "release_sha256": "c" * 64,
                 "action": "switch", "status": "applied", "stage": "healthy",
                 "started_at": 1700000000, "finished_at": 1700000001}, **updates)


def save(host, records):
    output = host.home / "rollouts.json"
    tmp = host.home / "synthetic-rollouts"
    tmp.write_text(json.dumps(records))
    tmp.chmod(0o600)
    tmp.replace(output)
    return output


def terminal(host):
    # --json and redirected stdout bypass the human-readable renderer.
    master, slave = pty.openpty()
    try:
        subprocess.run([BIN, "--home", host.home, "fleet"], env=host.env, cwd=host.root,
                       stdout=slave, stderr=subprocess.PIPE, check=True, timeout=40)
        os.set_blocking(master, False)
        chunks = []
        while True:
            try:
                chunk = os.read(master, 4096)
            except BlockingIOError:
                break
            if not chunk:
                break
            chunks.append(chunk)
        return b"".join(chunks).decode()
    finally:
        os.close(slave)
        os.close(master)


class FleetService(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.folder = folder.name

    def host(self, name, role):
        host = Host(self.folder, name, role)
        self.addCleanup(host.stop)
        native(host)
        return host

    def pair(self, hub, node):
        addr = "127.0.0.1:" + str(port())
        hub.pair(node)
        node.pair(hub, "wss://" + addr)
        hub.start("--peer-listen", addr)
        node.start()
        until(lambda: hub.online(node), "paired service")
        return addr

    def test_direct_host_daemon_updated_journal_and_cli(self):
        host = self.host("direct", "standalone")
        direct = host.json("capabilities")["service"]
        self.assertEqual(direct, {"mode": "one_shot", "history_status": "ok", "rollouts": [],
                                  "uptime_seconds": direct["uptime_seconds"]})
        self.assertEqual(row(host.json("fleet"), host)["observation"]["service"]["mode"], "one_shot")
        host.start()
        until(lambda: host.json("capabilities")["service"]["uptime_seconds"] >= 1, "service uptime")
        first = rollout(host, "pilot-01")
        second = rollout(host, "pilot-01", action="rollback", status="rolled_back",
                         from_version="0.2.0", to_version="0.1.1")
        save(host, [first, second])
        view = row(host.json("fleet"), host)["observation"]["service"]
        self.assertEqual(view["mode"], "serving")
        self.assertEqual(view["rollouts"], [second, first])
        self.assertGreaterEqual(view["uptime_seconds"], 1)
        text = terminal(host)
        for fragment in ("service serving", "batch=pilot-01", "result=applied", "result=rolled_back"):
            self.assertIn(fragment, text)
        self.assertLess(text.index("result=rolled_back"), text.index("result=applied"))
        many = [rollout(host, f"wave-{n}") for n in range(64)]
        many[-1].update(status="running", stage="stopped", finished_at=None)
        save(host, many)
        after = host.json("capabilities")["service"]
        self.assertEqual(after["rollouts"], many[::-1][:16])
        host.stop()
        self.assertEqual(host.json("capabilities")["service"]["mode"], "one_shot")

    def test_hub_can_observe_node_but_node_cannot_observe_hub_and_offline_data_is_frozen(self):
        hub, worker = self.host("center", "hub"), self.host("edge", "node")
        owned = rollout(hub, "hub-only")
        observed = rollout(worker, "node-batch", status="failed", stage="starting")
        save(hub, [owned])
        save(worker, [observed])
        addr = self.pair(hub, worker)
        self.assertEqual(hub.json("capabilities")["service"]["rollouts"], [owned])
        self.assertEqual(hub.json("--node", worker.id, "capabilities")["service"]["rollouts"], [observed])
        direct = "/api/v1/snapshot?node=" + worker.id
        self.assertEqual(http(hub.base, direct)[0], 401)
        code, _, data = http(hub.base, direct, hub.endpoint["web"])
        self.assertEqual(code, 200)
        self.assertEqual(json.loads(data)["service"]["rollouts"], [observed])
        self.assertNotIn(b"hub-only", data)
        self.assertEqual(http(worker.base, "/api/v1/snapshot?node=" + hub.id, worker.endpoint["web"])[0], 403)
        worker.run("--node", hub.id, "capabilities", fail=True)
        restricted = worker.json("fleet")
        self.assertIsNone(row(restricted, hub)["observation"])
        self.assertNotIn("hub-only", json.dumps(restricted))
        live = row(hub.json("fleet"), worker)
        self.assertEqual(live["mode"], "live")
        self.assertEqual(live["observation"]["service"]["rollouts"], [observed])
        worker.stop()
        until(lambda: not hub.online(worker), "offline worker")
        replacement = rollout(worker, "updated-offline")
        save(worker, [replacement])
        hub.stop()
        hub.start("--peer-listen", addr)
        code, _, body = http(hub.base, "/api/v1/fleet", hub.endpoint["web"])
        self.assertEqual(code, 200)
        offline = row(json.loads(body), worker)
        self.assertEqual(offline["mode"], "historical")
        self.assertEqual(offline["observation"], live["observation"])
        worker.start()
        until(lambda: hub.online(worker), "worker reconnected")
        self.assertEqual(row(hub.json("fleet"), worker)["observation"]["service"]["rollouts"], [replacement])

    def test_links_private_fields_and_malformed_history_fail_closed_without_disabling_discovery(self):
        host = self.host("unsafe", "standalone").start()
        clean = rollout(host, "private-sample")
        file = save(host, [clean])

        def unavailable():
            code, _, body = http(host.base, "/api/v1/snapshot", host.endpoint["web"])
            self.assertEqual(code, 200)
            service = json.loads(body)["service"]
            self.assertEqual(service["mode"], "serving")
            self.assertEqual(service["history_status"], "unavailable")
            self.assertEqual(service["rollouts"], [])
            for text in ("private-sample", "private-marker", str(host.home), host.endpoint["cli"]):
                self.assertNotIn(text.encode(), body)

        file.chmod(0o644)
        unavailable()
        file.chmod(0o600)
        other = file.with_name("other")
        file.rename(other)
        file.symlink_to(other)
        unavailable()
        file.unlink()
        os.link(other, file)
        unavailable()
        file.unlink()
        os.mkfifo(file, mode=0o600)
        unavailable()
        file.unlink()
        save(host, [dict(clean, node_id=str(uuid4()))])
        unavailable()
        save(host, [dict(clean, error="private-marker", path=str(host.home), token=host.endpoint["cli"])])
        unavailable()
        report = host.json("fleet")
        self.assertNotIn("private-marker", json.dumps(report))
        self.assertEqual(row(report, host)["observation"]["service"]["history_status"], "unavailable")
        file.write_bytes(b"[]" + b" " * (256 * 1024))
        unavailable()
        file.write_bytes(b"{")
        unavailable()
        save(host, [clean])
        self.assertEqual(host.json("capabilities")["service"]["rollouts"], [clean])

    def test_offline_cache_from_an_old_or_invalid_source_cannot_publish_additional_fields(self):
        hub, worker = self.host("hub", "hub"), self.host("node", "node")
        hub.pair(worker)
        cached = {"at": 1700000100, "partial": False, "entries": []}
        for extra in [{}, {"service": {"mode": "serving", "uptime_seconds": 18,
                                       "history_status": "ok", "rollouts": [rollout(hub, "wrong-node")]}},
                      {"service": {"mode": "serving", "uptime_seconds": 18, "history_status": "ok",
                                   "rollouts": [], "error": "private-marker"}}]:
            with closing(sqlite3.connect(hub.home / "host.sqlite3")) as db:
                db.execute("INSERT OR REPLACE INTO kv(k,v) VALUES('fleet.observations.v1',?)",
                           (json.dumps({worker.id: dict(cached, **extra)}),))
                db.commit()
                view = row(hub.json("fleet"), worker)
                self.assertEqual(view["mode"], "historical")
                self.assertIsNone(view["observation"]["service"])
                stored, = db.execute("SELECT v FROM kv WHERE k='fleet.observations.v1'").fetchone()
                self.assertNotIn("service", json.loads(stored)[worker.id])

    @unittest.skipUnless(os.getenv("AGENTDROME_OLD_HOST"), "set AGENTDROME_OLD_HOST for the 0.1.1 peer")
    def test_old_peer_omits_service_instead_of_reporting_zero_uptime(self):
        hub = self.host("hub", "hub")
        with patch("support.BIN", Path(os.environ["AGENTDROME_OLD_HOST"]).resolve(strict=True)):
            old = self.host("old", "node")
        self.pair(hub, old)
        self.assertNotIn("service", hub.json("--node", old.id, "capabilities"))
        self.assertIsNone(row(hub.json("fleet"), old)["observation"]["service"])


if __name__ == "__main__":
    unittest.main()
