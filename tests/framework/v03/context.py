"""ProcessV1 callback boundaries and deterministic grant changes during a read."""
from concurrent.futures import ThreadPoolExecutor
import json
from pathlib import Path
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from support import Host, until


ENTRY, ECHO = "fixture.entry", "fixture.echo"
PRIVATE, EXTRA, WRITE = "fixture.private", "fixture.extra", "fixture.write"
UNDECLARED, ERROR, HOST_ONLY = "fixture.undeclared", "fixture.error", "caller.reserve"
BODY = "synthetic-input-that-must-not-reach-the-caller"
VALUE = "synthetic-result-that-must-not-survive-revocation"
APP, INSTANCE = "first-app", "studio"
PROGRAM = '''#!/usr/bin/env python3
import json
import os
from pathlib import Path
import time

manifest = MANIFEST
root = Path(ROOT)

def send(**fields):
    print(json.dumps(dict(jsonrpc="2.0", **fields)), flush=True)

def wait(stage):
    (root / (stage + ".ready")).write_text(str(os.getpid()))
    deadline = time.monotonic() + 30
    while not (root / (stage + ".release")).exists():
        if time.monotonic() >= deadline:
            raise SystemExit(1)
        time.sleep(.02)

frame = json.loads(input())
if frame["method"] == "manifest":
    send(id=frame["id"], result=manifest)
    raise SystemExit

call = frame["params"]
name = call["capability"]
body = call["input"]
with (root / "entered").open("a") as log:
    print(name, file=log)
if name == "fixture.entry":
    gate = body.get("gate")
    if gate == "before":
        wait(gate)
    replies = []
    for index, request in enumerate(body["requests"]):
        send(id=index + 2, method=request["method"], params=request["params"])
        replies.append(json.loads(input()))
    if gate == "after":
        if replies[0].get("result") != PRIVATE_RESULT:
            raise SystemExit(1)
        wait(gate)
    send(id=frame["id"], result=replies)
elif name == "fixture.error":
    send(id=frame["id"], error={"code": -32000, "message": body["text"]})
elif name == "fixture.private":
    if body.get("gate") == "during":
        wait("during")
    if "fixture.leaf" in frame.get("resolved", {}):
        send(id="leaf", method="host.call", params={"capability": "fixture.leaf", "input": {}})
        if json.loads(input()).get("result", {}).get("phase") != "query":
            raise SystemExit(1)
    send(id=frame["id"], result=PRIVATE_RESULT)
else:
    send(id=frame["id"], result={key: call[key] for key in
         ["local_node", "node", "app", "instance", "phase", "input"]})
'''


def capability(name, **fields):
    return {"id": name, "title": name, "effect": "read", **fields}


def callback(name, **fields):
    return {"method": "host.call", "params": {"capability": name, **fields}}


def batch(**fields):
    return {"method": "host.call_many",
            "params": {"capability": ECHO, "inputs": [{}], "timeout_s": 2, **fields}}


