"""Read-only default identity checks. No official clients, accounts or network providers."""
import hashlib
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

from quota_targets import LocalCodex, serve
from support import BIN, Host, port, until


CAP = "account.verify_default"
INPUT = {"quota": True, "verify_default": True}
WORKSPACE = "private-marker-workspace"
PROBE = r'''#!/usr/bin/python3
import json, os, pathlib, sys
root = pathlib.Path(__file__).parent
home = pathlib.Path(os.environ["CODEX_HOME"])
with (root / "commands").open("a") as log:
    print(" ".join(sys.argv[1:]), file=log)
assert sys.argv[1:] == ["app-server", "daemon", "version"]
socket = home / "s"
if (root / "override").is_file():
    socket = pathlib.Path((root / "override").read_text())
print(json.dumps({"status":"running","socketPath":str(socket)}))
'''


def login(home, identity=WORKSPACE):
    path = home / "auth.json"
    tmp = home / "synthetic"
    tmp.write_text(json.dumps({"auth_mode":"chatgpt", "OPENAI_API_KEY":None,
                               "tokens":{"account_id":identity, "access_token":"private-marker-token"}}))
    tmp.chmod(0o600)
    tmp.replace(path)
    return path


class Session(LocalCodex):
    def __init__(self, home, identity):
        super().__init__(home, identity)
        self.file = home / "config.toml"
        self.calls = []
        self.kind = "chatgpt"
        self.requires_auth = True
        self.config = {"model_provider":"openai"}
        self.change_after = None

    def dispatch(self, method, params):
        self.calls.append(method)
        if method == "initialize":
            return {}
        if method == "account/read":
            assert params == {"refreshToken":False}
            data = {"requiresOpenaiAuth":self.requires_auth,
                    "account":{"type":self.kind, "email":"private-marker@example.invalid"} if self.kind else None,
                    "workspaceRouting":{"chatgptAccountId":self.identity}}
        elif method == "config/read":
            assert params == {"includeLayers":True}
            layers = [{"name":{"type":"user", "file":str(self.file)}, "config":{}}] if self.file.is_file() else []
            data = {"config":self.config.copy(), "layers":layers}
        else:
            return super().dispatch(method, params)
        if self.change_after and method == self.change_after[0]:
            _, change = self.change_after
            self.change_after = None
            change()
        return data


