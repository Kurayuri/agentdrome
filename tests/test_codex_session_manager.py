#!/usr/bin/env python3
"""Integration tests for codex-session-manager.py using temporary Codex homes."""

from __future__ import annotations

import importlib.util
import json
import sqlite3
import subprocess
import sys
import tempfile
import unittest
import uuid
import zipfile
from pathlib import Path


SCRIPT = Path(__file__).resolve().parents[1] / "codex-session-manager.py"
SPEC = importlib.util.spec_from_file_location("codex_session_manager", SCRIPT)
manager = importlib.util.module_from_spec(SPEC)
sys.modules[SPEC.name] = manager
SPEC.loader.exec_module(manager)


THREADS_SCHEMA = """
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
    tokens_used INTEGER NOT NULL DEFAULT 0,
    has_user_event INTEGER NOT NULL DEFAULT 0,
    archived INTEGER NOT NULL DEFAULT 0,
    archived_at INTEGER,
    git_sha TEXT,
    git_branch TEXT,
    git_origin_url TEXT,
    cli_version TEXT NOT NULL DEFAULT '',
    first_user_message TEXT NOT NULL DEFAULT '',
    agent_nickname TEXT,
    agent_role TEXT,
    memory_mode TEXT NOT NULL DEFAULT 'enabled',
    model TEXT,
    reasoning_effort TEXT,
    agent_path TEXT,
    created_at_ms INTEGER,
    updated_at_ms INTEGER,
    thread_source TEXT,
    preview TEXT NOT NULL DEFAULT '',
    recency_at INTEGER NOT NULL DEFAULT 0,
    recency_at_ms INTEGER NOT NULL DEFAULT 0,
    history_mode TEXT NOT NULL DEFAULT 'legacy'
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
CREATE TABLE thread_spawn_edges (
    parent_thread_id TEXT NOT NULL,
    child_thread_id TEXT NOT NULL PRIMARY KEY,
    status TEXT NOT NULL
);
CREATE TABLE agent_job_items (
    job_id TEXT NOT NULL,
    item_id TEXT NOT NULL,
    assigned_thread_id TEXT,
    PRIMARY KEY(job_id, item_id)
);
"""


