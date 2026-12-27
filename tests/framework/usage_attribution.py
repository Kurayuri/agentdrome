"""Disposable native profiles. No real client, provider or login is used."""
import hashlib
import json
from pathlib import Path
import tempfile
import time
import unittest

from support import BIN, Host


def write_session(app, base, name, at):
    if app == "codex":
        path = base / "archived_sessions" / f"rollout-{name}.jsonl"
        rows = [
            {"type": "session_meta", "timestamp": at, "payload": {"id": name}},
            {"type": "turn_context", "payload": {
                "model": "requested", "service_tier": "priority", "reasoning_effort": "xhigh",
            }},
            {"type": "event_msg", "timestamp": at, "payload": {"type": "token_count",
             "info": {"model": "actual", "service_tier": "default", "response_id": "resp_private",
                      "last_token_usage": {"input_tokens": 15, "output_tokens": 8}}}},
        ]
    else:
        path = base / "brain" / name / ".system_generated/logs/transcript_full.jsonl"
        rows = [{"type": "PLANNER_RESPONSE", "status": "DONE", "model": "actual",
                 "request": {"model": "requested", "service_tier": "priority"},
                 "response_id": "resp_private", "service_tier": "default", "timestamp": at,
                 "content": "private sample", "step_index": 1, "input_tokens": 15, "output_tokens": 8}]
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text("".join(json.dumps(r) + "\n" for r in rows))
    return path


