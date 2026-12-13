#!/usr/bin/env python3
"""Isolated contract tests: fake local API, SQLite, OAuth store, Codex and systemd."""
import base64
import contextlib
import copy
import datetime as dt
import fcntl
import importlib.util
import io
import json
import os
from pathlib import Path
import shutil
import signal
import sqlite3
import subprocess
import sys
import tempfile
import threading
import time
import unittest
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from unittest.mock import patch
from urllib.parse import parse_qs

ROOT = Path(__file__).resolve().parents[1]
TOMLI = importlib.util.find_spec("tomli")
spec = importlib.util.spec_from_file_location("kicker_v2", ROOT / "scripts/kicker_v2.py")
k = importlib.util.module_from_spec(spec)
spec.loader.exec_module(k)


def token(claims):
    encode = lambda obj: base64.urlsafe_b64encode(json.dumps(obj).encode()).decode().rstrip("=")
    return encode({"alg": "RS256"}) + "." + encode(claims) + ".fixture-signature"


def auth(account):
    claims = {"sub": "user-" + account, "exp": int(time.time()) + 3600,
              "https://api.openai.com/auth": {"chatgpt_account_id": "workspace-" + account}}
    return {"auth_mode": "chatgpt", "OPENAI_API_KEY": None,
            "last_refresh": dt.datetime.now(dt.timezone.utc).isoformat(),
            "tokens": {"account_id": "workspace-" + account, "id_token": token(claims),
                       "access_token": token(claims), "refresh_token": "SECRET-refresh-" + account}}


def report(provider, used=0, reset=2000000000):
    return {"schemaVersion": 1, "app": "codex", "providerId": provider,
            "status": "ok", "available": True, "queriedAt": int(time.time() * 1000),
            "target": {"kind": {"kind": "codexOAuth"}},
            "result": {"type": "subscription", "quota": {"success": True, "tiers": [
                {"name": "five_hour", "utilization": used, "resetsAt": str(reset)},
                {"name": "seven_day", "utilization": used, "resetsAt": str(reset + 1000000)}]}}}


