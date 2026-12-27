"""Provider lifecycle, rollback and model discovery using only temporary homes."""
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import tempfile
import threading
import unittest

from native import CodexServer
from support import Host


SECRET = "synthetic-provider-key"


def serve(case, server):
    thread = threading.Thread(target=server.serve_forever, args=(0.02,), daemon=True)
    thread.start()
    case.addCleanup(server.server_close)
    case.addCleanup(thread.join, 2)
    case.addCleanup(server.shutdown)


class Models(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_GET(self):
        gemini = self.path.startswith("/team/v1beta/models")
        auth = (self.headers.get("x-goog-api-key") == SECRET if gemini
                else self.headers.get("authorization") == "Bearer " + SECRET)
        self.server.requests.append((self.path, auth))
        status = self.server.status if auth else 403
        if status != 200:
            body = {"error": SECRET}
        elif gemini:
            body = {"models": [{"name": "models/first", "inputTokenLimit": 1234,
                                "supportedGenerationMethods": ["generateContent", "unknown"]}]}
            if "pageToken" not in self.path:
                body["nextPageToken"] = "next"
            else:
                body = {"models": [{"name": "models/second"}]}
        else:
            body = {"data": [{"id": "vendor/original", "capabilities": {"vision": True},
                              "description": SECRET, "context_window": 4096}]}
        payload = json.dumps(body).encode()
        self.send_response(status)
        if status == 302:
            self.send_header("Location", "/no-redirect")
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)


