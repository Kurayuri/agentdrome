"""Round-trip synthetic pages across actual Rust and Python plugin processes."""
from concurrent.futures import ThreadPoolExecutor
import json
import os
from pathlib import Path
import subprocess
from tempfile import TemporaryDirectory
import unittest

HERE = Path(__file__).resolve().parent
RUST = Path(os.getenv("TELEMETRY_BIN", HERE.parents[1] / "target/debug/agentdrome-telemetry"))
PYTHON = HERE / "plugin.py"


class Sink:
    def __init__(self, executable, home):
        self.executable = executable
        self.home = home
        home.mkdir()

    def invoke(self, op, data=None, node="n1", expect_error=False):
        phase = "apply" if op in {"ingest", "restore", "import"} else "query"
        call = {"node": node, "role": "hub", "app": "", "instance": "default",
                "capability": "telemetry." + op, "input": data or {}, "phase": phase}
        envelope = {"jsonrpc": "2.0", "id": 1, "method": "invoke", "params": call}
        process = subprocess.run(
            [self.executable], input=(json.dumps(envelope) + "\n").encode(), timeout=15,
            stdout=subprocess.PIPE, check=True, cwd=self.home,
            env={"PATH": os.environ["PATH"], "HOME": str(self.home),
                 "AGENTDROME_HOME": str(self.home), "AGENTDROME_HOST": str(self.executable),
                 "AGENTDROME_PLUGIN_DATA": str(self.home)})
        reply = json.loads(process.stdout)
        if expect_error:
            if "error" not in reply:
                raise AssertionError("expected rejection of altered page")
            return None
        if "error" in reply:
            raise AssertionError(reply["error"])
        return reply["result"]


def sample(n):
    return {"id": str(n), "app": "codex", "at": 120 + n, "input": 8, "cache_read": 3,
            "output": 5, "model": "example", "provider": "p", "source": "codex_session",
            "cost_kind": "estimate", "cost_usd": "0.000000000000000001"}


class RoundTrip(unittest.TestCase):
    def transfer(self, source, dest):
        cursor = None
        pages = 0
        while True:
            page = source.invoke("export", {"cursor": cursor, "limit": 2})
            dest.invoke("restore", {"page": dict(page, digest="0"*64)}, expect_error=True)
            ack = dest.invoke("restore", {"page": page})
            self.assertEqual(ack, dest.invoke("restore", {"page": page}))
            pages += 1
            cursor = page["next"]
            if cursor is None:
                self.assertTrue(ack["complete"])
                break
            self.assertFalse(ack["complete"])
        self.assertGreaterEqual(pages, 3)
        for method in ("summary", "history", "quota", "export"):
            self.assertEqual(source.invoke(method), dest.invoke(method), method)
        for method in ("summary", "history"):
            query = {"channel": "gateway"}
            self.assertEqual(source.invoke(method, query), dest.invoke(method, query), method)

    def test_concurrent_writes(self):
        with TemporaryDirectory() as d:
            sink = Sink(PYTHON, Path(d) / "shared")
            def send(index):
                result = sink.invoke("ingest", {"records": [sample(index)]})
                self.assertEqual(result["inserted"], 1)
            with ThreadPoolExecutor(max_workers=8) as pool:
                list(pool.map(send, range(24)))
            self.assertEqual(sink.invoke("summary")["requests"], 24)

    def test_both_ways(self):
        with TemporaryDirectory() as d:
            a = Sink(RUST, Path(d) / "rust")
            b = Sink(PYTHON, Path(d) / "alternate")
            data = {"records": [sample(i) for i in range(4)], "observations": [
                {"id": "q1", "at": 300, "provider": "q", "app": "agy", "status": "ok",
                 "metrics": [{"key": "wk", "label": "额度🐾", "percent": 1.2345678901234567,
                              "used": 1.2e-7, "remaining": 5.0, "unit": "次"}]}]}
            self.assertEqual(a.invoke("ingest", data)["inserted"], 5)
            observed = dict(sample(1), id="gateway:1", source="gateway",
                            tier="priority", tier_source="response", first_token_ms=0)
            self.assertEqual(a.invoke("ingest", {"records": [observed]})["inserted"], 1)
            self.assertEqual(a.invoke("summary")["requests"], 4)
            self.assertEqual(a.invoke("summary", {"channel": "gateway"})["requests"], 1)
            self.transfer(a, b)
            self.assertEqual(b.invoke("ingest", data)["duplicates"], 5)
            self.assertEqual(b.invoke("ingest", {"records": [observed]})["duplicates"], 1)
            self.assertEqual(b.invoke("ingest", {"records": [sample(6)]}, "n2")["inserted"], 1)
            self.transfer(b, a)
            self.assertEqual(a.invoke("summary")["estimated_usd"], "0.000000000000000005")
            history = a.invoke("history", {"channel": "gateway"})
            self.assertEqual(len(history["records"]), 1)
            self.assertEqual(history["records"][0]["tier"], "priority")


if __name__ == "__main__":
    unittest.main()
