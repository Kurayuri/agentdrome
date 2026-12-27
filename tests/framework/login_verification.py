"""Verify official login completion against disposable CLIs and local Unix sockets."""
import json
from pathlib import Path
import sqlite3
import tempfile
import unittest

from managed_instances import profile
from quota_targets import LocalCodex, account, serve
from support import Host, port, until


SYNTHETIC_CLI = r'''#!/usr/bin/python3
import json, os, pathlib, sys
root = pathlib.Path(__file__).parent
codex = sys.argv[0].endswith("codex")
home = pathlib.Path(os.environ["CODEX_HOME" if codex else "HOME"])
args = " ".join(sys.argv[1:])
with (root / "calls").open("a") as out:
    print(args, file=out)
if codex and args == "app-server daemon version":
    print(json.dumps({"status":"running", "socketPath":str(home / "s")}))
elif not codex and args == "help login":
    print("login --status" if not (root / "legacy").exists() else "unknown subcommand")
elif args == ("login status" if codex else "login --status"):
    print("private-marker@fixture.invalid")
    sys.exit(0 if (home / "logged-in").exists() else 1)
else:
    raise AssertionError(args)
'''


class Session(LocalCodex):
    reads = 0
    rebind = None

    def dispatch(self, method, params):
        if method == "account/read":
            self.reads += 1
            assert params == {"refreshToken": False}
            if self.rebind:
                self.rebind()
                self.rebind = None
            if self.identity is None:
                return {"account": None, "requiresOpenaiAuth": True}
        return super().dispatch(method, params)


def write_account(home, identifier):
    file = home / "auth.json"
    file.write_text(json.dumps({"tokens": {"account_id": identifier}}))
    file.chmod(0o600)


