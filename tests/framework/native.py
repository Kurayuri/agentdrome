#!/usr/bin/env python3
"""Run bundled plugins through the real CLI, synthetic CLIs and a local Unix RPC fixture."""
import base64
from contextlib import closing
import hashlib
import json
from pathlib import Path
import shlex
import socketserver
import sqlite3
import struct
import subprocess
import sys
import tempfile
import threading
import traceback
import unittest

from support import BIN as BINARY, Host

SOURCE = "discarded-snapshot-secret"
KEY = "synthetic-new-key"
AMBIENT = "synthetic-inherited-key"

# This executable intentionally knows no real agent commands or user paths.
# A marker models lifetime. Neither start nor stop signals an operating-system PID.
MOCK = r'''
import json, os, subprocess, sys
from pathlib import Path

root = Path(__file__).resolve().parents[1]
codex = Path(__file__).name == "mock-codex"
args = sys.argv[1:]
if codex and args[:2] == ["app-server", "daemon"]:
    with (root / "calls").open("a") as out:
        print(args[2], file=out)
    running = root / "running"
    if args[2] == "version":
        print(json.dumps({"status": "running" if running.exists() else "stopped",
                          "socketPath": str(root / "rpc.sock"),
                          "appServerVersion": (root / "version").read_text()}))
    elif args[2] == "start":
        running.touch(exist_ok=False)
    elif args[2] == "stop":
        running.unlink()
    else:
        sys.exit(7)
    sys.exit()
if not codex:
    if args == ["help", "login"]:
        print("login --status")
        sys.exit()
    if args == ["help", "usage"]:
        print("usage --json")
        sys.exit()
    if args == ["usage", "--json"]:
        print('{"groups":[{"name":"Weekly","buckets":[{"id":"wk","remaining_fraction":0.75}]}]}')
        sys.exit()

vault_path = "AGENTDROME_VAULT_KEY_FILE" in os.environ
native = os.environ.get("CODEX_HOME" if codex else "GEMINI_CLI_HOME")
if native == str(root / "user" / (".codex" if codex else ".gemini")):
    result = {"home": native, "vault_path": vault_path}
    auth = root / "auth.json"
    if codex and auth.exists():
        helper = json.loads(auth.read_text())
        child = subprocess.run([helper["command"], *helper["args"]], cwd=helper["cwd"],
                               capture_output=True, timeout=15)
        result["helper_ok"] = child.returncode == 0 and child.stdout == b"synthetic-new-key"
    print(json.dumps(result))
    sys.exit()

home = Path(os.environ["CODEX_HOME" if codex else "HOME"]).resolve()
if not home.is_relative_to(root / "state"):
    sys.exit(8)
flag = home / "synthetic-authorized"
if args == (["login", "status"] if codex else ["login", "--status"]):
    sys.exit(0 if flag.exists() else 1)
if not codex and os.environ.get("XDG_DATA_HOME") != str(home / ".local/share"):
    sys.exit(9)
key = os.environ.get("OPENAI_API_KEY" if codex else "GEMINI_API_KEY")
if key is None and (not codex or args == ["login"]):
    flag.touch()
print(json.dumps({"home": str(home), "args": args, "key_present": key is not None, "vault_path": vault_path,
                  "correct_key": key == "synthetic-new-key",
                  "url": os.environ.get("GOOGLE_GEMINI_BASE_URL")}))
'''


class Rpc(socketserver.StreamRequestHandler):
    """Small RFC 6455 fixture for the single masked JSON text frames used by the adapter."""

    def handle(self):
        self.request.settimeout(5)
        self.rfile.readline()
        headers = {}
        while (line := self.rfile.readline().strip()):
            name, value = line.split(b":", 1)
            headers[name.lower()] = value.strip()
        seed = headers[b"sec-websocket-key"] + b"258EAFA5-E914-47DA-95CA-C5AB0DC85B11"
        accept = base64.b64encode(hashlib.sha1(seed).digest())
        self.wfile.write(b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\n"
                         b"Connection: Upgrade\r\nSec-WebSocket-Accept: " + accept + b"\r\n\r\n")
        while (header := self.rfile.read(2)):
            if header[0] == 0x88:
                break
            if header[0] != 0x81 or not header[1] & 0x80:
                raise ValueError("expected a masked text message")
            size = header[1] & 0x7F
            if size == 126:
                size, = struct.unpack("!H", self.rfile.read(2))
            elif size == 127:
                raise ValueError("unexpected large frame")
            mask = self.rfile.read(4)
            payload = bytes(b ^ mask[i % 4] for i, b in enumerate(self.rfile.read(size)))
            request = json.loads(payload)
            if request["method"] == "initialized":
                continue
            result = self.server.dispatch(request["method"], request.get("params", {}))
            data = json.dumps({"id": request["id"], "result": result}).encode()
            size = bytes([len(data)]) if len(data) < 126 else b"\x7e" + struct.pack("!H", len(data))
            self.wfile.write(b"\x81" + size + data)


