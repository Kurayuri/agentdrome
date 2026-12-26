"""A hub and two synthetic agents, with no real provider or account reads."""
import json
import tempfile
import unittest

from support import Host, http, port, until


def native(host):
    for name, text in {
        "mock-codex": """
case "$*" in
    'app-server daemon version') echo '{"status":"stopped","appServerVersion":"synthetic"}' ;;
    *) echo "$*" >> "$HOME/unexpected"; exit 2 ;;
esac
""",
        "mock-agy": """
case "$*" in
    'help login') echo '--status' ;;
    'login --status') echo 'private-client-id'; exit 0 ;;
    *) echo "$*" >> "$HOME/unexpected"; exit 2 ;;
esac
""",
    }.items():
        exe = host.root / name
        exe.write_text("#!/bin/sh\n" + text)
        exe.chmod(0o700)


def row(report, host):
    return next(item for item in report["nodes"] if item["node"]["id"] == host.id)


class FleetOverview(unittest.TestCase):
    def setUp(self):
        storage = tempfile.TemporaryDirectory()
        self.addCleanup(storage.cleanup)
        self.path = storage.name

    def create(self, name, role):
        host = Host(self.path, name, role)
        self.addCleanup(host.stop)
        native(host)
        return host

    def test_standalone_and_disconnected_nodes(self):
        host = self.create("laptop", "standalone")
        report = host.json("fleet")
        self.assertEqual(len(report["nodes"]), 1)
        local = row(report, host)
        self.assertEqual(local["mode"], "live")
        self.assertFalse(local["observation"]["partial"])
        self.assertTrue(local["observation"]["at"] > 0)
        readings = {(e["app"], e["instance"], e["kind"]): e for e in local["observation"]["entries"]}
        self.assertEqual(readings[("codex", "default", "runtime")]["subject"], "daemon")
        self.assertEqual(readings[("codex", "default", "runtime")]["status"], "stopped")
        self.assertEqual(readings[("agy", "default", "runtime")]["subject"], "hub")
        self.assertEqual(readings[("agy", "default", "account")]["status"], "authenticated")
        self.assertEqual(readings[("agy", "default", "account")]["subject"], "cli")
        self.assertEqual(readings[("codex", "desktop", "runtime")]["subject"], "desktop")
        self.assertEqual(readings[("agy", "desktop", "runtime")]["subject"], "desktop")
        self.assertNotIn("private-client-id", json.dumps(report))
        self.assertFalse((host.root / "unexpected").exists())
        self.assertEqual(host.invoke("telemetry.quota")["observations"], [])

    def test_only_authorized_online_targets_are_queried_and_history_survives_restart(self):
        hub = self.create("center", "hub")
        first = self.create("first", "node")
        second = self.create("second", "node")
        bind = "127.0.0.1:" + str(port())
        for worker in [first, second]:
            hub.pair(worker)
            worker.pair(hub, "wss://" + bind)
        hub.start("--peer-listen", bind)
        early = hub.json("fleet")
        self.assertEqual(row(early, first)["mode"], "unknown")
        self.assertIsNone(row(early, first)["observation"])
        for worker in [first, second]:
            worker.start()
            until(lambda: hub.online(worker), "both peers")
        hub.run("--node", first.id, "fleet", fail=True)
        report = hub.json("fleet")
        self.assertEqual(len(report["nodes"]), 3)
        self.assertTrue(all(item["mode"] == "live" for item in report["nodes"]))
        restricted = row(first.json("fleet"), hub)
        self.assertEqual(restricted["mode"], "restricted")
        self.assertIsNone(restricted["observation"])
        self.assertEqual(http(hub.base, "/api/v1/fleet?node=" + first.id, hub.endpoint["web"])[0], 400)
        self.assertEqual(http(hub.base, "/api/v1/fleet", hub.endpoint["cli"])[0], 401)
        observed = row(report, first)["observation"]
        first.stop()
        until(lambda: not hub.online(first), "disconnected first peer")
        code, _, body = http(hub.base, "/api/v1/fleet", hub.endpoint["web"])
        self.assertEqual(code, 200)
        cached = json.loads(body)
        self.assertEqual(row(cached, first)["mode"], "historical")
        self.assertEqual(row(cached, first)["observation"], observed)
        self.assertEqual(row(cached, second)["mode"], "live")
        self.assertIn("offline", hub.invoke("runtime.stop", app="codex", target=first.id,
                                            apply=True, fail=True))
        hub.stop()
        hub.start("--peer-listen", bind)
        self.assertEqual(row(hub.json("fleet"), first)["observation"], observed)
        first.start()
        until(lambda: hub.online(first), "reconnected first peer")
        self.assertEqual(row(hub.json("fleet"), first)["mode"], "live")
        for host in [first, second, hub]:
            self.assertFalse((host.root / "unexpected").exists())
            self.assertFalse(any(item["capability"] in ("runtime.stop", "quota.collect", "telemetry.sync")
                                 for item in host.json("audit")["entries"]))


if __name__ == "__main__":
    unittest.main()
