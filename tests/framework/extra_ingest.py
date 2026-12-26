"""Offline delivery and historical identity checks using disposable session stores."""
from contextlib import closing
import json
import sqlite3
import tempfile
import unittest

from extra_usage import AT, COUNTERS, IDS, MODELS, PRIVATE, write_lines, write_samples
from support import BIN, Host, port, until


SOURCE = {
    "claude": "session_log", "gemini": "gemini_session", "opencode": "opencode_session",
    "pi": "pi_session", "grokbuild": "grok_session",
}
PLUGIN = BIN.with_name("agentdrome-extra-usage")


def fields(row):
    return tuple(row[key] for key in ("input", "output", "cache_read", "cache_write"))


def pricing(host, app, **rates):
    host.invoke("pricing.save", {"model": MODELS[app], **rates}, apply=True)


def charge(host):
    pricing(host, "claude", input="1", output="2", cache_read="0.5", cache_write="3")
    pricing(host, "gemini", input="0", output="0", cache_read="0")
    pricing(host, "opencode", input="1", output="2", cache_read="0.5")
    pricing(host, "grokbuild", input="1", output="2", cache_read="0.5")


def old_row(app, *, key=None, counters=None, cost=None, source=None, at=AT, status=200):
    raw, output, read, write = counters or COUNTERS[app]
    # Older Gemini/Grok rows count cache reads in input (semantics=0).
    legacy_input = raw + read if app in ("gemini", "grokbuild") else raw
    return (key or IDS[app], at, app, "legacy", MODELS[app], legacy_input, output, read, write,
            0, cost, source or SOURCE[app], status)


def old_ledger(host, rows):
    path = host.root / "switch.snapshot"
    with closing(sqlite3.connect(path)) as db, db:
        db.execute("""CREATE TABLE proxy_request_logs(request_id TEXT,created_at INTEGER,
                    app_type TEXT,provider_id TEXT,model TEXT,input_tokens INTEGER,
                    output_tokens INTEGER,cache_read_tokens INTEGER,cache_creation_tokens INTEGER,
                    input_token_semantics INTEGER,total_cost_usd TEXT,data_source TEXT,
                    status_code INTEGER)""")
        db.executemany("INSERT INTO proxy_request_logs VALUES (?,?,?,?,?,?,?,?,?,?,?,?,?)", rows)
    return {"sources": [{"path": str(path)}]}


