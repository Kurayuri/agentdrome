"""Drive real one-shot plugin processes using two disposable roots and no user services."""
from hashlib import sha256
from pathlib import Path
import json
import os
import subprocess
import tempfile
import unittest

BIN = Path(os.environ.get("AGENTDROME_PLUGIN_DIR", Path(__file__).resolve().parents[3] / "target/debug"))


class Host:
    def __init__(self, home, role):
        self.home = home
        self.role = role
        self.collector = None
        self.reject_ingest = False
        self.hub_id = "original-hub" if role == "node" else None

    def call(self, name, data, plugin=None, phase=None):
        plugin = plugin or name.split(".")[0]
        phase = phase or ("apply" if name in ("telemetry.ingest", "telemetry.sync",
                                              "telemetry.ack", "telemetry.observe", "telemetry.flush") else "query")
        directory = self.home / "data" / plugin
        directory.mkdir(parents=True, exist_ok=True)
        env = dict(HOME=str(self.home), AGENTDROME_PLUGIN_DATA=str(directory),
                   AGENTDROME_HOST="synthetic-host", AGENTDROME_HOME=str(self.home))
        request = dict(capability=name, node="source", role=self.role, hub_id=self.hub_id, app="codex",
                       phase=phase, input=data, instance="default")
        with subprocess.Popen([BIN / ("agentdrome-" + plugin)], env=env, cwd=directory,
                              stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True) as proc:
            request = {"jsonrpc": "2.0", "id": 1, "method": "invoke", "params": request}
            if plugin == "sync" and self.collector is not None:
                request["resolved"] = {"usage.collect": {"id": "fixture", "version": "1"},
                                       "telemetry.compare": {}}
            while True:
                proc.stdin.write(json.dumps(request) + "\n")
                proc.stdin.flush()
                frame = json.loads(proc.stdout.readline())
                if "error" in frame:
                    raise AssertionError(frame["error"])
                if "result" in frame:
                    return frame["result"]
                if frame["method"] != "host.call":
                    raise AssertionError("unexpected frame")
                params = frame["params"]
                request = {"jsonrpc": "2.0", "id": frame["id"]}
                if params["capability"] == "runtime.transcripts":
                    request["result"] = {"roots": []}
                elif self.collector is not None and params["capability"] == "usage.collect":
                    request["result"] = self.collector(params["input"])
                elif self.reject_ingest and params["capability"] == "telemetry.ingest":
                    request["error"] = {"message": "fixture rejection"}
                else:
                    request["result"] = self.call(params["capability"], params["input"])


