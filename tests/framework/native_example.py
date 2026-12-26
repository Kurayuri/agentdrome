"""Native client opt-in contract. Only scripts/check-native-example builds the example."""
import hashlib
import json
import os
from pathlib import Path
import shlex
import sys
import tempfile
import unittest

from support import BIN, Host

APP = "demo-cli"
PLUGIN = "native-example"
EXAMPLE = os.getenv("AGENTDROME_TEST_NATIVE_EXAMPLE")
CREDENTIALS = ("DEMO_API_KEY", "OPENAI_API_KEY", "CODEX_API_KEY", "GEMINI_API_KEY", "GOOGLE_API_KEY")
KEY = "synthetic-key-must-not-cross-launch"
FAKE = r'''#!/usr/bin/python3 -I
import json, os, sys, uuid
from pathlib import Path

root = Path(__file__).resolve().parent
with (root / "invocations").open("a") as log:
    print("started", file=log)
home = Path(os.environ["DEMO_HOME"])
if not home.is_relative_to(root) or home.resolve(strict=True) != home:
    sys.exit(40)
args = sys.argv[1:]
if args == ["login"]:
    account = str(uuid.UUID(os.environ["EXAMPLE_LOGIN_ID"]))
    fd = os.open(home / "identity.json", os.O_WRONLY | os.O_CREAT | os.O_TRUNC | os.O_NOFOLLOW, 0o600)
    with os.fdopen(fd, "w") as f:
        json.dump({"account_id": account}, f)
keys = sorted(k for k in os.environ if k.endswith("_API_KEY") or k == "AGENTDROME_VAULT_KEY_FILE")
print(json.dumps({"home": str(home), "args": args, "project": os.getcwd(), "keys": keys}))
'''


def account(name):
    return {"app": APP, "name": name, "kind": "native", "custody": "local"}


def profile(host, row):
    digest = hashlib.sha256(row["id"].encode()).hexdigest()
    return host.home / "data" / PLUGIN / ("account-" + digest)


