"""Exercise real Node and Cordis against an interactive, synthetic Bridge v1 host."""
import argparse
from contextlib import ExitStack
import hashlib
import json
from pathlib import Path
import sys
import tempfile
import unittest

import cordis_assets as assets
from cordis_pipe import FEATURES, Pipe, frame, invoke_params


ROOT = Path(__file__).resolve().parents[3]
WORK = ROOT / "target/v03-c01-js"
FIRST = {"app": "demo", "instance": "first", "generation": "7"}
SECOND = {"app": "demo", "instance": "second", "generation": "8"}
SERVICES = {"demo.read": 1}
SOURCE = """
import { appendFileSync } from 'node:fs'
import { setTimeout } from 'node:timers/promises'
const gate = Promise.withResolvers()
const seen = event => appendFileSync('events', event + '\\n')
export function apply(ctx) {
  let previous
  ctx.effect(() => async () => {
    await setTimeout(5)
    seen('disposed:' + ctx.ad.instance)
  })
  ctx.ad.handle('test.read', async (input, request) => {
    const proxy = request.services['demo.read']
    const fetch = value => proxy.call({ value })
    if (input.burst) {
      if (input.release) gate.resolve()
      await gate.promise
    }
    switch (input.action) {
      case 'large': return 'x'.repeat(6 * 1024 * 1024)
      case 'probe':
        return [ctx.ad.instance, request.phase, !request.signal.aborted, Object.keys(request.services)]
      case 'ignore': return new Promise(() => {})
      case 'remember': previous = proxy; return true
      case 'replay': return previous.call({})
      case 'abandon': fetch(1); return 'must not succeed'
      case 'reenter': {
        let nested
        const result = await fetch({ toJSON() {
          nested = fetch(99).catch(error => error.code)
          return 3
        } })
        return [result, await nested]
      }
      case 'cleanup':
        try { return await fetch(1) }
        finally {
          await setTimeout(20)
          seen('aborted:' + request.signal.aborted)
        }
      case 'many': {
        const call = async i => { try { return await fetch(i) } catch (e) { return e.code } }
        if (input.parallel) return Promise.all(Array.from({ length: input.count }, (_, i) => call(i)))
        const results = []
        for (let i = 0; i < input.count; ++i) results.push(await call(i))
        return results
      }
      case 'error':
        try { return await fetch(2) } catch (error) { return error.code }
      default: return fetch(input.value)
    }
  })
}
"""


def cancel(request, **changes):
    params = {key: request[key] for key in ("call_id", "generation")}
    return {"jsonrpc": "2.0", "method": "cancel", "params": {**params, **changes}}


def reply(ticket, result=True):
    return {"jsonrpc": "2.0", "id": ticket["id"], "result": result}


def callback_error(ticket, code):
    return {"jsonrpc": "2.0", "id": ticket["id"], "error": {
        "code": -32000, "message": "Cordis callback failed", "data": {"code": code}}}


def call(action="fetch", target=FIRST, **values):
    return invoke_params(target, "test.read", {"action": action, **values}, services=SERVICES)