class SessionManagerTest(unittest.TestCase):
    def setUp(self) -> None:
        self.temp = tempfile.TemporaryDirectory()
        self.home = Path(self.temp.name) / ".codex"
        self.home.mkdir()
        self.db = self.home / "state_5.sqlite"
        with sqlite3.connect(self.db) as conn:
            conn.executescript(THREADS_SCHEMA)
        (self.home / "config.toml").write_text(
            """
[model_providers.api111]
name = "api111"
base_url = "https://example.invalid/v1"
wire_api = "responses"

[model_providers.custom]
name = "custom"
base_url = "https://example.invalid/v1"
wire_api = "responses"
""".lstrip(),
            encoding="utf-8",
        )

    def tearDown(self) -> None:
        self.temp.cleanup()

    def run_cli(
        self, *arguments: str, expected: int = 0
    ) -> subprocess.CompletedProcess[str]:
        proc = subprocess.run(
            [
                sys.executable,
                str(SCRIPT),
                "--codex-home",
                str(self.home),
                *arguments,
            ],
            text=True,
            capture_output=True,
            check=False,
        )
        if proc.returncode != expected:
            self.fail(
                f"CLI exit {proc.returncode}, expected {expected}\n"
                f"stdout:\n{proc.stdout}\nstderr:\n{proc.stderr}"
            )
        return proc

    def add_session(
        self,
        session_id: str | None = None,
        *,
        provider: str = "api111",
        suffix: str = "00-00-00",
        cwd: str = "/tmp/project",
    ) -> tuple[str, Path]:
        session_id = session_id or str(uuid.uuid4())
        directory = self.home / "sessions" / "2026" / "07" / "19"
        directory.mkdir(parents=True, exist_ok=True)
        rollout = directory / f"rollout-2026-07-19T{suffix}-{session_id}.jsonl"
        lines = [
            {
                "timestamp": "2026-07-19T00:00:00Z",
                "type": "session_meta",
                "payload": {
                    "session_id": session_id,
                    "id": session_id,
                    "model_provider": provider,
                    "cwd": cwd,
                },
            },
            {
                "timestamp": "2026-07-19T00:00:01Z",
                "type": "event_msg",
                "payload": {
                    "type": "thread_settings_applied",
                    "thread_settings": {
                        "model_provider_id": provider,
                        "model": "gpt-test",
                    },
                },
            },
            {
                "timestamp": "2026-07-19T00:00:02Z",
                "type": "response_item",
                "payload": {
                    "type": "message",
                    "role": "user",
                    "content": [
                        {
                            "type": "input_text",
                            "text": f"Do not rewrite this provider text: {provider}",
                        }
                    ],
                    "changes": {
                        "/tmp/provider.py": {
                            "provider": provider,
                            "model_provider": provider,
                            "historical_cwd": cwd,
                        }
                    },
                },
            },
            {
                "timestamp": "2026-07-19T00:00:03Z",
                "type": "turn_context",
                "payload": {"cwd": cwd, "model": "gpt-test"},
            },
        ]
        rollout.write_text(
            "".join(
                json.dumps(line, ensure_ascii=False, separators=(",", ":")) + "\n"
                for line in lines
            ),
            encoding="utf-8",
        )
        with sqlite3.connect(self.db) as conn:
            conn.execute(
                """
                INSERT INTO threads (
                    id, rollout_path, created_at, updated_at, source,
                    model_provider, cwd, title, sandbox_policy, approval_mode,
                    cli_version, first_user_message, model, reasoning_effort,
                    thread_source, preview
                ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
                """,
                (
                    session_id,
                    str(rollout),
                    1,
                    2,
                    "cli",
                    provider,
                    cwd,
                    f"Session {session_id}",
                    '{"type":"workspace-write"}',
                    "on-request",
                    "0.144.6",
                    "test prompt",
                    "gpt-test",
                    "high",
                    "user",
                    "test preview",
                ),
            )
        return session_id, rollout

    def db_value(
        self, query: str, parameters: tuple[object, ...] = ()
    ) -> object | None:
        with sqlite3.connect(self.db) as conn:
            row = conn.execute(query, parameters).fetchone()
        return row[0] if row else None

    def test_migrate_provider_updates_only_canonical_fields(self) -> None:
        session_id, rollout = self.add_session()
        unmanaged = rollout.with_suffix(".jsonxl")
        unmanaged.write_text(rollout.read_text(encoding="utf-8"), encoding="utf-8")

        result = self.run_cli(
            "mirage", "provider", session_id, "openai"
        )

        self.assertIn("migrated:", result.stdout)
        self.assertEqual(
            self.db_value(
                "SELECT model_provider FROM threads WHERE id=?", (session_id,)
            ),
            "openai",
        )
        objects = [
            json.loads(line)
            for line in rollout.read_text(encoding="utf-8").splitlines()
        ]
        self.assertEqual(objects[0]["payload"]["model_provider"], "openai")
        self.assertEqual(
            objects[1]["payload"]["thread_settings"]["model_provider_id"],
            "openai",
        )
        message_payload = objects[2]["payload"]
        self.assertIn("api111", message_payload["content"][0]["text"])
        self.assertEqual(
            message_payload["changes"]["/tmp/provider.py"]["model_provider"],
            "api111",
        )
        self.assertIn("api111", unmanaged.read_text(encoding="utf-8"))
        backups = list(
            (self.home / "session-manager" / "backups").glob("*.csm.zip")
        )
        self.assertEqual(len(backups), 1)

    def test_migrate_dry_run_has_no_side_effects(self) -> None:
        session_id, rollout = self.add_session()
        before = rollout.read_bytes()

        result = self.run_cli(
            "--dry-run", "mirage", "provider", session_id, "openai"
        )

        self.assertIn("dry-run", result.stdout)
        self.assertEqual(rollout.read_bytes(), before)
        self.assertEqual(
            self.db_value(
                "SELECT model_provider FROM threads WHERE id=?", (session_id,)
            ),
            "api111",
        )
        self.assertFalse((self.home / "session-manager").exists())

    def test_mirage_path_updates_only_canonical_cwd(self) -> None:
        old_cwd = str(Path(self.temp.name) / "old-project")
        new_cwd = Path(self.temp.name) / "new-project"
        new_cwd.mkdir()
        session_id, rollout = self.add_session(cwd=old_cwd)

        result = self.run_cli("mirage", "path", session_id, str(new_cwd))

        self.assertIn("migrated:", result.stdout)
        self.assertEqual(
            self.db_value("SELECT cwd FROM threads WHERE id=?", (session_id,)),
            str(new_cwd.resolve()),
        )
        objects = [json.loads(line) for line in rollout.read_text().splitlines()]
        self.assertEqual(objects[0]["payload"]["cwd"], str(new_cwd.resolve()))
        self.assertEqual(objects[3]["payload"]["cwd"], old_cwd)
        self.assertEqual(
            objects[2]["payload"]["changes"]["/tmp/provider.py"][
                "historical_cwd"
            ],
            old_cwd,
        )
        backups = list(
            (self.home / "session-manager" / "backups").glob(
                "*mirage-path*.csm.zip"
            )
        )
        self.assertEqual(len(backups), 1)

    def test_mirage_path_dry_run_and_invalid_destination(self) -> None:
        session_id, rollout = self.add_session()
        destination = Path(self.temp.name) / "destination"
        destination.mkdir()
        before = rollout.read_bytes()

        result = self.run_cli(
            "--dry-run", "mirage", "path", session_id, str(destination)
        )
        self.assertIn("dry-run", result.stdout)
        self.assertEqual(rollout.read_bytes(), before)
        self.assertEqual(
            self.db_value("SELECT cwd FROM threads WHERE id=?", (session_id,)),
            "/tmp/project",
        )
        self.assertFalse((self.home / "session-manager").exists())

        invalid = self.run_cli(
            "mirage",
            "path",
            session_id,
            str(Path(self.temp.name) / "missing"),
            expected=2,
        )
        self.assertIn("does not exist or is not a directory", invalid.stderr)

    def test_mirage_path_all_from_path(self) -> None:
        source = Path(self.temp.name) / "source"
        other = Path(self.temp.name) / "other"
        destination = Path(self.temp.name) / "destination"
        for directory in (source, other, destination):
            directory.mkdir()
        sid_a, rollout_a = self.add_session(suffix="20-00-00", cwd=str(source))
        sid_b, rollout_b = self.add_session(suffix="20-00-01", cwd=str(other))
        sid_c, rollout_c = self.add_session(suffix="20-00-02", cwd=str(source))
        with sqlite3.connect(self.db) as conn:
            conn.execute("UPDATE threads SET archived=1 WHERE id=?", (sid_c,))

        result = self.run_cli(
            "mirage",
            "path",
            "--all",
            "--from-path",
            str(source / ".." / source.name),
            "--yes",
            str(destination),
        )

        self.assertIn("1 ok", result.stdout)
        self.assertEqual(
            self.db_value("SELECT cwd FROM threads WHERE id=?", (sid_a,)),
            str(destination.resolve()),
        )
        self.assertEqual(
            self.db_value("SELECT cwd FROM threads WHERE id=?", (sid_b,)),
            str(other),
        )
        self.assertEqual(
            self.db_value("SELECT cwd FROM threads WHERE id=?", (sid_c,)),
            str(source),
        )
        self.assertIn(str(destination), rollout_a.read_text())
        self.assertNotIn(str(destination), rollout_b.read_text())
        self.assertNotIn(str(destination), rollout_c.read_text())

    def test_mirage_path_preserves_other_session_meta_and_rejects_mismatch(
        self,
    ) -> None:
        source = Path(self.temp.name) / "source"
        destination = Path(self.temp.name) / "destination"
        source.mkdir()
        destination.mkdir()
        session_id, rollout = self.add_session(cwd=str(source))
        other_id = str(uuid.uuid4())
        other_cwd = str(Path(self.temp.name) / "other")
        with rollout.open("a", encoding="utf-8") as handle:
            handle.write(
                json.dumps(
                    {
                        "timestamp": "2026-07-19T00:00:04Z",
                        "type": "session_meta",
                        "payload": {"id": other_id, "cwd": other_cwd},
                    },
                    separators=(",", ":"),
                )
                + "\n"
            )

        self.run_cli("mirage", "path", session_id, str(destination))
        objects = [json.loads(line) for line in rollout.read_text().splitlines()]
        self.assertEqual(objects[-1]["payload"]["cwd"], other_cwd)

        with sqlite3.connect(self.db) as conn:
            conn.execute(
                "UPDATE threads SET cwd=? WHERE id=?", (other_cwd, session_id)
            )
        before = rollout.read_bytes()
        failed = self.run_cli(
            "mirage", "path", session_id, str(source), expected=2
        )
        self.assertIn("SQLite/rollout cwd mismatch", failed.stderr)
        self.assertEqual(rollout.read_bytes(), before)

    def test_recursive_export_delete_import_round_trip(self) -> None:
        parent_id, parent_rollout = self.add_session(suffix="01-00-00")
        child_id, child_rollout = self.add_session(suffix="01-00-01")
        with sqlite3.connect(self.db) as conn:
            conn.execute(
                "INSERT INTO thread_spawn_edges VALUES (?, ?, ?)",
                (parent_id, child_id, "closed"),
            )
            conn.execute(
                "INSERT INTO thread_dynamic_tools VALUES (?, ?, ?, ?, ?, ?, ?)",
                (
                    child_id,
                    0,
                    "fixture_tool",
                    "fixture",
                    '{"type":"object"}',
                    0,
                    "fixture",
                ),
            )
        archive = Path(self.temp.name) / "tree.csm.zip"

        self.run_cli(
            "export",
            parent_id,
            "-o",
            str(archive),
            "--include-children",
        )
        self.run_cli("delete", parent_id, "--include-children")
        self.assertFalse(parent_rollout.exists())
        self.assertFalse(child_rollout.exists())
        self.assertEqual(
            self.db_value(
                "SELECT COUNT(*) FROM threads WHERE id IN (?, ?)",
                (parent_id, child_id),
            ),
            0,
        )

        self.run_cli("import", str(archive))

        self.assertTrue(parent_rollout.exists())
        self.assertTrue(child_rollout.exists())
        self.assertEqual(
            self.db_value(
                "SELECT COUNT(*) FROM threads WHERE id IN (?, ?)",
                (parent_id, child_id),
            ),
            2,
        )
        self.assertEqual(
            self.db_value(
                "SELECT COUNT(*) FROM thread_spawn_edges "
                "WHERE parent_thread_id=? AND child_thread_id=?",
                (parent_id, child_id),
            ),
            1,
        )
        self.assertEqual(
            self.db_value(
                "SELECT name FROM thread_dynamic_tools WHERE thread_id=?",
                (child_id,),
            ),
            "fixture_tool",
        )

    def test_single_delete_keeps_child_and_detaches_edge(self) -> None:
        parent_id, parent_rollout = self.add_session(suffix="02-00-00")
        child_id, child_rollout = self.add_session(suffix="02-00-01")
        with sqlite3.connect(self.db) as conn:
            conn.execute(
                "INSERT INTO thread_spawn_edges VALUES (?, ?, ?)",
                (parent_id, child_id, "open"),
            )

        self.run_cli("delete", parent_id)

        self.assertFalse(parent_rollout.exists())
        self.assertTrue(child_rollout.exists())
        self.assertEqual(
            self.db_value("SELECT COUNT(*) FROM threads WHERE id=?", (child_id,)),
            1,
        )
        self.assertEqual(
            self.db_value("SELECT COUNT(*) FROM thread_spawn_edges"),
            0,
        )

    def test_import_collision_requires_replace_and_can_migrate(self) -> None:
        session_id, rollout = self.add_session(suffix="03-00-00")
        archive = Path(self.temp.name) / "single.csm.zip"
        self.run_cli("export", session_id, "-o", str(archive))

        failed = self.run_cli("import", str(archive), expected=2)
        self.assertIn("Import collision", failed.stderr)

        alternate_rollout = rollout.with_name(f"alternate-{rollout.name}")
        rollout.rename(alternate_rollout)
        with sqlite3.connect(self.db) as conn:
            conn.execute(
                "UPDATE threads SET rollout_path=? WHERE id=?",
                (str(alternate_rollout), session_id),
            )

        self.run_cli(
            "import",
            str(archive),
            "--replace",
            "--provider",
            "openai",
        )
        self.assertTrue(rollout.exists())
        self.assertFalse(alternate_rollout.exists())
        self.assertEqual(
            self.db_value(
                "SELECT model_provider FROM threads WHERE id=?", (session_id,)
            ),
            "openai",
        )
        self.assertIn(
            '"model_provider":"openai"',
            rollout.read_text(encoding="utf-8"),
        )
        replacement_backups = list(
            (self.home / "session-manager" / "backups").glob(
                "*import-replace*.csm.zip"
            )
        )
        self.assertEqual(len(replacement_backups), 1)

    def test_invalid_archive_and_unknown_provider_are_rejected(self) -> None:
        session_id, _ = self.add_session()
        unknown = self.run_cli(
            "mirage", "provider", session_id, "missing-provider", expected=2
        )
        self.assertIn("not configured", unknown.stderr)

        broken = Path(self.temp.name) / "broken.csm.zip"
        with zipfile.ZipFile(broken, "w") as archive:
            archive.writestr("manifest.json", b"{}")
        invalid = self.run_cli("import", str(broken), expected=2)
        self.assertIn("Unsupported archive format", invalid.stderr)

    def test_list_basic(self) -> None:
        sid_a, _ = self.add_session(suffix="10-00-00", provider="api111")
        sid_b, _ = self.add_session(suffix="10-00-01", provider="openai")
        sid_c, _ = self.add_session(suffix="10-00-02", provider="api111")
        # Archive sid_c
        with sqlite3.connect(self.db) as conn:
            conn.execute(
                "UPDATE threads SET archived=1, archived_at=3 WHERE id=?",
                (sid_c,),
            )

        result = self.run_cli("list")
        self.assertIn(sid_a[:8], result.stdout)
        self.assertIn(sid_b[:8], result.stdout)
        self.assertNotIn(sid_c[:8], result.stdout)
        self.assertIn("active session(s)", result.stdout)

        result_all = self.run_cli("list", "--all")
        self.assertIn(sid_c[:8], result_all.stdout)
        self.assertIn("archived", result_all.stdout)

        result_prov = self.run_cli("list", "--provider", "openai")
        self.assertIn(sid_b[:8], result_prov.stdout)
        self.assertNotIn(sid_a[:8], result_prov.stdout)

        result_json = self.run_cli("list", "--json")
        parsed = json.loads(result_json.stdout)
        ids = [item["id"] for item in parsed]
        self.assertIn(sid_a, ids)
        self.assertIn(sid_b, ids)
        self.assertNotIn(sid_c, ids)

    def test_mirage_provider_all(self) -> None:
        sid_a, ra = self.add_session(suffix="11-00-00", provider="api111")
        sid_b, rb = self.add_session(suffix="11-00-01", provider="api111")
        sid_c, rc = self.add_session(suffix="11-00-02", provider="api111")

        result = self.run_cli(
            "mirage", "provider", "--all", "--yes", "openai"
        )

        self.assertIn("3 ok", result.stdout)
        self.assertEqual(
            self.db_value(
                "SELECT model_provider FROM threads WHERE id=?", (sid_a,)
            ),
            "openai",
        )
        self.assertEqual(
            self.db_value(
                "SELECT model_provider FROM threads WHERE id=?", (sid_b,)
            ),
            "openai",
        )
        self.assertEqual(
            self.db_value(
                "SELECT model_provider FROM threads WHERE id=?", (sid_c,)
            ),
            "openai",
        )
        for rollout_path in (ra, rb, rc):
            scan_data = rollout_path.read_bytes()
            scan = manager.scan_rollout_bytes(scan_data, None)
            self.assertEqual(set(scan.providers), {"openai"})

    def test_mirage_provider_all_from(self) -> None:
        sid_a, ra = self.add_session(suffix="12-00-00", provider="api111")
        sid_b, rb = self.add_session(suffix="12-00-01", provider="custom")
        sid_c, rc = self.add_session(suffix="12-00-02", provider="api111")

        result = self.run_cli(
            "mirage", "provider", "--all", "--from-provider",
            "api111", "--yes", "openai",
        )

        self.assertIn("2 ok", result.stdout)
        self.assertEqual(
            self.db_value(
                "SELECT model_provider FROM threads WHERE id=?", (sid_a,)
            ),
            "openai",
        )
        self.assertEqual(
            self.db_value(
                "SELECT model_provider FROM threads WHERE id=?", (sid_c,)
            ),
            "openai",
        )
        # sid_b should remain custom
        self.assertEqual(
            self.db_value(
                "SELECT model_provider FROM threads WHERE id=?", (sid_b,)
            ),
            "custom",
        )

    def test_mirage_provider_all_skip_already_target(self) -> None:
        sid_a, _ = self.add_session(suffix="13-00-00", provider="openai")
        sid_b, _ = self.add_session(suffix="13-00-01", provider="openai")

        result = self.run_cli(
            "mirage", "provider", "--all", "--yes", "openai"
        )

        self.assertIn("all sessions already use the target provider", result.stdout)
        # Verify nothing changed
        self.assertEqual(
            self.db_value(
                "SELECT model_provider FROM threads WHERE id=?", (sid_a,)
            ),
            "openai",
        )

    def test_list_no_sessions(self) -> None:
        result = self.run_cli("list")
        self.assertIn("(no sessions found)", result.stdout)


if __name__ == "__main__":
    unittest.main()
