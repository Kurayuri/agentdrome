"""Disposable managed homes and synthetic official CLI responses. Never use a real login."""
import hashlib
import json
import tempfile
import time
import unittest
import uuid

from quota_targets import LocalCodex, account, catalog, selector, serve
from support import BIN, Host


CLIENT = '''#!/usr/bin/python3
import json, os, pathlib, sys
root = pathlib.Path(__file__).parent
codex = sys.argv[0].endswith("codex")
home = pathlib.Path(os.environ["CODEX_HOME" if codex else "HOME"])
args = sys.argv[1:]
if codex and args == ["app-server","daemon","version"]:
    print(json.dumps({"status":"running", "socketPath":str(home / "s")}))
    sys.exit()
if (root / "exit").exists():
    sys.exit(42)
print(json.dumps({"home":str(home),"args":args,"project":os.getcwd()}))
'''


class Window(LocalCodex):
    used = 0

    def dispatch(self, method, params):
        if method == "account/rateLimits/read":
            self.requests += 1
            return {"rateLimits": {"primary": {"usedPercent": self.used}}}
        return super().dispatch(method, params)


def profile(host, item):
    return host.home / "data" / ("codex" if item["app"] == "codex" else "antigravity") / (
        "account-" + hashlib.sha256(item["id"].encode()).hexdigest())


