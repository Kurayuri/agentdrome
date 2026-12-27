"""Exercise opt-in Cordis hint delivery against a real isolated Node worker."""
import argparse
import sys
import unittest
import uuid

import cordis_assets as assets
from cordis_bridge import BridgeHost, FIRST, ROOT, SECOND, reply
from cordis_pipe import FEATURES, Pipe, invoke_params


EVENTS = [*FEATURES, "events"]
READY = "service.ready"
LEDGER = "ledger.updated"
TOPICS = [READY, LEDGER]
SOURCE = """
import { appendFileSync } from 'node:fs'
let gate
export function apply(ctx) {
  const enabled = typeof ctx.ad.on === 'function'
  const seen = []
  let saved, stopped, blocked = 0, fail = false
  const record = message => appendFileSync('events', message + ' ')
  async function receive(hint) {
    if (!Object.isFrozen(hint) || Object.keys(hint).join() !== 'type') throw Error('unexpected content')
    seen.push(hint.type)
    record(hint.type)
    if (saved) {
      try { await saved.call({}) }
      catch { blocked++ }
    }
    if (gate) await gate.promise
    if (fail) throw Error('synthetic-private')
  }
  if (enabled) {
    ctx.ad.on('service.ready', receive)
    ctx.ad.on('service.ready', () => { seen.push('after') })
    stopped = ctx.ad.on('ledger.updated', receive)
  }
  ctx.effect(() => () => record('disposed'))
  ctx.ad.handle('inspect', async (op, call) => {
    if (op === 'pause') gate = Promise.withResolvers()
    if (op === 'resume') { gate.resolve(); gate = undefined }
    if (op === 'throw') fail = true
    if (op === 'stop') await stopped()
    if (op === 'hold') {
      saved = call.services['demo.read']
      await saved.call({})
      saved = undefined
    }
    return { enabled, seen, blocked }
  })
}
"""


def address(target=FIRST, revision=1):
    return dict(target, revision=str(revision), subscription=str(uuid.uuid4()))


def event(key, sequence=1, topic=READY):
    return dict(key, type=topic, sequence=str(sequence))


def inspect(target=FIRST, revision=1, op="state"):
    return invoke_params(target, "inspect", op, revision=str(revision))


