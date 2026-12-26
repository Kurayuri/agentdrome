#!/usr/bin/env python3
"""Real mTLS links and both gateway protocols, with a loopback-only stub upstream."""
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
from pathlib import Path
import secrets
import tempfile
import threading
import time
import unittest
from urllib.request import ProxyHandler, Request, build_opener

from support import Host, http, port, until


class Upstream(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_POST(self):
        data = json.loads(self.rfile.read(int(self.headers["content-length"])))
        codex = self.path == "/v1/responses"
        auth = (self.headers.get("authorization") == "Bearer " + self.server.secret if codex
                else self.headers.get("x-goog-api-key") == self.server.secret)
        self.server.observed.append((self.path, auth, self.headers.get("x-drop")))
        if not auth:
            self.send_error(403)
            return
        if data.get("reject"):
            code, mime = 429, "application/json"
            chunks = [json.dumps({"detail": self.server.secret}).encode()]
        elif codex:
            code, mime = 200, "text/event-stream"
            output = {"type": "response.completed", "response": {
                "id": "resp_example", "model": "actual-model", "service_tier": "priority",
                "usage": {"input_tokens": 123, "input_tokens_details": {"cached_tokens": 23},
                          "output_tokens": 15}}}
            raw = b'data: {"type":"response.output_text.delta","delta":"private-output"}\r\n\r\n'
            if data.get("burst"):
                raw *= 16_384
            if not data.get("cancel"):
                raw += b"data: " + json.dumps(output).encode() + b"\n\ndata: [DONE]\n\n"
            chunks = [raw] if data.get("burst") else [raw[i:i+17] for i in range(0, len(raw), 17)]
        else:
            code, mime = 200, "application/json"
            chunks = [json.dumps({"modelVersion": "gemini-test", "usageMetadata": {
                "serviceTier": "standard", "promptTokenCount": 7, "cachedContentTokenCount": 2,
                "candidatesTokenCount": 10, "thoughtsTokenCount": 4}}).encode()]
        self.send_response(code)
        self.send_header("content-type", mime)
        if not data.get("hold"):
            self.send_header("content-length", str(sum(map(len, chunks))))
        self.send_header("X-Secret", self.server.secret)
        self.end_headers()
        for chunk in chunks:
            self.wfile.write(chunk)
            self.wfile.flush()
        if data.get("hold"):
            self.server.release.wait(timeout=12)


# A synthetic CLI receives only the local relay credential, makes one call,
# and emits a boolean. Keys are never sent to stdout, a file or the test log.
MOCK = '''#!/usr/bin/env python3
import json, os, urllib.request
url = os.environ["GOOGLE_GEMINI_BASE_URL"]
if not url.startswith("http://127.0.0.1:"):
    raise SystemExit("not a fixture")
key = os.environ["GEMINI_API_KEY"]
assert key.startswith("ad-")
req = urllib.request.Request(url + "/v1beta/models/gemini-test:generateContent",
                             b'{"contents":[]}', {"x-goog-api-key": key})
with urllib.request.build_opener(urllib.request.ProxyHandler({})).open(req, timeout=15) as res:
    print(json.dumps({"ok": json.load(res)["modelVersion"] == "gemini-test"}))
'''


class Fleet(unittest.TestCase):
    def test_one_hub_two_nodes_keep_commands_grants_and_samples_separate(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        hub = Host(temp.name, "central", "hub")
        laptop, desktop = [Host(temp.name, name, "node") for name in ("laptop", "desktop")]
        self.addCleanup(hub.stop)
        address = "127.0.0.1:" + str(port())
        for node in (laptop, desktop):
            self.addCleanup(node.stop)
            hub.pair(node)
            node.pair(hub, "wss://" + address)
            node.quota_plugin()
        account = hub.invoke("account.save", {
            "name": "Fixture", "app": "codex", "custody": "hub", "kind": "api_key",
            "nodes": [laptop.id], "api_key": "synthetic-" + secrets.token_hex(16),
        }, apply=True)
        offer = hub.invoke("provider.save", {
            "app": "codex", "account_id": account["id"], "protocol": "responses",
            "name": "Fixture", "model": "demo", "base_url": "https://example.invalid/v1",
        }, apply=True)
        hub.start("--peer-listen", address)
        laptop.start()
        desktop.start()
        until(lambda: all(hub.online(n) for n in (laptop, desktop)), "both peers online")
        self.assertEqual({n["id"] for n in hub.json("nodes")}, {hub.id, laptop.id, desktop.id})

        def providers(node):
            return [p["id"] for p in node.invoke("provider.list")["providers"]]

        until(lambda: providers(laptop) == [offer["id"]], "assigned catalog")
        self.assertEqual(providers(desktop), [])
        plan = hub.json("--node", laptop.id, "invoke", "telemetry.sync",
                        "--app", "codex", "--input", '{"usage":false}')
        op = plan["operation_id"]
        hub.run("--node", desktop.id, "confirm", op, fail=True)
        self.assertEqual(hub.json("--node", laptop.id, "confirm", op)["status"], "ok")
        hub.run("--node", laptop.id, "confirm", op, fail=True)
        self.assertEqual(desktop.invoke("telemetry.quota")["observations"], [])
        until(lambda: laptop.invoke("telemetry.health", app="codex")["pending"] == 0,
              "first batch acknowledged")
        laptop.stop()
        until(lambda: not hub.online(laptop), "laptop offline")
        self.assertTrue(hub.online(desktop))
        hub.invoke("telemetry.sync", {"usage": False}, app="codex", target=desktop.id, apply=True)
        until(lambda: desktop.invoke("telemetry.health", app="codex")["pending"] == 0,
              "independent second batch acknowledged")
        samples = hub.invoke("telemetry.quota")["observations"]
        self.assertCountEqual([s["node"] for s in samples], [laptop.id, desktop.id])
        for node in (laptop, desktop):
            rows = hub.invoke("telemetry.quota", {"node": node.id})["observations"]
            self.assertEqual([row["node"] for row in rows], [node.id])


class Pair(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.hub = Host(temp.name, "central", "hub")
        self.node = Host(temp.name, "worker", "node")
        self.addCleanup(self.hub.stop)
        self.addCleanup(self.node.stop)
        self.listener = "127.0.0.1:" + str(port())
        self.hub.pair(self.node)
        self.node.pair(self.hub, "wss://" + self.listener)
        self.start_hub()
        self.node.start()
        until(lambda: self.hub.online(self.node) and self.node.online(self.hub), "pairing")

    def start_hub(self):
        self.hub.start("--peer-listen", self.listener)

    def test_offline_local_writes_and_separate_delivery(self):
        hub, node = self.hub, self.node
        node.quota_plugin()
        status = hub.json("--node", node.id, "status")
        self.assertEqual(status["node"]["id"], node.id)
        self.assertEqual(len(status["instances"]), 4)
        self.assertIn("forbidden", hub.invoke("account.save", target=node.id, fail=True))
        self.assertIn("forbidden", hub.invoke("plugin.disable", {"id": "sync"},
                                               target=node.id, fail=True))
        quota = hub.invoke("quota.collect", app="codex", target=node.id, apply=True)
        self.assertEqual(quota["provider"], "fixture")
        hub.stop()
        until(lambda: not node.online(hub), "node observes disconnection")
        sessions = node.root / ".codex/sessions"
        sessions.mkdir(parents=True)
        rows = [{"type": "session_meta", "payload": {"id": "synthetic"}},
                {"type": "turn_context", "payload": {"model": "demo"}},
                {"type": "event_msg", "timestamp": 90, "payload": {
                    "type": "token_count", "info": {"last_token_usage": {
                        "input_tokens": 10, "cached_input_tokens": 3, "output_tokens": 6}}}}]
        (sessions / "rollout-one.jsonl").write_text("\n".join(map(json.dumps, rows)) + "\n")
        result = node.invoke("telemetry.sync", app="codex", apply=True)
        self.assertEqual(result["pending"], 2)
        self.assertEqual(node.invoke("telemetry.summary")["input"], 7)
        self.assertEqual(len(node.invoke("telemetry.quota")["observations"]), 1)
        self.start_hub()
        until(lambda: hub.online(node), "reconnect")
        until(lambda: node.invoke("telemetry.health", app="codex")["pending"] == 0, "drain")
        report = hub.invoke("telemetry.history")["records"]
        self.assertEqual([(r["node"], r["input"], r["output"]) for r in report], [(node.id, 7, 6)])
        observations = hub.invoke("telemetry.quota")["observations"]
        self.assertEqual(len(observations), 1)
        self.assertEqual(observations[0]["metrics"][0]["percent"], 37.5)
        self.assertEqual(observations[0]["node"], node.id)
        node.stop()
        until(lambda: not hub.online(node), "worker offline")
        error = hub.invoke("quota.collect", target=node.id, app="codex", apply=True, fail=True)
        self.assertIn("offline", error)
        node.start()
        until(lambda: hub.online(node), "worker reconnect")
        audit = node.json("audit")["entries"]
        count = sum(e["capability"] == "quota.collect" and e["status"] == "ok" for e in audit)
        self.assertEqual(count, 1, "offline command must not be replayed")

    def grant(self, app, server):
        data = {"name": app + " integration", "app": app, "custody": "hub", "kind": "api_key",
                "nodes": [self.node.id], "api_key": server.secret}
        account = self.hub.invoke("account.save", data, apply=True)
        self.assertNotIn(server.secret, json.dumps(account))
        url = "http://127.0.0.1:" + str(server.server_port)
        is_codex = app == "codex"
        provider = self.hub.invoke("provider.save", {
            "app": app, "account_id": account["id"], "protocol": "responses" if is_codex else "gemini",
            "name": app + " test", "model": "demo", "base_url": url + ("/v1" if is_codex else "")
        }, apply=True)
        return account, provider

    def assigned(self, provider):
        return next((p for p in self.node.invoke("provider.list")["providers"]
                     if p["id"] == provider["id"] and p["assigned"]), None)

    def upstream(self):
        server = ThreadingHTTPServer(("127.0.0.1", 0), Upstream)
        self.addCleanup(server.server_close)
        server.secret = "upstream-only-" + secrets.token_hex(24)
        server.observed = []
        server.release = threading.Event()
        threading.Thread(target=server.serve_forever, daemon=True).start()
        self.addCleanup(server.shutdown)
        self.addCleanup(server.release.set)
        return server

    def test_stream_closes_before_upstream_eof_and_ledger_recovers(self):
        hub, node = self.hub, self.node
        server = self.upstream()
        _, provider = self.grant("codex", server)
        offered = until(lambda: self.assigned(provider), "assigned provider")
        lease = node.run("credential", "--app", "codex", "--provider", offered["id"],
                         "--revision", str(offered["revision"])).stdout
        hub.json("plugin", "disable", "telemetry", "--apply")
        request = Request(offered["base_url"] + "/responses", b'{"hold":true}',
                          {"Authorization": "Bearer " + lease})
        with build_opener(ProxyHandler({})).open(request, timeout=6) as stream:
            for line in stream:
                if line.strip() == b"data: [DONE]":
                    break
            else:
                self.fail("missing stream terminator")
        # The origin is still holding the stream open and the ledger is down.
        health = lambda: hub.invoke("telemetry.health", app="codex")
        until(lambda: health()["gateway_pending"] == 1, "durable hub observation", seconds=6)
        self.assertEqual(health()["gateway_pending_by_node"], {node.id: 1})
        server.release.set()
        hub.json("plugin", "enable", "telemetry", "--apply")
        until(lambda: health()["gateway_pending"] == 0, "ledger recovery")
        self.assertEqual(hub.invoke("telemetry.summary", {"channel": "gateway"})["requests"], 1)
        self.assertEqual(len(server.observed), 1, "only accounting may retry")

    def test_cancelled_stream_is_recorded_once_without_inventing_token_counts(self):
        hub, node = self.hub, self.node
        server = self.upstream()
        account, provider = self.grant("codex", server)
        offered = until(lambda: self.assigned(provider), "assigned provider")
        lease = node.run("credential", "--app", "codex", "--provider", offered["id"],
                         "--revision", str(offered["revision"])).stdout
        request = Request(offered["base_url"] + "/responses",
                          b'{"cancel":true,"hold":true,"model":"requested","service_tier":"fast"}',
                          {"Authorization": "Bearer " + lease})
        with build_opener(ProxyHandler({})).open(request, timeout=6) as stream:
            self.assertIn(b"private-output", stream.readline())
        records = lambda: hub.invoke("telemetry.history", {"channel": "gateway"})["records"]
        rows = until(records, "caller cancellation", seconds=8)
        server.release.set()
        self.assertEqual(len(rows), 1)
        self.assertEqual(len(server.observed), 1)
        row, meta = rows[0], rows[0]["metadata_v2"]
        self.assertEqual((row["node"], row["success_count"]), (node.id, 0))
        self.assertEqual(meta["account_ref"], account["id"])
        self.assertEqual(meta["provider_ref"], provider["id"])
        self.assertEqual(meta["request_tier"], "fast")
        self.assertEqual(meta["outcome"], "cancelled")
        self.assertFalse(meta["tokens_known"])
        self.assertNotIn("cost_usd", row)
        self.assertNotIn("private-output", json.dumps(rows))
        self.assertEqual(records(), rows)

    def test_high_volume_stream_is_not_cut_off_or_retried(self):
        hub, node = self.hub, self.node
        server = self.upstream()
        _, provider = self.grant("codex", server)
        offered = until(lambda: self.assigned(provider), "assigned provider")
        lease = node.run("credential", "--app", "codex", "--provider", offered["id"],
                         "--revision", str(offered["revision"])).stdout
        request = Request(offered["base_url"] + "/responses", b'{"burst":true}',
                          {"Authorization": "Bearer " + lease})
        with build_opener(ProxyHandler({})).open(request, timeout=20) as response:
            # A large SSE burst shares the session with an interactive query.
            time.sleep(0.04)
            self.assertEqual(hub.json("--node", node.id, "capabilities")["node"]["id"], node.id)
            body = response.read()
        self.assertGreater(len(body), 1024 * 1024)
        self.assertEqual(body.count(b'"delta":"private-output"'), 16_384)
        self.assertTrue(body.endswith(b"data: [DONE]\n\n"))
        self.assertEqual(len(server.observed), 1)
        until(lambda: hub.invoke("telemetry.summary", {"channel": "gateway"})["requests"] == 1,
              "exactly one chargeable observation")

    def test_gateway_revocation_and_session_binding(self):
        hub, node = self.hub, self.node
        server = self.upstream()
        account, provider = self.grant("codex", server)
        _, agy = self.grant("agy", server)
        offered = until(lambda: self.assigned(provider), "assigned provider")
        offered_agy = until(lambda: self.assigned(agy), "Gemini offer")
        self.assertEqual(offered["base_url"], node.base + "/gateway/" + provider["id"] + "/v1")
        self.assertNotEqual(offered["revision"], provider["revision"])
        command = ["credential", "--app", "codex", "--provider", offered["id"],
                   "--revision", str(offered["revision"])]
        lease = node.run(*command).stdout
        self.assertTrue(lease.startswith("ad-") and server.secret not in lease)
        endpoint = offered["base_url"]
        self.assertEqual(http(endpoint, "/responses", "invalid", {})[0], 401)
        self.assertEqual(http(node.base, "/api/v1/snapshot", lease)[0], 401)
        self.assertEqual(http(endpoint, "/responses", lease, {}, {"Origin": node.base})[0], 401)
        self.assertEqual(http(endpoint, "/unsupported", lease, {})[0], 502)
        payload = {"model": "demo", "service_tier": "default", "input": "private-input"}
        status, headers, body = http(endpoint, "/responses?secret=drop", lease, payload,
                                     {"X-Drop": "never-forward"})
        self.assertEqual(status, 200)
        self.assertIsNone(headers.get("X-Secret"))
        self.assertEqual(headers["Content-Type"], "text/event-stream")
        self.assertTrue(body.endswith(b"data: [DONE]\n\n"))
        self.assertIn(b"private-output", body)
        status, _, err = http(endpoint, "/responses", lease, {"reject": True})
        self.assertEqual(status, 429)
        self.assertNotIn(server.secret.encode(), err)
        mock = Path(node.env["AGENTDROME_AGY_BIN"])
        mock.write_text(MOCK)
        mock.chmod(0o700)
        result = hub.invoke("provider.activate", {"provider_id": offered_agy["id"]}, app="agy",
                            target=node.id, apply=True)
        self.assertEqual(result["scope"], "managed_cli")
        self.assertTrue(node.json("launch", "agy")["ok"])
        self.assertEqual(server.observed, [("/v1/responses", True, None), ("/v1/responses", True, None),
            ("/v1beta/models/gemini-test:generateContent", True, None)])
        until(lambda: hub.invoke("telemetry.summary", {"channel": "gateway"})["requests"] == 3,
              "gateway observations")
        rows = hub.invoke("telemetry.history", {"channel": "gateway"})["records"]
        rejected, = [r for r in rows if r["status_code"] == 429]
        self.assertEqual(rejected["metadata_v2"]["outcome"], "failed")
        self.assertFalse(rejected["metadata_v2"]["tokens_known"])
        self.assertNotIn("cost_usd", rejected)
        metrics = {r["app"]: (r["node"], r["input"], r["output"], r["tier"], r["tier_source"])
                   for r in rows if r["success_count"] == 1}
        measured, = [r for r in rows if r["app"] == "codex" and r["success_count"] == 1]
        meta = measured["metadata_v2"]
        self.assertEqual((meta["request_tier"], meta["response_tier"]), ("default", "priority"))
        self.assertEqual((meta["evidence"], meta["account_ref"]), ("verified", account["id"]))
        self.assertEqual(meta["provider_revision"], str(provider["revision"]))
        self.assertTrue(meta["request_id"].startswith("response:"))
        self.assertNotIn("resp_example", json.dumps(rows))
        self.assertEqual((measured["request_model"], measured["pricing_model"]),
                         ("demo", "actual-model"))
        self.assertEqual(metrics, {"codex": (node.id, 100, 15, "priority", "response"),
                                   "agy": (node.id, 5, 14, "standard", "response")})
        self.assertEqual(hub.invoke("telemetry.summary")["requests"], 0)
        for private in ["private-output", "private-input", server.secret, lease]:
            self.assertNotIn(private, json.dumps(rows))
            self.assertNotIn(private, json.dumps(hub.json("audit")))
        # A short-lived direct CLI invocation has no loopback relay or live assignment.
        old_port = node.endpoint["port"]
        node.stop()
        node.run(*command, fail=True)
        new_port = port()
        while new_port == old_port:
            new_port = port()
        node.start(web_port=new_port)
        until(lambda: hub.online(node), "reconnected to a new local port")
        until(lambda: (self.assigned(provider) or {}).get("base_url", "").startswith(node.base + "/"),
              "relay rebind")
        node.run(*command, fail=True)
        current = self.assigned(provider)
        command[-1] = str(current["revision"])
        lease = node.run(*command).stdout
        endpoint = current["base_url"]
        self.assertEqual(http(endpoint, "/responses", lease, payload)[0], 200)
        # Revocation must take effect on the hub before the next offers poll.
        hub.invoke("account.save", {"id": account["id"], "app": "codex", "name": account["name"],
            "kind": "api_key", "custody": "hub", "nodes": []}, apply=True)
        before = len(server.observed)
        self.assertIn(http(endpoint, "/responses", lease, payload)[0], [401, 403, 502])
        self.assertEqual(len(server.observed), before)
        until(lambda: not self.assigned(provider), "revoked offer")
        self.assertEqual(http(endpoint, "/responses", lease, payload)[0], 401)
        node.run(*command, fail=True)
        for file in node.home.rglob("*"):
            if file.is_file() and "installed" not in file.parts:
                self.assertNotIn(server.secret.encode(), file.read_bytes(), file.name)


if __name__ == "__main__":
    unittest.main()
