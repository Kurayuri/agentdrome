#!/usr/bin/env python3
"""Local provider group transfer. No model, network, or real account is involved."""
import json
import sqlite3
import tempfile
import unittest

from support import BIN, Host


ALT = "providers-alt"
ALLOW = ("--allow","account.import","--allow","account.resolve")
FORWARD = ("plugin","replace","providers",ALT,"--group","providers")
BACK = ("plugin","replace",ALT,"providers","--group","providers")
CANARY = "never-export-this-synthetic-secret-34182"


class ProviderTransfer(unittest.TestCase):
    def setUp(self):
        root = tempfile.TemporaryDirectory()
        self.addCleanup(root.cleanup)
        self.host = Host(root.name, "catalog", "standalone")
        self.account = self.host.invoke("account.save", {"app":"codex","name":"Owner",
            "kind":"api_key","custody":"local","api_key":CANARY}, apply=True)
        self.data = self.host.home / "data"
        self.old = self.data / "providers/providers.sqlite3"
        self.new = self.data / ALT / "providers.sqlite3"

    def install(self,*permissions):
        self.host.json("plugin","install",BIN.with_name("agentdrome-"+ALT),"--trust",*permissions)

    def save(self,name,**kwargs):
        return self.host.invoke("provider.save",{"name":name,"model":"fixture","app":"codex",
            "protocol":"responses","base_url":"https://example.invalid/v1",
            "balance_method":"credit_grants","account_id":self.account["id"],**kwargs},apply=True)

    def test_each_missing_permission_prevents_writes(self):
        h = self.host
        original = self.save("Main")
        source = self.old.read_bytes()
        self.install("--allow","account.import")
        for missing in ("account.resolve","account.import"):
            if missing=="account.import":
                h.json("plugin","authorize",ALT,"--allow","account.resolve","--apply")
            plan = h.json(*FORWARD)
            self.assertEqual(plan["missing_grants"],[missing])
            h.run(*FORWARD,"--apply","--expect",plan["plan_sha256"],fail=True)
            self.assertFalse(self.new.exists())
            self.assertEqual(self.old.read_bytes(),source)
            self.assertEqual(h.invoke("provider.get",{"id":original["id"]}),original)
        h.invoke("provider.snapshot",fail=True)
        h.invoke("provider.restore",{"page":{}},apply=True,fail=True)

    def test_history_tombstones_and_account_references_survive_reverse_cutover(self):
        h = self.host
        original = self.save("original")
        edited = self.save("updated",id=original["id"],model="changed")
        removed_account = h.invoke("account.save",{"name":"Retired account","app":"codex",
            "kind":"native","custody":"local"},apply=True)
        removed = h.invoke("provider.save",{"name":"removed","protocol":"native",
            "account_id":removed_account["id"],"model":"retired","app":"codex"},apply=True)
        h.invoke("provider.remove",{"id":removed["id"]},apply=True)
        h.invoke("account.remove",{"id":removed_account["id"]},apply=True)
        before = h.invoke("provider.list")
        history = h.invoke("provider.history")
        accounts = h.invoke("account.list")
        self.install(*ALLOW)
        plan = h.json(*FORWARD)
        self.assertEqual(plan["source_summary"],{"providers":1,"assigned":0,"history":2,
                         "retired":1,"account_refs":1})
        self.assertNotIn(self.account["id"],json.dumps(plan))
        self.assertNotIn(CANARY,json.dumps(plan))
        h.json(*FORWARD,"--apply","--expect",plan["plan_sha256"])
        self.assertEqual(h.invoke("provider.list"),before)
        self.assertEqual(h.invoke("provider.history"),history)
        self.assertEqual(h.invoke("provider.get",{"id":edited["id"]}),edited)
        # Existing active references block removal, even after owner change.
        h.invoke("account.remove",{"id":self.account["id"]},apply=True,fail=True)
        h.invoke("provider.revert",{"id":removed["id"],"revision":1},apply=True,fail=True)
        source = self.old.read_bytes()
        restored = h.invoke("provider.revert",{"id":edited["id"],"revision":1},apply=True)
        self.assertEqual(restored,{**original,"revision":3})
        added=self.save("after",balance_method="deepseek")
        after = h.invoke("provider.list")
        changes = h.invoke("provider.history")
        self.assertEqual(self.old.read_bytes(),source)
        back = h.json(*BACK)
        self.assertTrue(back["overwrite_required"])
        self.assertEqual(back["source_summary"]["history"],3)
        h.run(*BACK,"--apply",fail=True)
        h.json(*BACK,"--apply","--overwrite","--expect",back["plan_sha256"])
        self.assertEqual(h.invoke("provider.list"),after)
        self.assertEqual(h.invoke("provider.history"),changes)
        self.assertEqual(h.invoke("provider.get",{"id":added["id"]}),added)
        self.assertEqual(h.invoke("account.list"),accounts)
        destination = self.new.read_bytes()
        self.save("latest",id=added["id"])
        self.assertEqual(destination,self.new.read_bytes())
        for root in ("providers",ALT):
            for artifact in (self.data/root).rglob("*"):
                if artifact.is_file():
                    self.assertNotIn(CANARY.encode(),artifact.read_bytes())

    def test_interrupted_sql_transaction_keeps_both_directories(self):
        h=self.host
        initial=self.save("one")
        self.save("two",id=initial["id"])
        self.install(*ALLOW)
        self.new.parent.mkdir(mode=0o700,parents=True,exist_ok=True)
        db=sqlite3.connect(self.new)
        try:
            db.executescript("""
                CREATE TABLE providers(id TEXT PRIMARY KEY,data TEXT NOT NULL,assigned INTEGER NOT NULL);
                CREATE TABLE retired(id TEXT PRIMARY KEY);
                CREATE TABLE history(id TEXT NOT NULL,revision INTEGER NOT NULL,saved_at INTEGER NOT NULL,
                    reason TEXT NOT NULL,data TEXT NOT NULL,PRIMARY KEY(id,revision));
                CREATE TRIGGER interrupt BEFORE INSERT ON history
                    BEGIN SELECT RAISE(ABORT,'synthetic interruption'); END;
            """)
        finally:
            db.close()
        h.run(*FORWARD,"--apply",fail=True)
        db=sqlite3.connect(self.new)
        try:
            self.assertEqual(db.execute("SELECT COUNT(*) FROM providers").fetchone()[0],0)
            db.execute("DROP TRIGGER interrupt")
            db.commit()
        finally:
            db.close()
        edited=self.save("three",id=initial["id"])
        self.assertEqual(edited["revision"],3)
        h.json(*FORWARD,"--apply")
        self.assertEqual(h.invoke("provider.get",{"id":initial["id"]}),edited)
        self.assertEqual(len(h.invoke("provider.history")["backups"]),2)


if __name__ == "__main__":
    unittest.main()
