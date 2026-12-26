#!/usr/bin/env python3
"""Exercise public analytics over an isolated ledger and synthetic snapshots."""
from pathlib import Path
import json
import sqlite3
import subprocess
import tempfile
import unittest

from quota_targets import KEY, OTHER, account, catalog, replace, selector
from support import BIN, EXAMPLES, Host, ROOT


class Analysis(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.host = Host(tmp.name, "analysis", "standalone")
        self.source = Path(tmp.name) / "fixture.db"

    def seed(self, mass=False):
        db = sqlite3.connect(self.source)
        try:
            db.executescript((ROOT / "plugins/telemetry/src/tests/v3.sql").read_text())
            db.executescript("""
              ALTER TABLE usage_events ADD COLUMN latency_ms INTEGER;
              UPDATE usage_events SET latency_ms=80;
              INSERT INTO usage_events(node_id,request_id,app_type,provider_id,model,
                  input_tokens,output_tokens,total_cost_usd,created_at,data_source,status_code,
                  latency_ms,first_token_ms) VALUES
                  ('uuid-b','failed','codex','p','m',0,0,NULL,86402,'codex_session',503,0,NULL),
                  ('uuid-b','cached','codex','cached','b',4,1,'0.100000000000000001',
                   86459,'codex_session',200,15,15);
              INSERT INTO quota_observations VALUES
                  ('uuid-a','after','agy','q',660),('uuid-a','edge','agy','q',600),
                  ('uuid-a','late','agy','q',500);
              INSERT INTO quota_metrics VALUES
                  ('uuid-a','after','week','Weekly',80.0,NULL,NULL,NULL,NULL,1200),
                  ('uuid-a','edge','week','Weekly',20.0,NULL,NULL,NULL,NULL,1200),
                  ('uuid-a','late','week','Weekly',90.0,NULL,NULL,NULL,NULL,600);
            """)
            if mass:
                db.executemany("""INSERT INTO usage_events(node_id,request_id,app_type,provider_id,
                    model,input_tokens,output_tokens,total_cost_usd,created_at,data_source)
                    VALUES ('uuid-a',?,'codex','p','bulk',5,2,'0.000000000000000001',
                    86460,'codex_session')""", [(f"bulk-{i}",) for i in range(501)])
            db.commit()
        finally:
            db.close()
        return self.host.invoke("telemetry.import", {"sources":[{"path":str(self.source),
            "node_map":{"uuid-a":"A","uuid-b":"B"}}]}, apply=True)

    def test_empty_read_is_side_effect_free(self):
        host = self.host
        usage = host.invoke("analysis.usage")
        self.assertEqual((usage["groups"], usage["trend"], usage["total"]["requests"]), ([], [], 0))
        self.assertIsNone(usage["performance"]["failure_rate"])
        self.assertIsNone(usage["performance"]["latency_ms"]["coverage"])
        self.assertEqual(host.invoke("analysis.quota")["series"], [])
        self.assertFalse((host.home / "data/telemetry/ledger.db").exists())
        for data in ({"from":12,"to":12}, {"account_ref":"unscoped"},
                     {"utc_offset_minutes":841}, {"kind":"other"}):
            host.invoke("analysis.usage", data, fail=True)
        for data in ({"account_ref": "unscoped"}, {"account_alias": "unmapped"}):
            host.invoke("analysis.quota", data, fail=True)

    def test_same_total_across_granularity_and_drill_down(self):
        self.seed()
        host = self.host
        scope = {"app":"codex","from":0,"to":86460}
        summary = host.invoke("telemetry.summary", scope)
        for period in ("hour","day","week","month"):
            usage = host.invoke("analysis.usage", {**scope,"granularity":period})
            self.assertEqual(usage["total"], {k:summary[k] for k in usage["total"]})
            self.assertEqual((usage["details"]["requests"],usage["daily"]["requests"]), (3,4))
            self.assertEqual(usage["unbucketed"]["requests"], 4 if period=="hour" else 0)
            self.assertEqual(usage["total"]["cost_usd"], "0.200000000000000001")
        day = host.invoke("analysis.usage", {**scope,"utc_offset_minutes":480})
        self.assertEqual(day["unbucketed"]["requests"],4)
        self.assertEqual(day["trend"][0]["from"],57600)
        self.assertEqual(day["groups"][0]["label"],"b")
        self.assertEqual(day["performance"]["failed"],1)
        self.assertEqual(day["performance"]["interval_ms"]["average"],20.0)
        by_node = host.invoke("analysis.usage",{**scope,"group_by":"node_model","kind":"detail"})
        self.assertEqual(by_node["group_count"],3)
        for row in by_node["groups"]:
            request = {**scope,**row["filter"],"kind":"detail"}
            history = host.invoke("telemetry.history",request)
            self.assertEqual(len(history["records"]), row["total"]["requests"])
        self.assertEqual(host.invoke("analysis.usage",{"kind":"daily"})["total"]["requests"],4)
        self.assertEqual(host.invoke("analysis.usage",{"channel":"gateway"})["total"]["requests"],0)
        self.assertEqual(host.invoke("analysis.usage",{"tier":"default","effort":"medium",
            "provider":"p","node":"A","from":86402,"to":86459})["total"]["requests"],1)

    def test_rank_pagination_is_independent_of_history_pagination(self):
        self.seed(mass=True)
        host = self.host
        first, second = [host.invoke("analysis.usage",{"limit":1,"offset":i}) for i in (0,1)]
        self.assertTrue(first["has_more"])
        self.assertEqual((first["group_count"],first["total"]["requests"]), (3,508))
        self.assertEqual(first["total"],second["total"])
        self.assertEqual(first["total"]["cost_usd"], "0.200000000000000502")
        self.assertEqual(second["groups"][0]["label"],"m")
        sample = host.invoke("analysis.usage", {"model":"bulk"})
        self.assertEqual(sample["total"]["requests"], 501)

    def test_provider_drilldown_keeps_the_manual_filter_and_exact_ownership(self):
        host = self.host
        rows = []
        for event, raw, ref, amount in [
            ("plain", "raw", None, "1"),
            ("managed", "raw", "work", "2"),
            ("other-origin", "other", "work", "3"),
            ("namesake", "work", None, "4"),
            ("other-ref", "work", "second", "5"),
            ("bill", "raw", "work", None),
            ("skip", "other", "work", None),
            ("unbound", "raw", None, None),
        ]:
            row = dict(id=event, app="codex", at=1000, provider=raw, model="sample-price",
                       input=1000, output=0, source="codex_session")
            if ref:
                row["metadata_v2"] = dict(provider_ref=ref, evidence="selected")
            if amount is not None:
                row.update(cost_kind="recorded", cost_usd=amount)
            rows.append(row)
        # Seed the isolated plugin directly to exercise both old and attributed
        # records. All reports and the price confirmation use the public CLI.
        data = host.home / "data/telemetry"
        self.assertEqual(host.invoke("telemetry.history")["records"], [])
        request = dict(jsonrpc="2.0", id=1, method="invoke", params=dict(
            phase="apply", capability="telemetry.ingest", node=host.id, local_node=host.id,
            app="codex", instance="default", input={"records": rows}))
        result = subprocess.run(
            [BIN.with_name("agentdrome-telemetry")], input=json.dumps(request) + "\n",
            cwd=host.root, env={**host.env, "AGENTDROME_PLUGIN_DATA": str(data), "AGENTDROME_HOST": str(BIN)},
            text=True, capture_output=True, check=True, timeout=20)
        self.assertEqual(json.loads(result.stdout)["result"]["inserted"], len(rows))

        for scope in ({}, {"provider": "raw"}, {"provider": "work"}):
            report = host.invoke("analysis.usage", {**scope, "group_by": "provider"})
            for group in report["groups"]:
                drill = group["filter"]
                self.assertEqual(group["members"][0]["filter"], drill)
                self.assertNotIn("provider", drill)
                query = {**scope, **drill}
                summary = host.invoke("telemetry.summary", query)
                self.assertEqual({k: summary[k] for k in group["total"]}, group["total"])
                records = host.invoke("telemetry.history", query)["records"]
                self.assertEqual(len(records), group["total"]["requests"])
        self.assertEqual(host.invoke("telemetry.summary", {"provider": "work"})["cost_usd"], "14")
        report = host.invoke("analysis.usage", {"provider": "raw", "group_by": "provider"})
        bound = dict(provider_ref="work", node=host.id, app="codex")
        self.assertEqual([g["filter"] for g in report["groups"]], [bound, {"unbound_provider": "raw"}])
        query = dict(provider="raw", **bound)
        host.invoke("pricing.save", {"model": "sample-price", "input": "1", "output": "0"}, apply=True)
        change = host.invoke("telemetry.reprice", query, apply=True)
        self.assertEqual([r["id"] for r in change["changes"]], ["bill"])
        self.assertEqual(host.invoke("analysis.usage", query)["total"]["cost_usd"], "2.001")
        self.assertEqual(host.invoke("telemetry.summary")["unknown_requests"], 2)

    def test_late_observation_and_reset_boundary(self):
        self.seed()
        host = self.host
        q = {"node":"A","app":"agy","provider":"q","metric":"week","from":12,"to":661}
        row = host.invoke("analysis.quota",q)["series"][0]
        self.assertEqual([p["at"] for p in row["points"]], [12,500,600,660])
        self.assertEqual(row["previous"]["peak_percent"],90)
        self.assertEqual(row["previous"]["to"],600)
        self.assertEqual(row["current"]["from"],600)
        self.assertEqual(row["current"]["exhausted_at"],680)
        self.assertIsNone(row["current"]["cost"])
        boundary = host.invoke("analysis.quota",{**q,"to":600})["series"][0]
        self.assertIsNone(boundary["current"])
        self.assertEqual(boundary["previous"]["samples"],2)
        self.assertEqual(host.invoke("analysis.quota",{**q,"metric":"other"})["series"],[])

    def test_old_account_filters_do_not_revive_a_replaced_quota_target(self):
        host = self.host
        replace(host, "quota.balance", "codex")
        first, second = account(host, "First", KEY), account(host, "Second", OTHER)
        route = {"name": "route", "app": "codex", "protocol": "responses", "model": "demo",
                 "base_url": "https://example.invalid/v1", "balance_method": "deepseek"}
        for owner in (first, second):
            saved = host.invoke("provider.save", {**route, "account_id": owner["id"]}, apply=True)
            route["id"] = saved["id"]
            target = catalog(host)["provider:" + saved["id"]]
            host.invoke("telemetry.quota_refresh", {"targets": [selector(target)]},
                        app="codex", apply=True)
        scope = {"node": host.id, "app": "codex", "target_id": target["id"]}
        history = host.invoke("telemetry.quota", scope)["observations"]
        self.assertEqual([row["target_v2"]["account_ref"] for row in history],
                         [second["id"], first["id"]])
        mapping = [{"node": host.id, "app": "codex", "account_ref": first["id"], "alias": "old"}]
        for filtered in ({"account_ref": first["id"]}, {"account_map": mapping, "account_alias": "old"}):
            result = host.invoke("analysis.quota", {**scope, **filtered})
            self.assertEqual(result["series_count"], 1)
            row = result["series"][0]
            self.assertEqual(row["target_v2"], history[1]["target_v2"])
            self.assertEqual(row["replaced_at"], history[0]["at"])
            self.assertIsNone(row["current"])
            self.assertEqual(row["point_count"], 1)
        current = host.invoke("analysis.quota", {**scope, "account_ref": second["id"]})
        self.assertEqual(current["series"][0]["current"]["samples"], 1)

    def test_alternate_ledger_keeps_selection_order_and_results(self):
        self.seed()
        host = self.host
        scopes = [
            ("analysis.usage", {"kind":"daily"}),
            ("analysis.usage", {"kind":"detail","tier":"default","effort":"medium"}),
            ("analysis.usage", {"instance":"missing","status":"success"}),
            ("analysis.usage", {"account_map":[{"node":"A","app":"codex",
                "account_ref":"absent","alias":"alias"}],"account_alias":"alias"}),
            ("analysis.quota", {"status":"ok","to":661}),
            ("analysis.quota", {"target_id":"missing","to":661}),
            ("telemetry.history", {"kind":"detail","limit":1}),
            ("telemetry.quota", {"status":"ok","offset":1,"limit":2}),
        ]
        def reports():
            return [host.invoke(op, values) for op, values in scopes]
        original = reports()
        alternate = "alternate-telemetry"
        host.json("plugin", "install", EXAMPLES / alternate / "plugin.py", "--trust")
        host.json("plugin", "replace", "telemetry", alternate, "--apply")
        self.assertEqual(reports(), original)
        host.json("plugin", "replace", alternate, "telemetry", "--apply", "--overwrite")
        self.assertEqual(reports(), original)

    def test_display_aliases_merge_and_only_hide_ranks(self):
        self.seed()
        host = self.host
        baseline = host.invoke("analysis.usage")
        merged = host.invoke("analysis.usage", {"group_by":"node","display":{"nodes":[
            {"id":"A","name":"Desk"}, {"id":"B","name":"Desk"}]}})
        self.assertEqual(merged["group_count"],1)
        group = merged["groups"][0]
        self.assertEqual(group["label"], "Desk")
        self.assertIsNone(group["filter"])
        self.assertEqual({v["filter"]["node"] for v in group["members"]}, {"A","B"})
        self.assertEqual(group["total"], baseline["total"])
        self.assertEqual(group["performance"], baseline["performance"])
        ordered = host.invoke("analysis.usage", {"display":{"models":[{"id":"m","order":1}]}})
        self.assertEqual(ordered["groups"][0]["label"], "m")
        hidden = host.invoke("analysis.usage", {"display":{"models":[{"id":"b","hidden":True}]}})
        self.assertEqual((hidden["hidden_count"],hidden["hidden_total"]["requests"]), (1,1))
        self.assertEqual(hidden["groups"],ordered["groups"][:1])
        self.assertEqual(hidden["trend"],baseline["trend"])
        self.assertEqual(hidden["total"],baseline["total"])

    def test_candidate_comparison_and_binding_preserve_snapshot_and_prices(self):
        self.seed()
        host = self.host
        ledger = host.invoke("telemetry.history")
        prices = host.invoke("pricing.list")
        exact = host.invoke("analysis.usage")
        rules = {"view":"custom","rules":[{"kind":"glob","pattern":"*","target":"one"}]}
        host.invoke("analysis.usage",{"display":rules},fail=True)
        host.json("plugin", "install", BIN.with_name("agentdrome-model-rules"), "--trust")
        host.json("plugin", "enable", "model-rules", "--apply")
        sample = {"items":[{"app":"codex","model":"demo-high"}]}
        self.assertEqual(host.invoke("display.resolve",sample)["changed"],0)
        self.assertEqual(host.invoke("model-rules.compare",sample)["changed"],1)
        preview = host.invoke("analysis.usage",{"display":{**rules,"candidate":True}})
        self.assertEqual(preview["group_count"],1)
        self.assertEqual(preview["groups"][0]["member_count"],2)
        self.assertEqual(preview["groups"][0]["total"], exact["total"])
        self.assertEqual(host.invoke("analysis.usage"),exact)
        host.json("plugin","bind","display.resolve","model-rules","--apply")
        self.assertEqual(host.invoke("analysis.usage",{"display":rules}),preview)
        host.json("plugin","bind","display.resolve","display","--apply")
        self.assertEqual(host.invoke("telemetry.history"),ledger)
        self.assertEqual(host.invoke("pricing.list"),prices)


if __name__ == "__main__":
    unittest.main()
