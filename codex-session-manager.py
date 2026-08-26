#!/usr/bin/env python3
"""Manage Codex sessions across rollout JSONL files and the state SQLite DB."""

from __future__ import annotations

import argparse
import contextlib
import datetime as dt
import fcntl
import hashlib
import json
import os
import re
import sqlite3
import stat
import sys
import tempfile
try:
    import tomllib
except ModuleNotFoundError:
    import tomli as tomllib
import uuid
import zipfile
from collections import deque
from dataclasses import dataclass
from pathlib import Path, PurePosixPath
from typing import Any, Iterable, Iterator, Sequence


TOOL_VERSION = "1.1.0"
ARCHIVE_FORMAT = "codex-session-manager"
ARCHIVE_VERSION = 1
STATE_DB_RE = re.compile(r"^state_(\d+)\.sqlite$")
MAX_ARCHIVE_BYTES = 8 * 1024 * 1024 * 1024
MAX_JSON_MEMBER_BYTES = 64 * 1024 * 1024


class SessionManagerError(RuntimeError):
    """Expected user-facing failure."""


@dataclass(frozen=True)
class SessionRecord:
    session_id: str
    row: dict[str, Any]
    rollout_path: Path


@dataclass
class ArchiveBundle:
    path: Path
    manifest: dict[str, Any]
    sqlite_data: dict[str, list[dict[str, Any]]]
    rollouts: dict[str, bytes]


@dataclass(frozen=True)
class RolloutScan:
    session_id: str
    providers: tuple[str, ...]
    provider_locations: int
    lines: int


@dataclass
class RollbackFile:
    destination: Path
    original: Path | None


def utc_now() -> str:
    return dt.datetime.now(dt.UTC).isoformat().replace("+00:00", "Z")


def timestamp_slug() -> str:
    return dt.datetime.now().strftime("%Y%m%d-%H%M%S-%f")


def json_bytes(value: Any) -> bytes:
    return (
        json.dumps(value, ensure_ascii=False, sort_keys=True, separators=(",", ":"))
        + "\n"
    ).encode("utf-8")


def sha256_bytes(data: bytes) -> str:
    return hashlib.sha256(data).hexdigest()


def sha256_file(path: Path) -> str:
    digest = hashlib.sha256()
    with path.open("rb") as handle:
        for chunk in iter(lambda: handle.read(1024 * 1024), b""):
            digest.update(chunk)
    return digest.hexdigest()


def normalize_session_id(value: str) -> str:
    try:
        parsed = uuid.UUID(value)
    except ValueError as exc:
        raise SessionManagerError(f"Invalid session ID: {value}") from exc
    normalized = str(parsed)
    if value.lower() != normalized:
        raise SessionManagerError(
            f"Session ID must use canonical UUID form: {normalized}"
        )
    return normalized


def resolve_codex_home(value: str | None) -> Path:
    if value:
        home = Path(value).expanduser()
    elif os.environ.get("CODEX_HOME"):
        home = Path(os.environ["CODEX_HOME"]).expanduser()
    else:
        home = Path.home() / ".codex"
    home = home.resolve()
    if not home.is_dir():
        raise SessionManagerError(f"Codex home does not exist: {home}")
    return home


def quote_identifier(value: str) -> str:
    return '"' + value.replace('"', '""') + '"'


def table_exists(conn: sqlite3.Connection, table: str) -> bool:
    row = conn.execute(
        "SELECT 1 FROM sqlite_master WHERE type='table' AND name=?", (table,)
    ).fetchone()
    return row is not None


def table_info(conn: sqlite3.Connection, table: str) -> list[sqlite3.Row]:
    if not table_exists(conn, table):
        return []
    return list(conn.execute(f"PRAGMA table_info({quote_identifier(table)})"))


def connect_db(path: Path, *, readonly: bool = False) -> sqlite3.Connection:
    if readonly:
        uri = f"file:{path.as_posix()}?mode=ro"
        conn = sqlite3.connect(uri, uri=True)
    else:
        conn = sqlite3.connect(path)
    conn.row_factory = sqlite3.Row
    conn.execute("PRAGMA busy_timeout=5000")
    conn.execute("PRAGMA foreign_keys=ON")
    return conn


def is_state_db(path: Path) -> bool:
    try:
        with connect_db(path, readonly=True) as conn:
            return table_exists(conn, "threads")
    except sqlite3.Error:
        return False


def state_db_candidates(codex_home: Path) -> list[Path]:
    candidates: list[tuple[int, Path]] = []
    for path in codex_home.iterdir():
        match = STATE_DB_RE.fullmatch(path.name)
        if match and path.is_file() and is_state_db(path):
            candidates.append((int(match.group(1)), path.resolve()))
    return [path for _, path in sorted(candidates, reverse=True)]


def discover_state_db(
    codex_home: Path,
    explicit: str | None,
    *,
    session_id: str | None = None,
    for_import: bool = False,
) -> Path:
    if explicit:
        path = Path(explicit).expanduser().resolve()
        if not path.is_file() or not is_state_db(path):
            raise SessionManagerError(f"Not a Codex state database: {path}")
        if session_id and not for_import:
            with connect_db(path, readonly=True) as conn:
                if (
                    conn.execute(
                        "SELECT 1 FROM threads WHERE id=?", (session_id,)
                    ).fetchone()
                    is None
                ):
                    raise SessionManagerError(
                        f"Session {session_id} is not indexed by {path}"
                    )
        return path

    candidates = state_db_candidates(codex_home)
    if not candidates:
        raise SessionManagerError(
            f"No state_<number>.sqlite database with a threads table in {codex_home}"
        )
    if session_id and not for_import:
        matches: list[Path] = []
        for path in candidates:
            with connect_db(path, readonly=True) as conn:
                if conn.execute(
                    "SELECT 1 FROM threads WHERE id=?", (session_id,)
                ).fetchone():
                    matches.append(path)
        if not matches:
            raise SessionManagerError(
                f"Session {session_id} was not found in any active state database"
            )
        if len(matches) > 1:
            joined = ", ".join(str(item) for item in matches)
            raise SessionManagerError(
                f"Session is present in multiple databases; use --state-db: {joined}"
            )
        return matches[0]
    return candidates[0]


def fetch_session(conn: sqlite3.Connection, session_id: str) -> SessionRecord:
    row = conn.execute("SELECT * FROM threads WHERE id=?", (session_id,)).fetchone()
    if row is None:
        raise SessionManagerError(f"Session is not indexed: {session_id}")
    data = dict(row)
    rollout = Path(str(data["rollout_path"])).expanduser().resolve()
    if not rollout.is_file():
        raise SessionManagerError(
            f"Indexed rollout does not exist for {session_id}: {rollout}"
        )
    return SessionRecord(session_id, data, rollout)


def collect_session_ids(
    conn: sqlite3.Connection, root_id: str, include_children: bool
) -> list[str]:
    fetch_session(conn, root_id)
    if not include_children or not table_exists(conn, "thread_spawn_edges"):
        return [root_id]

    selected: list[str] = []
    seen: set[str] = set()
    queue: deque[str] = deque([root_id])
    while queue:
        current = queue.popleft()
        if current in seen:
            continue
        seen.add(current)
        if conn.execute("SELECT 1 FROM threads WHERE id=?", (current,)).fetchone():
            selected.append(current)
        children = conn.execute(
            "SELECT child_thread_id FROM thread_spawn_edges "
            "WHERE parent_thread_id=? ORDER BY child_thread_id",
            (current,),
        )
        queue.extend(str(row[0]) for row in children)
    return selected


def rows_for_ids(
    conn: sqlite3.Connection, table: str, column: str, ids: Sequence[str]
) -> list[dict[str, Any]]:
    if not ids or not table_exists(conn, table):
        return []
    placeholders = ",".join("?" for _ in ids)
    query = (
        f"SELECT * FROM {quote_identifier(table)} "
        f"WHERE {quote_identifier(column)} IN ({placeholders})"
    )
    return [dict(row) for row in conn.execute(query, tuple(ids))]


def relationship_rows(
    conn: sqlite3.Connection, ids: Sequence[str]
) -> list[dict[str, Any]]:
    if not ids or not table_exists(conn, "thread_spawn_edges"):
        return []
    placeholders = ",".join("?" for _ in ids)
    query = (
        "SELECT * FROM thread_spawn_edges "
        f"WHERE parent_thread_id IN ({placeholders}) "
        f"OR child_thread_id IN ({placeholders}) "
        "ORDER BY parent_thread_id, child_thread_id"
    )
    return [
        dict(row)
        for row in conn.execute(query, (*tuple(ids), *tuple(ids)))
    ]


def external_job_assignments(
    conn: sqlite3.Connection, ids: Sequence[str]
) -> list[dict[str, Any]]:
    if not ids or not table_exists(conn, "agent_job_items"):
        return []
    columns = {str(row["name"]) for row in table_info(conn, "agent_job_items")}
    if "assigned_thread_id" not in columns:
        return []
    placeholders = ",".join("?" for _ in ids)
    return [
        dict(row)
        for row in conn.execute(
            "SELECT job_id, item_id, assigned_thread_id FROM agent_job_items "
            f"WHERE assigned_thread_id IN ({placeholders})",
            tuple(ids),
        )
    ]


