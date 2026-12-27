"""Offline migration acceptance. Synthetic selected sessions in disposable homes only."""
import fcntl
import hashlib
import json
import os
from pathlib import Path
import sqlite3
import sys
import tempfile
import unittest

from support import BIN, Host

PARENT = "019ab131-1819-71e0-8271-13d2e889b701"
CHILD = "019ab131-1819-71e0-8271-13d2e889b702"
OTHER = "019ab131-1819-71e0-8271-13d2e889b703"
ARCHIVED = "019ab131-1819-71e0-8271-13d2e889b704"
PROJECT = "/fixture/source"
TARGET = '/fixture/新目录 "分支"'
BACKUP = {"session_ids": [PARENT], "include_children": True}


# Synthetic projection of THREADS_SCHEMA in tests/test_codex_session_manager.py.
# Keep this fixture self-contained for the framework-only source distribution.
SCHEMA = """
CREATE TABLE threads (
    id TEXT PRIMARY KEY,
    rollout_path TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    source TEXT NOT NULL,
    model_provider TEXT NOT NULL,
    cwd TEXT NOT NULL,
    title TEXT NOT NULL,
    sandbox_policy TEXT NOT NULL,
    approval_mode TEXT NOT NULL,
    archived INTEGER NOT NULL DEFAULT 0,
    first_user_message TEXT NOT NULL DEFAULT ''
);
CREATE TABLE thread_spawn_edges (
    parent_thread_id TEXT NOT NULL,
    child_thread_id TEXT NOT NULL PRIMARY KEY,
    status TEXT NOT NULL
);
CREATE TABLE thread_dynamic_tools (
    thread_id TEXT NOT NULL,
    position INTEGER NOT NULL,
    name TEXT NOT NULL,
    description TEXT NOT NULL,
    input_schema TEXT NOT NULL,
    defer_loading INTEGER NOT NULL DEFAULT 0,
    namespace TEXT,
    PRIMARY KEY(thread_id, position),
    FOREIGN KEY(thread_id) REFERENCES threads(id) ON DELETE CASCADE
);
"""


def create_session(home, connection, session, seq):
    archived = session == ARCHIVED
    folder = home / ("archived_sessions" if archived else "sessions/2026/07/19")
    folder.mkdir(parents=True, exist_ok=True)
    log = folder / f"rollout-2026-07-19T00-00-0{seq}-{session}.jsonl"
    meta = dict(id=session, session_id=session, cwd=PROJECT, model_provider="fixture",
                base_instructions="private-system", other={"model_provider": "fixture"})
    if session == CHILD:
        meta["source"] = {"subagent": {"thread_spawn": {"parent_thread_id": PARENT}}}
        connection.execute("INSERT INTO thread_spawn_edges VALUES (?,?,?)", (PARENT, session, "closed"))
    rows = [
        ("session_meta", meta),
        ("event_msg", {"type": "thread_settings_applied",
                       "thread_settings": {"model_provider_id": "fixture"}}),
        ("response_item", {"type": "message", "role": "user",
                           "content": [{"type": "input_text", "text": f"private-text fixture {PROJECT}"}],
                           "changes": {PROJECT: {"model_provider": "fixture"}}}),
        ("response_item", {"type": "function_call_output", "output": "private-tool-result"}),
        ("turn_context", {"cwd": PROJECT}),
    ]
    log.write_bytes(b"".join(json.dumps({"timestamp": "2026-07-19T00:00:00Z", "type": kind,
                                         "payload": payload}).encode() + b"\r\n" for kind, payload in rows))
    connection.execute("""INSERT INTO threads (id,rollout_path,created_at,updated_at,source,
        model_provider,cwd,title,sandbox_policy,approval_mode,archived,first_user_message)
        VALUES (?,?,1,?,'cli','fixture',?,?,'private-policy','on-request',?,'private-first')""",
                       (session, str(log), seq+2, PROJECT, f"private-title {session}", archived))
    return log


