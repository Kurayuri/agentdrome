"""Native host, local web bundle, offline ledger and paired delivery with synthetic data."""
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parent))
sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "framework"))
if __name__ == "__main__" and "--bin" not in sys.argv:
    raise SystemExit("Pass --bin with the trusted unpacked agentdrome program")

from support import BIN, Host, http, port, until
from managed_usage import transcript
from platforms import require_native
from native_clients import PLUGINS, install_clients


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

    @unittest.skipUnless(sys.platform in ("win32", "darwin"), "service belongs to the native release")
    def test_user_service_preview_keeps_the_stopped_node_unchanged(self):
        if sys.platform == "win32":
            from windows_service_preview import check_windows_service as check_service
        else:
            from macos_service_preview import check_macos_service as check_service
        node = self.create("standalone")
        check_service(self, BIN, node)
        self.assertEqual(node.json("status")["node"]["id"], node.id)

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

    def check_manual_quota(self, host, client):
        app = client.app
        self.assertEqual(client.calls(), [])
        login = host.invoke("account.login", app=app)
        command = "codex login" if app == "codex" else "agy"
        self.assertEqual((login["command"], login["status"]), (command, "action_required"))
        self.assertIs(login["configured"], True)
        self.assertIn(f"AGENTDROME_{app.upper()}_BIN", login["message"])
        self.assertIn(f"AGENTDROME_{app.upper()}_HOME", login["message"])
        self.assertIn(" CODEX_HOME " if app == "codex" else " GEMINI_CLI_HOME ", login["message"])
        self.assertNotIn(str(host.root), login["message"])
        self.assertEqual(client.calls(), [])
        runtime = host.invoke("runtime.status", app=app)
        self.assertTrue(runtime["configured"])
        self.assertEqual(runtime["status"], "unknown" if app == "codex" else "running")
        status = host.invoke("account.status", app=app)
        self.assertEqual(status["status"], "authenticated")
        check = host.invoke("account.verify", app=app)
        self.assertEqual((check["scope"], check["status"]), ("current_login", "authenticated"))
        self.assertFalse(check["verified"])  # No managed account identity was proved.
        login_check = "login status" if app == "codex" else "login --status"
        trace = [] if app == "codex" else ["--help", "server --help", "server status"]
        trace += ["--help", "login --help", login_check] * 2
        self.assertEqual(client.calls(), trace)

        plan = host.json("invoke", "quota.collect", "--app", app)
        self.assertEqual(plan["status"], "preview")
        self.assertTrue(plan["result"]["network"])
        self.assertFalse(plan["result"]["inference"])
        self.assertEqual(client.calls(), trace)
        sample = host.json("confirm", plan["operation_id"])["result"]
        self.assertEqual((sample["app"], sample["status"]), (app, "ok"))
        self.assertEqual(sample["metrics"][0]["percent"], client.percent)
        self.assertEqual(client.calls(), trace + client.quota_commands)
        self.assertNotIn("private-fixture", json.dumps([login, runtime, status, check, plan, sample]))

    def check_nested_quota_denied(self, host, client):
        before = client.calls()
        result = host.run("invoke", "telemetry.sync", "--app", client.app, "--apply", "--input", "-",
                          stdin=json.dumps({"usage": False, "quota": True}), fail=True)
        report = json.loads(result.stdout)["result"]
        self.assertEqual((report["status"], report["quota"]["error"]), ("failed", "quota_unavailable"))
        self.assertEqual(report["quota"]["observations"], 0)
        self.assertEqual(client.calls(), before)

    @unittest.skipUnless(sys.platform in ("win32", "darwin"), "desktop-native adapter contract")
    def test_login_opt_in_quota_and_persistent_ledger(self):
        host = self.create("standalone")
        for app in PLUGINS.values():
            host.env.pop(f"AGENTDROME_{app.upper()}_BIN", None)
            guide = host.invoke("account.login", app=app)
            self.assertIs(guide["configured"], False)
            self.assertIn(f"AGENTDROME_{app.upper()}_BIN", guide["message"])
            self.assertIn("重启节点", guide["message"])
            verdict = host.invoke("account.verify", app=app)
            self.assertEqual(verdict["status"], "unavailable")
            self.assertEqual(verdict["message"], guide["message"])
            self.assertNotIn(str(host.root), guide["message"])
        clients = install_clients(host)
        for client in clients:
            transcript(client.app, host.root / "profile", "isolated")
        # Even the global schedule cannot opt a specific native client in.
        host.env.update(AGENTDROME_SYNC_SECONDS="3600", AGENTDROME_SYNC_QUOTA="1")
        host.start()
        until(lambda: host.invoke("telemetry.summary")["requests"] == len(clients), "startup usage", seconds=60)
        for client in clients:
            with self.subTest(client=client.app):
                self.check_manual_quota(host, client)
                self.check_nested_quota_denied(host, client)
        self.assertEqual(host.invoke("telemetry.quota")["observations"], [])
        jobs = host.json("collection", "jobs")["result"]["latest"]
        self.assertCountEqual([(j["app"], j["lane"]) for j in jobs], [(c.app, "usage") for c in clients])

        host.env["AGENTDROME_SYNC_SECONDS"] = "0"
        for client in clients:
            host.stop()
            host.env[client.quota_flag] = "1"
            host.start()
            for other in clients:
                if other.quota_flag not in host.env:
                    self.check_nested_quota_denied(host, other)
            before = client.calls()
            reply = host.invoke("telemetry.sync", {"usage": False, "quota": True}, app=client.app, apply=True)
            self.assertEqual((reply["status"], reply["quota"]["observations"]), ("ok", 1))
            self.assertEqual(client.calls(), before + client.quota_commands)
        rows = host.invoke("telemetry.quota")["observations"]
        self.assertCountEqual([r["app"] for r in rows], [c.app for c in clients])
        for client in clients:
            row = next(r for r in rows if r["app"] == client.app)
            self.assertEqual((row["node"], row["provider"], row["status"]), (host.id, "native", "ok"))
            self.assertEqual(row["metrics"][0]["percent"], client.percent)
            del host.env[client.quota_flag]
        self.assertNotIn("private-fixture", json.dumps(rows))
        host.stop()
        host.start()
        self.assertEqual(host.invoke("telemetry.quota")["observations"], rows)
        for client in clients:
            self.check_nested_quota_denied(host, client)

    def check_local_adapters(self, hub, worker):
        # Check both discovery and enforcement on a paired node with no client selected.
        expected = {"runtime.status", "account.status", "account.login", "account.verify", "quota.collect"}
        local = {p["manifest"]["id"]: p for p in worker.json("plugin", "list")}
        for plugin in ("routing-fixed", "kicker", "lmfpd"):
            row = local[plugin]
            self.assertEqual((row["source"], row["execution"], row["status"]),
                             ("distribution", "builtin", "ready"))
            self.assertFalse(BIN.with_name("agentdrome-" + plugin + BIN.suffix).exists())
        for plugin in ("routing-ordered", "routing-weighted"):
            self.assertNotIn(plugin, local)
            self.assertTrue(BIN.with_name("agentdrome-" + plugin + BIN.suffix).is_file())
        snapshot = hub.json("--node", worker.id, "capabilities")
        remote = {p["manifest"]["id"]: p["manifest"]["capabilities"] for p in snapshot["plugins"]}
        self.assertEqual(snapshot["node"]["id"], worker.id)
        self.assertIn("telemetry.summary", {c["id"] for c in remote["telemetry"]})
        self.assertEqual(hub.invoke("telemetry.summary", target=worker.id)["requests"], 0)
        for plugin, app in PLUGINS.items():
            with self.subTest(adapter=plugin):
                self.assertIn(plugin, local)
                self.assertTrue(local[plugin]["builtin"])
                self.assertEqual(local[plugin]["status"], "ready")
                manifest = local[plugin]["manifest"]
                self.assertEqual((manifest["apps"], manifest["instances"]), ([app], ["default"]))
                self.assertCountEqual([c["id"] for c in manifest["capabilities"]], expected)
                self.assertTrue(all(c["visibility"] == "local" for c in manifest["capabilities"]))
                self.assertFalse(remote.get(plugin))
                for capability in sorted(expected):
                    self.assertIn("forbidden", hub.invoke(capability, app=app, target=worker.id, fail=True))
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
    # Match the macOS setup guide when the test node creates its state and lock.
    if os.name == "posix":
        os.umask(0o077)
    unittest.main()