def find_unmanaged_copies(
    codex_home: Path, session_id: str, canonical: Iterable[Path]
) -> list[Path]:
    canonical_set = {item.resolve() for item in canonical}
    matches: list[Path] = []
    for directory in (
        codex_home / "sessions",
        codex_home / "archived_sessions",
        codex_home,
    ):
        if not directory.exists():
            continue
        iterator = (
            directory.rglob(f"*{session_id}*")
            if directory != codex_home
            else directory.glob(f"*{session_id}*")
        )
        for path in iterator:
            if path.is_file() and path.resolve() not in canonical_set:
                matches.append(path.resolve())
    return sorted(set(matches))


def _walk_provider_locations(obj: dict[str, Any]) -> Iterator[tuple[str, str]]:
    payload = obj.get("payload")
    if not isinstance(payload, dict):
        return
    if isinstance(payload.get("model_provider"), str):
        yield "payload.model_provider", payload["model_provider"]
    settings = payload.get("thread_settings")
    if isinstance(settings, dict) and isinstance(
        settings.get("model_provider_id"), str
    ):
        yield (
            "payload.thread_settings.model_provider_id",
            settings["model_provider_id"],
        )


def scan_rollout_bytes(data: bytes, expected_id: str | None = None) -> RolloutScan:
    session_ids: list[str] = []
    providers: list[str] = []
    locations = 0
    lines = 0
    for line_number, raw_line in enumerate(data.splitlines(), 1):
        if not raw_line.strip():
            raise SessionManagerError(f"Blank JSONL line at {line_number}")
        try:
            obj = json.loads(raw_line)
        except (json.JSONDecodeError, UnicodeDecodeError) as exc:
            raise SessionManagerError(
                f"Invalid rollout JSON at line {line_number}: {exc}"
            ) from exc
        if not isinstance(obj, dict):
            raise SessionManagerError(
                f"Rollout line {line_number} is not a JSON object"
            )
        lines += 1
        if obj.get("type") == "session_meta":
            payload = obj.get("payload")
            if isinstance(payload, dict):
                candidate = payload.get("id") or payload.get("session_id")
                if isinstance(candidate, str):
                    try:
                        normalized_candidate = normalize_session_id(candidate)
                    except SessionManagerError:
                        continue
                    session_ids.append(normalized_candidate)
        for _, provider in _walk_provider_locations(obj):
            providers.append(provider)
            locations += 1
    if not session_ids:
        raise SessionManagerError("Rollout has no session_meta ID")

    # Resolve primary session ID.
    # If expected_id is given, use the matching occurrence (continuation-safe).
    # Otherwise use the last session_meta, which is the canonical ID of the file.
    if expected_id is not None:
        matching = [sid for sid in session_ids if sid == expected_id]
        if not matching:
            raise SessionManagerError(
                f"Rollout session IDs {session_ids} do not include "
                f"expected {expected_id}"
            )
        session_id = expected_id
    else:
        session_id = session_ids[-1]

    return RolloutScan(
        session_id=session_id,
        providers=tuple(providers),
        provider_locations=locations,
        lines=lines,
    )


def scan_rollout_file(path: Path, expected_id: str | None = None) -> RolloutScan:
    return scan_rollout_bytes(path.read_bytes(), expected_id)


def rewrite_rollout_provider_bytes(
    data: bytes, expected_id: str, new_provider: str
) -> tuple[bytes, int, set[str]]:
    # Validate the file is well-formed and contains expected_id.
    # scan_rollout_bytes now accepts continuation files (multiple
    # session_meta lines) as long as expected_id is present.
    scan_rollout_bytes(data, expected_id)
    output: list[bytes] = []
    changed = 0
    old_values: set[str] = set()
    for line_number, raw_with_end in enumerate(data.splitlines(keepends=True), 1):
        if raw_with_end.endswith(b"\r\n"):
            body, ending = raw_with_end[:-2], b"\r\n"
        elif raw_with_end.endswith(b"\n"):
            body, ending = raw_with_end[:-1], b"\n"
        else:
            body, ending = raw_with_end, b""
        try:
            obj = json.loads(body)
        except (json.JSONDecodeError, UnicodeDecodeError) as exc:
            raise SessionManagerError(
                f"Invalid rollout JSON at line {line_number}: {exc}"
            ) from exc
        payload = obj.get("payload") if isinstance(obj, dict) else None
        line_changed = False
        if isinstance(payload, dict):
            current = payload.get("model_provider")
            if isinstance(current, str):
                old_values.add(current)
                if current != new_provider:
                    payload["model_provider"] = new_provider
                    changed += 1
                    line_changed = True
            settings = payload.get("thread_settings")
            if isinstance(settings, dict):
                current = settings.get("model_provider_id")
                if isinstance(current, str):
                    old_values.add(current)
                    if current != new_provider:
                        settings["model_provider_id"] = new_provider
                        changed += 1
                        line_changed = True
        if line_changed:
            output.append(
                json.dumps(
                    obj, ensure_ascii=False, separators=(",", ":")
                ).encode("utf-8")
                + ending
            )
        else:
            output.append(raw_with_end)
    rewritten = b"".join(output)
    scan_after = scan_rollout_bytes(rewritten, expected_id)
    if (
        scan_after.provider_locations == 0
        or set(scan_after.providers) != {new_provider}
    ):
        raise SessionManagerError(
            "Provider rewrite did not converge every canonical provider field"
        )
    return rewritten, changed, old_values


def normalize_working_directory(value: str, *, must_exist: bool) -> str:
    if not value or not value.strip():
        raise SessionManagerError("Working directory must be a non-empty path")
    path = Path(value).expanduser().resolve()
    if must_exist and not path.is_dir():
        raise SessionManagerError(
            f"Working directory does not exist or is not a directory: {path}"
        )
    return str(path)


def _session_meta_id(obj: dict[str, Any]) -> str | None:
    if obj.get("type") != "session_meta":
        return None
    payload = obj.get("payload")
    if not isinstance(payload, dict):
        return None
    candidate = payload.get("id") or payload.get("session_id")
    if not isinstance(candidate, str):
        return None
    try:
        return normalize_session_id(candidate)
    except SessionManagerError:
        return None


def rollout_session_cwds(data: bytes, expected_id: str) -> tuple[str, ...]:
    scan_rollout_bytes(data, expected_id)
    values: list[str] = []
    for line_number, raw_line in enumerate(data.splitlines(), 1):
        try:
            obj = json.loads(raw_line)
        except (json.JSONDecodeError, UnicodeDecodeError) as exc:
            raise SessionManagerError(
                f"Invalid rollout JSON at line {line_number}: {exc}"
            ) from exc
        if isinstance(obj, dict) and _session_meta_id(obj) == expected_id:
            payload = obj.get("payload")
            cwd = payload.get("cwd") if isinstance(payload, dict) else None
            if isinstance(cwd, str):
                values.append(cwd)
    if not values:
        raise SessionManagerError(
            f"Rollout has no canonical cwd for session {expected_id}"
        )
    return tuple(values)


def rewrite_rollout_cwd_bytes(
    data: bytes, expected_id: str, new_cwd: str
) -> tuple[bytes, int, set[str]]:
    old_values = set(rollout_session_cwds(data, expected_id))
    output: list[bytes] = []
    changed = 0
    for line_number, raw_with_end in enumerate(data.splitlines(keepends=True), 1):
        if raw_with_end.endswith(b"\r\n"):
            body, ending = raw_with_end[:-2], b"\r\n"
        elif raw_with_end.endswith(b"\n"):
            body, ending = raw_with_end[:-1], b"\n"
        else:
            body, ending = raw_with_end, b""
        try:
            obj = json.loads(body)
        except (json.JSONDecodeError, UnicodeDecodeError) as exc:
            raise SessionManagerError(
                f"Invalid rollout JSON at line {line_number}: {exc}"
            ) from exc
        line_changed = False
        if isinstance(obj, dict) and _session_meta_id(obj) == expected_id:
            payload = obj.get("payload")
            if isinstance(payload, dict) and payload.get("cwd") != new_cwd:
                payload["cwd"] = new_cwd
                changed += 1
                line_changed = True
        if line_changed:
            output.append(
                json.dumps(obj, ensure_ascii=False, separators=(",", ":")).encode(
                    "utf-8"
                )
                + ending
            )
        else:
            output.append(raw_with_end)
    rewritten = b"".join(output)
    if set(rollout_session_cwds(rewritten, expected_id)) != {new_cwd}:
        raise SessionManagerError(
            "Working-directory rewrite did not converge every canonical cwd field"
        )
    return rewritten, changed, old_values


