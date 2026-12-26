#!/usr/bin/env python3
"""Host boundaries with disposable plugin executables and private state."""
from concurrent.futures import ThreadPoolExecutor
import hashlib
import json
import secrets
import tempfile
import unittest

from support import Host, http


def probe(manifest):
    return '''#!/usr/bin/env python3
import json, os, sys
frame = json.loads(input())
def emit(**payload):
    print(json.dumps(dict(jsonrpc="2.0", id=1, **payload)), flush=True)
if frame["method"] == "manifest":
    emit(result=''' + repr(manifest) + ''')
else:
    call = frame["params"]
    action = call["input"]["action"]
    if action == "crash":
        print("private stderr", file=sys.stderr)
        sys.exit(17)
    if action == "callback":
        print(json.dumps(dict(jsonrpc="2.0", id=2, method="host.call",
            params=dict(capability="provider.references", input=dict(account_id="fixture")))), flush=True)
        reply = json.loads(input())
        emit(result={"accepted": reply.get("result",{}).get("count")==0})
    elif action == "bad-response":
        emit(result={"accepted":"not-a-boolean"})
    else:
        emit(result={"accepted": "UNRELATED_SECRET" not in os.environ})
'''


class HostTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.host = Host(temp.name, "workbench", "standalone")
        self.addCleanup(self.host.stop)

    def test_isolated_install_repair_and_grants(self):
        host = self.host
        host.env["UNRELATED_SECRET"] = "not-inherited"
        host.start()
        info = host.json("plugin", "list")
        expected = {"accounts", "providers", "codex", "antigravity", "pricing", "litellm", "callers", "kicker", "lmfpd", "reader",
                    "usage", "telemetry", "sync", "gateway", "proxy", "importer", "quota", "balance", "analysis", "session-migration",
                    "mcp", "resources", "projects", "presets", "models", "routing-fixed", "simulation", "display", "account-manual"}
        self.assertEqual({item["manifest"]["id"] for item in info}, expected)
        self.assertTrue(all(p["builtin"] and p["status"] == "ready" for p in info))
        probe_file = host.root / "probe"
        manifest = {"name": "Probe", "id": "probe", "version": "1", "protocol": 1,
                    "requires": ["provider.references"], "capabilities": [{
            "id": "probe.inspect", "title": "Probe", "effect": "read",
            "input_schema": {"type": "object", "required": ["action"]},
            "output_schema": {"type": "object", "required": ["accepted"],
                              "properties": {"accepted": {"type": "boolean"}}},
        }]}
        for invalid in [{"protocol": 20}, {"id": "../invalid"}, {"capabilities": [
                {"id": "account.resolve", "title": "invalid schema", "effect": "write"}]}]:
            probe_file.write_text(probe({**manifest, **invalid}))
            host.run("plugin", "install", probe_file, "--trust", fail=True)
        probe_file.write_text(probe(manifest))
        host.run("plugin", "install", probe_file, fail=True)
        info = host.json("plugin", "install", probe_file, "--trust")
        self.assertFalse(info["enabled"])
        self.assertEqual(info["missing_grants"], ["provider.references"])
        host.json("plugin", "enable", "probe", "--apply")
        self.assertTrue(host.invoke("probe.inspect", {"action": "env"})["accepted"])
        self.assertFalse(host.invoke("probe.inspect", {"action": "callback"})["accepted"])
        host.run("plugin", "authorize", "probe", "--allow", "undeclared", "--apply", fail=True)
        grant = ["plugin", "authorize", "probe", "--allow", "provider.references"]
        self.assertEqual(host.json(*grant)["status"], "preview")
        self.assertFalse(host.invoke("probe.inspect", {"action": "callback"})["accepted"])
        host.json(*grant, "--apply")
        self.assertTrue(host.invoke("probe.inspect", {"action": "callback"})["accepted"])
        self.assertIn("invalid_request", host.invoke("probe.inspect", fail=True))
        self.assertIn("plugin_protocol", host.invoke("probe.inspect", {"action": "bad-response"}, fail=True))
        err = host.invoke("probe.inspect", {"action": "crash"}, fail=True)
        self.assertNotIn("private stderr", err)
        self.assertIn("plugin_protocol", err)
        self.assertEqual(host.invoke("provider.list")["providers"], [])
        checksum = hashlib.sha256(probe_file.read_bytes()).hexdigest()
        installed = host.home / "installed" / checksum
        installed.write_text("#!/bin/sh\nexit 1\n")
        self.assertIn("plugin_unavailable", host.invoke("probe.inspect", {"action": "env"}, fail=True))
        host.stop()
        failed = next(p for p in host.json("plugin", "list") if p["manifest"]["id"] == "probe")
        self.assertEqual(failed["status"], "failed")
        repaired = host.json("plugin", "install", probe_file, "--trust")
        self.assertEqual(repaired["status"], "ready")
        self.assertTrue(host.invoke("probe.inspect", {"action": "callback"})["accepted"])
        host.json("plugin", "authorize", "probe", "--apply")
        self.assertFalse(host.invoke("probe.inspect", {"action": "callback"})["accepted"])
        host.run("plugin", "uninstall", "probe", "--apply", fail=True)
        host.json("plugin", "disable", "probe", "--apply")
        host.json("plugin", "uninstall", "probe", "--apply")
        self.assertTrue((host.home / "data/probe").is_dir())

    def test_scoped_bindings_and_ledger_cannot_split(self):
        host = self.host
        host.quota_plugin()
        route = ["plugin", "bind", "runtime.status", "codex"]
        result = host.json(*route, "--apply")["result"]
        self.assertEqual(result["binding"]["app"], "codex")
        self.assertEqual(host.invoke("runtime.status", app="agy")["app"], "agy")
        group = host.json("plugin", "bind", "provider.activate", "antigravity", "--apply")["result"]
        self.assertEqual({b["capability"] for b in group["bindings"]},
                         {"provider.activate", "provider.deactivate", "provider.selection", "provider.rollback",
                          "instance.list", "instance.save", "instance.remove",
                          "runtime.launch", "runtime.transcripts"})
        self.assertFalse(group["migrates_data"])
        host.run("plugin", "bind", "telemetry.summary", "telemetry", "--apply", fail=True)
        host.run("plugin", "unbind", "telemetry.import", "telemetry", "--apply", fail=True)
        host.json("plugin", "disable", "sample-quota", "--apply")
        # The disabled implementation is pinned. No provider query is allowed as a fallback.
        self.assertIn("unavailable", host.invoke("quota.collect", app="codex", fail=True))
        host.run("plugin", "uninstall", "sample-quota", "--apply", fail=True)
        host.json("plugin", "unbind", "quota.collect", "sample-quota", "--app", "codex", "--apply")
        host.json("plugin", "uninstall", "sample-quota", "--apply")
        before = len(host.json("plugin", "list"))
        host.run("plugin", "uninstall", "codex", "--apply", fail=True)
        self.assertEqual(before, len(host.json("plugin", "list")))

    def test_global_catalogs_and_app_queues(self):
        host = self.host
        groups = host.json("capabilities")["groups"]
        for member, plugin in [("account.list", "accounts"), ("provider.save", "providers"),
                               ("pricing.quote", "pricing")]:
            family = next(g for g in groups if member in g["members"])
            self.assertEqual(family["scope"], "global")
            args = ("plugin", "bind", member, plugin)
            for target in [("--app", "codex"), ("--instance", "default")]:
                failure = host.run(*args, *target, "--apply", fail=True)
                self.assertIn("invalid_request", failure.stderr)
            if plugin == "accounts":
                host.run(*args, "--apply", fail=True)
                host.run("plugin", "unbind", member, plugin, "--apply", fail=True)
                caps = host.json("capabilities")
                self.assertLessEqual(set(family["members"]), set(caps["requires_transfer"]))
                bindings = [b for b in caps["bindings"] if b["plugin"] == plugin]
                self.assertEqual({b["capability"] for b in bindings}, set(family["members"]))
                continue
            preview = host.json(*args)["result"]
            self.assertEqual(preview, host.json(*args, "--apply")["result"])
            self.assertEqual({b["capability"] for b in preview["bindings"]}, set(family["members"]))
            self.assertTrue(all(not b["app"] and not b["instance"] for b in preview["bindings"]))
        self.assertEqual(host.invoke("account.list"), host.invoke("account.list", app="codex"))
        self.assertEqual(host.invoke("provider.list"), host.invoke("provider.list", app="agy"))
        sync = ("plugin", "bind", "telemetry.health", "sync", "--app", "agy")
        host.run(*sync, "--instance", "desktop", "--apply", fail=True)
        rows = host.json(*sync, "--apply")["result"]["bindings"]
        self.assertIn("telemetry.ack", [b["capability"] for b in rows])
        self.assertTrue(all(b["instance"] == "default" and b["app"] == "agy" for b in rows))
        self.assertEqual(host.invoke("telemetry.health", app="codex")["pending"], 0)

    def test_partial_groups_never_become_automatic_routes(self):
        host = self.host
        # Exercise auto-selection with no explicit owner. Fresh homes are
        # initialized with the complete offline catalog group bound.
        host.json("plugin", "unbind", "pricing.quote", "litellm", "--apply")
        host.json("plugin", "disable", "litellm", "--apply")
        pricing = next(p["manifest"] for p in host.json("plugin", "list") if p["manifest"]["id"] == "pricing")

        def install(plugin, members, apps=()):
            caps = [c for c in pricing["capabilities"] if c["id"] in members]
            # An unrelated capability in a partial plugin stays usable.
            caps.append({"id": plugin + ".ping", "title": "Ping", "effect": "read"})
            manifest = {**pricing, "id": plugin, "apps": list(apps), "capabilities": caps}
            exe = host.root / plugin
            exe.write_text("""#!/usr/bin/env python3
import json
message = json.loads(input())
manifest = """ + repr(manifest) + """
result = manifest if message["method"] == "manifest" else {"rates":{},"records":[],"source":manifest["id"]}
print(json.dumps(dict(jsonrpc="2.0", id=message["id"], result=result)))
""")
            info = host.json("plugin", "install", exe, "--trust")
            host.json("plugin", "enable", plugin, "--apply")
            self.assertEqual(host.invoke(plugin + ".ping")["source"], plugin)
            return info

        complete = ["pricing.list", "pricing.save", "pricing.quote"]
        for plugin, members, apps in [("table", complete[:2], []), ("quote", complete[2:], []),
                                      ("scoped", complete, ["codex"])]:
            info = install(plugin, members, apps)
            self.assertIn("能力组不可用", info["error"])
            self.assertEqual([c["id"] for c in info["manifest"]["capabilities"]], [plugin + ".ping"])
            host.run("plugin", "bind", members[0], plugin, "--apply", fail=True)
        self.assertEqual(host.invoke("pricing.list"), {"rates": {}})
        host.json("plugin", "disable", "pricing", "--apply")
        self.assertIn("unavailable", host.invoke("pricing.list", fail=True))
        self.assertIn("unavailable", host.invoke("pricing.quote", {"records":[]}, app="codex", fail=True))
        install("complete", complete)
        self.assertEqual(host.invoke("pricing.list")["source"], "complete")
        self.assertEqual(host.invoke("pricing.quote", {"records":[]}, app="agy")["source"], "complete")
        host.json("plugin", "enable", "pricing", "--apply")
        self.assertIn("ambiguous", host.invoke("pricing.list", fail=True))
        host.json("plugin", "bind", "pricing.save", "complete", "--apply")
        self.assertEqual(host.invoke("pricing.quote", {"records":[]}, app="codex")["source"], "complete")

    def test_failed_role_change_is_atomic(self):
        node = Host(self.host.root, "primary", "node")
        hub = Host(self.host.root, "central", "hub")
        node.pair(hub, "wss://127.0.0.1:7848")
        node.run("init", "--role", "hub", "--name", "wrong", fail=True)
        actual = node.json("capabilities")["node"]
        self.assertEqual((actual["name"], actual["role"]), ("primary", "node"))

    def test_one_shot_commands_serialize_across_processes(self):
        host = self.host
        def create(index):
            body = {"app":"codex", "kind":"native", "custody":"local", "name":str(index)}
            return host.invoke("account.save", body, apply=True)["id"]
        with ThreadPoolExecutor(max_workers=6) as pool:
            ids = set(pool.map(create, range(6)))
        self.assertEqual(len(ids), 6)
        self.assertEqual(ids, {a["id"] for a in host.invoke("account.list")["accounts"]})

    def test_foreign_marker_is_not_removed(self):
        marker = self.host.home / "endpoint.json"
        marker.write_text('{"other":"fixture"}')
        self.host.run("nodes", fail=True)
        self.assertEqual(marker.read_text(), '{"other":"fixture"}')

    def test_repairing_does_not_reassign_access_to_a_new_certificate(self):
        hub = Host(self.host.root, "central", "hub")
        worker = Host(self.host.root, "first", "node")
        replacement = Host(self.host.root, "second", "node")
        public = hub.root / "worker.json"
        export = worker.json("pair", "export", str(public))
        hub.run("pair", "add", public, "--fingerprint", "0" * 64, fail=True)
        hub.json("pair", "add", public, "--fingerprint", export["fingerprint"])
        hub.json("pair", "remove", worker.id)
        new_public = hub.root / "other.json"
        replacement.json("pair", "export", new_public)
        changed = json.loads(new_public.read_text())
        changed["id"] = worker.id
        new_public.write_text(json.dumps(changed))
        hub.run("pair", "add", new_public, fail=True)
        self.assertEqual(len(hub.json("nodes")), 1)
        self.assertIn("invalid_request", hub.invoke("account.save", {
            "app": "codex", "custody": "hub", "kind": "api_key",
            "name": "synthetic", "api_key": "synthetic", "nodes": [worker.id]}, fail=True))
        hub.json("pair", "add", public)
        self.assertEqual(len(hub.json("nodes")), 2)

    def test_partial_run_is_reported_and_audited(self):
        host = self.host
        host.run("plugin", "disable", "litellm", "--apply")
        # No active native CLI exists in the test home. A successful empty
        # usage scan may not disguise an unavailable required quota lane.
        run = host.run("invoke", "telemetry.sync", "--app", "codex", "--apply", fail=True)
        detail = json.loads(run.stdout)["result"]
        self.assertIn(detail["status"], ("partial", "failed"))
        audit = host.json("audit")["entries"]
        self.assertEqual(audit[0]["status"], detail["status"])
        self.assertEqual(audit[0]["operation"], audit[1]["operation"])
        self.assertNotEqual(audit[0]["id"], audit[1]["id"])

    def test_local_console_auth_stale_and_audit(self):
        host = self.host.start()
        token = host.endpoint["web"]
        self.assertEqual(http(host.base, "/api/v1/snapshot")[0], 401)
        self.assertEqual(http(host.base, "/api/v1/snapshot", host.endpoint["cli"])[0], 401)
        self.assertEqual(http(host.base, "/internal", token, {})[0], 401)
        self.assertEqual(http(host.base, "/internal", host.endpoint["cli"], {},
                              {"Origin": host.base})[0], 401)
        self.assertEqual(http(host.base, "/api/v1/snapshot", token)[0], 200)
        self.assertEqual(http(host.base, "/api/v1/invoke", token,
                              {"capability": "account.resolve"})[0], 403)
        self.assertEqual(http(host.base, "/api/v1/invoke", token,
                              {"capability": "plugin.authorize"})[0], 403)
        self.assertEqual(http(host.base, "/api/v1/invoke", token,
                              {"capability": "account.save", "phase": "apply"})[0], 400)
        secret = "synthetic-" + secrets.token_hex(24)
        data = {"app": "codex", "name": "fixture", "kind": "api_key", "custody": "local", "api_key": secret}
        body = {"capability": "account.save", "input": data}
        status, headers, preview = http(host.base, "/api/v1/invoke", token, body)
        self.assertEqual(status, 200)
        self.assertEqual(headers.get("Cache-Control"), "no-store")
        self.assertNotIn(secret, preview.decode())
        self.assertFalse((host.home / "data/accounts/accounts.sqlite3").exists())
        approval = {"operation_id": json.loads(preview)["operation_id"]}
        host.run("confirm", approval["operation_id"], fail=True)
        result = http(host.base, "/api/v1/confirm", token, approval)
        self.assertEqual(result[0], 200)
        self.assertEqual(http(host.base, "/api/v1/confirm", token, approval)[0], 409)
        data["id"] = json.loads(result[2])["result"]["id"]
        del data["api_key"]
        data["name"] = "approved later"
        pending = json.loads(http(host.base, "/api/v1/invoke", token, body)[2])
        host.invoke("account.save", {**data, "name": "newer"}, apply=True)
        confirm = {"operation_id": pending["operation_id"]}
        self.assertEqual(http(host.base, "/api/v1/confirm", token, confirm)[0], 409)
        self.assertEqual(host.invoke("account.list")["accounts"][0]["name"], "newer")
        self.assertNotIn(secret, json.dumps(host.json("audit")))
        self.assertNotIn(secret, json.dumps(host.json("capabilities")))
        vault = host.home / "data/accounts"
        self.assertEqual((vault / "vault.key").stat().st_mode & 0o077, 0)
        self.assertTrue(all(secret.encode() not in p.read_bytes() for p in vault.iterdir() if p.is_file()))
        host.stop()
        self.assertFalse((host.home / "endpoint.json").exists())
        host.start()
        self.assertEqual(http(host.base, "/api/v1/snapshot", token)[0], 401)

    def test_bundled_web_files(self):
        host = self.host.start()
        code, _, entry = http(host.base, "/")
        self.assertEqual(code, 200)
        self.assertIn(b"Agentdrome", entry)
        self.assertIn(b"/assets/", entry)
        self.assertNotIn(host.endpoint["web"].encode(), entry)

    def test_external_vault_file_is_required_and_never_silently_changed(self):
        host=self.host
        file=host.root / "external-key"
        host.env["AGENTDROME_VAULT_KEY_FILE"] = str(file)
        entry={"name": "key", "kind":"api_key", "app":"codex", "custody":"local",
               "api_key":"synthetic-"+secrets.token_hex(16)}
        host.invoke("account.save", entry, apply=True, fail=True)
        self.assertFalse(file.exists())
        original=secrets.token_bytes(32)
        file.write_bytes(original)
        file.chmod(0o600)
        account=host.invoke("account.save",entry,apply=True)
        self.assertFalse((host.home / "data/accounts/vault.key").exists())
        file.write_bytes(secrets.token_bytes(32))
        host.invoke("account.save", entry, apply=True, fail=True)
        self.assertEqual(len(host.invoke("account.list")["accounts"]),1)
        file.write_bytes(original)
        host.invoke("account.save",{**entry,"id":account["id"]},apply=True)
        file.chmod(0o644)
        host.invoke("account.save",entry,apply=True,fail=True)


if __name__ == "__main__":
    unittest.main()
