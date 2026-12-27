"""Opt-in synthetic grants. No upstream provider, login or network beyond loopback."""
import json
import tempfile
import unittest

from support import BIN, Host, http, port, until

APP = "delegation-demo"
PROGRAM = BIN.with_name("agentdrome-delegation-demo")
ISSUE = {"revision": 0, "scope": "demo.profile", "ttl_seconds": 300}


class Delegation(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.node = Host(temp.name, "delegate", "node")
        self.addCleanup(self.node.stop)
        h = self.node
        self.assertNotIn(APP, [p["manifest"]["id"] for p in h.json("plugin", "list")])
        installed = h.json("plugin", "install", PROGRAM, "--trust")
        self.assertFalse(installed["enabled"])
        self.assertEqual(installed["manifest"]["apps"], [APP])
        caps = installed["manifest"]["capabilities"]
        self.assertEqual({c["visibility"] for c in caps}, {"local"})
        h.invoke("delegation.status", app=APP, fail=True)
        h.json("plugin", "enable", APP, "--apply")

    def status(self):
        return self.node.invoke("delegation.status", app=APP)

    def change(self, name, **body):
        return self.node.invoke("delegation." + name, body, app=APP, apply=True)

    def test_confirmations_remain_local_and_stale_consent_cannot_issue_or_use(self):
        h = self.node.start()
        original = h.invoke("account.list")
        self.assertEqual(self.status()["revision"], 0)
        h.invoke("delegation.issue", ISSUE, app="codex", fail=True)
        h.invoke("delegation.issue", dict(ISSUE, audience="foreign"), app=APP, fail=True)
        h.invoke("delegation.issue", dict(ISSUE, scope="*"), app=APP, fail=True)

        def web(path, body):
            code, _, data = http(h.base, "/api/v1/" + path, h.endpoint["web"], body)
            self.assertEqual(code, 200)
            return json.loads(data)

        request = {"capability": "delegation.issue", "app": APP,
                   "input": ISSUE, "expected_plugin": APP}
        draft = web("invoke", request)
        self.assertEqual(draft["status"], "preview")
        self.assertEqual(draft["result"]["current"], self.status())
        self.assertFalse((h.home / "data" / APP / "demo.sqlite3").exists())
        approval = {"operation_id": draft["operation_id"]}
        h.run("confirm", draft["operation_id"], fail=True)
        issued = web("confirm", approval)["result"]
        self.assertEqual(http(h.base, "/api/v1/confirm", h.endpoint["web"], approval)[0], 409)
        self.assertEqual(issued, self.status())
        self.assertTrue(issued["demo"])
        self.assertEqual(issued["grant"]["audience"], h.id)
        self.assertEqual(issued["grant"]["expires_at"] - issued["grant"]["issued_at"], 300)
        self.assertEqual(issued["state"], "active")
        self.assertEqual(issued["revision"], 1)
        wrong = self.change("exercise", revision=1, scope="demo.usage")
        self.assertFalse(wrong["allowed"])
        self.assertIsNone(wrong["sample"])
        allowed = self.change("exercise", revision=2, scope="demo.profile")
        self.assertTrue(allowed["allowed"])
        self.assertIn("name", allowed["sample"])

        pending = web("invoke", dict(request, capability="delegation.exercise",
                                      input={"revision": 3, "scope": "demo.profile"}))
        self.assertEqual(pending["result"]["decision"], "active")
        self.assertNotIn("sample", pending["result"])
        self.change("simulate", revision=3, event="disconnect")
        denied = http(h.base, "/api/v1/confirm", h.endpoint["web"],
                      {"operation_id": pending["operation_id"]})
        self.assertNotEqual(denied[0], 200)
        self.assertEqual(self.status()["revision"], 4)
        self.assertEqual(self.change("exercise", revision=4, scope="demo.profile")["decision"], "unverified")
        self.assertEqual(self.change("revoke", revision=5)["revocation"], "unconfirmed")
        h.stop()
        h.start()
        reconnected = self.change("simulate", revision=6, event="reconnect")
        self.assertEqual(reconnected["state"], "revoked")
        self.assertEqual(reconnected["revocation"], "unconfirmed")
        self.assertFalse(self.change("exercise", revision=7, scope="demo.profile")["allowed"])
        self.assertEqual(self.change("revoke", revision=8)["revocation"], "confirmed")
        refreshed = self.change("issue", **dict(ISSUE, revision=9))
        self.assertNotEqual(refreshed["grant"]["reference"], issued["grant"]["reference"])
        self.change("simulate", revision=10, event="provider_revoke")
        self.assertFalse(self.change("exercise", revision=11, scope="demo.profile")["allowed"])
        report = h.invoke("delegation.audit", app=APP)
        self.assertEqual([r["revision"] for r in report["entries"]], list(range(12, 0, -1)))
        self.assertEqual(report["entries"][0]["decision"], "revoked")
        self.assertNotIn("演练用户", json.dumps(report, ensure_ascii=False))
        self.assertEqual(original, h.invoke("account.list"))
        h.json("plugin", "disable", APP, "--apply")
        h.invoke("delegation.status", app=APP, fail=True)
        h.json("plugin", "enable", APP, "--apply")
        self.assertEqual(self.status()["state"], "revoked")
        self.assertEqual(report, h.invoke("delegation.audit", app=APP))

    def test_peer_cannot_observe_issue_or_revoke_node_authority(self):
        h = self.node
        hub = Host(h.root.parent, "center", "hub")
        self.addCleanup(hub.stop)
        address = "127.0.0.1:" + str(port())
        hub.pair(h)
        h.pair(hub, "wss://" + address)
        hub.start("--peer-listen", address)
        h.start()
        until(lambda: hub.online(h), "connected synthetic pair")
        hub.invoke("delegation.issue", ISSUE, app=APP, target=h.id, fail=True)
        self.assertEqual(self.status()["revision"], 0)
        active = self.change("issue", **ISSUE)
        for capability in ["status", "audit", "revoke", "exercise", "simulate"]:
            body = {"revoke": {"revision": 1}, "exercise": {"revision": 1, "scope": "demo.profile"},
                    "simulate": {"revision": 1, "event": "disconnect"}}.get(capability)
            hub.invoke("delegation." + capability, body, app=APP, target=h.id, fail=True)
        self.assertEqual(self.status(), active)
        self.assertEqual(self.change("revoke", revision=1)["state"], "revoked")


if __name__ == "__main__":
    unittest.main()