class Instances(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory(prefix="", dir="/tmp")
        self.addCleanup(tmp.cleanup)
        self.host = Host(tmp.name, "n", "standalone")
        self.addCleanup(self.host.stop)
        self.old = account(self.host, "Existing")
        self.new = account(self.host, "Managed", group="Team", tags=["QA", "dev", "QA"])
        self.project = self.host.root / "project with space"
        self.project.mkdir()
        self.payload = {"name": "Analysis", "account_id": self.new["id"], "project": str(self.project),
                        "args": ["--model", "demo", "--no-alt-screen"]}
        for app in ("codex", "agy"):
            cli = self.host.root / ("mock-" + app)
            cli.write_text(CLIENT)
            cli.chmod(0o700)

    def test_old_rows_and_edits_keep_groups_and_authorizations(self):
        self.assertNotIn("group", self.old)
        self.assertEqual(self.new["tags"], ["QA", "dev"])
        self.assertEqual(self.host.invoke("account.list", {"group": "Team", "tag": "dev",
            "query": "manage"})["accounts"], [self.new])
        self.assertFalse(self.host.invoke("account.list", {"tag": "none"})["accounts"])
        changed = account(self.host, "Renamed", id=self.new["id"])
        self.assertEqual((changed["group"], changed["tags"]), ("Team", ["QA", "dev"]))
        cleared = account(self.host, "Renamed", id=self.new["id"], group="", tags=[])
        self.assertNotIn("group", cleared)
        self.assertNotIn("tags", cleared)
        for entry in (self.old, self.new):
            self.host.invoke("account.remove", {"id": entry["id"]}, apply=True)
        self.assertFalse(self.host.invoke("account.list")["accounts"])

    def save(self, payload=None, app="codex"):
        result = self.host.invoke("instance.save", payload or self.payload, app=app, apply=True)
        self.assertIn(str(self.host.home), result["command"])
        return result["instance"]

    def test_instance_launch_keeps_the_original_selection_and_survives_failure(self):
        p = self.host.invoke("provider.save", {"name":"Default", "model":"normal", "protocol":"native",
            "account_id": self.old["id"], "app":"codex"}, apply=True)
        self.host.invoke("provider.activate", {"provider_id": p["id"]}, app="codex", apply=True)
        before = self.host.invoke("provider.selection", app="codex")
        review = self.host.invoke("instance.save", self.payload, app="codex")
        self.assertFalse(review["changes_default_login"] or review["changes_new_threads"] or
                         review["changes_desktop"] or review["interrupts_tasks"])
        self.assertEqual(self.host.invoke("instance.list", app="codex")["instances"], [])
        self.assertFalse(profile(self.host, self.new).exists())
        first = self.save()
        second = self.save(dict(self.payload, name="Other", args=["--sandbox", "read-only"]))
        self.assertNotEqual(first["id"], second["id"])
        args = ("launch", "codex", "--instance", first["id"])
        result = self.host.json(*args)
        self.assertEqual(result, {"home":str(profile(self.host, self.new)), "args":self.payload["args"],
                                  "project":str(self.project)})
        self.host.run(*args, "--account", self.old["id"], fail=True)
        self.host.run(*args, "--", "arbitrary", fail=True)
        self.host.start()
        marker = self.host.root / "exit"
        marker.touch()
        self.assertEqual(self.host.run(*args, fail=True).returncode, 42)
        marker.unlink()
        self.assertEqual(self.host.json(*args), result)
        self.assertEqual(self.host.json("launch", "codex", "--instance", second["id"])["args"],
                         ["--sandbox", "read-only"])
        self.assertEqual(self.host.json("launch", "codex")["home"], str(profile(self.host, self.old)))
        self.assertEqual(self.host.invoke("provider.selection", app="codex"), before)
        reply = self.host.invoke("instance.list", app="codex")
        self.assertEqual(len(reply["instances"]), 2)
        self.assertIn(str(self.host.home), reply["instances"][0]["command"])
        self.host.invoke("instance.remove", {"id": first["id"]}, app="codex", apply=True)
        self.host.run(*args, fail=True)
        self.assertTrue(profile(self.host, self.new).is_dir())
        self.host.invoke("account.remove", {"id": self.new["id"]}, apply=True)
        self.assertEqual(self.host.invoke("instance.list", app="codex")["instances"][0]["status"],
                         "binding_missing")
        self.host.run("launch", "codex", "--instance", second["id"], fail=True)

    def test_invalid_saved_options_and_directory_replacement_fail_closed(self):
        for extra in [{"args": ["--model", "--profile"]}, {"args": ["message"]},
                      {"project": "relative"}, {"account_id": str(uuid.uuid4())}]:
            self.host.invoke("instance.save", dict(self.payload, **extra), app="codex", apply=True, fail=True)
        self.host.run("invoke", "instance.list", "--app", "codex", "--instance", "desktop", fail=True)
        first = self.save()
        self.project.rename(self.project.with_name("original"))
        self.project.mkdir()
        self.host.run("launch", "codex", "--instance", first["id"], fail=True)
        self.assertFalse(profile(self.host, self.new).exists())
        row = self.host.invoke("instance.list", app="codex")["instances"][0]
        self.assertEqual(row["status"], "invalid_settings")
        refreshed = self.save(dict(self.payload, id=first["id"], name="New"))
        self.assertEqual(refreshed["revision"], 2)
        self.assertEqual(self.host.json("launch", "codex", "--instance", first["id"])["project"], str(self.project))

    def test_shared_keyring_and_api_registration_are_not_proven_logins(self):
        agy = account(self.host, "Other", app="agy")
        api = account(self.host, "API", key="synthetic-never-echo", app="agy")
        config = dict(self.payload, account_id=agy["id"], args=["--effort","high","--sandbox"])
        review = self.host.invoke("instance.save", config, app="agy")
        self.assertTrue(review["system_keyring_may_be_shared"])
        instance = self.save(config, app="agy")
        self.host.invoke("instance.save", dict(config, account_id=api["id"]), app="agy", fail=True)
        actual = self.host.json("launch", "agy", "--instance", instance["id"])
        self.assertEqual(actual["args"], config["args"])
        self.assertEqual(actual["home"], str(profile(self.host, agy)))
        check = self.host.invoke("account.check", {"ids": [agy["id"], api["id"], self.old["id"]]}, app="agy")
        self.assertEqual([row["status"] for row in check["results"]], ["unverified", "ready", "binding_missing"])
        self.assertFalse(any(row["verified"] for row in check["results"]))
        self.assertNotIn("synthetic-never-echo", json.dumps(check))
        self.assertFalse(check["network"])

    def install(self, policy):
        name = "account-" + policy
        self.host.json("plugin", "install", BIN.with_name("agentdrome-" + name), "--trust")
        self.host.json("plugin", "enable", name, "--apply")

    def bind(self, policy, app="codex"):
        self.host.json("plugin", "bind", "account.suggest", "account-" + policy, "--app", app,
                       "--instance", "default", "--apply")

    def daemon(self, entry, identity, used):
        directory = profile(self.host, entry)
        directory.parent.mkdir(mode=0o700, exist_ok=True)
        client = Window(directory, identity)
        serve(self, client)
        client.used = used
        auth = directory / "auth.json"
        auth.write_text(json.dumps({"tokens":{"account_id": identity}}))
        auth.chmod(0o600)
        return client

    def test_policy_selection_reads_exact_fresh_local_samples_only(self):
        suggest = lambda **opts: self.host.invoke("account.suggest", opts, app="codex")
        manual = suggest()
        self.assertEqual(manual["policy"], "manual")
        self.assertIsNone(manual["recommended_account_id"])
        self.assertFalse(manual["network"] or manual["automatic"])
        self.assertEqual(len(suggest(group="Team")["candidates"]), 1)
        one = self.daemon(self.old, "synthetic-first", 25)
        two = self.daemon(self.new, "synthetic-second", 65)
        inspect = self.host.invoke("account.check", {"ids": [self.old["id"], self.new["id"]]}, app="codex")
        self.assertEqual([row["verified"] for row in inspect["results"]], [True, True])
        self.assertEqual((one.requests, two.requests), (0, 0))
        self.install("threshold")
        self.assertIn("ambiguous", self.host.invoke("account.suggest", app="codex", fail=True))
        self.bind("threshold")
        self.bind("manual", "agy")
        self.assertIsNone(suggest()["recommended_account_id"])
        self.assertEqual((one.requests, two.requests), (0, 0))
        directory = catalog(self.host)
        for index, entry in enumerate([self.old, self.new]):
            if index:
                time.sleep(1.02)
            payload = {"targets":[selector(directory["account:" + entry["id"]])]}
            self.host.invoke("telemetry.quota_refresh", payload, app="codex", apply=True)
        rows = suggest(min_remaining=50)
        self.assertEqual(rows["recommended_account_id"], self.old["id"])
        self.assertEqual([row["remaining_percent"] for row in rows["candidates"]], [75, 35])
        self.assertEqual(rows["candidates"][1]["status"], "below_threshold")
        self.assertIsNone(suggest(min_remaining=80)["recommended_account_id"])
        self.install("health")
        self.bind("health")
        result = suggest()
        self.assertEqual(result["recommended_account_id"], self.new["id"])
        self.assertNotIn("synthetic-second", json.dumps(result))
        self.assertEqual(self.host.invoke("account.suggest", app="agy")["policy"], "manual")
        self.bind("health", "agy")
        account(self.host, "Unverified", app="agy")
        agy = self.host.invoke("account.suggest", app="agy")
        self.assertTrue(agy["system_keyring_may_be_shared"])
        self.assertIsNone(agy["recommended_account_id"])
        self.assertEqual(agy["candidates"][0]["status"], "unverified")
        self.assertIsNone(self.host.invoke("provider.selection", app="codex")["active"])
        two.identity = "different-user"
        self.assertEqual(suggest()["recommended_account_id"], self.old["id"])
        account(self.host, "Changed", id=self.old["id"])
        self.assertIsNone(suggest()["recommended_account_id"])
        self.assertEqual((one.requests, two.requests), (1, 1))


if __name__ == "__main__":
    unittest.main()
