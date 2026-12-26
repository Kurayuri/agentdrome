"""Exercise the gateway executable against an isolated, loopback-only responder."""
from base64 import b64decode, b64encode
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import subprocess
import tempfile
import threading
import unittest

from support import BIN


SECRET = "synthetic-upstream-key"
RESPONSE = {"id": "resp_synthetic", "model": "actual", "service_tier": "default",
            "usage": {"input_tokens": 10, "output_tokens": 3}}
ERROR = json.dumps({**RESPONSE, "status": "failed", "error": {"message": SECRET}}).encode()


class Upstream(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_POST(self):
        self.rfile.read(int(self.headers["Content-Length"]))
        server = self.server
        server.requests.append((self.path, self.headers.get("authorization") == "Bearer " + SECRET))
        status, mime, body, mode = server.reply
        self.send_response(status)
        self.send_header("Content-Type", mime)
        self.send_header("X-Private", SECRET)
        if mode not in ("stall", "unbounded"):
            self.send_header("Content-Length", str(len(body) + (8 if mode == "short" else 0)))
        self.end_headers()
        try:
            step = 7 if status == 200 else 8192
            for start in range(0, len(body), step):
                self.wfile.write(body[start:start + step])
            if mode == "stall":
                server.release.wait(timeout=8)
        except (BrokenPipeError, ConnectionResetError):
            pass  # Early close is expected for large rejections.


class Measurements(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.home = tmp.name
        server = self.server = ThreadingHTTPServer(("127.0.0.1", 0), Upstream)
        server.requests = []
        server.release = threading.Event()
        self.addCleanup(server.server_close)
        self.addCleanup(server.shutdown)
        self.addCleanup(server.release.set)
        threading.Thread(target=server.serve_forever, args=(0.02,), daemon=True).start()

    def invoke(self, status, body, mime="application/json", mode="complete"):
        server = self.server
        server.reply = (status, mime, body, mode)
        before = len(server.requests)
        payload = b'{"model":"requested","service_tier":"priority","input":"private prompt"}'
        params = {"capability": "gateway.forward", "phase": "apply", "role": "hub",
                  "local_node": "hub", "node": "worker", "app": "codex", "instance": "default",
                  "input": {"provider_id": "mock", "revision": 3, "method": "POST",
                            "path": "v1/responses", "sse": True, "body": b64encode(payload).decode()}}
        provider = {"protocol": "responses", "app": "codex", "id": "mock", "revision": 3,
                    "api_key": SECRET, "account_id": "acct", "base_url": f"http://127.0.0.1:{server.server_port}/v1"}
        # The process asks the mock host exactly once to resolve the provider.
        frames = [{"jsonrpc": "2.0", "id": 1, "method": "invoke", "params": params},
                  {"jsonrpc": "2.0", "id": "child-1", "result": provider}]
        run = subprocess.run([BIN.with_name("agentdrome-gateway")], cwd=self.home,
                             input="".join(json.dumps(frame) + "\n" for frame in frames),
                             env={"HOME": self.home, "AGENTDROME_HOME": self.home,
                                  "AGENTDROME_PLUGIN_DATA": self.home, "AGENTDROME_HOST": "fixture"},
                             capture_output=True, text=True, timeout=4, check=True)
        self.assertEqual(server.requests[before:], [("/v1/responses", True)])
        replies = [json.loads(line) for line in run.stdout.splitlines()]
        self.assertEqual(replies[0]["params"]["capability"], "provider.resolve")
        self.assertEqual(replies[-1]["result"]["status"], status)
        events = [r["params"] for r in replies[1:-1]]
        row, = [e["observation"] for e in events if "observation" in e]
        pending = [e["pending_observation"] for e in events if "pending_observation" in e]
        self.assertEqual({p["id"] for p in pending}, {row["id"]})
        self.assertEqual(row["status_code"], status)
        self.assertEqual(row["metadata_v2"]["request_tier"], "priority")
        for private in [SECRET, "private prompt", "resp_synthetic", self.home]:
            self.assertNotIn(private, json.dumps([row, pending, run.stderr]))
        public, = [e for e in events if "status" in e]
        self.assertEqual(public["status"], status)
        out = b"".join(b64decode(e["chunk"]) for e in events if "chunk" in e)
        if status == 200:
            self.assertEqual(out, body)
            self.assertEqual(public["sse"], mime.lower().startswith("text/event-stream"))
        else:
            self.assertFalse(public["sse"])
            self.assertEqual(json.loads(out), {"error": {"message": "Upstream rejected the request"}})
            self.assertEqual(row["metadata_v2"]["outcome"], "failed")
            self.assertEqual(row["success_count"], 0)
            self.assertEqual(pending[-1]["metadata_v2"]["outcome"], "failed")
        return row

    def test_fragmented_event_stream_preserves_bytes_and_outcome(self):
        for separator, event, outcome in [("\r", "completed", "success"),
                                          ("\n", "failed", "failed"),
                                          ("\r\n", "cancelled", "cancelled")]:
            with self.subTest(event=event):
                messages = [{"type": "response.created", "response": {"id": RESPONSE["id"]}},
                            {"type": "response." + event, "response": RESPONSE}]
                body = "".join("data: " + json.dumps(m) + separator * 2 for m in messages).encode()
                row = self.invoke(200, body, "Text/Event-Stream; charset=UTF-8")
                self.assertEqual(row["metadata_v2"]["outcome"], outcome)
                self.assertEqual(row["success_count"], int(outcome == "success"))
                self.assertEqual((row["model"], row["tier"], row["input"], row["output"]),
                                 ("actual", "default", 10, 3))

    def test_empty_truncated_and_pending_json_do_not_imply_success(self):
        for body in [b"", b'{"status":"completed","usage":', b"{}",
                     json.dumps({**RESPONSE, "status": "in_progress"}).encode()]:
            row = self.invoke(200, body)
            self.assertEqual(row["metadata_v2"]["outcome"], "incomplete")
            self.assertFalse(row["metadata_v2"]["tokens_known"])
        usage = {**RESPONSE["usage"], "input_tokens_details": {"cached_tokens": None}}
        row = self.invoke(200, json.dumps({"status": "completed", "usage": usage}).encode())
        self.assertEqual(row["success_count"], 1)
        self.assertFalse(row["metadata_v2"]["tokens_known"])

    def test_rejection_metrics_are_private_bounded_and_not_retried(self):
        row = self.invoke(429, ERROR, "application/problem+json; charset=utf-8")
        self.assertEqual((row["model"], row["tier"], row["input"], row["output"]),
                         ("actual", "default", 10, 3))
        for mode in ["short", "complete", "unbounded", "stall"]:
            with self.subTest(mode=mode):
                # These prefixes are valid JSON. None constitutes a complete
                # bounded measurement. A stall exceeds the subprocess deadline.
                body = ERROR + (b" " * 65536 if mode in ("complete", "unbounded") else b"")
                row = self.invoke(503, body, mode=mode)
                self.assertFalse(row["metadata_v2"]["tokens_known"])
                self.assertNotIn("response_model", row["metadata_v2"])
                self.assertNotIn("response_tier", row["metadata_v2"])


if __name__ == "__main__":
    unittest.main()