class CodexServer(socketserver.UnixStreamServer):
    def __init__(self, base):
        super().__init__(str(base / "rpc.sock"), Rpc)
        self.errors = []
        self.file = str(base / "user/.codex/config.toml")
        self.config = {"unchanged": "keep"}
        self.writes = 0

    def handle_error(self, request, client_address):
        self.errors.append(traceback.format_exc())

    def dispatch(self, method, params):
        version = f"revision-{self.writes}"
        if method == "initialize":
            return {}
        if method == "account/read" and params.get("refreshToken") is False:
            return {"account": {"type": "chatgpt", "email": "redacted@fixture.invalid"}}
        if method == "account/rateLimits/read":
            return {"rateLimits": {"primary": {"usedPercent": 18}}}
        if method == "config/read":
            layer = {"name": {"type": "user", "file": self.file}, "version": version,
                     "config": self.config}
            return {"config": self.config, "layers": [layer] if params["includeLayers"] else []}
        if method == "configRequirements/read":
            return {"requirements": None}
        if method == "config/batchWrite":
            if params["expectedVersion"] != version or params["filePath"] != self.file:
                raise ValueError("write missed version check or targeted a different layer")
            for edit in params["edits"]:
                if edit["mergeStrategy"] != "replace":
                    raise ValueError("unexpected merge strategy")
                fields = edit["keyPath"].split(".")
                target = self.config
                for name in fields[:-1]:
                    target = target.setdefault(name, {})
                target[fields[-1]] = edit["value"]
            self.writes += 1
            return {"status": "ok"}
        raise ValueError(f"unexpected Codex method {method}")


def snapshot(path):
    rows = [
        ("codex", "responses", "Responses", {
            "auth": {"OPENAI_API_KEY": SOURCE},
            "config": "model='mock-codex'\nmodel_provider='relay'\n[model_providers.relay]\n"
                      "base_url='https://codex.invalid/v1'\nwire_api='responses'",
        }),
        ("agy", "gemini", "Gemini", {
            "config": {"model": "mock-gemini"},
            "env": {"GEMINI_API_KEY": SOURCE, "GOOGLE_GEMINI_BASE_URL": "https://agy.invalid"},
        }),
        ("codex", "native", "Codex account", {
            "config": "model='native-codex'", "auth": {"tokens": {"refresh_token": SOURCE}},
        }),
        ("agy", "native", "AGY account", {"config": {"model": "native-agy"}}),
        ("other", "unknown", "Ignored", {}),
    ]
    with closing(sqlite3.connect(path)) as db, db:
        db.execute("CREATE TABLE providers(app_type TEXT, id TEXT, name TEXT, settings_config TEXT)")
        db.executemany("INSERT INTO providers VALUES (?,?,?,?)",
                       [(app, key, name, json.dumps(config)) for app, key, name, config in rows])


