"""Offline pairing reviews use synthetic identities and a single disposable network."""
from contextlib import closing
import json
import sqlite3
import tempfile
import unittest

from support import Host, port, until


def exported(host):
    public = host.root / "public.json"
    info = host.json("pair", "export", public)
    return (public, "--fingerprint", info["fingerprint"])


def trust(host):
    with closing(sqlite3.connect(host.home / "host.sqlite3")) as db:
        return dict(db.execute("SELECT k,v FROM kv WHERE k in ('paired','node_pins')"))


class PairReview(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.hub = Host(tmp.name, "studio", "hub")
        self.node = Host(tmp.name, "laptop", "node")
        self.addCleanup(self.hub.stop)
        self.addCleanup(self.node.stop)
        self.address = "127.0.0.1:" + str(port())
        self.on_hub = exported(self.node)
        self.on_node = (*exported(self.hub), "--endpoint", "wss://" + self.address)

    def test_both_roles_review_before_dial_and_recheck_address(self):
        h, n = self.hub, self.node
        before_h, before_n = trust(h), trust(n)
        accept = h.json("pair", "review", *self.on_hub)
        dial = n.json("pair", "review", *self.on_node)
        for data, host, peer in ((accept, h, n), (dial, n, h)):
            self.assertEqual(data["status"], "preview")
            self.assertEqual(data["local"]["id"], host.id)
            self.assertEqual(data["peer"]["id"], peer.id)
            self.assertNotIn("certificate", json.dumps(data))
            self.assertEqual((data["current_peer_count"], data["new_peer_count"]), (0, 1))
            self.assertRegex(data["plan_sha256"], r"^[a-f0-9]{64}$")
        self.assertEqual(trust(h), before_h)
        self.assertEqual(trust(n), before_n)
        n.run("pair", "add", *self.on_node[:-1], "wss://localhost:2222",
              "--expect", dial["plan_sha256"], fail=True)
        n.run("pair", "review", self.on_node[0], "--fingerprint", "0"*64,
              "--endpoint", self.on_node[-1], fail=True)
        h.run("pair", "review", *self.on_hub, "--endpoint", self.on_node[-1], fail=True)
        self.assertEqual((trust(h), trust(n)), (before_h, before_n))
        h.json("pair", "add", *self.on_hub, "--expect", accept["plan_sha256"])
        n.json("pair", "add", *self.on_node, "--expect", dial["plan_sha256"])
        h.start("--peer-listen", self.address)
        n.start()
        until(lambda: h.online(n), "reviewed pair connects")
        self.assertEqual(h.json("audit")["entries"][-1]["capability"], "pair.add")
        h.run("pair", "review", *self.on_hub, fail=True)

    def test_changed_pair_set_invalidates_plan_and_failed_commit_restores_pins(self):
        h = self.hub
        review = h.json("pair", "review", *self.on_hub)
        another = Host(h.root, "another", "node")
        h.pair(another)
        prior = trust(h)
        h.run("pair", "add", *self.on_hub, "--expect", review["plan_sha256"], fail=True)
        self.assertEqual(trust(h), prior)
        next_plan = h.json("pair", "review", *self.on_hub)
        self.assertNotEqual(review["plan_sha256"], next_plan["plan_sha256"])
        with closing(sqlite3.connect(h.home / "host.sqlite3")) as db:
            db.execute("""CREATE TRIGGER stop_audit BEFORE INSERT ON audit
                BEGIN SELECT RAISE(ABORT, 'simulated interruption'); END""")
            h.run("pair", "add", *self.on_hub, "--expect", next_plan["plan_sha256"], fail=True)
            self.assertEqual(trust(h), prior)
            db.execute("DROP TRIGGER stop_audit")
        h.json("pair", "add", *self.on_hub, "--expect", next_plan["plan_sha256"])
        h.json("pair", "remove", self.node.id)
        self.assertIn(self.node.id, json.loads(trust(h)["node_pins"]))
        audit = h.json("audit")["entries"]
        self.assertEqual([a["capability"] for a in audit[:3]], ["pair.remove", "pair.add", "pair.add"])
        self.assertNotIn(self.on_hub[2], json.dumps(audit))


if __name__ == "__main__":
    unittest.main()
