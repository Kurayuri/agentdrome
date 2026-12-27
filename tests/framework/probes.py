"""The only model clients exercised here are short, local fixture programs."""
from concurrent.futures import ThreadPoolExecutor
from contextlib import closing
import json
from pathlib import Path
import sqlite3
import subprocess
import tempfile
import time
import unittest

from checks import PRIVATE, detection
from probe_identity import Session, WORKSPACE, login
from quota_targets import catalog, serve
from support import BIN, Host, http, until


DRIVER = r'''#!/usr/bin/python3
import json, os, pathlib, sys, time
root = pathlib.Path(os.environ["HOME"])
home = pathlib.Path(os.environ["CODEX_HOME"])
args = sys.argv[1:]
if args == ["app-server","daemon","version"]:
    print(json.dumps({"status":"running","socketPath":str(home / "s")}))
    sys.exit(0)
assert "PROBE_PRIVATE" not in os.environ
assert "AGENTDROME_HOME" not in os.environ
assert pathlib.Path.cwd() == pathlib.Path(os.environ["TMPDIR"])
assert pathlib.Path.cwd().parent == pathlib.Path("/tmp")
if args[0] == "exec":
    assert args == ["exec", "--ephemeral", "--skip-git-repo-check", "--sandbox", "read-only",
                    "--model", "test-a", "Reply only OK. Do not use tools."]
    kind = "kicker"
else:
    assert args[:-1] == ["--codex-cli","--codex-cli-path",str(root / "mock-codex"),"-m","test-a",
                         "--count","1","-p","1","-n","1","-r","0","--no-update-check","--json","--output"]
    kind = "lmfpd"
    file = pathlib.Path(args[-1])
    assert file.parent == pathlib.Path.cwd() and file.stat().st_mode & 0o777 == 0o600
    file.write_text(json.dumps(FIXTURE) if not (root / "invalid").exists() else "private-marker")
with (root / "launches").open("a") as log:
    print(kind, file=log)
print("private-marker", file=sys.stderr)
deadline = time.monotonic() + 8
while (root / "hold").exists() and time.monotonic() < deadline:
    time.sleep(.02)
if (root / "fail").exists():
    sys.exit(1)
'''


class Subscription(Session):
    def __init__(self, home):
        super().__init__(home, WORKSPACE)
        self.reset = int(time.time()) + 3600

    def dispatch(self, method, params):
        if method == "account/rateLimits/read":
            self.requests += 1
            return {"rateLimits": {"primary": {"usedPercent": 0, "resetsAt": self.reset},
                                   "secondary": {"usedPercent": 5, "resetsAt": self.reset + 1000}}}
        return super().dispatch(method, params)


