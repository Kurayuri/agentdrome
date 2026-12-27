#!/usr/bin/env python3
"""Linux-only encrypted cold backups. Every node, credential and WAL is synthetic."""
from contextlib import closing
import base64
import hashlib
import json
import os
from pathlib import Path
import shutil
import sqlite3
import sys
import tempfile
import unittest

from support import EXAMPLES, Host


def private(path, data):
    path.write_bytes(data)
    path.chmod(0o600)


def digest_tree(home):
    return {p.relative_to(home): hashlib.sha256(p.read_bytes()).hexdigest()
            for p in home.rglob("*") if p.is_file()}


def cold_wal(path, scratch, sql):
    """Copy a closed-to-writers snapshot with committed rows still in WAL."""
    if path.exists():
        shutil.copyfile(path, scratch)
    with closing(sqlite3.connect(scratch)) as db:
        db.execute("PRAGMA journal_mode=WAL")
        db.execute("PRAGMA wal_autocheckpoint=0")
        db.executescript(sql)
        db.commit()
        for suffix in ("", "-wal", "-shm"):
            private(Path(str(path) + suffix), Path(str(scratch) + suffix).read_bytes())


@unittest.skipUnless(sys.platform.startswith("linux"), "Linux recovery CLI")
class NodeRecovery(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name)
        self.host = Host(self.root, "local", "standalone")
        self.addCleanup(self.host.stop)
        self.home = self.host.home
        self.key = self.root / "offline.key"
        self.archive = self.root / "cold.ad"
        self.target = self.root / "recovered"
        self.backup = ("recovery", "backup", self.archive, "--key-file", self.key, "--create-key")
        self.verify = ("recovery", "verify", self.archive, "--key-file", self.key)
        self.restore = ("recovery", "restore", self.archive, "--key-file", self.key, "--to", self.target)

    def preview(self, args):
        preview = self.host.json(*args)
        self.assertEqual(preview["status"], "preview")
        self.assertRegex(preview["result"]["plan_sha256"], "^[a-f0-9]{64}$")
        return preview["result"]

    def apply(self, args, preview):
        data = self.host.json(*args, "--apply", "--expect", preview["plan_sha256"])
        self.assertEqual(data["status"], "ok")
        result = data["result"]
        self.assertEqual(result["snapshot"], preview["snapshot"])
        self.assertTrue(result["verified"])
        self.assertFalse(result["started"])
        return result

    def backup_now(self):
        preview = self.preview(self.backup)
        self.assertFalse(self.key.exists() or self.archive.exists())
        self.assertFalse(preview["verified"])
        return self.apply(self.backup, preview)

    def reject(self, *args):
        return self.host.run(*args, fail=True)

    def test_restore_rejects_unreadable_host_state_before_publication(self):
        for i, (table, label, value) in enumerate([
            ("kv", "registry", '{"installed":{}}'),
            ("kv", "registry", '{"installed":{},"disabled":[],"bindings":[],"grants":[]}'),
            ("running", "intent", '{}'),
            ("audit", 1, '{}'),
        ]):
            with self.subTest(table=table, case=i):
                h = Host(self.root, f"broken-{i}", "standalone")
                with closing(sqlite3.connect(h.home / "host.sqlite3")) as db:
                    db.execute(f"INSERT OR REPLACE INTO {table} VALUES(?,?)", (label, value))
                    db.commit()
                archive = h.root / "backup.ad"
                target = h.root / "copy"
                key = h.root / "key"
                backup = ("recovery", "backup", archive, "--key-file", key, "--create-key")
                plan = h.json(*backup)["result"]
                h.json(*backup, "--apply", "--expect", plan["plan_sha256"])
                restore = ("recovery", "restore", archive, "--key-file", key, "--to", target)
                approval = h.json(*restore)["result"]["plan_sha256"]
                h.run(*restore, "--apply", "--expect", approval, fail=True)
                self.assertFalse(target.exists())
                self.assertFalse(list(h.root.glob(".agentdrome-recovery-*")))

    def test_pairing_grants_vault_wals_and_expired_runtime_state(self):
        h = self.host
        h.json("init", "--role", "hub")
        node = Host(self.root, "worker", "node")
        h.pair(node)
        vault = self.root / "external.key"
        private(vault, os.urandom(32))
        h.env["AGENTDROME_VAULT_KEY_FILE"] = str(vault)
        h.invoke("account.save", {"name": "synthetic", "app": "codex", "kind": "api_key",
            "custody": "local", "api_key": "offline-fixture-no-upstream"}, apply=True)
        # Any manifest discovery, even before a plugin call, would change this marker.
        marker = self.root / "discovered"
        probe = self.root / "quota-fixture"
        code = (EXAMPLES / "sample-quota/plugin.py").read_text()
        code = code.replace("import json", f"open({str(marker)!r},'ab').write(b'1')\nimport json")
        code = code.replace('"protocol": 1,', '"protocol": 1, "requires": ["provider.references"],')
        probe.write_text(code)
        h.json("plugin", "install", probe, "--trust")
        h.json("plugin", "enable", "sample-quota", "--apply")
        h.json("plugin", "authorize", "sample-quota", "--allow", "provider.references", "--apply")
        h.json("plugin", "bind", "quota.collect", "sample-quota", "--app", "codex",
               "--instance", "default", "--apply")
        before = marker.read_bytes()
        self.assertTrue(before)
        plugin = self.home / "data/sample-quota"
        plugin.mkdir(exist_ok=True)
        (plugin / "empty").mkdir()
        private(plugin / "custom.db-shm", b"ordinary file")
        private(plugin / "fixture.lock", b"not a runtime lock")
        private(plugin / "sample.bin", b"private fixture block" * 60000)
        cold_wal(plugin / "journal.db", self.root / "p.db",
                 "CREATE TABLE events(body TEXT); INSERT INTO events VALUES ('plugin row');")
        cold_wal(self.home / "host.sqlite3", self.root / "h.db", """
            INSERT OR REPLACE INTO kv VALUES('console.devices.v1','[{"synthetic":"obsolete"}]');
            INSERT OR REPLACE INTO kv VALUES('console.identity.v1','{"synthetic":"revoked"}');
            INSERT OR REPLACE INTO kv VALUES('console.bootstrap.v1','{"synthetic":"expired"}');
            INSERT OR REPLACE INTO kv VALUES('management.delegation.v1','{"revision":2,"scopes":["collection.write"]}');
            INSERT OR REPLACE INTO kv VALUES('management.instances.v1','{"fixture":"orphan"}');
            INSERT OR REPLACE INTO kv VALUES('management.login.v1.node.operator.codex','{"grant":2}');
            INSERT OR REPLACE INTO kv VALUES('from-wal','"committed"');
        """)
        private(self.home / "endpoint.json", b"old-endpoint-access-token")
        private(self.home / "bootstrap.txt", b"expired-bootstrap")
        private(self.home / "host.lock", b"old lock metadata")
        private(self.home / "rollouts.json", b'{"synthetic":"rollout"}')
        private(self.home / ".recovery-receipt", b"obsolete recovery receipt")
        (self.home / "data/pricing").mkdir(exist_ok=True)
        private(self.home / "data/pricing/rates.lock", b"old pricing lock")
        original = digest_tree(self.home)

        saved = self.backup_now()
        self.assertTrue(saved["external_vault_key_configured"])
        self.assertGreaterEqual(saved["snapshot"]["wal_files"], 2)
        self.assertEqual(saved["snapshot"]["installed_files"], 1)
        self.assertNotEqual(saved["snapshot"]["cold_sha256"], saved["snapshot"]["sha256"])
        self.assertEqual(len(self.key.read_bytes()), 32)
        for path in (self.key, self.archive):
            self.assertEqual(path.stat().st_mode & 0o777, 0o600)
        verified = h.json(*self.verify)["result"]
        self.assertEqual(verified["snapshot"], saved["snapshot"])
        restore = self.preview(self.restore)
        self.assertFalse(self.target.exists())
        result = self.apply(self.restore, restore)
        self.assertEqual(result["restored_node"]["paired_count"], 1)
        self.assertEqual(result["disabled_probe_plans"], 0)
        self.assertNotEqual(result["restored_sha256"], result["snapshot"]["cold_sha256"])
        self.assertEqual(marker.read_bytes(), before)
        self.assertEqual(digest_tree(self.home), original)
        copy = self.target
        self.assertEqual(copy.stat().st_mode & 0o777, 0o700)
        for p in copy.rglob("*"):
            self.assertEqual(p.stat().st_mode & 0o077, 0)
        self.assertEqual((copy / "host.lock").read_bytes(), b"")
        self.assertTrue((copy / "data/sample-quota/empty").is_dir())
        self.assertFalse((copy / "endpoint.json").exists())
        self.assertFalse((copy / "bootstrap.txt").exists())
        with closing(sqlite3.connect(copy / "host.sqlite3")) as recovered:
            self.assertEqual(recovered.execute("SELECT k FROM kv WHERE k LIKE 'console.%' OR k IN ('management.delegation.v1','management.instances.v1') OR k GLOB 'management.login.v1.*'").fetchall(), [])
        self.assertFalse((copy / "data/pricing/rates.lock").exists())
        self.assertFalse((copy / "data/accounts/vault.key").exists())
        self.assertFalse((copy / "data/sample-quota/journal.db-shm").exists())
        restored = digest_tree(copy)
        for name, expected in original.items():
            if name.as_posix() in ("host.lock", "endpoint.json", "bootstrap.txt", ".recovery-receipt",
                                    "data/pricing/rates.lock", "data/sample-quota/journal.db-shm"):
                continue
            if not name.as_posix().startswith("host.sqlite3"):
                self.assertEqual(restored[name], expected)
        installed = copy / "installed" / hashlib.sha256(probe.read_bytes()).hexdigest()
        self.assertEqual(installed.stat().st_mode & 0o777, 0o700)
        self.assertNotIn(hashlib.sha256(vault.read_bytes()).hexdigest(), restored.values())
        payload = self.archive.read_bytes() + json.dumps([saved, verified, result]).encode()
        for value in [self.key.read_bytes(), vault.read_bytes(), b"old-endpoint-access-token",
                      b"offline-fixture-no-upstream", b"private fixture block", b"tls-identity.json",
                      json.loads((self.home / "tls-identity.json").read_text())["private_key"].encode()]:
            self.assertFalse(value in payload)
        with closing(sqlite3.connect(copy / "host.sqlite3")) as db:
            kv = dict(db.execute("SELECT k,v FROM kv"))
            self.assertNotIn("console.devices.v1", kv)
            self.assertEqual(json.loads(kv["identity"])["id"], h.id)
            self.assertEqual(json.loads(kv["paired"])[0]["identity"]["id"], node.id)
            self.assertEqual(json.loads(kv["from-wal"]), "committed")
            registry = json.loads(kv["registry"])
            self.assertEqual(registry["grants"]["sample-quota"], ["provider.references"])
            self.assertTrue(any(x["plugin"] == "sample-quota" for x in registry["bindings"]))
        with closing(sqlite3.connect(copy / "data/sample-quota/journal.db")) as db:
            self.assertEqual(db.execute("SELECT body FROM events").fetchone(), ("plugin row",))

    def test_active_local_service_and_remote_target_refused(self):
        self.backup_now()
        self.host.start()
        for args in [self.backup[:2] + (self.root / "next", "--key-file", self.key),
                     self.verify, self.restore]:
            self.assertIn("停止", self.reject(*args).stderr)
            self.assertIn("local only", self.reject(*args, "--node", "remote").stderr)
        self.host.stop()
        self.assertFalse(self.target.exists())
        self.assertTrue(self.host.json(*self.verify)["result"]["verified"])

    def test_restore_reports_archive_identity_and_local_lock_separately(self):
        source = Host(self.root, "source", "hub")
        args = self.backup
        plan = source.json(*args)["result"]
        source.json(*args, "--apply", "--expect", plan["plan_sha256"])
        preview = self.preview(self.restore)
        self.assertEqual(preview["lock_home"], str(self.home))
        self.assertTrue(preview["lock_home_present"])
        self.assertIn("--home", preview["home_notice"])
        self.assertNotIn("source", preview)
        self.assertNotIn("restored_node", preview)
        result = self.apply(self.restore, preview)
        cert = json.loads((source.home / "tls-identity.json").read_text())["certificate"]
        self.assertEqual(result["restored_node"], {
            "id": source.id, "role": "hub", "paired_count": 0,
            "fingerprint": hashlib.sha256(base64.b64decode(cert)).hexdigest(),
        })
        self.assertNotIn(self.host.id, json.dumps(result))

    def test_restore_pauses_only_delegated_collection_and_forgets_its_authority(self):
        for version, paused in [(4, True), (5, False)]:
            original = {"revision": version, "paused": False,
                        "saved": {"usage": True, "quota": True, "seconds": 900}}
            with closing(sqlite3.connect(self.home / "host.sqlite3")) as db:
                db.executemany("INSERT OR REPLACE INTO kv VALUES(?,?)", [
                    ("collection.schedule.v1", json.dumps(original)),
                    ("management.schedule.v1.collection", '{"revision":4,"grant":{}}'),
                    ("management.schedule.v1.kicker", '{"revision":3,"grant":{}}'),
                ])
                db.commit()
            archive = self.root / f"snapshot-{version}"
            target = self.root / f"recovered-{version}"
            backup = ("recovery", "backup", archive, "--key-file", self.key)
            if not self.key.exists():
                backup += ("--create-key",)
            restore = ("recovery", "restore", archive, "--key-file", self.key, "--to", target)
            self.apply(backup, self.preview(backup))
            self.apply(restore, self.preview(restore))
            with closing(sqlite3.connect(target / "host.sqlite3")) as db:
                values = dict(db.execute("SELECT k,v FROM kv"))
                self.assertEqual(json.loads(values["collection.schedule.v1"]), dict(original, paused=paused))
                self.assertFalse(any(k.startswith("management.schedule.v1.") for k in values))

    def test_restore_disarms_paid_probes_without_losing_reservations(self):
        lane = {"epoch": 9, "checked": 1800, "attempted": 1700, "day": 0,
                "runs": 2, "reserved": 2000,
                "windows": {"pool": [{"key": "weekly", "reset_at": 4000}]}}
        plan = {
            "config": {"kind": "kicker", "model": "synthetic-model", "every": 3600,
                       "max_runs": 3, "cost_microusd": 1000, "daily_microusd": 3000},
            "native": {"fingerprint": False, "codex_sha256": "0" * 64,
                       "lmfpd_sha256": None, "environment_sha256": "1" * 64},
            "revision": "2" * 64, "pool": "pool",
        }
        original = {
            "lanes": {"kicker": dict(lane, plan=plan),
                      "lmfpd": dict(lane, plan=None, epoch=2**64 - 1)},
            "history": [{"id": "job", "kind": "kicker", "started_at": 1700,
                         "finished_at": None, "status": "running",
                         "reserved_microusd": 1000, "reason": ""}],
        }
        with closing(sqlite3.connect(self.home / "host.sqlite3")) as db:
            db.execute("INSERT OR REPLACE INTO kv VALUES('probes.v1',?)", (json.dumps(original),))
            db.commit()
        self.backup_now()
        result = self.apply(self.restore, self.preview(self.restore))
        self.assertEqual(result["disabled_probe_plans"], 1)
        self.assertNotIn("synthetic-model", json.dumps(result))
        expected = json.loads(json.dumps(original))
        expected["lanes"]["kicker"].update(plan=None, epoch=10)
        for home, state in [(self.home, original), (self.target, expected)]:
            with closing(sqlite3.connect(home / "host.sqlite3")) as db:
                raw, = db.execute("SELECT v FROM kv WHERE k='probes.v1'").fetchone()
                self.assertEqual(json.loads(raw), state)

    def test_readonly_directories_survive_success_but_are_cleaned_on_failure(self):
        relative = Path("data/frozen/snapshot")
        frozen = self.home / relative
        frozen.mkdir(parents=True)
        private(frozen / "sample", b"synthetic-private")
        for directory in (frozen, frozen.parent):
            directory.chmod(0o500)
            self.addCleanup(directory.chmod, 0o700)
        self.backup_now()
        self.apply(self.restore, self.preview(self.restore))
        restored = self.target / relative
        for directory in (restored, restored.parent):
            self.addCleanup(directory.chmod, 0o700)
            self.assertEqual(directory.stat().st_mode & 0o777, 0o500)
        self.assertEqual((restored / "sample").read_bytes(), b"synthetic-private")
        for index, lane in enumerate([{"epoch": 2**64 - 1, "plan": {}},
                                      {"epoch": "bad", "plan": {}}, {"epoch": 1, "plan": 1}]):
            state = {"lanes": {"kicker": lane}, "history": []}
            with closing(sqlite3.connect(self.home / "host.sqlite3")) as db:
                db.execute("INSERT OR REPLACE INTO kv VALUES('probes.v1',?)", (json.dumps(state),))
                db.commit()
            archive = self.root / f"invalid-{index}.ad"
            backup = ("recovery", "backup", archive, "--key-file", self.key)
            self.apply(backup, self.preview(backup))
            dest = self.root / "invalid"
            args = ("recovery", "restore", archive, "--key-file", self.key, "--to", dest)
            self.reject(*args, "--apply", "--expect", self.preview(args)["plan_sha256"])
            self.assertFalse(dest.exists())
            self.assertFalse(list(self.root.glob(".agentdrome-recovery-*")))
            self.assertEqual(frozen.stat().st_mode & 0o777, 0o500)
            self.assertEqual(restored.stat().st_mode & 0o777, 0o500)

    def test_stale_confirmation_and_output_collisions(self):
        plan = self.preview(self.backup)["plan_sha256"]
        self.reject(*self.backup, "--apply")
        self.reject(*self.backup, "--expect", plan)
        self.reject(*self.backup, "--apply", "--expect", "0" * 64)
        private(self.home / "new", b"changed after preview")
        self.reject(*self.backup, "--apply", "--expect", plan)
        self.assertFalse(self.key.exists() or self.archive.exists())
        self.backup_now()
        self.reject(*self.backup)
        self.reject(*self.backup[:-1])
        self.reject("recovery", "backup", self.root / "new", "--key-file", self.key, "--create-key")
        restore = self.preview(self.restore)["plan_sha256"]
        self.reject(*self.restore[:-1], self.root / "other", "--apply", "--expect", restore)
        parent = self.root / "external"
        parent.mkdir(mode=0o700)
        alternate = (*self.restore[:-1], parent / "restore")
        plan = self.preview(alternate)
        parent.rename(self.root / "old-external")
        parent.mkdir(mode=0o700)
        self.reject(*alternate, "--apply", "--expect", plan["plan_sha256"])
        self.assertFalse(list(parent.iterdir()))
        self.target.mkdir(mode=0o700)
        self.reject(*self.restore, "--apply", "--expect", restore)
        self.assertFalse(list(self.target.iterdir()))
        private(self.target / "keep", b"present")
        self.reject(*self.restore)
        self.assertEqual((self.target / "keep").read_bytes(), b"present")
        self.assertFalse((self.root / "other").exists())

    def test_wrong_key_tampering_and_restore_after_loss(self):
        self.host.invoke("account.save", {"name": "offline", "app": "codex", "kind": "api_key",
            "custody": "local", "api_key": "internal-key-synthetic"}, apply=True)
        internal_key = (self.home / "data/accounts/vault.key").read_bytes()
        saved = self.backup_now()
        self.assertFalse(saved["external_vault_key_configured"])
        self.assertFalse(internal_key in self.archive.read_bytes())
        # Reusing the same private backup key still produces a new encrypted archive.
        another = ("recovery", "backup", self.root / "another.ad", "--key-file", self.key)
        second = self.apply(another, self.preview(another))
        self.assertEqual(second["snapshot"], saved["snapshot"])
        self.assertTrue((self.root / "another.ad").read_bytes() != self.archive.read_bytes())
        self.home.rename(self.root / "unavailable")
        old = self.key.read_bytes()
        for mutation in (b"too short", os.urandom(32)):
            private(self.key, mutation)
            self.reject(*self.verify)
            self.reject(*self.restore)
        private(self.key, old)
        encrypted = self.archive.read_bytes()
        restore = self.preview(self.restore)
        self.assertFalse(restore["lock_home_present"])
        for mutation in (encrypted[:-1], encrypted + b"trailing", encrypted[:45] +
                         bytes([encrypted[45] ^ 1]) + encrypted[46:]):
            private(self.archive, mutation)
            self.reject(*self.verify)
            self.reject(*self.restore, "--apply", "--expect", restore["plan_sha256"])
            self.assertFalse(self.target.exists())
        private(self.archive, encrypted)
        self.reject(*self.restore, "--apply", "--expect", restore["plan_sha256"])
        self.assertFalse(self.home.exists())
        self.assertEqual(self.host.json(*self.verify)["result"]["snapshot"], saved["snapshot"])
        self.apply(self.restore, self.preview(self.restore))
        self.assertTrue(self.target.is_dir())
        self.assertFalse(self.home.exists())
        self.assertTrue((self.target / "data/accounts/vault.key").read_bytes() == internal_key)

    def test_links_special_files_recursive_paths_and_key_policy(self):
        other = self.root / "other"
        private(other, os.urandom(32))
        probe = self.home / "data" / "probe"
        # A clean host with a linked inventory needs no discovery working tree.
        probe.parent.mkdir(mode=0o700, exist_ok=True)
        for create in [lambda: probe.symlink_to(other), lambda: probe.symlink_to(self.home),
                       lambda: os.link(other, probe), lambda: os.mkfifo(probe)]:
            create()
            self.reject(*self.backup)
            probe.unlink()
        alias = self.root / "alias"
        alias.symlink_to(self.home)
        for path in [self.home / "archive", alias / "archive", self.root / "local/../archive",
                     self.root / "missing" / "archive", self.key]:
            self.reject("recovery", "backup", path, "--key-file", self.key, "--create-key")
        self.reject("recovery", "backup", self.archive, "--key-file", self.home / "key", "--create-key")
        self.host.env["AGENTDROME_VAULT_KEY_FILE"] = str(other)
        self.reject("recovery", "backup", self.archive, "--key-file", other)
        self.host.env["AGENTDROME_VAULT_KEY_FILE"] = str(self.home / "tls-identity.json")
        self.reject(*self.backup)
        del self.host.env["AGENTDROME_VAULT_KEY_FILE"]
        self.backup_now()
        for path in [self.key, self.archive]:
            path.chmod(0o640)
            self.reject(*self.verify)
            path.chmod(0o600)
            linked = self.root / "linked"
            os.link(path, linked)
            self.reject(*self.verify)
            linked.unlink()
            path.rename(linked)
            path.symlink_to(linked)
            self.reject(*self.verify)
            path.unlink()
            linked.rename(path)
        self.reject(*self.restore[:-1], self.home / "copy")
        self.reject(*self.restore[:-1], alias / "copy")
        self.assertFalse(self.target.exists())

    def test_reject_damaged_host_missing_plugin_or_mismatched_identity(self):
        for index in range(3):
            self.archive = self.root / f"cold-{index}.ad"
            original = (self.home / "host.sqlite3").read_bytes()
            if index == 0:
                private(self.home / "host.sqlite3", b"broken database")
            elif index == 1:
                with closing(sqlite3.connect(self.home / "host.sqlite3")) as db:
                    value = json.dumps({"installed": {"missing": "a" * 64}})
                    db.execute("INSERT OR REPLACE INTO kv VALUES('registry',?)", (value,))
                    db.commit()
            else:
                other = Host(self.root, "other-node", "standalone")
                existing = self.home / "tls-identity.json"
                material = json.loads(existing.read_text())
                material["certificate"] = json.loads((other.home / existing.name).read_text())["certificate"]
                private(existing, json.dumps(material).encode())
            args = ("recovery", "backup", self.archive, "--key-file", self.key)
            if index == 0:
                args += ("--create-key",)
            self.apply(args, self.preview(args))
            restore = ("recovery", "restore", self.archive, "--key-file", self.key, "--to", self.target)
            plan = self.preview(restore)
            self.reject(*restore, "--apply", "--expect", plan["plan_sha256"])
            self.assertFalse(self.target.exists())
            self.assertFalse(list(self.root.glob(".agentdrome-recovery-*")))
            private(self.home / "host.sqlite3", original)


if __name__ == "__main__":
    unittest.main()
