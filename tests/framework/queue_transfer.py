"""A switched queue keeps identity, delivery order and the exact staged JSON."""
from contextlib import closing
import json
import sqlite3
import tempfile
import unittest

from replacement import sessions
from support import BIN, EXAMPLES, Host, port, until

GRANTS = ("telemetry.compare", "telemetry.ingest", "quota.collect", "quota.query")
FORWARD = ("plugin", "replace", "sync", "sync-alt", "--group", "sync")
REVERSE = ("plugin", "replace", "sync-alt", "sync", "--group", "sync")


def provision(node):
    node.json("plugin", "install", EXAMPLES / "sample-usage/plugin.py", "--trust")
    node.json("plugin", "enable", "sample-usage", "--apply")


class Transfer(unittest.TestCase):
    def setUp(self):
        root = tempfile.TemporaryDirectory()
        self.addCleanup(root.cleanup)
        self.hub = Host(root.name, "hub", "hub")
        self.node = Host(root.name, "worker", "node")
        self.addCleanup(self.node.stop)
        self.addCleanup(self.hub.stop)
        self.root = root.name
        self.address = "127.0.0.1:" + str(port())
        self.pair(self.node)
        provision(self.node)
        self.original = self.node.home / "data/sync/delivery.db"
        self.other = self.node.home / "data/sync-alt/delivery.db"
        self.node.json("plugin", "install", BIN.with_name("agentdrome-sync-alt"), "--trust",
                       *(arg for name in GRANTS for arg in ("--allow", name)))

    def pair(self, node):
        self.hub.pair(node)
        node.pair(self.hub, "wss://" + self.address)

    def sync(self, app="sample", fail=False):
        return self.node.invoke("telemetry.sync", {"quota":False}, app=app, apply=True, fail=fail)

    @staticmethod
    def rows(file):
        with closing(sqlite3.connect(file)) as db:
            # Physical rowids in a composite-key table do not define order.
            # Compare all stored fields including the actual outbox IDs.
            return {name: sorted(db.execute(f"SELECT * FROM {name}").fetchall(), key=repr)
                    for (name,) in db.execute("SELECT name FROM sqlite_schema WHERE type='table'")}

    def test_pre_pairing_queue_without_sequence_is_never_adopted_by_new_hub(self):
        h = self.node
        identity = self.hub.json("pair", "export", self.hub.root / "hub-public.json")
        binding = self.hub.id + ":" + identity["fingerprint"]
        h.invoke("telemetry.health", app="sample")
        legacy = json.dumps({"records": [{"id": "legacy", "app": "sample", "at": 1,
            "model": "m", "provider": "p", "source": "session", "input": 10, "output": 2}]})
        with closing(sqlite3.connect(self.original)) as db, db:
            db.executescript("""CREATE TABLE lanes(node,app,lane,cursor,staged,last_success,
                last_error,checked, PRIMARY KEY(node,app,lane));
                CREATE TABLE outbox(id INTEGER PRIMARY KEY,node,app,lane,body);""")
            db.execute("INSERT INTO outbox VALUES(19,?,'sample','usage',?)", (h.id, legacy))
        original = self.original.read_bytes()
        plan = h.json(*FORWARD)
        self.assertEqual(plan["source_summary"]["outbox"], 1)
        h.json(*FORWARD, "--apply", "--expect", plan["plan_sha256"])
        self.assertEqual(self.original.read_bytes(), original)
        with closing(sqlite3.connect(self.other)) as db:
            self.assertEqual(db.execute("SELECT id,hub_id,body FROM outbox").fetchall(),
                             [(19, None, legacy)])
            self.assertEqual(db.execute(
                "SELECT seq FROM sqlite_sequence WHERE name='outbox'").fetchone()[0], 19)
        self.sync()
        status = h.invoke("telemetry.health", {"diagnostics": True}, app="sample")
        self.assertEqual((status["pending"], status["paused"]), (2, 1))
        self.assertEqual(status["diagnostics"]["items"][0]["unbound"], 1)
        h.json(*REVERSE, "--overwrite", "--apply")
        # The legacy outbox has no automatic sequence maintenance, even
        # after a reverse migration has restored the previous high-water mark.
        sessions(h, count=1)
        self.sync("codex")
        h.json(*FORWARD, "--overwrite", "--apply")
        with closing(sqlite3.connect(self.other)) as db:
            rows = db.execute("SELECT id,hub_id,body FROM outbox ORDER BY id").fetchall()
            self.assertEqual(rows[0], (19, None, legacy))
            self.assertEqual([(n, hub) for n, hub, _ in rows[1:]],
                             [(20, binding), (21, binding)])
            self.assertEqual(db.execute(
                "SELECT seq FROM sqlite_sequence WHERE name='outbox'").fetchone()[0], 21)

    def test_preflight_and_reverse_include_new_writes_and_interrupted_batches(self):
        h = self.node
        h.json("plugin", "bind", "telemetry.health", "sync", "--app", "sample", "--apply")
        self.sync()
        sessions(h, count=1)
        with closing(sqlite3.connect(self.original)) as db, db:
            db.execute("""CREATE TRIGGER no_commit BEFORE UPDATE OF cursor ON lanes
                WHEN NEW.app='codex' BEGIN SELECT RAISE(ABORT,'interruption'); END""")
        self.sync("codex", fail=True)
        self.assertEqual(h.invoke("telemetry.health", app="codex")["staged"], 1)
        original = self.rows(self.original)
        h.invoke("delivery.export", fail=True)
        plan = h.json(*FORWARD)
        self.assertEqual(plan["source_summary"]["outbox"], 1)
        self.assertNotIn("fixture-model", json.dumps(plan))
        self.assertFalse(self.other.exists())
        h.run(*FORWARD, "--expect", "wrong", "--apply", fail=True)
        self.assertFalse(self.other.exists())
        h.json(*FORWARD, "--expect", plan["plan_sha256"], "--apply")
        self.assertEqual(self.rows(self.other), original)
        self.assertEqual(self.sync()["usage"]["records"], 0)
        self.sync("codex")
        self.assertEqual(h.invoke("telemetry.health", app="codex")["pending"], 1)
        current = self.rows(self.other)
        self.assertEqual(len(current["outbox"]), 2)
        self.assertEqual(self.rows(self.original), original)
        h.run(*REVERSE, "--apply", fail=True)
        with closing(sqlite3.connect(self.original)) as db, db:
            db.execute("DROP TRIGGER no_commit")
            db.execute("""CREATE TRIGGER interrupted BEFORE INSERT ON outbox
                WHEN NEW.id=2 BEGIN SELECT RAISE(ABORT,'transaction interrupted'); END""")
        h.run(*REVERSE, "--overwrite", "--apply", fail=True)
        self.assertEqual(self.rows(self.original), original)
        self.assertEqual(h.invoke("telemetry.health", app="codex")["pending"], 1)
        with closing(sqlite3.connect(self.original)) as db, db:
            db.execute("DROP TRIGGER interrupted")
        h.json(*REVERSE, "--overwrite", "--apply")
        self.assertEqual(self.rows(self.original), current)
        self.assertEqual(h.invoke("telemetry.summary")["requests"], 2)
        self.assertEqual(self.sync("codex")["usage"]["records"], 0)

    def test_two_nodes_and_lost_receipt_after_queue_swap_and_uninstall(self):
        other = Host(self.root, "other", "node")
        self.addCleanup(other.stop)
        self.pair(other)
        provision(other)
        h, hub = self.node, self.hub
        self.sync()
        h.json("plugin", "disable", "sample-usage", "--apply")
        h.json("plugin", "uninstall", "sample-usage", "--apply")
        h.json(*FORWARD, "--apply")
        with closing(sqlite3.connect(self.other)) as db, db:
            db.execute("CREATE TRIGGER hold BEFORE DELETE ON outbox BEGIN SELECT RAISE(ABORT,'lost'); END")
        hub.start("--peer-listen", self.address)
        other.start()
        until(lambda: hub.online(other), "second node online")
        rejected = hub.invoke("telemetry.sync", app="sample", target=h.id, apply=True, fail=True)
        self.assertIn("offline", rejected)
        h.start()
        history = lambda: hub.invoke("telemetry.history", {"app": "sample"})["records"]
        until(history, "stored pending record after the parser was removed")
        self.assertEqual(h.invoke("telemetry.health", app="sample")["pending"], 1)
        other.invoke("telemetry.sync", {"quota": False}, app="sample", apply=True)
        until(lambda: not other.invoke("telemetry.health", app="sample")["pending"], "other node ACK")
        self.assertEqual(len(history()), 2)
        self.assertEqual(h.invoke("telemetry.health", app="sample")["pending"], 1)
        with closing(sqlite3.connect(self.other)) as db, db:
            db.execute("DROP TRIGGER hold")
        until(lambda: not h.invoke("telemetry.health", app="sample")["pending"], "replayed ACK")
        self.assertEqual(sorted(r["node"] for r in history()), sorted([h.id, other.id]))
        self.assertEqual(hub.invoke("telemetry.summary", {"app":"sample"})["input"], 34)
        successful = [e for e in h.json("audit")["entries"]
                      if e["capability"] == "telemetry.sync" and e["status"] == "ok"]
        self.assertEqual(len(successful), 1)

    def test_migrated_journal_cannot_be_rebound_to_a_stale_copy(self):
        h = self.node
        self.sync()
        h.json(*FORWARD, "--apply")
        h.json("plugin", "enable", "sync", "--apply")
        # Each command loads a new registry. Explicit and implicit selection
        # must still use the migrated journal, including for a new application.
        for app in ("sample", "extra"):
            h.run("plugin", "bind", "telemetry.health", "sync", "--app", app, "--apply", fail=True)
        h.run("plugin", "unbind", "telemetry.health", "sync-alt", "--apply", fail=True)
        self.assertFalse([i for i in h.json("plugin", "doctor")["issues"]
                          if i.get("plugin") == "sync-alt" or i.get("capability") == "telemetry.sync"])
        sessions(h, count=1)
        self.sync("codex")
        self.assertEqual(len(self.rows(self.original)["outbox"]), 1)
        self.assertEqual(len(self.rows(self.other)["outbox"]), 2)
        h.json("plugin", "disable", "sync-alt", "--apply")
        h.invoke("telemetry.health", app="sample", fail=True)
        h.invoke("telemetry.health", app="extra", fail=True)
        h.json("plugin", "enable", "sync-alt", "--apply")
        h.json("plugin", "disable", "sync", "--apply")
        h.json(*REVERSE, "--overwrite", "--apply")
        self.assertEqual(len(self.rows(self.original)["outbox"]), 2)

    def test_gateway_and_delivery_state_share_one_commit_boundary(self):
        h = self.hub
        h.json("plugin", "install", BIN.with_name("agentdrome-sync-alt"), "--trust",
               *(arg for name in GRANTS for arg in ("--allow", name)))
        provision(h)
        h.invoke("telemetry.sync", {"quota": False}, app="sample", apply=True)
        source = h.home / "data/sync"
        target = h.home / "data/sync-alt"
        # Set high water marks above the last surviving IDs to ensure a late
        # receipt can never acknowledge a newly allocated delivery.
        with closing(sqlite3.connect(source / "delivery.db")) as db, db:
            db.execute("INSERT INTO quota_backoff VALUES(?,?,?,?,?)",
                       (h.id, "sample", "quota:" + "f" * 64, 3, 1800000000))
            db.execute("INSERT INTO quarantine VALUES(?,?,?,?,?,?,?,?,?,?,?,?)",
                       (4, h.id, "sample", "usage", 1600000000, "before", "after", 3,
                        "source", None, '{"records":[{"id":"disputed"}]}', "digest"))
            db.execute("UPDATE sqlite_sequence SET seq=81 WHERE name='quarantine'")
        with closing(sqlite3.connect(source / "gateway.db")) as db, db:
            db.executescript("""
                CREATE TABLE inbox(seq INTEGER PRIMARY KEY AUTOINCREMENT,node,app,id,
                                   measurement,quoted,conflicts,UNIQUE(node,app,id));
                CREATE TABLE blocked_v2(seq INTEGER PRIMARY KEY);
                INSERT INTO inbox VALUES(13,'a','extra','gateway:13','{"at":3}','{"at":3}',1);
                INSERT INTO blocked_v2 VALUES(13);
                UPDATE sqlite_sequence SET seq=900 WHERE name='inbox';
            """)
        preview = h.json(*FORWARD)
        for table in ("quota_backoff", "quarantine", "inbox", "blocked_v2"):
            self.assertEqual(preview["source_summary"][table], 1)
        h.json(*FORWARD, "--apply", "--expect", preview["plan_sha256"])
        for file in ("delivery.db", "gateway.db"):
            self.assertEqual(self.rows(source / file), self.rows(target / file))
        self.assertEqual(h.invoke("telemetry.health", app="extra")["gateway_pending_by_node"], {"a":1})
        before = self.rows(source / "delivery.db")
        with closing(sqlite3.connect(target / "delivery.db")) as db, db:
            db.execute("UPDATE quota_backoff SET failures=4")
        with closing(sqlite3.connect(source / "gateway.db")) as db, db:
            db.execute("""CREATE TRIGGER interrupted BEFORE INSERT ON inbox
                       BEGIN SELECT RAISE(ABORT,'interrupted'); END""")
        h.run(*REVERSE, "--overwrite", "--apply", fail=True)
        self.assertEqual(self.rows(source / "delivery.db"), before)
        self.assertEqual(self.rows(source / "gateway.db"), self.rows(target / "gateway.db"))
        with closing(sqlite3.connect(source / "gateway.db")) as db, db:
            db.execute("DROP TRIGGER interrupted")
        h.json(*REVERSE, "--overwrite", "--apply")
        self.assertEqual(self.rows(source / "delivery.db"), self.rows(target / "delivery.db"))


if __name__ == "__main__":
    unittest.main()