def validate_provider(codex_home: Path, provider: str) -> None:
    if not provider or provider.strip() != provider:
        raise SessionManagerError("Provider ID must be a non-empty trimmed string")
    if provider == "openai":
        return
    config_path = codex_home / "config.toml"
    if not config_path.is_file():
        raise SessionManagerError(
            f"Provider {provider!r} is not built in and config.toml is missing"
        )
    try:
        data = tomllib.loads(config_path.read_text(encoding="utf-8"))
    except (OSError, tomllib.TOMLDecodeError) as exc:
        raise SessionManagerError(f"Cannot read {config_path}: {exc}") from exc
    providers = data.get("model_providers", {})
    if not isinstance(providers, dict) or provider not in providers:
        raise SessionManagerError(
            f"Provider {provider!r} is not configured under "
            f"[model_providers.{provider}] in {config_path}"
        )


def safe_relative_rollout(codex_home: Path, path: Path) -> str:
    try:
        relative = path.resolve().relative_to(codex_home.resolve())
    except ValueError as exc:
        raise SessionManagerError(
            f"Rollout path is outside Codex home and cannot be archived safely: {path}"
        ) from exc
    pure = PurePosixPath(relative.as_posix())
    if pure.is_absolute() or ".." in pure.parts:
        raise SessionManagerError(f"Unsafe rollout path: {relative}")
    return pure.as_posix()


def archive_payload(
    codex_home: Path,
    conn: sqlite3.Connection,
    root_id: str,
    ids: Sequence[str],
    state_db: Path,
    operation: str,
) -> tuple[dict[str, Any], dict[str, bytes]]:
    records = [fetch_session(conn, session_id) for session_id in ids]
    members: dict[str, bytes] = {}
    rollout_index: dict[str, dict[str, Any]] = {}
    for record in records:
        data = record.rollout_path.read_bytes()
        scan = scan_rollout_bytes(data, record.session_id)
        member = f"rollouts/{record.session_id}.jsonl"
        members[member] = data
        rollout_index[record.session_id] = {
            "member": member,
            "relative_path": safe_relative_rollout(codex_home, record.rollout_path),
            "providers": sorted(set(scan.providers)),
            "provider_locations": scan.provider_locations,
        }

    sqlite_data = {
        "threads": [record.row for record in records],
        "thread_dynamic_tools": rows_for_ids(
            conn, "thread_dynamic_tools", "thread_id", ids
        ),
        "thread_spawn_edges": relationship_rows(conn, ids),
        "external_job_assignments": external_job_assignments(conn, ids),
    }
    sqlite_member = "metadata/sqlite.json"
    members[sqlite_member] = json_bytes(sqlite_data)
    member_metadata = {
        name: {"sha256": sha256_bytes(data), "size": len(data)}
        for name, data in sorted(members.items())
    }
    manifest = {
        "format": ARCHIVE_FORMAT,
        "format_version": ARCHIVE_VERSION,
        "tool_version": TOOL_VERSION,
        "created_at": utc_now(),
        "operation": operation,
        "root_session_id": root_id,
        "session_ids": list(ids),
        "source": {
            "state_db": state_db.name,
            "sqlite_version": sqlite3.sqlite_version,
            "threads_columns": [
                dict(row) for row in table_info(conn, "threads")
            ],
        },
        "rollouts": rollout_index,
        "sqlite_member": sqlite_member,
        "members": member_metadata,
    }
    return manifest, members


def write_archive(
    output: Path, manifest: dict[str, Any], members: dict[str, bytes]
) -> None:
    output = output.expanduser().resolve()
    output.parent.mkdir(parents=True, exist_ok=True)
    temp_path: Path | None = None
    try:
        with tempfile.NamedTemporaryFile(
            prefix=f".{output.name}.",
            suffix=".tmp",
            dir=output.parent,
            delete=False,
        ) as temp:
            temp_path = Path(temp.name)
        with zipfile.ZipFile(
            temp_path, "w", compression=zipfile.ZIP_DEFLATED, compresslevel=6
        ) as archive:
            archive.writestr("manifest.json", json_bytes(manifest))
            for name, data in sorted(members.items()):
                archive.writestr(name, data)
        with temp_path.open("rb") as handle:
            os.fsync(handle.fileno())
        os.replace(temp_path, output)
        temp_path = None
    finally:
        if temp_path and temp_path.exists():
            temp_path.unlink()


def create_archive(
    output: Path,
    codex_home: Path,
    state_db: Path,
    root_id: str,
    ids: Sequence[str],
    operation: str,
) -> Path:
    with connect_db(state_db, readonly=True) as conn:
        manifest, members = archive_payload(
            codex_home, conn, root_id, ids, state_db, operation
        )
    write_archive(output, manifest, members)
    validate_archive(output)
    return output.resolve()


def validate_member_name(name: str) -> None:
    pure = PurePosixPath(name)
    if not name or pure.is_absolute() or ".." in pure.parts or "\\" in name:
        raise SessionManagerError(f"Unsafe archive member path: {name!r}")


def validate_archive(path: Path) -> ArchiveBundle:
    path = path.expanduser().resolve()
    if not path.is_file():
        raise SessionManagerError(f"Archive does not exist: {path}")
    try:
        with zipfile.ZipFile(path, "r") as archive:
            infos = archive.infolist()
            names = [info.filename for info in infos]
            if len(names) != len(set(names)):
                raise SessionManagerError("Archive contains duplicate member names")
            for name in names:
                validate_member_name(name)
            total_size = sum(info.file_size for info in infos)
            if total_size > MAX_ARCHIVE_BYTES:
                raise SessionManagerError(
                    f"Archive expands to more than {MAX_ARCHIVE_BYTES} bytes"
                )
            if "manifest.json" not in names:
                raise SessionManagerError("Archive has no manifest.json")
            manifest_info = archive.getinfo("manifest.json")
            if manifest_info.file_size > MAX_JSON_MEMBER_BYTES:
                raise SessionManagerError("Archive manifest is too large")
            manifest = json.loads(archive.read("manifest.json"))
            if not isinstance(manifest, dict):
                raise SessionManagerError("Archive manifest is not an object")
            if manifest.get("format") != ARCHIVE_FORMAT:
                raise SessionManagerError("Unsupported archive format")
            if manifest.get("format_version") != ARCHIVE_VERSION:
                raise SessionManagerError(
                    f"Unsupported archive version: "
                    f"{manifest.get('format_version')}"
                )
            member_meta = manifest.get("members")
            if not isinstance(member_meta, dict):
                raise SessionManagerError("Archive has no member checksum map")
            member_bytes: dict[str, bytes] = {}
            for name, expected in member_meta.items():
                if not isinstance(name, str) or name not in names:
                    raise SessionManagerError(
                        f"Manifest references missing member: {name!r}"
                    )
                if not isinstance(expected, dict):
                    raise SessionManagerError(
                        f"Invalid checksum metadata for {name}"
                    )
                data = archive.read(name)
                if len(data) != expected.get("size"):
                    raise SessionManagerError(f"Size mismatch for {name}")
                if sha256_bytes(data) != expected.get("sha256"):
                    raise SessionManagerError(f"SHA-256 mismatch for {name}")
                member_bytes[name] = data
    except (OSError, zipfile.BadZipFile, json.JSONDecodeError) as exc:
        if isinstance(exc, SessionManagerError):
            raise
        raise SessionManagerError(f"Invalid archive {path}: {exc}") from exc

    sqlite_member = manifest.get("sqlite_member")
    if not isinstance(sqlite_member, str) or sqlite_member not in member_bytes:
        raise SessionManagerError("Archive SQLite metadata member is missing")
    if len(member_bytes[sqlite_member]) > MAX_JSON_MEMBER_BYTES:
        raise SessionManagerError("Archive SQLite metadata is too large")
    try:
        sqlite_data = json.loads(member_bytes[sqlite_member])
    except json.JSONDecodeError as exc:
        raise SessionManagerError("Archive SQLite metadata is invalid JSON") from exc
    if not isinstance(sqlite_data, dict):
        raise SessionManagerError("Archive SQLite metadata is not an object")
    required_tables = {
        "threads",
        "thread_dynamic_tools",
        "thread_spawn_edges",
        "external_job_assignments",
    }
    if not required_tables.issubset(sqlite_data):
        raise SessionManagerError("Archive SQLite metadata is incomplete")
    for key in required_tables:
        if not isinstance(sqlite_data[key], list):
            raise SessionManagerError(f"Archive {key} rows are not a list")

    ids = manifest.get("session_ids")
    rollout_meta = manifest.get("rollouts")
    if (
        not isinstance(ids, list)
        or not ids
        or not all(isinstance(item, str) for item in ids)
        or not isinstance(rollout_meta, dict)
    ):
        raise SessionManagerError("Archive session index is invalid")
    normalized_ids = [normalize_session_id(item) for item in ids]
    if len(normalized_ids) != len(set(normalized_ids)):
        raise SessionManagerError("Archive repeats a session ID")
    root_id = manifest.get("root_session_id")
    if (
        not isinstance(root_id, str)
        or normalize_session_id(root_id) not in normalized_ids
    ):
        raise SessionManagerError(
            "Archive root_session_id is not one of its session IDs"
        )
    rollouts: dict[str, bytes] = {}
    for session_id in normalized_ids:
        entry = rollout_meta.get(session_id)
        if not isinstance(entry, dict) or not isinstance(entry.get("member"), str):
            raise SessionManagerError(
                f"Archive has no rollout metadata for {session_id}"
            )
        member = entry["member"]
        if member not in member_bytes:
            raise SessionManagerError(
                f"Archive rollout member is missing for {session_id}"
            )
        scan_rollout_bytes(member_bytes[member], session_id)
        rollouts[session_id] = member_bytes[member]
    thread_ids = {
        row.get("id")
        for row in sqlite_data["threads"]
        if isinstance(row, dict)
    }
    if thread_ids != set(normalized_ids):
        raise SessionManagerError(
            "Archive threads rows do not match the manifest session IDs"
        )
    return ArchiveBundle(path, manifest, sqlite_data, rollouts)


