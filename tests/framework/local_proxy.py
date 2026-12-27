"""Local proxy acceptance with disposable clients, grants and loopback upstreams."""
from http.client import HTTPConnection
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
from pathlib import Path
import secrets
import tempfile
import threading
import unittest

from support import Host, http, port, until


PATH = {"responses": "/v1/responses", "chat": "/v1/chat/completions",
        "anthropic": "/v1/messages", "gemini": "/v1beta/models/demo:generateContent"}
PRIVATE = b"private-raw-model-data"
BODY = b'{ "model": "demo", "tools": [{"name":"private-raw-model-data"}] }'
USAGE = {"input_tokens": 12, "output_tokens": 4}
REPLIES = {
    "responses": {"id": "resp_x", "model": "demo", "status": "completed", "usage": USAGE},
    "chat": {"id": "chatcmpl-x", "object": "chat.completion", "model": "demo",
             "choices": [{"finish_reason": "stop"}], "usage": {"prompt_tokens": 12, "completion_tokens": 4}},
    "anthropic": {"id": "msg_x", "type": "message", "model": "demo", "stop_reason": "end_turn",
                  "usage": USAGE},
    "gemini": {"modelVersion": "demo", "usageMetadata": {"promptTokenCount": 12, "candidatesTokenCount": 4}},
}