class Attribution(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.host = Host(tmp.name, "usage-history", "standalone")
        for app in ("codex", "agy"):
            binary = self.host.root / ("mock-" + app)
            variable = "CODEX_HOME" if app == "codex" else "HOME"
            binary.write_text(
                '#!/usr/bin/python3\nimport json, os\n'
                f'print(json.dumps({{"profile": os.environ["{variable}"]}}))\n'
            )
            binary.chmod(0o700)

    def profile(self, app, name, protocol="native"):
        account = {"app": app, "name": name, "kind": "native", "custody": "local"}
        if protocol == "gemini":
            account.update(kind="api_key", api_key="synthetic-credential")
        acct = self.host.invoke("account.save", account, apply=True)
        provider = {"app": app, "name": name + " route", "account_id": acct["id"],
                    "protocol": protocol, "model": "requested"}
        if protocol == "gemini":
            provider["base_url"] = "https://example.invalid"
        return acct, self.activate(provider)

    def activate(self, provider):
        saved = self.host.invoke("provider.save", provider, apply=True)
        self.host.invoke("provider.activate", {"provider_id": saved["id"]},
                         app=saved["app"], apply=True)
        home = Path(self.host.json("launch", saved["app"])["profile"])
        return saved, (home / ".gemini" if saved["app"] == "agy" else home)

    def test_named_instance_requires_an_unambiguous_historical_selection(self):
        h = self.host
        for app in ("codex", "agy"):
            with self.subTest(app=app):
                account = h.invoke("account.save", {"app": app, "name": "Research",
                    "kind": "native", "custody": "local"}, apply=True)

                def new_instance(name):
                    data = {"account_id": account["id"], "name": name}
                    saved = h.invoke("instance.save", data, app=app, apply=True)["instance"]
                    profile = Path(h.json("launch", app, "--instance", saved["id"])["profile"])
                    return saved["id"], (profile / ".gemini" if app == "agy" else profile)

                first, folder = new_instance("Instance One")
                now = int(time.time()) + 2
                write_session(app, folder, "older", 100)
                write_session(app, folder, "single", now)
                h.invoke("telemetry.sync", {"quota": False}, app=app, apply=True)
                scope = {"app": app, "instance": first}
                rows = h.invoke("telemetry.history", scope)["records"]
                self.assertEqual(len(rows), 1)
                original = rows[0]["metadata_v2"]
                self.assertEqual(original["evidence"], "selected")
                self.assertEqual(original["account_ref"], account["id"])
                self.assertEqual(original["instance"], first)
                self.assertNotIn(str(folder), json.dumps(rows))
                self.assertNotIn("Instance One", json.dumps(rows))

                second, other = new_instance("Instance Two")
                self.assertEqual(other, folder)
                write_session(app, folder, "shared", int(time.time()) + 3)
                h.invoke("telemetry.sync", {"quota": False}, app=app, apply=True)
                self.assertEqual(h.invoke("telemetry.history", scope)["records"][0]["metadata_v2"], original)
                self.assertEqual(h.invoke("analysis.usage", scope)["total"]["requests"], 1)
                self.assertEqual(h.invoke("telemetry.summary", {**scope, "instance": second})["requests"], 0)
                shared = h.invoke("telemetry.history", {**scope, "instance": "managed_cli"})["records"]
                self.assertEqual(len(shared), 2)
                self.assertEqual(shared[0]["metadata_v2"]["account_ref"], account["id"])
                self.assertNotIn("account_ref", shared[1]["metadata_v2"])

    def test_two_profiles_old_copies_and_account_renames(self):
        for app in ("codex", "agy"):
            with self.subTest(app=app):
                a, (first, directory_a) = self.profile(app, "First")
                now = int(time.time()) + 1
                write_session(app, directory_a, "before-selection", 100)
                one = write_session(app, directory_a, "one", now)
                initial = self.host.invoke("usage.collect", app=app)
                measured, historical = initial["records"]
                self.assertEqual(initial["coverage"], "complete")
                self.assertEqual(historical["metadata_v2"]["evidence"], "unknown")
                self.assertNotIn("account_ref", historical["metadata_v2"])
                self.assertEqual(measured["metadata_v2"]["account_ref"], a["id"])
                self.assertEqual(measured["provider"], first["id"])
                self.assertEqual(measured["metadata_v2"]["instance"], "managed_cli")
                self.assertEqual(measured["metadata_v2"]["evidence"], "selected")
                self.assertEqual(measured["metadata_v2"]["request_tier"], "priority")
                self.assertEqual(measured["metadata_v2"]["response_tier"], "default")
                self.assertEqual(measured["metadata_v2"]["request_id"],
                                 "response:" + hashlib.sha256(b"resp_private").hexdigest())
                self.assertEqual(measured["request_model"], "requested")
                self.assertEqual(measured["pricing_model"], "actual")
                self.assertEqual(measured["tier_source"], "response")
                b, (second, directory_b) = self.profile(app, "Second")
                self.host.invoke("account.save", {"id": a["id"], "app": app,
                                 "kind": "native", "custody": "local", "name": "Renamed"}, apply=True)
                write_session(app, directory_b, "one", now)
                write_session(app, directory_b, "two", int(time.time()) + 3)
                next_page = self.host.invoke("usage.collect", {"cursor": initial["cursor"]}, app=app)
                self.assertEqual(len(next_page["records"]), 1)
                second_row = next_page["records"][0]
                self.assertEqual(second_row["metadata_v2"]["account_ref"], b["id"])
                self.assertEqual(second_row["provider"], second["id"])
                self.assertEqual(second_row["metadata_v2"]["evidence"], "selected")
                one.unlink()  # The only extant copy of "one" is now in B.
                after = self.host.invoke("usage.collect", app=app)
                self.assertEqual(after["records"], [measured, historical, second_row])
                self.host.invoke("telemetry.sync", {"quota": False}, app=app, apply=True)
                rows = self.host.invoke("telemetry.history", {"app": app})["records"]
                self.assertEqual(len(rows), 3)
                by_id = {row["id"]: row["metadata_v2"] for row in rows}
                self.assertEqual(by_id[measured["id"]], measured["metadata_v2"])
                for private in [str(self.host.root), "resp_private", "private sample", "Renamed"]:
                    self.assertNotIn(private, json.dumps(rows))

    def test_cumulative_correction_preserves_request_identity_and_origin(self):
        account, (provider, directory) = self.profile("codex", "Mixed")
        start = int(time.time()) + 1
        path = directory / "sessions" / "rollout-mixed.jsonl"
        path.parent.mkdir(parents=True, exist_ok=True)

        def event(offset, count, field="total_token_usage"):
            info = {field: {"input_tokens": count, "output_tokens": count}}
            return {"type": "event_msg", "timestamp": start + offset,
                    "payload": {"type": "token_count", "info": info}}

        duplicate = event(3, 10)
        duplicate["payload"]["rate_limits"] = {"limit_id": "other-lane"}
        session = [
            {"type": "session_meta", "timestamp": start, "payload": {"id": "mixed"}},
            event(1, 10), event(2, 3, "last_token_usage"), duplicate,
        ]
        key = "codex_session:thread-v1:mixed:3"
        for total, revision in [(18, 1), (15, 2)]:
            # Different JSON lengths also force reinspection on coarse filesystems.
            path.write_text("".join(json.dumps(r) + "\n" for r in session + [event(4, total)]) + "\n" * revision)
            sync = self.host.invoke("telemetry.sync", {"quota": False}, app="codex", apply=True)
            self.assertEqual(sync["usage"]["conflicts"], 0)
            self.assertEqual(sync["usage"]["records"], 3 if revision == 1 else 1)
            rows = self.host.invoke("telemetry.history", {"app": "codex"})["records"]
            self.assertEqual(len(rows), 3)
            self.assertEqual((rows[0]["id"], rows[0]["revision"]), (key, revision))
            self.assertEqual(rows[0]["input"], total - 13)
            self.assertEqual(rows[0]["metadata_v2"]["account_ref"], account["id"])
            self.assertEqual(rows[0]["provider"], provider["id"])
            report = self.host.invoke("telemetry.summary", {"app": "codex"})
            self.assertEqual((report["requests"], report["input"], report["output"]), (3, total, total))

    def test_correction_from_rebuilt_index_cannot_reassign_a_moved_session(self):
        h = self.host
        a, (first, home_a) = self.profile("codex", "First")
        b, (_, home_b) = self.profile("codex", "Second")
        session = write_session("codex", home_a, "moved", int(time.time()) + 1)

        def history():
            return h.invoke("telemetry.history", {"app": "codex"})["records"]

        h.invoke("telemetry.sync", {"quota": False}, app="codex", apply=True)
        original = history()
        self.assertEqual(original[0]["provider"], first["id"])
        self.assertEqual(original[0]["metadata_v2"]["account_ref"], a["id"])

        moved = home_b / session.relative_to(home_a)
        moved.parent.mkdir(parents=True, exist_ok=True)
        session.rename(moved)
        h.json("plugin", "install", BIN.with_name("agentdrome-usage-rescan"),
               "--allow", "runtime.transcripts", "--trust")
        h.json("plugin", "bind", "usage.collect", "usage-rescan", "--app", "codex", "--apply")
        h.invoke("telemetry.sync", {"quota": False}, app="codex", apply=True)
        self.assertEqual(history(), original)

        # The new scanner's first revision has B's selection. A later counter
        # correction from that journal is not proof that B made A's request.
        moved.write_text(moved.read_text().replace('"input_tokens": 15', '"input_tokens": 116'))
        candidate = h.invoke("usage.collect", app="codex")["records"][0]
        self.assertEqual(candidate["metadata_v2"]["account_ref"], b["id"])
        self.assertEqual((candidate["input"], candidate["revision"]), (116, 2))
        h.invoke("telemetry.sync", {"quota": False}, app="codex", apply=True, fail=True)
        self.assertEqual(history(), original)
        conflict, = h.invoke("telemetry.conflicts", app="codex")["conflicts"]
        self.assertEqual(conflict["event"], original[0]["id"])
        retry = h.invoke("telemetry.retry", {"id": conflict["id"]}, app="codex")
        self.assertEqual(retry["original"]["records"][0]["input"], 116)
        h.invoke("telemetry.retry", {"id": conflict["id"]}, app="codex", apply=True, fail=True)
        self.assertEqual(history(), original)

    def test_delayed_collection_across_gemini_configuration_revisions(self):
        account, (first, home1) = self.profile("agy", "Managed", "gemini")
        provider = {key: first[key] for key in ("id", "app", "name", "account_id", "protocol", "base_url")}
        provider["model"] = "new-model"
        second, home2 = self.activate(provider)
        self.assertNotEqual(home1, home2)
        at = int(time.time()) + 1
        for home, thread in [(home1, "old"), (home2, "new")]:
            write_session("agy", home, thread, at)
        page = self.host.invoke("usage.collect", app="agy")
        self.assertEqual(page["managed_profiles"], 2)
        self.assertEqual({row["id"]: row["metadata_v2"]["provider_revision"] for row in page["records"]},
                         {"agy:old:1": str(first["revision"]), "agy:new:1": str(second["revision"])})
        for row in page["records"]:
            meta = row["metadata_v2"]
            self.assertEqual(meta["account_ref"], account["id"])
            self.assertEqual(len(meta["config_revision"]), 64)
        self.assertNotIn("synthetic-credential", json.dumps(page))
        self.assertNotIn("example.invalid", json.dumps(page))
        self.host.json("plugin", "disable", "antigravity", "--apply")
        write_session("agy", self.host.root / ".gemini", "default", at)
        fallback = self.host.invoke("usage.collect", {"cursor": page["cursor"]}, app="agy")
        self.assertEqual((fallback["coverage"], fallback["deferred"]), ("unavailable", 1))
        self.assertEqual(fallback["records"][0]["metadata_v2"]["evidence"], "unknown")


if __name__ == "__main__":
    unittest.main()
