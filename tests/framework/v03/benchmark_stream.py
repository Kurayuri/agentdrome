"""Measure the real, unmodified ProcessV1 event filter and verify every synthetic charge."""
from contextlib import contextmanager
from hashlib import sha256
import json
import subprocess
import time

from benchmark_calls import latency
from benchmark_inputs import digest
from benchmark_linux import memory, trace
from gateway_filter_stream import BODY, GatewayFilterStream, STAGES, stream
from support import until


BLOCKS = stream()
REPLY = b"".join(BLOCKS)


@contextmanager
def boot(host):
    """R01's 1 ms endpoint polling, keeping the service alive for its first stream."""
    endpoint = host.home / "endpoint.json"
    assert not endpoint.exists() and host.process is None
    start = time.perf_counter_ns()
    host.process = subprocess.Popen(
        [*host.command, "serve", "--port", "0"], cwd=host.root, env=host.env,
        stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, encoding="utf-8")
    try:
        while not endpoint.is_file():
            if host.process.poll() is not None or time.perf_counter_ns() - start > 30_000_000_000:
                raise AssertionError("Listener failed to publish its endpoint")
            time.sleep(.001)
        elapsed = time.perf_counter_ns() - start
        host.endpoint = json.loads(endpoint.read_bytes())
        host.base = "http://127.0.0.1:" + str(host.endpoint["port"])
        yield start, elapsed
    finally:
        host.stop()


class EventStream(GatewayFilterStream):
    def configure_event(self, host, program):
        self.host = host
        self.server = self.upstream()
        self.server.reply = 200, "text/event-stream", REPLY, False
        provider = self.provider()
        host.invoke("pricing.save", {"model": "demo", "input": "1", "output": "3"}, apply=True)
        self.install(*STAGES[2], program=program)
        self.configure(provider, STAGES[2:])

    def rows(self, count):
        # The ordinary stress case fits in one page. T01 needs at least 120 entries.
        def complete():
            records = []
            while True:
                page = self.host.invoke("telemetry.history",
                                        {"channel": "gateway", "limit": 100, "offset": len(records)})
                records.extend(page["records"])
                if not page["has_more"]:
                    return records if len(records) >= count else None
                assert page["records"]
        return until(complete, "metered SSE requests", seconds=10)

    def timed(self, key):
        start = time.perf_counter_ns()
        conn, response = self.request(key, body=BODY, live=True)
        try:
            with response:
                first = response.read(len(BLOCKS[0]))
                first_at = time.perf_counter_ns()
                rest = response.read()
                finished = time.perf_counter_ns()
                assert response.status == 200 and response.headers.get("x-secret") is None
                assert first == BLOCKS[0] and first + rest == REPLY
        finally:
            conn.close()
        assert self.server.calls[-1] == ("/team/v1/responses", BODY, True, False, False, None)
        return start, first_at - start, finished - start


def measure_stream(host, build, cold, warm):
    case = EventStream()
    try:
        program = build.binary.with_name("agentdrome-filter-events")
        event = b"/installed/" + digest(program).encode()
        case.configure_event(host, program)
        startup, first, total, from_spawn = [], [], [], []
        for _ in range(cold):
            with boot(host) as (start, ready):
                sent, initial, elapsed = case.timed(case.lease())
                startup.append(ready)
                first.append(initial)
                total.append(elapsed)
                from_spawn.append(sent - start + elapsed)
        with boot(host):
            # A lease belongs to a client session. The warm benchmark is one
            # client making many independent requests to the same active route.
            key = case.lease()
            case.timed(key)
            hot = [case.timed(key) for _ in range(warm)]
            usage = memory(host, lambda: case.timed(key))
        with trace(host, event) as launches, boot(host):
            time.sleep(.05)
            startup_count = launches(service=True).total - 1
            key = case.lease()
            lease = launches().total
            measured, filters = [], []
            for _ in range(3):
                case.timed(key)
                # Leave time for the final ledger write before the next stream.
                time.sleep(.05)
                total_count, event_count = launches()
                measured.append(total_count)
                filters.append(event_count)
        assert filters == [len(BLOCKS)] * 3, ("Unexpected event child count", filters)
        case.check_ledger(cold + 1 + warm + 3 + len(measured))
        return dict(
            backend="process_v1", capability="gateway.filter.event", blocks=len(BLOCKS),
            body_sha256=sha256(BODY).hexdigest(), reply_sha256=sha256(REPLY).hexdigest(),
            serve_startup=latency(startup), cold_first_block=latency(first), cold_complete=latency(total),
            cold_spawn_to_complete=latency(from_spawn), warm_first_block=latency([x[1] for x in hot]),
            warm_complete=latency([x[2] for x in hot]), memory=usage,
            extra_processes=dict(startup=startup_count, lease=lease, stream=measured, filter=filters),
            metered_requests=len(case.server.calls))
    finally:
        host.stop()
        case.doCleanups()
