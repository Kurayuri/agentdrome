"""Native host, local web bundle, offline ledger and paired delivery with synthetic data."""
import hashlib
import json
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "framework"))
if __name__ == "__main__" and "--bin" not in sys.argv:
    raise SystemExit("Pass --bin with the trusted unpacked agentdrome program")

from support import BIN, Host, http, port, until
from managed_usage import transcript
from platforms import require_native


def collect(host, app):
    return host.invoke("telemetry.sync", {"quota": False}, app=app, apply=True)["usage"]["records"]


@unittest.skipUnless(__name__ == "__main__", "Run with --bin pointing at the extracted node")
class NativeNode(unittest.TestCase):
    def setUp(self):
        require_native(BIN)
        tmp = tempfile.TemporaryDirectory(prefix="Agentdrome native ")
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name).resolve()

    def create(self, role):
        node = Host(self.root, role, role)
        self.addCleanup(node.stop)
        self.assertEqual(node.json("platform")["host"], "enabled")
        self.assertEqual(node.json("status")["node"]["id"], node.id)
        return node

    def test_web_and_ledger_survive_local_restart(self):
        host = self.create("standalone")
        host.start()
        web = BIN.parent / "web"
        status, _, html = http(host.base, "/")
        self.assertEqual(status, 200)
        self.assertEqual(html, (web / "index.html").read_bytes())
        asset = re.search(r'src="(/assets/[-a-zA-Z0-9_.]+\.js)"', html.decode("utf-8"))
        self.assertIsNotNone(asset)
        status, _, js = http(host.base, asset[1])
        self.assertEqual(status, 200)
        self.assertEqual(hashlib.sha256(js).digest(), hashlib.sha256((web / asset[1][1:]).read_bytes()).digest())
        route = "/api/v1/snapshot"
        self.assertEqual(http(host.base, route)[0], 401)
        status, _, body = http(host.base, route, host.endpoint["web"])
        self.assertEqual(status, 200)
        self.assertEqual(json.loads(body)["node"]["id"], host.id)
        helper = BIN.parent / "apps/desktop/agentdrome-desktop"
        summary = subprocess.run([sys.executable, "-I", "-B", helper, "--once"],
                                 env=host.env, cwd=host.root, timeout=25, capture_output=True)
        self.assertEqual(summary.returncode, 0, summary.stderr[:160])
        self.assertEqual(json.loads(summary.stdout)["status"], "online")
        for field in ("cli", "web"):
            self.assertFalse(host.endpoint[field].encode("ascii") in summary.stdout, "Private marker in desktop output")

        for app, directory in (("codex", ".codex"), ("agy", ".gemini")):
            transcript(app, host.root / directory, "synthetic")
            self.assertEqual(collect(host, app), 1)
        self.assertEqual(host.invoke("telemetry.summary")["requests"], 2)
        host.stop()
        host.start()
        self.assertEqual(host.json("status")["node"]["id"], host.id)
        for app in ("codex", "agy"):
            self.assertEqual(collect(host, app), 0)
            self.assertEqual(host.invoke("telemetry.summary", {"app": app})["requests"], 1)
        self.assertEqual(host.invoke("telemetry.quota")["observations"], [])

    def check_local_adapters(self, hub, worker):
        # Read manifests only. No account actions and no native client launch.
        expected = {"runtime.status", "account.status", "account.login", "account.verify", "quota.collect"}
        local = {p["manifest"]["id"]: p for p in worker.json("plugin", "list")}
        snapshot = hub.json("--node", worker.id, "capabilities")
        remote = {p["manifest"]["id"]: p["manifest"]["capabilities"] for p in snapshot["plugins"]}
        for plugin, app in (("codex", "codex"), ("antigravity", "agy")):
            with self.subTest(adapter=plugin):
                self.assertIn(plugin, local)
                self.assertTrue(local[plugin]["builtin"])
                self.assertEqual(local[plugin]["status"], "ready")
                manifest = local[plugin]["manifest"]
                self.assertEqual((manifest["apps"], manifest["instances"]), ([app], ["default"]))
                self.assertCountEqual([c["id"] for c in manifest["capabilities"]], expected)
                self.assertTrue(all(c["visibility"] == "local" for c in manifest["capabilities"]))
                self.assertFalse(remote.get(plugin))
                self.assertFalse(BIN.with_name(f"agentdrome-{app}-managed" + BIN.suffix).exists())

    def test_worker_restarts_while_hub_offline_then_delivers_once(self):
        hub, worker = self.create("hub"), self.create("node")
        listener = "127.0.0.1:" + str(port())
        hub.pair(worker)
        worker.pair(hub, "wss://" + listener)
        hub.start("--peer-listen", listener)
        worker.start()
        until(lambda: hub.online(worker) and worker.online(hub), "initial connection", seconds=45)
        if sys.platform in ("win32", "darwin"):
            self.check_local_adapters(hub, worker)
        hub.stop()
        until(lambda: not worker.online(hub), "hub offline", seconds=45)
        transcript("codex", worker.root / ".codex", "offline")
        self.assertEqual(collect(worker, "codex"), 1)
        self.assertEqual(worker.invoke("telemetry.summary")["requests"], 1)
        worker.stop()
        worker.start()

        def pending():
            return worker.invoke("telemetry.health", app="codex")["pending"]

        self.assertEqual(pending(), 1)
        hub.start("--peer-listen", listener)
        until(lambda: hub.online(worker) and pending() == 0, "offline queue recovery", seconds=60)
        self.assertEqual(collect(worker, "codex"), 0)
        self.assertEqual(hub.invoke("telemetry.summary")["requests"], 1)
        self.assertEqual(worker.invoke("telemetry.summary")["requests"], 1)


if __name__ == "__main__":
    unittest.main()