class KickerTests(unittest.TestCase):
    def setUp(self):
        self.tmp = tempfile.TemporaryDirectory(prefix="kicker-v2-test-")
        self.addCleanup(self.tmp.cleanup)
        self.base = Path(self.tmp.name)
        self.runtime = self.base / "runtime"
        self.runtime.mkdir(mode=0o700)
        self.config = self.base / "cc-switch"
        self.config.mkdir()
        self.database = self.config / "cc-switch.db"
        self.catalog = [{"id": p, "name": "Name " + p} for p in ("p1", "p2")]
        self.responses = {p: report(p) for p in ("p1", "p2")}
        self.requests, self.pushes = [], []
        self.http_status, self.delay, self.drip = {}, {}, {}
        self.after_query = None
        self.after_credentials = None
        self.api_token = "a" * 64
        self.credential_token = "c" * 64
        self.credentials = {}
        self.records = {}
        self.store = {"version": 2, "accounts": {}}
        with sqlite3.connect(self.database) as connection:
            connection.execute("CREATE TABLE providers (id TEXT, app_type TEXT, settings_config TEXT, meta TEXT)")
            for p in ("p1", "p2"):
                a = auth(p)
                self.credentials[p] = {"schemaVersion": 1, "app": "codex", "providerId": p,
                    "status": "ok", "credentials": {"accountId": p, "chatgptAccountId": "workspace-" + p,
                    "accessToken": a["tokens"]["access_token"], "idToken": a["tokens"]["id_token"],
                    "expiresAt": (time.time() + 3600) * 1000, "lastRefresh": a["last_refresh"]}}
                record = {"settings": {"auth": a, "config": 'model = "provider-model"\n[projects."/sensitive"]\ntrust_level = "trusted"\n'},
                          "meta": {"providerType": "codex_oauth", "authBinding": {
                              "source": "managed_account", "authProvider": "codex_oauth", "accountId": p}}}
                self.records[p] = record
                connection.execute("INSERT INTO providers VALUES (?, 'codex', ?, ?)",
                                   (p, json.dumps(record["settings"]), json.dumps(record["meta"])))
                self.store["accounts"][p] = {"account_id": p, "chatgpt_account_id": "workspace-" + p,
                                            "refresh_token": a["tokens"]["refresh_token"],
                                            "id_token": a["tokens"]["id_token"]}
        k.write_json(self.config / "codex_oauth_auth.json", self.store)
        self.bin = self.base / "bin"
        self.bin.mkdir()
        self.events = self.base / "events.jsonl"
        self.mode = self.base / "mode"
        self.mode.write_text("ok")
        codex = self.bin / "codex"
        codex.write_text(f'''#!{sys.executable}
import json, os, pathlib, sys, time
h = pathlib.Path(os.environ["CODEX_HOME"])
a = json.loads((h / "auth.json").read_text())
record = {{"workspace": a["tokens"]["account_id"], "refresh": a["tokens"]["refresh_token"],
 "home": str(h), "args": sys.argv[1:], "config": (h / "config.toml").read_text(),
 "auth_mode": (h / "auth.json").stat().st_mode & 511, "dir_mode": h.stat().st_mode & 511,
 "env_override": any(k.startswith(("OPENAI_", "CHATGPT_")) for k in os.environ),
 "proxy": os.environ.get("HTTPS_PROXY")}}
with open(os.environ["KICKER_EVENTS"], "a") as f: f.write(json.dumps(record) + "\\n")
mode = pathlib.Path(os.environ["KICKER_MODE"]).read_text()
if mode == "sleep": time.sleep(60)
if mode == "fail": print("SECRET-do-not-print", file=sys.stderr); sys.exit(7)
''')
        codex.chmod(0o700)
        self.env = {**os.environ, "HOME": str(self.base), "CODEX_HOME": str(self.base / "native"),
                    "XDG_CONFIG_HOME": str(self.base / "config"), "XDG_RUNTIME_DIR": str(self.runtime),
                    "XDG_STATE_HOME": str(self.base / "state"),
                    "TMPDIR": str(self.base), "PATH": str(self.bin) + ":" + os.environ["PATH"],
                    "KICKER_EVENTS": str(self.events), "KICKER_MODE": str(self.mode),
                    "OPENAI_API_KEY": "SECRET-env-override"}
        # The installed tomli may be in the real user's site-packages. Fixture
        # HOME must not accidentally hide this declared dependency from children.
        if TOMLI is not None:
            self.env["PYTHONPATH"] = str(Path(TOMLI.origin).parent.parent) + os.pathsep + os.environ.get("PYTHONPATH", "")
        self.patcher = patch.dict(os.environ, self.env)
        self.patcher.start()
        self.addCleanup(self.patcher.stop)
        self.start_server()
        self.options = k.options_from(k.parser().parse_args([
            "configure", "--providers", "p1,p2", "--cc-switch-db", str(self.database),
            "--quota-api-file", str(self.descriptor)]))
        self.options["state_file"] = str(self.runtime / "state.json")
        k.write_json(self.runtime / "options.json", self.options)

    def start_server(self):
        owner = self

        class Handler(BaseHTTPRequestHandler):
            def log_message(self, *args):
                pass

            def do_GET(self):
                self.respond(None)

            def do_POST(self):
                body = self.rfile.read(int(self.headers.get("Content-Length", 0)))
                self.respond(body)

            def respond(self, body):
                try:
                    if self.path.startswith("/push/"):
                        owner.pushes.append(parse_qs(body.decode()))
                        response, code = {"success": True}, owner.http_status.get("push", 200)
                    else:
                        credential_request = self.path == "/v1/auth/codex/access-token"
                        capability = owner.credential_token if credential_request else owner.api_token
                        if self.headers.get("Authorization") != "Bearer " + capability:
                            self.send_error(401)
                            return
                        if self.path == "/v1/quota/providers":
                            response = {"schemaVersion": 1, "app": "codex", "providers": owner.catalog}
                            key = "catalog"
                        elif credential_request:
                            key = "credentials"
                            provider = json.loads(body)["providerId"]
                            response = owner.credentials[provider]
                            if owner.after_credentials:
                                owner.after_credentials(provider)
                        else:
                            request = json.loads(body)
                            owner.requests.append(request)
                            key = request["providerId"]
                            response = owner.responses[key]
                            if owner.after_query:
                                owner.after_query(key)
                        code = owner.http_status.get(key, 200)
                        time.sleep(owner.delay.get(key, 0))
                    raw = response if isinstance(response, bytes) else json.dumps(response).encode()
                    self.send_response(code)
                    if code == 302:
                        self.send_header("Location", "http://example.invalid/do-not-follow")
                    self.send_header("Content-Length", str(len(raw)))
                    self.end_headers()
                    if owner.drip.get(self.path):
                        for byte in raw:
                            self.wfile.write(bytes([byte]))
                            self.wfile.flush()
                            time.sleep(owner.drip[self.path])
                    else:
                        self.wfile.write(raw)
                except (BrokenPipeError, ConnectionResetError):
                    pass

        self.server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        thread = threading.Thread(target=self.server.serve_forever, daemon=True)
        thread.start()
        self.addCleanup(self.server.server_close)
        self.addCleanup(self.server.shutdown)
        self.url = f"http://127.0.0.1:{self.server.server_port}"
        self.descriptor = self.config / "quota-api.json"
        k.write_json(self.descriptor, {"schemaVersion": 1, "baseUrl": self.url, "token": self.api_token})
        self.credential_descriptor = self.config / "credentials-api.json"
        k.write_json(self.credential_descriptor,
                     {"schemaVersion": 1, "baseUrl": self.url, "token": self.credential_token})

    def save(self, provider):
        record = self.records[provider]
        with sqlite3.connect(self.database) as connection:
            connection.execute("UPDATE providers SET settings_config=?,meta=? WHERE id=?",
                               (json.dumps(record["settings"]), json.dumps(record["meta"]), provider))

    def run_cycle(self):
        k.write_json(self.runtime / "options.json", self.options)
        output = io.StringIO()
        with contextlib.redirect_stderr(output):
            status = k.cycle(self.runtime)
        self.assertNotIn("SECRET-", output.getvalue())
        self.assertNotIn(self.api_token, output.getvalue())
        return status, output.getvalue()

    def kicks(self):
        return [json.loads(line) for line in self.events.read_text().splitlines()] if self.events.exists() else []

    def shell(self, *args, wait=True):
        command = ["bash", str(ROOT / "agent-subscription-kicker-v2.sh"), "--providers", "p1,p2",
                   "--cc-switch-db", str(self.database), "--quota-api-file", str(self.descriptor), *args]
        if wait:
            return subprocess.run(command, env=self.env, capture_output=True, text=True, timeout=15)
        return subprocess.Popen(command, env=self.env, stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)

    def test_multi_provider_kick_isolated_and_no_source_writes(self):
        before = self.database.read_bytes(), (self.config / "codex_oauth_auth.json").read_bytes()
        self.options["proxy"] = "http://proxy.test:7890"
        status, output = self.run_cycle()
        self.assertEqual(status, 0, output)
        events = self.kicks()
        self.assertEqual([e["workspace"] for e in events], ["workspace-p1", "workspace-p2"])
        for event in events:
            self.assertEqual(event["refresh"], "")
            self.assertEqual(event["auth_mode"], 0o600)
            self.assertEqual(event["dir_mode"], 0o700)
            self.assertFalse(Path(event["home"]).exists())
            self.assertFalse(event["env_override"])
            self.assertNotIn("projects", event["config"])
            self.assertEqual(event["proxy"], "http://proxy.test:7890")
            self.assertIn("--ephemeral", event["args"])
        self.assertEqual(before, (self.database.read_bytes(), (self.config / "codex_oauth_auth.json").read_bytes()))

    def test_reset_jitter_iso_equivalence_and_real_reset(self):
        self.run_cycle()
        self.run_cycle()
        self.assertEqual(len(self.kicks()), 2)
        self.responses["p1"]["result"]["quota"]["tiers"][0]["resetsAt"] = "2033-05-18T03:33:20Z"
        self.run_cycle()
        self.assertEqual(len(self.kicks()), 2)
        self.responses["p1"] = report("p1", reset=2000000010)
        self.run_cycle()
        self.assertEqual(len(self.kicks()), 2)
        self.responses["p1"] = report("p1", reset=2000000040)
        self.run_cycle()
        self.assertEqual(len(self.kicks()), 3)

    def test_nonzero_usage_no_kick_then_zero_same_window_no_kick(self):
        self.responses = {p: report(p, used=7) for p in ("p1", "p2")}
        self.assertEqual(self.run_cycle()[0], 0)
        self.responses = {p: report(p) for p in ("p1", "p2")}
        self.assertEqual(self.run_cycle()[0], 0)
        self.assertEqual(self.kicks(), [])

    def test_provider_failures_do_not_stop_others(self):
        self.http_status["p1"] = 429
        status, output = self.run_cycle()
        self.assertEqual(status, 1)
        self.assertIn("http_429", output)
        self.assertEqual([e["workspace"] for e in self.kicks()], ["workspace-p2"])
        del self.http_status["p1"]
        self.run_cycle()
        self.assertEqual(len(self.kicks()), 2)

    def test_invalid_responses_never_kick_and_other_provider_continues(self):
        for response in (b"broken", {**report("wrong")}, {**report("p1"), "schemaVersion": 2},
                         {**report("p1"), "status": []}, b"x" * (k.MAX_RESPONSE + 1)):
            with self.subTest(response_type=type(response).__name__):
                self.responses["p1"] = response
                self.assertEqual(self.run_cycle()[0], 1)
        self.assertEqual([e["workspace"] for e in self.kicks()], ["workspace-p2"])

    def test_disabled_and_invalid_tier_fail_without_kick(self):
        for status in ("disabled", "login_expired", "not_available"):
            self.responses["p1"] = {**report("p1"), "status": status}
            self.assertEqual(self.run_cycle()[0], 1)
        self.responses["p1"] = report("p1")
        self.responses["p1"]["result"]["quota"]["tiers"][0]["resetsAt"] = None
        self.assertEqual(self.run_cycle()[0], 1)
        self.assertEqual(len(self.kicks()), 1)

    def test_descriptor_security_and_restart_rotation(self):
        original = self.descriptor.read_text()
        for url in ("http://example.com:12", "http://127.0.0.1:12/path", "http://127.0.0.1:0", "http://127.0.0.1:65536"):
            k.write_json(self.descriptor, {"schemaVersion": 1, "baseUrl": url, "token": self.api_token})
            with self.assertRaises(k.Failure): k.QuotaApi(self.descriptor)
        self.descriptor.write_text(original)
        self.descriptor.chmod(0o644)
        with self.assertRaises(k.Failure): k.QuotaApi(self.descriptor)
        self.descriptor.chmod(0o600)
        link = self.config / "link"
        link.symlink_to(self.descriptor)
        with self.assertRaises(k.Failure): k.QuotaApi(link)
        self.run_cycle()
        self.api_token = "b" * 64
        self.assertEqual(self.run_cycle()[0], 1)
        self.start_server()  # New port and token, same discovery path.
        self.assertEqual(self.run_cycle()[0], 0)
        self.assertEqual(len(self.kicks()), 2)

    def test_http_timeout_redirect_and_proxy_bypass(self):
        os.environ["HTTP_PROXY"] = "http://127.0.0.1:1"
        os.environ["NO_PROXY"] = ""
        self.assertIn("providers", k.http_json(self.url + "/v1/quota/providers", self.api_token))
        self.delay["catalog"] = 0.2
        with self.assertRaisesRegex(k.Failure, "timed_out"):
            k.http_json(self.url + "/v1/quota/providers", self.api_token, timeout=0.02)
        self.delay.clear()
        self.http_status["catalog"] = 302
        with self.assertRaisesRegex(k.Failure, "http_302"):
            k.http_json(self.url + "/v1/quota/providers", self.api_token)

    def test_http_deadline_bounds_slow_stream(self):
        self.drip["/v1/quota/providers"] = 0.01
        started = time.monotonic()
        with self.assertRaisesRegex(k.Failure, "timed_out"):
            k.http_json(self.url + "/v1/quota/providers", self.api_token, timeout=0.08)
        self.assertLess(time.monotonic() - started, 0.5)

    def test_stale_database_and_rotated_refresh_snapshot_are_ignored(self):
        self.options["providers"] = ["p1"]
        a = self.records["p1"]["settings"]["auth"]
        claims = k.jwt_claims(a["tokens"]["access_token"])
        claims["exp"] = 1
        a["tokens"]["access_token"] = token(claims)
        self.save("p1")
        self.store["accounts"]["p1"]["refresh_token"] = "SECRET-new-generation"
        k.write_json(self.config / "codex_oauth_auth.json", self.store)
        status, output = self.run_cycle()
        self.assertEqual(status, 0, output)
        self.records["p1"]["settings"]["auth"] = {}
        self.save("p1")
        (self.config / "codex_oauth_auth.json").unlink()
        self.assertEqual(self.run_cycle()[0], 0)
        self.assertEqual(len(self.kicks()), 1)

    def test_credential_expiry_and_identity_mismatch_fail_closed(self):
        self.options["providers"] = ["p1"]
        bundle = self.credentials["p1"]["credentials"]
        bundle["expiresAt"] = (time.time() + 150) * 1000
        self.assertIn("expired", self.run_cycle()[1])
        bundle["expiresAt"] = (time.time() + 3600) * 1000
        other = k.jwt_claims(bundle["idToken"])
        other["sub"] = "different-user-same-workspace"
        bundle["idToken"] = token(other)
        self.assertIn("token_identity_mismatch", self.run_cycle()[1])
        bundle["accountId"] = "p2"
        self.assertIn("managed_identity_mismatch", self.run_cycle()[1])
        self.assertEqual(self.kicks(), [])

    def test_binding_change_and_mid_query_edit(self):
        self.options["providers"] = ["p1"]
        self.run_cycle()
        self.records["p1"] = copy.deepcopy(self.records["p2"])
        self.credentials["p1"] = copy.deepcopy(self.credentials["p2"])
        self.credentials["p1"]["providerId"] = "p1"
        self.save("p1")
        self.run_cycle()
        self.assertEqual([e["workspace"] for e in self.kicks()], ["workspace-p1", "workspace-p2"])
        self.responses["p1"] = report("p1", reset=2000000500)
        def edit(_):
            self.records["p1"]["settings"]["config"] += "# changed\n"
            self.save("p1")
        self.after_query = edit
        self.assertIn("changed_during_query", self.run_cycle()[1])
        self.assertEqual(len(self.kicks()), 2)

    def test_credential_capability_rotation_and_no_snapshot_fallback(self):
        self.options["providers"] = ["p1"]
        self.options["check_only"] = True
        self.credential_token = "d" * 64
        self.assertIn("http_401", self.run_cycle()[1])
        self.start_server()
        self.assertEqual(self.run_cycle()[0], 0)
        k.write_json(self.credential_descriptor,
                     {"schemaVersion": 1, "baseUrl": self.url, "token": self.api_token})
        self.assertIn("http_401", self.run_cycle()[1])
        self.credential_descriptor.unlink()
        self.assertIn("file_unavailable", self.run_cycle()[1])
        self.assertEqual(self.kicks(), [])

    def test_credential_response_failures_and_binding_race(self):
        self.options["providers"] = ["p1"]
        original = copy.deepcopy(self.credentials["p1"])
        for changes in ({"status": []}, {"status": "refresh_failed"}, {"providerId": "p2"},
                        {"schemaVersion": 2}, {"credentials": {}}):
            self.credentials["p1"] = {**original, **changes}
            self.assertEqual(self.run_cycle()[0], 1)
        self.credentials["p1"] = original
        def edit(_):
            self.records["p1"]["meta"]["authBinding"]["accountId"] = "p2"
            self.save("p1")
        self.after_credentials = edit
        self.assertIn("provider_changed_during_credentials", self.run_cycle()[1])
        self.assertEqual(self.kicks(), [])

    def test_successful_windows_survive_runtime_restart(self):
        self.options["state_file"] = str(self.base / "persistent/state.json")
        self.assertEqual(self.run_cycle()[0], 0)
        self.runtime = self.base / "runtime-after-restart"
        self.runtime.mkdir(mode=0o700)
        self.assertEqual(self.run_cycle()[0], 0)
        self.assertEqual(len(self.kicks()), 2)

    def test_native_identity_must_match_and_custom_routing_rejected(self):
        self.options["providers"] = ["p1"]
        self.responses["p1"]["target"]["kind"]["kind"] = "subscriptionTool"
        self.records["p1"]["meta"] = {}
        self.save("p1")
        # A caller's CODEX_HOME is deliberately different from cc-switch's path.
        native = self.base / "native-override" / "auth.json"
        native.parent.mkdir()
        k.write_json(self.config / "settings.json", {"codexConfigDir": str(native.parent)})
        k.write_json(native, auth("p2"))
        self.assertIn("native_identity_mismatch", self.run_cycle()[1])
        k.write_json(native, auth("p1"))
        self.assertEqual(self.run_cycle()[0], 0)
        self.records["p1"]["settings"]["config"] = 'model_provider = "custom"'
        self.save("p1")
        self.options["check_only"] = True
        self.assertIn("unsupported_subscription_routing", self.run_cycle()[1])

    def test_native_account_switch_during_query_discards_observation(self):
        self.options["providers"] = ["p1"]
        self.responses["p1"]["target"]["kind"]["kind"] = "subscriptionTool"
        self.records["p1"]["meta"] = {}
        self.save("p1")
        native = self.base / ".codex/auth.json"
        native.parent.mkdir()
        k.write_json(native, auth("p2"))
        self.after_query = lambda _: k.write_json(native, auth("p1"))
        self.assertIn("native_identity_changed_during_query", self.run_cycle()[1])
        self.assertEqual(self.kicks(), [])

    def test_script_balances_and_check_only_no_kick_or_notification(self):
        self.options["check_only"] = True
        self.responses["p2"]["result"] = {"type": "script", "quota": {"success": True, "data": [
            {"planName": "Credits", "total": 10, "remaining": 8, "unit": "USD"}]}}
        status, output = self.run_cycle()
        self.assertEqual(status, 0, output)
        self.assertIn("would kick", output)
        self.assertIn("remaining=8", output)
        self.assertEqual(self.kicks(), [])
        self.assertEqual(self.pushes, [])

    def enable_push(self):
        token_file = self.base / "push-token"
        token_file.write_text("SECRET-push-token")
        self.options.update(message_pusher_url=self.url, message_pusher_username="test-user",
                            message_pusher_channel="test-channel", message_pusher_token_file=str(token_file))

    def test_failure_retry_notifications_and_push_failure_does_not_block(self):
        self.options["providers"] = ["p1"]
        self.enable_push()
        self.mode.write_text("fail")
        self.assertEqual(self.run_cycle()[0], 1)
        self.assertEqual(self.run_cycle()[0], 1)
        titles = [p["title"][0] for p in self.pushes]
        self.assertEqual(sum(t.endswith("Failed") for t in titles), 1)
        self.assertEqual(sum(t.endswith("Required") for t in titles), 2)
        self.mode.write_text("ok")
        self.http_status["push"] = 500
        self.assertEqual(self.run_cycle()[0], 0)
        self.responses["p1"] = report("p1", reset=2000000500)
        self.mode.write_text("fail")
        self.run_cycle()
        self.assertEqual(sum(p["title"][0].endswith("Failed") for p in self.pushes), 2)
        self.assertEqual(self.pushes[0]["description"], ["p1"])
        self.assertIn("本地时间", self.pushes[0]["content"][0])

    def test_kick_timeout_cleans_credentials(self):
        self.options["providers"] = ["p1"]
        self.mode.write_text("sleep")
        with patch.object(k, "KICK_TIMEOUT", 0.1):
            status, output = self.run_cycle()
        self.assertEqual(status, 1)
        self.assertIn("kick_timed_out", output)
        self.assertEqual(list(self.runtime.glob("kick-*")), [])

    def test_shell_once_check_only_failure_and_shared_v1_lock(self):
        result = self.shell("--once", "--check-only")
        self.assertEqual(result.returncode, 0, result.stderr)
        self.http_status["p1"] = 500
        result = self.shell("--once", "--check-only")
        self.assertEqual(result.returncode, 1)
        lock = self.runtime / f"agent-subscription-kicker.{os.getuid()}.lock"
        with lock.open("w") as stream:
            fcntl.flock(stream, fcntl.LOCK_EX | fcntl.LOCK_NB)
            result = self.shell("--once")
            self.assertEqual(result.returncode, 2)
            self.assertIn("another kicker", result.stderr)
        self.assertEqual(list(self.base.glob("agent-subscription-kicker-v2.*")), [])

    def test_shell_interrupt_kills_child_and_cleans_temp_auth(self):
        self.mode.write_text("sleep")
        process = self.shell(wait=False)
        try:
            deadline = time.monotonic() + 5
            while not self.kicks() and time.monotonic() < deadline:
                time.sleep(0.02)
            self.assertTrue(self.kicks())
            process.terminate()
            process.communicate(timeout=5)
            self.assertEqual(process.returncode, 143)
            self.assertFalse(Path(self.kicks()[0]["home"]).exists())
            self.assertEqual(list(self.base.glob("agent-subscription-kicker-v2.*")), [])
        finally:
            if process.poll() is None:
                process.kill()
            process.communicate()

    def test_argument_validation_and_missing_provider(self):
        for providers in ("", "p1,", "p1,p1"):
            args = k.parser().parse_args(["configure", "--providers", providers])
            with self.assertRaises(k.Failure): k.options_from(args)
        self.options["providers"] = ["missing", "p2"]
        status, output = self.run_cycle()
        self.assertEqual(status, 1)
        self.assertIn("missing_from_catalog", output)
        self.assertEqual(len(self.kicks()), 1)

    def test_service_replaces_original_unit_and_preserves_service_name(self):
        project = self.base / "project with spaces"
        project.mkdir()
        entry = project / "agent-subscription-kicker-v2.sh"
        entry.write_text("#!/bin/bash\n")
        syslog = self.base / "systemctl-log"
        systemctl = self.bin / "systemctl"
        systemctl.write_text(f"#!{sys.executable}\nimport json,sys\nwith open({str(syslog)!r},'a') as f: f.write(json.dumps(sys.argv[1:])+'\\n')\n")
        systemctl.chmod(0o700)
        args = k.parser().parse_args(["install", "--entrypoint", str(entry), "--providers", "p1,p2",
                                     "--cc-switch-db", str(self.database), "--interval", "17"])
        destination = Path(self.env["XDG_CONFIG_HOME"]) / "systemd/user" / "agent-subscription-kicker.service"
        destination.parent.mkdir(parents=True)
        destination.write_text("[Service]\nExecStart=/old/kicker\n")
        k.service(args)
        self.assertEqual(k.SERVICE, "agent-subscription-kicker.service")
        self.assertTrue(destination.is_symlink())
        wrapper = project / "artifacts/agent-subscription-kicker-v2.sh"
        self.assertIn("--interval 17", wrapper.read_text())
        self.assertIn(str(self.database), wrapper.read_text())
        self.assertNotIn("SECRET", wrapper.read_text())
        self.assertIn("UMask=0077", destination.read_text())
        if shutil.which("systemd-analyze"):
            verified = subprocess.run(["systemd-analyze", "--user", "verify", str(destination.resolve())],
                                      capture_output=True, text=True, timeout=15)
            self.assertEqual(verified.returncode, 0, verified.stderr)
        args.action = "uninstall"
        k.service(args)
        self.assertFalse(destination.is_symlink())
        for line in syslog.read_text().splitlines():
            command = json.loads(line)
            self.assertNotIn("agent-subscription-kicker-v2.service", command)
        self.assertIn(["--user", "restart", "agent-subscription-kicker.service"],
                      [json.loads(line) for line in syslog.read_text().splitlines()])
        self.assertTrue(wrapper.exists())


if __name__ == "__main__":
    unittest.main()
