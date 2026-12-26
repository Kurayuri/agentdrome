"""Synthetic, isolated session stores for the optional extra-usage plugin."""
import hashlib
import json
from pathlib import Path
import sqlite3
import tempfile
import unittest

from support import BIN, Host


STAMP = "2024-01-01T00:00:00.123Z"
AT = 1704067200
MILLIS = AT * 1000 + 123
PRIVATE = "BODY_SHOULD_STAY_LOCAL"
MODELS = {"claude": "claude-test", "gemini": "gemini-test", "opencode": "open-test",
          "pi": "pi-test", "grokbuild": "grok-test"}
COUNTERS = {"claude": (10, 20, 3, 4), "gemini": (11, 21, 4, 0),
            "opencode": (12, 22, 5, 6), "pi": (13, 23, 6, 7),
            "grokbuild": (14, 24, 7, 0)}


def pi_key():
    digest = hashlib.sha256()
    for item in ("pi-session-request-v3", "assistant", "1234abcd", "string", STAMP):
        digest.update(len(item).to_bytes(8, "big"))
        digest.update(item.encode())
    return "pi_session:" + digest.hexdigest()


IDS = {"claude": "session:msg_abc", "gemini": "gemini_session:s1:msg1",
       "opencode": "opencode_session:ses_1:msg_1", "pi": pi_key(),
       "grokbuild": "grok_session:s2:p1:grok-test"}


def write_lines(file, *entries):
    file.parent.mkdir(parents=True, exist_ok=True)
    file.write_text("".join(json.dumps(entry) + "\n" for entry in entries), encoding="utf-8")


def write_samples(home):
    """One observation in each supported format. Only for a temporary HOME."""
    home = Path(home)
    files = {
        "claude": home / ".claude/projects/project/sample.jsonl",
        "gemini": home / ".gemini/tmp/demo/chats/session-s1.json",
        "opencode": home / ".local/share/opencode/opencode.db",
        "pi": home / ".pi/agent/sessions/demo/individual.jsonl",
        "grokbuild": home / ".grok/sessions/demo/s2/updates.jsonl",
    }
    write_lines(files["claude"], {
        "type": "assistant", "timestamp": STAMP, "message": {
            "id": "msg_abc", "model": MODELS["claude"], "content": PRIVATE,
            "stop_reason": "end_turn", "usage": {"input_tokens": 10, "output_tokens": 20,
                "cache_read_input_tokens": 3, "cache_creation_input_tokens": 4}}})
    write_lines(files["gemini"], {"sessionId": "s1", "messages": [
        {"type": "gemini", "timestamp": STAMP, "id": "msg1", "model": MODELS["gemini"],
         "content": PRIVATE, "tokens": {"input": 15, "cached": 4, "output": 19, "thoughts": 2}}]})
    files["opencode"].parent.mkdir(parents=True, exist_ok=True)
    db = sqlite3.connect(files["opencode"])
    try:
        with db:
            db.execute("CREATE TABLE session(id TEXT PRIMARY KEY, time_updated INTEGER)")
            db.execute("CREATE TABLE message(id TEXT PRIMARY KEY, session_id TEXT, "
                       "time_created INTEGER, time_updated INTEGER, data TEXT)")
            db.execute("INSERT INTO session VALUES ('ses_1',?)", (MILLIS + 1500,))
            data = {"role": "assistant", "time": {"created": MILLIS, "completed": MILLIS + 1500},
                    "modelID": MODELS["opencode"], "content": PRIVATE,
                    "tokens": {"input": 12, "output": 20, "reasoning": 2,
                               "cache": {"read": 5, "write": 6}}}
            db.execute("INSERT INTO message VALUES ('msg_1','ses_1',?,?,?)",
                       (MILLIS, MILLIS + 1500, json.dumps(data)))
    finally:
        db.close()
    write_lines(files["pi"], {"type": "session", "id": "pi_session_1"},
                {"type": "message", "id": "1234abcd", "timestamp": STAMP, "message": {
                    "role": "assistant", "model": "requested", "responseModel": MODELS["pi"],
                    "content": PRIVATE, "usage": {"input": 13, "output": 23,
                                                  "cacheRead": 6, "cacheWrite": 7}}})
    write_lines(files["grokbuild"], {"method": "_x.ai/session/update", "timestamp": AT,
        "params": {"update": {"sessionUpdate": "turn_completed", "prompt_id": "p1",
            "text": PRIVATE, "usage": {"modelUsage": {MODELS["grokbuild"]: {
                "inputTokens": 21, "outputTokens": 24, "reasoningTokens": 2,
                "cachedReadTokens": 7, "modelCalls": 2}}}}}})
    return files


