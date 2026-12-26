"""Use the scheduler's exact sync request and real local ledger with a synthetic daemon."""
import hashlib
import json
import os
from pathlib import Path
import unittest
from unittest.mock import patch

from probes import ProbeFixture, Subscription
from quota_targets import catalog
from support import BIN, Host, port, until


class ChangingSubscription(Subscription):
    used = 0
    plan = "plus"

    def dispatch(self, method, params):
        value = super().dispatch(method, params)
        if method == "account/read":
            value["account"]["planType"] = self.plan
        if method == "account/rateLimits/read":
            value["rateLimits"]["primary"]["usedPercent"] = self.used
        return value


class PeriodicQuota(ProbeFixture, unittest.TestCase):
    subscription = ChangingSubscription

    def collect(self, fail=False):
        reply = self.node.run("invoke", "telemetry.sync", "--app", "codex", "--apply",
                              "--input", '{"usage":false,"quota":true}', fail=fail)
        result = json.loads(reply.stdout)["result"]
        self.assertEqual(result["status"], "failed" if fail else "ok")
        self.assertEqual(result["quota"]["observations"], 1)
        if fail:
            self.assertEqual(result["quota"]["error"], "quota_unavailable")

    def latest(self):
        page = self.node.invoke("telemetry.quota_status", {"app": "codex"})
        self.assertNotIn("private-marker", json.dumps(page))
        self.assertEqual(page["total"], 1)
        return page["items"][0]

    def test_current_only_can_prime_and_later_close_a_window(self):
        target = catalog(self.node)["native:current"]
        self.collect()
        row = self.latest()
        self.assertEqual(row["provider"], "native")
        self.assertEqual(row["target_v2"], {k: target[k] for k in ("id", "revision", "pool_ref", "plan")})
        # Lock the pre-existing catalog wire order, including absent revisions.
        fields = [self.node.id, "codex", "default", "native:current", None, target["pool_ref"],
                  "plus", None, None, "quota.native"]
        fixture = json.dumps(fields, separators=(",", ":")).encode()
        self.assertEqual(target["revision"], hashlib.sha256(fixture).hexdigest())
        first = self.node.invoke("telemetry.quota")["observations"][0]
        self.assertEqual(int(first["id"].split(":")[1]) // 10**9, first["at"])
        self.arm("kicker")
        self.assertTrue(self.node.json("probes", "run", "kicker")["result"]["eligible"])
        self.refresh()
        self.server.used = 37
        self.collect()
        self.assertEqual(self.latest()["metrics"][0]["percent"], 37)
        self.assertEqual(self.attempt("kicker")["reason"], "no_window")
        self.assertEqual(self.launches(), [])
        self.assertEqual(self.server.requests, 3)

    def test_failed_read_preserves_last_good_value_without_authorizing_launch(self):
        self.refresh()
        known = self.latest()
        self.arm("kicker")
        self.server.used = -1
        self.collect(fail=True)
        failed = self.latest()
        self.assertEqual(failed["status"], "invalid_response")
        self.assertEqual(failed["last_success_at"], known["at"])
        self.assertEqual(failed["metrics"], known["metrics"])
        self.assertEqual(self.attempt("kicker")["reason"], "stale_sample")
        self.assertEqual(self.launches(), [])
        self.server.used = 11
        self.collect()
        self.assertEqual(self.latest()["metrics"][0]["percent"], 11)

    def test_rebound_login_is_not_credited_to_either_pool(self):
        old = catalog(self.node)["native:current"]
        self.server.change_after = ("account/read", lambda: setattr(self.server, "identity", "changed"))
        self.collect(fail=True)
        row = self.latest()
        self.assertEqual(row["status"], "binding_changed")
        self.assertEqual(row["target_v2"]["revision"], old["revision"])
        self.assertNotIn("last_success_at", row)
        self.assertEqual(row["metrics"], [])
        self.server.plan = "not-a-published-plan"
        self.collect()
        current = self.latest()["target_v2"]
        self.assertNotEqual(current["pool_ref"], old["pool_ref"])
        self.assertEqual(current["revision"], catalog(self.node)["native:current"]["revision"])
        self.assertNotIn("plan", current)

    def test_without_pool_evidence_keep_untargeted_history(self):
        self.server.identity = None
        self.collect()
        self.assertEqual(self.node.invoke("telemetry.quota_status")["total"], 0)
        rows = self.node.invoke("telemetry.quota")["observations"]
        self.assertEqual(len(rows), 1)
        self.assertNotIn("target_v2", rows[0])
        self.assertEqual(rows[0]["metrics"][0]["percent"], 0)


class PeriodicDelivery(ProbeFixture, unittest.TestCase):
    subscription = ChangingSubscription
    role = "node"

    @unittest.skipUnless(os.getenv("AGENTDROME_OLD_HOST"), "requires the 0.1.1 release")
    def test_scheduler_keeps_targeted_quota_local_until_the_old_hub_upgrades(self):
        node = self.node
        old = Path(os.environ["AGENTDROME_OLD_HOST"]).resolve(strict=True)
        self.assertNotEqual(BIN, old)
        with patch("support.BIN", old):
            hub = Host(node.root.parent, "old", "hub")
        self.addCleanup(hub.stop)
        address = "127.0.0.1:" + str(port())
        hub.pair(node)
        node.pair(hub, "wss://" + address)
        node.json("plugin", "disable", "antigravity", "--apply")
        node.json("collection", "set", "--usage", "false", "--quota", "true",
                  "--seconds", "3600", "--apply")
        self.server.used = 63
        hub.start("--peer-listen", address)
        node.start()

        def health():
            return node.invoke("telemetry.health", app="codex")

        until(lambda: health().get("last_error") == "upgrade_hub", "old hub version notice", seconds=45)
        self.assertEqual(health()["pending"], 1)
        self.assertEqual(hub.invoke("telemetry.quota")["observations"], [])
        job = node.json("collection", "jobs")["result"]["history"][0]
        self.assertEqual((job["lane"], job["status"]), ("quota", "ok"))
        local = node.invoke("telemetry.quota_status")["items"]
        self.assertEqual(local[0]["metrics"][0]["percent"], 63)
        hub.stop()
        hub.command[0] = str(BIN)
        hub.start("--peer-listen", address)
        until(lambda: not health()["pending"], "target-aware quota acknowledgement", seconds=45)
        self.assertEqual(hub.invoke("telemetry.quota_status", {"node": node.id})["items"], local)
        self.assertEqual(self.server.requests, 1)
        self.assertEqual(self.launches(), [])

    def test_replay_preserves_node_identity_and_failure_on_the_hub(self):
        node = self.node
        hub = Host(node.root.parent, "hub", "hub")
        self.addCleanup(hub.stop)
        address = "127.0.0.1:" + str(port())
        hub.pair(node)
        node.pair(hub, "wss://" + address)
        node.env["AGENTDROME_SYNC_SECONDS"] = "0"
        current = catalog(node)["native:current"]
        self.server.used = 42
        body = {"quota": True, "usage": False}
        result = node.invoke("telemetry.sync", body, app="codex", apply=True)
        self.assertEqual(result["pending"], 1)
        self.server.used = 120
        node.invoke("telemetry.sync", body, app="codex", apply=True, fail=True)
        self.assertEqual(node.invoke("telemetry.health", app="codex")["pending"], 2)
        hub.start("--peer-listen", address)
        node.start()
        until(lambda: node.invoke("telemetry.health", app="codex")["pending"] == 0,
              "deliver the offline current quota and its later failure", seconds=45)
        observed = hub.invoke("telemetry.quota_status", {"node": node.id})["items"]
        self.assertEqual(len(observed), 1)
        self.assertEqual(observed[0]["target_v2"]["revision"], current["revision"])
        self.assertEqual(observed[0]["status"], "invalid_response")
        self.assertEqual(observed[0]["metrics"][0]["percent"], 42)
        self.assertNotIn("private-marker", json.dumps(observed))
        self.server.used = 55
        hub.invoke("telemetry.sync", body, app="codex", target=node.id, apply=True)
        until(lambda: node.invoke("telemetry.health", app="codex")["pending"] == 0,
              "deliver the remote sync to its bound hub")
        latest = hub.invoke("telemetry.quota_status", {"node": node.id})["items"][0]
        self.assertEqual(latest["target_v2"], observed[0]["target_v2"])
        self.assertEqual(latest["status"], "ok")
        self.assertEqual(latest["metrics"][0]["percent"], 55)


if __name__ == "__main__":
    unittest.main()
