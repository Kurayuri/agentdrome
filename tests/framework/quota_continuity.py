"""Linux P0 attribution across a late balance reply, a switch and offline replay."""
from http.server import ThreadingHTTPServer
import json
from pathlib import Path
import shutil
import tempfile
import time
import unittest

from managed_instances import CLIENT
from quota_targets import KEY, OTHER, Fixture, account, catalog, selector, serve
from support import Host, port, until
from usage_attribution import write_session


class QuotaContinuity(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.hub = Host(tmp.name, "hub", "hub")
        self.node = Host(tmp.name, "worker", "node")
        self.addCleanup(self.hub.stop)
        self.addCleanup(self.node.stop)
        self.address = "127.0.0.1:" + str(port())
        self.hub.pair(self.node)
        self.node.pair(self.hub, "wss://" + self.address)
        self.node.env["AGENTDROME_SYNC_SECONDS"] = "0"
        client = self.node.root / "mock-agy"
        client.write_text(CLIENT)
        client.chmod(0o700)

    def route(self, name, key, method):
        site = ThreadingHTTPServer(("127.0.0.1", 0), Fixture)
        site.expected, site.status, site.requests, site.rebind = key, 200, [], None
        serve(self, site)
        owner = account(self.node, name, key, app="agy")
        provider = self.node.invoke("provider.save", {
            "app": "agy", "name": name, "protocol": "gemini", "model": "requested",
            "account_id": owner["id"], "balance_method": method,
            "base_url": f"http://127.0.0.1:{site.server_port}/tenant/v1",
        }, apply=True)
        return provider, site

    def session(self, route, name):
        active = self.node.invoke("provider.selection", app="agy")["active"]
        self.assertEqual(active, {"provider_id": route["id"], "revision": route["revision"]})
        home = Path(self.node.json("launch", "agy")["home"])
        self.assertTrue(home.resolve().is_relative_to(self.node.home))
        write_session("agy", home / ".gemini", name, int(time.time()) + 1)

    def refresh(self, target, status="ok"):
        result = self.node.run("invoke", "telemetry.quota_refresh", "--app", "agy",
                               "--input", "-", "--apply", fail=status != "ok",
                               stdin=json.dumps({"targets": [selector(target)]}))
        row, = json.loads(result.stdout)["result"]["results"]
        self.assertEqual(row["status"], status)
        self.assertTrue(row["recorded"])

    def test_late_reply_preserves_history_and_separate_pools_on_hub(self):
        node, hub = self.node, self.hub
        first, old = self.route("First", KEY, "deepseek")
        second, new = self.route("Second", OTHER, "credit_grants")
        self.assertNotEqual(first["account_id"], second["account_id"])
        directory = catalog(node, "agy")
        a, b = [directory["provider:" + route["id"]] for route in (first, second)]
        self.assertNotEqual(a["pool_ref"], b["pool_ref"])

        node.invoke("provider.activate", {"provider_id": second["id"]}, app="agy", apply=True)
        active = node.home / "data/antigravity/active.json"
        staged = node.root / "saved-selection"
        shutil.copy2(active, staged)
        self.refresh(b)
        known, = node.invoke("telemetry.quota_status")["items"]
        self.assertEqual(known["metrics"][0]["remaining"], 40)

        node.invoke("provider.activate", {"provider_id": first["id"]}, app="agy", apply=True)
        self.session(first, "before")
        original, = node.invoke("usage.collect", app="agy")["records"]
        # The host serializes CLI writes. Simulate an independent profile switch
        # with the actual second selection, after the GET and before its reply.
        old.rebind = lambda: staged.replace(active)
        self.refresh(a)
        self.session(second, "after")
        current = node.invoke("telemetry.quota_status", {"app": "agy", "target_id": b["id"]})
        self.assertEqual(current["items"], [known])
        new.status = 429
        self.refresh(b, "rate_limited")
        synced = node.invoke("telemetry.sync", {"quota": False}, app="agy", apply=True)
        self.assertEqual(synced["usage"]["records"], 2)
        self.assertGreater(synced["pending"], 0)

        hub.start("--peer-listen", self.address)
        node.start()
        until(lambda: node.invoke("telemetry.health", app="agy")["pending"] == 0,
              "deliver usage and all three balance observations", seconds=45)
        summary = hub.invoke("telemetry.summary", {"app": "agy"})
        group, = summary["groups"]
        self.assertEqual((group["node"], group["requests"], group["input"], group["output"]),
                         (node.id, 2, 30, 16))
        scope = {"app": "agy", "node": group["node"]}
        records = hub.invoke("telemetry.history", scope)["records"]
        before, = [row for row in records if row["id"] == original["id"]]
        self.assertEqual(before["metadata_v2"], original["metadata_v2"])
        self.assertEqual({row["id"]: (row["provider"], row["metadata_v2"]["account_ref"])
                          for row in records}, {
            "agy:before:1": (first["id"], first["account_id"]),
            "agy:after:1": (second["id"], second["account_id"]),
        })
        report = hub.invoke("telemetry.quota_status", scope)
        self.assertEqual(report["items"], node.invoke("telemetry.quota_status", scope)["items"])
        self.assertEqual((report["total"], report["measured_pools"]), (2, 2))
        self.assertEqual({m["unit"]: m["remaining"] for m in report["balances"]},
                         {"CNY": 37.5, "USD": 40})
        rows = {row["target_v2"]["id"]: row for row in report["items"]}
        for target, route, status in [(a, first, "ok"), (b, second, "rate_limited")]:
            row = rows[target["id"]]
            self.assertEqual((row["node"], row["status"]), (node.id, status))
            self.assertEqual(row["target_v2"], {
                **selector(target), "pool_ref": target["pool_ref"],
                "account_ref": route["account_id"], "provider_ref": route["id"],
            })
        self.assertEqual(rows[a["id"]]["metrics"][0]["remaining"], 37.5)
        self.assertEqual(rows[b["id"]]["metrics"], known["metrics"])
        self.assertEqual(rows[b["id"]]["last_success_at"], known["at"])
        samples = hub.invoke("telemetry.quota", scope)["observations"]
        self.assertEqual(len(samples), 3)
        failure, = [s for s in samples if s["status"] != "ok"]
        self.assertEqual((failure["target_v2"], failure["metrics"]), (known["target_v2"], []))
        self.assertEqual(old.requests, [("/tenant/user/balance", True)])
        self.assertEqual(new.requests, [("/tenant/dashboard/billing/credit_grants", True)] * 2)
        for private in (KEY, OTHER, str(node.root), "private sample", "resp_private"):
            self.assertNotIn(private, json.dumps([records, report, samples]))


if __name__ == "__main__":
    unittest.main()
