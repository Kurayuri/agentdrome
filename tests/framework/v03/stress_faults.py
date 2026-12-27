"""Withdraw a real grant and fail approved process filters on a loopback route."""

from concurrent.futures import ThreadPoolExecutor
from http.client import IncompleteRead
import json
from pathlib import Path
import tempfile
import unittest
from uuid import uuid4

from gateway_filter_stream import BODY, DONE, TERMINAL, GatewayFilterStream
from gateway_filters import FilterCase
from lifecycle import APP, FIRST, HELP, SHOW, SOURCE, LifecycleFixture, scope
from local_proxy import PRIVATE
from support import Host, http, until


class GrantWithdrawal(LifecycleFixture):
    def test_regrant_does_not_revive_an_interrupted_dependency(self):
        self.install("source", [{"id": SOURCE, "title": "Source", "effect": "read",
                                 "visibility": "private"}], apps=[APP], instances=[FIRST])
        grant = ["plugin", "authorize", "brief"]
        self.host.json(*grant, "--allow", SOURCE, "--apply")
        generation = self.state(SHOW)
        tag = uuid4().hex
        entered = [self.host.root / (tag + "." + name) for name in [SHOW, SOURCE]]
        with ThreadPoolExecutor(max_workers=1) as pool:
            call = pool.submit(self.host.run, "invoke", SHOW, *scope(APP, FIRST),
                               "--input", "-", stdin=json.dumps({"gate": tag}), fail=True)
            try:
                until(lambda: call.done() or all(p.exists() and p.stat().st_size for p in entered),
                      "both callbacks to become active")
                self.assertFalse(call.done())
                processes = [Path("/proc") / p.read_text() for p in entered]
                self.state(SHOW, active=1)
                self.state(SOURCE, active=1)
                self.host.json(*grant, "--apply")
                self.state(SHOW, availability="waiting")
                self.invoke(SHOW, failure="unavailable")
                self.assertEqual(self.invoke(HELP)["capability"], HELP)
                self.host.json(*grant, "--allow", SOURCE, "--apply")
                denied = call.result(timeout=5)
                self.assertIn("forbidden", denied.stderr)
                self.assertNotIn("child", denied.stdout)
                until(lambda: not any(p.exists() for p in processes), "retired process tree")
            finally:
                (self.host.root / (tag + ".release")).touch()
        self.assertGreater(self.state(SHOW), generation)
        self.assertEqual(self.invoke(SHOW)["child"]["capability"], SOURCE)


FILTER = r'''#!/usr/bin/python3
import base64
import json
import os
from pathlib import Path
import time

frame = json.loads(input())
if frame["method"] == "manifest":
    reply = MANIFEST
else:
    control = Path(CONTROL)
    mode = (control / "mode").read_text()
    with (control / "invocations").open("a") as attempts:
        print(mode, file=attempts)
    if mode == "crash":
        os._exit(17)
    if mode == "pause":
        (control / "entered").write_text(str(os.getpid()))
        expires = time.monotonic() + 8
        while not (control / "release").exists():
            if time.monotonic() >= expires:
                os._exit(18)
            time.sleep(.01)
    if frame["params"]["capability"] == "gateway.filter.request":
        body = base64.b64decode(frame["params"]["input"]["body"])
        body = body.replace(b'"store":true', b'"store":false')
        reply = {"version":1, "body":base64.b64encode(body).decode()}
    else:
        reply = {"version":1, "allow":True}
print(json.dumps({"jsonrpc":"2.0","id":frame["id"],"result":reply}))
'''


