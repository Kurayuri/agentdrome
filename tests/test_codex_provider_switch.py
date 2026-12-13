import copy
import importlib.util
import json
from pathlib import Path
import sqlite3
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
SPEC = importlib.util.spec_from_file_location("provider_switch", ROOT / "scripts/codex_provider_switch.py")
switch = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(switch)
FAKE_KEY = "test-placeholder-not-a-real-key"


def provider():
    return {"id": "id-a", "name": "Example", "ccCurrent": False, "meta": {}, "settings": {
        "auth": {"OPENAI_API_KEY": FAKE_KEY},
        "config": 'model="example-model"\nmodel_provider="custom"\n'
                  '[model_providers.custom]\nname="Example"\nbase_url="https://example.invalid/v1"\n'
                  'wire_api="responses"\nrequires_openai_auth=true\n',
    }}


class FakeClient:
    def __init__(self):
        self.config = {"model_provider": "openai", "model": "old", "features": {"memories": True}}
        self.layers = [{"name": {"type": "user", "file": "/isolated/config.toml"},
                        "version": "version-before", "config": {}}]
        self.requirements = None
        self.calls = []
        self.write_status = "ok"
        self.fail_write = False
        self.ignore_write = False

    def request(self, method, params):
        self.calls.append((method, params))
        if method == "config/read":
            return {"config": copy.deepcopy(self.config), "layers": self.layers}
        if method == "configRequirements/read":
            return {"requirements": self.requirements}
        if method == "config/batchWrite":
            if self.fail_write:
                raise RuntimeError(FAKE_KEY)
            if not self.ignore_write:
                for edit in params["edits"]:
                    parts = edit["keyPath"].split(".")
                    target = self.config
                    for part in parts[:-1]:
                        target = target.setdefault(part, {})
                    target[parts[-1]] = copy.deepcopy(edit["value"])
            return {"status": self.write_status, "version": "version-after"}
        raise AssertionError("Unexpected RPC method")


class ProviderSwitchTests(unittest.TestCase):
    def test_api_key_is_scoped_to_provider_and_not_public(self):
        plan = switch.plan_provider(provider())
        definition = plan["edits"][0]["value"]
        self.assertEqual(definition["experimental_bearer_token"], FAKE_KEY)
        self.assertFalse(definition["requires_openai_auth"])
        self.assertNotIn(FAKE_KEY, json.dumps(switch.public_plan(plan)))
        self.assertNotIn(FAKE_KEY, json.dumps(switch.provider_summaries([provider()])))

    def test_unsupported_providers_fail_before_any_rpc(self):
        variants = []
        for mutation in (lambda p: p["settings"]["auth"].update(tokens={"refresh_token": "fake"}),
                         lambda p: p["meta"].update(apiFormat="openai_chat"),
                         lambda p: p["settings"].update(modelCatalog={"models": []}),
                         lambda p: p["settings"]["auth"].clear()):
            record = provider()
            mutation(record)
            variants.append(record)
        for record in variants:
            with self.subTest(record=record["meta"]):
                with self.assertRaises(switch.SwitchError):
                    switch.plan_provider(record)

    def test_environment_auth_and_credential_url_rejected(self):
        for addition in ('env_key="OTHER_KEY"\n', 'auth={type="custom"}\n'):
            record = provider()
            record["settings"]["config"] += addition
            with self.assertRaises(switch.SwitchError):
                switch.plan_provider(record)
        record = provider()
        record["settings"]["config"] = record["settings"]["config"].replace(
            "https://example.invalid/v1", "https://user:secret@example.invalid/v1")
        with self.assertRaises(switch.SwitchError) as caught:
            switch.plan_provider(record)
        self.assertNotIn("secret", str(caught.exception))

    def test_name_ambiguity_and_exact_id_precedence(self):
        first, second = provider(), provider()
        second["id"] = "id-b"
        with self.assertRaises(switch.SwitchError):
            switch.resolve_provider([first, second], "Example")
        self.assertEqual(switch.resolve_provider([first, second], "id-a"), first)

    def test_readback_allows_server_defaults_but_checks_every_written_field(self):
        expected = {"name": "Example", "requires_openai_auth": False,
                    "experimental_bearer_token": FAKE_KEY}
        actual = {**expected, "env_key": None, "supports_websockets": False}
        self.assertTrue(switch.matches_written_value(actual, expected))
        self.assertFalse(switch.matches_written_value({**actual, "experimental_bearer_token": "wrong"}, expected))
        self.assertFalse(switch.matches_written_value({"name": "Example"}, expected))
        self.assertFalse(switch.matches_written_value(0, False))

    def test_success_is_atomic_versioned_and_preserves_other_settings(self):
        client, plan = FakeClient(), switch.plan_provider(provider())
        user = switch.preflight(client, plan, "/workspace")
        result = switch.apply_plan(client, plan, user, "/workspace")
        self.assertEqual(result["status"], "verified")
        self.assertEqual(client.config["features"], {"memories": True})
        writes = [p for m, p in client.calls if m == "config/batchWrite"]
        self.assertEqual(len(writes), 1)
        self.assertEqual(writes[0]["expectedVersion"], "version-before")
        self.assertFalse(writes[0]["reloadUserConfig"])
        self.assertNotIn(FAKE_KEY, json.dumps(result))
        self.assertFalse(any(m.startswith("account/") for m, _ in client.calls))

    def test_protected_config_and_policy_fail_before_write(self):
        for kind in ("project", "sessionFlags", "policy", "catalog"):
            client = FakeClient()
            if kind == "policy":
                client.requirements = {"model_provider": "openai"}
            elif kind == "catalog":
                client.config["model_catalog_json"] = "custom.json"
            else:
                client.layers.append({"name": {"type": kind}, "config": {"model": "pinned"}})
            with self.subTest(kind=kind), self.assertRaises(switch.SwitchError):
                switch.preflight(client, switch.plan_provider(provider()), "/workspace")
            self.assertFalse(any(m == "config/batchWrite" for m, _ in client.calls))

    def test_failed_and_ineffective_writes_do_not_report_success_or_leak_key(self):
        for behavior in ("fail_write", "ignore_write", "overridden"):
            client = FakeClient()
            if behavior == "overridden":
                client.write_status = "okOverridden"
            else:
                setattr(client, behavior, True)
            plan = switch.plan_provider(provider())
            user = switch.preflight(client, plan, "/workspace")
            with self.subTest(behavior=behavior), self.assertRaises(switch.SwitchError) as caught:
                switch.apply_plan(client, plan, user, "/workspace")
            self.assertNotIn(FAKE_KEY, str(caught.exception))
            self.assertEqual(sum(m == "config/batchWrite" for m, _ in client.calls), 1)

    def test_database_is_read_only_and_settings_current_takes_precedence(self):
        with tempfile.TemporaryDirectory() as temp:
            directory = Path(temp)
            path = directory / "cc-switch.db"
            p = provider()
            with sqlite3.connect(path) as db:
                db.execute("CREATE TABLE providers (id,name,settings_config,meta,is_current,app_type,sort_index)")
                db.execute("INSERT INTO providers VALUES (?,?,?,?,?,?,?)", (
                    p["id"], p["name"], json.dumps(p["settings"]), "{}", 1, "codex", None))
            (directory / "settings.json").write_text('{"currentProviderCodex":"different"}')
            before = path.read_bytes()
            records = switch.read_providers(directory)
            self.assertFalse(records[0]["ccCurrent"])
            self.assertEqual(before, path.read_bytes())


if __name__ == "__main__":
    unittest.main()
