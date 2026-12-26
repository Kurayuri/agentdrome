"""Run the actual quota ledger, weighted selector and proxy on loopback only."""
import json
import unittest

from local_proxy import ProxyCase, Upstream
from quota_targets import catalog, selector
from support import BIN


class Metered(Upstream):
    def do_GET(self):
        site = self.server
        ok = (self.path == "/dashboard/billing/credit_grants" and
              self.headers.get("authorization") == "Bearer " + site.key)
        site.queries.append(ok)
        data = json.dumps({"total_granted": 100, "total_used": 100 - site.balance,
                           "total_available": site.balance}).encode()
        self.send_response(site.code if ok else 403)
        self.send_header("content-type", "application/json")
        self.send_header("content-length", str(len(data)))
        self.end_headers()
        self.wfile.write(data)


class RoutingBalance(ProxyCase):
    def upstream(self):
        site = super().upstream()
        site.RequestHandlerClass = Metered
        site.queries = []
        site.code = 200
        site.balance = 100
        return site

    def setUp(self):
        super().setUp()
        self.other = self.upstream()
        self.first = self.route("primary", self.server)
        self.second = self.route("secondary", self.other)
        h = self.host
        h.json("plugin", "install", BIN.with_name("agentdrome-routing-weighted"), "--trust")
        h.json("plugin", "enable", "routing-weighted", "--apply")
        h.json("plugin", "bind", "routing.select", "routing-weighted", "--app", "codex", "--apply")

    def route(self, name, site, account_id=None, **fields):
        if not account_id:
            account_id = self.host.invoke("account.save", {"name": name, "app": "codex",
                "kind": "api_key", "custody": "local", "api_key": site.key}, apply=True)["id"]
        return self.host.invoke("provider.save", {"name": name, "app": "codex", "protocol": "responses",
            "account_id": account_id, "model": "demo", "base_url": f"http://127.0.0.1:{site.server_port}/v1",
            "balance_method": "credit_grants", **fields}, apply=True)

    def configure(self):
        self.host.json("proxy", "enable", "codex", "--provider", self.first["id"], "--weight", "1000",
                       "--candidate", self.second["id"] + ":1", "--apply")

    def refresh(self, *routes, fail=False):
        targets = catalog(self.host)
        body = {"targets": [selector(targets["provider:" + item["id"]]) for item in routes]}
        result = self.host.run("invoke", "telemetry.quota_refresh", "--app", "codex", "--input", "-",
                               "--apply", stdin=json.dumps(body), fail=fail)
        statuses = [entry["status"] for entry in json.loads(result.stdout)["result"]["results"]]
        self.assertEqual(statuses, ["rate_limited" if fail else "ok"] * len(routes))
        return body["targets"]

    def balances(self):
        state = self.host.invoke("proxy.status", app="codex")
        self.assertTrue(state["ready"])
        return [item["quota_percent"] for item in state["candidates"]]

    def sent(self):
        return len(self.server.calls), len(self.other.calls)

    def test_same_verified_pool_cannot_send_through_an_unmeasured_alias(self):
        self.second = self.route("alias", self.server, self.first["account_id"])
        self.configure()
        directory = catalog(self.host)
        pools = [directory["provider:" + r["id"]]["pool_ref"] for r in [self.first, self.second]]
        self.assertTrue(pools[0] and pools[0] == pools[1])
        self.assertEqual(self.balances(), [None, None])
        self.server.balance = 0
        self.refresh(self.first)
        self.assertEqual(self.balances(), [0, 0])
        self.assertEqual(self.request(self.lease())[0], 503)
        self.assertEqual(self.sent(), (0, 0))
        self.assertEqual(self.server.queries, [True])

    def test_new_lease_uses_weights_while_previous_success_sticks_until_exhausted(self):
        self.configure()
        self.server.balance = 0
        self.other.balance = 1
        self.refresh(self.first, self.second)
        self.assertEqual(self.balances(), [0, 1])
        old = self.lease()
        self.assertEqual(self.request(old)[0], 200)
        self.assertEqual(self.sent(), (0, 1))
        self.server.balance = 100
        self.refresh(self.first)
        self.assertEqual(self.balances(), [100, 1])
        self.assertEqual(self.request(old)[0], 200)
        self.assertEqual(self.sent(), (0, 2))
        # An untried candidate at 100000:1 effective odds must not be starved
        # by an unrelated lease's single success. Exact scoring is unit tested.
        for _ in range(4):
            self.assertEqual(self.request(self.lease())[0], 200)
        self.assertGreater(self.sent()[0], 0)
        self.other.balance = 0
        self.refresh(self.second)
        self.assertEqual(self.balances(), [100, 0])
        before = self.sent()
        self.assertEqual(self.request(old)[0], 200)
        self.assertEqual(self.sent(), (before[0] + 1, before[1]))
        self.assertEqual(self.server.queries, [True, True])
        self.assertEqual(self.other.queries, [True, True])

    def test_failed_or_replaced_observation_is_unknown_and_never_auto_refreshed(self):
        self.configure()
        self.server.balance = self.other.balance = 0
        old = self.refresh(self.first, self.second)
        old_key = self.lease()
        self.assertEqual(self.request(old_key)[0], 503)
        self.other.code = 429
        self.refresh(self.second, fail=True)
        latest = self.host.invoke("telemetry.quota_status", {"app": "codex", "node": self.host.id,
                                  "target_id": old[1]["id"]})["items"][0]
        self.assertEqual(latest["status"], "rate_limited")
        self.assertEqual(latest["metrics"][0]["remaining"], 0)
        self.assertEqual(self.balances(), [0, None])
        self.assertEqual(self.request(old_key)[0], 200)
        self.assertEqual(self.sent(), (0, 1))
        self.route("renamed", self.server, self.first["account_id"], id=self.first["id"])
        self.assertNotEqual(catalog(self.host)[old[0]["id"]]["revision"], old[0]["revision"])
        self.assertEqual(self.request(old_key)[0], 403)
        self.configure()
        self.assertEqual(self.balances(), [None, None])
        self.assertEqual(self.server.queries, [True])
        self.assertEqual(self.other.queries, [True, True])


if __name__ == "__main__":
    unittest.main()
