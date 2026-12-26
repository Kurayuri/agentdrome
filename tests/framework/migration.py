#!/usr/bin/env python3
"""One-way migrations from synthetic, closed snapshots into disposable homes."""
import json
from pathlib import Path
import tempfile
import unittest

from identity_import import CANARY, auth_hub, cockpit, snapshot
from support import Host, ROOT


class Migration(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.base = Path(temp.name)
        self.host = Host(self.base, "destination", "standalone")

    def test_summary_sources_conflicting_public_fields_and_replay(self):
        hub = self.base / "hub.db"
        auth_hub(hub)
        index = self.base / "active.db"
        cockpit(index, "2.0")
        legacy = self.base / "older.json"
        legacy.write_text(json.dumps({"version":"2.0", "accounts":[{
            "id":"original-a", "name":"Changed", "email":CANARY, "created_at":1, "last_used":1
        }]}))
        sources = [
            {"source":"auth-hub", "path":str(hub)},
            {"source":"cockpit-tools", "app":"agy", "path":str(index)},
            {"source":"cockpit-tools", "app":"agy", "path":str(legacy)}
        ]
        call = "migration.accounts"
        host = self.host
        host.invoke(call, {"path":str(hub), "sources":sources}, fail=True)
        host.invoke(call, {"sources":sources}, app="codex", fail=True)
        # A bad last source must prevent writes from the first one.
        host.invoke(call, {"sources":[*sources, {"path":str(self.base / "missing")}],
                           "dry_run":False}, apply=True, fail=True)
        originals = [path.read_bytes() for path in (hub,index,legacy)]
        dry = host.invoke(call, {"sources":sources}, apply=True)
        self.assertEqual(dry["before"]["accounts"], 0)
        self.assertEqual(dry["expected_after"]["accounts"], 4)
        self.assertEqual(dry["after"], None)
        self.assertEqual(dry["sources"][2]["outcomes"]["duplicates"], 1)
        self.assertEqual(dry["items"][-1]["decision"], "batch_conflict")
        self.assertEqual(dry["items"][-1]["source_index"], 3)
        self.assertEqual(dry["items"][-1]["id"], dry["items"][-2]["id"])
        self.assertEqual(host.invoke("account.list")["accounts"], [])
        data = {"sources":sources, "dry_run":False}
        applied = host.invoke(call, data, apply=True)
        self.assertEqual((applied["inserted"], applied["verified"], applied["skipped"]), (4,4,1))
        self.assertEqual(applied["after"], applied["expected_after"])
        replay = host.invoke(call, data, apply=True)
        self.assertEqual((replay["inserted"], replay["duplicates"]), (0,5))
        self.assertEqual(replay["items"][-1]["decision"], "existing_changed")
        self.assertNotIn(CANARY, json.dumps([dry, applied, replay]))
        self.assertNotIn("original-", json.dumps([dry, applied, replay]))
        self.assertEqual(originals, [path.read_bytes() for path in (hub,index,legacy)])

    def test_provider_interruption_resumes_only_inactive_placeholders(self):
        host = self.host
        providers = host.home / "data/providers/providers.sqlite3"
        providers.parent.parent.mkdir(mode=0o700, exist_ok=True)
        providers.parent.mkdir(mode=0o700, exist_ok=True)
        # Inject a controlled interruption in the synthetic destination between
        # the account transaction and the final provider transaction.
        snapshot(providers, """
            CREATE TABLE providers(id TEXT PRIMARY KEY,data TEXT NOT NULL,assigned INTEGER NOT NULL);
            CREATE TABLE retired(id TEXT PRIMARY KEY);
            CREATE TRIGGER fixture_abort BEFORE INSERT ON providers
              BEGIN SELECT RAISE(ABORT, 'synthetic interruption'); END;
        """)
        providers.chmod(0o600)
        source = self.base / "switch.db"
        settings = json.dumps({"config":{"model":"fixture"}, "env":{"GEMINI_API_KEY":CANARY}})
        snapshot(source, f"""
            CREATE TABLE providers(id TEXT,app_type TEXT,name TEXT,settings_config TEXT);
            INSERT INTO providers VALUES ('original-1','agy','One','{settings}'),
              ('original-2','agy','Two','{settings}');
        """)
        original = source.read_bytes()
        call = "migration.providers"
        data = {"sources":[{"path":str(source)}, {"path":str(source)}], "dry_run":False}
        first = host.invoke(call, data)
        self.assertEqual((first["matched"], first["duplicates"]), (2,2))
        host.invoke(call, data, apply=True, fail=True)
        self.assertEqual(host.invoke("provider.list")["providers"], [])
        accounts = host.invoke("account.list")["accounts"]
        self.assertEqual(len(accounts), 2)
        self.assertEqual({a["status"] for a in accounts}, {"unavailable"})
        snapshot(providers, "DROP TRIGGER fixture_abort;")
        host.invoke("account.remove", {"id":accounts[1]["id"]}, apply=True)
        preview = host.invoke(call, data)
        self.assertEqual(preview["resume_placeholders"], 1)
        self.assertEqual(preview["expected_after"]["accounts"], 1)
        self.assertEqual(preview["expected_after"]["providers"], 1)
        self.assertEqual(preview["items"][1]["decision"], "account_retired")
        accepted = host.invoke(call, data, apply=True)
        self.assertEqual((accepted["inserted"], accepted["verified"]), (1,1))
        self.assertEqual(accepted["after"], accepted["expected_after"])
        rows = host.invoke("provider.list")["providers"]
        self.assertEqual(rows[0]["id"], accounts[0]["id"])
        self.assertEqual(rows[0]["account_id"], accounts[0]["id"])
        self.assertEqual(host.invoke("account.list")["accounts"], [accounts[0]])
        self.assertEqual(host.invoke(call, data, apply=True)["inserted"], 0)
        self.assertNotIn(CANARY, json.dumps([first, preview, accepted, rows, accounts]))
        self.assertEqual(source.read_bytes(), original)

    def test_overlapping_history_and_quota_then_new_local_usage(self):
        host = self.host
        with tempfile.TemporaryDirectory(dir=self.base) as temp:
            server, client, switch, quota = [Path(temp) / f"{name}.db" for name in
                                              ("server","client","switch","quota")]
            snapshot(server, (ROOT / "plugins/telemetry/src/tests/v3.sql").read_text())
            schema = """
                CREATE TABLE proxy_request_logs(request_id TEXT,app_type TEXT,model TEXT,
                    created_at INTEGER,input_tokens INTEGER,output_tokens INTEGER,total_cost_usd TEXT);
                INSERT INTO proxy_request_logs VALUES ('pending','codex','m',86480,40,3,'0.04');
            """
            snapshot(switch, schema)
            snapshot(client, schema + """
                CREATE TABLE ledger_meta(id TEXT);
                INSERT INTO proxy_request_logs VALUES ('overlap','codex','m',86402,3,3,'9.99'),
                    ('covered','codex','m',100,3,3,'1.11');
                CREATE TABLE usage_daily_rollups(date TEXT,app_type TEXT,model TEXT,
                    request_count INTEGER,input_tokens INTEGER,output_tokens INTEGER,total_cost_usd TEXT);
                INSERT INTO usage_daily_rollups VALUES ('1970-01-02','codex','day',20,80,12,'2.22');
            """)
            snapshot(quota, """
                CREATE TABLE quota_observations(observation_id TEXT,app_type TEXT,provider_id TEXT,sampled_at INTEGER);
                CREATE TABLE quota_metrics(observation_id TEXT,metric_key TEXT,metric_label TEXT,utilization_percent REAL,
                    used REAL,remaining REAL,total REAL,unit TEXT,resets_at INTEGER);
                INSERT INTO quota_observations VALUES ('o1','agy','q',12), ('o2','agy','q',13);
                INSERT INTO quota_metrics VALUES ('o1','week','Weekly',35.0,NULL,NULL,NULL,NULL,600),
                    ('o2','week','Weekly',72.0,NULL,NULL,NULL,NULL,600);
            """)
            files = (server, client, switch, quota)
            originals = [path.read_bytes() for path in files]
            data = {"sources":[{"path":str(server),"node_map":{"uuid-a":host.id}}] + [
                {"path":str(path),"node":host.id,"utc_offset_minutes":0} for path in files[1:]
            ]}
            pre = host.invoke("telemetry.import", data)
            self.assertEqual(host.invoke("telemetry.summary")["requests"], 0)
            self.assertEqual((pre["conflicts"], pre["duplicates"], pre["excluded"]), (1,2,2))
            self.assertEqual(pre["decisions"]["items"][0]["incoming"]["cost_usd"], "9.99")
            self.assertEqual(pre["decisions"]["items"][0]["prior"]["cost_usd"], "0.1")
            applied = host.invoke("telemetry.import", data, apply=True)
            self.assertEqual(pre["receipt"], applied["receipt"])
            self.assertEqual(applied["observations"], 2)
            self.assertEqual(applied["after"]["cost_usd"], "0.14")
            self.assertEqual(host.invoke("telemetry.import", data, apply=True)["inserted"], 0)
            self.assertEqual(originals, [path.read_bytes() for path in files])
        # Neither source files nor old services are available after this point.
        scope = {"node":host.id}
        excluded = host.invoke("telemetry.exclusions", scope)
        self.assertEqual(excluded["items"], applied["excluded_rows"]["items"])
        self.assertEqual({e["reason"] for e in excluded["items"]},
                         {"covered_by_day","higher_priority_overlap"})
        self.assertEqual(host.invoke("telemetry.summary", scope)["requests"], 6)
        self.assertEqual(len(host.invoke("telemetry.quota", scope)["observations"]), 2)
        folder = host.root / ".codex/sessions"
        folder.mkdir(parents=True)
        log = [{"type":"session_meta","payload":{"id":"after-migration"}},
               {"type":"turn_context","payload":{"model":"mock-unknown-model"}},
               {"type":"event_msg","timestamp":300000,"payload":{"type":"token_count",
                "info":{"last_token_usage":{"input_tokens":3,"output_tokens":2}}}}]
        (folder / "rollout-synthetic.jsonl").write_text("\n".join(map(json.dumps, log)) + "\n")
        host.invoke("telemetry.sync", {"quota":False}, app="codex", apply=True)
        totals = host.invoke("telemetry.summary", scope)
        self.assertEqual((totals["requests"], totals["recorded_usd"]), (7, "0.14"))


if __name__ == "__main__":
    unittest.main()