class EventHost(BridgeHost):
    def setUp(self):
        super().setUp()
        self.entry.write_text(SOURCE)

    def request(self, pipe, method, params, error=None):
        index = pipe.start(method, params)
        response = pipe.read()
        self.assertEqual(response["id"], index)
        if error:
            self.assert_error(response, index, error)
        else:
            return response["result"]

    def channel(self, mode="service", features=EVENTS):
        pipe = self.channels.enter_context(Pipe(self.node, self.runtime, self.directory))
        hello = dict(self.hello(), mode=mode, features=features)
        self.assertEqual(self.request(pipe, "hello", hello)["features"], features)
        return pipe

    def ready(self, pipe, target=FIRST):
        params = dict(target, entry=str(self.entry), revision="1", capabilities=["inspect"],
                      inject={"inspect": []}, services=["demo.read"])
        self.assertEqual(self.request(pipe, "mount", params)["ready"], ["inspect"])

    def acknowledged(self, pipe, method, params, status):
        self.assertEqual(self.request(pipe, method, params), dict(params, plugin="demo", status=status))

    def subscribe(self, pipe, key, topics=TOPICS):
        self.acknowledged(pipe, "subscribe", dict(key, topics=topics), "subscribed")

    def test_service_only_versioned_event_opt_in(self):
        for mode, features in [("cli", FEATURES), ("service", FEATURES)]:
            pipe = self.channel(mode, features)
            self.ready(pipe)
            self.assertFalse(self.request(pipe, "invoke", inspect())["enabled"])
            self.request(pipe, "subscribe", dict(address(), topics=TOPICS), "invalid_state")
            self.normal_close(pipe)
        pipe = self.channels.enter_context(Pipe(self.node, self.runtime, self.directory))
        for features in [EVENTS, [*EVENTS, "more"]]:
            self.request(pipe, "hello", dict(self.hello(), mode="cli", features=features), "incompatible_runtime")
        self.request(pipe, "hello", dict(self.hello(), features=EVENTS))
        self.mount(pipe, FIRST, ("inspect",))
        self.assertFalse(self.request(pipe, "invoke", invoke_params(FIRST, "inspect", "state"))["enabled"])
        self.request(pipe, "subscribe", dict(address(), topics=TOPICS), "invalid_state")
        self.normal_close(pipe)

    def test_subscription_and_event_are_strict_deduplicated_and_payload_free(self):
        pipe = self.channel()
        self.ready(pipe)
        key = address()
        for topics in [[], [READY, READY], ["ledger.raw"], READY, [LEDGER, READY, LEDGER]]:
            self.request(pipe, "subscribe", dict(key, topics=topics), "invalid_params")
        self.request(pipe, "subscribe", dict(key, topics=TOPICS, subscription="bad"), "invalid_params")
        self.request(pipe, "subscribe", dict(key, topics=TOPICS, revision="2"), "stale_generation")
        self.subscribe(pipe, key, [LEDGER])
        self.subscribe(pipe, key, [LEDGER])
        for alternate in [key, address()]:
            self.request(pipe, "subscribe", dict(alternate, topics=TOPICS), "invalid_state")
        for invalid in [dict(event(key), payload="synthetic-private"), event(key, topic="other"),
                        event(key, 0), event(key, "01"), dict(event(key), sequence=4), event(key, 2**64)]:
            self.request(pipe, "event", invalid, "invalid_params")
        self.request(pipe, "event", event(key), "capability_mismatch")
        self.acknowledged(pipe, "event", event(key, 3, LEDGER), "handled")
        for n in [1, 3]:
            self.acknowledged(pipe, "event", event(key, n, LEDGER), "ignored")
        self.acknowledged(pipe, "event", event(key, 2**64 - 1, LEDGER), "handled")
        self.assertEqual(self.request(pipe, "invoke", inspect())["seen"], [LEDGER, LEDGER])
        self.normal_close(pipe)

    def test_hundred_restarts_reject_old_delivery_and_unsubscribe(self):
        pipe = self.channel()
        prior = address()
        for generation in range(1, 101):
            target = dict(FIRST, generation=str(generation))
            self.ready(pipe, target)
            key = address(target)
            self.subscribe(pipe, key)
            self.acknowledged(pipe, "unsubscribe", prior, "ignored")
            self.acknowledged(pipe, "event", event(prior), "ignored")
            self.acknowledged(pipe, "event", event(key, topic=LEDGER), "handled")
            self.acknowledged(pipe, "event", event(key, topic=LEDGER), "ignored")
            self.assertEqual(self.request(pipe, "invoke", inspect(target))["seen"], [LEDGER])
            self.acknowledged(pipe, "unmount", target, "disposed")
            self.acknowledged(pipe, "event", event(key, 2), "ignored")
            prior = key
        self.normal_close(pipe)
        self.assertEqual((self.directory / "events").read_text().split(), [LEDGER, "disposed"] * 100)

    def test_revoke_during_delivery_skips_remaining_listeners_and_drains(self):
        pipe = self.channel()
        self.ready(pipe)
        self.ready(pipe, SECOND)
        key, other = address(), address(SECOND)
        self.subscribe(pipe, key)
        self.subscribe(pipe, other)
        self.request(pipe, "invoke", inspect(op="pause"))
        running = pipe.start("event", event(key))
        self.assertEqual(self.request(pipe, "invoke", inspect())["seen"], [READY])
        closing = pipe.start("unsubscribe", key)
        self.acknowledged(pipe, "event", event(key, 2), "ignored")
        resume = pipe.start("invoke", inspect(SECOND, op="resume"))
        rows = {row["id"]: row["result"] for row in (pipe.read() for _ in range(3))}
        self.assertEqual(rows[running], dict(event(key), plugin="demo", status="ignored"))
        self.assertEqual(rows[closing], dict(key, plugin="demo", status="unsubscribed"))
        self.assertEqual(rows[resume]["seen"], [])
        self.assertEqual(self.request(pipe, "invoke", inspect())["seen"], [READY])
        self.acknowledged(pipe, "unsubscribe", key, "ignored")
        self.request(pipe, "subscribe", dict(key, topics=TOPICS), "invalid_state")
        self.request(pipe, "subscribe", dict(address(), topics=TOPICS), "invalid_state")
        self.acknowledged(pipe, "event", event(other), "handled")
        self.assertEqual(self.request(pipe, "invoke", inspect(SECOND))["seen"], [READY, "after"])
        self.normal_close(pipe)

    def test_reconcile_retires_old_topic_set_without_reviving_old_handles(self):
        pipe = self.channel()
        self.ready(pipe)
        old, new = address(), address(revision=2)
        self.subscribe(pipe, old)
        self.acknowledged(pipe, "event", event(old, 1), "handled")
        self.request(pipe, "reconcile", dict(FIRST, services=[], revision="2"))
        self.request(pipe, "subscribe", dict(old, topics=TOPICS), "stale_generation")
        self.request(pipe, "subscribe", dict(old, topics=TOPICS, revision="2"), "invalid_state")
        self.subscribe(pipe, new, [LEDGER])
        self.acknowledged(pipe, "unsubscribe", old, "ignored")
        self.acknowledged(pipe, "event", event(old, 2), "ignored")
        self.acknowledged(pipe, "event", event(dict(old, revision="2")), "ignored")
        self.request(pipe, "event", event(new, 1), "capability_mismatch")
        self.acknowledged(pipe, "event", event(new, 1, LEDGER), "handled")
        self.assertEqual(self.request(pipe, "invoke", inspect(revision=2))["seen"], [READY, "after", LEDGER])
        self.normal_close(pipe)

    def test_slow_listener_does_not_queue_or_replay_duplicate_notifications(self):
        pipe = self.channel()
        self.ready(pipe)
        key = address()
        self.subscribe(pipe, key)
        self.request(pipe, "invoke", inspect(op="pause"))
        running = pipe.start("event", event(key))
        for _ in range(1000):
            self.acknowledged(pipe, "event", event(key), "ignored")
        self.request(pipe, "event", event(key, 2), "busy")
        self.request(pipe, "event", event(key, 3, LEDGER), "busy")
        resume = pipe.start("invoke", inspect(op="resume"))
        rows = {row["id"]: row["result"] for row in [pipe.read(), pipe.read()]}
        self.assertEqual(rows[running]["status"], "handled")
        self.assertTrue(rows[resume]["enabled"])
        # The host coalesces newer hints into the latest sequence.
        self.acknowledged(pipe, "event", event(key, 1001, LEDGER), "handled")
        self.assertEqual(self.request(pipe, "invoke", inspect())["seen"], [READY, "after", LEDGER])
        self.normal_close(pipe)

    def test_global_limit_keeps_unmount_and_ordinary_invocations_available(self):
        pipe = self.channel()
        targets = [dict(FIRST, instance=f"node{i}") for i in range(9)]
        keys = [address(target) for target in targets]
        for target, key in zip(targets, keys):
            self.ready(pipe, target)
            self.subscribe(pipe, key)
        self.request(pipe, "invoke", inspect(targets[0], op="pause"))
        running = [pipe.start("event", event(key)) for key in keys[:-1]]
        self.request(pipe, "event", event(keys[-1]), "busy")
        close = pipe.start("unmount", targets[0])
        self.acknowledged(pipe, "event", event(keys[0], 2), "ignored")
        resume = pipe.start("invoke", inspect(targets[-1], op="resume"))
        rows = {row["id"]: row["result"] for row in (pipe.read() for _ in range(10))}
        self.assertEqual(rows[resume]["seen"], [])
        self.assertEqual(rows[close]["status"], "disposed")
        self.assertEqual(rows[running[0]]["status"], "ignored")
        for index in running[1:]:
            self.assertEqual(rows[index]["status"], "handled")
        self.acknowledged(pipe, "event", event(keys[-1], 2), "handled")
        self.normal_close(pipe)

    def test_listener_cannot_borrow_live_invoke_and_errors_never_escape(self):
        pipe = self.channel()
        self.ready(pipe)
        key = address()
        self.subscribe(pipe, key)
        request = dict(inspect(op="hold"), services={"demo.read": 1})
        pending = pipe.start("invoke", request)
        callback = self.callback(pipe, 1, request, {})
        self.acknowledged(pipe, "event", event(key), "handled")
        pipe.send(reply(callback))
        answer = pipe.read()
        self.assertEqual(answer["id"], pending)
        self.assertEqual(answer["result"]["blocked"], 1)
        self.request(pipe, "invoke", inspect(op="throw"))
        self.request(pipe, "event", event(key, 2), "invoke_failed")
        self.acknowledged(pipe, "event", event(key, 2), "ignored")
        self.acknowledged(pipe, "unsubscribe", key, "unsubscribed")
        self.normal_close(pipe)

    def test_effect_disposal_and_real_sdk_event_without_call_authority(self):
        self.entry.write_text((ROOT / "packages/cordis-sdk/index.mjs").read_text() + """
export const apply = definePlugin({
  id: 'demo', protocol: 1, requires: ['demo.read'], capabilities: [{id: 'inspect', effect: 'read'}]
}, ctx => {
  const seen = []
  if (!ctx.ad.events) throw Error('missing opt-in')
  const stop = ctx.ad.on('ledger.updated', async hint => {
    if (!Object.isFrozen(hint) || Object.keys(hint).length !== 1) throw Error('unexpected content')
    seen.push(hint.type)
    try { await ctx.ad.call('demo.read', {}) }
    catch (error) { seen.push(error.code) }
  })
  ctx.ad.handle('inspect', async op => {
    if (op === 'stop') await stop()
    return seen
  })
})
""")
        pipe = self.channel()
        self.ready(pipe)
        key = address()
        self.subscribe(pipe, key)
        self.acknowledged(pipe, "event", event(key, 1, LEDGER), "handled")
        prior = self.request(pipe, "invoke", inspect(op="stop"))
        self.assertEqual(prior, [LEDGER, "inactive_call"])
        self.acknowledged(pipe, "event", event(key, 2, LEDGER), "handled")
        self.assertEqual(self.request(pipe, "invoke", inspect()), prior)
        self.acknowledged(pipe, "unmount", FIRST, "disposed")
        self.normal_close(pipe)

    def test_eof_bounds_a_hung_listener_without_a_false_disposal_receipt(self):
        pipe = self.channel()
        self.ready(pipe)
        key = address()
        self.subscribe(pipe, key)
        self.request(pipe, "invoke", inspect(op="pause"))
        pipe.start("event", event(key))
        self.assertEqual(self.request(pipe, "invoke", inspect())["seen"], [READY])
        pipe.start("unsubscribe", key)
        self.assertEqual(pipe.finish(), (1, b"", b""))


if __name__ == "__main__":
    parser = argparse.ArgumentParser(add_help=False)
    parser.add_argument("--node")
    parser.add_argument("--require-node", action="store_true")
    args, rest = parser.parse_known_args()
    assets.NODE = args.node
    assets.REQUIRE_NODE = args.require_node
    unittest.main(argv=[sys.argv[0], *rest])