class ExtraUsage(unittest.TestCase):
    def test_opencode_migration_requires_a_parent_in_each_layout(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        host = Host(tmp.name, "opencode-synthetic", "standalone")
        self.addCleanup(host.stop)
        plugin = next((p for p in host.json("plugin", "list") if p["manifest"]["id"] == "extra-usage"), None)
        if not plugin:
            plugin = host.json("plugin", "install", BIN.with_name("agentdrome-extra-usage"), "--trust")
        if not plugin["enabled"]:
            host.json("plugin", "enable", "extra-usage", "--apply")
        path = write_samples(host.root)["opencode"]
        db = sqlite3.connect(path)
        self.addCleanup(db.close)
        with db:
            data = json.loads(db.execute("SELECT data FROM message").fetchone()[0])
            data["tokens"]["output"] = 19
            db.execute("UPDATE message SET time_updated=1, data=?", (json.dumps(data),))
            db.execute("CREATE TABLE session_v2(id TEXT PRIMARY KEY)")
            db.execute("CREATE TABLE session_message(id TEXT PRIMARY KEY,session_id TEXT,"
                       "time_updated INTEGER,type TEXT,data TEXT)")
            data["tokens"]["output"] = 25
            db.execute("INSERT INTO session_message VALUES ('msg_1','ses_1',2,'assistant',?)",
                       (json.dumps(data),))

        first = host.invoke("usage.collect", app="opencode")
        self.assertEqual([(r["id"], r["input"], r["output"], r["revision"]) for r in first["records"]],
                         [(IDS["opencode"], 12, 21, 1)])
        self.assertEqual((first["coverage"], first["deferred"]), ("partial", 1))
        self.assertNotIn(PRIVATE, json.dumps(first))
        host.invoke("telemetry.sync", app="opencode", apply=True)

        # Only now does the V2 row refer to an actual V2 session. It corrects
        # the existing metering item rather than adding a second request.
        with db:
            db.execute("INSERT INTO session_v2 VALUES ('ses_1')")
        second = host.invoke("usage.collect", {"cursor": first["cursor"]}, app="opencode")
        self.assertEqual(second["deferred"], 0)
        self.assertEqual([(r["id"], r["output"], r["revision"]) for r in second["records"]],
                         [(IDS["opencode"], 27, 2)])
        host.invoke("telemetry.sync", app="opencode", apply=True)
        summary = host.invoke("telemetry.summary")
        self.assertEqual((summary["requests"], summary["input"], summary["output"]), (1, 12, 27))
        for sql in ("DELETE FROM session_v2", "DROP TABLE session_v2"):
            with db:
                db.execute(sql)
            partial = host.invoke("usage.collect", {"cursor": second["cursor"]}, app="opencode")
            self.assertEqual(partial["coverage"], "partial")
            self.assertEqual(partial["records"], [])
            self.assertEqual(host.invoke("telemetry.sync", app="opencode", apply=True)["usage"]["records"], 0)
            self.assertEqual(host.invoke("telemetry.summary")["output"], 27)
        self.assertEqual(host.invoke("usage.collect", app="pi")["records"][0]["id"], IDS["pi"])

    def test_independent_install_sync_and_disable(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        host = Host(tmp.name, "sample", "standalone")
        self.addCleanup(host.stop)
        current = {p["manifest"]["id"]: p for p in host.json("plugin", "list")}
        plugin = current.get("extra-usage")
        if not plugin:
            plugin = host.json("plugin", "install", BIN.with_name("agentdrome-extra-usage"), "--trust")
        manifest = plugin["manifest"]
        self.assertEqual(set(manifest["apps"]), set(COUNTERS))
        self.assertEqual(manifest["instances"], ["default"])
        self.assertEqual(manifest["permissions"], [])
        self.assertEqual(manifest["requires"], [])
        self.assertEqual([(c["id"], c["effect"], c["visibility"]) for c in manifest["capabilities"]],
                         [("usage.collect", "read", "public")])
        if not plugin["enabled"]:
            host.json("plugin", "enable", "extra-usage", "--apply")
        self.assertEqual(host.invoke("usage.collect", app="claude")["records"], [])
        files = write_samples(host.root)
        originals = {app: file.read_bytes() for app, file in files.items()}
        for app in COUNTERS:
            with self.subTest(app=app):
                page = host.invoke("usage.collect", app=app)
                self.assertEqual(page["source_id"], app + "_session")
                self.assertEqual(page["coverage"], "default_only")
                self.assertEqual(page["cursor_version"], 1)
                self.assertEqual(page["deferred"], 0)
                self.assertFalse(page["has_more"])
                self.assertNotIn(PRIVATE, json.dumps(page))
                self.assertNotIn(str(host.root), json.dumps(page))
                record, = page["records"]
                self.assertEqual(record["id"], IDS[app])
                self.assertEqual(record["model"], MODELS[app])
                self.assertEqual(record["at"], AT)
                self.assertEqual(record["revision"], 1)
                self.assertEqual(record["cost_kind"], "unknown")
                self.assertNotIn("cost_usd", record)
                self.assertEqual(record["metadata_v2"]["evidence"], "unknown")
                self.assertEqual(record["metadata_v2"]["source_ref"], app + ":default")
                self.assertEqual(tuple(record[k] for k in ("input", "output", "cache_read", "cache_write")),
                                 COUNTERS[app])
                plan = host.invoke("telemetry.sync", app=app)
                self.assertTrue(plan["usage"])
                self.assertFalse(plan["quota"])
                result = host.invoke("telemetry.sync", app=app, apply=True)
                self.assertEqual(result["usage"]["records"], 1)
                self.assertEqual(originals[app], files[app].read_bytes())
        summary = host.invoke("telemetry.summary")
        self.assertEqual((summary["requests"], summary["unknown_requests"]), (5, 5))
        self.assertEqual(tuple(summary[k] for k in ("input", "output", "cache_read", "cache_write")),
                         (60, 110, 25, 17))
        host.json("plugin", "disable", "extra-usage", "--apply")
        host.invoke("usage.collect", app="claude", fail=True)
        # No other collector or existing ledger row is removed on disable.
        self.assertEqual(host.invoke("usage.collect", app="codex")["records"], [])
        self.assertEqual(host.invoke("telemetry.summary")["requests"], 5)
        host.json("plugin", "enable", "extra-usage", "--apply")
        self.assertEqual(host.invoke("telemetry.sync", app="claude", apply=True)["usage"]["records"], 0)
        # A separately discovered completion supersedes the draft, even when
        # its source clock is earlier. Sync must update one existing request.
        fixture = json.loads(originals["claude"])
        fixture["message"]["id"] = "msg_late"
        for name, stamp, reason, output in (("draft", AT + 1, None, 1),
                                            ("done", STAMP, "end_turn", 8)):
            fixture["timestamp"] = stamp
            fixture["message"]["stop_reason"] = reason
            fixture["message"]["usage"]["output_tokens"] = output
            write_lines(files["claude"].with_name(name + ".jsonl"), fixture)
            result = host.invoke("telemetry.sync", app="claude", apply=True)
            self.assertEqual(result["usage"]["records"], 1)
            summary = host.invoke("telemetry.summary")
            self.assertEqual((summary["requests"], summary["output"]), (6, 110 + output))
        self.assertEqual(host.invoke("telemetry.sync", app="claude", apply=True)["usage"]["records"], 0)
        for cache in (host.home / "data/extra-usage").glob("*.db"):
            self.assertNotIn(PRIVATE.encode(), cache.read_bytes())


if __name__ == "__main__":
    unittest.main()