class Native(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory(prefix="agentdrome-native-")
        self.addCleanup(tmp.cleanup)
        self.base = Path(tmp.name).resolve()
        self.home = self.base / "state" / "dev's lab"
        user = self.base / "user"
        tools = self.base / "bin"
        for directory in (self.home, user, tools, user / ".codex", user / ".gemini"):
            directory.mkdir(mode=0o700, parents=True)
        self.env = {
            "HOME": str(user), "PATH": str(tools), "AGENTDROME_PLUGIN_DIR": str(BINARY.parent),
            "AGENTDROME_CODEX_HOME": str(user / ".codex"),
            "AGENTDROME_AGY_HOME": str(user / ".gemini"),
            "OPENAI_API_KEY": AMBIENT, "GEMINI_API_KEY": AMBIENT,
        }
        for app in ("codex", "agy"):
            binary = tools / ("mock-" + app)
            binary.write_text(f"#!{sys.executable} -I\n" + MOCK)
            binary.chmod(0o700)
            self.env[f"AGENTDROME_{app.upper()}_BIN"] = str(binary)
        self.version = self.base / "version"
        self.version.write_text("0.118.0")
        self.source = self.base / "providers.db"
        snapshot(self.source)
        self.rpc = None

    def start_rpc(self):
        self.rpc = CodexServer(self.base)
        self.addCleanup(self.rpc.server_close)
        thread = threading.Thread(target=self.rpc.serve_forever, args=(0.02,), daemon=True)
        thread.start()
        self.addCleanup(thread.join, 2)
        self.addCleanup(self.rpc.shutdown)

    def tearDown(self):
        if self.rpc is not None:
            self.assertEqual(self.rpc.errors, [])
        for entry in self.home.rglob("*"):
            if entry.is_file() and not entry.is_symlink():
                payload = entry.read_bytes()
                for text in (SOURCE, KEY, AMBIENT):
                    self.assertFalse(text.encode() in payload, f"plaintext in {entry.name}")

    def cli(self, *args, data=None, reject=None):
        reply = subprocess.run(
            [BINARY, "--home", self.home, "--json", *args],
            input=json.dumps(data) if data is not None else "", env=self.env,
            cwd=self.base, text=True, capture_output=True, timeout=30,
        )
        for value in (SOURCE, KEY, AMBIENT, "redacted@fixture.invalid"):
            self.assertFalse(value in reply.stdout + reply.stderr, "sensitive field in CLI output")
        if reject is not None:
            self.assertNotEqual(reply.returncode, 0, args)
            self.assertIn(reject, reply.stderr)
            return None
        self.assertEqual(reply.returncode, 0, (args, reply.stderr[:500], self.rpc and self.rpc.errors))
        return json.loads(reply.stdout)

    def invoke(self, name, app=None, data=None, *, apply=False, reject=None):
        args = ["invoke", name, "--input", "-"]
        if app:
            args.extend(["--app", app])
        if apply:
            args.append("--apply")
        reply = self.cli(*args, data=data or {}, reject=reject)
        return reply["result"] if reply else None

    def import_catalog(self):
        data = {"path": str(self.source), "dry_run": False}
        applied = self.invoke("migration.providers", data=data, apply=True)
        self.assertEqual((applied["inserted"], applied["rebind_required"]), (4, 4))
        return {(row["app"], row["protocol"]): row for row in applied["items"]
                if row["status"] == "inserted"}

    def test_codex_lifecycle_and_quota(self):
        self.start_rpc()

        def manage(action, apply=True):
            return self.invoke("runtime." + action, "codex", apply=apply)

        self.assertEqual(manage("status", False)["status"], "stopped")
        self.assertEqual(manage("start", False)["action"], "runtime.start")
        self.assertFalse((self.base / "running").exists())
        self.assertEqual(manage("start")["status"], "running")
        self.assertEqual(manage("start")["status"], "running")
        self.assertEqual(manage("restart")["status"], "running")
        self.assertEqual(self.invoke("account.status", "codex")["status"], "authenticated")
        for app, percent in [("codex", 18), ("agy", 25)]:
            self.assertFalse(self.invoke("quota.collect", app)["inference"])
            result = self.invoke("quota.collect", app, apply=True)
            self.assertEqual(result["provider"], "native")
            self.assertEqual(result["metrics"][0]["percent"], percent)
        self.assertEqual(manage("stop")["status"], "stopped")
        self.assertEqual(manage("stop")["status"], "stopped")
        changes = [s for s in (self.base / "calls").read_text().splitlines() if s != "version"]
        self.assertEqual(changes, ["start", "stop", "start", "stop"])

    def test_native_profiles_use_official_cli_and_separate_homes(self):
        self.env["AGENTDROME_VAULT_KEY_FILE"] = str(self.base / "unused.key")
        providers = self.import_catalog()
        for app in ("codex", "agy"):
            item = providers[(app, "native")]
            account = {"account_id": item["id"]}
            self.assertEqual(self.invoke("account.status", app, account)["status"], "unavailable")
            guide = self.invoke("account.login", app, account)
            self.assertIn(item["id"], guide["command"])
            args = ["launch", app, "--account", item["id"]]
            if app == "codex":
                args.extend(["--", "login"])
            self.assertEqual(shlex.split(guide["command"]),
                             ["agentdrome", "--home", str(self.home), *args])
            authorized = self.cli(*args)
            self.assertFalse(authorized["key_present"])
            self.assertFalse(authorized["vault_path"])
            status = self.invoke("account.status", app, account)
            self.assertEqual(status["status"], "authenticated")
            self.assertEqual(status["command"], guide["command"])
            if app == "agy":
                self.assertIn("system_keyring_may_be_shared", status["warnings"])
            choice = self.invoke("provider.activate", app, {"provider_id": item["id"]}, apply=True)
            self.assertEqual(choice["scope"], "managed_cli")
            self.assertEqual(shlex.split(choice["command"]),
                             ["agentdrome", "--home", str(self.home), "launch", app])
            if app == "codex":
                self.assertEqual(choice["login"], guide["command"])
            launched = self.cli("launch", app)
            self.assertEqual(launched["home"], authorized["home"])
            self.assertEqual(launched["args"], ["--model", item["model"]])
            self.assertFalse(launched["key_present"])
            # A one-off selection gets its own directory without changing the binding.
            second = self.invoke("account.save", app, {
                "name": "Second user", "app": app, "kind": "native", "custody": "local",
            }, apply=True)
            args[3] = second["id"]
            alternate = self.cli(*args)
            self.assertNotEqual(alternate["home"], authorized["home"])
            self.assertEqual(self.cli("launch", app)["home"], authorized["home"])
        self.assertFalse((self.base / "calls").exists())

    def test_provider_models_stay_literal_and_invalid_options_cannot_displace_a_selection(self):
        app = "codex"
        account = self.invoke("account.save", app, {
            "name": "Synthetic", "app": app, "kind": "native", "custody": "local",
        }, apply=True)
        data = {"app": app, "account_id": account["id"], "protocol": "native"}
        ok = self.invoke("provider.save", app, dict(data, name="Tagged", model="demo@v1"), apply=True)
        self.invoke("provider.activate", app, {"provider_id": ok["id"]}, apply=True)
        self.assertEqual(self.cli("launch", app)["args"], ["--model", "demo@v1"])
        bad = self.invoke("provider.save", app, dict(data, name="Bad", model="--help"), apply=True)
        self.invoke("provider.activate", app, {"provider_id": bad["id"]}, apply=True, reject="启动参数")
        self.assertEqual(self.cli("launch", app)["args"], ["--model", "demo@v1"])

    def test_service_selects_native_targets_across_shells(self):
        service = Host(self.base, "running", "standalone")
        service.env.update(self.env)
        self.addCleanup(service.stop)
        service.start()
        # A second shell has neither the service's executables nor its profiles.
        for app in ("codex", "agy"):
            prefix = "AGENTDROME_" + app.upper()
            service.env[prefix + "_BIN"] = str(self.base / "missing")
            service.env[prefix + "_HOME"] = str(self.base / "wrong")
            service.env["AGENTDROME_VAULT_KEY_FILE"] = str(self.base / "unused.key")
            launched = service.json("launch", app)
            self.assertEqual(launched["home"], self.env[prefix + "_HOME"])
            self.assertFalse(launched["vault_path"])

    def test_deactivate_only_clears_the_managed_selection(self):
        providers = self.import_catalog()
        for app in ("codex", "agy"):
            with self.subTest(app=app):
                item = providers[(app, "native")]
                account = {"account_id": item["id"]}
                args = ["launch", app, "--account", item["id"]]
                if app == "codex":
                    args.extend(["--", "login"])
                signed_in = self.cli(*args)
                self.invoke("provider.activate", app, {"provider_id": item["id"]}, apply=True)
                self.cli("invoke", "provider.deactivate", "--app", app, "--instance", "desktop",
                         "--apply", reject="default")
                plan = self.invoke("provider.deactivate", app)
                self.assertEqual(plan["scope"], "managed_cli")
                self.assertEqual((plan["provider_id"], plan["revision"]), (item["id"], 1))
                self.assertEqual(self.cli("launch", app)["home"], signed_in["home"])
                cleared = self.invoke("provider.deactivate", app, apply=True)
                self.assertTrue(cleared["changed"])
                self.assertEqual(shlex.split(cleared["command"]),
                                 ["agentdrome", "--home", str(self.home), "launch", app])
                self.assertEqual(self.cli("launch", app)["home"], self.env[f"AGENTDROME_{app.upper()}_HOME"])
                self.assertEqual(self.invoke("account.status", app, account)["status"], "authenticated")
                self.assertFalse(self.invoke("provider.deactivate", app, apply=True)["changed"])
        self.assertFalse((self.base / "calls").exists())

    def test_agy_config_root_fallback_and_precedence(self):
        alternate = self.base / "alternate"
        alternate.mkdir()
        (alternate / "antigravity-unified-session").touch()
        self.env["GEMINI_CLI_HOME"] = str(alternate)
        self.assertEqual(self.invoke("account.status", "agy")["file_slot"], "legacy")
        self.env.pop("AGENTDROME_AGY_HOME")
        self.assertEqual(self.invoke("account.status", "agy")["file_slot"], "unified")

    def test_catalog_rebind_and_versioned_activation(self):
        external = self.base / "external.key"
        external.write_bytes(bytes(range(32)))
        external.chmod(0o600)
        self.env["AGENTDROME_VAULT_KEY_FILE"] = str(external)
        self.start_rpc()
        original = self.source.read_bytes()
        data = {"path": str(self.source)}
        preview = self.invoke("migration.providers", data=data, apply=True)
        self.assertEqual((preview["matched"], preview["skipped"], preview["inserted"]), (4, 1, 0))
        self.assertEqual(self.invoke("provider.list")["providers"], [])
        providers = self.import_catalog()
        repeat = self.invoke("migration.providers", data={**data, "dry_run": False}, apply=True)
        self.assertEqual((repeat["inserted"], repeat["duplicates"]), (0, 4))
        self.assertEqual(len(self.invoke("account.list")["accounts"]), 4)
        self.assertEqual(self.source.read_bytes(), original)
        self.invoke("runtime.start", "codex", apply=True)
        for app, protocol in [("codex", "responses"), ("agy", "gemini")]:
            item = providers[(app, protocol)]
            target = {"provider_id": item["id"]}
            self.invoke("provider.activate", app, target, apply=True, reject="补录")
            self.assertEqual(self.rpc.writes, 0)
            update = {"id": item["id"], "name": item["name"], "app": app,
                      "kind": "api_key", "custody": "local", "api_key": KEY}
            self.assertEqual(self.invoke("account.save", app, update, apply=True)["status"], "ready")
        codex = providers[("codex", "responses")]
        target = {"provider_id": codex["id"]}
        self.version.write_text("0.117.0")
        self.invoke("provider.activate", "codex", target, apply=True, reject="0.118.0")
        self.version.write_text("0.118.0")
        self.assertEqual(self.invoke("provider.activate", "codex", target)["scope"], "new_threads")
        self.assertEqual(self.rpc.writes, 0)
        result = self.invoke("provider.activate", "codex", target, apply=True)
        self.assertEqual(result["status"], "verified")
        self.assertEqual(self.rpc.writes, 1)
        config = self.rpc.config
        self.assertEqual((config["unchanged"], config["model"]), ("keep", "mock-codex"))
        route = config["model_providers"][config["model_provider"]]
        self.assertEqual(route["base_url"], "https://codex.invalid/v1")
        self.assertFalse(KEY in json.dumps(config))
        auth = route["auth"]
        self.assertEqual(auth["command"], str(BINARY))
        self.assertEqual(auth["cwd"], str(self.home))
        self.assertEqual(auth["args"], ["--home", str(self.home), "credential", "--app", "codex",
                                        "--provider", codex["id"], "--revision", "1"])
        self.assertFalse((self.home / "data/accounts/vault.key").exists())
        (self.base / "auth.json").write_text(json.dumps(auth))
        self.assertTrue(self.cli("launch", "codex")["helper_ok"])
        # The app-server's Responses default is not a managed CLI selection.
        saved = json.dumps(self.rpc.config, sort_keys=True)
        result = self.invoke("provider.deactivate", "codex", apply=True)
        self.assertFalse(result["changed"])
        self.assertIn("app-server", result["message"])
        self.assertEqual(json.dumps(self.rpc.config, sort_keys=True), saved)
        self.assertEqual(self.rpc.writes, 1)
        helper = subprocess.run([BINARY, *auth["args"]], cwd=self.home, env=self.env,
                                capture_output=True, timeout=30)
        self.assertTrue(helper.returncode == 0 and helper.stdout == KEY.encode())
        gemini = providers[("agy", "gemini")]
        self.invoke("provider.activate", "agy", {"provider_id": gemini["id"]}, apply=True)
        launched = self.cli("launch", "agy")
        self.assertFalse(launched["vault_path"])
        self.assertTrue(launched["correct_key"])
        self.assertEqual(launched["url"], "https://agy.invalid")
        settings = Path(launched["home"]) / ".gemini/antigravity-cli/settings.json"
        self.assertTrue(settings.resolve().is_relative_to(self.home))
        self.assertEqual(json.loads(settings.read_text()), {"modelProvider": "gemini", "model": "mock-gemini"})
        # Reimport after credential entry must keep the user's bindings.
        self.assertEqual(self.invoke("migration.providers", data={**data, "dry_run": False},
                                     apply=True)["duplicates"], 4)
        self.assertTrue(self.cli("launch", "agy")["correct_key"])
        # Changing the catalog invalidates both the old command and managed profile.
        for item in (codex, gemini):
            changed = {key: item[key] for key in ("id", "app", "name", "base_url", "protocol")}
            changed.update(account_id=item["id"], model="replacement-model")
            revision = self.invoke("provider.save", item["app"], changed, apply=True)
            self.assertEqual(revision["revision"], 2)
        stale = subprocess.run([BINARY, *auth["args"]], cwd=self.home, env=self.env,
                               capture_output=True, timeout=30)
        self.assertNotEqual(stale.returncode, 0)
        self.assertEqual(stale.stdout, b"")
        self.cli("launch", "agy", reject="重新启用")
        self.assertEqual(json.loads(settings.read_text())["model"], "mock-gemini")
        self.cli("audit")

    def test_reimport_respects_deleted_provider(self):
        item = self.import_catalog()[("agy", "gemini")]
        key = {"id": item["id"]}
        self.invoke("account.save", "agy", {
            **key, "name": item["name"], "app": "agy", "kind": "api_key",
            "custody": "local", "api_key": KEY,
        }, apply=True)
        target = {"provider_id": item["id"]}
        self.invoke("provider.activate", "agy", target, apply=True)
        self.assertTrue(self.cli("launch", "agy")["correct_key"])
        self.invoke("provider.remove", "agy", key, apply=True)
        self.assertIn(item["id"], self.invoke("provider.list")["retired"])
        # The source reused its ID for a different endpoint. The local account
        # still exists, but neither that account nor its old CLI selection
        # should become bound to the replacement endpoint.
        with closing(sqlite3.connect(self.source)) as db, db:
            db.execute("UPDATE providers SET settings_config=replace(settings_config,?,?) "
                       "WHERE app_type='agy' AND id='gemini'",
                       ("https://agy.invalid", "https://new.invalid"))
        data = {"path": str(self.source), "dry_run": False}
        for apply in (False, True):
            report = self.invoke("migration.providers", data=data, apply=apply)
            self.assertEqual((report["inserted"], report["duplicates"]), (0, 4))
            deleted = next(row for row in report["items"] if row["id"] == item["id"])
            self.assertEqual(deleted["base_url"], "https://new.invalid")
            self.assertEqual(deleted["status"], "duplicate")
            self.assertIn("已删除", deleted["reason"])
        catalog = self.invoke("provider.list")
        self.assertNotIn(item["id"], [row["id"] for row in catalog["providers"]])
        self.assertEqual(self.invoke("account.get", "agy", key)["status"], "ready")
        self.invoke("provider.activate", "agy", target, apply=True, reject="找不到")
        self.cli("launch", "agy", reject="找不到")
        self.assertTrue(self.invoke("provider.deactivate", "agy", apply=True)["changed"])
        self.assertEqual(self.cli("launch", "agy")["home"], self.env["AGENTDROME_AGY_HOME"])
        self.assertEqual(self.invoke("account.get", "agy", key)["status"], "ready")


if __name__ == "__main__":
    unittest.main()
