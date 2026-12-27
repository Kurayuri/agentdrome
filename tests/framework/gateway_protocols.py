"""Exercise the Chat and Messages process adapters with synthetic local routes."""
from base64 import b64decode, b64encode
from concurrent.futures import ThreadPoolExecutor
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import subprocess
import tempfile
import threading
import unittest

from support import BIN


SECRET = "synthetic-credential"
PATHS = {"chat": "v1/chat/completions", "anthropic": "v1/messages"}
CHAT_USAGE = {"prompt_tokens": 16, "prompt_tokens_details": {"cached_tokens": 6},
              "completion_tokens": 7, "completion_tokens_details": {"reasoning_tokens": 3}}
MESSAGES_USAGE = {"input_tokens": 10, "cache_read_input_tokens": 6, "cache_creation_input_tokens": 8}


def stream(*chunks):
    return b"".join(b"data: " + json.dumps(chunk).encode() + b"\r\n\r\n" for chunk in chunks)


def partial(wire):
    if wire == "chat":
        return stream({"id": "private-chat", "model": "actual", "choices": [
            {"index": 0, "delta": {"tool_calls": [{"function": {"arguments": "private"}}]}}]})
    return stream({"type": "message_start", "message": {"id": "private-message", "model": "actual",
                   "usage": {**MESSAGES_USAGE, "output_tokens": 1}}},
                  {"type": "content_block_delta", "delta": {"type": "input_json_delta", "partial_json": "private"}})


