"""CLI and ledger agree on the exact target, including its binding revision."""
from http.server import ThreadingHTTPServer
import json
import tempfile
import time
import unittest

from quota_targets import KEY, Fixture, account, serve
from support import Host, until


class QuotaCommands(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.host = Host(tmp.name, "desk", "standalone")
        self.addCleanup(self.host.stop)
        fixture = self.fixture = ThreadingHTTPServer(("127.0.0.1", 0), Fixture)
        fixture.requests = []
        fixture.status = 200
        fixture.expected = KEY
        fixture.rebind = None
        serve(self, fixture)
        self.acct = account(self.host, "Test", KEY)
        self.provider = {
            "account_id": self.acct["id"], "app": "codex", "model": "demo",
            "base_url": f"http://127.0.0.1:{fixture.server_port}/tenant/v1",
            "balance_method": "deepseek", "protocol": "responses",
        }
        self.ids = [
            self.host.invoke("provider.save", {**self.provider, "name": name}, apply=True)["id"]
            for name in ("test", "test-alias")
        ]

    def read(self, *args):
        value = self.host.json("quota", *args)
        self.assertNotIn(KEY, json.dumps(value))
        return value["result"]

    def targets(self):
        directory = self.read("targets", "--app", "codex")["targets"]
        rows = {row["id"]: row for row in directory}
        selected = [rows["provider:" + pid] for pid in self.ids]
        self.assertTrue(all(t["available"] and t["node"] == self.host.id for t in selected))
        self.assertEqual(selected[0]["pool_ref"], selected[1]["pool_ref"])
        return [t["id"] + "@" + t["revision"] for t in selected]

    def test_explicit_single_and_batch_commands(self):
        first, second = self.targets()
        args = ("--app", "codex", "--target", first)
        batch = (*args, "--target", second)
        self.host.run("quota", "refresh", *args, "--target", first, "--apply", fail=True)
        self.host.run("quota", "refresh", "--app", "codex", "--apply", fail=True)
        self.host.run("quota", "status", "--account-ref", self.acct["id"], fail=True)
        self.assertTrue(self.read("query", *args)["network"])
        self.assertEqual(len(self.read("refresh", *batch)["targets"]), 2)
        self.assertEqual(self.read("status")["total"], 0)
        self.assertEqual(self.fixture.requests, [])

        self.assertEqual(self.read("query", *args, "--apply")["metrics"][0]["remaining"], 37.5)
        self.assertEqual(self.read("status")["items"], [])
        self.assertEqual(len(self.fixture.requests), 1)
        self.host.start()
        self.assertEqual(self.read("refresh", *batch, "--apply")["status"], "ok")
        self.assertEqual(len(self.fixture.requests), 3)
        report = self.read("status", "--source", self.host.id, "--app", "codex",
                           "--account-ref", self.acct["id"], "--limit", "1")
        self.assertTrue(report["has_more"])
        self.assertEqual((report["total"], report["pools"], report["measured_pools"]), (2, 1, 1))
        self.assertEqual(report["balances"][0]["remaining"], 37.5)
        row = self.read("status", "--provider", self.ids[0])["items"][0]
        self.assertEqual(row["target_v2"]["id"], "provider:" + self.ids[0])
        self.assertEqual(row["target_v2"]["account_ref"], self.acct["id"])
        self.assertEqual(row["at"], row["last_success_at"])

        # Wait until the next sample can be disambiguated by its event timestamp.
        until(lambda: int(time.time()) > row["at"], "next measurement second", seconds=3)
        self.fixture.status = 429
        failure = self.host.run("quota", "refresh", *args, "--apply", fail=True)
        self.assertNotIn(KEY, failure.stdout + failure.stderr)
        self.assertEqual(json.loads(failure.stdout)["result"]["results"][0]["status"], "rate_limited")
        recent = self.read("status", "--status", "rate_limited",
                           "--target-id", "provider:" + self.ids[0])["items"]
        self.assertEqual(len(recent), 1)
        self.assertGreater(recent[0]["at"], row["at"])
        self.assertEqual(recent[0]["last_success_at"], row["at"])
        self.assertEqual(recent[0]["metrics"], row["metrics"])
        self.assertEqual(len(self.fixture.requests), 4)

    def test_a_stale_target_never_follows_a_new_binding(self):
        first, _ = self.targets()
        self.host.invoke("provider.save", {
            **self.provider, "name": "updated", "id": self.ids[0], "balance_method": "credit_grants",
        }, apply=True)
        for command in ("query", "refresh"):
            self.host.run("quota", command, "--app", "codex", "--target", first, "--apply", fail=True)
        self.assertEqual(self.fixture.requests, [])
        self.assertEqual(self.read("status")["items"], [])


if __name__ == "__main__":
    unittest.main()