class FilterFailures(FilterCase):
    def prepare(self, stage):
        self.provider_spec = self.provider()
        self.host.invoke("pricing.save", {"model": "demo", "input": "1", "output": "3"}, apply=True)
        self.plugin = "fault-" + stage
        self.selection = [(stage, self.plugin)]
        self.control = self.host.root / "fault-control"
        self.control.mkdir(mode=0o700)
        self.mode("crash")
        manifest = {"id": self.plugin, "name": self.plugin, "version": "1", "protocol": 1,
                    "apps": ["codex"], "instances": ["default"], "permissions": ["model-content"],
                    "capabilities": [{"id": "gateway.filter." + stage, "title": stage,
                                      "effect": "read", "visibility": "private"}]}
        program = self.host.root / self.plugin
        program.write_text(FILTER.replace("MANIFEST", repr(manifest))
                            .replace("CONTROL", repr(str(self.control))))
        self.install(stage, self.plugin, program)
        self.configure(self.provider_spec, self.selection)
        self.server.reply = 200, "text/event-stream", TERMINAL + DONE, False
        self.key = self.lease()

    def mode(self, value):
        (self.control / "mode").write_text(value)

    def stop_during_filter(self):
        self.mode("pause")
        entered = self.control / "entered"
        with ThreadPoolExecutor(max_workers=1) as pool:
            call = pool.submit(self.request, self.key, body=BODY)
            try:
                until(lambda: call.done() or (entered.exists() and entered.stat().st_size),
                      "approved filter to receive the block")
                self.assertFalse(call.done())
                process = Path("/proc") / entered.read_text()
                self.assertTrue(process.exists())
                self.host.json("plugin", "disable", self.plugin, "--apply")
                until(lambda: not process.exists(), "filter process to exit", seconds=3)
                return call.result(timeout=4)
            finally:
                (self.control / "release").touch()

    def recover(self, count, stages):
        self.assertEqual(self.request(self.key, body=BODY)[0], 403)
        self.assertEqual(len(self.server.calls), count)
        self.mode("accept")
        self.host.json("plugin", "enable", self.plugin, "--apply")
        self.configure(self.provider_spec, self.selection)
        self.assertEqual(self.request(self.lease(), body=BODY), (200, TERMINAL + DONE))
        self.assertEqual((self.control / "invocations").read_text().splitlines(),
                         ["crash", "pause"] + ["accept"] * stages)
        GatewayFilterStream.check_ledger(self, count + 1)
        self.host.stop()
        self.host.start()
        GatewayFilterStream.check_ledger(self, count + 1)

    def test_request_filter_crash_and_withdrawal_leave_no_charge_or_send(self):
        self.prepare("request")
        status, body = self.request(self.key, body=BODY)
        self.assertEqual(status, 502)
        self.assertNotIn(PRIVATE, body)
        first = self.newest()
        self.assertEqual((first["outcome"], first["filter_failure"]), ("denied", "request"))
        status, body = self.stop_during_filter()
        self.assertEqual(status, 502)
        self.assertNotIn(PRIVATE, body)
        self.assertEqual(self.newest()["outcome"], "unknown")
        self.assertFalse(self.server.calls)
        self.assertEqual(self.host.invoke("telemetry.summary", {"channel": "gateway"})["requests"], 0)
        self.recover(0, 1)

    def test_metered_terminal_survives_filter_crash_or_withdrawal_exactly_once(self):
        self.prepare("event")
        with self.assertRaises(IncompleteRead) as first:
            self.request(self.key, body=BODY)
        self.assertEqual(first.exception.partial, b"")
        logged = self.newest()
        self.assertEqual((logged["outcome"], logged["filter_failure"]), ("denied", "event"))
        GatewayFilterStream.check_ledger(self, 1)
        with self.assertRaises(IncompleteRead) as second:
            self.stop_during_filter()
        self.assertEqual(second.exception.partial, b"")
        self.assertEqual(self.newest()["outcome"], "unknown")
        GatewayFilterStream.check_ledger(self, 2)
        self.recover(2, 2)


WRITER = r'''#!/usr/bin/python3
import json
import os
from pathlib import Path

frame = json.loads(input())
if frame["method"] == "manifest":
    result = {"id": "fixture-writer", "name": "Writer", "version": "1", "protocol": 1,
              "capabilities": [{"id": "fixture.record", "title": "Save", "effect": "write"}]}
elif frame["params"]["phase"] == "preview":
    result = {"reviewed": True}
else:
    assert frame["params"]["phase"] == "apply"
    with (Path(os.environ["AGENTDROME_PLUGIN_DATA"]) / "records").open("a") as output:
        print("committed", file=output, flush=True)
        os.fsync(output.fileno())
    os._exit(17)
print(json.dumps({"jsonrpc": "2.0", "id": frame["id"], "result": result}))
'''


class WriteRecovery(unittest.TestCase):
    def test_lost_write_receipt_requires_review_and_does_not_replay(self):
        with tempfile.TemporaryDirectory() as root:
            host = Host(root, "local", "standalone")
            program = host.root / "writer"
            program.write_text(WRITER)
            program.chmod(0o700)
            records = host.home / "data/fixture-writer/records"
            host.json("plugin", "install", program, "--trust")
            host.json("plugin", "enable", "fixture-writer", "--apply")
            try:
                host.start()
                request = {"capability": "fixture.record", "input": {"sample": "private-input"}}
                status, _, raw = http(host.base, "/api/v1/invoke", host.endpoint["web"], request)
                self.assertEqual(status, 200)
                ticket = {"operation_id": json.loads(raw)["operation_id"]}
                self.assertFalse(records.exists())

                def confirm(code, category):
                    status, _, body = http(host.base, "/api/v1/confirm", host.endpoint["web"], ticket)
                    self.assertEqual(status, code)
                    self.assertEqual(json.loads(body)["error"]["code"], category)
                    self.assertNotIn(b"private-input", body)
                    self.assertEqual(records.read_text().splitlines(), ["committed"])

                confirm(504, "outcome_unknown")
                confirm(409, "expired")
                host.stop()
                host.start()
                confirm(409, "expired")
                rows = [row for row in host.json("audit")["entries"]
                        if row["capability"] == "fixture.record"]
                self.assertEqual([row["status"] for row in rows], ["unknown", "started", "preview"])
                self.assertEqual(len({row["operation"] for row in rows}), 1)
                self.assertEqual(len({row["id"] for row in rows}), 3)
                self.assertNotEqual(rows[0]["operation"], ticket["operation_id"])
                self.assertNotIn("private-input", json.dumps(rows))
            finally:
                host.stop()