class ExtraIngest(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.hub = Host(temp.name, "center", "hub")
        self.node = Host(temp.name, "worker", "node")
        for host in (self.hub, self.node):
            self.addCleanup(host.stop)
            host.env["AGENTDROME_SYNC_SECONDS"] = "0"
        self.samples = write_samples(self.node.root)

    def install(self):
        node = self.node
        node.invoke("telemetry.sync", app="claude", fail=True)
        node.json("plugin", "install", PLUGIN, "--trust")
        node.invoke("telemetry.sync", app="claude", fail=True)
        node.json("plugin", "enable", "extra-usage", "--apply")

    def assert_native(self, host):
        history = host.invoke("telemetry.history")
        self.assertNotIn(PRIVATE, json.dumps(history))
        self.assertNotIn(str(self.node.root), json.dumps(history))
        rows = {row["app"]: row for row in history["records"]}
        self.assertEqual(len(history["records"]), len(IDS))
        self.assertEqual(rows.keys(), IDS.keys())
        for app, row in rows.items():
            self.assertEqual((row["node"], row["id"], row["at"]), (self.node.id, IDS[app], AT))
            self.assertEqual((row["source"], row["model"]), (SOURCE[app], MODELS[app]))
            self.assertEqual(fields(row), COUNTERS[app])
            self.assertEqual(row["requests"], 1)
            meta = row["metadata_v2"]
            self.assertEqual((meta["source_ref"], meta["evidence"]), (app + ":default", "unknown"))
            self.assertNotIn("account_ref", meta)
            self.assertNotIn("provider_ref", meta)
            self.assertTrue(row["quote_v2"]["version"])
        self.assertEqual(rows["claude"]["cost_usd"], "0.0000635")
        self.assertEqual(rows["claude"]["quote_v2"]["components"]["cache_write"], "0.000012")
        self.assertEqual(rows["grokbuild"]["cost_usd"], "0.0000655")
        self.assertEqual((rows["gemini"]["cost_kind"], rows["gemini"]["cost_usd"]), ("estimate", "0"))
        for app, reason in (("opencode", "component_unpriced"), ("pi", "model_unpriced")):
            self.assertEqual(rows[app]["cost_kind"], "unknown")
            self.assertNotIn("cost_usd", rows[app])
            self.assertEqual(rows[app]["quote_v2"]["reason"], reason)
        summary = host.invoke("telemetry.summary")
        self.assertEqual(fields(summary), (60, 110, 25, 17))
        self.assertEqual((summary["estimated_usd"], summary["unknown_requests"]), ("0.000129", 2))
        self.assertEqual((summary["requests"], summary["prompt_model_groups"]), (5, 1))
        report = host.invoke("analysis.usage", {"group_by": "app"})
        self.assertEqual(report["total"], {k: summary[k] for k in report["total"]})
        self.assertEqual(report["performance"]["requests"], 4)
        self.assertEqual(report["performance"]["prompt_model_groups"], 1)
        self.assertEqual(host.invoke("telemetry.summary", {"channel": "gateway"})["requests"], 0)
        return rows

    def test_quoted_v2_replay_without_collectors_after_lost_ack(self):
        node, hub = self.node, self.hub
        address = "127.0.0.1:" + str(port())
        hub.pair(node)
        node.pair(hub, "wss://" + address)
        self.install()
        charge(node)
        plan = node.invoke("telemetry.sync", app="claude")
        self.assertEqual((plan["usage_collector"], plan["usage"], plan["quota"]),
                         ("extra-usage", True, False))
        self.assertTrue(plan["queues_upload"])
        self.assertEqual(node.invoke("telemetry.summary")["requests"], 0)
        for app in IDS:
            result = node.invoke("telemetry.sync", app=app, apply=True)
            self.assertEqual((result["usage"]["records"], result["pending"]), (1, 1))
            status = node.invoke("telemetry.health", app=app)
            self.assertFalse(status["quota_available"])
            cp = status["usage"]["checkpoint"]
            self.assertEqual(cp["collector"]["id"], "extra-usage")
            self.assertEqual(cp["source_id"], app + "_session")
            self.assertTrue(cp["generation"])
            self.assertGreater(cp["cursor_version"], 0)

        # A repeated scan, a price change at the origin and another price on
        # the receiving side must all leave the pending quotations unchanged.
        pricing(node, "claude", input="9", output="9", cache_read="9", cache_write="9")
        pricing(hub, "pi", input="9", output="9", cache_read="9", cache_write="9")
        again = node.invoke("telemetry.sync", app="claude", apply=True)
        self.assertEqual((again["usage"]["records"], again["pending"]), (0, 1))
        node.json("plugin", "disable", "extra-usage", "--apply")
        node.json("plugin", "uninstall", "extra-usage", "--apply")
        local = self.assert_native(node)
        db_path = node.home / "data/sync/delivery.db"
        with closing(sqlite3.connect(db_path)) as db:
            queued = db.execute("SELECT node,hub_id,app,lane,body FROM outbox").fetchall()
            self.assertEqual(len(queued), 5)
            self.assertEqual({q[2] for q in queued}, IDS.keys())
            for origin, target, app, lane, body in queued:
                self.assertEqual((origin, lane), (node.id, "usage"))
                self.assertRegex(target, "^" + hub.id + ":[0-9a-f]{64}$")
                self.assertNotIn(PRIVATE, body)
                self.assertNotIn(str(node.root), body)
                record, = json.loads(body)["records"]
                self.assertEqual(dict(record, node=node.id), local[app])
            with db:
                db.execute("""CREATE TRIGGER lost_ack BEFORE DELETE ON outbox WHEN OLD.app='pi'
                            BEGIN SELECT RAISE(ABORT,'lost ack'); END""")
            hub.start("--peer-listen", address)
            node.start()
            until(lambda: hub.online(node), "paired loopback node")
            until(lambda: hub.invoke("telemetry.summary")["requests"] == 5,
                  "five independent usage lanes without the plugin", seconds=45)
            self.assertEqual(node.invoke("telemetry.health", app="pi")["pending"], 1)
            with db:
                db.execute("DROP TRIGGER lost_ack")
            until(lambda: not db.execute("SELECT count(*) FROM outbox").fetchone()[0],
                  "idempotent receipt for the lost ack", seconds=45)
        self.assertEqual(self.assert_native(hub), local)
        self.assertEqual(hub.invoke("telemetry.summary", {"app": "agy"})["requests"], 0)

    def test_response_corrections_with_unchanged_counters_reach_the_hub_once(self):
        node, hub = self.node, self.hub
        address = "127.0.0.1:" + str(port())
        hub.pair(node)
        node.pair(hub, "wss://" + address)
        self.install()
        rates = {"output": "2", "cache_read": "0.5", "cache_write": "3"}
        pricing(node, "claude", input="1", **rates)
        pricing(node, "claude", input="4", tier="priority", **rates)
        claude, pi = self.samples["claude"], self.samples["pi"]
        draft = json.loads(claude.read_text())
        draft["message"]["stop_reason"] = None
        write_lines(claude, draft)
        header, message = map(json.loads, pi.read_text().splitlines())
        apps = ("claude", "pi")
        for app in apps:
            self.assertEqual(node.invoke("telemetry.sync", app=app, apply=True)["pending"], 1)
        first = {r["app"]: r for r in node.invoke("telemetry.history")["records"]}
        self.assertEqual(first["claude"]["cost_usd"], "0.0000635")
        self.assertNotIn("tier", first["claude"])
        self.assertNotIn("outcome", first["pi"]["metadata_v2"])

        # The physical keys, event seconds, models and all counters are identical.
        final = json.loads(claude.read_text())
        final["message"]["stop_reason"] = "end_turn"
        final["message"]["usage"]["service_tier"] = "priority"
        write_lines(claude, draft, final)
        message["message"]["stopReason"] = "aborted"
        write_lines(pi, header, message)
        for app in apps:
            with self.subTest(app=app):
                correction, = node.invoke("usage.collect", app=app)["records"]
                self.assertEqual((correction["revision"], correction["id"], correction["at"],
                                  fields(correction)), (2, IDS[app], AT, COUNTERS[app]))
                result = node.invoke("telemetry.sync", app=app, apply=True)
                self.assertEqual((result["usage"]["records"], result["pending"]), (1, 2))
        local = node.invoke("telemetry.history")["records"]
        self.assertEqual(len(local), 2)
        rows = {r["app"]: r for r in local}
        for app in apps:
            self.assertEqual(rows[app]["revision"], 2)
        self.assertEqual(rows["claude"]["metadata_v2"]["response_tier"], "priority")
        self.assertEqual(rows["claude"]["quote_v2"]["tier_source"], "response")
        self.assertEqual(rows["claude"]["cost_usd"], "0.0000935")
        self.assertEqual(rows["pi"]["metadata_v2"]["outcome"], "cancelled")
        self.assertEqual(rows["pi"]["success_count"], 0)

        # A later rewrite missing previously observed evidence, then a
        # rescan at a different price, must not erase or reprice either row.
        pricing(node, "claude", input="9", tier="priority", **rates)
        no_tier = json.loads(json.dumps(final))
        del no_tier["message"]["usage"]["service_tier"]
        for expected, copy in [(3, no_tier), (4, final)]:
            write_lines(claude, copy)
            self.assertEqual(node.invoke("usage.collect", app="claude")["records"][0]["revision"],
                             expected)
            result = node.invoke("telemetry.sync", app="claude", apply=True)
            self.assertEqual((result["usage"]["records"], result["pending"]), (1, 2))
        self.assertEqual(node.invoke("telemetry.history")["records"], local)

        hub.start("--peer-listen", address)
        node.start()
        until(lambda: hub.online(node), "paired loopback node")
        until(lambda: all(node.invoke("telemetry.health", app=app)["pending"] == 0
                          for app in apps), "acknowledged drafts and corrections", seconds=45)
        self.assertEqual(hub.invoke("telemetry.history")["records"], local)
        self.assertEqual(hub.invoke("telemetry.summary")["requests"], 2)

    def test_counter_correction_waits_for_missing_response_tier_without_blocking_siblings(self):
        node, hub = self.node, self.hub
        address = "127.0.0.1:" + str(port())
        hub.pair(node)
        node.pair(hub, "wss://" + address)
        self.install()
        rates = {"output": "2", "cache_read": "0.5", "cache_write": "3"}
        pricing(node, "claude", input="1", **rates)
        pricing(node, "claude", input="4", tier="priority", **rates)
        file = self.samples["claude"]
        event = json.loads(file.read_text())
        sibling = json.loads(file.read_text())
        sibling["message"]["id"] = "msg_sibling"
        usage = event["message"]["usage"]
        usage["service_tier"] = "priority"
        write_lines(file, event)
        self.assertEqual(node.invoke("telemetry.sync", app="claude", apply=True)["pending"], 1)

        def rows(host):
            history = host.invoke("telemetry.history", {"app": "claude"})
            return {r["id"]: r for r in history["records"]}

        key = IDS["claude"]
        before = rows(node)[key]
        self.assertEqual((before["cost_usd"], before["revision"]), ("0.0000935", 1))
        del usage["service_tier"]
        usage["output_tokens"] = 21
        write_lines(file, event, sibling)
        reply = node.run("invoke", "telemetry.sync", "--app", "claude", "--apply", fail=True)
        partial = json.loads(reply.stdout)["result"]
        self.assertEqual((partial["status"], partial["usage"]["quarantined"],
                          partial["usage"]["records"], partial["pending"]), ("partial", 1, 1, 2))
        self.assertEqual(rows(node)[key], before)
        self.assertEqual(rows(node)["session:msg_sibling"]["cost_usd"], "0.0000635")
        issue, = node.invoke("telemetry.conflicts", app="claude")["conflicts"]
        self.assertEqual((issue["event"], issue["revision"]), (key, 2))
        retry = {"id": issue["id"]}
        preview = node.invoke("telemetry.retry", retry, app="claude")
        draft, = preview["original"]["records"]
        self.assertEqual((draft["cost_usd"], draft["output"]), ("0.0000655", 21))
        node.invoke("telemetry.retry", retry, app="claude", apply=True, fail=True)
        self.assertEqual(rows(node)[key], before)

        # A complete correction with the same counters can be accepted
        # independently. Only the sibling and the two complete revisions
        # should have been queued while the recipient was offline.
        usage["service_tier"] = "priority"
        write_lines(file, event, sibling)
        result = node.invoke("telemetry.sync", app="claude", apply=True)
        self.assertEqual((result["usage"]["records"], result["pending"]), (1, 3))
        local = rows(node)
        corrected = local[key]
        self.assertEqual((corrected["revision"], corrected["output"], corrected["cost_usd"]),
                         (3, 21, "0.0000955"))
        self.assertEqual(corrected["metadata_v2"]["response_tier"], "priority")
        with closing(sqlite3.connect(node.home / "data/sync/delivery.db")) as db:
            queued = [json.loads(body)["records"] for body, in db.execute(
                "SELECT body FROM outbox ORDER BY id")]
        self.assertEqual([[r["revision"] for r in batch] for batch in queued], [[1], [1], [3]])
        hub.start("--peer-listen", address)
        node.start()
        until(lambda: hub.online(node), "paired loopback node")
        until(lambda: node.invoke("telemetry.health", app="claude")["pending"] == 0,
              "complete corrections acknowledged", seconds=45)
        self.assertEqual(rows(hub), local)
        self.assertEqual(hub.invoke("telemetry.summary")["estimated_usd"], "0.000159")

    def test_retry_cannot_publish_a_superseded_draft_or_its_unpaired_correction(self):
        node, hub = self.node, self.hub
        self.install()
        rates = {"output": "2", "cache_read": "0.5", "cache_write": "3"}
        pricing(node, "claude", input="1", **rates)
        pricing(node, "claude", input="4", tier="priority", **rates)
        file = self.samples["claude"]
        event = json.loads(file.read_text())
        sibling = json.loads(file.read_text())
        sibling["message"]["id"] = "msg_sibling"
        usage = event["message"]["usage"]
        usage["service_tier"] = "priority"
        write_lines(file, event)
        self.assertEqual(node.invoke("telemetry.sync", app="claude", apply=True)["pending"], 0)

        address = "wss://127.0.0.1:" + str(port())
        hub.pair(node)
        node.pair(hub, address)
        del usage["service_tier"]
        usage["output_tokens"] = 21
        write_lines(file, event, sibling)
        reply = node.run("invoke", "telemetry.sync", "--app", "claude", "--apply", fail=True)
        self.assertEqual(json.loads(reply.stdout)["result"]["pending"], 1)
        issue, = node.invoke("telemetry.conflicts", app="claude")["conflicts"]
        retry = {"id": issue["id"]}

        # The original hub is entitled to the accepted sibling only.
        # The complete correction was collected while unpaired.
        node.json("pair", "remove", hub.id)
        usage["service_tier"] = "priority"
        write_lines(file, event, sibling)
        self.assertEqual(node.invoke("telemetry.sync", app="claude", apply=True)["pending"], 1)
        rows = {r["id"]: r for r in node.invoke("telemetry.history")["records"]}
        self.assertEqual((rows[IDS["claude"]]["revision"], rows[IDS["claude"]]["cost_usd"]),
                         (3, "0.0000955"))
        preview = node.invoke("telemetry.retry", retry, app="claude")
        draft, = preview["original"]["records"]
        self.assertEqual((draft["revision"], draft["cost_usd"]), (2, "0.0000655"))
        self.assertEqual(node.invoke("telemetry.conflicts", app="claude")["conflicts"], [issue])
        receipt = node.invoke("telemetry.retry", retry, app="claude", apply=True)
        for report in [preview, receipt]:
            self.assertTrue(report["superseded"])
            self.assertIn("更高修订", report["message"])
            self.assertIn("未核实中心", report["message"])
        self.assertFalse(receipt["queued"])
        state = node.invoke("telemetry.health", app="claude")
        self.assertEqual((state["pending"], state["paused"], state["quarantined"]), (1, 1, 0))

        node.json("pair", "add", node.root / ("peer-" + hub.id), "--endpoint", address)
        hub.start("--peer-listen", address.removeprefix("wss://"))
        node.start()
        until(lambda: hub.online(node), "original hub online")
        until(lambda: node.invoke("telemetry.health", app="claude")["pending"] == 0,
              "original sibling delivered", seconds=45)
        self.assertEqual(hub.invoke("telemetry.history")["records"], [rows["session:msg_sibling"]])
        self.assertEqual({r["id"]: r for r in node.invoke("telemetry.history")["records"]}, rows)

    def test_long_context_is_unknown_for_groups_only_and_old_estimates_are_frozen(self):
        node = self.node
        model = MODELS["grokbuild"]
        table = {"source": "inline", "models": {model: {
            "litellm_provider": "local", "input_cost_per_token": "0.000001",
            "cache_read_input_token_cost": "0.0000005", "output_cost_per_token": "0.000002",
            "input_cost_per_token_above_1k_tokens": "0.000004",
        }}}
        node.invoke("litellm.update", table, apply=True)
        group = {"app": "grokbuild", "id": IDS["grokbuild"], "at": AT,
                 "model": model, "source": "grok_session", "provider": "_grok_session",
                 "input": 1000, "cache_read": 1, "output": 2}
        call = dict(group, source="proxy", id="single")
        result = node.invoke("pricing.quote", {"records": [group, call]})
        turn, single = result["records"]
        self.assertTrue(result["rate_version"].startswith("litellm:3:"))
        self.assertEqual(turn["quote_v2"]["reason"], "aggregate_context_unknown")
        self.assertEqual(turn["cost_kind"], "unknown")
        self.assertEqual(single["cost_usd"], "0.0040045")
        # Restore the prior algorithm's valid itemized charge on a turn.
        previous = dict(single, source=group["source"], id=group["id"])
        previous["quote_v2"]["version"] = result["rate_version"].replace(":3:", ":2:", 1)
        request = {"records": [previous]}
        self.assertEqual(node.invoke("pricing.quote", request)["records"], [previous])
        simulation = node.invoke("litellm.compare", request)
        self.assertTrue(simulation["comparisons"][0]["changed"])
        self.assertEqual(simulation["records"][0], turn)
        self.assertEqual(node.invoke("pricing.quote", request)["records"], [previous])

    def test_switch_keys_are_replayed_without_rebilling_or_publication(self):
        node = self.node
        node.pair(self.hub, "wss://127.0.0.1:41001")
        costs = {"claude": "0.01", "gemini": "0", "opencode": "0.02", "pi": None,
                 "grokbuild": "0.03"}
        data = old_ledger(node, [old_row(app, cost=costs[app]) for app in IDS])
        initial = node.invoke("telemetry.import", data, apply=True)
        self.assertEqual(initial["inserted"], 5)
        self.assertEqual(initial["after"]["recorded_usd"], "0.06")
        self.assertEqual(initial["after"]["unknown_requests"], 1)
        self.install()
        charge(node)
        pricing(node, "pi", input="1", output="1", cache_read="1", cache_write="1")
        for app in IDS:
            result = node.invoke("telemetry.sync", app=app, apply=True)
            self.assertEqual((result["usage"]["records"], result["usage"]["conflicts"],
                              result["pending"]), (1, 0, 0))
        # A later native response must retain the higher-authority import,
        # even after the first replay recorded a native coverage witness.
        file = self.samples["claude"]
        final = json.loads(file.read_text())
        final["message"]["usage"]["service_tier"] = "priority"
        write_lines(file, final)
        revised = node.invoke("telemetry.sync", app="claude", apply=True)
        self.assertEqual((revised["usage"]["records"], revised["usage"]["conflicts"],
                          revised["pending"]), (1, 0, 0))
        again = node.invoke("telemetry.import", data, apply=True)
        self.assertEqual((again["duplicates"], again["updated"], again["conflicts"]), (5, 0, 0))
        self.assertEqual(again["after"], initial["after"])
        for row in node.invoke("telemetry.history")["records"]:
            app = row["app"]
            self.assertEqual((row["id"], fields(row)), (IDS[app], COUNTERS[app]))
            self.assertEqual(row.get("cost_usd"), costs[app])
            self.assertEqual(row["cost_kind"], "unknown" if app == "pi" else "recorded")
            self.assertNotIn("quote_v2", row)
        # Only an explicit, scoped command may supply that missing price.
        self.assertEqual(node.invoke("telemetry.reprice", {"source": "session_log"})["eligible"], 0)
        result = node.invoke("telemetry.reprice", {"source": "pi_session"}, apply=True)
        self.assertEqual((result["eligible"], result["repriced"]), (1, 1))
        self.assertEqual(result["estimated_usd"], "0.000049")
        self.assertEqual(node.invoke("telemetry.summary")["recorded_usd"], "0.06")

    def test_legacy_counter_conflict_is_isolated_and_other_revisions_progress(self):
        node = self.node
        node.pair(self.hub, "wss://127.0.0.1:41001")
        self.install()
        pricing(node, "claude", input="1", output="2", cache_read="0.5", cache_write="3")
        data = old_ledger(node, [old_row("claude", counters=(10, 19, 3, 4), cost="3")])
        node.invoke("telemetry.import", data, apply=True)
        file = self.samples["claude"]
        original = file.read_text()
        sibling = json.loads(original)
        sibling["message"]["id"] = "msg_second"
        file.write_text(original + json.dumps(sibling) + "\n")
        reply = node.run("invoke", "telemetry.sync", "--app", "claude", "--apply", fail=True)
        result = json.loads(reply.stdout)["result"]
        self.assertEqual((result["status"], result["usage"]["quarantined"],
                          result["usage"]["records"], result["pending"]), ("partial", 1, 1, 1))
        issue, = node.invoke("telemetry.conflicts", app="claude")["conflicts"]
        self.assertEqual(issue["event"], IDS["claude"])

        sibling["message"]["usage"]["output_tokens"] = 25
        file.write_text(original + json.dumps(sibling) + "\n")
        updated = node.invoke("telemetry.sync", app="claude", apply=True)
        self.assertEqual((updated["usage"]["records"], updated["pending"]), (1, 2))
        rows = {r["id"]: r for r in node.invoke("telemetry.history")["records"]}
        self.assertEqual(len(rows), 2)
        old = rows[IDS["claude"]]
        self.assertEqual((old["output"], old["cost_usd"]), (19, "3"))
        new = rows["session:msg_second"]
        self.assertEqual((new["revision"], new["output"], new["cost_usd"]), (2, 25, "0.0000735"))
        with closing(sqlite3.connect(node.home / "data/sync/delivery.db")) as db:
            queued = [json.loads(body)["records"] for body, in db.execute(
                "SELECT body FROM outbox ORDER BY id")]
        self.assertEqual([[row["id"] for row in batch] for batch in queued], [[new["id"]]] * 2)
        self.assertEqual([batch[0]["revision"] for batch in queued], [1, 2])

    def test_proxy_coverage_and_aggregate_source_are_auditable(self):
        node = self.node
        self.install()
        for app in ("opencode", "grokbuild"):
            node.invoke("telemetry.sync", app=app, apply=True)
        # A single proxy observation matches exactly at the inclusive time
        # edge. Two Grok calls sum to a prompt, but neither proves a match.
        data = old_ledger(node, [
            old_row("opencode", key="exact", source="proxy", at=AT + 600, cost="1"),
            old_row("grokbuild", key="part-one", source="proxy", counters=(6, 11, 4, 0), cost="0.1"),
            old_row("grokbuild", key="part-two", source="proxy", counters=(8, 13, 3, 0), cost="0.2"),
        ])
        result = node.invoke("telemetry.import", data, apply=True)
        self.assertEqual((result["inserted"], result["excluded"]), (3, 1))
        excluded, = node.invoke("telemetry.exclusions")["items"]
        self.assertEqual(excluded["reason"], "proxy_match_600s")
        self.assertEqual(excluded["excluded"]["id"], IDS["opencode"])
        self.assertEqual(excluded["witness"]["id"], "exact")
        self.assertEqual(node.invoke("telemetry.summary", {"source": SOURCE["opencode"]})["requests"], 0)
        stored = node.invoke("telemetry.sources", {"app": "opencode"})["items"]
        hidden, = [row for row in stored if row["source"] == SOURCE["opencode"]]
        self.assertEqual((hidden["raw_rows"], hidden["excluded_rows"]), (1, 1))

        scope = {"app": "grokbuild"}
        gross = node.invoke("telemetry.summary", scope)
        self.assertEqual((gross["requests"], gross["prompt_model_groups"]), (3, 1))
        sources = node.invoke("telemetry.sources", scope)["items"]
        group, = [row for row in sources if row["source"] == SOURCE["grokbuild"]]
        self.assertEqual((group["request_unit"], group["proxy_matching"]),
                         ("prompt_model", "aggregate_only"))
        for source, count, unknown in (("grok_session", 1, 1), ("proxy", 2, 0)):
            view = {**scope, "source": source}
            report = node.invoke("analysis.usage", view)
            total = report["total"]
            self.assertEqual((total["requests"], total["unknown_requests"]), (count, unknown))
            self.assertEqual(fields(total), COUNTERS["grokbuild"])
            self.assertEqual(report["performance"]["requests"], count - unknown)
            rows = node.invoke("telemetry.history", {**view, "limit": 1})
            self.assertEqual(rows["records"][0]["source"], source)
            self.assertEqual(rows["has_more"], count == 2)
        self.assertEqual(node.invoke("telemetry.summary", {"channel": "gateway"})["requests"], 0)


if __name__ == "__main__":
    unittest.main()