def archive_destination(
    codex_home: Path, category: str, operation: str, root_id: str
) -> Path:
    directory = codex_home / "session-manager" / category
    filename = f"{timestamp_slug()}-{operation}-{root_id}.csm.zip"
    return directory / filename


@contextlib.contextmanager
def tool_lock(codex_home: Path) -> Iterator[None]:
    path = codex_home / ".session-manager.lock"
    handle = path.open("a+", encoding="utf-8")
    try:
        fcntl.flock(handle.fileno(), fcntl.LOCK_EX)
        yield
    finally:
        fcntl.flock(handle.fileno(), fcntl.LOCK_UN)
        handle.close()


def open_processes_for(path: Path) -> list[int]:
    if not Path("/proc").is_dir():
        return []
    target = path.resolve()
    found: list[int] = []
    own_pid = os.getpid()
    for proc in Path("/proc").iterdir():
        if not proc.name.isdigit() or int(proc.name) == own_pid:
            continue
        fd_dir = proc / "fd"
        try:
            descriptors = list(fd_dir.iterdir())
        except (FileNotFoundError, PermissionError):
            continue
        for descriptor in descriptors:
            try:
                if descriptor.resolve() == target:
                    found.append(int(proc.name))
                    break
            except (FileNotFoundError, PermissionError, OSError):
                continue
    return sorted(found)


def refuse_open_rollouts(paths: Iterable[Path]) -> None:
    for path in paths:
        pids = open_processes_for(path)
        if pids:
            raise SessionManagerError(
                f"Rollout is open by process(es) {pids}; close the target Codex "
                f"session before modifying it: {path}"
            )


def stage_bytes(destination: Path, data: bytes) -> Path:
    destination.parent.mkdir(parents=True, exist_ok=True)
    with tempfile.NamedTemporaryFile(
        prefix=f".{destination.name}.",
        suffix=".tmp",
        dir=destination.parent,
        delete=False,
    ) as handle:
        handle.write(data)
        handle.flush()
        os.fsync(handle.fileno())
        temp = Path(handle.name)
    if destination.exists():
        os.chmod(temp, stat.S_IMODE(destination.stat().st_mode))
    return temp


def install_staged_files(
    staged: dict[Path, Path],
) -> list[RollbackFile]:
    rollbacks: list[RollbackFile] = []
    try:
        for destination, temp in staged.items():
            original: Path | None = None
            if destination.exists():
                original = destination.with_name(
                    f".{destination.name}.rollback-{uuid.uuid4().hex}"
                )
                os.replace(destination, original)
            os.replace(temp, destination)
            rollbacks.append(RollbackFile(destination, original))
        return rollbacks
    except Exception:
        restore_installed_files(rollbacks)
        for temp in staged.values():
            if temp.exists():
                temp.unlink()
        raise


def restore_installed_files(rollbacks: Sequence[RollbackFile]) -> None:
    for item in reversed(rollbacks):
        if item.destination.exists():
            item.destination.unlink()
        if item.original and item.original.exists():
            os.replace(item.original, item.destination)


def finalize_installed_files(rollbacks: Sequence[RollbackFile]) -> None:
    for item in rollbacks:
        if item.original and item.original.exists():
            item.original.unlink()


def remove_rollouts_with_rollback(paths: Sequence[Path]) -> list[RollbackFile]:
    rollbacks: list[RollbackFile] = []
    try:
        for path in paths:
            original = path.with_name(
                f".{path.name}.rollback-{uuid.uuid4().hex}"
            )
            os.replace(path, original)
            rollbacks.append(RollbackFile(path, original))
        return rollbacks
    except Exception:
        restore_removed_rollouts(rollbacks)
        raise


def restore_removed_rollouts(rollbacks: Sequence[RollbackFile]) -> None:
    for item in reversed(rollbacks):
        if item.original and item.original.exists():
            os.replace(item.original, item.destination)


def finalize_removed_rollouts(rollbacks: Sequence[RollbackFile]) -> None:
    for item in rollbacks:
        if item.original and item.original.exists():
            item.original.unlink()


def insert_row_dynamic(
    conn: sqlite3.Connection,
    table: str,
    source: dict[str, Any],
    overrides: dict[str, Any] | None = None,
) -> None:
    info = table_info(conn, table)
    if not info:
        raise SessionManagerError(f"Target database has no table {table}")
    values = dict(source)
    if overrides:
        values.update(overrides)
    target_names = [str(row["name"]) for row in info]
    selected = [name for name in target_names if name in values]
    for column in info:
        name = str(column["name"])
        required = (
            bool(column["notnull"])
            and column["dflt_value"] is None
            and not bool(column["pk"])
        )
        if required and name not in values:
            raise SessionManagerError(
                f"Archive cannot satisfy required {table}.{name}"
            )
    if not selected:
        raise SessionManagerError(f"No compatible columns for table {table}")
    columns = ",".join(quote_identifier(name) for name in selected)
    placeholders = ",".join("?" for _ in selected)
    conn.execute(
        f"INSERT INTO {quote_identifier(table)} ({columns}) "
        f"VALUES ({placeholders})",
        tuple(values[name] for name in selected),
    )


def delete_sqlite_state(conn: sqlite3.Connection, ids: Sequence[str]) -> None:
    if not ids:
        return
    placeholders = ",".join("?" for _ in ids)
    params = tuple(ids)
    if table_exists(conn, "thread_dynamic_tools"):
        conn.execute(
            f"DELETE FROM thread_dynamic_tools "
            f"WHERE thread_id IN ({placeholders})",
            params,
        )
    if table_exists(conn, "thread_spawn_edges"):
        conn.execute(
            f"DELETE FROM thread_spawn_edges "
            f"WHERE parent_thread_id IN ({placeholders}) "
            f"OR child_thread_id IN ({placeholders})",
            (*params, *params),
        )
    if table_exists(conn, "agent_job_items"):
        columns = {str(row["name"]) for row in table_info(conn, "agent_job_items")}
        if "assigned_thread_id" in columns:
            conn.execute(
                f"UPDATE agent_job_items SET assigned_thread_id=NULL "
                f"WHERE assigned_thread_id IN ({placeholders})",
                params,
            )
    conn.execute(
        f"DELETE FROM threads WHERE id IN ({placeholders})",
        params,
    )


def print_unmanaged(
    codex_home: Path, records: Sequence[SessionRecord]
) -> None:
    for record in records:
        copies = find_unmanaged_copies(
            codex_home, record.session_id, [record.rollout_path]
        )
        for copy in copies:
            print(f"warning: unmanaged same-ID file left unchanged: {copy}")


def active_migration_targets(
    state_db: Path,
    columns: Sequence[str],
    *,
    filter_column: str | None = None,
    filter_value: str | None = None,
) -> list[dict[str, Any]]:
    allowed = {"id", "model_provider", "cwd", "title", "rollout_path"}
    if not columns or any(column not in allowed for column in columns):
        raise SessionManagerError("Invalid migration target columns")
    conditions = ["archived = 0"]
    params: list[Any] = []
    if filter_column is not None:
        if filter_column not in {"model_provider", "cwd"}:
            raise SessionManagerError("Invalid migration filter column")
        conditions.append(f"{quote_identifier(filter_column)} = ?")
        params.append(filter_value)
    query = (
        "SELECT "
        + ", ".join(quote_identifier(column) for column in columns)
        + " FROM threads WHERE "
        + " AND ".join(conditions)
        + " ORDER BY recency_at_ms DESC"
    )
    with connect_db(state_db, readonly=True) as conn:
        return [dict(row) for row in conn.execute(query, params)]



