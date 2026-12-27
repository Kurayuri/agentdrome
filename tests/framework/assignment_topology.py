"""Hub-side assignment and expiry with disposable peers, keys, and a loopback gateway."""
from http.server import ThreadingHTTPServer
import json
import secrets
import tempfile
import time
import unittest
import uuid

from network import Upstream
from quota_targets import serve
from support import Host, http, port, until


class Assignments(unittest.TestCase):
    def setUp(self):
        root = tempfile.TemporaryDirectory()
        self.addCleanup(root.cleanup)
        self.hub = Host(root.name, "central", "hub")
        self.addCleanup(self.hub.stop)
        self.workers = [Host(root.name, name, "node") for name in ("a", "b")]
        self.listen = "127.0.0.1:" + str(port())
        for node in self.workers:
            self.addCleanup(node.stop)
            self.hub.pair(node)
            node.pair(self.hub, "wss://" + self.listen)
        self.hub.start("--peer-listen", self.listen)
        self.nodes = [w.id for w in self.workers]
        self.key = "synthetic-" + secrets.token_hex(16)

    def create(self, name, nodes=None, address="https://example.invalid"):
        item = self.hub.invoke("account.save", {"name": name, "app":"codex", "kind":"api_key",
            "custody":"hub", "nodes": nodes or [], "api_key":self.key}, apply=True)
        provider = self.hub.invoke("provider.save", {"name":name + " route", "app":"codex",
            "protocol":"responses", "model":"demo", "account_id":item["id"], "base_url":address}, apply=True)
        return item["id"], provider

    def test_batch_is_atomic_and_stale_approvals_cannot_restore_access(self):
        first, p = self.create("Alpha")
        second, _ = self.create("Beta")
        ids = [first, second]
        grant = {"action": "grant", "ids": ids, "nodes": self.nodes, "expires_at": int(time.time()) + 3600}
        with self.subTest("unpaired and foreign accounts"):
            for extra in [{"nodes": [str(uuid.uuid4())]}, {"ids": [first, str(uuid.uuid4())]},
                          {"expires_at": 5}, {"action":"revoke"}, {"ids":[second, second]}]:
                self.hub.invoke("account.assign", dict(grant, **extra), apply=True, fail=True)
            self.assertFalse(self.hub.invoke("assignment.history")["entries"])
            self.workers[0].invoke("account.topology", fail=True)
        preview = self.hub.json("invoke", "account.assign", "--input", "-", stdin=json.dumps(grant))
        self.assertEqual(preview["result"]["changed"], 2)
        self.assertFalse(any(row["nodes"] for row in self.hub.invoke("account.topology")["accounts"]))
        self.assertIn(p["id"], json.dumps(preview["result"]))
        self.assertNotIn(self.key, json.dumps(preview))
        self.hub.invoke("account.save", {"id":second,"name":"Beta edited", "app":"codex",
            "kind":"api_key","custody":"hub"}, apply=True)
        self.hub.run("confirm", preview["operation_id"], fail=True)
        self.assertFalse(any(row["nodes"] for row in self.hub.invoke("account.topology")["accounts"]))
        saved = self.hub.invoke("account.assign", grant, apply=True)
        self.assertEqual(saved["changed"], 2)
        self.assertEqual(self.hub.invoke("account.assign", grant, apply=True)["changed"], 0)
        self.hub.invoke("account.save", {"id":first, "name":"renamed", "app":"codex","kind":"api_key",
            "custody":"hub","nodes":self.nodes}, apply=True)
        topology = self.hub.invoke("account.topology")
        self.assertEqual((topology["expiring"],topology["expired"]), (4, 0))
        self.assertEqual(topology["accounts"][0]["providers"][0]["id"],p["id"])
        self.assertNotIn(self.key, json.dumps(topology))
        self.assertNotIn("base_url", json.dumps(topology))
        first_page = self.hub.invoke("assignment.history", {"limit": 2})
        self.assertTrue(first_page["has_more"])
        second_page = self.hub.invoke("assignment.history", {"before": first_page["entries"][-1]["id"]})
        self.assertFalse(second_page["has_more"])
        self.assertEqual(len(second_page["entries"]), 2)
        self.assertFalse(any(self.hub.online(w) for w in self.workers))
        self.hub.invoke("account.assign", {"action":"revoke", "ids":ids, "nodes":self.nodes}, apply=True)
        for row in self.hub.invoke("account.topology")["accounts"]:
            self.assertFalse(row["nodes"])
        events = self.hub.invoke("assignment.history", {"account_id":first, "node":self.nodes[0]})["entries"]
        self.assertEqual([r["event"] for r in events], ["revoke","grant"])
        self.assertEqual(events[0]["previous_expiry"],grant["expires_at"])
        self.assertNotIn(self.key, json.dumps(events))
        self.assertTrue(all(r["actor"]==self.hub.id for r in events))

    def test_direct_grants_and_revokes_are_audited_even_without_provider_directory(self):
        account, _ = self.create("Direct", [self.nodes[0]])
        self.assertEqual(self.hub.invoke("assignment.history")["entries"][0]["event"],"grant")
        self.hub.json("plugin","disable","providers","--apply")
        row = self.hub.invoke("account.topology")["accounts"][0]
        self.assertFalse(row["can_grant"])
        self.assertTrue(row["can_revoke"])
        assignment = {"ids":[account],"nodes":self.nodes}
        self.hub.invoke("account.assign",dict(assignment,action="grant"),apply=True,fail=True)
        self.hub.invoke("account.assign",dict(assignment,action="revoke"),apply=True)
        self.assertEqual(self.hub.invoke("assignment.history")["entries"][0]["event"],"revoke")

    def test_expiry_denies_new_requests_with_an_existing_local_lease(self):
        server = ThreadingHTTPServer(("127.0.0.1",0),Upstream)
        server.secret = self.key
        server.observed = []
        serve(self,server)
        node = self.workers[0]
        account, p = self.create("Expiring",[node.id],f"http://127.0.0.1:{server.server_port}/v1")
        node.start()
        until(lambda:self.hub.online(node),"node online")
        self.assertIn("forbidden",self.hub.invoke("account.topology",target=node.id,fail=True))
        def assigned():
            return next((v for v in node.invoke("provider.list")["providers"] if v["id"]==p["id"]),None)
        offered = until(assigned,"initial assignment")
        lease = node.run("credential","--app","codex","--provider",p["id"],
                         "--revision",str(offered["revision"])).stdout
        def request():
            return http(offered["base_url"],"/responses",lease,{"model":"demo"})[0]
        self.assertEqual(request(),200)
        expiry = int(time.time())+4
        payload = {"ids":[account],"nodes":[node.id],"action":"grant","expires_at":expiry}
        self.hub.invoke("account.assign",payload,apply=True)
        self.assertEqual(self.hub.invoke("account.topology")["expiring"],1)
        self.assertEqual(self.hub.invoke("assignment.history")["entries"][0]["event"],"renew")
        until(lambda:time.time()>=expiry,"expiry deadline")
        self.assertIn(request(),[401,403,502])
        self.assertEqual(len(server.observed),1)
        self.assertEqual(self.hub.invoke("account.topology")["expired"],1)
        until(lambda:not assigned(),"expired offer removal")
        self.assertNotIn(self.key,json.dumps(node.invoke("provider.list")))


if __name__ == "__main__":
    unittest.main()
