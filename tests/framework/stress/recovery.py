"""Offline recovery across Linux releases, using only disposable homes.

Use complete release directories with the plugins next to each executable.
Set AGENTDROME_OLD_HOST to the original host. Optionally repeat --old-bin
for additional releases. No services are started and no endpoint is dialed.

AGENTDROME_OLD_HOST=/releases/0.1.1/agentdrome python3 -B \
    tests/framework/stress/recovery.py --bin /new/agentdrome \
    --old-bin /releases/0.1.0/agentdrome -v
"""
import argparse
from contextlib import closing
from copy import copy
import os
from pathlib import Path
import sqlite3
import sys
import tempfile
import unittest
from unittest.mock import patch

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from node_recovery import digest_tree, private
from support import BIN, Host


OLD_HOSTS = [os.environ["AGENTDROME_OLD_HOST"]] if os.getenv("AGENTDROME_OLD_HOST") else []


def reopen(source, home, binary):
    # Host.__init__ would run init and rewrite the freshly restored identity.
    reader = copy(source)
    reader.home = home
    reader.env = dict(source.env, AGENTDROME_HOME=str(home))
    reader.command = [str(binary), "--home", str(home), "--json"]
    return reader


@unittest.skipUnless(sys.platform.startswith("linux"), "Linux recovery CLI")
class ColdRecovery(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        if not OLD_HOSTS:
            raise unittest.SkipTest("set AGENTDROME_OLD_HOST to an original release")
        cls.releases = list(dict.fromkeys(Path(p).resolve(strict=True) for p in OLD_HOSTS))

    def apply(self, host, *args):
        preview = host.json("recovery", *args)
        self.assertEqual(preview["status"], "preview")
        plan = preview["result"]
        applied = host.json("recovery", *args, "--apply", "--expect", plan["plan_sha256"])
        self.assertEqual(applied["status"], "ok")
        result = applied["result"]
        self.assertTrue(result["verified"])
        self.assertFalse(result["started"])
        self.assertEqual(result["snapshot"], plan["snapshot"])
        return result

    def exercise(self, root, old, role):
        self.assertFalse(old.samefile(BIN), "the old and current host must differ")
        with patch("support.BIN", old):
            hub = Host(root, "hub", "hub")
            node = Host(root, "node", "node")
        hub.pair(node)
        node.pair(hub, "wss://127.0.0.1:14231")
        source = hub if role == "hub" else node
        account = source.invoke("account.save", {
            "name": "synthetic", "app": "codex", "kind": "api_key",
            "custody": "local", "api_key": "offline-fixture-no-upstream",
        }, apply=True)["id"]
        with closing(sqlite3.connect(source.home / "host.sqlite3")) as db:
            db.execute("INSERT OR REPLACE INTO kv VALUES('console.devices.v1',?)",
                       ('[{"synthetic":"obsolete"}]',))
            db.commit()
        private(source.home / "endpoint.json", b"obsolete-fixture")
        before = digest_tree(source.home)
        source.command[0] = str(BIN)
        archive = root / "cold.ad"
        key = root / "offline.key"
        saved = self.apply(source, "backup", archive, "--key-file", key, "--create-key")
        verified = source.json("recovery", "verify", archive, "--key-file", key)["result"]
        self.assertTrue(verified["verified"])
        self.assertEqual(verified["snapshot"], saved["snapshot"])
        self.assertEqual(digest_tree(source.home), before)
        # Simulate the missing original disk. Neither reader can fall back
        # to the original state, and each opens a fresh copy independently.
        sealed = root / "sealed"
        source.home.rename(sealed)
        for label, binary in (("original", old), ("current", BIN)):
            with self.subTest(reader=label):
                target = root / label
                result = self.apply(source, "restore", archive, "--key-file", key, "--to", target)
                self.assertFalse(result["lock_home_present"])
                self.assertEqual(result["snapshot"], saved["snapshot"])
                identity = result["restored_node"]
                self.assertEqual((identity["id"], identity["role"], identity["paired_count"]),
                                 (source.id, role, 1))
                self.assertFalse((target / "endpoint.json").exists())
                self.assertEqual((target / "host.lock").read_bytes(), b"")
                self.assertEqual(target.stat().st_mode & 0o777, 0o700)
                self.assertTrue(all(p.stat().st_mode & 0o077 == 0 for p in target.rglob("*")))
                for path in ["tls-identity.json", "data/accounts/vault.key"]:
                    self.assertTrue((target / path).read_bytes() == (sealed / path).read_bytes(), path)
                with closing(sqlite3.connect(target / "host.sqlite3")) as db:
                    self.assertIsNone(db.execute("SELECT 1 FROM kv WHERE k='console.devices.v1'").fetchone())
                reader = reopen(source, target, binary)
                pairs = reader.json("pair", "list")
                self.assertCountEqual([p["id"] for p in pairs], [hub.id, node.id])
                self.assertEqual(next(p["role"] for p in pairs if p["id"] == source.id), role)
                accounts = reader.invoke("account.list")["accounts"]
                self.assertEqual([a["id"] for a in accounts], [account])
                self.assertFalse(source.home.exists())
                self.assertEqual(digest_tree(sealed), before)

    def test_hub_and_node_open_in_both_releases(self):
        for old in self.releases:
            for role in ("hub", "node"):
                with self.subTest(old=str(old), role=role), tempfile.TemporaryDirectory() as tmp:
                    self.exercise(Path(tmp), old, role)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(add_help=False, allow_abbrev=False)
    parser.add_argument("--old-bin", action="append", default=[])
    options, remaining = parser.parse_known_args()
    OLD_HOSTS.extend(options.old_bin)
    unittest.main(argv=[sys.argv[0], *remaining])
