#!/usr/bin/env python3
"""All tariff state lives in temporary homes. No network refresh or model calls."""
from decimal import Decimal
import json
import sqlite3
import tempfile
import unittest

from support import BIN, Host, http


def record(model="demo", **extra):
    return dict(id="id", at=1337, app="codex", source="fixture", provider="p",
                model=model, input=3, output=2, **extra)


def sample_log(host):
    directory = host.root / ".codex/sessions"
    directory.mkdir(parents=True)
    entries = [
        {"type": "session_meta", "payload": {"id": "pricing"}},
        {"type": "turn_context", "payload": {"model": "demo"}},
        {"type": "event_msg", "timestamp": 9876, "payload": {"type": "token_count",
            "info": {"last_token_usage": {"input_tokens": 3, "output_tokens": 2}}}},
    ]
    (directory / "rollout-pricing.jsonl").write_text("\n".join(map(json.dumps, entries)) + "\n")


class PricingTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.host = Host(temp.name, "pricing", "standalone")
        self.addCleanup(self.host.stop)

    def bind(self, plugin):
        result = self.host.json("plugin", "bind", "pricing.quote", plugin, "--apply")["result"]
        self.assertEqual({b["capability"] for b in result["bindings"]},
                         {"pricing.list", "pricing.save", "pricing.quote"})

    def test_group_charges_only_depend_on_used_components_and_defined_ratios(self):
        host = self.host
        self.bind("litellm")
        host.invoke("litellm.update", {"source": "inline", "models": {
            "flat": {
                "litellm_provider": "local", "input_cost_per_token": "1e-6",
                "output_cost_per_token": "2e-6", "output_cost_per_token_above_1k_tokens": "3e-6",
            },
            "zero": {
                "litellm_provider": "local", "input_cost_per_token": 0, "output_cost_per_token": 0,
                "input_cost_per_token_priority": 0, "input_cost_per_token_above_1k_tokens": "4e-6",
            },
        }}, apply=True)
        turn = dict(record("flat"), app="grokbuild", source="grok_session", input=2000, output=0)
        call = dict(record("zero", tier="priority"), id="call", input=2000, output=0)
        result = host.invoke("pricing.quote", {"records": [
            turn, dict(turn, id="variable", output=1), call, dict(call, id="free", input=1000)
        ]})
        self.assertTrue(result["rate_version"].startswith("litellm:4:"))
        fixed, variable, unknown, free = result["records"]
        self.assertEqual(fixed["cost_usd"], "0.002")
        self.assertIn("group_linear", fixed["quote_v2"]["rule"])
        self.assertIsNone(fixed["quote_v2"]["rates"]["output"])
        self.assertEqual(variable["quote_v2"]["reason"], "aggregate_context_unknown")
        self.assertEqual(unknown["quote_v2"]["reason"], "component_unpriced")
        self.assertEqual(free["cost_usd"], "0")

    def test_old_registry_and_manual_table_survive_explicit_import_and_revert(self):
        host = self.host
        # Simulate the 0.1.1 registry shape, preserving an initialized host identity.
        with sqlite3.connect(host.home / "host.sqlite3") as db:
            state = json.loads(db.execute("select v from kv where k='registry'").fetchone()[0])
            state.pop("initialized", None)
            state["bindings"] = [b for b in state["bindings"] if not b["capability"].startswith("pricing.")]
            db.execute("update kv set v=? where k='registry'", (json.dumps(state),))
        db.close()
        old = host.home / "data/pricing/rates.json"
        old.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
        old.write_text('{"demo":{"input":"1","output":"3"}}')
        original = old.read_bytes()
        host.start()
        self.assertEqual(host.invoke("pricing.list")["rates"], json.loads(original))
        request = {"records": [record()]}
        self.assertEqual(host.invoke("pricing.quote", request)["records"][0]["cost_usd"], "0.000009")
        self.assertNotIn("cost_usd", host.invoke("litellm.compare", request)["records"][0])
        preview = host.json("invoke", "litellm.import")
        self.assertEqual(preview["result"]["changes"][0]["key"], "demo")
        self.assertFalse((host.home / "data/litellm/rates.json").exists())
        host.invoke("pricing.save", {"model": "another", "input": "0", "output": "0"}, apply=True)
        host.run("confirm", preview["operation_id"], fail=True)
        self.assertFalse((host.home / "data/litellm/rates.json").exists())
        host.invoke("litellm.import", apply=True)
        self.assertEqual(host.invoke("litellm.compare", request)["records"][0]["cost_usd"], "0.000009")
        before = old.read_bytes()
        self.bind("litellm")
        host.invoke("pricing.save", {"model": "demo", "input": "0", "output": "0"}, apply=True)
        self.assertEqual(host.invoke("pricing.quote", request)["records"][0]["cost_usd"], "0")
        host.stop()
        self.assertEqual(host.invoke("pricing.quote", request)["records"][0]["cost_usd"], "0")
        self.bind("pricing")
        self.assertEqual(host.invoke("pricing.quote", request)["records"][0]["cost_usd"], "0.000009")
        self.assertEqual(old.read_bytes(), before)
        host.invoke("litellm.unoverride", {"model": "demo"}, apply=True)
        self.assertNotIn("demo", host.invoke("litellm.catalog")["rates"])
        self.assertIn("demo", host.invoke("pricing.list")["rates"])

    def test_seed_validated_local_update_and_last_good_cache(self):
        host = self.host.start()
        sample = {"records": [record("gpt-6.2-sol", tier="ultrafast", cache_read=2, cache_write=1)]}
        quoted = host.invoke("pricing.quote", sample)["records"][0]
        self.assertEqual(quoted["quote_v2"]["catalog"], "litellm:openai")
        self.assertEqual(quoted["quote_v2"]["rates"]["input"], "6")
        self.assertEqual(Decimal(quoted["cost_usd"]), sum(map(Decimal, quoted["quote_v2"]["components"].values())))
        preview = host.invoke("litellm.refresh")
        self.assertTrue(preview["network"])
        self.assertFalse((host.home / "data/litellm/catalog-staged.json").exists())
        fixture = {"source": "inline", "models": {"m": {"litellm_provider": "local",
                      "input_cost_per_token": "0.000001", "output_cost_per_token": "0.000002"}}}
        change = host.invoke("litellm.update", fixture)
        self.assertEqual(change["after"]["models"], 1)
        self.assertEqual(host.invoke("litellm.catalog")["source"], "seed-2026-11-19")
        host.invoke("litellm.update", fixture, apply=True)
        host.invoke("litellm.configure", {"aliases": {"demo":"m"}, "provider_multipliers": {"p":"1.5"}}, apply=True)
        request = {"records": [record()]}
        estimated = host.invoke("pricing.quote", request)["records"][0]
        self.assertEqual(estimated["cost_usd"], "0.0000105")
        self.assertEqual(estimated["quote_v2"]["provider_multiplier"], "1.5")
        self.assertEqual(estimated["quote_v2"]["model"], "m")
        active = host.home / "data/litellm/catalog.json"
        original = active.read_bytes()
        fixture["models"]["m"]["input_cost_per_token"] = "-1"
        host.invoke("litellm.update", fixture, apply=True, fail=True)
        self.assertEqual(active.read_bytes(), original)
        self.assertEqual(host.invoke("pricing.quote", request)["records"][0], estimated)
        active.write_text('{"invalid":true}')
        self.assertEqual(host.invoke("litellm.catalog")["warning"], "invalid_active_catalog")
        self.assertIn("cost_usd", host.invoke("pricing.quote", sample)["records"][0])

    def test_candidates_are_comparable_before_binding(self):
        host = self.host.start()
        host.invoke("pricing.save", {"model":"demo","input":"1","output":"3"}, apply=True)
        for plugin in ["price-rules", "price-fallback"]:
            host.json("plugin", "install", BIN.with_name("agentdrome-" + plugin), "--trust", "--allow", "pricing.list")
            host.json("plugin", "enable", plugin, "--apply")
            host.invoke(plugin + ".import", apply=True)
        request = {"records":[record("demo-1"), record("demo", tier="flex")]}
        host.invoke("price-rules.configure", {"patterns":[{"kind":"prefix", "pattern":"demo","model":"demo"}]},apply=True)
        strict = host.invoke("pricing.quote",request)["records"]
        self.assertEqual([r["quote_v2"]["reason"] for r in strict],["model_unpriced","tier_unpriced"])
        rules = host.invoke("price-rules.compare",request)["records"]
        fallback = host.invoke("price-fallback.compare",request)["records"]
        self.assertEqual(rules[0]["cost_usd"], "0.000009")
        self.assertNotIn("cost_usd",rules[1])
        self.assertNotIn("cost_usd",fallback[0])
        self.assertEqual(fallback[1]["cost_usd"],"0.000009")
        self.assertTrue(fallback[1]["quote_v2"]["rule"].endswith("/base_fallback"))
        self.bind("price-rules")
        self.assertEqual(host.invoke("pricing.quote",request)["records"],rules)
        self.bind("price-fallback")
        self.assertEqual(host.invoke("pricing.quote",request)["records"],fallback)
        self.bind("litellm")
        self.assertEqual(host.invoke("pricing.quote",request)["records"],strict)

    def test_reprice_is_versioned_previewed_and_does_not_rewrite_estimates(self):
        host = self.host.start()
        sample_log(host)
        host.invoke("telemetry.sync", {"quota": False}, app="codex",apply=True)
        self.assertEqual(host.invoke("telemetry.summary")["unknown_requests"],1)
        first = {"model":"demo","input":"1","output":"2"}
        host.invoke("pricing.save", first,apply=True)
        preview = host.json("invoke","telemetry.reprice")
        self.assertEqual(preview["result"]["estimated_usd"],"0.000007")
        self.assertEqual(host.invoke("telemetry.summary")["unknown_requests"],1)
        host.invoke("pricing.save", {**first,"output":"5"},apply=True)
        host.run("confirm",preview["operation_id"],fail=True)
        self.assertEqual(host.invoke("telemetry.summary")["unknown_requests"],1)
        web = host.endpoint["web"]
        body = {"capability": "telemetry.reprice", "input": {}}
        status, _, pending = http(host.base, "/api/v1/invoke", web, body)
        self.assertEqual(status, 200)
        pending = json.loads(pending)
        approval = {"operation_id": pending["operation_id"]}
        status, _, committed = http(host.base, "/api/v1/confirm", web, approval)
        self.assertEqual(status, 200)
        report = json.loads(committed)["result"]
        self.assertEqual(report, pending["result"])
        self.assertEqual((report["repriced"],report["estimated_usd"]),(1,"0.000013"))
        row = host.invoke("telemetry.history")["records"][0]
        self.assertEqual(row["quote_v2"],report["changes"][0]["quote_v2"])
        host.invoke("pricing.save",first,apply=True)
        self.assertEqual(host.invoke("telemetry.reprice",apply=True)["repriced"],0)
        self.assertEqual(host.invoke("telemetry.history")["records"][0],row)

    def test_web_import_and_staged_simulation_leave_ledger_and_binding_unchanged(self):
        host=self.host.start()
        def web(action, data=None, confirm=False):
            token=host.endpoint["web"]
            status,_,body=http(host.base,"/api/v1/invoke",token,
                               {"capability":action,"input":data or {}})
            self.assertEqual(status,200)
            operation=json.loads(body)
            if not confirm:
                return operation["result"]
            status,_,body=http(host.base,"/api/v1/confirm",token,
                               {"operation_id":operation["operation_id"]})
            self.assertEqual(status,200)
            return json.loads(body)["result"]

        self.bind("pricing")
        web("pricing.save",{"model":"unrelated","input":"3","output":"1"},True)
        imported=web("litellm.import",confirm=True)
        self.assertEqual((imported["source_plugin"],imported["target_plugin"]), ("pricing","litellm"))
        self.assertEqual(imported["changes"][0]["key"],"unrelated")
        self.bind("litellm")
        self.assertTrue(web("litellm.import")["same_implementation"])
        self.assertTrue(web("litellm.refresh")["network"])
        data=host.home/"data/litellm"
        self.assertFalse((data/"catalog-staged.json").exists())
        def update(price):
            return web("litellm.update",{"source":"inline","models":{"demo":{
                "litellm_provider":"fixture","input_cost_per_token":price,"output_cost_per_token":"0.000002"}}},True)
        update("0.000008")
        (data/"catalog-staged.json").write_bytes((data/"catalog.json").read_bytes())
        current=update("0.000001")
        self.assertEqual(current["samples"],[{"model":"demo","action":"changed"}])
        self.assertTrue(web("litellm.catalog",{"model":"unrelated"})["support"]["manual_override"])
        self.assertTrue(web("litellm.catalog",{"model":"demo","source":"staged"})["support"]["standard_available"])
        self.assertFalse(web("litellm.catalog",{"model":"missing"})["support"]["standard_available"])
        sample_log(host)
        host.invoke("telemetry.sync",{"quota":False},app="codex",apply=True)
        history=web("telemetry.history")
        row=history["records"][0]
        self.assertEqual(row["cost_usd"],"0.000007")
        for source in ("staged","previous"):
            staged=web("litellm.compare",{"source":source,"records":history["records"]})
            self.assertEqual(staged["comparisons"][0]["before"],"0.000007")
            self.assertEqual(staged["records"][0]["cost_usd"],"0.000028")
            self.assertEqual(staged["records"][0]["node"],row["node"])
        self.assertEqual(web("telemetry.history"),history)
        self.assertEqual(web("pricing.quote",{"records":[record()]})["records"][0]["cost_usd"],"0.000007")
        host.invoke("litellm.compare",{"source":"previous","rates":{},"records":[record()]},fail=True)


if __name__ == "__main__":
    unittest.main()
