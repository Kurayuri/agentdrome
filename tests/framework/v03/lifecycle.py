"""Separate persisted intent, target readiness and live ProcessV1 invocations."""
from concurrent.futures import ThreadPoolExecutor
from contextlib import contextmanager
import hashlib
import json
from pathlib import Path
import sys
import tempfile
import unittest
from uuid import uuid4

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from support import Host, until


APP, FIRST, SECOND = "first-app", "studio", "desk"
HELP, SHOW, SOURCE = "brief.help", "brief.show", "fixture.source"
PROGRAM = '''#!/usr/bin/env python3
import json
import os
from pathlib import Path
import time

def send(**fields):
    print(json.dumps(dict(jsonrpc="2.0", **fields)), flush=True)

manifest = MANIFEST
root = Path(ROOT)
with (root / "starts").open("a") as log:
    print(manifest["id"], file=log)
frame = json.loads(input())
if frame["method"] == "manifest":
    send(id=frame["id"], result=manifest)
    raise SystemExit

call = frame["params"]
body = call["input"]
name = call["capability"]
if body.get("refuse"):
    send(id=frame["id"], error={"code": -32000, "message": "synthetic refusal"})
    raise SystemExit
tag = body.get("gate")
if tag:
    (root / (tag + "." + name)).write_text(str(os.getpid()))
result = {"pid": os.getpid(), "plugin": manifest["id"], "capability": name, "node": call["local_node"],
          "app": call["app"], "instance": call["instance"]}
spec = next(c for c in manifest["capabilities"] if c["id"] == name)
if spec.get("inject"):
    dependency, = spec["inject"]
    send(id=2, method="host.call", params={"capability": dependency, "input": body})
    result["child"] = json.loads(input())["result"]
elif tag:
    deadline = time.monotonic() + 30
    while not (root / (tag + ".release")).exists():
        if time.monotonic() >= deadline:
            raise SystemExit(1)
        time.sleep(.02)
send(id=frame["id"], result=result)
'''


def scope(app, instance):
    return ["--app", app, "--instance", instance]


