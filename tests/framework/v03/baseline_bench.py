"""Linux CLI versus resident-host measurements on the same checked inputs."""
from contextlib import contextmanager
from decimal import Decimal
from http.client import HTTPConnection
import json
import math
from pathlib import Path
import re
import shutil
import subprocess
import time

from baseline_seed import CASES, SYNC, prepare, verify
from replacement import sessions
from support import Host, http


WRITE = "telemetry.sync"


def startup(host, repeats):
    """Time actual process start to atomic endpoint publication at 1 ms resolution."""
    host.env["AGENTDROME_SYNC_SECONDS"] = "0"
    marker = host.home / "endpoint.json"
    samples = []
    for _ in range(repeats):
        assert not marker.exists()
        start = time.perf_counter_ns()
        host.process = subprocess.Popen(
            [*host.command, "serve", "--port", "0"], cwd=host.root, env=host.env,
            stdout=subprocess.DEVNULL, stderr=subprocess.PIPE, encoding="utf-8")
        try:
            while not marker.is_file():
                if host.process.poll() is not None or time.perf_counter_ns() - start > 30_000_000_000:
                    raise AssertionError("Listener failed to publish its endpoint")
                time.sleep(0.001)
            samples.append(time.perf_counter_ns() - start)
            port = json.loads(marker.read_bytes())["port"]
            assert http(f"http://127.0.0.1:{port}", "/")[0] == 200
        finally:
            host.stop()
    return samples


@contextmanager
def resident(host):
    """Keep one connection open. Measure /invoke plus /confirm for a write."""
    host.env["AGENTDROME_SYNC_SECONDS"] = "0"
    try:
        host.start()
        connection = HTTPConnection("127.0.0.1", host.endpoint["port"], timeout=30)
        headers = {"Content-Type": "application/json", "Authorization": "Bearer " + host.endpoint["web"]}

        def send(method, payload):
            connection.request("POST", "/api/v1/" + method, json.dumps(payload), headers)
            with connection.getresponse() as response:
                if response.status != 200:
                    raise AssertionError(f"{method} returned HTTP {response.status}")
                return json.load(response)

        def call(capability, case):
            result = send("invoke", {"capability": capability, "app": case.get("app", ""),
                                     "input": case["input"]})
            if capability == WRITE:
                assert result["status"] == "preview"
                result = send("confirm", {"operation_id": result["operation_id"]})
            assert result["status"] == "ok"
            return result["result"]

        try:
            yield call
        finally:
            connection.close()
    finally:
        host.stop()


def times(host, invoke, repeats):
    samples = {}
    for capability, case in CASES.items():
        measurements = []
        for _ in range(repeats):
            start = time.perf_counter_ns()
            result = invoke(capability, case)
            measurements.append(time.perf_counter_ns() - start)
            verify(capability, result)
        samples[capability] = measurements

    measurements = []
    case = {"app": "codex", "input": SYNC}
    for count in range(3, 3 + repeats):
        sessions(host, count=count)
        start = time.perf_counter_ns()
        result = invoke(WRITE, case)
        measurements.append(time.perf_counter_ns() - start)
        assert result["usage"]["records"] == 1 and result["quota"]["status"] == "disabled"
    samples[WRITE] = measurements
    after = invoke("telemetry.summary", CASES["telemetry.summary"])
    assert after["requests"] == 3 + repeats and after["unknown_requests"] == 1
    assert after["input"] == 45 + 19 * repeats and after["output"] == 11 + 3 * repeats
    assert after["cache_read"] == 4 + repeats and after["cache_write"] == 3
    assert Decimal(after["cost_usd"]) == (2 + repeats) * Decimal("0.00002525")
    return samples


def process_counts(host):
    """Count successful execs by distinct PID, separately from latency sampling.

    One Python plugin process can exec both env and python. Counting log lines
    would inflate this number. Per-thread files without an exec are ignored.
    """
    trace = host.root / "trace"
    trace.mkdir(mode=0o700)
    tracer = shutil.which("strace")
    if not tracer:
        raise SystemExit("Install strace to count plugin process launches")
    host.command[:0] = [tracer, "-D", "-ff", "-qq", "-s", "0", "-e", "trace=execve,execveat",
                        "-o", str(trace / "exec"), "--"]

    def executed():
        return {path for path in trace.iterdir()
                if re.search(rb"^execve(?:at)?\(.*\)\s+= 0$", path.read_bytes(), re.MULTILINE)}

    with resident(host) as invoke:
        seen = executed()
        assert trace / f"exec.{host.process.pid}" in seen
        counts = {"startup": len(seen) - 1}
        for capability, case in [*CASES.items(), (WRITE, {"app": "codex", "input": SYNC})]:
            values = []
            for i in range(3):
                if capability == WRITE:
                    sessions(host, count=3 + i)
                result = invoke(capability, case)
                if capability == WRITE:
                    assert result["usage"]["records"] == 1
                else:
                    verify(capability, result)
                new = executed()
                values.append(len(new - seen))
                seen = new
            assert len(set(values)) == 1, (capability, values)
            counts[capability] = values[0]
        assert counts["example.double"] == 1
        return counts


def report(samples):
    values = sorted(samples)
    return {"n": len(values), **{
        f"p{pct}_ms": round(values[math.ceil(len(values) * pct / 100) - 1] / 1e6, 3)
        for pct in (50, 95)}}


def run(root, cold, warm):
    def ready(name):
        host = Host(root, name, "standalone")
        prepare(host)
        return host

    cold_host = ready("cold")

    def cli(capability, case):
        return cold_host.invoke(capability, case["input"], app=case.get("app"), apply=capability == WRITE)

    boot = startup(cold_host, cold)
    fresh = times(cold_host, cli, cold)
    hot_host = ready("warm")
    with resident(hot_host) as invoke:
        status = Path(f"/proc/{hot_host.process.pid}/status")

        def memory(key):
            return int(next(row.split()[1] for row in status.read_text().splitlines()
                            if row.startswith(key + ":")))

        idle = memory("VmRSS")
        for capability, case in CASES.items():
            verify(capability, invoke(capability, case))
        reused = times(hot_host, invoke, warm)
        peak = memory("VmHWM")
    return {
        "serve_startup": report(boot),
        "fresh_cli": {name: report(data) for name, data in fresh.items()},
        "resident_http": {name: report(data) for name, data in reused.items()},
        "host_memory_kib": {"startup_idle_rss": idle, "high_water_rss": peak},
        "extra_processes": process_counts(ready("traced")),
    }
