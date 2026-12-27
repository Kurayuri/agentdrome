"""Exercise public-only account handovers with two real plugins and disposable homes."""
import json
import secrets
import sqlite3
import tempfile
import time
import unittest

from support import BIN, Host, http

CANDIDATE = BIN.with_name("agentdrome-accounts-reauth")
FORWARD = ("plugin", "replace", "accounts", "accounts-reauth", "--group", "accounts")
REVERSE = ("plugin", "replace", "accounts-reauth", "accounts", "--group", "accounts")
NATIVE = dict(name="Local", app="agy", custody="local", kind="native")
API = dict(name="Pool", app="codex", custody="hub", kind="api_key")


def apply(plan, overwrite=False):
    return ("--expect", plan["plan_sha256"], "--reauthorize", "--apply",
            *(("--overwrite",) if overwrite else ()))


def faulty_candidate(marker):
    """Terminate between pages or alter only the independent snapshot after publication."""
    return f'''#!/usr/bin/python3
import json, pathlib, subprocess, sys
mode = pathlib.Path({str(marker)!r})
request = input()
cap = json.loads(request).get("params", {{}}).get("capability")
child = subprocess.run([{str(CANDIDATE)!r}], input=request + "\\n", text=True,
                       capture_output=True, check=True)
reply = json.loads(child.stdout)
if mode.exists() and "result" in reply:
    action = mode.read_text()
    data = reply["result"]
    if cap == "account.restore" and action == "interrupt" and not data["complete"]:
        sys.exit(7)
    if cap == "account.restore" and data["complete"] and action == "invalid":
        mode.write_text("readback")
    if cap == "account.snapshot" and action == "readback":
        data["migration"]["summary"]["ready"] = 1
        mode.write_text("rejected")
print(json.dumps(reply))
'''


