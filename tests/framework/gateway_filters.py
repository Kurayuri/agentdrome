"""Explicit local filter consent and fail-closed processing on a loopback provider."""
from http.client import IncompleteRead
import json
import time
import unittest

from local_proxy import BODY, PRIVATE, ProxyCase
from support import BIN


STAGES = (("request", "filter-store"), ("privacy", "filter-metadata"), ("event", "filter-events"))
PAYLOAD = (b'{"model":"demo","store":true,"metadata":{"note":"private-tag","user_id":"preserve"},'
           b'"tools":[{"name":"private-raw-model-data","value":900719925474099300001}],'
           b'"user":"approved","safety_identifier":"unchanged"}')


class FilterCase(ProxyCase):
    def install(self, stage, name, program=None, bind=True):
        h = self.host
        installed = h.json("plugin", "install", program or BIN.with_name("agentdrome-" + name), "--trust")
        self.assertFalse(installed["builtin"])
        self.assertFalse(installed.get("grants"))
        h.json("plugin", "enable", name, "--apply")
        if bind:
            h.json("plugin", "bind", "gateway.filter." + stage, name, "--app", "codex", "--apply")

    def command(self, p, stages):
        args = ["proxy", "enable", "codex", "--provider", p["id"]]
        for stage, name in stages:
            args += ["--filter", stage + "=" + name]
        return args

    def configure(self, p, stages):
        args = self.command(p, stages)
        plan = self.host.json(*args)["result"]["after"]
        self.assertNotIn("generation", plan)
        selected = plan["filters"]
        self.assertEqual([(pin["stage"], pin["id"]) for pin in selected], list(stages))
        for pin in selected:
            self.assertEqual((pin["timeout_ms"], pin["on_error"]), (2000, "stop"))
            self.assertRegex(pin["digest"], r"^[0-9a-f]{64}$")
        actual = self.host.json(*args, "--apply")["result"]["after"]
        self.assertEqual(actual["filters"], selected)
        return selected

    def newest(self):
        items = self.host.invoke("proxy.history", app="codex")["items"]
        data = json.dumps(items).encode()
        for raw in (self.server.key.encode(), PRIVATE, b"private-tag"):
            self.assertNotIn(raw, data)
        return items[0]


class GatewayFilters(FilterCase):
    def test_individual_permissions_order_and_unmodified_default_path(self):
        p = self.provider()
        self.enable(p)
        previous = self.lease()
        for stage, name in STAGES:
            self.install(stage, name)
            self.host.invoke("gateway.filter." + stage, app="codex", fail=True)
        self.assertEqual(self.server.calls, [])
        self.assertEqual(self.request(previous, body=PAYLOAD)[0], 200)
        self.assertEqual(self.server.calls[-1][1], PAYLOAD)
        h = self.host
        config = h.invoke("proxy.status", app="codex")
        self.assertEqual({f["id"] for f in config["available_filters"]}, {n for _, n in STAGES})
        self.assertFalse(config["route"].get("filters"))
        for bad in [list(reversed(STAGES)), [STAGES[1]] * 2, [("privacy", "filter-events")]]:
            h.run(*self.command(p, bad), "--apply", fail=True)
        selected = self.configure(p, STAGES)
        self.assertEqual(self.request(previous, body=PAYLOAD)[0], 403)
        key = self.lease()
        self.assertEqual(self.request(key, body=PAYLOAD)[0], 200)
        expected = json.loads(PAYLOAD)
        expected["metadata"] = {"user_id": "preserve"}
        expected["store"] = False
        self.assertEqual(json.loads(self.server.calls[-1][1]), expected)
        self.assertEqual(self.newest()["filters"], selected)
        self.assertIsNone(self.newest().get("filter_failure"))
        self.assertEqual(len(self.server.calls), 2)
        h.json("plugin", "disable", "filter-metadata", "--apply")
        self.assertFalse(h.invoke("proxy.status", app="codex")["ready"])
        self.assertEqual(self.request(key)[0], 403)
        self.assertEqual(len(self.server.calls), 2)
        self.enable(p)
        self.assertEqual(self.request(self.lease(), body=PAYLOAD)[0], 200)
        self.assertEqual(self.server.calls[-1][1], PAYLOAD)
        self.rows(3)

    def test_sse_integrity_denial_interrupts_without_replaying(self):
        p = self.provider()
        self.install(*STAGES[2])
        self.configure(p, STAGES[2:])
        key = self.lease()
        ok = (b': heartbeat\r\n\r\n'
              b'event: response.completed\r\n'
              b'data: {"type":"response.completed","response":{"status":"completed",'
              b'"model":"demo","usage":{"input_tokens":2,"output_tokens":3}}}\r\n\r\n'
              b'data: [DONE]\n\n')
        self.server.reply = 200, "text/event-stream", ok, False
        self.assertEqual(self.request(key), (200, ok))
        self.assertEqual(self.rows(1)[0]["output"], 3)
        self.server.reply = 200, "text/event-stream", b'data: {"type":"start"}\n\ndata: invalid\n\n', False
        with self.assertRaises(IncompleteRead) as error:
            self.request(key)
        self.assertNotIn(b"invalid", error.exception.partial)
        failure = self.newest()
        self.assertEqual((failure["outcome"], failure["filter_failure"]), ("denied", "event"))
        self.assertEqual(len(self.server.calls), 2)
        self.rows(2)

    def test_unbound_missing_privilege_disallowed_edit_and_timeout_stop_before_send(self):
        h = self.host
        p = self.provider()
        for name, permission in [("unreviewed", []), ("alter", ["model-content"]),
                                 ("delayed", ["model-content"])]:
            program = h.root / name
            manifest = {"name": name, "id": name, "version": "1.0.0", "protocol": 1,
                        "apps": ["codex"], "instances": ["default"], "permissions": permission,
                        "capabilities": [{"id": "gateway.filter.request", "title": "Example",
                                          "effect": "read", "visibility": "private"}]}
            program.write_text('''#!/usr/bin/python3
import base64, json, time
request = json.loads(input())
manifest = ''' + repr(manifest) + '''
if request["method"] == "manifest":
    result = manifest
else:
    if manifest["id"] == "delayed":
        time.sleep(10)
    # This invalid processor tries to change the model. Nothing may be sent.
    result = {"version":1, "body":base64.b64encode(b'{"model":"other"}').decode()}
print(json.dumps({"jsonrpc":"2.0","id":request["id"],"result":result}))
''')
            self.install("request", name, program, bind=False)
            stages = [("request", name)]
            h.run(*self.command(p, stages), "--apply", fail=True)
            h.json("plugin", "bind", "gateway.filter.request", name, "--app", "codex", "--apply")
            if not permission:
                h.run(*self.command(p, stages), "--apply", fail=True)
                continue
            self.configure(p, stages)
            key = self.lease()
            start = time.monotonic()
            status, data = self.request(key, body=BODY)
            self.assertLess(time.monotonic() - start, 8)
            self.assertIn(status, (400, 502))
            self.assertNotIn(PRIVATE, data)
            self.assertNotIn(b"other", data)
            self.assertEqual(self.newest()["filter_failure"], "request")
            self.assertFalse(self.server.calls)


if __name__ == "__main__":
    unittest.main()