class ProbeFixture:
    subscription = Subscription
    role = "standalone"

    def setUp(self):
        temp = tempfile.TemporaryDirectory(prefix="", dir="/tmp")
        self.addCleanup(temp.cleanup)
        node = self.node = Host(temp.name, "n", self.role)
        node.env["PROBE_PRIVATE"] = "private-marker"
        node.env["AGENTDROME_LMFPD_BIN"] = str(node.root / "mock-lmfpd")
        self.home = Path(node.env["CODEX_HOME"])
        self.server = self.subscription(self.home)
        serve(self, self.server)
        self.addCleanup(node.stop)
        login(self.home)
        for name in ("AGENTDROME_CODEX_BIN", "AGENTDROME_LMFPD_BIN"):
            file = Path(node.env[name])
            file.write_text(DRIVER.replace("FIXTURE", repr(detection()["report"])))
            file.chmod(0o700)

    def launches(self):
        file = self.node.root / "launches"
        return file.read_text().splitlines() if file.exists() else []

    def refresh(self):
        target = catalog(self.node)["native:current"]
        data = self.node.json("quota", "refresh", "--app", "codex", "--target",
                              target["id"] + "@" + target["revision"], "--apply")
        self.assertEqual(data["result"]["status"], "ok")

    def status(self):
        data = self.node.json("probes", "status")["result"]
        self.redacted(data)
        return data

    def redacted(self, data):
        for marker in ("private-marker", PRIVATE, str(self.node.root), "native:", "auth.json"):
            self.assertNotIn(marker, json.dumps(data))

    def args(self, kind, daily=3000):
        return ("probes", "arm", kind, "--model", "test-a", "--every", "60", "--max-runs", "3",
                "--cost-microusd", "2000", "--daily-microusd", str(daily))

    def arm(self, kind, daily=3000):
        args = self.args(kind, daily)
        preview = self.node.json(*args)
        self.assertEqual(preview["status"], "preview")
        digest = preview["result"]["plan_sha256"]
        applied = self.node.json(*args, "--apply", "--allow-model-requests", "--expect", digest)
        self.assertEqual(applied["status"], "ok")
        self.assertEqual(applied["result"], preview["result"])
        return digest

    def attempt(self, kind):
        data = self.node.json("probes", "run", kind, "--apply")["result"]
        self.redacted(data)
        return data

    def elapse(self, kind):
        # Move only a fixture's interval back. Never change system time.
        self.assertIsNone(self.node.process)
        with closing(sqlite3.connect(self.node.home / "host.sqlite3")) as db, db:
            state = json.loads(db.execute("SELECT v FROM kv WHERE k='probes.v1'").fetchone()[0])
            lane = state["lanes"][kind]
            lane["attempted"] -= 65
            lane["checked"] = lane["attempted"]
            db.execute("UPDATE kv SET v=? WHERE k='probes.v1'", (json.dumps(state),))


