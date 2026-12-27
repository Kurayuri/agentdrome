"""CLI import regression tests. All snapshots and hosts are disposable fixtures."""

from contextlib import closing
import json
from pathlib import Path
import sqlite3
import tempfile
import unittest
import uuid

from support import Host


CAP = "migration.accounts"
CANARY = "synthetic-not-for-import"


def snapshot(path, schema):
    with closing(sqlite3.connect(path)) as db:
        db.executescript(schema)


def auth_hub(path):
    snapshot(path, f"""
        CREATE TABLE accounts (
            id TEXT PRIMARY KEY, provider TEXT, label TEXT, enabled INTEGER,
            email TEXT DEFAULT '{CANARY}', credentials_enc TEXT DEFAULT '{CANARY}'
        );
        INSERT INTO accounts(id,provider,label,enabled) VALUES
            ('original-a','codex','Development',1),
            ('original-b','agy','',1),
            ('original-c','agy','{CANARY}@example.invalid',1),
            ('original-d','codex','{CANARY}',0);
        CREATE TABLE devices (name TEXT);
        INSERT INTO devices VALUES ('{CANARY}');
    """)


def cockpit(path, version):
    state = json.dumps({"source": 2, "complete": True, "version": version})
    snapshot(path, f"""
        CREATE TABLE account_index_state(singleton INTEGER PRIMARY KEY,state TEXT);
        INSERT INTO account_index_state VALUES (1,'{state}');
        CREATE TABLE summaries(
            source INTEGER,position INTEGER,account_id TEXT,name TEXT,
            email TEXT DEFAULT '{CANARY}',payload TEXT DEFAULT '{CANARY}'
        );
        INSERT INTO summaries(source,position,account_id,name) VALUES
            (1,0,'obsolete','{CANARY}'),(2,0,'original-a','Team');
    """)


