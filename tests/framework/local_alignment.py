"""Exercise a single daemon feature change over an isolated local Unix socket."""
import json
import sys
import tempfile
import unittest

from native import CodexServer
from provider_tools import serve
from support import Host


CLI = r'''#!/usr/bin/python3
import json, pathlib, sys
root = pathlib.Path(__file__).parent
args = " ".join(sys.argv[1:])
with (root / "calls").open("a") as log:
    print(args, file=log)
if args == "features list":
    print("code_mode_host beta true")
    print("auth_elicitation stable", (root / "other").read_text())
    print("private-field stable true")
elif args == "app-server daemon version":
    print(json.dumps(dict(status="running", socketPath=str(root / "rpc.sock"),
                          appServerVersion=(root / "version").read_text())))
else:
    sys.exit(8)
'''


class Features(CodexServer):
    def __init__(self, root):
        super().__init__(root)
        self.calls = []
        self.target = self.other = self.busy = False
        self.stage, self.mode = "beta", "ok"

    def handle_error(self, request, client_address):
        if self.mode == "disconnect" and isinstance(sys.exc_info()[1], ConnectionResetError):
            return
        super().handle_error(request, client_address)

    def dispatch(self, method, params):
        self.calls.append(method)
        if method == "initialize":
            return {}
        if method == "thread/loaded/list" and params == {"limit": 1}:
            return {"data": ["private-thread"] if self.busy else []}
        if method == "experimentalFeature/list" and params == {"limit": 100, "cursor": None}:
            return {"data": [
                dict(name="code_mode_host", stage=self.stage, defaultEnabled=False, enabled=self.target),
                dict(name="auth_elicitation", stage="stable", defaultEnabled=False, enabled=self.other),
                dict(name="private-field", enabled=True),
            ]}
        if method == "experimentalFeature/enablement/set":
            if params != {"enablement": {"code_mode_host": True}}:
                raise AssertionError("unexpected update")
            self.writes += 1
            self.target = self.mode != "ineffective"
            if self.mode == "disconnect":
                raise ConnectionResetError("lost acknowledgement")
            if self.mode == "changed_other":
                self.other = True
            if self.mode == "malformed":
                return {"enablement": {"code_mode_host": True, "private-field": False}}
            return params
        raise AssertionError("unexpected RPC " + method)


class Alignment(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        h = self.host = Host(tmp.name, "lab", "standalone")
        self.cli = h.root / "mock-codex"
        self.cli.write_text(CLI)
        self.cli.chmod(0o700)
        (h.root / "version").write_text("0.177.4")
        (h.root / "other").write_text("false")
        self.server = Features(h.root)
        serve(self, self.server)
        self.addCleanup(h.stop)
        h.start()

    def tearDown(self):
        self.assertEqual(self.server.errors, [])
        self.assertFalse((self.host.root / ".codex").exists())
        calls = self.host.root / "calls"
        if calls.exists():
            self.assertLessEqual(set(calls.read_text().splitlines()),
                                 {"features list", "app-server daemon version"})

    def plan(self, **extra):
        return self.host.json("invoke", "runtime.align", "--app", "codex", "--input", "-",
                              stdin=json.dumps(dict(name="code_mode_host", **extra)))

    def test_single_change_is_confirmed_and_read_back(self):
        h, rpc = self.host, self.server
        report = h.invoke("runtime.diagnostics", app="codex")
        self.assertEqual(rpc.calls, ["initialize", "experimentalFeature/list"])
        plan = self.plan(config_revision=report["config_revision"], runtime_revision=report["runtime_revision"])
        view = plan["result"]
        self.assertEqual((view["before"], view["requested"]), (False, True))
        self.assertEqual(view["daemon_version"], "0.177.4")
        self.assertEqual(view["config_revision"], report["config_revision"])
        self.assertTrue(view["idle"])
        self.assertFalse(view["writes_config"] or view["restarts"] or view["network"])
        self.assertEqual(rpc.writes, 0)
        result = h.json("confirm", plan["operation_id"])["result"]
        self.assertTrue(result["verified"] and result["accepted"] and result["after"])
        self.assertEqual(rpc.calls[-4:], ["experimentalFeature/list", "thread/loaded/list",
                                         "experimentalFeature/enablement/set", "experimentalFeature/list"])
        self.assertNotIn("private", json.dumps([report, view, result]))
        self.assertNotIn(str(h.root), json.dumps([report, view, result]))
        h.run("confirm", plan["operation_id"], fail=True)
        h.invoke("runtime.align", {"name": "code_mode_host"}, app="codex", fail=True)
        self.assertEqual(rpc.writes, 1)

    def test_busy_daemon_stale_previews_and_unknown_inputs_never_write(self):
        h, rpc = self.host, self.server
        for body in ({"name": "unknown"}, {"name": "code_mode_host", "value": False},
                     {"name": ["code_mode_host"]}, {"name": "code_mode_host", "account_id": "x"}):
            h.invoke("runtime.align", body, app="codex", fail=True)
        self.assertEqual(rpc.calls, [])
        for changed in ("busy", "runtime", "config", "version", "removed"):
            with self.subTest(changed=changed):
                plan = self.plan()
                rpc.busy = changed == "busy"
                rpc.other = changed == "runtime"
                rpc.stage = "removed" if changed == "removed" else "beta"
                (h.root / "version").write_text("0.177.5" if changed == "version" else "0.177.4")
                (h.root / "other").write_text("true" if changed == "config" else "false")
                failure = h.run("confirm", plan["operation_id"], fail=True)
                self.assertNotIn("private", failure.stderr)
                self.assertEqual(rpc.writes, 0)
                rpc.busy = rpc.other = False
                rpc.stage = "beta"
                (h.root / "version").write_text("0.177.4")
                (h.root / "other").write_text("false")

    def test_missing_ack_or_mismatched_readback_is_not_success_or_automatically_retried(self):
        for count, mode in enumerate(("malformed", "ineffective", "changed_other"), 1):
            with self.subTest(mode=mode):
                self.server.mode = mode
                self.server.target = self.server.other = False
                failed = self.host.run("confirm", self.plan()["operation_id"], fail=True)
                data = json.loads(failed.stdout)["result"]
                self.assertEqual(data["status"], "failed")
                self.assertFalse(data["verified"])
                self.assertEqual(data["accepted"], mode != "malformed")
                self.assertEqual(data["after"], mode != "ineffective")
                self.assertEqual(self.server.writes, count)
                self.assertNotIn("private", json.dumps(data))

    def test_lost_acknowledgement_leaves_the_outcome_unverified(self):
        self.server.mode = "disconnect"
        failed = self.host.run("confirm", self.plan()["operation_id"], fail=True)
        data = json.loads(failed.stdout)["result"]
        self.assertEqual(data["status"], "failed")
        self.assertFalse(data["accepted"] or data["verified"])
        self.assertIsNone(data["after"])
        self.assertEqual(self.server.writes, 1)
        self.assertTrue(self.server.target)


if __name__ == "__main__":
    unittest.main()