class LifecycleFixture(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.host = Host(temp.name, "local", "standalone")
        self.addCleanup(self.host.stop)
        self.starts = self.host.root / "starts"
        self.starts.touch()
        self.host.start()
        self.install("brief", [
            {"id": HELP, "title": "Help", "effect": "read"},
            {"id": SHOW, "title": "Report", "effect": "read", "inject": [SOURCE]},
        ], requires=[SOURCE])

    def install(self, plugin, capabilities, *, enable=True, **fields):
        manifest = {"id": plugin, "name": plugin, "version": "1", "protocol": 1,
                    "capabilities": capabilities, **fields}
        program = self.host.root / plugin
        program.write_text(PROGRAM.replace("MANIFEST", repr(manifest)).replace(
            "ROOT", repr(str(self.host.root))))
        program.chmod(0o700)
        self.host.json("plugin", "install", program, "--trust")
        if enable:
            self.host.json("plugin", "enable", plugin, "--apply")

    def diagnose(self, name, instance=FIRST, *, app=APP):
        before = self.starts.read_bytes()
        report = self.host.json("plugin", "resolve", name, *scope(app, instance))
        self.assertEqual(self.starts.read_bytes(), before, "diagnosis executed a program")
        self.assertEqual((report["node"], report["app"], report["instance"], report["capability"]),
                         (self.host.id, app, instance, name))
        return report

    def state(self, name, instance=FIRST, *, app=APP, availability="ready", active=0):
        report = self.diagnose(name, instance, app=app)
        state = report["state"]
        owner = "source" if name == SOURCE else "brief"
        self.assertEqual(state["plugin"], owner)
        self.assertEqual(state["intent"], "disabled" if availability is None else "enabled")
        self.assertEqual(state["availability"], availability)
        execution = "disposed" if availability is None else "running" if active else "idle"
        self.assertEqual(state["execution"], execution)
        self.assertEqual(state["active"], active)
        if availability in ("ready", "waiting"):
            self.assertEqual(report["selected"], owner)
            self.assertEqual(report["dependencies"]["status"], availability)
        else:
            self.assertIsNone(report["selected"])
            self.assertEqual(report["binding"]["plugin"], owner)
        self.assertIsInstance(state["generation"], int)
        return state["generation"]

    def invoke(self, name, instance=FIRST, *, body=None, failure=None):
        proc = self.host.run("invoke", name, *scope(APP, instance), "--input", "-",
                             stdin=json.dumps(body or {}), fail=failure is not None)
        if failure:
            self.assertIn(failure, proc.stderr)
            return
        reply = json.loads(proc.stdout)
        self.assertEqual(reply["status"], "ok")
        return reply["result"]

    @contextmanager
    def running(self, name, instance=FIRST):
        # Observe the real process inside its handler. For a nested read the
        # provider waits while the caller is blocked on its host.call reply.
        tag = uuid4().hex
        path = [name, SOURCE] if name == SHOW else [name]
        files = [self.host.root / (tag + "." + cap) for cap in path]
        with ThreadPoolExecutor(max_workers=1) as pool:
            pending = pool.submit(self.invoke, name, instance, body={"gate": tag})
            try:
                until(lambda: pending.done() or all(p.exists() and p.stat().st_size for p in files),
                      "handlers to enter " + name)
                if pending.done():
                    pending.result()
                    self.fail("call exited before its handlers could be observed")
                pids = [int(p.read_text()) for p in files]
                self.assertEqual(len(set(pids)), len(path))
                self.assertTrue(all(Path("/proc", str(pid)).exists() for pid in pids))
                yield pids[0]
                self.assertFalse(pending.done())
            finally:
                (self.host.root / (tag + ".release")).touch()
            result = pending.result(timeout=8)
        for cap, pid in zip(path, pids):
            self.assertEqual((result["node"], result["app"], result["instance"],
                              result["capability"], result["pid"]),
                             (self.host.id, APP, instance, cap, pid))
            self.assertFalse(Path("/proc", str(pid)).exists())
            result = result.get("child")


class Lifecycle(LifecycleFixture):
    def test_live_counts_are_per_target_and_exit_does_not_take_a_service_offline(self):
        generation = self.state(HELP)
        with self.running(HELP) as first:
            self.assertEqual(self.state(HELP, active=1), generation)
            self.state(HELP, SECOND)
            self.state(HELP, app="other-app")
            with self.running(HELP, SECOND) as other:
                with self.running(HELP) as second:
                    self.assertEqual(len({first, second, other}), 3)
                    self.state(HELP, active=2)
                    self.state(HELP, SECOND, active=1)
                self.state(HELP, active=1)
            self.state(HELP, SECOND)
            self.state(HELP, active=1)
        self.assertEqual(self.state(HELP), generation)
        self.invoke(HELP, body={"refuse": True}, failure="plugin_error")
        self.assertEqual(self.state(HELP), generation)
        self.assertEqual(self.invoke(HELP)["capability"], HELP)

    def test_waiting_capability_does_not_disable_its_sibling_or_other_instance(self):
        self.state(SHOW, availability="waiting")
        before = self.starts.read_bytes()
        self.invoke(SHOW, failure="unavailable")
        self.assertEqual(self.starts.read_bytes(), before)
        self.state(HELP)
        self.assertEqual(self.invoke(HELP)["capability"], HELP)
        self.install("source", [{"id": SOURCE, "title": "Source", "effect": "read"}],
                     apps=[APP], instances=[FIRST])
        self.state(SHOW)
        self.state(SHOW, SECOND, availability="waiting")
        self.state(HELP, SECOND)
        with self.running(SHOW):
            self.state(SHOW, active=1)
            self.state(SOURCE, active=1)
            self.state(HELP)
            self.state(SHOW, SECOND, availability="waiting")
        self.state(SHOW)
        self.state(SOURCE)

    def test_bound_disabled_intent_survives_restart_and_reactivation_is_explicit(self):
        self.host.json("plugin", "bind", HELP, "brief", *scope(APP, FIRST), "--apply")
        generation = self.state(HELP)
        self.host.json("plugin", "disable", "brief", "--apply")
        before = self.starts.read_bytes()
        self.assertGreater(self.state(HELP, availability=None), generation)
        self.invoke(HELP, failure="unavailable")
        self.host.stop()
        self.host.start()
        generation = self.state(HELP, availability=None)
        self.invoke(HELP, failure="unavailable")
        self.assertEqual(self.starts.read_bytes(), before)
        self.host.json("plugin", "enable", "brief", "--apply")
        self.assertGreater(self.state(HELP), generation)
        self.assertEqual(self.invoke(HELP)["capability"], HELP)

    def test_changed_program_fails_readiness_without_changing_operator_intent(self):
        self.host.json("plugin", "bind", HELP, "brief", *scope(APP, FIRST), "--apply")
        self.state(HELP)
        digest = hashlib.sha256((self.host.root / "brief").read_bytes()).hexdigest()
        with (self.host.home / "installed" / digest).open("ab") as program:
            program.write(b"\n# program changed after registration\n")
        before = self.starts.read_bytes()
        self.state(HELP, availability="failed")
        self.invoke(HELP, failure="plugin_unavailable")
        self.host.stop()
        self.host.start()
        self.state(HELP, availability="failed")
        self.invoke(HELP, failure="unavailable")
        self.assertEqual(self.starts.read_bytes(), before)
        # Reinstalling the registered bytes repairs this enabled service.
        # No separate enable action should be needed to undo an implicit stop.
        self.host.json("plugin", "install", self.host.root / "brief", "--trust")
        self.state(HELP)
        self.assertEqual(self.invoke(HELP)["capability"], HELP)


if __name__ == "__main__":
    unittest.main()
