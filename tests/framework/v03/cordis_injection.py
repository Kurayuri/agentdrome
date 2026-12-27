"""Capability-level Cordis injection, revocation and readiness on the real pipe."""
import argparse
import json
import sys
import unittest

import cordis_assets as assets
from cordis_bridge import BridgeHost, FIRST, ROOT, SECOND, reply
from cordis_pipe import frame, invoke_params


SUMMARY = "telemetry.summary"
DETAIL = "example.detail"
BRIEF = {"brief.show": [SUMMARY], "brief.help": []}
# Register in reverse order and observe the fiber's abort event. Polling
# signal.aborted after the original signal is collected is unreliable on Node.
SOURCE = """
import { appendFileSync } from 'node:fs'
appendFileSync('events', 'import ')
const gate = Promise.withResolvers()
export function apply(ctx) {
  const record = text => appendFileSync('events', text + ' ')
  record('mount')
  ctx.effect(() => () => record('dispose'))
  const previous = new Map()
  for (const id of ctx.ad.capabilities.toReversed()) {
    const inject = { show: ['telemetry.summary'], both: ['telemetry.summary', 'example.detail'] }[id] ?? []
    ctx.ad.handle(id, async (input, call) => {
      const before = previous.get(id)
      const state = { aborted: false }
      call.signal.addEventListener('abort', () => { state.aborted = true }, { once: true })
      previous.set(id, state)
      if (input.block) {
        await new Promise(resolve => call.signal.addEventListener('abort', resolve, { once: true }))
        await gate.promise
      }
      if (input.release) gate.resolve()
      if (input.wait) {
        try {
          await call.services[input.wait].call({})
        } finally {
          if (call.signal.aborted) record('aborted-' + id)
        }
      }
      if (input.later) {
        try { await call.services[input.later].call({}) }
        catch { return 'revoked' }
        return 'unexpected'
      }
      return before ? before.aborted : null
    }, { inject })
  }
}
"""


def invoke(target, revision, capability, services=(), **data):
    return invoke_params(target, capability, data, revision=str(revision), services=dict.fromkeys(services, 1))