def command_list(args: argparse.Namespace) -> int:
    codex_home = resolve_codex_home(args.codex_home)
    state_db = discover_state_db(codex_home, args.state_db, for_import=True)

    with connect_db(state_db, readonly=True) as conn:
        conditions: list[str] = ["1=1"]
        params: list[Any] = []
        if not args.all:
            conditions.append("archived = 0")
        if args.provider:
            conditions.append("model_provider = ?")
            params.append(args.provider)
        where = " AND ".join(conditions)
        query = (
            f"SELECT * FROM threads WHERE {where} "
            f"ORDER BY recency_at_ms DESC"
        )
        rows = [dict(row) for row in conn.execute(query, params)]

    if args.json:
        print(json.dumps(rows, ensure_ascii=False, indent=2))
        return 0

    if not rows:
        print("(no sessions found)")
        return 0

    header = (
        f"{'ID':<8}  {'TITLE':<40}  {'PROVIDER':<12}  "
        f"{'CWD':<20}  {'ARCH':>4}  {'UPDATED':<20}  {'MODEL':<12}"
    )
    print(header)
    print("-" * len(header))

    for row in rows:
        sid = (row.get("id") or "")[:8]
        title = (row.get("title") or "")[:40]
        provider = (row.get("model_provider") or "")[:12]
        cwd_name = Path(row.get("cwd") or "").name[:20]
        arch = "✓" if row.get("archived") else "·"
        updated_ms = (
            row.get("updated_at_ms")
            or (row.get("updated_at", 0) * 1000 if row.get("updated_at") else 0)
        )
        if updated_ms:
            updated = dt.datetime.fromtimestamp(
                updated_ms / 1000, tz=dt.timezone.utc
            ).strftime("%Y-%m-%d %H:%M:%S")
        else:
            updated = "-"
        model = (row.get("model") or "")[:12]
        print(
            f"{sid:<8}  {title:<40}  {provider:<12}  "
            f"{cwd_name:<20}  {arch:>4}  {updated:<20}  {model:<12}"
        )

    if args.all:
        archived_count = sum(1 for r in rows if r.get("archived"))
        active = len(rows) - archived_count
        print(f"\n{active} active, {archived_count} archived ({len(rows)} total)")
    else:
        print(f"\n{len(rows)} active session(s)")
    return 0


def command_export(args: argparse.Namespace) -> int:
    codex_home = resolve_codex_home(args.codex_home)
    session_id = normalize_session_id(args.session_id)
    state_db = discover_state_db(
        codex_home, args.state_db, session_id=session_id
    )
    with connect_db(state_db, readonly=True) as conn:
        ids = collect_session_ids(conn, session_id, args.include_children)
        records = [fetch_session(conn, item) for item in ids]
    output = Path(args.output).expanduser().resolve()
    if not output.name.endswith(".csm.zip"):
        raise SessionManagerError("Export path must end with .csm.zip")
    protected = {state_db.resolve(), *(record.rollout_path for record in records)}
    if output in protected:
        raise SessionManagerError(
            f"Refusing to overwrite active Codex storage with an archive: {output}"
        )
    print(f"state-db: {state_db}")
    print(f"sessions: {', '.join(ids)}")
    print(f"archive: {output}")
    print_unmanaged(codex_home, records)
    if args.dry_run:
        print("dry-run: no archive written")
        return 0
    create_archive(
        output, codex_home, state_db, session_id, ids, "export"
    )
    print(f"exported: {output}")
    return 0


def command_mirage_provider(args: argparse.Namespace) -> int:
    codex_home = resolve_codex_home(args.codex_home)
    new_provider = args.new_provider
    validate_provider(codex_home, new_provider)

    # --all path: bulk migration of all non-archived sessions
    if getattr(args, "all", False):
        if getattr(args, "session_id", None):
            raise SessionManagerError(
                "Cannot specify both --all and a session ID"
            )
        state_db = discover_state_db(
            codex_home, args.state_db, for_import=True
        )
        targets = active_migration_targets(
            state_db,
            ["id", "model_provider", "title", "rollout_path"],
            filter_column="model_provider" if args.from_provider else None,
            filter_value=args.from_provider,
        )

        if not targets:
            print("(no sessions to migrate)")
            return 0

        print(
            f"Will migrate {len(targets)} session(s) "
            f"to {new_provider!r}:"
        )
        for t in targets:
            sid = (t["id"] or "")[:8]
            old_p = t["model_provider"]
            title = (t.get("title") or "")[:60]
            if old_p == new_provider:
                print(f"  {sid}  SKIP (already {new_provider})  {title}")
            else:
                print(f"  {sid}  {old_p} -> {new_provider}  {title}")
        print()

        # Filter out sessions already on the target provider
        targets = [
            t for t in targets
            if t["model_provider"] != new_provider
        ]
        if not targets:
            print("all sessions already use the target provider; nothing to do")
            return 0

        if args.dry_run:
            print("dry-run: no files or database rows changed")
            return 0

        if not getattr(args, "yes", False):
            response = input("Type 'yes' to confirm: ")
            if response.strip().lower() != "yes":
                print("aborted")
                return 0

        # Pre-read and rewrite all rollout files
        rewrites: dict[str, bytes] = {}
        rollout_paths: list[Path] = []
        for t in targets:
            path = Path(str(t["rollout_path"])).expanduser().resolve()
            if not path.is_file():
                raise SessionManagerError(
                    f"Rollout not found for {t['id']}: {path}"
                )
            rollout_paths.append(path)
            original = path.read_bytes()
            rewritten, changed_fields, old_values = (
                rewrite_rollout_provider_bytes(
                    original, t["id"], new_provider
                )
            )
            rewrites[t["id"]] = rewritten

        refuse_open_rollouts(rollout_paths)

        ok = 0
        fail = 0
        with tool_lock(codex_home):
            with connect_db(state_db) as conn:
                for t in targets:
                    session_id = t["id"]
                    try:
                        record = fetch_session(conn, session_id)
                        rollout_path = record.rollout_path
                        db_provider = str(record.row["model_provider"])

                        backup = archive_destination(
                            codex_home, "backups",
                            "mirage-provider", session_id,
                        )
                        manifest, members = archive_payload(
                            codex_home, conn, session_id, [session_id],
                            state_db, "mirage-provider-backup",
                        )
                        write_archive(backup, manifest, members)
                        validate_archive(backup)

                        rewritten = rewrites[session_id]
                        staged = {
                            rollout_path: stage_bytes(rollout_path, rewritten)
                        }
                        rollbacks: list[RollbackFile] = []
                        try:
                            conn.execute("BEGIN IMMEDIATE")
                            rollbacks = install_staged_files(staged)
                            cursor = conn.execute(
                                "UPDATE threads SET model_provider=? WHERE id=?",
                                (new_provider, session_id),
                            )
                            if cursor.rowcount != 1:
                                raise SessionManagerError(
                                    "Provider migration did not update "
                                    "exactly one thread row"
                                )
                            conn.commit()
                        except Exception:
                            conn.rollback()
                            restore_installed_files(rollbacks)
                            raise
                        else:
                            finalize_installed_files(rollbacks)

                        updated = fetch_session(conn, session_id)
                        scan = scan_rollout_file(
                            updated.rollout_path, session_id
                        )
                        if (
                            updated.row["model_provider"] != new_provider
                            or set(scan.providers) != {new_provider}
                        ):
                            raise SessionManagerError(
                                f"Post-migration audit failed for "
                                f"{session_id}; restore from {backup}"
                            )
                        print(
                            f"OK: {session_id[:8]} "
                            f"({db_provider} -> {new_provider})"
                        )
                        ok += 1
                    except Exception as exc:
                        print(
                            f"FAIL: {session_id[:8]}: {exc}",
                            file=sys.stderr,
                        )
                        fail += 1
                        break

        print(f"\n{ok} ok, {fail} failed")
        return 0 if fail == 0 else 1

    # Single-session path (existing logic)
    session_id = normalize_session_id(args.session_id)
    state_db = discover_state_db(
        codex_home, args.state_db, session_id=session_id
    )
    with connect_db(state_db, readonly=True) as conn:
        record = fetch_session(conn, session_id)
    original_data = record.rollout_path.read_bytes()
    original_hash = sha256_bytes(original_data)
    rewritten, changed_fields, old_values = rewrite_rollout_provider_bytes(
        original_data, session_id, new_provider
    )
    db_provider = str(record.row["model_provider"])
    print(f"state-db: {state_db}")
    print(f"rollout: {record.rollout_path}")
    print(f"sqlite-provider: {db_provider} -> {new_provider}")
    print(
        f"jsonl-provider-values: "
        f"{', '.join(sorted(old_values)) or '(none)'} -> {new_provider}"
    )
    print(f"jsonl-fields-to-change: {changed_fields}")
    print_unmanaged(codex_home, [record])
    if db_provider == new_provider and rewritten == original_data:
        print("already consistent: no changes needed")
        return 0
    if args.dry_run:
        print("dry-run: no files or database rows changed")
        return 0

    refuse_open_rollouts([record.rollout_path])
    backup = archive_destination(
        codex_home, "backups", "mirage-provider", session_id
    )
    with tool_lock(codex_home):
        with connect_db(state_db) as conn:
            current = fetch_session(conn, session_id)
            if current.rollout_path != record.rollout_path:
                raise SessionManagerError(
                    "Session rollout path changed while preparing migration"
                )
            if sha256_file(record.rollout_path) != original_hash:
                raise SessionManagerError(
                    "Rollout changed while preparing migration; retry with "
                    "the target session closed"
                )
            manifest, members = archive_payload(
                codex_home,
                conn,
                session_id,
                [session_id],
                state_db,
                "mirage-provider-backup",
            )
            write_archive(backup, manifest, members)
            validate_archive(backup)
            staged = {
                record.rollout_path: stage_bytes(record.rollout_path, rewritten)
            }
            rollbacks: list[RollbackFile] = []
            try:
                conn.execute("BEGIN IMMEDIATE")
                rollbacks = install_staged_files(staged)
                cursor = conn.execute(
                    "UPDATE threads SET model_provider=? WHERE id=?",
                    (new_provider, session_id),
                )
                if cursor.rowcount != 1:
                    raise SessionManagerError(
                        "Provider migration did not update exactly one thread row"
                    )
                conn.commit()
            except Exception:
                conn.rollback()
                restore_installed_files(rollbacks)
                raise
            else:
                finalize_installed_files(rollbacks)

    with connect_db(state_db, readonly=True) as conn:
        updated = fetch_session(conn, session_id)
    scan = scan_rollout_file(updated.rollout_path, session_id)
    if (
        updated.row["model_provider"] != new_provider
        or set(scan.providers) != {new_provider}
    ):
        raise SessionManagerError(
            f"Post-migration audit failed; restore from {backup}"
        )
    print(f"backup: {backup}")
    print(f"migrated: {session_id} -> {new_provider}")
    return 0