class Proof(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory(prefix="", dir="/tmp")
        self.addCleanup(temp.cleanup)
        self.node = Host(temp.name, "n", "node")
        self.addCleanup(self.node.stop)
        self.home = Path(self.node.env["CODEX_HOME"])
        cli = Path(self.node.env["AGENTDROME_CODEX_BIN"])
        cli.write_text(PROBE)
        cli.chmod(0o700)
        self.commands = self.node.root / "commands"
        self.server = self.session(self.home)
        self.auth = login(self.home)

    def session(self, home, identity=WORKSPACE):
        server = Session(home, identity)
        serve(self, server)
        self.addCleanup(lambda: self.assertEqual(server.requests, 0))
        self.addCleanup(lambda: self.assertLessEqual(set(server.calls), {"initialize","account/read","config/read"}))
        return server

    def tearDown(self):
        if self.commands.is_file():
            self.assertEqual(set(self.commands.read_text().splitlines()), {"app-server daemon version"})

    def probe(self, expected=None):
        result = self.node.invoke(CAP, INPUT, app="codex")
        for text in ("private-marker", str(self.home), "access_token", "account_id", "refreshToken"):
            self.assertNotIn(text, json.dumps(result))
        self.assertEqual((result["app"],result["instance"],result["source"]), ("codex","default","daemon"))
        if expected is None:
            self.assertNotEqual(result["status"], "authenticated")
            self.assertNotEqual(result["quota"]["status"], "ready")
            self.assertEqual(set(result["quota"]), {"status"})
        else:
            digest = hashlib.sha256(f"codex\0{self.node.id}\0{expected}".encode()).hexdigest()
            self.assertIs(result["authenticated"], True)
            self.assertEqual(result["status"], "authenticated")
            self.assertEqual(result["quota"], {"status":"ready", "pool_ref":"native:" + digest,
                                               "verified_default":True})
        return result

    def test_two_samples_and_the_existing_quota_identity_agree_without_a_refresh(self):
        self.node.start()
        initial = self.auth.read_bytes()
        result = self.probe(WORKSPACE)
        self.assertEqual(self.server.calls, ["initialize","account/read","config/read","config/read","account/read"])
        self.assertEqual(self.auth.read_bytes(), initial)
        old = self.node.invoke("account.status", {"quota":True}, app="codex")
        self.assertEqual(old["quota"]["pool_ref"], result["quota"]["pool_ref"])
        self.assertNotIn("verified_default", old["quota"])
        self.assertNotIn("private-marker", json.dumps(self.node.json("audit")))
        self.auth.unlink()
        # Older ordinary quota listings still read the daemon alone.
        self.assertEqual(self.node.invoke("account.status", {"quota":True}, app="codex"), old)
        self.probe()

    def test_priority_and_home_scoped_daemon(self):
        other = self.node.root / "other"
        session = self.session(other, "private-marker-second")
        login(other, session.identity)
        self.node.env["AGENTDROME_CODEX_HOME"] = str(other)
        self.probe(session.identity)
        self.assertEqual(self.server.calls, [])
        self.node.env.pop("AGENTDROME_CODEX_HOME")
        self.node.env.pop("CODEX_HOME")
        self.probe(WORKSPACE)
        self.server.calls.clear()
        session.calls.clear()
        (self.node.root / "override").write_text(str(session.socket_path))
        self.probe()
        self.assertEqual((self.server.calls, session.calls), ([], []))

    def test_metadata_requires_a_private_owned_regular_file(self):
        self.auth.chmod(0o644)
        self.probe()
        self.auth.chmod(0o600)
        self.home.chmod(0o775)
        self.probe()
        self.home.chmod(0o755)
        other = self.home / "other"
        self.auth.rename(other)
        self.auth.symlink_to(other)
        self.probe()
        self.auth.unlink()
        os.link(other, self.auth)
        self.probe()
        self.auth.unlink()
        os.mkfifo(self.auth, mode=0o600)
        self.probe()
        self.auth.unlink()
        login(self.home)
        for content in ("{", " " * (512*1024 + 1), '{"tokens":["private-marker-workspace"]}',
                        '{"tokens":{"account_id":"a","account_id":"private-marker-workspace"}}',
                        '{"OPENAI_API_KEY":"private-marker","tokens":{"account_id":"private-marker-workspace"}}'):
            self.auth.write_text(content)
            self.probe()
        self.assertFalse(self.commands.exists())

    def test_signed_out_api_clients_mismatched_accounts_and_unproven_sessions_fail(self):
        server = self.server
        server.kind = None
        signed_out = self.probe()
        self.assertEqual(signed_out["status"], "signed_out")
        self.assertEqual(signed_out["quota"]["status"], "auth_expired")
        for kind in ("apiKey", "chatgptAuthTokens", "other"):
            server.kind = kind
            self.probe()
        server.kind = "chatgpt"
        server.requires_auth = False
        self.probe()
        server.requires_auth = True
        for identity in (None, "", "private-marker-other"):
            server.identity = identity
            self.probe()
        self.assertNotIn("config/read", server.calls)

    def test_file_and_live_configuration_must_both_use_native_routing(self):
        file = self.server.file
        for content in ("model_provider='private-marker'", "openai_base_url='https://example.invalid'",
                        "[model_providers.openai]\nbase_url='https://example.invalid'", "bad="):
            file.write_text(content)
            file.chmod(0o644)
            self.probe()
        self.assertFalse(self.commands.exists())
        file.write_text("model_provider='openai'\nmodel='sample'")
        self.probe(WORKSPACE)
        for config in ({"model_provider":"third-party"}, {"chatgpt_base_url":"private-marker"},
                       {"modelProviders":{"openai":{"baseUrl":"private-marker"}}}):
            self.server.config = config
            self.probe()

    def test_replacing_a_file_socket_or_session_during_verification_invalidates_the_sample(self):
        server = self.server
        for method, change in (
            ("account/read", lambda: login(self.home)),
            ("config/read", lambda: setattr(server, "identity", "private-marker-changed")),
            ("config/read", lambda: server.config.update(model_provider="third-party")),
            ("account/read", lambda: server.socket_path.unlink()),
        ):
            server.identity = WORKSPACE
            server.config = {"model_provider":"openai"}
            server.change_after = method, change
            self.assertEqual(self.probe()["quota"]["status"], "binding_changed")
            self.assertIsNone(server.change_after)

    def test_native_only_and_no_implicit_managed_capability(self):
        frame = json.dumps({"jsonrpc": "2.0", "id": 1, "method": "manifest"}) + "\n"
        def capabilities(program):
            raw = subprocess.run([BIN.with_name(program)], cwd=self.node.root, env=self.node.env,
                                 input=frame, text=True, capture_output=True, check=True, timeout=10)
            return {cap["id"]: cap for cap in json.loads(raw.stdout)["result"]["capabilities"]}
        native = capabilities("agentdrome-codex")[CAP]
        self.assertEqual((native["visibility"], native["effect"]), ("local", "read"))
        self.assertNotIn(CAP, capabilities("agentdrome-codex-managed"))
        self.assertFalse(self.commands.exists())

    def test_rejects_invalid_targets_payloads_and_peers_before_any_read(self):
        for args in ({}, {"quota":True}, {**INPUT,"quota":False}, {**INPUT,"account_id":"other"}):
            self.node.invoke(CAP, args, app="codex", fail=True)
        self.node.invoke(CAP, INPUT, app="agy", fail=True)
        self.node.invoke("account.status", INPUT, app="codex", fail=True)
        self.node.run("invoke", CAP, "--app", "codex", "--instance", "desktop", "--input", json.dumps(INPUT), fail=True)
        env = dict(self.node.env, AGENTDROME_HOST=str(BIN), AGENTDROME_PLUGIN_DATA=str(self.node.home))
        call = {"node":"actual", "local_node":"actual", "capability":CAP, "app":"codex",
                "instance":"default", "phase":"query", "input":INPUT}
        for bad in ({"local_node":""}, {"node":"other"}, {"phase":"apply"}, {"input":{**INPUT,"path":"bad"}}):
            frame = {"jsonrpc":"2.0","id":1,"method":"invoke","params":{**call,**bad}}
            rpc = subprocess.run([BIN.with_name("agentdrome-codex")], cwd=self.node.root, env=env,
                                 input=json.dumps(frame)+"\n", text=True, capture_output=True, check=True, timeout=10)
            self.assertIn("error", json.loads(rpc.stdout))
        hub = Host(self.node.root.parent, "h", "hub")
        self.addCleanup(hub.stop)
        addr = "127.0.0.1:" + str(port())
        hub.pair(self.node)
        self.node.pair(hub, "wss://" + addr)
        hub.start("--peer-listen", addr)
        self.node.start()
        until(lambda: hub.online(self.node), "paired with synthetic node")
        self.assertNotIn(CAP, json.dumps(hub.json("--node", self.node.id, "capabilities")))
        error = hub.invoke(CAP, INPUT, app="codex", target=self.node.id, fail=True)
        self.assertIn("forbidden", error)
        self.assertFalse(self.commands.exists())
        ordinary = hub.invoke("account.status", {"quota":True}, app="codex", target=self.node.id)
        self.assertNotIn("verified_default", ordinary["quota"])


if __name__ == "__main__":
    unittest.main()