class Delivery(unittest.TestCase):
    def test_only_separate_pages_can_correct_the_same_usage_event(self):
        with tempfile.TemporaryDirectory() as temp:
            node = Host(Path(temp) / "node", "node")
            hub = Host(Path(temp) / "hub", "hub")
            first = dict(id="event", at=23, app="codex", provider="native", model="demo",
                         source="session", input=10, output=5, revision=0)
            update = dict(first, revision=1, input=11)
            legacy = "codex_session:thread-v1:part:usage:resp_42"
            alias = "codex_session:supplement-v2:" + sha256(legacy.encode()).hexdigest()

            def sync(records, cursor, prior, review=False):
                cursors = []

                def collect(request):
                    cursors.append(request["cursor"])
                    return dict(records=records, cursor=cursor, has_more=False)

                node.collector = collect
                if review:
                    check = node.call("telemetry.review", {"candidate": "fixture"}, "sync")
                    self.assertEqual(check["reason"], "duplicate_event")
                    cursors.clear()
                result = node.call("telemetry.sync", {"quota": False}, "sync")
                self.assertEqual(cursors, [prior])
                return result

            for records in ([first, update], [first, first], [dict(first, id=legacy), dict(update, id=alias)]):
                result = sync(records, "p1", None, review=True)
                self.assertEqual(result["status"], "failed")
                self.assertEqual(result["usage"]["error"], "usage_collect_or_price_failed")
                health = node.call("telemetry.health", {}, "sync")
                self.assertEqual((health["pending"], health["staged"], health["quarantined"]), (0, 0, 0))
                self.assertNotIn("checkpoint", health["usage"])
                self.assertEqual(node.call("telemetry.summary", {})["requests"], 0)

            # Correct the malformed page and send the revision on its own next
            # page. Losing either receipt must never strand later deliveries.
            def deliver(records, cursor, prior, change):
                self.assertEqual(sync(records, cursor, prior)["status"], "ok")
                batch = node.call("telemetry.pending", {"lane": "usage"}, "sync")
                self.assertEqual(hub.call("telemetry.ingest", batch["batch"])[change], len(records))
                replay = hub.call("telemetry.ingest", batch["batch"])
                self.assertEqual((replay["duplicates"], replay["conflicts"]), (len(records), 0))
                node.call("telemetry.ack", {"lane": "usage", "id": batch["id"], "digest": batch["digest"]}, "sync")

            deliver([first, dict(first, id="other")], "p1", None, "inserted")
            self.assertEqual(sync([first, update], "p2", "p1")["status"], "failed")
            self.assertEqual(node.call("telemetry.summary", {})["input"], 20)
            deliver([update], "p2", "p1", "updated")
            self.assertEqual(node.call("telemetry.health", {}, "sync")["pending"], 0)
            for host in (node, hub):
                totals = host.call("telemetry.summary", {})
                self.assertEqual((totals["requests"], totals["input"]), (2, 21))

    def test_mixed_gateway_receipt_retains_only_the_actual_conflict(self):
        with tempfile.TemporaryDirectory() as temp:
            hub = Host(Path(temp) / "hub", "hub")
            def row(ident, count):
                return dict(id="gateway:" + ident, at=500, app="codex", provider="p",
                            model="demo", source="gateway", input=count, output=5, status_code=200)
            hub.call("telemetry.ingest", {"records": [row("one", 99)]})
            hub.reject_ingest = True
            for key in ("one", "two"):
                hub.call("telemetry.observe", {"record": row(key, 10)}, "sync")
            hub.reject_ingest = False
            self.assertEqual(len(hub.call("telemetry.destinations", {}, "sync")["targets"]), 1)
            result = hub.call("telemetry.flush", {}, "sync")
            self.assertEqual((result["delivered"], result["pending"]), (1, 1))
            self.assertEqual(hub.call("telemetry.destinations", {}, "sync")["targets"], [])
            self.assertEqual(hub.call("telemetry.flush", {}, "sync")["attempted"], 0)
            history = hub.call("telemetry.summary", {"channel": "gateway"})
            self.assertEqual((history["requests"], history["input"]), (2, 109))

    def test_observe_prices_actual_response_tier_and_keeps_sessions_separate(self):
        with tempfile.TemporaryDirectory() as temp:
            hub = Host(Path(temp) / "hub", "hub")
            price = hub.home / "data/pricing/rates.json"
            price.parent.mkdir(parents=True)
            price.write_text(json.dumps({
                "demo": {"input": "1", "output": "4"},
                "demo@priority": {"input": "10", "output": "40"},
            }))
            counters = dict(at=500, app="codex", provider="p", model="demo", input=10, output=5)
            local = dict(counters, source="codex_session", id="session:1")
            observed = dict(counters, source="gateway", id="gateway:one", tier="priority",
                            tier_source="response", first_token_ms=0, status_code=200)
            self.assertEqual(hub.call("telemetry.ingest", {"records": [local]})["inserted"], 1)
            hub.reject_ingest = True
            self.assertEqual(hub.call("telemetry.observe", {"record": observed}, "sync")["status"], "queued")
            health = hub.call("telemetry.health", {}, "sync")
            self.assertEqual(health["gateway_pending"], 1)
            self.assertEqual(health["gateway_pending_by_node"], {"source": 1})
            self.assertEqual(health["pending"], 0)
            self.assertEqual(hub.call("telemetry.summary", {"channel": "gateway"})["requests"], 0)
            # Restart against persisted inbox state with a different price catalog.
            hub = Host(hub.home, "hub")
            price.write_text("{}")
            self.assertEqual(hub.call("telemetry.flush", {}, "sync")["delivered"], 1)
            self.assertEqual(hub.call("telemetry.flush", {}, "sync")["attempted"], 0)
            self.assertEqual(hub.call("telemetry.health", {}, "sync")["gateway_pending"], 0)
            self.assertEqual(hub.call("telemetry.observe", {"record": observed}, "sync")["duplicates"], 1)
            gateway = {"channel": "gateway"}
            self.assertEqual(hub.call("telemetry.summary", gateway)["estimated_usd"], "0.0003")
            self.assertEqual(hub.call("telemetry.summary", {})["requests"], 1)
            self.assertEqual(hub.call("telemetry.history", {})["records"][0]["id"], "session:1")
            row = hub.call("telemetry.history", gateway)["records"][0]
            self.assertEqual((row["id"], row["node"], row["tier_source"]), ("gateway:one", "source", "response"))
            self.assertFalse((hub.home / "data/sync/delivery.db").exists())

    def test_real_plugins_with_disconnected_node(self):
        with tempfile.TemporaryDirectory() as temp:
            node = Host(Path(temp) / "node", "node")
            hub = Host(Path(temp) / "hub", "hub")
            sessions = node.home / ".codex" / "sessions"
            sessions.mkdir(parents=True)
            lines = [
                {"type": "session_meta", "payload": {"id": "example"}},
                {"type": "turn_context", "payload": {"model": "demo"}},
                {"type": "event_msg", "timestamp": 23, "payload": {"type": "token_count", "info": {
                    "last_token_usage": {"input_tokens": 10, "cached_input_tokens": 2, "output_tokens": 5}}}},
            ]
            (sessions / "rollout-example.jsonl").write_text("\n".join(map(json.dumps, lines)))
            price = node.home / "data/pricing/rates.json"
            price.parent.mkdir(parents=True)
            price.write_text(json.dumps({"demo": {"input": "1", "output": "4", "cache_read": "0.5"}}))
            sync = lambda: node.call("telemetry.sync", {"quota": False}, "sync")
            node.reject_ingest = True
            self.assertEqual(sync()["status"], "failed")
            node.reject_ingest = False
            self.assertEqual(sync()["pending"], 1)
            self.assertEqual(sync()["usage"]["records"], 0)
            self.assertEqual(node.call("telemetry.summary", {})["cost_usd"], "0.000029")
            self.assertEqual(hub.call("telemetry.summary", {})["requests"], 0)
            batch = node.call("telemetry.pending", {"lane": "usage"}, "sync")
            self.assertEqual(len(batch["digest"]), 64)
            node.hub_id = "another-hub"
            self.assertEqual(node.call("telemetry.pending", {"lane": "usage"}, "sync"), {"id": None})
            self.assertEqual(node.call("telemetry.health", {}, "sync")["paused"], 1)
            node.hub_id = "original-hub"
            self.assertEqual(node.call("telemetry.pending", {"lane": "usage"}, "sync"), batch)
            self.assertEqual(hub.call("telemetry.ingest", batch["batch"])["inserted"], 1)
            # Simulate losing the first response before acknowledgement.
            self.assertEqual(hub.call("telemetry.ingest", batch["batch"])["duplicates"], 1)
            with self.assertRaises(AssertionError):
                node.call("telemetry.ack", {"lane": "usage", "id": batch["id"], "digest": "0" * 64}, "sync")
            self.assertEqual(node.call("telemetry.health", {}, "sync")["pending"], 1)
            node.call("telemetry.ack", {"lane": "usage", "id": batch["id"], "digest": batch["digest"]}, "sync")
            self.assertEqual(node.call("telemetry.health", {}, "sync")["pending"], 0)
            self.assertEqual(node.call("telemetry.summary", {}), hub.call("telemetry.summary", {}))


if __name__ == "__main__":
    unittest.main()