class Injection(BridgeHost):
    def setUp(self):
        super().setUp()
        self.entry.write_text(SOURCE)
        self.events = self.directory / "events"

    def exchange(self, pipe, method, params, error=None):
        index = pipe.start(method, params)
        response = pipe.read()
        self.assertEqual(response["id"], index)
        if error:
            self.assert_error(response, index, error)
        else:
            return response["result"]

    def plan(self, inject, services=(), target=FIRST):
        return dict(target, entry=str(self.entry), capabilities=list(inject),
                    inject=inject, services=services, revision="1")

    def register(self, pipe, inject, services=(), target=FIRST, plugin="demo"):
        plan = self.plan(inject, services, target)
        expected = [name for name, deps in inject.items() if set(deps) <= set(services)]
        self.assertEqual(self.exchange(pipe, "mount", plan), dict(
            target, plugin=plugin, sha256=self.hello(plugin)["sha256"], status="ready",
            revision="1", capabilities=list(inject), ready=expected))

    def change(self, pipe, revision, services, ready, target=FIRST, plugin="demo"):
        params = dict(target, revision=str(revision), services=services)
        self.assertEqual(self.exchange(pipe, "reconcile", params), dict(
            target, plugin=plugin, status="ready", revision=str(revision), ready=ready))

    def test_sdk_waits_for_summary_and_keeps_help_and_other_instance_ready(self):
        self.entry.write_bytes((ROOT / "examples/cordis-minimal/plugin/plugin.mjs").read_bytes())
        plugin = "example-brief"
        pipe = self.start(plugin=plugin)
        self.register(pipe, BRIEF, plugin=plugin)
        self.register(pipe, BRIEF, [SUMMARY], SECOND, plugin)
        self.exchange(pipe, "invoke", invoke(FIRST, 1, "brief.show", [SUMMARY]), "capability_mismatch")
        self.change(pipe, 2, [SUMMARY], list(BRIEF), plugin=plugin)
        self.exchange(pipe, "invoke", invoke(FIRST, 2, "brief.show"), "capability_mismatch")
        self.exchange(pipe, "invoke", invoke(FIRST, 2, "brief.help", [DETAIL]), "capability_mismatch")
        for i, (target, revision) in enumerate([(FIRST, 2), (SECOND, 1)], 1):
            request = invoke(target, revision, "brief.show", [SUMMARY])
            index = pipe.start("invoke", request)
            ticket = self.callback(pipe, i, request, {}, SUMMARY)
            pipe.send(reply(ticket, {"requests": i, "hidden": "synthetic-private"}))
            self.assertEqual(pipe.read(), {"jsonrpc": "2.0", "id": index, "result": {"requests": i}})
            if target == FIRST:
                self.change(pipe, 3, [], ["brief.help"], plugin=plugin)
                result = self.exchange(pipe, "invoke", invoke(FIRST, 3, "brief.help"))
                self.assertIn(SUMMARY, result["message"])
        self.normal_close(pipe)

    def test_fiber_lifetime_tracks_only_its_dependencies_and_cleanup_is_once(self):
        pipe = self.start()
        declarations = {"show": [SUMMARY], "help": [], "both": [SUMMARY, DETAIL]}
        self.register(pipe, declarations, [SUMMARY, DETAIL])

        def previous(revision, action):
            return self.exchange(pipe, "invoke", invoke(FIRST, revision, action, declarations[action]))

        for action in declarations:
            self.assertIsNone(previous(1, action))
        self.change(pipe, 2, [SUMMARY], ["show", "help"])
        self.change(pipe, 3, [DETAIL, SUMMARY], list(declarations))
        self.assertIs(previous(3, "both"), True)
        self.assertIs(previous(3, "show"), False)
        self.assertIs(previous(3, "help"), False)
        for revision in range(4, 104, 2):
            self.change(pipe, revision, [], ["help"])
            self.change(pipe, revision + 1, [SUMMARY, DETAIL], list(declarations))
            self.assertIs(previous(revision + 1, "show"), True, revision)
            self.assertIs(previous(revision + 1, "help"), False)
        self.exchange(pipe, "unmount", FIRST)
        self.normal_close(pipe)
        self.assertEqual(self.events.read_text().split(), ["import", "mount", "dispose"])

    def test_common_dependency_gates_group_without_restarting_the_module(self):
        pipe = self.start()
        declarations = {"both": [SUMMARY, DETAIL], "show": [SUMMARY]}
        self.register(pipe, declarations, [DETAIL])
        self.change(pipe, 2, [SUMMARY], ["show"])
        self.change(pipe, 3, [SUMMARY, DETAIL], list(declarations))
        self.change(pipe, 4, [DETAIL], [])
        self.exchange(pipe, "invoke", invoke(FIRST, 4, "show"), "capability_mismatch")
        self.change(pipe, 5, [SUMMARY, DETAIL], list(declarations))
        self.assertIsNone(self.exchange(pipe, "invoke", invoke(FIRST, 5, "show", [SUMMARY])))
        self.normal_close(pipe)
        self.assertEqual(self.events.read_text().split(), ["import", "mount", "dispose"])

    def test_revoke_cancels_only_consumers_and_invalidates_saved_optional_grants(self):
        pipe = self.start()
        declarations = {"show": [SUMMARY], "help": []}
        self.register(pipe, declarations, [SUMMARY, DETAIL])
        active = invoke(FIRST, 1, "show", [SUMMARY], wait=SUMMARY)
        waiting = pipe.start("invoke", active)
        stale = self.callback(pipe, 1, active, {}, SUMMARY)
        # The other request is using DETAIL and has not yet touched SUMMARY.
        other = invoke(FIRST, 1, "help", [DETAIL, SUMMARY], wait=DETAIL, later=SUMMARY)
        keep = pipe.start("invoke", other)
        detail = self.callback(pipe, 2, other, {}, DETAIL)
        change = pipe.start("reconcile", dict(FIRST, revision="2", services=[DETAIL]))
        messages = {row["id"]: row for row in [pipe.read(), pipe.read()]}
        self.assert_error(messages[waiting], waiting, "cancelled")
        self.assertEqual(messages[change]["result"]["ready"], ["help"])
        self.change(pipe, 3, [SUMMARY, DETAIL], list(declarations))
        pipe.send(reply(stale, "synthetic-private"))
        pipe.send(reply(detail, True))
        self.assertEqual(pipe.read(), {"jsonrpc": "2.0", "id": keep, "result": "revoked"})
        # Actually using an optional proxy makes the call a consumer too.
        optional = invoke(FIRST, 3, "help", [SUMMARY], wait=SUMMARY)
        used = pipe.start("invoke", optional)
        self.callback(pipe, 3, optional, {}, SUMMARY)
        change = pipe.start("reconcile", dict(FIRST, revision="4", services=[]))
        messages = {row["id"]: row for row in [pipe.read(), pipe.read()]}
        self.assert_error(messages[used], used, "cancelled")
        self.assertEqual(messages[change]["result"]["ready"], ["help"])
        self.normal_close(pipe)
        self.assertEqual(self.events.read_text().split(),
                         ["import", "mount", "aborted-show", "aborted-help", "dispose"])

    def test_revision_is_independent_monotone_and_required_for_only_new_scopes(self):
        pipe = self.start()
        self.register(pipe, {"help": []})
        self.mount(pipe, SECOND, ("help",))
        old = invoke_params(SECOND, "help", {})
        self.assertIsNone(self.exchange(pipe, "invoke", old))
        self.exchange(pipe, "reconcile", dict(SECOND, revision="2", services=[]), "invalid_state")
        self.exchange(pipe, "invoke", invoke_params(FIRST, "help", {}), "stale_generation")
        self.exchange(pipe, "invoke", invoke(SECOND, 1, "help"), "stale_generation")
        for bad in ["01", "-1", "18446744073709551616", 2]:
            self.exchange(pipe, "reconcile", dict(FIRST, revision=bad, services=[]), "invalid_params")
        self.exchange(pipe, "reconcile", dict(FIRST, revision="2", services=[SUMMARY] * 2), "capability_mismatch")
        self.exchange(pipe, "reconcile", dict(FIRST, revision="2", generation="9", services=[]), "stale_generation")
        self.assertIsNone(self.exchange(pipe, "invoke", invoke(FIRST, 1, "help")))
        self.change(pipe, 2, [], ["help"])
        self.change(pipe, 18446744073709551615, [], ["help"])
        for revision in ["1", "2", "18446744073709551615"]:
            self.exchange(pipe, "reconcile", dict(FIRST, revision=revision, services=[]), "stale_generation")
        self.exchange(pipe, "invoke", invoke(FIRST, 2, "help"), "stale_generation")
        self.exchange(pipe, "unmount", FIRST)
        self.exchange(pipe, "mount", self.plan({"help": []}), "stale_generation")
        self.register(pipe, {"help": []}, target=dict(FIRST, generation="8"))
        self.normal_close(pipe)

    def test_reconciliation_waits_for_cleanup_without_blocking_another_scope(self):
        pipe = self.start()
        self.register(pipe, {"show": [SUMMARY], "help": []}, [SUMMARY])
        self.register(pipe, {"help": []}, target=SECOND)
        blocked = pipe.start("invoke", invoke(FIRST, 1, "show", [SUMMARY], block=True))
        change = pipe.start("reconcile", dict(FIRST, revision="2", services=[]))
        self.exchange(pipe, "invoke", invoke(FIRST, 1, "help"), "busy")
        self.exchange(pipe, "reconcile", dict(FIRST, revision="3", services=[]), "busy")
        release = pipe.start("invoke", invoke(SECOND, 1, "help", release=True))
        responses = {row["id"]: row for row in (pipe.read() for _ in range(3))}
        self.assert_error(responses[blocked], blocked, "cancelled")
        self.assertIsNone(responses[release]["result"])
        self.assertEqual(responses[change]["result"]["ready"], ["help"])
        self.assertIsNone(self.exchange(pipe, "invoke", invoke(FIRST, 2, "help")))
        self.normal_close(pipe)

    def test_strict_declarations_and_invalid_service_lists_do_not_admit_a_scope(self):
        pipe = self.start()
        declarations = {"both": [SUMMARY, DETAIL], "help": []}
        plan = self.plan(declarations)
        for key in ("inject", "revision", "services"):
            malformed = plan.copy()
            del malformed[key]
            self.exchange(pipe, "mount", malformed, "invalid_params")
        for invalid in ({"inject": {}}, {"inject": {**declarations, "more": []}},
                        {"inject": {**declarations, "both": [SUMMARY, SUMMARY]}},
                        {"services": [SUMMARY] * 2}, {"services": ["bad id"]},
                        {"services": ["plugin.enable"]},
                        {"inject": {**declarations, "both": ["plugin.enable"]}},
                        {"services": [str(i) for i in range(257)]}):
            self.exchange(pipe, "mount", {**plan, **invalid}, "capability_mismatch")
        self.assertFalse(self.events.exists(), "Malformed host plan executed the plugin")
        for incorrect in [[], [SUMMARY], [DETAIL, SUMMARY], [SUMMARY, DETAIL, "extra"]]:
            mismatch = self.plan({**declarations, "both": incorrect})
            self.exchange(pipe, "mount", mismatch, "capability_mismatch")
        self.register(pipe, declarations)
        self.normal_close(pipe)

    def test_lifecycle_byte_limit_includes_lf_before_effects_and_allows_full_receipt(self):
        pipe = self.start()
        plan = self.plan({str(i).zfill(96): [] for i in range(256)})
        for size in [65537, 65536]:
            pipe.serial += 1
            raw = frame(pipe.serial, "mount", plan)
            padded = raw[:-1].ljust(size - 1) + b"\n"
            self.assertEqual(len(padded), size)
            pipe.process.stdin.write(padded)
            pipe.process.stdin.flush()
            result = pipe.read()
            if size == 65537:
                self.assert_error(result, pipe.serial, "size_limit")
                self.assertFalse(self.events.exists())
            else:
                self.assertEqual(result["result"]["ready"], plan["capabilities"])
                self.assertEqual(result["result"]["capabilities"], plan["capabilities"])
                self.assertLess(len(json.dumps(result)), 65536)
        self.normal_close(pipe)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(add_help=False)
    parser.add_argument("--node")
    parser.add_argument("--require-node", action="store_true")
    args, rest = parser.parse_known_args()
    assets.NODE = args.node
    assets.REQUIRE_NODE = args.require_node
    unittest.main(argv=[sys.argv[0], *rest])