class BridgeHost(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.node = assets.node24()

    def setUp(self):
        WORK.mkdir(parents=True, exist_ok=True)
        temp = tempfile.TemporaryDirectory(dir=WORK.resolve())
        self.addCleanup(temp.cleanup)
        self.channels = ExitStack()
        self.addCleanup(self.channels.close)
        self.directory = Path(temp.name)
        self.runtime = self.directory / "runtime/cordis"
        assets.API["build"](self.runtime)
        self.entry = self.directory / "plugin.mjs"
        self.entry.write_text(SOURCE)

    def hello(self, plugin="demo"):
        return dict(plugin=plugin, protocol=1, mode="service", features=FEATURES,
                    sha256=hashlib.sha256(self.entry.read_bytes()).hexdigest())

    def assert_error(self, message, index, code):
        self.assertEqual(message["id"], index)
        self.assertEqual(message["error"]["message"], "Cordis request failed")
        self.assertEqual(message["error"]["data"], {"code": code})
        self.assertNotIn("result", message)

    def mount(self, pipe, address, capabilities=("test.read",)):
        index = pipe.start("mount", dict(address, capabilities=capabilities, entry=str(self.entry)))
        ready = pipe.read()
        self.assertEqual(ready["id"], index)
        self.assertEqual(ready["result"]["status"], "ready")
        self.assertEqual(ready["result"]["capabilities"], list(capabilities))

    def start(self, *addresses, plugin="demo"):
        pipe = self.channels.enter_context(Pipe(self.node, self.runtime, self.directory))
        pipe.start("hello", self.hello(plugin))
        self.assertEqual(pipe.read()["result"]["features"], FEATURES)
        for address in addresses:
            self.mount(pipe, address)
        return pipe

    def callback(self, pipe, index, request, expected, name="demo.read"):
        ticket = pipe.read()
        self.assertEqual(ticket, {"jsonrpc": "2.0", "id": f"cb:{index}", "method": "call", "params": {
            "parent": request["call_id"], "generation": request["generation"],
            "capability": name, "input": expected}})
        return ticket

    def normal_close(self, pipe):
        self.assertEqual(pipe.finish(), (0, b"", b""))


class Bridge(BridgeHost):
    def test_real_sdk_entry_with_and_without_requested_proxy(self):
        self.entry.write_bytes((ROOT / "examples/cordis-minimal/plugin/plugin.mjs").read_bytes())
        pipe = self.start(plugin="example-brief")
        self.mount(pipe, FIRST, ("brief.show", "brief.help"))
        self.mount(pipe, SECOND, ("brief.help",))
        name = "telemetry.summary"
        request = invoke_params(FIRST, "brief.show", {}, services={name: 1})
        index = pipe.start("invoke", request)
        ticket = self.callback(pipe, 1, request, {}, name)
        pipe.send(reply(ticket, {"requests": 37, "other": "synthetic-private"}))
        self.assertEqual(pipe.read(), {"jsonrpc": "2.0", "id": index, "result": {"requests": 37}})
        denied = pipe.start("invoke", invoke_params(FIRST, "brief.show", {}))
        self.assert_error(pipe.read(), denied, "invoke_failed")
        pipe.start("invoke", invoke_params(SECOND, "brief.help", {}))
        self.assertIn(name, pipe.read()["result"]["message"])
        self.normal_close(pipe)

    def test_full_capacity_reverse_replies_and_reentry(self):
        pipe = self.start(FIRST, SECOND)
        pending = [call(target=address, value=i) for i, address in enumerate([FIRST, SECOND] * 8)]
        indexes = [pipe.start("invoke", request) for request in pending]
        tickets = [self.callback(pipe, i + 1, request, {"value": i}) for i, request in enumerate(pending)]
        busy = pipe.start("invoke", call("probe"))
        self.assert_error(pipe.read(), busy, "busy")
        for i in reversed(range(16)):
            pipe.send(reply(tickets[i], {"value": i}))
            self.assertEqual(pipe.read(), {"jsonrpc": "2.0", "id": indexes[i], "result": {"value": i}})
            if i == 15:
                # Reenter a different instance with other handlers still awaiting callbacks.
                pipe.start("invoke", call("probe", SECOND))
                self.assertEqual(pipe.read()["result"], ["second", "query", True, ["demo.read"]])
        self.normal_close(pipe)

    def test_cancel_one_wait_for_handler_and_drop_late_replies(self):
        pipe = self.start(FIRST)
        slow, fast = call("cleanup"), call(value=2)
        first, second = pipe.start("invoke", slow), pipe.start("invoke", fast)
        abandoned = self.callback(pipe, 1, slow, {"value": 1})
        accepted = self.callback(pipe, 2, fast, {"value": 2})
        pipe.send(cancel(fast, generation="6"))
        pipe.send(cancel(slow))
        self.assert_error(pipe.read(), first, "cancelled")
        self.assertEqual((self.directory / "events").read_text(), "aborted:true\n")
        pipe.send(reply(abandoned, "synthetic-private"))
        pipe.send(cancel(slow))
        pipe.send(reply(accepted, 7))
        self.assertEqual(pipe.read(), {"jsonrpc": "2.0", "id": second, "result": 7})
        self.normal_close(pipe)

    def test_timeout_unawaited_callback_and_expired_proxy(self):
        pipe = self.start(FIRST)
        slow = dict(call(value=1), remaining_ms=100)
        first = pipe.start("invoke", slow)
        expired = self.callback(pipe, 1, slow, {"value": 1})
        self.assert_error(pipe.read(), first, "timeout")
        pipe.send(reply(expired, "synthetic-private"))
        pipe.start("invoke", call("remember"))
        self.assertTrue(pipe.read()["result"])
        stale = pipe.start("invoke", call("replay"))
        self.assert_error(pipe.read(), stale, "invoke_failed")
        bad = pipe.start("invoke", call("abandon"))
        response = pipe.read()
        if response.get("method") == "call":
            pipe.send(reply(response, "synthetic-private"))
            response = pipe.read()
        self.assert_error(response, bad, "invoke_failed")
        pipe.start("invoke", call("probe"))
        self.assertTrue(pipe.read()["result"][2])
        self.normal_close(pipe)

    def test_callback_concurrency_and_total_limits(self):
        pipe = self.start(FIRST)
        sequence = 0
        for count, parallel in [(16, True), (256, False)]:
            request = call("many", count=count + 1, parallel=parallel)
            pipe.start("invoke", request)
            for i in range(count):
                sequence += 1
                ticket = self.callback(pipe, sequence, request, {"value": i})
                pipe.send(reply(ticket, i))
            self.assertEqual(pipe.read()["result"], [*range(count), "busy"])
        self.normal_close(pipe)

    def test_large_replies_exhaust_bytes_without_disconnect_or_loss_of_other_scope(self):
        pipe = self.start(FIRST, SECOND)
        large = [pipe.start("invoke", call("large", burst=True)) for _ in range(3)]
        probe = pipe.start("invoke", call("probe", SECOND, burst=True, release=True))
        results = {row["id"]: row for row in (pipe.read() for _ in range(4))}
        self.assertEqual(results[probe]["result"][0], "second")
        accepted = [index for index in large if "result" in results[index]]
        self.assertEqual(len(accepted), 2)
        for index in accepted:
            self.assertEqual(len(results[index]["result"]), 6 * 1024 * 1024)
        denied, = set(large) - set(accepted)
        self.assert_error(results[denied], denied, "busy")
        pipe.start("invoke", call("probe"))
        self.assertTrue(pipe.read()["result"][2])
        self.normal_close(pipe)

    def test_full_callback_writer_leaves_space_for_terminal_replies(self):
        pipe = self.start(FIRST, SECOND)
        requests = [call("many", count=16, parallel=True, burst=True) for _ in range(5)]
        indexes = [pipe.start("invoke", request) for request in requests]
        probe = pipe.start("invoke", call("probe", SECOND, burst=True, release=True))
        rows = [pipe.read() for _ in range(66)]
        replies = {row["id"]: row["result"] for row in rows if "result" in row}
        self.assertEqual(replies[probe][0], "second")
        self.assertEqual(replies[indexes[-1]], ["busy"] * 16)
        tickets = [row for row in rows if row.get("method") == "call"]
        self.assertEqual(len(tickets), 64)
        for ticket in reversed(tickets):
            pipe.send(reply(ticket, ticket["params"]["input"]["value"]))
        results = {row["id"]: row["result"] for row in (pipe.read() for _ in range(4))}
        self.assertEqual(results, {index: list(range(16)) for index in indexes[:-1]})
        self.normal_close(pipe)

    def test_global_capacity_and_reentrant_input_cannot_duplicate_ids(self):
        pipe = self.start(FIRST)
        nested = call("reenter")
        pipe.start("invoke", nested)
        pipe.send(reply(self.callback(pipe, 1, nested, {"value": 3}), 7))
        self.assertEqual(pipe.read()["result"], [7, "busy"])
        groups = []
        for group in range(4):
            request = call("many", count=16, parallel=True)
            index = pipe.start("invoke", request)
            tickets = [self.callback(pipe, 2 + group * 16 + i, request, {"value": i}) for i in range(16)]
            groups.append((index, tickets))
        pipe.start("invoke", call("many", count=1, parallel=True))
        self.assertEqual(pipe.read()["result"], ["busy"])
        for index, tickets in reversed(groups):
            for i in reversed(range(16)):
                pipe.send(reply(tickets[i], i))
            self.assertEqual(pipe.read(), {"id": index, "jsonrpc": "2.0", "result": list(range(16))})
        self.normal_close(pipe)

    def test_eight_mebibyte_frame_includes_line_feed(self):
        pipe = self.start(FIRST)
        request = call("probe", value="")
        base = len(frame(pipe.serial + 1, "invoke", request))
        request["input"]["value"] = "x" * (8 * 1024 * 1024 - base)
        pipe.start("invoke", request)
        self.assertEqual(pipe.read()["result"], ["first", "query", True, ["demo.read"]])
        request["input"]["value"] += "x"
        pipe.start("invoke", request)
        self.assert_error(pipe.read(), None, "size_limit")
        self.assertEqual(pipe.finish(), (1, b"", b""))

    def test_unmount_and_eof_release_each_activation_once(self):
        pipe = self.start(FIRST, SECOND)
        a, b = call("cleanup"), call("cleanup", SECOND)
        index = pipe.start("invoke", a)
        remaining = pipe.start("invoke", b)
        self.callback(pipe, 1, a, {"value": 1})
        self.callback(pipe, 2, b, {"value": 1})
        closed = pipe.start("unmount", FIRST)
        results = {row["id"]: row for row in [pipe.read(), pipe.read()]}
        self.assert_error(results[index], index, "cancelled")
        self.assertEqual(results[closed]["result"]["status"], "disposed")
        status, output, stderr = pipe.finish()
        self.assertEqual((status, stderr), (0, b""))
        self.assert_error(json.loads(output), remaining, "cancelled")
        self.assertEqual((self.directory / "events").read_text().splitlines(),
                         ["aborted:true", "disposed:first", "aborted:true", "disposed:second"])

    def test_hung_handler_never_claims_cancellation_completed(self):
        pipe = self.start(FIRST)
        ignored = call("ignore")
        pipe.start("invoke", ignored)
        pipe.send(cancel(ignored))
        pipe.start("invoke", call("probe"))
        self.assertTrue(pipe.read()["result"][2])
        self.assertEqual(pipe.finish(), (1, b"", b""))

    def test_strict_handshake_and_read_only_envelopes(self):
        with Pipe(self.node, self.runtime, self.directory) as pipe:
            for changes in ({"features": []}, {"features": ["call"]}, {"protocol": 2}):
                index = pipe.start("hello", dict(self.hello(), **changes))
                self.assert_error(pipe.read(), index, "incompatible_runtime")
            pipe.start("hello", self.hello())
            self.assertEqual(pipe.read()["result"]["features"], FEATURES)
            self.mount(pipe, FIRST)
            for changes in [
                {"call_id": "wrong"}, {"phase": "apply"}, {"remaining_ms": 0}, {"remaining_ms": 90001},
                {"services": {"read": "1"}}, {"services": {"read": 2}}, {"services": [1]},
                {"node": "other"}, {"services": {f"read.{i}": 1 for i in range(257)}},
            ]:
                index = pipe.start("invoke", dict(call(), **changes))
                self.assert_error(pipe.read(), index, "invalid_params")
            same = call("probe")
            pipe.start("invoke", same)
            self.assertTrue(pipe.read()["result"][2])
            index = pipe.start("invoke", same)
            self.assert_error(pipe.read(), index, "invalid_params")
            self.normal_close(pipe)

    def test_only_callback_error_codes_cross_the_boundary(self):
        pipe = self.start(FIRST)
        errors = ["forbidden", "unavailable", "cancelled", "timeout", "busy", "size_limit", "callback_failed"]
        for i, code in enumerate(errors, 1):
            request = call("error")
            pipe.start("invoke", request)
            pipe.send(callback_error(self.callback(pipe, i, request, {"value": 2}), code))
            self.assertEqual(pipe.read()["result"], code)
        self.normal_close(pipe)

    def test_unknown_duplicate_malformed_and_wrong_direction_replies_disconnect(self):
        for change in ("unknown", "duplicate", "error", "hybrid", "direction", "version", "cancel"):
            with self.subTest(change=change):
                pipe = self.start(FIRST)
                request = call(value=3)
                pipe.start("invoke", request)
                ticket = self.callback(pipe, 1, request, {"value": 3})
                if change == "duplicate":
                    pipe.send(reply(ticket))
                    self.assertTrue(pipe.read()["result"])
                message = {
                    "duplicate": reply(ticket),
                    "unknown": dict(reply(ticket), id="cb:7"),
                    "error": callback_error(ticket, "synthetic-private"),
                    "hybrid": dict(reply(ticket), error={}),
                    "direction": dict(reply(ticket), id=1),
                    "version": dict(reply(ticket), jsonrpc="1.0"),
                    "cancel": dict(cancel(request), id=4),
                }[change]
                pipe.send(message)
                self.assert_error(pipe.read(), None, "invalid_request")
                self.assertEqual(pipe.finish(), (1, b"", b""))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(add_help=False)
    parser.add_argument("--node")
    parser.add_argument("--require-node", action="store_true")
    args, rest = parser.parse_known_args()
    assets.NODE = args.node
    assets.REQUIRE_NODE = args.require_node
    unittest.main(argv=[sys.argv[0], *rest])
