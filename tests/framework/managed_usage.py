"""Collect from CLI homes selected by the actual launch bridge; no provider access."""
import json
from pathlib import Path
import tempfile
import unittest

from support import Host, until


def transcript(app, base, thread):
    if app == "codex":
        file = base / "sessions" / ("rollout-" + thread + ".jsonl")
        rows = [
            {"type": "session_meta", "payload": {"id": thread}},
            {"type": "event_msg", "timestamp": 100_001,
             "payload": {"type": "token_count", "info": {"total_token_usage": {
                 "input_tokens": 12, "cached_input_tokens": 4, "output_tokens": 2,
             }}}},
        ]
    else:
        file = base / "antigravity-cli/brain" / thread / ".system_generated/logs/transcript_full.jsonl"
        rows = [{"type": "PLANNER_RESPONSE", "status": "DONE", "model": "demo",
                 "timestamp": 100_002, "step_index": 2, "input_tokens": 8,
                 "cache_read_tokens": 4, "output_tokens": 2}]
    file.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
    file.write_text("".join(json.dumps(row) + "\n" for row in rows))
    return file


class ManagedUsage(unittest.TestCase):
    def setUp(self):
        storage = tempfile.TemporaryDirectory()
        self.addCleanup(storage.cleanup)
        self.host = Host(storage.name, "usage", "standalone")
        for app in ("codex", "agy"):
            binary = self.host.root / ("mock-" + app)
            var = "CODEX_HOME" if app == "codex" else "HOME"
            binary.write_text(
                '#!/usr/bin/python3\nimport json, os\n'
                f'print(json.dumps({{"profile": os.environ["{var}"]}}))\n'
            )
            binary.chmod(0o700)

    def test_opt_in_service_collects_both_apps_on_start_without_querying_quota(self):
        host = self.host
        for app, root in (("codex", ".codex"), ("agy", ".gemini")):
            transcript(app, host.root / root, "one")
            self.assertFalse(host.invoke("telemetry.health", app=app)["scheduled"])
        self.assertEqual(host.invoke("telemetry.summary")["requests"], 0)
        host.env.update(AGENTDROME_SYNC_SECONDS="60", AGENTDROME_SYNC_QUOTA="0")
        self.addCleanup(host.stop)
        host.start()
        for app in ("codex", "agy"):
            until(lambda: host.invoke("telemetry.health", app=app)["usage"].get("last_success"),
                  f"{app} startup collection")
            info = host.invoke("telemetry.health", app=app)
            self.assertTrue(info["scheduled"])
            self.assertFalse(info["quota"])
            self.assertNotIn("last_error", info)
            self.assertEqual((info["pending"], info["usage"]["remaining"]), (0, 0))
            self.assertEqual(host.invoke("telemetry.summary", {"app": app})["requests"], 1)
        self.assertEqual(host.invoke("telemetry.quota")["observations"], [])
        self.assertEqual(host.invoke("telemetry.summary")["requests"], 2)

    def test_profiles_join_without_resetting_cursor_or_exposing_paths(self):
        for app in ("codex", "agy"):
            with self.subTest(app=app):
                host = self.host
                native = host.root / (".codex" if app == "codex" else ".gemini")
                transcript(app, native, "default")
                first = host.invoke("usage.collect", app=app)
                self.assertEqual((len(first["records"]), first["managed_profiles"]), (1, 0))
                account = host.invoke("account.save", {"app": app, "name": "Personal",
                                      "kind": "native", "custody": "local"}, apply=True)
                home = Path(host.json("launch", app, "--account", account["id"])["profile"])
                self.assertTrue(home.is_relative_to(host.home))
                managed = home if app == "codex" else home / ".gemini"
                transcript(app, managed, "managed")
                transcript(app, managed, "default")  # Same session, copied between profiles.
                page = host.invoke("usage.collect", {"cursor": first["cursor"]}, app=app)
                self.assertEqual((len(page["records"]), page["managed_profiles"], page["deferred"]), (1, 1, 0))
                self.assertEqual(page["records"][0]["input"], 8)
                self.assertNotIn(str(home), json.dumps(page))
                self.assertNotIn(account["id"], json.dumps(page))
                self.assertIn("forbidden", host.invoke("runtime.transcripts", app=app, fail=True))
                for expected in (2, 0):
                    result = host.invoke("telemetry.sync", {"quota": False}, app=app, apply=True)
                    self.assertEqual(result["usage"]["records"], expected)
                self.assertEqual(host.invoke("telemetry.summary", {"app": app})["requests"], 2)

    def test_gemini_revision_and_disabled_adapter(self):
        host = self.host
        account = host.invoke("account.save", {"app": "agy", "name": "Test key",
                              "kind": "api_key", "custody": "local", "api_key": "synthetic-test-key"}, apply=True)
        provider = host.invoke("provider.save", {
            "app": "agy", "account_id": account["id"], "protocol": "gemini",
            "name": "Mock", "model": "demo", "base_url": "https://example.invalid",
        }, apply=True)
        host.invoke("provider.activate", {"provider_id": provider["id"]}, app="agy", apply=True)
        profile = Path(host.json("launch", "agy")["profile"])
        transcript("agy", profile / ".gemini", "managed")
        initial = host.invoke("usage.collect", app="agy")
        self.assertEqual((len(initial["records"]), initial["managed_profiles"]), (1, 1))
        host.json("plugin", "disable", "antigravity", "--apply")
        transcript("agy", host.root / ".gemini", "default")
        page = host.invoke("usage.collect", {"cursor": initial["cursor"]}, app="agy")
        self.assertEqual((len(page["records"]), page["managed_profiles"], page["deferred"]), (1, None, 1))
        host.json("plugin", "enable", "antigravity", "--apply")
        recovered = host.invoke("usage.collect", {"cursor": page["cursor"]}, app="agy")
        self.assertEqual((recovered["records"], recovered["deferred"]), ([], 0))


if __name__ == "__main__":
    unittest.main()