class Login(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory(prefix="", dir="/tmp")
        self.addCleanup(tmp.cleanup)
        self.node = Host(tmp.name, "n", "node")
        self.addCleanup(self.node.stop)
        self.calls = self.node.root / "calls"
        for app in ("CODEX", "AGY"):
            cli = Path(self.node.env["AGENTDROME_" + app + "_BIN"])
            cli.write_text(SYNTHETIC_CLI)
            cli.chmod(0o700)

    def server(self, folder, identifier="private-marker-workspace"):
        folder.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
        server = Session(folder, identifier)
        serve(self, server)
        self.addCleanup(lambda: self.assertEqual(server.requests, 0))
        return server

    def verify(self, app, item=None):
        args = {"account_id": item["id"], "account_revision": item["revision"]} if item else {}
        result = self.node.invoke("account.verify", args, app=app)
        self.assertEqual(result["scope"], "managed_cli" if item else "current_login")
        self.assertEqual(result.get("account_id"), args.get("account_id"))
        self.assertEqual(result["verified"], result["status"] == "verified")
        for token in ("private-marker", str(self.node.root), "pool_ref"):
            self.assertNotIn(token, json.dumps(result))
        return result

    def test_current_login_is_not_managed_identity(self):
        self.assertEqual(self.node.invoke("account.login", app="codex")["command"], "codex login")
        self.assertFalse(self.calls.exists())
        home = self.node.root / ".codex"
        current = self.server(home)
        self.assertEqual(self.verify("codex")["status"], "authenticated")
        write_account(home, "private-marker-other")
        mismatch = self.verify("codex")
        self.assertEqual(mismatch["status"], "login_mismatch")
        self.assertEqual(mismatch["login_status"], "authenticated")
        current.identity = None
        self.assertEqual(self.verify("codex")["status"], "signed_out")
        self.assertEqual(current.reads, 3)
        self.assertEqual(self.calls.read_text().splitlines(), ["app-server daemon version"] * 3)

    def test_default_cli_only_checks_remain_separate_from_managed_login(self):
        codex = self.node.root / ".codex"
        codex.mkdir(mode=0o700)
        self.assertEqual(self.verify("codex")["status"], "unverified")
        (codex / "logged-in").touch()
        self.assertEqual(self.verify("codex")["status"], "authenticated")
        self.assertEqual(self.verify("agy")["status"], "signed_out")
        (self.node.root / "logged-in").touch()
        self.assertEqual(self.verify("agy")["status"], "authenticated")
        (self.node.root / "legacy").touch()
        self.assertEqual(self.verify("agy")["status"], "unverified")
        self.assertEqual(self.calls.read_text().splitlines(),
                         ["app-server daemon version", "login status"] * 2 +
                         ["help login", "login --status"] * 2 + ["help login"])

    def test_scoped_workspace_required_and_old_verification_cannot_survive_logout(self):
        item = account(self.node, "selected")
        guide = self.node.invoke("account.login", {"account_id": item["id"]}, app="codex")
        self.assertIn(item["id"], guide["command"])
        self.assertEqual(guide["account_revision"], item["revision"])
        self.assertFalse(self.calls.exists())
        self.assertEqual(self.verify("codex", item)["status"], "unavailable")
        home = profile(self.node, item)
        home.mkdir(mode=0o700)
        (home / "logged-in").touch()
        unproven = self.verify("codex", item)
        self.assertEqual((unproven["login_status"], unproven["status"]), ("authenticated", "unverified"))
        daemon = self.server(home)
        write_account(home, "private-marker-other")
        self.assertEqual(self.verify("codex", item)["status"], "unverified")
        write_account(home, daemon.identity)
        result = self.verify("codex", item)
        self.assertEqual((result["status"], result["plan"]), ("verified", "plus"))
        daemon.identity = None
        lost = self.verify("codex", item)
        self.assertEqual((lost["status"], lost["login_status"]), ("auth_expired", "signed_out"))
        self.assertNotIn("plan", lost)
        daemon.identity = "private-marker-workspace"
        self.assertEqual(self.verify("codex", item)["status"], "verified")
        self.assertEqual(set(self.calls.read_text().splitlines()), {"app-server daemon version", "login status"})

    def test_shared_credential_store_and_unsupported_cli(self):
        item = account(self.node, "shared", app="agy")
        guide = self.node.invoke("account.login", {"account_id": item["id"]}, app="agy")
        self.assertIn(item["id"], guide["command"])
        self.assertEqual(self.node.invoke("account.login", app="agy")["command"], "agy")
        self.assertFalse(self.calls.exists())
        home = profile(self.node, item)
        home.mkdir(mode=0o700)
        self.assertEqual(self.verify("agy", item)["status"], "signed_out")
        (home / "logged-in").touch()
        state = self.verify("agy", item)
        self.assertEqual((state["login_status"], state["status"]), ("authenticated", "unverified"))
        self.assertIn("system_keyring_may_be_shared", state["warnings"])
        (self.node.root / "legacy").touch()
        self.assertEqual(self.verify("agy", item)["login_status"], "unknown")
        self.assertEqual(self.calls.read_text().splitlines(), ["help login", "login --status"] * 2 + ["help login"])

    def test_changed_or_missing_selection_never_uses_default(self):
        item = account(self.node, "before")
        home = profile(self.node, item)
        daemon = self.server(home)
        write_account(home, daemon.identity)
        # Inject a concurrent edit into this fixture only. A second CLI host
        # cannot own the same offline directory while the first is querying.
        def change_revision():
            with sqlite3.connect(self.node.home / "data/accounts/accounts.sqlite3") as db:
                db.execute("UPDATE accounts SET public=replace(public,?,?) WHERE id=?",
                           ('"revision":1', '"revision":2', item["id"]))
        daemon.rebind = change_revision
        self.assertEqual(self.verify("codex", item)["status"], "binding_changed")
        self.assertEqual(self.verify("codex", item)["status"], "binding_changed")
        self.assertEqual(self.verify("agy", item)["status"], "binding_missing")
        self.node.invoke("account.verify", {"account_revision": 3}, app="codex", fail=True)
        self.node.invoke("account.verify", {"refreshToken": True}, app="codex", fail=True)
        self.node.run("invoke", "account.verify", "--app", "codex", "--instance", "desktop", fail=True)
        self.node.invoke("account.remove", {"id": item["id"]}, apply=True)
        self.assertEqual(self.verify("codex", item)["status"], "binding_missing")
        self.assertEqual(daemon.reads, 1)
        self.assertEqual(self.calls.read_text().splitlines(), ["app-server daemon version"])

    def test_peer_can_read_guide_but_cannot_verify_local_login(self):
        hub = Host(self.node.root.parent, "h", "hub")
        self.addCleanup(hub.stop)
        address = "127.0.0.1:" + str(port())
        hub.pair(self.node)
        self.node.pair(hub, "wss://" + address)
        hub.start("--peer-listen", address)
        self.node.start()
        until(lambda: hub.online(self.node), "login fixture online")
        guide = hub.invoke("account.login", app="codex", target=self.node.id)
        self.assertEqual(guide["command"], "codex login")
        for app in ("codex", "agy"):
            error = hub.invoke("account.verify", app=app, target=self.node.id, fail=True)
            self.assertIn("forbidden", error)
        self.assertFalse(self.calls.exists())


if __name__ == "__main__":
    unittest.main()