def command_mirage_path(args: argparse.Namespace) -> int:
    codex_home = resolve_codex_home(args.codex_home)
    new_cwd = normalize_working_directory(args.new_path, must_exist=True)

    if args.all:
        if args.session_id:
            raise SessionManagerError("Cannot specify both --all and a session ID")
        state_db = discover_state_db(codex_home, args.state_db, for_import=True)
        from_cwd: str | None = None
        if args.from_path:
            from_cwd = normalize_working_directory(
                args.from_path, must_exist=False
            )
        targets = active_migration_targets(
            state_db,
            ["id", "cwd", "title", "rollout_path"],
        )
        if from_cwd:
            targets = [
                target
                for target in targets
                if normalize_working_directory(
                    str(target["cwd"]), must_exist=False
                )
                == from_cwd
            ]
        if not targets:
            print("(no sessions to migrate)")
            return 0

        print(f"Will migrate {len(targets)} session(s) to {new_cwd!r}:")
        for target in targets:
            old_cwd = str(target["cwd"])
            status = (
                f"SKIP (already {new_cwd})"
                if old_cwd == new_cwd
                else f"{old_cwd} -> {new_cwd}"
            )
            print(
                f"  {str(target['id'])[:8]}  {status}  "
                f"{str(target.get('title') or '')[:60]}"
            )
        print()
        targets = [target for target in targets if target["cwd"] != new_cwd]
        if not targets:
            print("all sessions already use the target path; nothing to do")
            return 0
        if args.dry_run:
            print("dry-run: no files or database rows changed")
            return 0
        if not args.yes:
            response = input("Type 'yes' to confirm: ")
            if response.strip().lower() != "yes":
                print("aborted")
                return 0

        rewrites: dict[str, bytes] = {}
        original_hashes: dict[str, str] = {}
        rollout_paths: list[Path] = []
        for target in targets:
            session_id = str(target["id"])
            path = Path(str(target["rollout_path"])).expanduser().resolve()
            if not path.is_file():
                raise SessionManagerError(
                    f"Rollout not found for {session_id}: {path}"
                )
            original = path.read_bytes()
            rewritten, _, old_values = rewrite_rollout_cwd_bytes(
                original, session_id, new_cwd
            )
            if old_values != {str(target["cwd"])}:
                raise SessionManagerError(
                    f"SQLite/rollout cwd mismatch for {session_id}: "
                    f"SQLite has {target['cwd']!r}, JSONL has {sorted(old_values)!r}"
                )
            rewrites[session_id] = rewritten
            original_hashes[session_id] = sha256_bytes(original)
            rollout_paths.append(path)
        refuse_open_rollouts(rollout_paths)

        ok = 0
        fail = 0
        with tool_lock(codex_home):
            with connect_db(state_db) as conn:
                for target in targets:
                    session_id = str(target["id"])
                    try:
                        record = fetch_session(conn, session_id)
                        old_cwd = str(record.row["cwd"])
                        if (
                            sha256_file(record.rollout_path)
                            != original_hashes[session_id]
                        ):
                            raise SessionManagerError(
                                "Rollout changed while preparing migration; retry with "
                                "the target session closed"
                            )
                        backup = archive_destination(
                            codex_home, "backups", "mirage-path", session_id
                        )
                        manifest, members = archive_payload(
                            codex_home,
                            conn,
                            session_id,
                            [session_id],
                            state_db,
                            "mirage-path-backup",
                        )
                        write_archive(backup, manifest, members)
                        validate_archive(backup)
                        staged = {
                            record.rollout_path: stage_bytes(
                                record.rollout_path, rewrites[session_id]
                            )
                        }
                        rollbacks: list[RollbackFile] = []
                        try:
                            conn.execute("BEGIN IMMEDIATE")
                            rollbacks = install_staged_files(staged)
                            cursor = conn.execute(
                                "UPDATE threads SET cwd=? WHERE id=?",
                                (new_cwd, session_id),
                            )
                            if cursor.rowcount != 1:
                                raise SessionManagerError(
                                    "Path migration did not update exactly one "
                                    "thread row"
                                )
                            conn.commit()
                        except Exception:
                            conn.rollback()
                            restore_installed_files(rollbacks)
                            raise
                        else:
                            finalize_installed_files(rollbacks)

                        updated = fetch_session(conn, session_id)
                        jsonl_cwds = rollout_session_cwds(
                            updated.rollout_path.read_bytes(), session_id
                        )
                        if updated.row["cwd"] != new_cwd or set(jsonl_cwds) != {
                            new_cwd
                        }:
                            raise SessionManagerError(
                                f"Post-migration audit failed for {session_id}; "
                                f"restore from {backup}"
                            )
                        print(f"OK: {session_id[:8]} ({old_cwd} -> {new_cwd})")
                        ok += 1
                    except Exception as exc:
                        print(f"FAIL: {session_id[:8]}: {exc}", file=sys.stderr)
                        fail += 1
                        break
        print(f"\n{ok} ok, {fail} failed")
        return 0 if fail == 0 else 1

    session_id = normalize_session_id(args.session_id)
    state_db = discover_state_db(
        codex_home, args.state_db, session_id=session_id
    )
    with connect_db(state_db, readonly=True) as conn:
        record = fetch_session(conn, session_id)
    original_data = record.rollout_path.read_bytes()
    original_hash = sha256_bytes(original_data)
    rewritten, changed_fields, old_values = rewrite_rollout_cwd_bytes(
        original_data, session_id, new_cwd
    )
    db_cwd = str(record.row["cwd"])
    if old_values != {db_cwd}:
        raise SessionManagerError(
            f"SQLite/rollout cwd mismatch for {session_id}: "
            f"SQLite has {db_cwd!r}, JSONL has {sorted(old_values)!r}"
        )
    print(f"state-db: {state_db}")
    print(f"rollout: {record.rollout_path}")
    print(f"sqlite-cwd: {db_cwd} -> {new_cwd}")
    print(f"jsonl-cwd-values: {', '.join(sorted(old_values))} -> {new_cwd}")
    print(f"jsonl-fields-to-change: {changed_fields}")
    print_unmanaged(codex_home, [record])
    if db_cwd == new_cwd and rewritten == original_data:
        print("already consistent: no changes needed")
        return 0
    if args.dry_run:
        print("dry-run: no files or database rows changed")
        return 0

    refuse_open_rollouts([record.rollout_path])
    backup = archive_destination(
        codex_home, "backups", "mirage-path", session_id
    )
    with tool_lock(codex_home):
        with connect_db(state_db) as conn:
            current = fetch_session(conn, session_id)
            if current.rollout_path != record.rollout_path:
                raise SessionManagerError(
                    "Session rollout path changed while preparing migration"
                )
            if sha256_file(record.rollout_path) != original_hash:
                raise SessionManagerError(
                    "Rollout changed while preparing migration; retry with "
                    "the target session closed"
                )
            manifest, members = archive_payload(
                codex_home,
                conn,
                session_id,
                [session_id],
                state_db,
                "mirage-path-backup",
            )
            write_archive(backup, manifest, members)
            validate_archive(backup)
            staged = {
                record.rollout_path: stage_bytes(record.rollout_path, rewritten)
            }
            rollbacks: list[RollbackFile] = []
            try:
                conn.execute("BEGIN IMMEDIATE")
                rollbacks = install_staged_files(staged)
                cursor = conn.execute(
                    "UPDATE threads SET cwd=? WHERE id=?", (new_cwd, session_id)
                )
                if cursor.rowcount != 1:
                    raise SessionManagerError(
                        "Path migration did not update exactly one thread row"
                    )
                conn.commit()
            except Exception:
                conn.rollback()
                restore_installed_files(rollbacks)
                raise
            else:
                finalize_installed_files(rollbacks)

    with connect_db(state_db, readonly=True) as conn:
        updated = fetch_session(conn, session_id)
    jsonl_cwds = rollout_session_cwds(updated.rollout_path.read_bytes(), session_id)
    if updated.row["cwd"] != new_cwd or set(jsonl_cwds) != {new_cwd}:
        raise SessionManagerError(f"Post-migration audit failed; restore from {backup}")
    print(f"backup: {backup}")
    print(f"migrated: {session_id} -> {new_cwd}")
    return 0