class Upstream(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def do_POST(self):
        auth = self.headers.get("Authorization")
        api, version = self.headers.get("x-api-key"), self.headers.get("anthropic-version")
        body = self.rfile.read(int(self.headers["Content-Length"]))
        self.server.requests.append((self.path, body, auth, api, version))
        status, data, streaming, hold = self.server.response
        self.send_response(status)
        self.send_header("Content-Type", "text/event-stream" if streaming else "application/json")
        if hold is None:
            self.send_header("Content-Length", str(len(data)))
        self.end_headers()
        for pos in range(0, len(data), 11):
            self.wfile.write(data[pos:pos + 11])
        if hold is not None:
            hold.wait(8)


class Protocols(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.home = tmp.name
        self.server = ThreadingHTTPServer(("127.0.0.1", 0), Upstream)
        self.server.requests = []
        self.addCleanup(self.server.server_close)
        self.addCleanup(self.server.shutdown)
        threading.Thread(target=self.server.serve_forever, args=(0.02,), daemon=True).start()

    def rpc(self, wire, payload):
        route = {"provider_id": "test", "provider_revision": 3, "generation": "current",
                 "protocol": wire, "model": "approved", "account_id": "acct", "account_revision": 2,
                 "base_url": f"http://127.0.0.1:{self.server.server_port}/tenant/v1"}
        request = {"provider_id": "test", "revision": 3, "generation": "current", "method": "POST",
                   "path": PATHS[wire], "sse": False, "body": b64encode(payload).decode()}
        params = {"capability": "gateway.local." + wire, "phase": "apply", "role": "standalone",
                  "local_node": "n", "node": "n", "app": "codex", "instance": "default", "input": request}
        provider = {"id": "test", "revision": 3, "protocol": wire, "app": "codex", "api_key": SECRET,
                    "model": "approved", "account_id": "acct", "account_revision": 2, "assigned": False,
                    "custody": "local", "base_url": route["base_url"]}
        frames = [{"jsonrpc": "2.0", "id": 1, "method": "invoke", "params": params},
                  {"jsonrpc": "2.0", "id": "child-1", "result": route},
                  {"jsonrpc": "2.0", "id": "child-2", "result": provider}]
        return "".join(json.dumps(frame) + "\n" for frame in frames).encode()

    def command(self):
        return {"args": [BIN.with_name("agentdrome-gateway")], "cwd": self.home,
                "env": {"HOME": self.home, "AGENTDROME_HOME": self.home,
                        "AGENTDROME_PLUGIN_DATA": self.home, "AGENTDROME_HOST": "fixture"}}

    def interrupted(self, rpc, expected, hold):
        # Stop the plugin once its first tool fragment reaches the caller.
        # No final upstream event can be observed before cancellation.
        def read_partial(proc):
            replies, forwarded = [], bytearray()
            for line in proc.stdout:
                frame = json.loads(line)
                replies.append(frame)
                if "chunk" in frame.get("params", {}):
                    forwarded.extend(b64decode(frame["params"]["chunk"]))
                    if len(forwarded) >= len(expected):
                        break
            self.assertEqual(bytes(forwarded), expected)
            return replies

        with ThreadPoolExecutor(1) as tasks, subprocess.Popen(
                **self.command(), stdin=subprocess.PIPE, stdout=subprocess.PIPE) as proc:
            try:
                proc.stdin.write(rpc)
                proc.stdin.close()
                return tasks.submit(read_partial, proc).result(timeout=5)
            finally:
                proc.terminate()
                hold.set()

    def invoke(self, wire, body, status=200, streaming=False, cancel=False):
        # Preserve the user's whitespace, stream settings, and tool payload.
        tool = ({"type": "function", "function": {"name": "private", "parameters": {"type": "object"}}}
                if wire == "chat" else {"name": "private", "input_schema": {"type": "object"}})
        payload = json.dumps({"messages": [{"role": "user", "content": "private prompt"}],
                              "tools": [tool], "model": "approved", "stream": streaming,
                              "max_tokens": 12}, indent=2).encode()
        before = len(self.server.requests)
        hold = threading.Event() if cancel else None
        self.server.response = status, body, streaming, hold
        rpc = self.rpc(wire, payload)
        if cancel:
            replies = self.interrupted(rpc, body, hold)
        else:
            run = subprocess.run(**self.command(), input=rpc, capture_output=True, timeout=5, check=True)
            replies = [json.loads(line) for line in run.stdout.splitlines()]
            self.assertEqual(replies.pop()["result"]["status"], status)
            self.assertNotIn(SECRET.encode(), run.stderr)

        headers = ("Bearer " + SECRET, None, None) if wire == "chat" else (None, SECRET, "2023-06-01")
        self.assertEqual(self.server.requests[before:], [("/tenant/" + PATHS[wire], payload, *headers)])
        self.assertEqual([r["params"]["capability"] for r in replies[:2]], ["proxy.resolve", "provider.resolve"])
        events = [r["params"] for r in replies[2:]]
        public, = [e for e in events if "status" in e]
        self.assertEqual(public, {"status": status, "sse": streaming and status == 200})
        forwarded = b"".join(b64decode(e["chunk"]) for e in events if "chunk" in e)
        if status == 200:
            self.assertEqual(forwarded, body)
        else:
            self.assertEqual(json.loads(forwarded), {"error": {"message": "Upstream rejected the request"}})
        pending = [e["pending_observation"] for e in events if "pending_observation" in e]
        final = [e["observation"] for e in events if "observation" in e]
        self.assertEqual(len(final), 0 if cancel else 1)
        self.assertEqual({r["id"] for r in pending + final}, {pending[0]["id"]})
        for text in (SECRET, "private", self.home):
            self.assertNotIn(text, json.dumps([pending, final]))
        return (pending if cancel else final)[-1]

    def assert_success(self, wire, row):
        self.assertEqual(row["model"], "actual")
        self.assertEqual(row["request_model"], "approved")
        self.assertEqual(row["metadata_v2"]["account_ref"], "acct")
        self.assertEqual(row["metadata_v2"]["outcome"], "success")
        self.assertTrue(row["metadata_v2"]["tokens_known"])
        self.assertEqual((row["input"], row["cache_read"], row["cache_write"], row["output"]),
                         (10, 6, 8 if wire == "anthropic" else 0, 7))

    def test_json_tools(self):
        responses = {
            "chat": {"id": "private-chat", "model": "actual", "usage": CHAT_USAGE, "choices": [
                {"finish_reason": "tool_calls", "message": {"tool_calls": [{"id": "private"}]}}]},
            "anthropic": {"type": "message", "id": "private-message", "model": "actual",
                          "usage": {**MESSAGES_USAGE, "output_tokens": 7}, "stop_reason": "tool_use",
                          "content": [{"type": "tool_use", "name": "private"}]},
        }
        for wire, body in responses.items():
            row = self.invoke(wire, json.dumps(body).encode())
            self.assert_success(wire, row)
            self.assertIsNone(row.get("first_token_ms"))

    def test_tool_streams_and_trailing_usage(self):
        endings = {
            "chat": stream({"choices": [{"index": 0, "finish_reason": "tool_calls"}], "usage": None},
                           {"choices": [], "usage": CHAT_USAGE}) + b"data: [DONE]\r\n\r\n",
            "anthropic": stream({"type": "message_delta", "usage": {"output_tokens": 3}},
                                {"type": "message_delta", "usage": {"output_tokens": 7}},
                                {"type": "message_stop"}),
        }
        for wire, end in endings.items():
            row = self.invoke(wire, partial(wire) + end, streaming=True)
            self.assert_success(wire, row)
            self.assertIsNotNone(row["first_token_ms"])

    def test_error_and_cancellation_do_not_replay(self):
        for wire in PATHS:
            err = {"type": "error", "error": {"message": "private"}}
            for row in [self.invoke(wire, json.dumps(err).encode(), status=429),
                        self.invoke(wire, partial(wire) + stream(err), streaming=True)]:
                self.assertEqual(row["metadata_v2"]["outcome"], "failed")
                self.assertFalse(row["metadata_v2"]["tokens_known"])
            row = self.invoke(wire, partial(wire), streaming=True, cancel=True)
            self.assertEqual(row["metadata_v2"]["outcome"], "cancelled")
            self.assertFalse(row["metadata_v2"]["tokens_known"])
            self.assertIsNotNone(row["first_token_ms"])

    def test_wrong_model_stops_before_provider_resolution(self):
        for wire in PATHS:
            for payload in [b'{"model":"other"}', b'{"model":"other","model":"approved"}', b'{}']:
                run = subprocess.run(**self.command(), input=self.rpc(wire, payload),
                                     capture_output=True, timeout=4, check=True)
                replies = [json.loads(line) for line in run.stdout.splitlines()]
                calls = [r["params"]["capability"] for r in replies if r.get("method") == "host.call"]
                self.assertEqual(calls, ["proxy.resolve"])
                self.assertEqual(replies[-1]["result"]["status"], 400)
                self.assertEqual(replies[1]["params"]["status"], 400)
                self.assertNotIn(b"other", b64decode(replies[2]["params"]["chunk"]))
        self.assertEqual(self.server.requests, [])


if __name__ == "__main__":
    unittest.main()