class IdentityImport(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.host = Host(self.root, "local", "standalone")

    def accounts(self):
        return self.host.invoke("account.list")["accounts"]

    def assert_public(self, value):
        encoded = json.dumps(value)
        self.assertNotIn(CANARY, encoded)
        self.assertNotIn("original-", encoded)
        self.assertNotIn("credentials_enc", encoded)

    def test_preview_local_placeholders_and_retired_ids(self):
        path = self.root / "directory ?#.sqlite"
        auth_hub(path)
        data = {"path": str(path)}
        dry = self.host.invoke(CAP, data, apply=True)
        self.assertEqual((dry["matched"], dry["skipped"], dry["inserted"]), (3, 1, 0))
        self.assert_public(dry)
        data["dry_run"] = False
        preview = self.host.invoke(CAP, data)
        self.assertEqual(preview["status"], "preview")
        self.assertEqual(self.accounts(), [])
        self.assert_public(preview)
        # Only the public projection contributes to the snapshot revision.
        snapshot(path, "UPDATE accounts SET credentials_enc='another-fixture';")
        self.assertEqual(self.host.invoke(CAP, data), preview)
        unmodified = path.read_bytes()
        applied = self.host.invoke(CAP, data, apply=True)
        self.assertEqual((applied["inserted"], applied["rebind_required"]), (3, 3))
        self.assertEqual(unmodified, path.read_bytes())
        self.assert_public(applied)
        saved = self.accounts()
        self.assert_public(saved)
        self.assertEqual(len(saved), 3)
        self.assertEqual({row["app"] for row in saved}, {"codex", "agy"})
        for row in saved:
            self.assertEqual(uuid.UUID(row["id"]).version, 8)
            self.assertEqual((row["custody"], row["kind"], row["status"], row["nodes"]),
                             ("local", "native", "login_required", []))
        self.assertEqual(self.host.invoke("provider.list")["providers"], [])
        codex = next(row for row in saved if row["app"] == "codex")
        self.assertEqual(codex["name"], "Development")
        for agy in (row for row in saved if row["app"] == "agy"):
            self.assertEqual(agy["name"], "Antigravity · " + agy["id"][:8])
        repeat = self.host.invoke(CAP, data, apply=True)
        self.assertEqual((repeat["inserted"], repeat["duplicates"]), (0, 3))
        self.host.invoke("account.remove", {"id": codex["id"]}, apply=True)
        snapshot(path, "UPDATE accounts SET label='Changed';")
        again = self.host.invoke(CAP, data, apply=True)
        self.assertEqual((again["inserted"], again["duplicates"]), (0, 3))
        self.assertEqual(self.accounts(), [row for row in saved if row != codex])
        self.assertIn(codex["id"], self.host.invoke("account.list")["retired"])
        self.assert_public(self.host.json("audit"))

    def test_filter_active_snapshot_and_missing_label(self):
        path = self.root / "minimal.db"
        snapshot(path, """
            CREATE TABLE accounts(id TEXT, provider TEXT, enabled INTEGER);
            INSERT INTO accounts VALUES ('x','codex',1),('y','agy',1);
        """)
        data = {"path": str(path), "source": "auth-hub", "app": "agy", "dry_run": False}
        sidecar = Path(str(path) + "-wal")
        sidecar.write_bytes(b"fixture")
        self.host.invoke(CAP, data, apply=True, fail=True)
        sidecar.unlink()
        self.host.invoke(CAP, data, app="codex", fail=True)
        self.assertEqual(self.accounts(), [])
        result = self.host.invoke(CAP, data, apply=True)
        self.assertEqual(result["inserted"], 1)
        self.assertEqual(self.accounts()[0]["app"], "agy")
        self.host.invoke("account.import", {"accounts": []}, apply=True, fail=True)

    def test_cockpit_active_summary_and_legacy_ids(self):
        for app, version in [("codex", "1.0"), ("agy", "2.0")]:
            path = self.root / f"{app}.sqlite"
            cockpit(path, version)
            data = {"source": "cockpit-tools", "path": str(path), "dry_run": False}
            self.host.invoke(CAP, data, fail=True)
            self.host.invoke(CAP, data, app="agy" if app == "codex" else "codex", fail=True)
            data["app"] = app
            result = self.host.invoke(CAP, data, apply=True)
            self.assert_public(result)
            self.assertEqual(result["inserted"], 1)
            self.assertEqual(len(result["items"]), 1)
            entry = result["items"][0]
            if app == "agy":
                self.assertEqual(entry["name"], "Team")
            else:
                self.assertEqual(entry["name"], "Codex · " + entry["id"][:8])
            legacy = self.root / "legacy.json"
            row = {"id": "original-a", "email": CANARY, "created_at": 1, "last_used": 2}
            legacy.write_text(json.dumps({"version": version, "accounts": [row]}))
            repeat = self.host.invoke(CAP, {**data, "path": str(legacy)}, apply=True)
            self.assert_public(repeat)
            self.assertEqual(repeat["duplicates"], 1)
            self.assertEqual(repeat["items"][0]["id"], entry["id"])
            snapshot(path, """UPDATE account_index_state SET state=json_set(state,'$.complete',0);""")
            self.host.invoke(CAP, data, apply=True, fail=True)
        # Auth Hub and both Cockpit apps share a source ID, not a destination ID.
        hub = self.root / "hub.sqlite"
        auth_hub(hub)
        self.host.invoke(CAP, {"path": str(hub), "app": "codex", "dry_run": False}, apply=True)
        self.assertEqual(len({row["id"] for row in self.accounts()}), 3)

    def test_rejects_detail_files_and_view_inputs(self):
        path = self.root / "not-an-index.json"
        row = {"id": CANARY, "created_at": 1, "last_used": 1, "unexpected_detail": CANARY}
        path.write_text(json.dumps({"version": "1.0", "accounts": [row]}))
        error = self.host.invoke(CAP, {
            "path": str(path), "app": "codex", "dry_run": False, "source": "cockpit-tools"
        }, apply=True, fail=True)
        self.assert_public(error)
        path = self.root / "view.db"
        snapshot(path, "CREATE VIEW accounts AS SELECT 'x' AS id, 'codex' AS provider, 1 AS enabled;")
        self.host.invoke(CAP, {"path": str(path), "dry_run": False}, apply=True, fail=True)
        self.assertEqual(self.accounts(), [])


if __name__ == "__main__":
    unittest.main()
