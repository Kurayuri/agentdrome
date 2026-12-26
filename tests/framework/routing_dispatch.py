"""Two independent loopback targets; count actual sends across admission and retries."""
from http.client import IncompleteRead
import json
import unittest

from local_proxy import BODY, PRIVATE, ProxyCase
from support import BIN, http, port, until


RATE = b'{"error":{"type":"rate_limit_error","message":"private-raw-model-data"}}'
REJECT = 429, "application/json", RATE, False


class RoutingDispatch(ProxyCase):
    def setUp(self):
        super().setUp()
        self.other = self.upstream()
        self.primary = self.provider()
        self.backup = self.target("backup", self.other.server_port)
        self.revision = 0

    def target(self, name, number):
        h = self.host
        account = h.invoke("account.save", {"name": name, "app": "codex", "kind": "api_key",
            "custody": "local", "api_key": self.other.key}, apply=True)
        return h.invoke("provider.save", {"name": name, "app": "codex", "account_id": account["id"],
            "protocol": "responses", "model": "demo", "base_url": f"http://127.0.0.1:{number}/v1"}, apply=True)

    def bind(self, policy):
        h = self.host
        name = "routing-" + policy
        if policy != "fixed":
            h.json("plugin", "install", BIN.with_name("agentdrome-" + name), "--trust")
            h.json("plugin", "enable", name, "--apply")
        h.json("plugin", "bind", "routing.select", name, "--app", "codex", "--apply")

    def configure(self, policy="ordered", retry=True):
        if policy != "fixed":
            self.bind(policy)
        args = ("proxy", "enable", "codex", "--provider", self.primary["id"],
                "--weight", "2", "--candidate", self.backup["id"] + ":5")
        if retry:
            args += ("--allow-retry",)
        plan = self.host.json(*args)["result"]["after"]
        self.assertNotIn("generation", json.dumps(plan))
        self.assertFalse(self.server.calls or self.other.calls)
        routed = self.host.json(*args, "--apply")["result"]["after"]["routing"]
        self.assertEqual(routed["selector"]["id"], "routing-" + policy)
        self.assertEqual(routed["weight"], 2)
        self.assertEqual(routed["alternatives"][0]["weight"], 5)
        self.assertEqual(routed["allow_retry"], retry and policy != "fixed")

    def save(self, budget=10, providers=None, models=None):
        pins = [{"id": p["id"], "revision": p["revision"]}
                for p in providers or [self.primary, self.backup]]
        rule = {"caller": "worker", "providers": pins, "revision": self.revision,
                "models": models or ["demo"], "daily_budget": budget, "concurrency": 1}
        result = self.host.invoke("caller.save", rule, app="codex", apply=True)
        self.revision = result["after"]["revision"]

    def key(self, fail=False):
        h = self.host
        status, _, raw = http(h.base, "/internal", h.endpoint["cli"], {"method": "proxy.lease",
            "params": {"app": "codex", "caller": "worker", "native": False}})
        if fail:
            self.assertGreaterEqual(status, 400)
            return
        self.assertEqual(status, 200)
        return json.loads(raw)["api_key"]

    def caller(self):
        return self.host.invoke("caller.list", app="codex")["callers"][0]

    def audit(self):
        return self.host.invoke("caller.audit", {"caller": "worker"}, app="codex")["entries"]

    def history(self):
        entries = self.host.json("proxy", "history", "codex")["result"]["items"]
        for value in [self.server.key, self.other.key, "session_hash", "http:", PRIVATE.decode()]:
            self.assertNotIn(value, json.dumps(entries))
        return entries

    def sent(self):
        return len(self.server.calls), len(self.other.calls)

    def test_refusal_can_move_once_after_two_independent_reservations(self):
        self.configure()
        self.save(budget=2)
        key = self.key()
        self.server.reply = REJECT
        self.assertEqual(self.request(key), (200, self.other.reply[2]))
        self.assertEqual(self.sent(), (1, 1))
        for target in (self.server, self.other):
            self.assertEqual(target.calls[0][1:], (BODY, True, False, False, None))
        log = self.history()
        self.assertEqual([entry["outcome"] for entry in log], ["success", "rejected"])
        self.assertEqual(len({e["request_id"] for e in log}), 1)
        self.assertEqual(len({e["attempt"] for e in log}), 2)
        self.assertEqual([a["attempt"] for a in self.audit()], [a["attempt"] for a in log])
        self.assertEqual(self.caller()["used"], 2)
        self.assertEqual(self.request(key)[0], 429)
        self.assertEqual(self.sent(), (1, 1))
        self.assertEqual(self.audit()[0]["reason"], "budget")
        self.assertEqual({r["status_code"] for r in self.rows(2)}, {200, 429})

    def test_unused_candidate_needs_its_own_budget_or_grant(self):
        self.configure()
        self.server.reply = REJECT
        self.save(budget=1)
        self.assertEqual(self.request(self.key())[0], 429)
        self.assertEqual(self.sent(), (1, 0))
        self.assertEqual(self.audit()[0]["reason"], "budget")
        self.save(budget=3, providers=[self.primary])
        self.assertEqual(self.request(self.key())[0], 429)
        self.assertEqual(self.sent(), (2, 0))
        self.assertEqual(self.caller()["used"], 2)
        self.save(providers=[self.backup])
        self.key(fail=True)
        self.save(models=["unapproved"])
        self.key(fail=True)
        self.assertEqual(self.sent(), (2, 0))

    def test_fixed_and_unapproved_retry_never_change_destinations(self):
        self.configure("fixed")
        self.server.reply = REJECT
        key = self.lease()
        self.assertEqual(self.request(key)[0], 429)
        self.assertEqual(self.sent(), (1, 0))
        self.bind("ordered")
        self.assertEqual(self.request(key)[0], 403)
        self.server.calls.clear()
        self.configure_without_binding()
        self.assertEqual(self.request(self.lease())[0], 429)
        self.assertEqual(self.sent(), (1, 0))
        # Issuing a new lease purges the invalidated previous generation.
        self.assertEqual(self.request(key)[0], 401)

    def configure_without_binding(self):
        self.host.json("proxy", "enable", "codex", "--provider", self.primary["id"],
                       "--candidate", self.backup["id"], "--apply")

    def test_connection_refused_before_submission_can_switch(self):
        self.primary = self.target("offline", port())
        self.configure()
        self.assertEqual(self.request(self.lease()), (200, self.other.reply[2]))
        self.assertEqual(self.sent(), (0, 1))
        self.assertEqual([e["outcome"] for e in self.history()], ["success", "unsubmitted"])

    def test_unconfirmed_rejection_and_billed_errors_are_not_reissued(self):
        self.configure()
        key = self.lease()
        for status, body in [(429, b'{"error":{"message":"busy"}}'),
                             (429, RATE[:-1] + b',"usage":{"input_tokens":2,"output_tokens":1}}'),
                             (503, RATE)]:
            self.server.reply = status, "application/json", body, False
            response, raw = self.request(key)
            self.assertEqual(response, status)
            self.assertNotIn(PRIVATE, raw)
        self.assertEqual(self.sent(), (3, 0))
        self.assertEqual(self.request(key)[0], 200)
        self.assertEqual(self.sent(), (3, 1))  # a new request after the circuit opened
        self.assertEqual(len({e["request_id"] for e in self.history()}), 4)

    def test_unknown_submission_and_interrupted_stream_are_terminal(self):
        self.configure()
        key = self.lease()
        self.server.reply = None
        self.assertEqual(self.request(key)[0], 502)
        self.assertEqual(self.sent(), (1, 0))
        self.server.missing = 300
        self.server.reply = 200, "text/event-stream", b'data: {"type":"response.created"}\n\n', False
        with self.assertRaises(IncompleteRead):
            self.request(key)
        self.assertEqual(self.sent(), (2, 0))
        self.server.reply = REJECT
        self.assertEqual(self.request(key)[0], 429)
        self.assertEqual(self.sent(), (3, 0))
        self.assertFalse(any(e["outcome"] == "success" for e in self.history()))

    def test_invalid_or_ambiguous_requests_never_spend_caller_budget(self):
        self.enable(self.primary)
        self.save(budget=1)
        key = self.key()
        self.host.invoke("gateway.validate", {}, app="codex", fail=True)
        for body in [b'{"model":"other"}', b'{"model":"other","model":"demo"}', b'{}', b'not JSON']:
            self.assertEqual(self.request(key, body=body)[0], 400)
        self.assertEqual(self.request(key, path="/v1/invalid")[0], 400)
        self.assertEqual(self.sent(), (0, 0))
        self.assertEqual(self.audit(), [])
        self.assertEqual(self.caller()["used"], 0)
        self.server.reply = 200, "application/json", b'{"status":"cancelled"}', False
        self.assertEqual(self.request(key)[0], 200)
        self.assertEqual(self.history()[0]["outcome"], "cancelled")
        self.assertEqual(self.audit()[0]["outcome"], "cancelled")
        self.assertEqual(self.caller()["used"], 1)

    def test_concurrent_policy_edit_revoke_and_client_cancellation(self):
        self.enable(self.primary)
        self.save()
        key = self.key()
        self.server.reply = 200, "text/event-stream", b'data: {}\n\n', True
        conn, response = self.request(key, live=True)
        self.assertEqual(response.readline(), b'data: {}\n')
        self.assertEqual(self.caller()["active"], 1)
        self.assertEqual(self.request(key)[0], 429)
        self.assertEqual(self.audit()[0]["reason"], "concurrency")
        self.save()
        self.assertEqual(self.request(key)[0], 403)
        new = self.key()
        self.assertEqual(self.request(new)[0], 429)
        self.host.invoke("caller.revoke", {"caller": "worker", "revision": self.revision},
                         app="codex", apply=True)
        self.assertEqual(self.request(new)[0], 403)
        self.key(fail=True)
        self.assertEqual(self.sent(), (1, 0))
        response.close()
        conn.close()
        until(lambda: not self.caller()["active"], "cancelled caller")
        self.assertEqual(self.caller()["used"], 1)
        self.assertIn("cancelled", [entry["outcome"] for entry in self.audit()])

    def test_weighted_lease_sticks_and_cli_respects_daily_budget_after_restart(self):
        self.configure("weighted", retry=False)
        self.save(budget=4)
        key = self.key()
        for _ in range(3):
            self.assertEqual(self.request(key)[0], 200)
        self.assertIn(self.sent(), [(3, 0), (0, 3)])
        self.assertEqual({e["policy"] for e in self.history()}, {"weighted"})
        client = '''import os, urllib.request, urllib.error
url = os.environ["AGENTDROME_PROXY_URL"] + "/responses"
req = urllib.request.Request(url, data=b'{"model":"demo"}',
    headers={"Authorization":"Bearer " + os.environ["AGENTDROME_PROXY_KEY"]})
try:
    print(urllib.request.urlopen(req, timeout=12).status)
except urllib.error.HTTPError as e:
    print(e.code)'''
        args = ("proxy", "exec", "codex", "--caller", "worker", "--", "/usr/bin/python3", "-c", client)
        self.assertEqual(self.host.run(*args).stdout.strip(), "200")
        self.host.stop()
        self.host.start()
        self.assertEqual(self.request(key)[0], 401)
        self.assertEqual(self.host.run(*args).stdout.strip(), "429")
        self.assertEqual(sum(self.sent()), 4)
        self.assertEqual(self.caller()["remaining"], 0)


if __name__ == "__main__":
    unittest.main()