@unittest.skipUnless(sys.platform.startswith("linux"), "Linux native adapter")
class NativeExample(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory(prefix="native-example-")
        self.addCleanup(tmp.cleanup)
        self.root = Path(tmp.name).resolve()
        h = self.h = Host(self.root, "local", "standalone")
        self.default = h.root / "native default"
        self.default.mkdir(mode=0o700)
        self.calls = h.root / "invocations"
        self.demo = h.root / APP
        self.demo.write_text(FAKE)
        self.demo.chmod(0o700)
        # The binary also exists on PATH. The example may only use the explicit path.
        h.env.update(PATH=str(h.root) + ":/usr/bin:/bin", AGENTDROME_DEMO_BIN=str(self.demo),
                     AGENTDROME_DEMO_HOME=str(self.default), DEMO_HOME=str(h.root / "unused"))
        h.env.update(dict.fromkeys(CREDENTIALS, KEY))

    def assert_unregistered(self):
        plugins = self.h.json("plugin", "list")
        self.assertFalse(any(p["manifest"]["id"] == PLUGIN for p in plugins))
        if not EXAMPLE:
            for plugin in plugins:
                self.assertNotIn(APP, plugin["manifest"]["apps"])

    def denied(self, *args, host=None):
        before = self.calls.read_bytes() if self.calls.exists() else b""
        result = (host or self.h).run("launch", APP, *args, fail=True)
        self.assertNotIn(KEY, result.stdout + result.stderr)
        self.assertEqual(self.calls.read_bytes() if self.calls.exists() else b"", before)

    def install(self, host=None):
        # No package discovery from PATH and no arbitrary executable from the environment.
        example = BIN.parent / "examples" / "agentdrome-native-example"
        self.assertEqual(str(example), EXAMPLE)
        self.assertTrue(example.is_file() and not example.is_symlink())
        h = host or self.h
        info = h.json("plugin", "install", example, "--trust")
        self.assertEqual(info["manifest"]["id"], PLUGIN)
        self.assertEqual(info["manifest"]["apps"], [APP])
        self.assertFalse(info["builtin"] or info["enabled"] or info.get("grants"))
        allowed = {"account.get", "account.list", "provider.get"}
        self.assertEqual(set(info["manifest"]["requires"]), allowed)
        # Public read callbacks are not listed as missing grants. Exercise explicit
        # authorization and verify that the saved allowlist is exactly the three reads.
        for name in ("account.resolve", "provider.resolve"):
            h.run("plugin", "authorize", PLUGIN, "--allow", name, "--apply", fail=True)
        grant = [part for name in sorted(allowed) for part in ("--allow", name)]
        self.assertEqual(h.json("plugin", "authorize", PLUGIN, *grant)["status"], "preview")
        h.json("plugin", "authorize", PLUGIN, *grant, "--apply")
        h.json("plugin", "enable", PLUGIN, "--apply")
        installed = next(p for p in h.json("plugin", "list") if p["manifest"]["id"] == PLUGIN)
        self.assertEqual(set(installed["grants"]), allowed)
        self.assertTrue(installed["enabled"])
        self.assertFalse(self.calls.exists())

    def launch(self, directory, *args, expected=(), project=None):
        actual = self.h.json("launch", APP, *args)
        self.assertEqual(actual["home"], str(directory))
        self.assertEqual(actual["args"], list(expected))
        self.assertEqual(actual["project"], str(project or self.h.root))
        # The demo client has no API protocol, even in the operator's default home.
        self.assertEqual(actual["keys"], [])
        if directory != self.default:
            self.assertEqual(directory.stat().st_mode & 0o777, 0o700)

    def verify(self, row, status):
        request = {"account_id": row["id"], "account_revision": row["revision"]} if row else {}
        result = self.h.invoke("account.verify", request, app=APP)
        self.assertEqual(result["scope"], "managed_cli" if row else "current_login")
        self.assertEqual(result["status"], status)
        self.assertEqual(result["verified"], status == "verified")
        self.assertEqual(result.get("account_id"), request.get("account_id"))
        self.assertNotIn("observed_account_id", result)
        self.assertNotIn(str(self.root), json.dumps(result))
        self.assertNotIn(KEY, json.dumps(result))
        return result

    def login(self, row, identity):
        args = ("--account", row["id"], "--", "login")
        guide = self.h.invoke("account.login", {"account_id": row["id"]}, app=APP)
        self.assertEqual(shlex.split(guide["command"])[-6:], ["launch", APP, *args])
        self.h.env["EXAMPLE_LOGIN_ID"] = identity
        directory = profile(self.h, row)
        try:
            self.launch(directory, *args, expected=["login"])
        finally:
            del self.h.env["EXAMPLE_LOGIN_ID"]
        identity_file = directory / "identity.json"
        self.assertEqual(json.loads(identity_file.read_text()), {"account_id": identity})
        self.assertEqual(identity_file.stat().st_mode & 0o777, 0o600)

    @unittest.skipIf(EXAMPLE, "Default build only")
    def test_default_distribution_does_not_register_or_launch_the_example(self):
        self.assert_unregistered()
        self.denied()
        self.h.invoke("account.save", account("unsupported"), apply=True, fail=True)
        self.assertFalse(self.h.invoke("account.list")["accounts"])
        self.assertFalse(self.calls.exists())

    @unittest.skipUnless(EXAMPLE, "Run scripts/check-native-example")
    def test_explicit_install_binary_and_isolated_login_evidence(self):
        h = self.h
        self.assert_unregistered()
        self.denied()
        self.install()
        del h.env["AGENTDROME_DEMO_BIN"]
        self.denied()
        h.env["AGENTDROME_DEMO_BIN"] = APP
        self.denied()
        h.env["AGENTDROME_DEMO_BIN"] = str(self.demo)
        first, second = [h.invoke("account.save", account(name), apply=True)
                         for name in ("First", "Second")]
        self.assertNotEqual(first["id"], second["id"])
        self.assertEqual({a["id"] for a in h.invoke("account.list")["accounts"]},
                         {first["id"], second["id"]})
        self.verify(None, "signed_out")
        guide = h.invoke("account.login", app=APP)
        self.assertEqual(shlex.split(guide["command"])[-4:], ["launch", APP, "--", "login"])
        self.verify(first, "unavailable")
        self.assertFalse(self.calls.exists())
        self.launch(profile(h, first), "--account", first["id"])
        self.verify(first, "signed_out")
        self.login(first, first["id"])
        self.verify(first, "verified")
        self.verify(dict(first, revision=first["revision"] + 1), "binding_changed")
        self.login(second, first["id"])
        mismatch = self.verify(second, "login_mismatch")
        self.assertNotIn(first["id"], json.dumps(mismatch))
        self.login(second, second["id"])
        self.verify(second, "verified")
        self.verify(first, "verified")
        self.verify(None, "signed_out")
        self.assertFalse(list(self.default.iterdir()))
        self.assertFalse((h.root / "unused").exists())
        for record in ({"account_id": False}, [second["id"]]):
            (profile(h, second) / "identity.json").write_text(json.dumps(record))
            self.verify(second, "unverified")
        self.verify(first, "verified")
        self.assertEqual(len(self.calls.read_text().splitlines()), 4)
        self.assertNotIn(KEY, json.dumps(h.json("audit")))

    @unittest.skipUnless(EXAMPLE, "Run scripts/check-native-example")
    def test_provider_confirmation_account_precedence_and_managed_instance(self):
        h = self.h
        self.install()
        first, second = [h.invoke("account.save", account(name), apply=True)
                         for name in ("First", "Second")]
        self.login(first, first["id"])
        self.login(second, second["id"])
        data = {"app": APP, "account_id": first["id"], "protocol": "native",
                "name": "Example", "model": "provider demo@v1"}
        self.assertEqual(h.invoke("provider.save", data)["next"]["account_id"], first["id"])
        self.assertFalse(h.invoke("provider.list")["providers"])
        provider = h.invoke("provider.save", data, apply=True)
        selection = {"provider_id": provider["id"], "revision": provider["revision"]}
        request = {"provider_id": provider["id"]}
        preview = h.invoke("provider.activate", request, app=APP)
        self.assertEqual(preview["status"], "preview")
        self.assertEqual(preview["selection"], {"before": None, "after": selection})
        self.assertIsNone(h.invoke("provider.selection", app=APP)["active"])
        self.launch(self.default)
        applied = h.invoke("provider.activate", request, app=APP, apply=True)
        self.assertEqual((applied["status"], applied["scope"]), ("verified", "managed_cli"))
        remaining = h.invoke("provider.selection", app=APP)
        self.assertEqual(remaining["active"], selection)
        h.invoke("account.login", app=APP, fail=True)
        self.launch(profile(h, first), expected=["--model", data["model"]])
        self.launch(profile(h, second), "--account", second["id"])
        project = h.root / "project 中文"
        project.mkdir(mode=0o700)
        edit = {"name": "Managed instance", "project": str(project), "account_id": second["id"],
                "args": ["--model", "instance-model"]}
        for invalid in (["--effort", "high"], ["--no-alt-screen"], ["--sandbox"],
                        ["--model", "--profile"], ["--model", "a", "--model", "b"], ["login"]):
            h.invoke("instance.save", dict(edit, args=invalid), app=APP, apply=True, fail=True)
        h.invoke("instance.save", edit, app=APP)
        self.assertFalse(h.invoke("instance.list", app=APP)["instances"])
        instance = h.invoke("instance.save", edit, app=APP, apply=True)["instance"]
        args = ("--instance", instance["id"])
        self.launch(profile(h, second), *args, expected=edit["args"], project=project)
        self.denied(*args, "--account", first["id"])
        self.denied(*args, "--", "login")
        self.assertEqual(h.invoke("provider.selection", app=APP), remaining)
        self.launch(profile(h, first), expected=["--model", data["model"]])
        # Clearing a selection and restoring it never edits an account's login.
        removed = h.invoke("provider.deactivate", app=APP, apply=True)
        self.launch(self.default)
        undo = {"id": removed["backup_id"]}
        self.assertEqual(h.invoke("provider.rollback", undo, app=APP, apply=True)["status"], "verified")
        self.verify(first, "verified")
        self.launch(profile(h, first), expected=["--model", data["model"]])
        # An older selection must not start a newly edited provider or the default account.
        updated = h.invoke("provider.save", dict(data, id=provider["id"], model="new"), apply=True)
        self.assertGreater(updated["revision"], provider["revision"])
        self.denied()
        self.launch(profile(h, second), "--account", second["id"])
        h.invoke("provider.activate", request, app=APP, apply=True)
        self.launch(profile(h, first), expected=["--model", "new"])
        h.json("plugin", "disable", PLUGIN, "--apply")
        self.denied()
        self.denied("--account", second["id"])
        self.denied(*args)
        h.invoke("account.verify", {"account_id": first["id"]}, app=APP, fail=True)

    @unittest.skipUnless(EXAMPLE, "Run scripts/check-native-example")
    def test_only_local_native_accounts_and_providers_are_supported(self):
        h = self.h
        hub = Host(self.root, "hub", "hub")
        for host, custody in ((h, "local"), (hub, "hub")):
            item = dict(account("API"), kind="api_key", custody=custody, api_key=KEY)
            host.invoke("account.save", item, apply=True, fail=True)
            self.assertFalse(host.invoke("account.list")["accounts"])
        hub.invoke("account.save", dict(account("Shared"), custody="hub"), apply=True, fail=True)
        native = h.invoke("account.save", account("Native"), apply=True)
        for protocol in ("responses", "chat", "anthropic", "gemini"):
            data = {"app": APP, "name": "Unsupported", "account_id": native["id"],
                    "base_url": "https://unused.invalid", "model": "demo", "protocol": protocol}
            h.invoke("provider.save", data, apply=True, fail=True)
        self.assertFalse(h.invoke("provider.list")["providers"])
        self.assertNotIn(KEY, json.dumps([h.json("audit"), hub.json("audit")]))
        self.assertFalse(self.calls.exists())

    @unittest.skipUnless(EXAMPLE, "Run scripts/check-native-example")
    def test_installation_does_not_authorize_hub_or_node_execution(self):
        for role in ("hub", "node"):
            with self.subTest(role=role):
                host = Host(self.root, role, role)
                host.env.update(AGENTDROME_DEMO_BIN=str(self.demo),
                                AGENTDROME_DEMO_HOME=str(self.default))
                self.install(host)
                for cap in ("account.status", "account.login", "account.verify"):
                    host.invoke(cap, app=APP, fail=True)
                self.denied(host=host)


if __name__ == "__main__":
    unittest.main()
