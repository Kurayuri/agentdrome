#!/usr/bin/env python3
"""Replacement and replay guards using only isolated homes and synthetic event IDs."""
from contextlib import closing
import hashlib
import json
import sqlite3
import tempfile
import unittest

from replacement import sessions
from support import BIN, EXAMPLES, Host


SAMPLE = EXAMPLES / "sample-usage/plugin.py"


class CollectorGuard(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.host = Host(temp.name, "node", "node")
        self.first = Host(temp.name, "first", "hub")
        self.second = Host(temp.name, "second", "hub")
        # Record destinations only. No peer listeners or real upstreams run.
        self.host.pair(self.first, "wss://127.0.0.1:41001")
        self.host.json("plugin", "install", SAMPLE, "--trust")
        self.host.json("plugin", "enable", "sample-usage", "--apply")
        self.db = self.host.home / "data/sync/delivery.db"
        self.price("1")

    def price(self, value):
        self.host.invoke("pricing.save", {"model":"fixture-model", "input":value,
                         "output":value, "cache_read":value}, apply=True)

    def change_center(self):
        self.host.json("pair", "remove", self.first.id)
        self.host.pair(self.second, "wss://127.0.0.1:41002")

    def candidate(self, event_id="example-1", corrected=False, empty=False, deferred=0):
        plugin = "sample-rebuild"
        program = self.host.root / plugin
        source = SAMPLE.read_text().replace("sample-usage", plugin).replace("example-1", event_id)
        if empty:
            source = source.replace('"generation": "demo"', '"generation": "rebuilt"')
            source = source.replace("[] if seen else [EVENT]", "[]")
            source = source.replace('"deferred": 0', f'"deferred": {deferred}')
        if corrected:
            source = source.replace('"input": 17', '"input": 88').replace('"revision": 1', '"revision": 2')
        program.write_text(source)
        program.chmod(0o700)
        self.host.json("plugin", "install", program, "--trust")
        return ["plugin", "bind", "usage.collect", plugin, "--app", "sample"]

    def sync(self, fail=False):
        return self.host.invoke("telemetry.sync", {"quota":False}, app="sample",
                                apply=True, fail=fail)

    def failed_sync(self, app):
        reply = self.host.run("invoke", "telemetry.sync", "--app", app, "--apply",
                              "--input", '{"quota":false}', fail=True)
        return json.loads(reply.stdout)["result"]

    def history(self):
        return self.host.invoke("telemetry.history", {"app":"sample"})["records"]

    def health(self):
        return self.host.invoke("telemetry.health", app="sample")

    def outbox(self):
        with closing(sqlite3.connect(self.db)) as db:
            return list(db.execute("SELECT id,hub_id,body FROM outbox WHERE app='sample' ORDER BY id"))

    def test_same_event_after_repairing_and_price_change_stays_with_first_hub(self):
        self.sync()
        old = self.history()
        original = self.outbox()
        self.assertEqual(len(original), 1)
        self.assertEqual(old[0]["cost_usd"], "0.000025")
        self.change_center()
        self.price("2")
        self.assertEqual(self.health()["paused"], 1)
        review = self.host.json(*self.candidate(), "--apply")["result"]["review"]
        self.assertTrue(review["safe"])
        self.assertEqual(review["comparison"]["price_differences"], 1)
        self.sync()
        self.assertEqual(self.history(), old)
        status = self.health()
        self.assertEqual((status["pending"], status["paused"]), (1,1))
        self.assertEqual(self.outbox(), original)

    def test_changed_id_for_the_same_source_event_rejects_cutover(self):
        self.sync()
        previous = self.history()
        original = self.outbox()
        switch = self.candidate("renumbered-1")
        review = self.host.json(*switch)["result"]["review"]
        self.assertFalse(review["safe"], review)
        self.host.run(*switch, "--apply", fail=True)
        self.assertEqual(self.sync()["usage"]["records"], 0)
        self.assertEqual(self.history(), previous)
        self.assertEqual(self.outbox(), original)

    def test_retired_event_rejects_renumbering_after_repairing(self):
        self.sync()
        h = self.host
        self.change_center()
        original = self.outbox()
        switch = self.candidate("renumbered-1")
        scope = {"node": h.id, "app": "sample", "mode": "purge", "channel": "sessions",
                 "from": 1699920000, "to": 1700006400, "retain_days": 1}
        self.assertTrue(h.invoke("telemetry.maintain", scope, apply=True)["verified"])
        review = h.json(*switch)["result"]["review"]
        self.assertFalse(review["safe"], review)
        self.assertEqual(review["comparison"]["missing_history"], 1)
        h.run(*switch, "--apply", fail=True)
        self.sync()
        self.assertEqual(self.history(), [])
        self.assertEqual(self.outbox(), original)

    def test_imported_price_and_retirement_preserve_only_known_scanner_coverage(self):
        self.sync()
        h = self.host
        original = self.outbox()
        legacy = h.root / "evidence.db"
        with closing(sqlite3.connect(legacy)) as db:
            db.executescript("""CREATE TABLE usage_events(node_id,request_id,created_at,
                app_type,model,provider_id,input_tokens,output_tokens,cache_read_tokens,total_cost_usd);
                INSERT INTO usage_events VALUES('old-node','example-1',1700000000,
                    'sample','fixture-model','offline',17,5,3,'0.2');
                INSERT INTO usage_events VALUES('old-node','historic-only',1700000000,
                    'sample','fixture-model','offline',17,5,3,'0.3');""")
        source = {"path": str(legacy), "node_map": {"old-node": h.id}}
        result = h.invoke("telemetry.import", {"sources": [source]}, apply=True)
        self.assertEqual((result["inserted"], result["updated"]), (1, 1))
        switch = self.candidate()
        scope = {"node": h.id, "app": "sample", "channel": "sessions",
                 "from": 1699920000, "to": 1700006400, "retain_days": 1}
        for mode in (None, "compact", "purge"):
            if mode:
                report = h.invoke("telemetry.maintain", dict(scope, mode=mode), apply=True)
                self.assertTrue(report["verified"])
                self.assertEqual(report["before"]["recorded_usd"], "0.5")
            review = h.json(*switch)["result"]["review"]
            self.assertTrue(review["safe"], review)
            self.assertEqual(review["comparison"]["native_matches"], 1)
            self.assertEqual(review["comparison"]["missing_history"], 0)
        h.json(*switch, "--apply")
        self.sync()
        self.assertEqual(self.history(), [])
        self.assertEqual(self.outbox(), original)

    def test_authoritative_import_during_staged_replay_keeps_conflict_local(self):
        self.sync()
        original = self.outbox()
        self.change_center()
        self.host.json(*self.candidate(), "--apply")
        with closing(sqlite3.connect(self.db)) as db:
            db.execute("""CREATE TRIGGER hold BEFORE UPDATE OF cursor ON lanes
                WHEN NEW.app='sample' BEGIN SELECT RAISE(ABORT,'interrupted'); END""")
            self.sync(fail=True)
            staged = json.loads(db.execute(
                "SELECT staged FROM lanes WHERE app='sample' AND lane='usage'").fetchone()[0])
            self.assertEqual(staged["skip_upload"], [0])
            db.execute("DROP TRIGGER hold")

        legacy = self.host.root / "legacy.db"
        with closing(sqlite3.connect(legacy)) as db:
            db.executescript("""CREATE TABLE usage_events(node_id,request_id,created_at,
                app_type,model,provider_id,input_tokens,output_tokens,total_cost_usd);
                INSERT INTO usage_events VALUES('old-node','example-1',1700000000,
                'sample','fixture-model','offline',99,4,'0.2');""")
        source = {"path": str(legacy), "node_map": {"old-node": self.host.id}}
        result = self.host.invoke("telemetry.import", {"sources": [source]}, apply=True)
        self.assertEqual(result["updated"], 1)
        imported = self.history()
        self.assertEqual(imported[0]["cost_usd"], "0.2")
        self.assertEqual(self.failed_sync("sample")["status"], "partial")
        status = self.health()
        self.assertEqual((status["staged"], status["quarantined"]), (0, 1))
        with closing(sqlite3.connect(self.db)) as db:
            hub, pos, body = db.execute(
                "SELECT hub_id,position,body FROM quarantine WHERE app='sample'").fetchone()
            self.assertEqual((hub, pos, json.loads(body)), (None, 0, staged["batch"]))
        self.assertEqual(self.sync()["status"], "ok")
        self.assertEqual(self.history(), imported)
        self.assertEqual(self.outbox(), original)

    def test_two_aliases_on_separate_pages_cannot_hide_a_missing_event(self):
        h = Host(self.host.root, "aliases", "node")
        legacy = "codex_session:thread-v1:s:usage:resp_42"
        opaque = "codex_session:supplement-v2:" + hashlib.sha256(legacy.encode()).hexdigest()
        def install(plugin, keys, last=None):
            code = SAMPLE.read_text().replace("sample-usage", plugin)
            fixture = (
                f'    first, rest = {keys!r}, {last or []!r}\n'
                '    cursor = params["input"].get("cursor")\n'
                '    more = bool(rest) and not cursor\n'
                '    keys = first if not cursor else rest if cursor == "demo:1" else []\n'
                '    data = [dict(EVENT, id=k) for k in keys]\n'
                '    return {"source_id":"example", "cursor_version":1, "generation":"demo",\n'
                '            "records":data, "cursor":"demo:1" if more else "demo:2",\n'
                '            "remaining":len(rest) if more else 0, "has_more":more, "deferred":0}\n')
            program = h.root / plugin
            program.write_text(code[:code.index("    seen =")] + fixture + code[code.index("if __name__"):])
            program.chmod(0o700)
            h.json("plugin", "install", program, "--trust")

        install("sample-usage", [legacy, "second"])
        h.json("plugin", "enable", "sample-usage", "--apply")
        h.invoke("telemetry.sync", {"quota": False}, app="sample", apply=True)
        install("sample-alias", [legacy], [opaque, "second-renumbered"])
        switch = ["plugin", "bind", "usage.collect", "sample-alias", "--app", "sample"]
        review = h.json(*switch)["result"]["review"]
        self.assertFalse(review["safe"])
        self.assertEqual(review["reason"], "duplicate_event")
        self.assertNotIn("resp_42", json.dumps(review))
        h.run(*switch, "--apply", fail=True)
        h.invoke("telemetry.sync", {"quota": False}, app="sample", apply=True)
        self.assertEqual(h.invoke("telemetry.summary", {"app": "sample"})["requests"], 2)

    def test_deferred_empty_page_does_not_prove_complete_coverage(self):
        self.sync()
        switch = self.candidate("renumbered", empty=True, deferred=1)
        review = self.host.json(*switch)["result"]["review"]
        self.assertFalse(review["safe"])
        self.assertFalse(review["complete"])
        self.assertEqual(review["comparison"]["missing_history"], 1)
        self.host.run(*switch, "--apply", fail=True)
        self.assertEqual(self.sync()["usage"]["records"], 0)
        self.assertEqual(len(self.history()), 1)

    def test_empty_new_generation_cannot_hide_prior_history(self):
        self.sync()
        switch = self.candidate("renumbered", empty=True)
        self.host.run(*switch, "--apply", fail=True)
        self.assertEqual(len(self.history()), 1)

    def test_different_program_under_existing_id_requires_new_review(self):
        self.sync()
        before = self.history()
        self.host.json("plugin", "disable", "sample-usage", "--apply")
        self.host.json("plugin", "uninstall", "sample-usage", "--apply")
        replacement = self.host.root / "new-usage"
        replacement.write_text(SAMPLE.read_text().replace("example-1", "renumbered"))
        self.host.json("plugin", "install", replacement, "--trust")
        self.host.json("plugin", "enable", "sample-usage", "--apply")
        self.assertEqual(self.failed_sync("sample")["usage"]["error"], "binding_review_required")
        self.host.run("plugin", "bind", "usage.collect", "sample-usage", "--app", "sample", "--apply", fail=True)
        self.assertEqual(self.history(), before)

    def test_implicit_implementation_change_requires_binding_review(self):
        self.sync()
        previous = self.history()
        original = self.outbox()
        switch = self.candidate(corrected=True)
        review = self.host.json(*switch)["result"]["review"]
        self.assertFalse(review["safe"], review)
        self.host.json("plugin", "disable", "sample-usage", "--apply")
        self.host.json("plugin", "enable", "sample-rebuild", "--apply")
        result = self.failed_sync("sample")
        self.assertEqual(result["status"], "failed")
        self.assertEqual(result["usage"]["error"], "binding_review_required")
        self.assertEqual(self.history(), previous)
        self.assertEqual(self.outbox(), original)
        self.host.json("plugin", "disable", "sample-rebuild", "--apply")
        self.host.json("plugin", "enable", "sample-usage", "--apply")
        self.assertEqual(self.sync()["usage"]["records"], 0)
        self.assertEqual(self.history(), previous)

    def test_reset_revision_cannot_discard_changed_measurement(self):
        host = self.host
        host.json("plugin", "install", BIN.with_name("agentdrome-usage-rescan"),
                  "--allow", "runtime.transcripts", "--trust")

        def collect(inputs):
            sessions(host, count=1, inputs=inputs)
            return host.invoke("telemetry.sync", {"quota":False}, app="codex", apply=True)["usage"]

        for inputs in (20, 22, 23):
            collect(inputs)
        previous = host.invoke("telemetry.history", {"app":"codex"})["records"]
        self.assertEqual(previous[0]["revision"], 3)
        review = host.json("plugin", "bind", "usage.collect", "usage-rescan", "--app", "codex",
                           "--apply")["result"]["review"]
        self.assertEqual(review["comparison"]["higher_revisions"], 1)
        self.assertEqual(collect(23)["conflicts"], 0)
        # This is a distinct correction from the replacement's generation.
        # Its revision is 2, lower than the historical revision of 3.
        sessions(host, count=1, inputs=34)
        result = self.failed_sync("codex")
        self.assertEqual(result["status"], "partial")
        self.assertEqual(result["usage"]["conflicts"], 1, result)
        self.assertEqual(host.invoke("telemetry.history", {"app":"codex"})["records"], previous)
        quarantined = host.invoke("telemetry.conflicts", app="codex")["conflicts"]
        self.assertEqual(len(quarantined), 1)
        self.assertEqual(quarantined[0]["event"], previous[0]["id"])
        self.assertEqual(quarantined[0]["revision"], 2)
        retry = host.invoke("telemetry.retry", {"id":quarantined[0]["id"]}, app="codex")
        self.assertEqual(retry["original"]["records"][0]["input"], 33)

    def test_commit_interrupted_after_ingestion_still_queues_the_original_batch_once(self):
        # Create the real queue via an empty, independent application.
        self.host.invoke("telemetry.sync", {"quota":False}, app="codex", apply=True)
        with closing(sqlite3.connect(self.db)) as db:
            db.execute("""CREATE TRIGGER no_commit BEFORE UPDATE OF cursor ON lanes
                WHEN NEW.app='sample' BEGIN SELECT RAISE(ABORT,'simulated interruption'); END""")
        self.sync(fail=True)
        old = self.history()
        self.assertEqual(len(old), 1)
        self.assertEqual(self.outbox(), [])
        self.assertEqual(self.health()["staged"], 1)
        self.change_center()
        self.price("2")
        with closing(sqlite3.connect(self.db)) as db:
            db.execute("DROP TRIGGER no_commit")
        self.sync()
        self.sync()
        status = self.health()
        self.assertEqual((status["pending"], status["paused"], status["staged"]), (1,1,0))
        batches = self.outbox()
        self.assertEqual(len(batches), 1)
        records = json.loads(batches[0][2])["records"]
        self.assertEqual([record["id"] for record in records], [old[0]["id"]])
        self.assertEqual(records[0]["cost_usd"], old[0]["cost_usd"])
        self.assertEqual(self.history(), old)


class LedgerUpgrade(unittest.TestCase):
    def test_new_optional_operations_follow_the_previous_owner_and_rollback(self):
        with tempfile.TemporaryDirectory() as temp:
            host = Host(temp, "legacy", "standalone")
            host.json("plugin", "install", EXAMPLES / "alternate-telemetry/plugin.py", "--trust")
            host.json("plugin", "replace", "telemetry", "alternate-telemetry", "--apply")
            # Reproduce a saved 0.1.1 registry with a non-default owner.
            known = {"telemetry." + op for op in
                     ("ingest", "summary", "history", "quota", "export", "restore", "import")}
            with closing(sqlite3.connect(host.home / "host.sqlite3")) as db, db:
                settings = json.loads(db.execute("SELECT v FROM kv WHERE k='registry'").fetchone()[0])
                settings.pop("initialized", None)
                settings["bindings"] = [b for b in settings["bindings"] if b["capability"] in known]
                db.execute("UPDATE kv SET v=? WHERE k='registry'", (json.dumps(settings),))

            def owners():
                return {row["capability"]:row["plugin"] for row in host.json("capabilities")["bindings"]}

            expanded = known | {"telemetry.reprice", "telemetry.exclusions", "telemetry.compare"}
            assigned = owners()
            self.assertEqual({assigned[key] for key in expanded}, {"alternate-telemetry"})
            host.invoke("telemetry.exclusions", fail=True)
            host.json("plugin", "replace", "alternate-telemetry", "telemetry", "--apply")
            restored = owners()
            self.assertEqual({restored[key] for key in expanded}, {"telemetry"})
            self.assertEqual(host.invoke("telemetry.exclusions")["items"], [])


if __name__ == "__main__":
    unittest.main()