class Providers(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.temp = tmp.name
        self.host = Host(self.temp, "source", "standalone")
        self.accounts = {}
        for app in ("codex", "agy"):
            self.accounts[app] = self.host.invoke("account.save", {
                "name": app + " key", "app": app, "kind": "api_key", "custody": "local",
                "api_key": SECRET,
            }, apply=True)

    def save(self, name, app="codex", **other):
        protocol = "gemini" if app == "agy" else "responses"
        data = {"name": name, "model": "configured", "app": app, "protocol": protocol,
                "base_url": "https://example.invalid", "account_id": self.accounts[app]["id"]}
        return self.host.invoke("provider.save", {**data, **other}, apply=True)

    def test_portable_import_is_inactive_idempotent_and_strict(self):
        presets = self.host.invoke("provider.presets")["presets"]
        self.assertEqual({p["protocol"] for p in presets}, {"native", "responses", "gemini"})
        item = self.save("Alpha", balance_method="deepseek")
        other = self.save("Beta")
        self.assertEqual([p["name"] for p in self.host.invoke("provider.list", {
            "sort": "name", "descending": True})["providers"]], ["Beta", "Alpha"])
        self.assertEqual(self.host.invoke("provider.list", {"query": "ALP"})["providers"], [item])
        copy = self.host.invoke("provider.copy", {"id": item["id"], "name": "Gamma",
            "account_id": self.accounts["agy"]["id"], "model": "sample"}, apply=True)
        self.assertEqual((copy["protocol"], copy["app"]), ("gemini", "agy"))
        self.assertNotIn("balance_method", copy)
        self.assertEqual(copy["account_id"], self.accounts["agy"]["id"])
        bundle = self.host.invoke("provider.export", {"ids": [item["id"], copy["id"]]})
        self.assertEqual(len(bundle["records"]), 2)
        for s in [SECRET, other["name"], "account_id", "balance_method", self.accounts["codex"]["id"]]:
            self.assertNotIn(s, json.dumps(bundle))
        dest = Host(self.temp, "destination", "standalone")
        review = dest.invoke("provider.import", bundle)
        self.assertEqual(review["insert"], 2)
        self.assertEqual(dest.invoke("provider.list")["providers"], [])
        self.assertEqual(dest.invoke("provider.import", bundle, apply=True)["inserted"], 2)
        self.assertEqual(dest.invoke("provider.import", bundle, apply=True)["skipped"], 2)
        accounts = dest.invoke("account.list")["accounts"]
        self.assertEqual([a["status"] for a in accounts], ["unavailable"] * 2)
        bad = {**bundle, "records": [dict(bundle["records"][0], api_key=SECRET)]}
        failure = dest.invoke("provider.import", bad, apply=True, fail=True)
        self.assertNotIn(SECRET, failure)
        self.assertEqual(len(dest.invoke("provider.list")["providers"]), 2)

    def test_restore_issues_new_revision_and_rechecks_account(self):
        before = self.save("one")
        edited = self.save("two", id=before["id"], model="revised")
        backups = self.host.invoke("provider.history", {"id": before["id"]})["backups"]
        self.assertEqual(backups[0]["provider"], before)
        self.assertEqual(backups[0]["reason"], "save")
        target = {"id": before["id"], "revision": 1}
        plan = self.host.invoke("provider.revert", target)
        self.assertEqual(plan["previous"], edited)
        self.assertEqual(plan["next"]["revision"], 3)
        restored = self.host.invoke("provider.revert", target, apply=True)
        self.assertEqual(restored, dict(before, revision=3))
        self.host.invoke("provider.remove", {"id": before["id"]}, apply=True)
        self.assertEqual(self.host.invoke("provider.list")["providers"], [])
        restored = self.host.invoke("provider.revert", target, apply=True)
        self.assertEqual(restored, dict(before, revision=4))
        self.assertEqual(self.host.invoke("provider.list")["retired"], [])
        self.assertNotIn(SECRET, json.dumps(self.host.invoke("provider.history")))

    def test_managed_switch_preserves_settings_and_stale_backup_is_rejected(self):
        first = self.save("first", "agy")
        second = self.save("second", "agy")
        self.host.invoke("provider.activate", {"provider_id": first["id"]}, app="agy", apply=True)
        active = self.host.invoke("provider.selection", app="agy")
        self.assertEqual(active["active"]["provider_id"], first["id"])
        file = next((self.host.home / "data/antigravity").rglob("settings.json"))
        settings = {**json.loads(file.read_text()), "mcpServers": {"keep": {"command": "sample"}}}
        file.write_text(json.dumps(settings, indent=4))
        original = file.read_bytes()
        second_result = self.host.invoke("provider.activate", {"provider_id": second["id"]},
                                         app="agy", apply=True)
        rollback = {"id": second_result["backup_id"]}
        self.assertEqual(self.host.invoke("provider.rollback", rollback,
                                         app="agy", apply=True)["status"], "verified")
        self.assertEqual(file.read_bytes(), original)
        self.assertEqual(self.host.invoke("provider.selection", app="agy")["active"], active["active"])
        self.host.invoke("provider.rollback", rollback, app="agy", apply=True, fail=True)
        removed = self.host.invoke("provider.deactivate", app="agy", apply=True)
        self.save("edited", "agy", id=first["id"])
        self.host.invoke("provider.rollback", {"id": removed["backup_id"]}, app="agy", apply=True, fail=True)
        self.assertIsNone(self.host.invoke("provider.selection", app="agy")["active"])

    def test_codex_official_patch_roundtrip_and_drift(self):
        rpc = CodexServer(self.host.root)
        serve(self, rpc)
        rpc.config.update(model="previous", model_provider="openai", mcp_servers={"keep": {"enabled": True}})
        cli = self.host.root / "mock-codex"
        cli.write_text('''#!/usr/bin/python3
import json, pathlib, sys
assert sys.argv[1:] == ["app-server", "daemon", "version"]
print(json.dumps({"status":"running","socketPath":str(pathlib.Path(__file__).parent / "rpc.sock"),
                  "appServerVersion":"0.180.0"}))
''')
        cli.chmod(0o700)
        p = self.save("route")
        target = {"provider_id": p["id"]}
        plan = self.host.invoke("provider.activate", target, app="codex")
        self.assertEqual(plan["changes"]["model"], {"before": "previous", "after": "configured"})
        self.assertEqual(rpc.writes, 0)
        result = self.host.invoke("provider.activate", target, app="codex", apply=True)
        self.assertEqual(rpc.writes, 1)
        rollback = {"id": result["backup_id"]}
        rpc.config["mcp_servers"]["user-added"] = {"enabled": True}
        rpc.config["model"] = "manual-edit"
        self.host.invoke("provider.rollback", rollback, app="codex", apply=True, fail=True)
        self.assertEqual(rpc.writes, 1)
        rpc.config["model"] = "configured"
        review = self.host.invoke("provider.rollback", rollback, app="codex")
        self.assertNotIn(str(self.host.root), json.dumps(review))
        definition = rpc.config["model_providers"][rpc.config["model_provider"]]
        before_url = definition["base_url"]
        definition["base_url"] += "?key=synthetic_do_not_store"
        self.host.invoke("provider.activate", target, app="codex", apply=True, fail=True)
        self.assertEqual(rpc.writes, 1)
        definition["base_url"] = before_url
        restored = self.host.invoke("provider.rollback", rollback, app="codex", apply=True)
        self.assertEqual(restored["status"], "verified")
        self.assertEqual(rpc.writes, 2)
        self.assertEqual((rpc.config["model"], rpc.config["model_provider"]), ("previous", "openai"))
        self.assertTrue(rpc.config["mcp_servers"]["user-added"]["enabled"])
        self.assertEqual(rpc.errors, [])

    def test_discovery_keeps_vendor_protocol_and_aliases_and_never_follows_redirects(self):
        self.fixture = ThreadingHTTPServer(("127.0.0.1", 0), Models)
        self.fixture.requests = []
        self.fixture.status = 200
        serve(self, self.fixture)
        base = f"http://127.0.0.1:{self.fixture.server_port}/team"
        first = self.save("First", base_url=base + "/v1")
        second = self.save("Second", "agy", base_url=base)
        target = {"provider_id": first["id"]}
        plan = self.host.invoke("provider.probe", target)
        self.assertEqual(plan["method"], "GET")
        self.assertFalse(plan["inference"])
        self.assertEqual(self.host.invoke("model.list")["total"], 2)
        self.assertEqual(self.fixture.requests, [])
        self.assertEqual(self.host.invoke("provider.probe", target, apply=True)["status"], "ok")
        self.assertEqual(self.host.invoke("model.list")["total"], 2)
        self.assertEqual(self.host.invoke("model.discover", target, apply=True)["models"], 1)
        self.assertEqual(self.host.invoke("model.discover", {"provider_id": second["id"]},
                                         apply=True)["models"], 2)
        for p, raw in [(first, "vendor/original"), (second, "models/first")]:
            self.host.invoke("model.alias", {"provider_id": p["id"], "model_id": raw,
                                              "alias": "common"}, apply=True)
        catalog = self.host.invoke("model.list", {"query": "common"})
        self.assertFalse(catalog["failover"])
        self.assertEqual(catalog["total"], 2)
        self.assertEqual(len(catalog["groups"]), 1)
        page = self.host.invoke("model.list", {"query": "common", "limit": 1})
        self.assertTrue(page["has_more"])
        self.assertEqual(page["groups"][0]["total"], 2)
        self.assertEqual(len(page["groups"][0]["members"]), 1)
        members = catalog["groups"][0]["members"]
        self.assertEqual({m["model_id"] for m in members}, {"vendor/original", "models/first"})
        self.assertEqual({m["protocol"] for m in catalog["models"]}, {"responses", "gemini"})
        self.assertNotIn(SECRET, json.dumps(catalog))
        self.assertTrue(all(allowed for _, allowed in self.fixture.requests))
        self.assertEqual(self.fixture.requests[-1], ("/team/v1beta/models?pageToken=next", True))
        self.fixture.status = 302
        outcome = self.host.invoke("model.discover", target, apply=True)
        self.assertEqual(outcome["status"], "upstream_error")
        self.assertNotIn("/no-redirect", [path for path, _ in self.fixture.requests])
        self.assertEqual(self.host.invoke("model.list", {"query": "common"}), catalog)
        self.assertNotIn(SECRET.encode(), (self.host.home / "data/models/models.sqlite3").read_bytes())
        self.save("First", id=first["id"], model="other", base_url=base + "/v1")
        self.assertEqual(self.host.invoke("model.list", {"query": "common"})["total"], 1)


if __name__ == "__main__":
    unittest.main()