class Context(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.host = Host(temp.name, "local", "standalone")
        self.addCleanup(self.host.stop)
        self.events = self.host.root / "entered"
        self.events.touch()
        self.host.start()
        self.install("backend", [
            capability(ECHO, input_schema={"type": ["object", "null"]}),
            capability(PRIVATE, visibility="private"), capability(EXTRA, visibility="private"),
            capability(WRITE, effect="write"), capability(UNDECLARED), capability(ERROR)],
            ["fixture.leaf"])
        self.install("caller", [capability(ENTRY)], [ECHO, PRIVATE, EXTRA, WRITE, ERROR, HOST_ONLY])
        self.grant("caller", PRIVATE, WRITE)

    def install(self, name, capabilities, requires=()):
        manifest = {"id": name, "name": name, "protocol": 1, "version": "1",
                    "capabilities": capabilities, "requires": list(requires)}
        program = self.host.root / name
        source = PROGRAM.replace("MANIFEST", repr(manifest)).replace("PRIVATE_RESULT", repr(VALUE))
        program.write_text(source.replace("ROOT", repr(str(self.host.root))))
        program.chmod(0o700)
        self.host.json("plugin", "install", program, "--trust")
        self.host.json("plugin", "enable", name, "--apply")

    def grant(self, name, *allowed):
        flags = [arg for cap in allowed for arg in ("--allow", cap)]
        result = self.host.json("plugin", "authorize", name, *flags, "--apply")
        self.assertEqual(result["status"], "ok")

    def invoke(self, requests, gate=None, fail=False):
        result = self.host.run("invoke", ENTRY, "--app", APP, "--instance", INSTANCE,
                               "--input", "-", stdin=json.dumps({"requests": requests, "gate": gate}),
                               fail=fail)
        if fail:
            self.assertIn("forbidden", result.stderr)
            self.assertNotIn(VALUE, result.stdout + result.stderr)
            return
        reply = json.loads(result.stdout)
        self.assertEqual(reply["status"], "ok")
        replies = reply["result"]
        self.assertEqual([r["id"] for r in replies], list(range(2, 2 + len(requests))))
        return replies

    def denied(self, reply):
        self.assertEqual(reply["jsonrpc"], "2.0")
        self.assertNotIn("result", reply)
        self.assertEqual(reply["error"]["code"], -32001)
        return reply["error"]["message"]

    def test_callback_scope_and_phase_are_inherited_not_parameters(self):
        changes = {"node": "other", "app": "other-app", "instance": "other-instance",
                   "phase": "apply", "local_node": "other", "role": "hub"}
        invalid = []
        for key, value in changes.items():
            invalid.extend([callback(ECHO, input={}, **{key: value}), batch(**{key: value})])
        invalid.extend([callback(WRITE, input={}, phase="apply"),
                        callback(ECHO, input={}, inputs=[{}]), batch(input={})])
        requests = [*invalid, batch(), callback(ECHO), callback(ECHO, input=changes)]
        replies = self.invoke(requests)
        for request, reply in zip(invalid, replies):
            with self.subTest(request=request):
                self.assertEqual(self.denied(reply), "Invalid dependency parameters")
        self.assertEqual(self.denied(replies[-3]), "Parallel refresh not permitted")
        for reply, body in zip(replies[-2:], [None, changes]):
            self.assertEqual(reply["result"], {
                "local_node": self.host.id, "node": self.host.id, "app": APP,
                "instance": INSTANCE, "phase": "query", "input": body})
        self.assertEqual(self.events.read_text().splitlines(), [ENTRY, ECHO, ECHO])

    def test_read_cannot_issue_writes_or_access_undeclared_and_host_private_operations(self):
        self.host.run("plugin", "authorize", "caller", "--allow", HOST_ONLY, "--apply", fail=True)
        requests = [callback(name, input={}) for name in (UNDECLARED, HOST_ONLY, WRITE, EXTRA)]
        replies = self.invoke([*requests, callback(PRIVATE, input={})])
        for request, reply in zip(requests, replies):
            with self.subTest(request=request):
                name = request["params"]["capability"]
                expected = ("Undeclared plugin dependency" if name in (UNDECLARED, HOST_ONLY)
                            else "Dependency does not permit this call")
                self.assertEqual(self.denied(reply), expected)
        self.assertEqual(replies[-1]["result"], VALUE)
        self.assertEqual(self.events.read_text().splitlines(), [ENTRY, PRIVATE])

    def test_dependency_errors_do_not_forward_the_input_or_persist_it(self):
        reply, = self.invoke([callback(ERROR, input={"text": BODY})])
        self.assertEqual(self.denied(reply), "Dependency failed")
        direct = self.host.invoke(ERROR, {"text": BODY}, fail=True)
        self.assertIn("Plugin refused request", direct)
        self.assertNotIn(BODY, json.dumps([reply, direct, self.host.json("audit")]))
        self.assertEqual(self.events.read_text().splitlines(), [ENTRY, ERROR, ERROR])

    def paused(self, gate, changes, *, revoked, then=()):
        # The process stays behind a file barrier until *all* authorization
        # changes have completed. No relative ordering is inferred from sleeps.
        ready = self.host.root / (gate + ".ready")
        release = self.host.root / (gate + ".release")
        requests = [callback(PRIVATE, input={"gate": gate}), *then]
        with ThreadPoolExecutor(max_workers=2) as pool:
            old = pool.submit(self.invoke, requests, gate, revoked)
            try:
                until(lambda: old.done() or ready.exists() and ready.stat().st_size > 0,
                      "read paused at " + gate)
                if old.done():
                    old.result()
                    self.fail("read returned before reaching " + gate)
                for change in changes:
                    pool.submit(self.grant, *change).result(timeout=8)
                if not revoked:
                    self.assertFalse(old.done())
            finally:
                release.touch()
            reply = old.result(timeout=8)
        pid = ready.read_text()
        until(lambda: not Path("/proc", pid).exists(), "paused child to exit", seconds=3)
        return reply

    def test_regrant_never_restores_an_old_callback_or_result(self):
        for gate in ("before", "during", "after"):
            with self.subTest(gate=gate):
                before = self.events.read_text().splitlines()
                self.paused(gate, [("caller", WRITE), ("caller", PRIVATE, WRITE)], revoked=True)
                expected = [ENTRY] if gate == "before" else [ENTRY, PRIVATE]
                self.assertEqual(self.events.read_text().splitlines(), before + expected)
                self.assertNotIn(VALUE, json.dumps(self.host.json("audit")))
                reply, = self.invoke([callback(PRIVATE, input={})])
                self.assertEqual(reply["result"], VALUE)

    def test_child_grants_are_checked_before_entry_and_until_parent_publishes(self):
        leaf = "fixture.leaf"
        self.install("last", [capability(leaf, visibility="private")])
        self.grant("backend", leaf)
        changes = [("backend",), ("backend", leaf)]
        self.paused("before", changes, revoked=True)
        self.assertEqual(self.events.read_text().splitlines(), [ENTRY])
        self.paused("after", changes, revoked=True)
        self.assertEqual(self.events.read_text().splitlines(), [ENTRY] + [ENTRY, PRIVATE, leaf])
        reply, = self.invoke([callback(PRIVATE, input={})])
        self.assertEqual(reply["result"], VALUE)
        self.assertEqual(self.events.read_text().splitlines(), [ENTRY] + [ENTRY, PRIVATE, leaf] * 2)

    def test_unrelated_withdrawal_and_additive_grant_preserve_in_flight_reads(self):
        self.install("other", [capability("fixture.other")], [PRIVATE])
        self.grant("other", PRIVATE)
        reply, = self.paused("before", [("other",)], revoked=False)
        self.assertEqual(reply["result"], VALUE)
        addition = callback(EXTRA, input={})
        reply, late = self.paused("during", [("caller", PRIVATE, WRITE, EXTRA)],
                                  revoked=False, then=[addition])
        self.assertEqual(reply["result"], VALUE)
        self.assertEqual(self.denied(late), "Dependency does not permit this call")
        self.assertEqual(self.events.read_text().splitlines(), [ENTRY, PRIVATE, ENTRY, PRIVATE])
        fresh, = self.invoke([addition])
        self.assertEqual(fresh["result"]["phase"], "query")
        self.assertEqual(self.events.read_text().splitlines()[-2:], [ENTRY, EXTRA])


if __name__ == "__main__":
    unittest.main()
