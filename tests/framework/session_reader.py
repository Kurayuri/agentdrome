"""Local-only conversation access. Synthetic Codex homes, no listeners or upstream calls."""
import copy
import hashlib
import json
import os
from pathlib import Path
import sys
import tempfile
import unittest

from support import BIN, Host


def message(role, text, at=1700000002):
    return {"type": "response_item", "timestamp": at,
            "payload": {"type": "message", "role": role, "content": text}}


def lines(*records):
    return "".join(json.dumps(row, ensure_ascii=False) + "\n" for row in records).encode()


def ref(row):
    return {"id": row["id"], "revision": row["revision"]}


def fingerprint(file):
    info = file.stat()
    return info.st_ino, info.st_mtime_ns, hashlib.sha256(file.read_bytes()).digest()


@unittest.skipUnless(sys.platform.startswith("linux"), "Linux session reader")
class SessionReader(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        h = self.h = Host(tmp.name, "local", "standalone")
        self.home = Path(h.env["CODEX_HOME"])
        self.logs = self.home / "sessions/2026/01/02"
        self.logs.mkdir(parents=True)
        self.file = self.logs / "rollout-demo.jsonl"
        self.file.write_bytes(lines(
            {"type": "session_meta", "payload": {"id": "demo", "forked_from_id": "parent",
                "base_instructions": "private-system", "cwd": "/private-project"}},
            {"type": "event_msg", "payload": {"type": "user_message", "message": "legacy-duplicate"}},
            message("developer", "private-developer"),
            message("user", "<environment_context>private-home"),
            message("user", [{"type": "input_text", "text": "第一问 顾客示例"},
                             {"type": "input_image", "image_url": "private-media"}]),
            {"type": "response_item", "payload": {"type": "function_call_output", "output": "private-tool"}},
            message("assistant", [{"type": "output_text", "text": "测试\r\nFinal answer"}]),
            {"type": "event_msg", "payload": {"type": "agent_message", "message": "legacy-duplicate"}},
        ))
        self.data = h.home / "data/reader"
        info = next((p for p in h.json("plugin", "list") if p["manifest"]["id"] == "reader"), None)
        if info is None:
            info = h.json("plugin", "install", BIN.with_name("agentdrome-reader"), "--trust")
        self.external = not info["builtin"]
        if not info["enabled"]:
            h.json("plugin", "enable", "reader", "--apply")
        self.manifest = info["manifest"]

    def call(self, action, body=None, apply=False, fail=False):
        return self.h.invoke("sessions." + action, body, app="codex", apply=apply, fail=fail)

    def test_search_read_and_canonical_text(self):
        self.assertIn("session-content", self.manifest["permissions"])
        self.assertEqual(self.manifest["apps"], ["codex"])
        caps = self.manifest["capabilities"]
        self.assertTrue(all(c["visibility"] == "local" for c in caps))
        effects = {c["id"]: c["effect"] for c in caps}
        self.assertEqual(effects, {"sessions." + k: v for k, v in [
            ("search", "read"), ("read", "read"), ("export", "read"), ("storage", "read"),
            ("archive", "write"), ("import", "write"), ("hide", "write")]})
        archived = self.home / "archived_sessions"
        archived.mkdir()
        (archived / "rollout-old.jsonl").write_bytes(lines(
            {"type": "session_meta", "payload": {"session_id": "old"}},
            {"type": "event_msg", "timestamp": 1700000000,
             "payload": {"type": "user_message", "message": "archived fixture"}},
        ))
        first = self.call("search", {"limit": 1})
        self.assertEqual((first["total"], first["next_offset"], first["skipped"]), (2, 1, 0))
        last = self.call("search", {"limit": 1, "offset": first["next_offset"]})
        self.assertIsNone(last["next_offset"])
        self.assertTrue(last["items"][0]["native_archived"])
        self.assertEqual(last["items"][0]["session_id"], "old")
        found = self.call("search", {"query": "fINal", "scope": "active"})
        row, = found["items"]
        self.assertEqual((row["session_id"], row["parent_id"], row["match_index"]), ("demo", "parent", 1))
        self.assertEqual(row["messages"], 2)
        self.assertIn("Final answer", row["snippet"])
        page = self.call("read", dict(ref(row), limit=1))
        self.assertEqual(page["messages"][0]["text"], "第一问 顾客示例")
        follow = self.call("read", dict(ref(row), offset=page["next_offset"]))
        self.assertEqual(follow["messages"][0]["text"], "测试\nFinal answer")
        self.assertIsNone(follow["next_offset"])
        display = json.dumps([first, page, follow, self.call("export", ref(row))])
        for value in ["legacy-duplicate", "private-", str(self.home)]:
            self.assertNotIn(value, display)
        self.assertFalse(list(self.data.iterdir()))

    def test_environment_cards_before_and_after_questions(self):
        card = "<environment_context>\r\n<cwd>private-context</cwd>\r\n</environment_context>"
        block = {"type": "input_text", "text": card}
        self.file.write_bytes(lines(
            {"type": "session_meta", "payload": {"id": "mixed"}},
            message("user", [block, {"type": "input_text", "text": "先问"}]),
            message("user", ["再问", block]),
            message("user", "  " + card + "\r\n    保留缩进"),
            message("user", ["之前", card + "紧接的问题", block, "之后"]),
            message("assistant", "答复"),
        ))
        original = fingerprint(self.file)
        result = self.call("search", {"query": "先问"})
        row, = result["items"]
        self.assertEqual((row["title"], row["snippet"], row["match_index"]), ("先问", "先问", 0))
        self.assertEqual(self.call("search", {"query": "private-context"})["total"], 0)
        page = self.call("read", ref(row))
        exported = self.call("export", ref(row))
        for messages in [page["messages"], exported["bundle"]["session"]["messages"]]:
            self.assertEqual([m["text"] for m in messages],
                             ["先问", "再问", "    保留缩进", "之前\n紧接的问题\n之后", "答复"])
        self.assertEqual(fingerprint(self.file), original)

    def test_event_fallback_filters_only_leading_user_cards(self):
        card = "<environment_context>private-event</environment_context>"
        example = "<environment_context>示例</environment_context>"
        self.file.write_bytes(lines(
            {"type": "session_meta", "payload": {"id": "legacy"}},
            {"type": "event_msg", "payload": {"type": "user_message",
                "message": card + "\n" + card + "\n继续提问"}},
            message("user", [card, {"type": "input_text", "text": "  " + card}]),
            {"type": "event_msg", "payload": {"type": "user_message",
                "message": ["请解释 " + example, card]}},
            {"type": "event_msg", "payload": {"type": "agent_message", "message": example}},
        ))
        row, = self.call("search", {"query": "继续提问"})["items"]
        data = self.call("export", ref(row))
        self.assertEqual([m["text"] for m in data["bundle"]["session"]["messages"]],
                         ["继续提问", "请解释 " + example, example])
        self.assertEqual(self.call("search", {"query": "private-event"})["total"], 0)

    def test_reversible_labels_without_touching_native_logs_or_usage(self):
        # Use an independent non-forked transcript for the usage baseline.
        rows = [json.loads(line) for line in self.file.read_bytes().splitlines()]
        del rows[0]["payload"]["forked_from_id"]
        self.file.write_bytes(lines(*rows))
        with self.file.open("ab") as stream:
            stream.write(lines(
                {"type": "turn_context", "payload": {"model": "fixture"}},
                {"type": "event_msg", "timestamp": 1700000003, "payload": {
                    "type": "token_count", "info": {"total_token_usage": {
                        "input_tokens": 10, "output_tokens": 5, "cached_input_tokens": 2}}}},
            ))
        self.h.invoke("telemetry.sync", {"quota": False}, app="codex", apply=True)
        history = self.h.invoke("telemetry.history")["records"]
        self.assertEqual(len(history), 1)
        row, = self.call("search")["items"]
        original = fingerprint(self.file)
        request = dict(ref(row), archived=True)
        plan = self.call("archive", request)
        self.assertNotIn("顾客示例", json.dumps(plan, ensure_ascii=False))
        self.assertFalse(list(self.data.iterdir()))
        archived = self.call("archive", request, apply=True)
        self.assertEqual(plan, archived)
        self.assertTrue(archived["archived"])
        self.assertFalse(archived["native_modified"])
        self.assertEqual(self.call("search", {"scope": "active"})["total"], 0)
        self.call("archive", request, apply=True, fail=True)
        self.call("hide", dict(ref(archived), hidden=True), apply=True, fail=True)
        restored = self.call("archive", dict(ref(archived), archived=False), apply=True)
        self.assertFalse(restored["archived"])
        self.assertNotEqual(restored["revision"], row["revision"])
        self.assertEqual(fingerprint(self.file), original)
        self.assertFalse(any("顾客示例".encode() in p.read_bytes() for p in self.data.iterdir()))
        self.h.json("plugin", "disable", "reader", "--apply")
        if self.external:
            self.h.json("plugin", "uninstall", "reader", "--apply")
        self.call("search", fail=True)
        self.assertEqual(self.h.invoke("telemetry.history")["records"], history)
        self.assertEqual(fingerprint(self.file), original)

    def test_export_import_storage_and_reversal(self):
        row, = self.call("search")["items"]
        data = self.call("export", ref(row))
        expected_id = "i-" + data["bundle"]["sha256"]
        plan = self.call("import", data)
        self.assertEqual(plan["id"], expected_id)
        self.assertNotIn("顾客示例", json.dumps(plan, ensure_ascii=False))
        self.assertFalse(list(self.data.iterdir()))
        self.assertEqual(plan, self.call("import", data, apply=True))
        self.assertFalse(self.call("import", data, apply=True)["changed"])
        copy_file = self.data / (expected_id + ".json")
        self.assertEqual(copy_file.stat().st_mode & 0o777, 0o600)
        self.file.rename(self.home / "unavailable")
        imported, = self.call("search", {"scope": "imported"})["items"]
        self.assertEqual((imported["origin"], imported["parent_id"]), ("imported", "parent"))
        self.assertEqual(self.call("export", ref(imported)), data)
        hidden = self.call("hide", dict(ref(imported), hidden=True), apply=True)
        self.assertEqual(self.call("search")["total"], 0)
        self.assertEqual(self.call("search", {"scope": "hidden"})["total"], 1)
        self.assertTrue(self.call("import", data, apply=True)["hidden"])
        before = fingerprint(copy_file)
        preview = self.call("storage")
        self.assertTrue(preview["preview_only"])
        self.assertEqual(preview["candidates"], {"files": 1, "bytes": copy_file.stat().st_size})
        self.assertEqual(preview["live"]["files"], 0)
        self.assertEqual(fingerprint(copy_file), before)
        restored = self.call("hide", dict(ref(hidden), hidden=False), apply=True)
        self.assertEqual(self.call("read", ref(restored))["session"]["messages"], 2)
        self.assertEqual(self.call("storage")["candidates"]["files"], 0)
        self.assertNotIn("顾客示例", json.dumps(self.h.json("audit"), ensure_ascii=False))

    def test_rejects_unsafe_files_and_stale_content(self):
        external = self.home / "outside"
        external.write_bytes(self.file.read_bytes())
        (self.logs / "rollout-link.jsonl").symlink_to(external)
        (self.logs / "another").symlink_to(self.logs)
        os.link(external, self.logs / "rollout-hard.jsonl")
        os.mkfifo(self.logs / "rollout-pipe.jsonl")
        (self.logs / "rollout-malformed.jsonl").write_bytes(b'{"bad":"fixture"\n')
        result = self.call("search")
        self.assertGreaterEqual(result["skipped"], 5)
        row, = result["items"]
        data = self.call("export", ref(row))
        self.call("read", {"id": "../../outside"}, fail=True)
        self.call("search", {"path": str(external)}, fail=True)
        self.call("storage", {"delete": True}, fail=True)
        with self.file.open("ab") as append:
            append.write(b'{"type":"response_item",')
            append.flush()
            self.call("read", ref(row), fail=True)
            self.call("archive", dict(ref(row), archived=True), apply=True, fail=True)
            current, = self.call("search")["items"]
            self.assertTrue(current["partial"])
            self.call("export", ref(current), fail=True)
        forged = copy.deepcopy(data)
        forged["bundle"]["session"]["messages"][0]["text"] = "modified"
        self.call("import", forged, apply=True, fail=True)
        forged = copy.deepcopy(data)
        forged["bundle"]["path"] = str(external)
        self.call("import", forged, apply=True, fail=True)
        target = self.data / ("i-" + data["bundle"]["sha256"] + ".json")
        target.symlink_to(external)
        original = fingerprint(external)
        self.call("import", data, apply=True, fail=True)
        self.assertTrue(target.is_symlink())
        self.assertEqual(fingerprint(external), original)

    def test_older_files_are_reachable_across_scan_windows(self):
        for i in range(2048):
            (self.logs / f"rollout-{i}.jsonl").write_bytes(lines(
                {"type": "session_meta", "payload": {"id": f"thread-{i}"}},
                message("user", "分页文本"),
            ))
        first = self.call("search", {"limit": 1})
        self.assertEqual(first["total"], 2048)
        self.assertEqual(first["next_offset"], 1)
        self.assertEqual(first["next_scan_offset"], 2048)
        last = self.call("search", {"scan_offset": first["next_scan_offset"]})
        self.assertEqual(last["total"], 1)
        self.assertIsNone(last["next_scan_offset"])
        self.assertNotEqual(first["items"][0]["id"], last["items"][0]["id"])


if __name__ == "__main__":
    unittest.main()
