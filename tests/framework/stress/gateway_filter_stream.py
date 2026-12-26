"""Optional local SSE regression with the real host and three example filters.

Run python3 -B tests/framework/stress/gateway_filter_stream.py --bin /path/to/agentdrome
Add --check-limit with release executables to exercise the 4096-event boundary.
"""
from decimal import Decimal
from http.client import IncompleteRead
import json
from pathlib import Path
import sys
import time
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from gateway_filters import FilterCase, PAYLOAD, STAGES
from local_proxy import PRIVATE
from support import BIN


DELTAS = 260
BODY = b'{"stream":true,' + PAYLOAD[1:]
TERMINAL = (b'event: response.completed\r\ndata: {"type":"response.completed","response":'
            b'{"status":"completed","model":"demo","usage":{"input_tokens":12,"output_tokens":260}}}\r\n\r\n')
DONE = b"data: [DONE]\n\n"
COST = Decimal("0.000792")  # 12 input and 260 output at USD 1 and 3 per million.


def stream():
    blocks = []
    for index in range(DELTAS):
        delta = {"type": "response.output_text.delta", "sequence_number": index, "delta": PRIVATE.decode()}
        delimiter = b"\n\n" if index % 2 else b"\r\n\r\n"
        blocks.append(b"data: " + json.dumps(delta).encode() + delimiter)
    return blocks + [TERMINAL, DONE]


class GatewayFilterStream(FilterCase):
    check_limit = False

    def measure(self, label, blocks, filtered):
        self.server.reply = 200, "text/event-stream", b"".join(blocks), False
        key = self.lease()
        started = time.monotonic()
        conn, reply = self.request(key, body=BODY, live=True)
        with reply:
            self.assertEqual(reply.status, 200)
            self.assertIsNone(reply.headers.get("x-secret"))
            self.assertEqual(reply.read(len(blocks[0])), blocks[0])
            first = time.monotonic()
            for expected in blocks[1:]:
                self.assertEqual(reply.read(len(expected)), expected)
            self.assertEqual(reply.read(), b"")
        conn.close()
        elapsed = time.monotonic() - started
        request = json.loads(BODY)
        if filtered:
            request["store"] = False
            request["metadata"] = {"user_id": "preserve"}
        path, body, bearer, api, google, private = self.server.calls[-1]
        self.assertEqual((path, bearer, api, google, private), ("/team/v1/responses", True, False, False, None))
        self.assertEqual(json.loads(body), request)
        print(f"{label}: {len(blocks)} SSE blocks in {elapsed:.3f}s, "
              f"first block {first-started:.3f}s, {len(blocks)/elapsed:.1f} blocks/s", flush=True)

    def check_ledger(self, count):
        self.assertEqual(len(self.server.calls), count)
        rows = self.rows(count)
        self.assertEqual(len({r["id"] for r in rows}), count)
        recorded = json.dumps(rows)
        self.assertNotIn("private-tag", recorded)
        self.assertNotIn(self.server.key, recorded)
        for row in rows:
            self.assertEqual((row["input"], row["output"], row["success_count"]), (12, DELTAS, 1))
            self.assertTrue(row["metadata_v2"]["tokens_known"])
            self.assertEqual(Decimal(row["cost_usd"]), COST)
            self.assertEqual(sum(map(Decimal, row["quote_v2"]["components"].values())), COST)
        summary = self.host.invoke("telemetry.summary", {"channel": "gateway"})
        self.assertEqual(summary["requests"], count)
        self.assertEqual(Decimal(summary["cost_usd"]), count * COST)

    def exercise_limit(self):
        # Keep the terminal usage in the first forbidden block. The gateway
        # must meter it before applying the callback limit and closing the stream.
        allowed = b"".join(f": {index}\n\n".encode() for index in range(4096))
        self.server.reply = 200, "text/event-stream", allowed + TERMINAL, False
        key = self.lease()
        started = time.monotonic()
        with self.assertRaises(IncompleteRead) as interrupted:
            self.request(key, body=BODY)
        elapsed = time.monotonic() - started
        self.assertEqual(interrupted.exception.partial, allowed)
        latest = self.newest()
        self.assertEqual((latest["outcome"], latest["filter_failure"]), ("denied", "event"))
        self.check_ledger(5)
        print(f"4096 blocks allowed and 4097th metered but withheld in {elapsed:.3f}s", flush=True)

    def test_full_stream_and_denial_after_metered_terminal(self):
        provider = self.provider()
        self.host.invoke("pricing.save", {"model": "demo", "input": "1", "output": "3"}, apply=True)
        for stage, plugin in STAGES:
            self.install(stage, plugin)
        blocks = stream()
        size = BIN.with_name("agentdrome-filter-events").stat().st_size
        print(f"event executable {size:,} bytes, {len(blocks)} complete blocks", flush=True)
        self.enable(provider)
        self.measure("no filters", blocks, False)
        self.check_ledger(1)
        self.configure(provider, STAGES[:2])
        self.measure("request + privacy", blocks, True)
        self.check_ledger(2)
        selected = self.configure(provider, STAGES)
        self.measure("request + privacy + event", blocks, True)
        self.check_ledger(3)
        latest = self.newest()
        self.assertEqual(latest["filters"], selected)
        self.assertEqual(latest["outcome"], "success")

        # A later invalid event interrupts the stream. The provider already
        # completed the request, so its measured usage must survive exactly once.
        self.server.reply = 200, "text/event-stream", TERMINAL + b"data: invalid\n\n" + DONE, False
        with self.assertRaises(IncompleteRead) as interrupted:
            self.request(self.lease(), body=BODY)
        self.assertNotIn(b"invalid", interrupted.exception.partial)
        self.assertNotIn(DONE, interrupted.exception.partial)
        failure = self.newest()
        self.assertEqual((failure["outcome"], failure["filter_failure"]), ("denied", "event"))
        self.check_ledger(4)
        if self.check_limit:
            self.exercise_limit()


if __name__ == "__main__":
    if "--check-limit" in sys.argv:
        sys.argv.remove("--check-limit")
        GatewayFilterStream.check_limit = True
    unittest.main()