def seed(home):
    home.mkdir(mode=0o700)
    with sqlite3.connect(home / "state_5.sqlite") as connection:
        connection.executescript(SCHEMA)
        files = {sid: create_session(home, connection, sid, n)
                 for n, sid in enumerate([PARENT, CHILD, OTHER, ARCHIVED])}
        connection.execute("""INSERT INTO thread_dynamic_tools
            VALUES (?,0,'private-tool-definition','fixture','{}',0,NULL)""", (CHILD,))
    (home / "session_index.jsonl").write_text("".join(
        json.dumps(dict(id=sid, thread_name=f"private-rename {n}", updated_at="2026-07-19T00:00:01Z"))
        + "\n" for n, sid in enumerate([CHILD, OTHER, CHILD])))
    # Unusable placeholders. Attempts to open either for data would fail or block.
    os.mkfifo(home / "auth.json")
    (home / "config.toml").symlink_to("no-source-config")
    return files


def fingerprint(path):
    stamp = path.stat()
    return stamp.st_ino, stamp.st_mtime_ns, stamp.st_mode, hashlib.sha256(path.read_bytes()).digest()


def maps(backup):
    return {"backup_id": backup["backup_id"], "projects": [{"from": PROJECT, "to": TARGET}],
            "providers": [{"from": "fixture", "to": "new-provider"}]}