def command_delete(args: argparse.Namespace) -> int:
    codex_home = resolve_codex_home(args.codex_home)
    session_id = normalize_session_id(args.session_id)
    state_db = discover_state_db(
        codex_home, args.state_db, session_id=session_id
    )
    with connect_db(state_db, readonly=True) as conn:
        ids = collect_session_ids(conn, session_id, args.include_children)
        records = [fetch_session(conn, item) for item in ids]
        job_assignments = external_job_assignments(conn, ids)
    print(f"state-db: {state_db}")
    print(f"delete-sessions: {', '.join(ids)}")
    print_unmanaged(codex_home, records)
    if job_assignments:
        print(
            f"warning: deleting these threads will clear "
            f"{len(job_assignments)} external agent-job assignment(s)"
        )
    trash = archive_destination(codex_home, "trash", "delete", session_id)
    print(f"trash-archive: {trash}")
    if args.dry_run:
        print("dry-run: no files or database rows changed")
        return 0

    refuse_open_rollouts(record.rollout_path for record in records)
    with tool_lock(codex_home):
        with connect_db(state_db) as conn:
            refreshed = [fetch_session(conn, item) for item in ids]
            manifest, members = archive_payload(
                codex_home,
                conn,
                session_id,
                ids,
                state_db,
                "delete-trash",
            )
            write_archive(trash, manifest, members)
            validate_archive(trash)
            rollbacks: list[RollbackFile] = []
            try:
                conn.execute("BEGIN IMMEDIATE")
                rollbacks = remove_rollouts_with_rollback(
                    [record.rollout_path for record in refreshed]
                )
                delete_sqlite_state(conn, ids)
                remaining = conn.execute(
                    f"SELECT COUNT(*) FROM threads WHERE id IN "
                    f"({','.join('?' for _ in ids)})",
                    tuple(ids),
                ).fetchone()[0]
                if remaining:
                    raise SessionManagerError(
                        "Delete verification found remaining thread rows"
                    )
                conn.commit()
            except Exception:
                conn.rollback()
                restore_removed_rollouts(rollbacks)
                raise
            else:
                finalize_removed_rollouts(rollbacks)

    for record in records:
        if record.rollout_path.exists():
            raise SessionManagerError(
                f"Delete verification found remaining rollout: "
                f"{record.rollout_path}"
            )
    with connect_db(state_db, readonly=True) as conn:
        for item in ids:
            if conn.execute("SELECT 1 FROM threads WHERE id=?", (item,)).fetchone():
                raise SessionManagerError(
                    f"Delete verification found remaining DB row: {item}"
                )
    print(f"deleted: {', '.join(ids)}")
    print(f"restore-with: {Path(__file__).resolve()} import {trash}")
    return 0


def safe_import_destination(
    codex_home: Path, manifest: dict[str, Any], session_id: str
) -> Path:
    rollouts = manifest["rollouts"]
    entry = rollouts[session_id]
    relative = entry.get("relative_path")
    if not isinstance(relative, str):
        raise SessionManagerError(
            f"Archive has no relative rollout path for {session_id}"
        )
    pure = PurePosixPath(relative)
    if pure.is_absolute() or ".." in pure.parts:
        raise SessionManagerError(f"Unsafe archived rollout path: {relative}")
    if not pure.parts or pure.parts[0] not in {"sessions", "archived_sessions"}:
        raise SessionManagerError(
            f"Archived rollout is outside sessions storage: {relative}"
        )
    destination = (codex_home / Path(*pure.parts)).resolve()
    try:
        destination.relative_to(codex_home)
    except ValueError as exc:
        raise SessionManagerError(
            f"Import destination escapes Codex home: {destination}"
        ) from exc
    return destination


def prepare_import_rows(
    bundle: ArchiveBundle,
    destinations: dict[str, Path],
    provider: str | None,
) -> dict[str, dict[str, Any]]:
    rows: dict[str, dict[str, Any]] = {}
    for source in bundle.sqlite_data["threads"]:
        if not isinstance(source, dict) or not isinstance(source.get("id"), str):
            raise SessionManagerError("Archive contains an invalid threads row")
        session_id = normalize_session_id(source["id"])
        row = dict(source)
        row["rollout_path"] = str(destinations[session_id])
        if provider:
            row["model_provider"] = provider
        rows[session_id] = row
    return rows


