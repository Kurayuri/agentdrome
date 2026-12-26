"""Catalogs in a disposable host. Pass --example only for a native-spec/example build."""
import sys
import tempfile
import unittest
import uuid

from support import Host


EXAMPLE = "--example" in sys.argv
if EXAMPLE:
    sys.argv.remove("--example")

DEMO = "demo-cli"
ACCOUNT = {"app": DEMO, "name": "Demo", "kind": "native", "custody": "local"}
PROVIDER = {"app": DEMO, "name": "Example", "model": "example-1",
            "protocol": "native", "base_url": ""}


class NativeCatalog(unittest.TestCase):
    def setUp(self):
        root = tempfile.TemporaryDirectory()
        self.addCleanup(root.cleanup)
        self.root = root.name
        self.host = Host(self.root, "local", "hub")

    def test_save_forms_and_inert_presets_match_the_build(self):
        expected = [
            dict(app="codex", native=True, direct="responses", proxy_only=["chat", "anthropic"]),
            dict(app="agy", native=True, direct="gemini", proxy_only=[]),
        ]
        if EXAMPLE:
            expected.append(dict(app=DEMO, native=True, direct=None, proxy_only=[]))
        plugins = {p["manifest"]["id"]: p["manifest"] for p in self.host.json("plugin", "list")}
        for plugin, capability in (("accounts", "account.save"), ("providers", "provider.save")):
            manifest = plugins[plugin]
            self.assertFalse(manifest.get("apps"))
            schema = next(c["input_schema"] for c in manifest["capabilities"]
                          if c["id"] == capability)
            self.assertEqual(schema["properties"]["app"]["enum"], [p["app"] for p in expected])
            self.assertEqual(schema["x-native-apps"], expected)
        presets = self.host.invoke("provider.presets")["presets"]
        self.assertEqual([(p["app"], p["protocol"]) for p in presets],
                         [(a["app"], protocol) for a in expected
                          for protocol in ("native", a["direct"]) if protocol])

    def test_no_api_keys_hub_or_automatic_assignment(self):
        bad = [{"custody": "hub"}, {"nodes": [str(uuid.uuid4())]}, {"api_key": "synthetic"},
               {"kind": "api_key", "api_key": "synthetic"},
               {"kind": "api_key", "custody": "hub", "api_key": "synthetic"}]
        if not EXAMPLE:
            bad.append({})
        for changes in bad:
            self.host.invoke("account.save", {**ACCOUNT, **changes}, apply=True, fail=True)
        for protocol in ("responses", "chat", "gemini", "anthropic"):
            row = dict(PROVIDER, protocol=protocol, base_url="https://example.invalid")
            self.host.invoke("provider.import", {"schema": 1, "records": [row]},
                             apply=True, fail=True)
        if not EXAMPLE:
            self.host.invoke("provider.import", {"schema": 1, "records": [PROVIDER]},
                             apply=True, fail=True)
        self.assertEqual(self.host.invoke("account.list")["accounts"], [])
        self.assertEqual(self.host.invoke("provider.list")["providers"], [])

    @unittest.skipUnless(EXAMPLE, "requires native-spec/example")
    def test_native_only_lifecycle_without_private_state(self):
        invoke = self.host.invoke
        account = invoke("account.save", ACCOUNT, apply=True)
        self.assertEqual(account["status"], "login_required")
        invoke("account.assign", {"action": "grant", "ids": [account["id"]],
                                  "nodes": [str(uuid.uuid4())]}, apply=True, fail=True)
        self.assertEqual(invoke("account.topology")["accounts"], [])
        saved = dict(PROVIDER, account_id=account["id"])
        for change in ({"base_url": "https://example.invalid"}, {"protocol": "chat"},
                       {"protocol": "gemini"}, {"balance_method": "deepseek"}):
            invoke("provider.save", {**saved, **change}, apply=True, fail=True)
        item = invoke("provider.save", saved, apply=True)
        self.assertEqual(invoke("provider.get", {"id": item["id"]}, app=DEMO), item)
        invoke("provider.save", dict(saved, id=item["id"], model="example-2"), apply=True)
        restored = invoke("provider.revert", {"id": item["id"], "revision": 1}, apply=True)
        self.assertEqual(restored, dict(item, revision=3))
        other = invoke("account.save", dict(ACCOUNT, app="codex"), apply=True)
        duplicate = invoke("provider.copy", {"id": item["id"], "account_id": other["id"]},
                           apply=True)
        self.assertEqual((duplicate["app"], duplicate["protocol"]), ("codex", "native"))
        direct = invoke("account.save", dict(ACCOUNT, app="codex", kind="api_key",
                                               api_key="synthetic"), apply=True)
        api = invoke("provider.save", dict(PROVIDER, app="codex", protocol="responses",
                                          account_id=direct["id"]), apply=True)
        invoke("provider.copy", {"id": api["id"], "account_id": account["id"]},
               apply=True, fail=True)
        bundle = invoke("provider.export", {"ids": [item["id"]]})
        self.assertEqual(bundle, {"schema": 1, "records": [PROVIDER]})
        dest = Host(self.root, "restore", "standalone")
        self.assertEqual(dest.invoke("provider.import", bundle, apply=True)["inserted"], 1)
        inactive, = dest.invoke("account.list")["accounts"]
        self.assertEqual((inactive["app"], inactive["kind"], inactive["custody"],
                          inactive["status"]), (DEMO, "native", "local", "login_required"))


if __name__ == "__main__":
    unittest.main()