class AccountTransfer(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.h = Host(tmp.name, "main", "hub")
        self.addCleanup(self.h.stop)
        self.node = Host(tmp.name, "peer", "node")
        self.h.pair(self.node)
        self.source = self.h.home / "data/accounts"
        self.target = self.h.home / "data/accounts-reauth"
        self.key = "synthetic-" + secrets.token_hex(20)

    def install(self, binary=CANDIDATE, grant=True):
        args = ["--allow", "provider.references"] if grant else []
        self.h.json("plugin", "install", binary, "--trust", *args)

    def owner(self, name):
        rows = [b for b in self.h.json("capabilities")["bindings"]
                if b["capability"].startswith("account.") or b["capability"] == "assignment.history"]
        rows = [b for b in rows if b["capability"] != "account.suggest"]
        self.assertEqual(len({b["capability"] for b in rows}), 9)
        self.assertEqual({(b["plugin"], b["app"], b["instance"]) for b in rows}, {(name, "", "")})

    def records(self):
        return {item["id"]: item for item in self.h.invoke("account.list")["accounts"]}

    def check_no_secret(self, folder):
        with sqlite3.connect(f"file:{folder / 'accounts.sqlite3'}?mode=ro", uri=True) as db:
            self.assertEqual(db.execute("SELECT COUNT(*) FROM accounts WHERE secret IS NOT NULL").fetchone(), (0,))
        for file in folder.rglob("*"):
            if file.is_file():
                self.assertNotIn(self.key.encode(), file.read_bytes())

    def test_ownership_preconditions_and_switch_back_after_new_writes(self):
        h = self.h.start()
        self.install(grant=False)
        native = h.invoke("account.save", NATIVE, apply=True)
        gone = h.invoke("account.save", dict(NATIVE, name="Retire"), apply=True)
        h.invoke("account.remove", {"id": gone["id"]}, apply=True)
        saved = h.invoke("account.save", dict(API, api_key=self.key, group="Project", tags=["team"]), apply=True)
        uid = saved["id"]
        assign = {"action": "grant", "nodes": [self.node.id], "ids": [uid],
                  "expires_at": int(time.time()) + 7200}
        h.invoke("account.assign", assign, apply=True)
        provider = h.invoke("provider.save", dict(app="codex", name="Origin", protocol="responses",
                            model="demo", account_id=uid, base_url="https://example.invalid"), apply=True)
        original = self.records()
        audit = h.invoke("assignment.history")
        self.owner("accounts")
        for endpoint in ["account.resolve", "account.restore", "account.snapshot"]:
            h.invoke(endpoint, {"id": uid}, fail=True)
        first = h.json(*FORWARD)
        self.assertEqual(first["missing_required_grants"], ["provider.references"])
        h.run(*FORWARD, *apply(first), fail=True)
        h.json("plugin", "authorize", "accounts-reauth", "--allow", "provider.references",
               "--allow", "provider.list", "--apply")
        self.assertIn("provider.references", h.run(*FORWARD, fail=True).stderr)
        h.json("plugin", "authorize", "accounts-reauth", "--allow", "provider.references", "--apply")
        h.run(*FORWARD, *apply(first), fail=True)
        for flags in [("--apply",), ("--reauthorize", "--apply"),
                      ("--expect", h.json(*FORWARD)["plan_sha256"], "--apply")]:
            h.run(*FORWARD, *flags, fail=True)
        self.assertFalse((self.target / "accounts.sqlite3").exists())
        plan = h.json(*FORWARD)
        self.assertEqual(plan["source_summary"], dict(accounts=2, api_keys=1, native=1,
                         ready=1, reauthorize=1, retired=1, assignments=1, grants=1))
        self.assertTrue(plan["reauthorization_required"])
        self.assertFalse(plan["overwrite_required"])
        self.assertNotIn(self.key, json.dumps(plan))
        self.assertNotIn(str(h.home), json.dumps(plan))
        self.assertTrue(h.json("capabilities")["supports_expected_plugin"])
        token = h.endpoint["web"]
        edit = dict(API, id=uid, api_key=self.key, if_revision=original[uid]["revision"])
        action = {"capability": "account.save", "expected_plugin": "accounts", "input": edit}
        status, _, body = http(h.base, "/api/v1/invoke", token, action)
        self.assertEqual(status, 200)
        old_approval = {"operation_id": json.loads(body)["operation_id"]}
        self.assertEqual(h.json(*FORWARD, *apply(plan)), plan)
        self.owner("accounts-reauth")
        self.assertNotEqual(http(h.base, "/api/v1/confirm", token, old_approval)[0], 200)
        status, _, body = http(h.base, "/api/v1/invoke", token, action)
        self.assertEqual(status, 409)
        self.assertNotIn(self.key, body.decode())
        self.assertEqual(self.records(), {uid: dict(original[uid], status="unavailable"), native["id"]: native})
        self.assertEqual(h.invoke("assignment.history"), audit)
        self.assertIn(gone["id"], h.invoke("account.list")["retired"])
        self.assertIn(provider["id"], json.dumps(h.invoke("account.topology")))
        self.check_no_secret(self.target)
        old_keyfile = (self.source / "vault.key").read_bytes()
        self.assertNotEqual((self.target / "vault.key").read_bytes(), old_keyfile)
        h.stop()
        h.start()
        self.owner("accounts-reauth")
        h.run("plugin", "enable", "accounts", "--apply")
        h.run("plugin", "bind", "account.save", "accounts", "--apply", fail=True)
        h.run("plugin", "unbind", "account.list", "accounts-reauth", "--apply", fail=True)
        h.run("plugin", "disable", "accounts-reauth", "--apply")
        h.invoke("account.list", fail=True)
        h.run("plugin", "enable", "accounts-reauth", "--apply")
        h.run("plugin", "disable", "accounts", "--apply")
        self.owner("accounts-reauth")
        # A revocation must not be undone by a form opened just before it.
        h.invoke("account.assign", dict(action="revoke", nodes=assign["nodes"], ids=[uid]), apply=True)
        h.invoke("account.save", dict(edit, nodes=assign["nodes"]), apply=True, fail=True)
        account = self.records()[uid]
        self.assertEqual(account["nodes"], [])
        renewed = h.invoke("account.save", dict(edit, api_key="synthetic-renewed",
                           if_revision=account["revision"]), apply=True)
        self.assertEqual((renewed["status"], renewed["group"], renewed["tags"], renewed["nodes"]),
                         ("ready", "Project", ["team"], []))
        stale = h.json(*REVERSE)
        extra = h.invoke("account.save", dict(NATIVE, name="new owner write"), apply=True)
        h.run(*REVERSE, *apply(stale, True), fail=True)
        back = h.json(*REVERSE)
        self.assertTrue(back["overwrite_required"])
        h.run(*REVERSE, *apply(back), fail=True)
        self.owner("accounts-reauth")
        self.assertEqual(h.json(*REVERSE, *apply(back, True)), back)
        self.owner("accounts")
        self.assertEqual(self.records()[uid], dict(renewed, status="unavailable"))
        self.assertEqual(self.records()[extra["id"]], extra)
        self.assertEqual((self.source / "vault.key").read_bytes(), old_keyfile)
        self.check_no_secret(self.source)
        history = json.dumps(h.json("audit"))
        self.assertNotIn(self.key, history)
        self.assertNotIn("synthetic-renewed", history)

    def test_interruption_and_false_readback_leave_the_old_store_live(self):
        h = self.h.start()
        marker = h.root / "mode"
        wrapper = h.root / "candidate"
        wrapper.write_text(faulty_candidate(marker))
        wrapper.chmod(0o700)
        self.install(wrapper)
        h.invoke("account.save", dict(API, api_key=self.key), apply=True)
        for i in range(100):
            h.invoke("account.save", dict(NATIVE, name=f"Native {i}"), apply=True)
        original = self.records()
        for mode in ["interrupt", "invalid"]:
            marker.write_text(mode)
            plan = h.json(*FORWARD)
            self.assertFalse(plan["overwrite_required"])
            h.run(*FORWARD, *apply(plan), fail=True)
            if mode == "invalid":
                self.assertEqual(marker.read_text(), "rejected")
            else:
                self.assertTrue((self.target / "transfer/pages.jsonl").is_file())
            h.stop()
            h.start()
            self.owner("accounts")
            self.assertEqual(self.records(), original)
        extra = h.invoke("account.save", dict(NATIVE, name="after failure"), apply=True)
        plan = h.json(*FORWARD)
        self.assertTrue(plan["overwrite_required"])
        h.json(*FORWARD, *apply(plan, True))
        self.owner("accounts-reauth")
        self.assertIn(extra["id"], self.records())
        self.check_no_secret(self.target)

    def test_explicit_external_vault_mode_never_opens_a_destination(self):
        h = self.h
        external = h.root / "separate.key"
        key = secrets.token_bytes(32)
        external.write_bytes(key)
        external.chmod(0o600)
        h.env["AGENTDROME_VAULT_KEY_FILE"] = str(external)
        h.start()
        self.install()
        account = h.invoke("account.save", dict(API, api_key=self.key), apply=True)
        h.run(*FORWARD, fail=True)
        h.run(*FORWARD, "--expect", "0" * 64, "--reauthorize", "--apply", fail=True)
        self.assertEqual(self.records()[account["id"]], account)
        self.assertFalse((self.target / "accounts.sqlite3").exists())
        self.assertEqual(external.read_bytes(), key)


if __name__ == "__main__":
    unittest.main()