def command_import(args: argparse.Namespace) -> int:
    codex_home = resolve_codex_home(args.codex_home)
    bundle = validate_archive(Path(args.archive))
    provider = args.provider
    if provider:
        validate_provider(codex_home, provider)
    else:
        providers = {
            str(row.get("model_provider"))
            for row in bundle.sqlite_data["threads"]
            if isinstance(row, dict) and row.get("model_provider") is not None
        }
        for archived_provider in providers:
            try:
                validate_provider(codex_home, archived_provider)
            except SessionManagerError as exc:
                raise SessionManagerError(
                    f"Archived provider {archived_provider!r} is unavailable; "
                    f"import with --provider <available-provider>"
                ) from exc

    state_db = discover_state_db(
        codex_home, args.state_db, for_import=True
    )
    ids = [normalize_session_id(item) for item in bundle.manifest["session_ids"]]
    destinations = {
        item: safe_import_destination(codex_home, bundle.manifest, item)
        for item in ids
    }
    rollout_bytes: dict[str, bytes] = {}
    for item in ids:
        data = bundle.rollouts[item]
        if provider:
            data, _, _ = rewrite_rollout_provider_bytes(data, item, provider)
        rollout_bytes[item] = data
    rows = prepare_import_rows(bundle, destinations, provider)
    for item in ids:
        scan = scan_rollout_bytes(rollout_bytes[item], item)
        expected_provider = str(rows[item]["model_provider"])
        if (
            scan.provider_locations == 0
            or set(scan.providers) != {expected_provider}
        ):
            raise SessionManagerError(
                f"Archive provider mismatch for {item}: SQLite expects "
                f"{expected_provider!r}, JSONL has "
                f"{sorted(set(scan.providers))!r}; import with --provider "
                f"to converge both stores"
            )

    with connect_db(state_db, readonly=True) as conn:
        existing_ids = [
            item
            for item in ids
            if conn.execute("SELECT 1 FROM threads WHERE id=?", (item,)).fetchone()
        ]
        existing_records = {
            item: fetch_session(conn, item) for item in existing_ids
        }
    file_collisions = [item for item in ids if destinations[item].exists()]
    orphan_file_collisions = sorted(set(file_collisions) - set(existing_ids))
    if orphan_file_collisions:
        raise SessionManagerError(
            "Import found rollout file(s) with no matching SQLite row and will "
            "not overwrite them: "
            + ", ".join(orphan_file_collisions)
        )
    collisions = sorted(set(existing_ids) | set(file_collisions))
    if collisions and not args.replace:
        raise SessionManagerError(
            "Import collision for session(s): "
            + ", ".join(collisions)
            + "; use --replace to back up and replace them"
        )
    print(f"state-db: {state_db}")
    print(f"import-sessions: {', '.join(ids)}")
    if provider:
        print(f"provider-override: {provider}")
    if collisions:
        print(f"replace-sessions: {', '.join(collisions)}")
        for item, record in existing_records.items():
            if record.rollout_path != destinations[item]:
                print(
                    f"replace-old-rollout: {record.rollout_path} -> "
                    f"{destinations[item]}"
                )
    if args.dry_run:
        print("dry-run: no files or database rows changed")
        return 0

    open_check_paths = {
        destinations[item]
        for item in collisions
        if destinations[item].exists()
    }
    open_check_paths.update(
        record.rollout_path for record in existing_records.values()
    )
    refuse_open_rollouts(open_check_paths)
    replacement_backup: Path | None = None
    with tool_lock(codex_home):
        with connect_db(state_db) as conn:
            existing_db_ids = [
                item
                for item in collisions
                if conn.execute(
                    "SELECT 1 FROM threads WHERE id=?", (item,)
                ).fetchone()
            ]
            refreshed_existing_records = {
                item: fetch_session(conn, item) for item in existing_db_ids
            }
            refuse_open_rollouts(
                record.rollout_path
                for record in refreshed_existing_records.values()
            )
            if existing_db_ids:
                replacement_backup = archive_destination(
                    codex_home,
                    "backups",
                    "import-replace",
                    existing_db_ids[0],
                )
                manifest, members = archive_payload(
                    codex_home,
                    conn,
                    existing_db_ids[0],
                    existing_db_ids,
                    state_db,
                    "import-replace-backup",
                )
                write_archive(replacement_backup, manifest, members)
                validate_archive(replacement_backup)

            staged = {
                destinations[item]: stage_bytes(destinations[item], rollout_bytes[item])
                for item in ids
            }
            rollbacks: list[RollbackFile] = []
            removed_rollbacks: list[RollbackFile] = []
            skipped_edges: list[tuple[str, str]] = []
            try:
                conn.execute("BEGIN IMMEDIATE")
                if collisions:
                    delete_sqlite_state(conn, collisions)
                destination_set = set(destinations.values())
                obsolete_rollouts = [
                    refreshed_existing_records[item].rollout_path
                    for item in existing_db_ids
                    if refreshed_existing_records[item].rollout_path
                    not in destination_set
                ]
                if obsolete_rollouts:
                    removed_rollbacks = remove_rollouts_with_rollback(
                        obsolete_rollouts
                    )
                rollbacks = install_staged_files(staged)
                for item in ids:
                    insert_row_dynamic(
                        conn,
                        "threads",
                        rows[item],
                        {"rollout_path": str(destinations[item])},
                    )
                for source in bundle.sqlite_data["thread_dynamic_tools"]:
                    if not isinstance(source, dict):
                        raise SessionManagerError(
                            "Archive has an invalid dynamic-tool row"
                        )
                    if source.get("thread_id") in ids:
                        insert_row_dynamic(conn, "thread_dynamic_tools", source)
                for source in bundle.sqlite_data["thread_spawn_edges"]:
                    if not isinstance(source, dict):
                        raise SessionManagerError(
                            "Archive has an invalid spawn-edge row"
                        )
                    parent = source.get("parent_thread_id")
                    child = source.get("child_thread_id")
                    if not isinstance(parent, str) or not isinstance(child, str):
                        raise SessionManagerError(
                            "Archive spawn edge has invalid endpoints"
                        )
                    endpoints = conn.execute(
                        "SELECT COUNT(*) FROM threads WHERE id IN (?,?)",
                        (parent, child),
                    ).fetchone()[0]
                    if endpoints != 2:
                        skipped_edges.append((parent, child))
                        continue
                    columns = table_info(conn, "thread_spawn_edges")
                    if not columns:
                        raise SessionManagerError(
                            "Target database has no thread_spawn_edges table"
                        )
                    names = [
                        str(row["name"])
                        for row in columns
                        if str(row["name"]) in source
                    ]
                    quoted = ",".join(quote_identifier(name) for name in names)
                    placeholders = ",".join("?" for _ in names)
                    conn.execute(
                        f"INSERT OR REPLACE INTO thread_spawn_edges "
                        f"({quoted}) VALUES ({placeholders})",
                        tuple(source[name] for name in names),
                    )
                conn.commit()
            except Exception:
                conn.rollback()
                restore_installed_files(rollbacks)
                restore_removed_rollouts(removed_rollbacks)
                for temp in staged.values():
                    if temp.exists():
                        temp.unlink()
                raise
            else:
                finalize_installed_files(rollbacks)
                finalize_removed_rollouts(removed_rollbacks)

    with connect_db(state_db, readonly=True) as conn:
        for item in ids:
            record = fetch_session(conn, item)
            scan = scan_rollout_file(record.rollout_path, item)
            expected_provider = provider or str(rows[item]["model_provider"])
            if (
                record.row["model_provider"] != expected_provider
                or set(scan.providers) != {expected_provider}
            ):
                raise SessionManagerError(
                    f"Post-import provider audit failed for {item}"
                )
    if replacement_backup:
        print(f"replacement-backup: {replacement_backup}")
    for parent, child in skipped_edges:
        print(
            f"warning: skipped spawn edge with missing endpoint: "
            f"{parent} -> {child}"
        )
    external_jobs = bundle.sqlite_data["external_job_assignments"]
    if external_jobs:
        print(
            f"warning: {len(external_jobs)} external agent-job assignment(s) "
            f"were recorded but not restored"
        )
    print(f"imported: {', '.join(ids)}")
    return 0


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        description=(
            "List, migrate, delete, export, and import Codex sessions while "
            "keeping rollout JSONL and SQLite state consistent."
        )
    )
    parser.add_argument(
        "--codex-home",
        help="Codex home (default: $CODEX_HOME or ~/.codex)",
    )
    parser.add_argument(
        "--state-db",
        help="Explicit state_<number>.sqlite database",
    )
    parser.add_argument(
        "--dry-run",
        action="store_true",
        help="Validate and show planned changes without writing",
    )
    parser.add_argument(
        "--version", action="version", version=f"%(prog)s {TOOL_VERSION}"
    )
    subparsers = parser.add_subparsers(dest="command", required=True)

    list_parser = subparsers.add_parser(
        "list",
        help="List sessions from the SQLite index",
    )
    list_parser.add_argument(
        "--all",
        action="store_true",
        help="Include archived sessions",
    )
    list_parser.add_argument(
        "--provider",
        help="Filter by model_provider",
    )
    list_parser.add_argument(
        "--json",
        action="store_true",
        help="Output as JSON array",
    )
    list_parser.set_defaults(handler=command_list)

    mirage = subparsers.add_parser(
        "mirage",
        help="Mirage operations (provider migration, etc.)",
    )
    mirage_subs = mirage.add_subparsers(
        dest="mirage_command", required=True
    )

    mirage_provider = mirage_subs.add_parser(
        "provider",
        help=(
            "Migrate a session's canonical provider fields and SQLite row "
            "(single session or --all for bulk)"
        ),
    )
    mirage_provider.add_argument(
        "session_id", nargs="?", default=None,
        help="Session UUID (omit when using --all)",
    )
    mirage_provider.add_argument("new_provider")
    mirage_provider.add_argument(
        "--all",
        action="store_true",
        dest="all",
        help="Migrate all non-archived sessions to new_provider",
    )
    mirage_provider.add_argument(
        "--from-provider",
        dest="from_provider",
        help="When --all, only migrate sessions currently using this provider",
    )
    mirage_provider.add_argument(
        "--yes",
        action="store_true",
        help="Skip confirmation prompt when using --all",
    )
    mirage_provider.set_defaults(handler=command_mirage_provider)

    mirage_path = mirage_subs.add_parser(
        "path",
        help=(
            "Migrate a session's canonical working directory and SQLite row "
            "(single session or --all for bulk)"
        ),
    )
    mirage_path.add_argument(
        "session_id",
        nargs="?",
        default=None,
        help="Session UUID (omit when using --all)",
    )
    mirage_path.add_argument("new_path")
    mirage_path.add_argument(
        "--all",
        action="store_true",
        help="Migrate all matching non-archived sessions to new_path",
    )
    mirage_path.add_argument(
        "--from-path",
        help="When --all, only migrate sessions whose cwd matches this path",
    )
    mirage_path.add_argument(
        "--yes",
        action="store_true",
        help="Skip confirmation prompt when using --all",
    )
    mirage_path.set_defaults(handler=command_mirage_path)

    delete = subparsers.add_parser(
        "delete",
        help="Recoverably delete a session's core rollout and SQLite state",
    )
    delete.add_argument("session_id")
    delete.add_argument(
        "--include-children",
        action="store_true",
        help="Recursively include native child sessions",
    )
    delete.set_defaults(handler=command_delete)

    export = subparsers.add_parser(
        "export",
        help="Export restorable session core state to a .csm.zip archive",
    )
    export.add_argument("session_id")
    export.add_argument("-o", "--output", required=True)
    export.add_argument(
        "--include-children",
        action="store_true",
        help="Recursively include native child sessions",
    )
    export.set_defaults(handler=command_export)

    import_parser = subparsers.add_parser(
        "import",
        help="Import a validated .csm.zip archive",
    )
    import_parser.add_argument("archive")
    import_parser.add_argument(
        "--provider",
        help="Override and migrate every imported session to this provider",
    )
    import_parser.add_argument(
        "--replace",
        action="store_true",
        help="Back up and replace same-ID target sessions",
    )
    import_parser.set_defaults(handler=command_import)
    return parser


def main(argv: Sequence[str] | None = None) -> int:
    parser = build_parser()
    args = parser.parse_args(argv)
    try:
        return int(args.handler(args))
    except SessionManagerError as exc:
        print(f"error: {exc}", file=sys.stderr)
        return 2
    except sqlite3.Error as exc:
        print(f"error: SQLite failure: {exc}", file=sys.stderr)
        return 3
    except OSError as exc:
        print(f"error: filesystem failure: {exc}", file=sys.stderr)
        return 4


if __name__ == "__main__":
    raise SystemExit(main())