class Probes(ProbeFixture, unittest.TestCase):
    def reading(self):
        target = catalog(self.node)["native:current"]
        return {
            "id": "latest", "app": "codex", "at": int(time.time()) - 60,
            "provider": "native", "status": "ok",
            "metrics": [{"key": "codex.primary", "label": "Primary", "percent": 0,
                         "reset_at": self.server.reset}],
            "target_v2": {key: target[key] for key in ("id", "revision", "pool_ref")},
        }

    def seed(self, *observations):
        # Install synthetic observations through the bundled ledger, independently
        # of which format the current periodic collector happens to emit.
        node = self.node
        folder = node.home / "data/telemetry"
        folder.mkdir(mode=0o700, exist_ok=True)
        env = dict(node.env, AGENTDROME_HOST=str(BIN), AGENTDROME_PLUGIN_DATA=str(folder))
        call = {"capability": "telemetry.ingest", "node": node.id, "local_node": node.id,
                "app": "codex", "instance": "default", "phase": "apply",
                "input": {"observations": observations}}
        frame = {"jsonrpc": "2.0", "id": 1, "method": "invoke", "params": call}
        result = subprocess.run([BIN.with_name("agentdrome-telemetry")], cwd=node.root, env=env,
                                input=json.dumps(frame) + "\n", text=True, capture_output=True,
                                check=True, timeout=10, umask=0o077)
        self.assertEqual(json.loads(result.stdout)["result"]["inserted"], len(observations))

    def assert_stale(self):
        result = self.attempt("kicker")
        self.assertEqual((result["status"], result["reason"]), ("skipped", "stale_sample"))
        job = self.status()["jobs"][0]
        self.assertEqual((job["runs_today"], job["reserved_microusd"]), (0, 0))
        self.assertEqual(self.launches(), [])
        self.assertEqual(self.server.requests, 0)

    def test_unbound_native_readings_stop_kicker_across_pages_until_verified_again(self):
        self.arm("kicker")
        current = self.reading()
        at = current["at"]
        legacy = {k: v for k, v in current.items() if k != "target_v2"}
        # Even if the current reading sorts on page one, look through every
        # same-second row. Other providers and older native history do not veto.
        self.seed(dict(current, id="zz-current"), dict(legacy, id="old", at=at - 1),
                  *(dict(legacy, id=f"other-{i}", provider="other") for i in range(501)))
        self.assertTrue(self.node.json("probes", "run", "kicker")["result"]["eligible"])
        used = [dict(current["metrics"][0], percent=37)]
        self.seed(dict(legacy, id="a", metrics=used))
        self.assert_stale()
        self.seed(dict(current, id="next", at=at + 1),
                  dict(legacy, id="newer", at=at + 2, metrics=used))
        self.assert_stale()
        self.seed(dict(current, id="third", at=at + 3),
                  dict(legacy, id="error", provider="unknown", at=at + 4,
                       status="unavailable", metrics=[]))
        self.assert_stale()
        self.refresh()
        self.assertEqual(self.attempt("kicker")["status"], "ok")
        self.assertEqual(self.launches(), ["kicker"])
        self.assertEqual(self.server.requests, 1)

    def test_conflicting_v2_rows_need_an_actual_capture_order(self):
        self.arm("kicker")
        current = self.reading()
        at = current["at"]
        error = dict(current, status="unavailable", metrics=[])
        self.seed(current, dict(error, id="earlier-id"))
        self.assert_stale()
        self.seed(dict(current, id="z", at=at + 1),
                  dict(current, id="a", at=at + 1,
                       metrics=[dict(current["metrics"][0], percent=50)]))
        self.assert_stale()
        self.seed(dict(current, id="z2", at=at + 2),
                  dict(current, id="a2", at=at + 2,
                       target_v2=dict(current["target_v2"], revision="changed")))
        self.assert_stale()
        # V2 IDs encode nanoseconds. The UUID tail does not establish order
        # for identical timestamps, and a timestamp must match the sample second.
        def timed(row, delta, nanos, suffix):
            second = at + delta
            return dict(row, at=second, id=f"quota:{second*10**9+nanos:020}:"
                        f"ffffffff-ffff-4fff-8fff-{suffix:012}")
        self.seed(timed(error, 3, 5, 1), timed(current, 3, 5, 2))
        self.assert_stale()
        self.seed(timed(error, 4, 1, 1), timed(current, 4, 10**9, 2))
        self.assert_stale()
        self.seed(timed(current, 5, 1, 2), timed(error, 5, 2, 1))
        self.assert_stale()
        self.seed(timed(error, 6, 1, 2), timed(current, 6, 2, 1))
        self.assertEqual(self.attempt("kicker")["status"], "ok")
        self.assertEqual(self.launches(), ["kicker"])
        self.assertEqual(self.server.requests, 0)

    def test_a_new_failure_during_the_final_login_check_stops_launch(self):
        self.arm("kicker")
        current = self.reading()
        self.seed(current)
        original = self.server.dispatch
        checks = 0

        def observe(method, params):
            nonlocal checks
            if method == "config/read":
                checks += 1
                if checks == 3:  # first read of the final double-check
                    self.seed(dict(current, id="failed", at=current["at"] + 1,
                                   status="unavailable", metrics=[]))
            return original(method, params)

        self.server.dispatch = observe
        self.assert_stale()
        self.assertEqual(checks, 4)

    def test_a_valid_window_cannot_replace_missing_current_login_evidence(self):
        self.arm("kicker")
        self.seed(self.reading())
        self.server.identity = None
        self.assertFalse(self.node.json("probes", "run", "kicker")["result"]["eligible"])
        self.assertEqual(self.attempt("kicker")["status"], "skipped")
        job = self.status()["jobs"][0]
        self.assertEqual((job["runs_today"], job["reserved_microusd"]), (0, 0))
        self.assertEqual(self.launches(), [])
        self.assertEqual(self.server.requests, 0)
        self.server.identity = WORKSPACE
        self.assertEqual(self.attempt("kicker")["status"], "ok")
        self.assertEqual(self.launches(), ["kicker"])

    def test_read_only_window_and_explicit_two_step_consent(self):
        host = self.node.start()
        self.assertFalse(self.status()["automatic"])
        host.run("probes", "window", fail=True)
        self.refresh()
        window = host.json("probes", "window")["result"]
        self.assertEqual(len(window["candidates"]), 1)
        self.assertFalse(window["network"])
        args = self.args("kicker")
        host.run("probes", "run", "kicker", "--apply", fail=True)
        host.run(*args, "--node", host.id, fail=True)
        preview = host.json(*args)["result"]
        self.assertTrue(preview["review"]["model_requests"])
        digest = preview["plan_sha256"]
        host.run(*args, "--apply", "--expect", digest, fail=True)
        host.run(*args, "--apply", "--allow-model-requests", fail=True)
        host.run(*self.args("kicker", 4500), "--apply", "--allow-model-requests", "--expect", digest,
                 fail=True)
        host.run(*self.args("kicker", 100), fail=True)
        self.assertFalse(self.status()["automatic"])
        self.assertEqual(self.launches(), [])
        for command, expected in [({"action":"probes"}, 200),
                                  ({"action":"probes","apply":True}, 400),
                                  ({"action":"arm","allow_model_requests":True}, 400)]:
            status, _, body = http(host.base, "/api/v1/local", host.endpoint["web"], command)
            self.assertEqual(status, expected)
            if expected == 200:
                self.assertEqual(json.loads(body)["result"], self.status())
        host.invoke("probes.run", {"kind":"kicker"}, app="codex", apply=True, fail=True)
        host.stop()
        self.arm("kicker", 10000)
        self.assertTrue(host.json("probes", "run", "kicker")["result"]["eligible"])
        self.assertEqual(self.launches(), [])
        result = self.attempt("kicker")
        self.assertEqual(result["status"], "ok", result)
        self.assertEqual(self.attempt("kicker")["reason"], "too_soon")
        self.elapse("kicker")
        self.assertEqual(self.attempt("kicker")["reason"], "no_window")
        self.assertEqual(host.json("probes", "window")["result"]["candidates"], [])
        self.assertEqual(self.server.requests, 1)
        self.assertEqual(self.launches(), ["kicker"])
        self.redacted(host.json("audit"))

    def test_fingerprint_runs_once_and_does_not_publish_raw_report(self):
        self.arm("lmfpd")
        data = self.attempt("lmfpd")
        self.assertEqual(data["status"], "mismatch", data)
        job = self.status()["jobs"][1]
        self.assertEqual((job["runs_today"], job["reserved_microusd"]), (1, 2000))
        self.assertEqual(self.launches(), ["lmfpd"])
        self.assertEqual(self.server.requests, 0)
        self.redacted(self.node.json("audit"))
        self.assertNotIn(PRIVATE.encode(), (self.node.home / "host.sqlite3").read_bytes())

    def test_budget_survives_failure_restart_disarm_and_new_approval(self):
        node = self.node
        original = self.arm("lmfpd")
        (node.root / "fail").touch()
        self.assertEqual(self.attempt("lmfpd")["status"], "unknown")
        self.assertEqual(node.json("probes", "disarm", "lmfpd")["status"], "preview")
        self.assertTrue(self.status()["automatic"])
        node.json("probes", "disarm", "lmfpd", "--apply")
        node.run("probes", "run", "lmfpd", "--apply", fail=True)
        node.run(*self.args("lmfpd"), "--apply", "--allow-model-requests", "--expect", original,
                 fail=True)
        self.assertNotEqual(self.arm("lmfpd"), original)
        self.elapse("lmfpd")
        self.assertEqual(self.attempt("lmfpd")["reason"], "budget_exhausted")
        self.assertEqual(self.status()["jobs"][1]["reserved_microusd"], 2000)
        self.assertEqual(self.launches(), ["lmfpd"])

    def test_incomplete_report_and_program_replacement(self):
        node = self.node
        self.arm("lmfpd", 10000)
        (node.root / "invalid").touch()
        self.assertEqual(self.attempt("lmfpd")["status"], "unknown")
        self.elapse("lmfpd")
        file = Path(node.env["AGENTDROME_LMFPD_BIN"])
        file.write_text(file.read_text() + "\n# replaced\n")
        self.assertEqual(self.attempt("lmfpd")["reason"], "program_changed")
        self.assertEqual(self.status()["jobs"][1]["runs_today"], 1)
        self.assertEqual(self.launches(), ["lmfpd"])
        self.redacted(node.json("audit"))

    def test_mismatched_login_route_changed_binding_or_disabled_reader_never_spends(self):
        node = self.node
        self.arm("lmfpd")
        login(self.home, "other")
        self.assertEqual(self.attempt("lmfpd")["status"], "skipped")
        self.server.identity = "other"
        self.assertEqual(self.attempt("lmfpd")["reason"], "target_changed")
        self.server.identity = WORKSPACE
        login(self.home)
        self.server.config["model_provider"] = "third-party"
        self.assertEqual(self.attempt("lmfpd")["status"], "skipped")
        self.server.config["model_provider"] = "openai"
        node.json("plugin", "disable", "lmfpd", "--apply")
        self.assertEqual(self.attempt("lmfpd")["reason"], "reader_unavailable")
        node.run(*self.args("lmfpd"), fail=True)
        self.assertEqual(self.status()["jobs"][1]["reserved_microusd"], 0)
        self.assertEqual(self.server.requests, 0)
        self.assertEqual(self.launches(), [])

    def test_concurrent_cli_requests_only_reserve_once_and_disarm_during_execution(self):
        node = self.node.start()
        self.arm("lmfpd", 10000)
        hold = node.root / "hold"
        hold.touch()
        with ThreadPoolExecutor(max_workers=2) as pool:
            first = pool.submit(self.attempt, "lmfpd")
            try:
                until(self.launches, "simulated model request")
                self.assertEqual(self.attempt("lmfpd")["reason"], "in_progress")
                data = self.status()
                self.assertEqual(data["history"][0]["status"], "running")
                self.assertEqual(data["jobs"][1]["runs_today"], 1)
                node.json("probes", "disarm", "lmfpd", "--apply")
                self.server.identity = "other"
            finally:
                hold.unlink()
            result = first.result(timeout=10)
        self.assertEqual((result["status"], result["reason"]), ("unknown", "target_changed"))
        self.assertFalse(self.status()["automatic"])
        self.assertEqual(self.launches(), ["lmfpd"])

    def test_disconnected_cli_leaves_a_terminal_receipt_and_never_reissues(self):
        node = self.node.start()
        self.arm("lmfpd")
        hold = node.root / "hold"
        hold.touch()
        with subprocess.Popen([*node.command, "probes", "run", "lmfpd", "--apply"], cwd=node.root,
                              env=node.env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL) as cli:
            try:
                until(self.launches, "simulated model request")
                cli.terminate()
                cli.wait(timeout=3)
            finally:
                hold.unlink()
        until(lambda: self.status()["history"][0]["status"] == "mismatch", "receipt after disconnect")
        self.assertEqual(self.attempt("lmfpd")["reason"], "too_soon")
        self.assertEqual(self.launches(), ["lmfpd"])

    def test_startup_and_reconnect_do_not_replay_a_consumed_window(self):
        host = self.node
        self.refresh()
        self.arm("kicker", 10000)
        host.start()
        until(lambda: self.status()["history"][0]["status"] == "ok", "automatic startup run")
        host.stop()
        self.elapse("kicker")
        host.start()
        until(lambda: self.status()["history"][0]["reason"] == "no_window", "window receipt")
        host.stop()
        self.assertEqual(self.launches(), ["kicker"])
        self.assertEqual(self.server.requests, 1)
        self.server.reset += 7200
        self.refresh()
        self.assertEqual(self.attempt("kicker")["status"], "ok")
        self.assertEqual(self.launches(), ["kicker", "kicker"])

    def test_unreadable_local_schedule_does_not_block_the_rest_of_the_host(self):
        node = self.node
        self.arm("lmfpd")
        with closing(sqlite3.connect(node.home / "host.sqlite3")) as db, db:
            db.execute("UPDATE kv SET v='{}' WHERE k='probes.v1'")
        node.start()
        node.run("probes", "status", fail=True)
        node.run(*self.args("lmfpd"), fail=True)
        node.run("probes", "run", "lmfpd", "--apply", fail=True)
        self.assertTrue(node.json("plugin", "list"))
        self.assertEqual(self.launches(), [])


if __name__ == "__main__":
    unittest.main()
