"""Local backup/recovery with simulated source and replacement hosts only."""
from contextlib import closing
import hashlib
import json
from pathlib import Path
import shutil
import sqlite3
import tempfile
import unittest

from support import EXAMPLES, ROOT, Host


def history(host):
    return host.invoke("telemetry.export")["rows"]


def sample(host):
    host.json("plugin", "install", EXAMPLES / "sample-usage/plugin.py", "--trust")
    host.json("plugin", "enable", "sample-usage", "--apply")
    host.invoke("pricing.save", {"model": "fixture-model", "input": "1", "output": "2",
                                 "cache_read": "0.5"}, apply=True)
    host.invoke("telemetry.sync", {"quota": False}, app="sample", apply=True)


class LedgerBackup(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name)
        self.source = Host(self.root, "source", "hub")
        self.target = Host(self.root, "target", "hub")
        self.name = {"name": "before-migration_1"}
        self.fixture(self.source, """
            INSERT INTO usage_events SELECT node_id,'covered',app_type,provider_id,model,
              input_tokens,output_tokens,cache_read_tokens,cache_creation_tokens,input_token_semantics,
              total_cost_usd,8,data_source,service_tier,service_tier_source,reasoning_effort,
              status_code,first_token_ms,error_message FROM usage_events;
        """)
        sample(self.source)

    def fixture(self, host, extra):
        source = host.root / "v3.db"
        with closing(sqlite3.connect(source)) as db:
            db.executescript((ROOT / "plugins/telemetry/src/tests/v3.sql").read_text() + extra)
        host.invoke("telemetry.import", {"sources": [{"path": str(source)}]}, apply=True)

    @staticmethod
    def directory(host):
        return host.home / "data/telemetry/backups"

    def copy_to_replacement(self):
        self.assertEqual(self.target.invoke("telemetry.backups")["items"], [])
        folder = self.directory(self.target)
        folder.mkdir(mode=0o700)
        filename = self.name["name"] + ".jsonl"
        path = folder / filename
        shutil.copy2(self.directory(self.source) / filename, path)
        return path

    def backup(self):
        self.assertEqual(self.source.invoke("telemetry.backups")["items"], [])
        review = self.source.invoke("telemetry.backup", self.name)
        self.assertFalse(review["verified"])
        self.assertFalse(self.directory(self.source).exists())
        self.assertEqual(review["records"], 5)
        self.assertEqual(review["counts"]["days"], 1)
        self.assertEqual(review["counts"]["details"], 3)
        self.assertEqual(review["counts"]["observations"], 1)
        self.assertEqual(review["counts"]["v2"], 1)
        self.assertNotIn("fixture-model", json.dumps(review))
        out = self.source.invoke("telemetry.backup", self.name, apply=True)
        self.assertTrue(out["verified"])
        self.assertEqual(out["receipt"], review["receipt"])
        self.source.invoke("telemetry.backup", self.name, apply=True, fail=True)
        path = self.copy_to_replacement()
        self.assertEqual(path.stat().st_mode & 0o777, 0o600)
        raw = path.read_bytes()
        self.assertNotIn(b"NOT_FOR_EXPORT", raw)
        self.assertEqual(hashlib.sha256(b"".join(raw.splitlines(keepends=True)[:-1])).hexdigest(),
                         out["sha256"])
        return path

    def test_merge_preserves_local_writes_hidden_rows_and_original_charges(self):
        path = self.backup()
        raw = path.read_bytes()
        sample(self.target)
        before = history(self.target)
        self.assertEqual(len(before), 1)
        expected = before + history(self.source)
        review = self.target.invoke("telemetry.recover", self.name)
        self.assertTrue(review["safe"])
        self.assertEqual(review["source_node"], self.source.id)
        self.assertEqual(review["inserted"], 5)
        self.assertEqual(history(self.target), before)
        saved = self.target.invoke("telemetry.recover", self.name, apply=True)
        self.assertTrue(saved["verified"])
        self.assertEqual(saved["merged_sha256"], review["merged_sha256"])
        self.assertCountEqual(history(self.target), expected)
        self.assertEqual(len(self.target.invoke("telemetry.exclusions")["items"]), 1)
        self.assertEqual(self.target.invoke("telemetry.quota")["observations"][0]["id"], "o1")
        self.assertEqual(self.target.invoke("telemetry.summary")["requests"], 7)
        replay = self.target.invoke("telemetry.recover", self.name, apply=True)
        self.assertEqual((replay["inserted"], replay["duplicates"]), (0, 5))
        self.assertCountEqual(history(self.target), expected)
        self.assertEqual(path.read_bytes(), raw)
        self.assertNotIn("fixture-model", json.dumps(self.target.json("audit")))

    def test_conflicts_cancel_the_whole_import_and_file_damage_is_rejected(self):
        path = self.backup()
        self.fixture(self.target, """
            UPDATE usage_events SET total_cost_usd='9.1';
            UPDATE quota_metrics SET utilization_percent=70.0;
            DELETE FROM usage_daily_snapshots;
        """)
        prior = history(self.target)
        review = self.target.invoke("telemetry.recover", self.name)
        self.assertFalse(review["safe"])
        self.assertEqual((review["conflicts"], review["inserted"]), (2, 3))
        self.target.invoke("telemetry.recover", self.name, apply=True, fail=True)
        self.assertEqual(history(self.target), prior)
        path.write_bytes(path.read_bytes()[:-4])
        self.target.invoke("telemetry.recover", self.name, apply=True, fail=True)
        self.assertEqual(history(self.target), prior)

    def test_import_verifies_every_adopted_record_including_hidden_and_quota(self):
        h = self.target
        h.invoke("telemetry.sync", {"quota": False}, app="codex", apply=True)
        inputs = {"sources": [{"path": str(self.source.root / "v3.db")}], "limit": 1}
        with closing(sqlite3.connect(h.home / "data/telemetry/ledger.db")) as db:
            for mutation in (
                "UPDATE entries SET body=json_set(body,'$.metric.quota.metrics[0].percent',88.0) "
                "WHERE kind='quota'",
                "UPDATE entries SET body=json_set(body,'$.metric.usage.cost_usd','9') WHERE id='covered'",
            ):
                db.executescript(f"""CREATE TRIGGER changed AFTER INSERT ON entries WHEN NEW.kind='quota'
                                 BEGIN {mutation}; END;""")
                message = h.invoke("telemetry.import", inputs, apply=True, fail=True)
                self.assertIn("readback", message)
                self.assertNotIn("covered", message)
                self.assertEqual(history(h), [])
                db.executescript("DROP TRIGGER changed;")
        accepted = h.invoke("telemetry.import", inputs, apply=True)
        self.assertEqual((accepted["inserted"], accepted["verified"]), (4, 4))
        repeat = h.invoke("telemetry.import", inputs, apply=True)
        self.assertEqual((repeat["duplicates"], repeat["verified"]), (4, 4))
        self.assertEqual(h.invoke("telemetry.quota")["observations"][0]["metrics"][0]["percent"], 35)

    def test_list_is_paged_and_ignores_links_unrelated_or_public_files(self):
        path = self.backup()
        for name in ["../day", ".", "one.jsonl", "dir/two", "a" * 65]:
            self.target.invoke("telemetry.backup", {"name": name}, fail=True)
        path.with_name("link.jsonl").symlink_to(path)
        path.with_name("notes.jsonl").mkdir()
        path.with_name("unrelated").write_bytes(b"unrelated")
        path.with_name("public.jsonl").write_bytes(b"unverified")
        path.with_name("public.jsonl").chmod(0o644)
        self.target.invoke("telemetry.recover", {"name": "link"}, fail=True)
        self.target.invoke("telemetry.backup", {"name": "after"}, apply=True)
        one = self.target.invoke("telemetry.backups", {"limit": 1})
        two = self.target.invoke("telemetry.backups", {"limit": 1, "offset": 1})
        self.assertTrue(one["has_more"])
        self.assertFalse(two["has_more"])
        rows = one["items"] + two["items"]
        self.assertCountEqual([r["name"] for r in rows], [self.name["name"], "after"])
        self.assertTrue(all(set(r) == {"name", "bytes", "modified_at"} for r in rows))


if __name__ == "__main__":
    unittest.main()