@unittest.skipUnless(sys.platform.startswith("linux"), "Linux Codex migration")
class SessionMigration(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        h = self.h = Host(tmp.name, "local", "standalone")
        self.home = Path(h.env["CODEX_HOME"])
        self.db = self.home / "state_5.sqlite"
        self.logs = seed(self.home)
        self.data = h.home / "data/session-migration"
        plugin = next((p for p in h.json("plugin", "list")
                       if p["manifest"]["id"] == "session-migration"), None)
        if not plugin:
            plugin = h.json("plugin", "install", BIN.with_name("agentdrome-session-migration"), "--trust")
        if not plugin["enabled"]:
            h.json("plugin", "enable", "session-migration", "--apply")
        self.manifest = plugin["manifest"]
        # Even a configured client must never be launched by plugin calls.
        self.marker = h.root / "undesired-launch"
        mock = Path(h.env["AGENTDROME_CODEX_BIN"])
        mock.write_text('#!/bin/sh\ntouch "$HOME/undesired-launch"\nexit 3\n')
        mock.chmod(0o700)

    def tearDown(self):
        self.assertFalse(self.marker.exists())

    def call(self, action, data=None, apply=False, fail=False):
        out = self.h.invoke("session_migration." + action, data, app="codex", apply=apply, fail=fail)
        self.assertNotIn("private-", json.dumps(out))
        return out

    def copy_of(self, copy=0):
        saved = self.call("backup", BACKUP, apply=True)
        restored = self.call("restore", dict(maps(saved), copy=copy), apply=True)
        selection = {"restore_id": restored["restore_id"], "session_id": CHILD}
        return self.data / "restored" / restored["restore_id"], selection

    def test_selected_backup_restore_and_prepare(self):
        caps = self.manifest["capabilities"]
        self.assertEqual(self.manifest["permissions"], ["session-content"])
        self.assertTrue(all(c["visibility"] == "local" for c in caps))
        self.assertEqual({c["id"]: c["effect"] for c in caps},
                         {"session_migration." + op: "write" if op in ("backup", "restore") else "read"
                          for op in ("list", "backup", "verify", "restore", "prepare", "socket")})
        originals = {p: fingerprint(p) for p in [self.db, self.home / "session_index.jsonl", *self.logs.values()]}
        page = self.call("list", {"limit": 2})
        self.assertEqual(page["next_offset"], 2)
        self.assertEqual([r["session_id"] for r in page["items"]], [ARCHIVED, OTHER])
        page = self.call("list", {"offset": 2})
        self.assertIsNone(page["next_offset"])
        self.assertEqual((page["items"][0]["parent_id"], page["items"][0]["edge_status"]),
                         (PARENT, "closed"))
        draft = self.call("backup", BACKUP)
        self.assertEqual([r["session_id"] for r in draft["sessions"]], [PARENT, CHILD])
        self.assertEqual(len(self.call("backup", {"session_ids": [PARENT]})["sessions"]), 1)
        self.assertFalse(list(self.data.iterdir()))
        confirmed = dict(BACKUP, expect=draft["backup_id"])
        saved = self.call("backup", confirmed, apply=True)
        self.assertEqual(draft, saved)
        self.assertFalse(self.call("backup", BACKUP, apply=True)["changed"])
        backup = self.data / "backups" / saved["backup_id"]
        expected = [backup / "codex" / self.logs[sid].relative_to(self.home) for sid in (PARENT, CHILD)]
        self.assertEqual(set(backup.rglob("rollout-*.jsonl")), set(expected))
        for sid, path in zip((PARENT, CHILD), expected):
            self.assertEqual(self.logs[sid].read_bytes(), path.read_bytes())
        normalized = (backup / "index.json").read_bytes()
        self.assertEqual(hashlib.sha256(normalized).hexdigest(), saved["backup_id"])
        for forbidden in [OTHER, ARCHIVED, str(self.home), "private-policy", "private-tool-definition",
                          "private-first", "private-rename 1"]:
            self.assertNotIn(forbidden, normalized.decode())
        self.assertIn(b"private-rename 2", normalized)
        self.assertEqual({p: fingerprint(p) for p in originals}, originals)
        self.home.rename(self.h.root / "offline")
        self.assertTrue(self.call("verify", {"backup_id": saved["backup_id"]})["verified"])
        req = maps(saved)
        plan = self.call("restore", req)
        self.assertFalse((self.data / "restored").exists())
        self.call("restore", dict(req, copy=1, expect=plan["restore_id"]), apply=True, fail=True)
        done = self.call("restore", dict(req, expect=plan["restore_id"]), apply=True)
        self.assertEqual(plan, done)
        self.assertFalse(self.call("restore", req, apply=True)["changed"])
        restored = self.data / "restored" / done["restore_id"]
        for folder in (backup, restored):
            for path in [folder, *folder.rglob("*")]:
                self.assertFalse(path.is_symlink())
                self.assertEqual(path.stat().st_mode & 0o777, 0o700 if path.is_dir() else 0o600)
            self.assertEqual({p.relative_to(folder) for p in folder.rglob("*") if p.is_file()},
                             {Path("index.json"), Path("codex/session_index.jsonl"),
                              *(p.relative_to(backup) for p in expected)})
        for file in expected:
            before = file.read_bytes().splitlines(keepends=True)
            after = (restored / file.relative_to(backup)).read_bytes().splitlines(keepends=True)
            self.assertEqual(before[2:], after[2:])
            self.assertTrue(all(line.endswith(b"\r\n") for line in after))
            meta = json.loads(after[0])["payload"]
            self.assertEqual((meta["cwd"], meta["model_provider"]), (TARGET, "new-provider"))
            self.assertEqual(meta["other"]["model_provider"], "fixture")
            settings = json.loads(after[1])["payload"]["thread_settings"]
            self.assertEqual(settings["model_provider_id"], "new-provider")
        selection = {"restore_id": done["restore_id"], "session_id": CHILD}
        result = self.call("prepare", selection)
        self.assertTrue(result["ready"])
        self.assertRegex(result["revision"], r"^[a-f0-9]{64}$")
        self.assertEqual((result["project"], result["provider"], result["parent_id"]),
                         (TARGET, "new-provider", PARENT))
        self.assertFalse(result["started"] or result["turn_sent"])
        self.assertNotEqual(self.call("prepare", dict(selection, session_id=PARENT))["revision"],
                            result["revision"])
        self.call("prepare", dict(selection, session_id=OTHER), fail=True)
        self.assertNotIn("private-", json.dumps(self.h.json("audit")))

    def test_prepare_checks_entire_tree_but_not_independent_login_content(self):
        folder, req = self.copy_of()
        before = self.call("prepare", req)
        codex = folder / "codex"
        for name, mode in (("auth.json", 0o600), ("config.toml", 0o644)):
            path = codex / name
            path.write_text("synthetic placeholder, deliberately not a configuration")
            path.chmod(mode)
        self.assertEqual(self.call("prepare", req), before)
        for path in [folder / "index.json", codex / self.logs[CHILD].relative_to(self.home)]:
            held = self.h.root / "prior"
            path.rename(held)
            path.write_bytes(held.read_bytes())
            path.chmod(0o600)
            self.assertNotEqual(self.call("prepare", req)["revision"], before["revision"])
            held.replace(path)
        self.assertEqual(self.call("prepare", req), before)
        for path, invalid in [(codex / "auth.json", 0o644), (codex / "config.toml", 0o755),
                              (codex / "sessions", 0o755), (folder, 0o755),
                              (folder / "index.json", 0o640)]:
            with self.subTest(path=path):
                original = path.stat().st_mode & 0o777
                path.chmod(invalid)
                self.call("prepare", req, fail=True)
                path.chmod(original)
        for path in [folder / "index.json", codex / "session_index.jsonl",
                     *(codex / self.logs[s].relative_to(self.home) for s in [PARENT, CHILD])]:
            with self.subTest(path=path):
                old = path.read_bytes()
                path.write_bytes(old.replace(b"private-", b"mutated-"))
                self.assertNotEqual(old, path.read_bytes())
                self.call("prepare", req, fail=True)
                path.write_bytes(old)
        tool = codex / "arbitrary-object"
        tool.write_text("synthetic")
        tool.chmod(0o700)
        self.call("prepare", req, fail=True)
        tool.unlink()
        config = codex / "config.toml"
        config.unlink()
        config.symlink_to("session_index.jsonl")
        self.call("prepare", req, fail=True)
        config.unlink()
        self.assertEqual(self.call("prepare", req), before)
        # Never overwrite a tree that has already been used after restoration.
        saved = self.call("backup", BACKUP, apply=True)
        self.call("restore", maps(saved), apply=True, fail=True)
        other = self.call("restore", dict(maps(saved), copy=1), apply=True)
        self.assertNotEqual(other["restore_id"], req["restore_id"])
        self.assertTrue((codex / "auth.json").exists())
        self.assertFalse((self.data / "restored" / other["restore_id"] / "codex/auth.json").exists())

    def test_damaged_backup_is_never_reused(self):
        plan = self.call("backup", BACKUP)
        child = self.logs[CHILD]
        child.write_bytes(child.read_bytes().replace(b"private-text", b"updated-text"))
        self.call("backup", dict(BACKUP, expect=plan["backup_id"]), apply=True, fail=True)
        self.assertFalse(list(self.data.iterdir()))
        saved = self.call("backup", BACKUP, apply=True)
        self.assertNotEqual(saved["backup_id"], plan["backup_id"])
        directory = self.data / "backups" / saved["backup_id"]
        parent = directory / "codex" / self.logs[PARENT].relative_to(self.home)
        original = parent.read_bytes()
        parent.write_bytes(original[:-1])
        self.call("verify", {"backup_id": saved["backup_id"]}, fail=True)
        self.call("restore", maps(saved), apply=True, fail=True)
        self.call("backup", BACKUP, apply=True, fail=True)
        self.assertEqual(parent.read_bytes(), original[:-1])
        self.assertFalse((self.data / "restored").exists())
        parent.unlink()
        parent.symlink_to(self.logs[PARENT])
        self.call("verify", {"backup_id": saved["backup_id"]}, fail=True)
        self.assertEqual(self.logs[PARENT].read_bytes(), original)

    def test_active_source_and_unsupported_index(self):
        ctrl = self.home / "app-server-control"
        ctrl.mkdir()
        for path in [self.home / "state_5.sqlite-wal", self.home / "state_5.sqlite-shm",
                     self.home / "state_5.sqlite-journal", self.home / "state_6.sqlite",
                     ctrl / "app-server-control.sock"]:
            with self.subTest(path=path):
                path.touch()
                self.call("backup", BACKUP, apply=True, fail=True)
                path.unlink()
        for path in [self.db, self.logs[CHILD], self.home / ".session-manager.lock"]:
            path.touch(exist_ok=True)
            with path.open() as holder:
                fcntl.flock(holder, fcntl.LOCK_EX | fcntl.LOCK_NB)
                self.call("backup", BACKUP, apply=True, fail=True)
        with sqlite3.connect(self.db) as db:
            db.executescript("ALTER TABLE threads RENAME TO saved;"
                             "CREATE VIEW threads AS SELECT * FROM saved;")
        self.call("list", fail=True)
        self.call("backup", BACKUP, apply=True, fail=True)
        self.assertFalse(list(self.data.iterdir()))

    def test_canonical_selection_and_paths(self):
        path = self.logs[PARENT]
        old = path.read_bytes()
        for body in [{"session_ids": [PARENT, PARENT]}, {"session_ids": [CHILD]},
                     {"session_ids": [PARENT], "path": str(path)}, {"session_ids": ["../bad"]}]:
            self.call("backup", body, apply=True, fail=True)
        self.call("verify", {"backup_id": "../bad"}, fail=True)
        self.call("prepare", {"restore_id": "../bad", "session_id": PARENT}, fail=True)
        for data in [b"{}\n", old + b'{"type":"response_item",',
                     old.replace(PARENT.encode(), OTHER.encode()),
                     old.replace(b'"cwd": "/fixture/source"', b'"cwd": "/fixture/other"'),
                     old.replace(b'"model_provider_id": "fixture"', b'"model_provider_id": "wrong"'),
                     old + b" " * (8 * 1024 * 1024) + b"\n"]:
            self.assertNotEqual(data, old)
            path.write_bytes(data)
            self.call("backup", BACKUP, apply=True, fail=True)
        path.write_bytes(old)
        external = self.h.root / "other-log"
        external.write_bytes(old)
        path.unlink()
        path.symlink_to(external)
        self.call("backup", BACKUP, apply=True, fail=True)
        path.unlink()
        os.link(external, path)
        self.call("backup", BACKUP, apply=True, fail=True)
        path.unlink()
        os.mkfifo(path)
        self.call("backup", BACKUP, apply=True, fail=True)
        path.unlink()
        path.write_bytes(old)
        for value in [str(external), str(path.parent) + "/../19/" + path.name,
                      str(self.home / "auth.json"), str(path.relative_to(self.home))]:
            with sqlite3.connect(self.db) as db:
                db.execute("UPDATE threads SET rollout_path=? WHERE id=?", (value, PARENT))
            self.call("backup", BACKUP, apply=True, fail=True)
        self.assertEqual(external.read_bytes(), old)
        self.assertFalse(list(self.data.iterdir()))

    def test_branch_conflicts_and_archives(self):
        saved = self.call("backup", {"session_ids": [ARCHIVED]}, apply=True)
        req = {"backup_id": saved["backup_id"]}
        for extra in [{"projects": [{"from": PROJECT, "to": "/a/../b"}]},
                      {"providers": [{"from": "fixture", "to": "http://invalid"}]},
                      {"projects": [{"from": "/wrong", "to": TARGET}]},
                      {"providers": [{"from": "fixture", "to": "other"}] * 2}]:
            self.call("restore", {**req, **extra}, apply=True, fail=True)
        restored = self.call("restore", req, apply=True)
        response = self.call("prepare", {"restore_id": restored["restore_id"], "session_id": ARCHIVED})
        self.assertFalse(response["ready"] or response["started"] or response["turn_sent"])
        self.assertTrue(response["archived"])
        with sqlite3.connect(self.db) as db:
            db.execute("INSERT INTO thread_spawn_edges VALUES (?,?,?)", (CHILD, PARENT, "closed"))
        self.call("backup", BACKUP, apply=True, fail=True)
        with sqlite3.connect(self.db) as db:
            db.execute("DELETE FROM thread_spawn_edges")
            db.execute("INSERT INTO thread_spawn_edges VALUES (?,?,?)", (OTHER, CHILD, "closed"))
        self.call("backup", {"session_ids": [OTHER, PARENT, CHILD]}, apply=True, fail=True)
        with sqlite3.connect(self.db) as db:
            db.execute("DROP TABLE thread_spawn_edges")
        self.call("backup", {"session_ids": [CHILD]}, apply=True, fail=True)
        plan = self.call("backup", {"session_ids": [CHILD, PARENT]})
        self.assertEqual(plan["sessions"][1]["parent_id"], PARENT)

    def test_socket_offline_and_fixed_endpoints(self):
        result = self.call("socket", {"session_id": PARENT})
        self.assertEqual(result, {"session_id": PARENT, "status": "offline", "loaded": None,
                                  "started": False, "turn_sent": False})
        self.call("socket", {"session_id": PARENT, "method": "arbitrary"}, fail=True)
        self.call("socket", {"session_id": PARENT, "path": "other.sock"}, fail=True)
        ctrl = self.home / "app-server-control"
        ctrl.mkdir()
        (ctrl / "app-server-control.sock").symlink_to(self.db)
        self.call("socket", {"session_id": PARENT}, fail=True)
        self.assertFalse(list(self.data.iterdir()))


if __name__ == "__main__":
    unittest.main()