class Upstream(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_POST(self):
        data = self.rfile.read(int(self.headers["content-length"]))
        auth = self.headers.get("authorization") == "Bearer " + self.server.key
        api = self.headers.get("x-api-key") == self.server.key
        google = self.headers.get("x-goog-api-key") == self.server.key
        self.server.calls.append((self.path, data, auth, api, google, self.headers.get("x-private")))
        if self.server.reply is None:
            return  # close after reading the request, before writing headers
        status, mime, body, hold = self.server.reply
        self.send_response(status)
        self.send_header("content-type", mime)
        self.send_header("x-secret", self.server.key)
        if status == 307:
            self.send_header("location", "/unexpected")
        if not hold:
            self.send_header("content-length", str(len(body) + getattr(self.server, "missing", 0)))
        self.end_headers()
        self.wfile.write(body)
        self.wfile.flush()
        if hold:
            self.server.release.wait(timeout=15)


class ProxyCase(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = tmp.name
        self.server = self.upstream()
        self.host = self.fresh("standalone")

    def upstream(self):
        s = ThreadingHTTPServer(("127.0.0.1", 0), Upstream)
        self.addCleanup(s.server_close)
        s.key = "synthetic-" + secrets.token_hex(24)
        s.calls = []
        s.release = threading.Event()
        s.reply = 200, "application/json", json.dumps(REPLIES["responses"]).encode(), False
        threading.Thread(target=s.serve_forever, args=(.05,), daemon=True).start()
        self.addCleanup(s.shutdown)
        self.addCleanup(s.release.set)
        return s

    def fresh(self, role):
        h = Host(self.root, role, role)
        self.addCleanup(h.stop)
        return h.start()

    def provider(self, wire="responses", model="demo"):
        h = self.host
        app = "agy" if wire == "gemini" else "codex"
        account = h.invoke("account.save", {"name": wire, "app": app, "kind": "api_key",
            "custody": "local", "api_key": self.server.key}, apply=True)
        root = f"http://127.0.0.1:{self.server.server_port}/team"
        return h.invoke("provider.save", {"name": wire, "app": app, "account_id": account["id"],
            "protocol": wire, "model": model, "base_url": root if app == "agy" else root + "/v1"}, apply=True)

    def enable(self, p):
        return self.host.json("proxy", "enable", p["app"], "--provider", p["id"], "--apply")["result"]["after"]

    def lease(self, app="codex", caller="cli", fail=False):
        h = self.host
        code, _, raw = http(h.base, "/internal", h.endpoint[caller],
                            {"method": "proxy.lease", "params": {"app": app, "native": False}})
        if fail:
            self.assertGreaterEqual(code, 400)
            return
        self.assertEqual(code, 200)
        grant = json.loads(raw)
        self.assertTrue(grant["api_key"].startswith("adp-"))
        self.assertTrue(grant["base_url"].startswith(h.base + "/proxy/" + app))
        return grant["api_key"]

    def request(self, key, wire="responses", body=BODY, path=None, headers=None, live=False):
        app = "agy" if wire == "gemini" else "codex"
        auth = {"anthropic": {"x-api-key": key}, "gemini": {"x-goog-api-key": key}}.get(
            wire, {"authorization": "Bearer " + key})
        conn = HTTPConnection("127.0.0.1", self.host.endpoint["port"], timeout=12)
        self.addCleanup(conn.close)
        conn.request("POST", "/proxy/" + app + (path or PATH[wire]), body,
                     {**auth, "content-type": "application/json", "x-private": "do-not-forward", **(headers or {})})
        resp = conn.getresponse()
        if live:
            return conn, resp
        self.assertIsNone(resp.headers.get("x-secret"))
        with resp:
            return resp.status, resp.read()

    def rows(self, count):
        def complete():
            rows = self.host.invoke("telemetry.history", {"channel": "gateway"})["records"]
            return rows if len(rows) >= count else None
        rows = until(complete, "local proxy measurements", seconds=10)
        self.assertEqual(len(rows), count)
        self.assertTrue(all(r["node"] == self.host.id and
                            r["metadata_v2"]["source_ref"] == "proxy:local" for r in rows))
        self.assertNotIn(PRIVATE, json.dumps(rows).encode())
        return rows



class LocalProxy(ProxyCase):
    def test_distinct_wires_forward_body_once_and_measure_on_local_node(self):
        keys = []
        for wire, message in REPLIES.items():
            p = self.provider(wire, "models/demo" if wire == "gemini" else "demo")
            self.enable(p)
            self.lease(p["app"], "web", fail=True)
            key = self.lease(p["app"])
            keys.append(key)
            reply = json.dumps({**message, "private": PRIVATE.decode()}, indent=2).encode()
            self.server.reply = 200, "application/json", reply, False
            self.assertEqual(self.request(key, wire), (200, reply))
            self.assertEqual(self.server.calls[-1], ("/team" + PATH[wire], BODY, wire in ("responses", "chat"),
                                                     wire == "anthropic", wire == "gemini", None))
            if wire in ("chat", "anthropic"):
                self.host.run("launch", "codex", "--proxy", fail=True)
        self.assertEqual(len(self.server.calls), 4)
        for row in self.rows(4):
            self.assertEqual((row["input"], row["output"], row["success_count"]), (12, 4, 1))
        self.host.stop()
        forbidden = [PRIVATE, self.server.key.encode(), *(key.encode() for key in keys)]
        for path in self.host.home.rglob("*"):
            if path.is_file():
                data = path.read_bytes()
                self.assertFalse(any(v in data for v in forbidden), path.name)

    def test_explicit_preview_revalidation_and_restart(self):
        h = self.host
        p = self.provider()
        h.invoke("proxy.resolve", app="codex", fail=True)
        h.invoke("proxy.configure", {"provider_id": p["id"], "enabled": True}, app="agy", fail=True)
        preview = h.json("proxy", "enable", "codex", "--provider", p["id"])
        self.assertNotIn("generation", preview["result"]["after"])
        self.assertFalse(h.json("proxy", "status", "codex")["result"]["enabled"])
        self.lease(fail=True)
        active = self.enable(p)
        self.assertTrue(h.invoke("proxy.status", app="codex")["ready"])
        old = self.lease()
        self.assertEqual(self.request(old)[0], 200)
        h.json("proxy", "disable", "codex", "--apply")
        self.assertEqual(self.request(old)[0], 403)
        self.assertNotEqual(self.enable(p)["generation"], active["generation"])
        self.assertEqual(self.request(old)[0], 403)
        current = self.lease()
        h.stop()
        h.start()
        self.assertEqual(self.request(current)[0], 401)
        new = self.lease()
        h.invoke("account.save", {"id": p["account_id"], "app": "codex", "name": "responses",
            "kind": "api_key", "custody": "local", "api_key": "rotated-synthetic-key"}, apply=True)
        self.assertFalse(h.invoke("proxy.status", app="codex")["ready"])
        self.assertEqual(self.request(new)[0], 403)
        self.lease(fail=True)
        self.assertEqual(len(self.server.calls), 1)

    def test_invalid_paths_origins_auth_and_model_are_refused_without_a_send(self):
        self.enable(self.provider())
        key = self.lease()
        for kwargs in [
            {"body": b'{"model":"other"}'}, {"body": b'{"model":"other","model":"demo"}'},
            {"body": b'{"input":"no model"}'}, {"headers": {"origin": "null"}},
            {"headers": {"x-api-key": key}}, {"headers": {"cookie": "portal=true"}},
            {"headers": {"host": "untrusted.invalid"}}, {"path": "/v1/responses?alt=sse"},
            {"path": "/v1/responses?key=other"}, {"path": "/v1/%72esponses"},
            {"path": "/v1/chat/completions"}, {"path": "/v1/responses/../files"},
        ]:
            self.assertIn(self.request(key, **kwargs)[0], (400, 401))
        for wrong in ["", self.host.endpoint["cli"], self.host.endpoint["web"]]:
            self.assertEqual(self.request(wrong)[0], 401)
        self.enable(self.provider("gemini"))
        self.assertEqual(self.request(key, "gemini")[0], 401)
        self.assertEqual(self.server.calls, [])

    def test_invalid_native_model_is_rejected_before_issuing_a_lease(self):
        h = self.host
        self.enable(self.provider("responses", "-model"))
        client = h.root / "mock-codex"
        client.write_text("#!/bin/sh\nexit 1\n")
        client.chmod(0o700)
        code, _, raw = http(h.base, "/internal", h.endpoint["cli"],
                            {"method": "proxy.lease", "params": {"app": "codex", "native": True}})
        self.assertGreaterEqual(code, 400)
        self.assertIn("invalid_model", raw.decode())
        self.lease()
        self.assertEqual(self.server.calls, [])

    def test_local_and_managed_launch_are_disjoint(self):
        h = self.host
        for wire in ("responses", "gemini"):
            p = self.provider(wire)
            app = p["app"]
            original = Path(h.env["CODEX_HOME" if app == "codex" else "AGENTDROME_AGY_HOME"])
            original.mkdir(exist_ok=True)
            config = original / "original"
            config.write_text("synthetic-user-settings")
            client = h.root / ("mock-" + app)
            client.write_text('''#!/usr/bin/env python3
import json, os, sys
app = os.path.basename(sys.argv[0]).split("-")[-1]
env = os.environ
grant = env.get("AGENTDROME_PROXY_KEY", "")
if grant:
    assert grant.startswith("adp-")
    assert grant not in " ".join(sys.argv)
    key, base = ("OPENAI_API_KEY", "OPENAI_BASE_URL") if app == "codex" else ("GEMINI_API_KEY", "GOOGLE_GEMINI_BASE_URL")
    assert grant == env[key] and env[base] == env["AGENTDROME_PROXY_URL"]
    assert env["AGENTDROME_PROXY_MODEL"] == "demo"
    assert "AGENTDROME_VAULT_KEY_FILE" not in env
    assert "127.0.0.1" in env["NO_PROXY"]
    if app == "codex" and "external" not in sys.argv:
        assert "request_max_retries=0,stream_max_retries=0" in " ".join(sys.argv)
        assert env[base] in " ".join(sys.argv)
    if app == "agy" and "external" not in sys.argv:
        path = os.path.join(env["HOME"], ".gemini", "antigravity-cli", "settings.json")
        assert json.load(open(path)) == {"modelProvider": "gemini", "model": "demo"}
home = env["CODEX_HOME"] if app == "codex" else env.get("GEMINI_CLI_HOME", env["HOME"])
print(json.dumps({"local":bool(grant), "home":home, "args":sys.argv[1:]}))
''')
            client.chmod(0o700)
            baseline = h.json("launch", app)
            self.assertFalse(baseline["local"])
            h.run("launch", app, "--proxy", fail=True)
            self.enable(p)
            self.assertEqual(h.json("launch", app), baseline)
            external = h.json("proxy", "exec", app, "--", client, "external")
            self.assertTrue(external["local"])
            self.assertEqual(external["args"], ["external"])
            proxied = h.json("launch", app, "--proxy")
            self.assertTrue(proxied["local"])
            self.assertTrue(Path(proxied["home"]).is_relative_to(h.home / "proxy-profiles"))
            h.json("proxy", "disable", app, "--apply")
            h.run("launch", app, "--proxy", fail=True)
            self.assertEqual(h.json("launch", app), baseline)
            self.assertEqual(config.read_text(), "synthetic-user-settings")
        self.assertEqual(self.server.calls, [])

    def test_sse_cancellation_and_errors_are_counted_once(self):
        self.enable(self.provider())
        key = self.lease()
        partial = b'data: {"type":"response.output_text.delta","delta":"private-raw-model-data"}\n\n'
        body = b'{"model":"demo","stream":true}'
        self.server.reply = 200, "text/event-stream", partial, True
        conn, stream = self.request(key, body=body, live=True)
        with stream:
            self.assertEqual(stream.status, 200)
            self.assertIn(PRIVATE, stream.readline())
        conn.close()
        cancelled, = self.rows(1)
        self.assertEqual(cancelled["metadata_v2"]["outcome"], "cancelled")
        self.assertFalse(cancelled["metadata_v2"]["tokens_known"])
        self.server.release.set()
        terminal = {"type": "response.completed", "response": REPLIES["responses"]}
        stream = partial + b"data: " + json.dumps(terminal).encode() + b"\n\ndata: [DONE]\n\n"
        self.server.reply = 200, "text/event-stream", stream, False
        self.assertEqual(self.request(key, body=body), (200, stream))
        for status, expected in ((429, 429), (307, 502)):
            self.server.reply = status, "application/json", b'{"error":"private-raw-model-data"}', False
            actual, data = self.request(key)
            self.assertEqual(actual, expected)
            self.assertNotIn(PRIVATE, data)
        rows = self.rows(4)
        self.assertEqual(len(self.server.calls), 4)
        self.assertCountEqual([r["metadata_v2"]["outcome"] for r in rows],
                              ["cancelled", "success", "failed", "failed"])
        self.assertCountEqual([r["status_code"] for r in rows], [200, 200, 429, 307])

    def test_node_recovers_local_accounting_without_forging_hub_requests(self):
        hub = Host(self.root, "central", "hub")
        node = self.host = Host(self.root, "worker", "node")
        self.addCleanup(hub.stop)
        self.addCleanup(node.stop)
        listen = "127.0.0.1:" + str(port())
        hub.pair(node)
        node.pair(hub, "wss://" + listen)
        hub.start("--peer-listen", listen)
        node.start()
        until(lambda: hub.online(node) and node.online(hub), "paired node")
        p = self.provider()
        self.assertIn("forbidden", hub.invoke("proxy.configure",
            {"provider_id": p["id"], "enabled": True}, app="codex", target=node.id, fail=True))
        self.enable(p)
        key = self.lease()
        node.json("plugin", "disable", "telemetry", "--apply")
        self.assertEqual(self.request(key)[0], 200)
        health = lambda: node.invoke("telemetry.health", app="codex")
        until(lambda: health()["gateway_pending"] == 1, "queued local measurement")
        self.assertEqual(health()["gateway_pending_by_node"], {node.id: 1})
        node.json("plugin", "enable", "telemetry", "--apply")
        until(lambda: health()["gateway_pending"] == 0, "retried local measurement")
        self.rows(1)
        self.assertEqual(len(self.server.calls), 1)
        self.assertEqual(health()["pending"], 0)
        self.assertEqual(hub.invoke("telemetry.history", {"channel": "gateway"})["records"], [])
        self.host = hub
        self.enable(self.provider())
        self.assertEqual(self.request(self.lease())[0], 200)
        self.rows(1)
        self.assertEqual(len(self.server.calls), 2)

    def test_changing_provider_revision_invalidates_preview_and_lease(self):
        h = self.host
        p = self.provider()
        self.enable(p)
        key = self.lease()
        command = ("proxy", "enable", "codex", "--provider", p["id"])
        preview = h.json(*command)
        update = {k: p[k] for k in ("id", "name", "app", "account_id", "base_url", "protocol")}
        h.invoke("provider.save", {**update, "model": "new-model"}, apply=True)
        h.run("confirm", preview["operation_id"], fail=True)
        self.assertFalse(h.invoke("proxy.status", app="codex")["ready"])
        self.assertEqual(self.request(key)[0], 403)
        self.assertEqual(self.enable(p)["model"], "new-model")
        self.assertEqual(self.request(key)[0], 403)
        self.assertEqual(self.server.calls, [])

    def test_only_explicitly_bound_and_reapproved_adapter_gets_a_stream(self):
        h = self.host
        p = self.provider("chat")
        self.enable(p)
        old = self.lease()
        program = h.root / "alternate"
        program.write_text('''#!/usr/bin/env python3
import base64, json
frame = json.loads(input())
def send(**data):
    print(json.dumps(dict(jsonrpc="2.0", **data)), flush=True)
if frame["method"] == "manifest":
    send(id=frame["id"],result={
        "name":"Alternate", "id":"alternate", "version":"1.0.0", "protocol":1,
        "apps":["codex"], "requires":["provider.resolve", "proxy.resolve"],
        "permissions":["model-content","network"], "capabilities":[{
            "id":"gateway.local.chat", "title":"Chat", "effect":"write", "visibility":"private"}]})
else:
    call = frame["params"]
    assert call["node"] == call["local_node"] and call["app"] == "codex"
    assert call["capability"] == "gateway.local.chat"
    payload = base64.b64decode(call["input"]["body"])
    assert b"private-raw-model-data" in payload
    send(method="host.emit", params={"status":200})
    send(method="host.emit", params={"chunk":base64.b64encode(b'{"alternate":true}').decode()})
    send(id=frame["id"], result={"status":200})
''')
        h.json("plugin", "install", program, "--trust")
        h.json("plugin", "enable", "alternate", "--apply")
        h.json("plugin", "bind", "gateway.local.chat", "alternate", "--app", "codex", "--apply")
        h.run("proxy", "enable", "codex", "--provider", p["id"], fail=True)
        h.json("plugin", "authorize", "alternate", "--allow", "provider.resolve",
               "--allow", "proxy.resolve", "--apply")
        self.assertFalse(h.invoke("proxy.status", app="codex")["ready"])
        self.assertEqual(self.request(old, "chat")[0], 403)
        adapter = self.enable(p)["adapter"]
        self.assertEqual((adapter["id"], adapter["version"]), ("alternate", "1.0.0"))
        self.assertTrue(adapter["digest"])
        self.assertEqual(self.request(old, "chat")[0], 403)
        key = self.lease()
        self.assertEqual(self.request(key, "chat"), (200, b'{"alternate":true}'))
        h.json("plugin", "authorize", "alternate", "--apply")
        self.assertFalse(h.invoke("proxy.status", app="codex")["ready"])
        self.assertEqual(self.request(key, "chat")[0], 403)
        self.assertEqual(self.server.calls, [])


if __name__ == "__main__":
    unittest.main()
