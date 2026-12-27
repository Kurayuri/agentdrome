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

    def test_source_filter_keeps_turn_totals_out_of_gateway_requests(self):
        rows = [dict(sample(1), app="grokbuild", source="grok_session"),
                dict(sample(2), app="grokbuild", source="other"),
                dict(sample(3), app="grokbuild", id="gateway:3", source="gateway")]
        for exe in (RUST, PYTHON):
            with self.subTest(exe=exe.name), TemporaryDirectory() as d:
                sink = Sink(exe, Path(d) / "sink")
                sink.invoke("ingest", {"records": rows})
                query = {"app": "grokbuild", "source": "grok_session"}
                summary = sink.invoke("summary", query)
                self.assertEqual((summary["requests"], summary["prompt_model_groups"]), (1, 1))
                self.assertEqual(sink.invoke("history", query)["records"][0]["id"], "1")
                self.assertEqual(sink.invoke("history", dict(query, channel="gateway"))["records"], [])
                self.assertNotIn("prompt_model_groups", sink.invoke("summary", {"source": "other"}))

    def test_priced_components_match_their_own_rates_and_counts(self):
        quote = {"catalog": "manual", "version": "2", "model": "example",
                 "tier_multiplier": "2", "provider_multiplier": "0.5",
                 "rates": {"input": "1.00", "output": "2", "cache_read": "0", "cache_write": None},
                 "components": {"input": "0.000008", "output": "0.000010",
                                "cache_read": "0", "cache_write": "0"}}
        valid = dict(sample(1), quote_v2=quote, cost_usd="0.000018")
        for exe in (RUST, PYTHON):
            with self.subTest(exe=exe.name), TemporaryDirectory() as d:
                sink = Sink(exe, Path(d) / "ledger")
                for change in ({"tier_multiplier": "1"},
                               {"rates": {**quote["rates"], "cache_read": None}},
                               {"rates": {**quote["rates"], "input": "200"}},
                               {"components": {**quote["components"], "input": "0.00001",
                                               "output": "0.000008"}}):
                    bad = dict(valid, quote_v2={**quote, **change})
                    sink.invoke("ingest", {"records": [bad]}, expect_error=True)
                self.assertEqual(sink.invoke("summary")["requests"], 0)
                self.assertEqual(sink.invoke("ingest", {"records": [valid]})["inserted"], 1)

    def test_concurrent_writes(self):
        with TemporaryDirectory() as d:
            sink = Sink(PYTHON, Path(d) / "shared")
            def send(index):
                result = sink.invoke("ingest", {"records": [sample(index)]})
                self.assertEqual(result["inserted"], 1)
            with ThreadPoolExecutor(max_workers=8) as pool:
                list(pool.map(send, range(24)))
            self.assertEqual(sink.invoke("summary")["requests"], 24)

    def test_native_counter_correction_requires_consistent_origin(self):
        meta = {"account_ref": "a", "provider_ref": "p", "provider_revision": "1",
                "config_revision": "old", "source_ref": "first", "instance": "default",
                "evidence": "selected"}
        for exe in (RUST, PYTHON):
            with self.subTest(exe=exe.name), TemporaryDirectory() as d:
                sink = Sink(exe, Path(d) / "ledger")
                changes = [{"provider": "other"}, {"source": "other"}]
                for field in meta:
                    changed = "verified" if field == "evidence" else "other"
                    changes.append({"metadata_v2": {**meta, field: changed}})
                initial = [dict(sample(i), revision=1, metadata_v2=meta) for i in range(len(changes))]
                stripped = dict(sample(99), revision=1, metadata_v2=meta)
                legacy = dict(sample(100), revision=1)
                sink.invoke("ingest", {"records": initial + [stripped, legacy]})
                original = sink.invoke("history")
                different = [dict(row, revision=2, input=11, **change) for row, change in zip(initial, changes)]
                different.append(dict(sample(99), revision=2, input=11))
                result = sink.invoke("ingest", {"records": different})
                self.assertEqual(result["conflicts"], len(different))
                self.assertEqual(result["conflict_indices"], list(range(len(different))))
                self.assertEqual(sink.invoke("history"), original)
                # Non-identity metadata can improve, including on a v1 record.
                updates = [dict(initial[0], revision=2, input=11, metadata_v2=dict(meta, response_tier="default")),
                           dict(legacy, revision=2, input=12, metadata_v2={"source_ref": "codex:default"})]
                self.assertEqual(sink.invoke("ingest", {"records": updates})["updated"], 2)
                self.assertEqual(sink.invoke("ingest", {"records": updates})["duplicates"], 2)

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
