"""Six independent v1 processes race to open one previously absent ledger."""

from concurrent.futures import ThreadPoolExecutor
from contextlib import closing, contextmanager
from decimal import Decimal
import json
from pathlib import Path
import sqlite3
import subprocess
import tempfile
from threading import Barrier
import time
import unittest

from support import BIN


LANES = 6
FIELDS = ("input", "output", "cache_read", "cache_write")


def sample(index):
    if index % 2:
        return {"observations": [{
            "id": f"quota:{index}", "at": 40 + index, "app": "agy",
            "provider": "offline", "status": "ok",
            "metrics": [{"key": "week", "label": "Weekly", "percent": 12.5 + index}],
        }]}
    return {"records": [{
        "id": f"usage:{index}", "at": 20 + index, "app": "codex", "provider": "offline",
        "model": "sample", "source": "codex_session", "input": 80 + index,
        "output": 5 + index, "cache_read": 20 + index, "cache_write": 7 + index,
        "cost_kind": "estimate", "cost_usd": "0.000000000000000001",
    }]}


def invoke(directory, operation, batch=None, gate=None):
    writing = operation == "ingest"
    app = next(iter(batch.values()))[0]["app"] if writing else ""
    params = {"node": "source", "local_node": "fixture", "role": "hub",
              "app": app, "instance": "default", "capability": "telemetry." + operation,
              "phase": "apply" if writing else "query", "input": batch or {}}
    request = json.dumps({"jsonrpc": "2.0", "id": 1, "method": "invoke", "params": params}) + "\n"
    env = {"PATH": "/usr/bin:/bin", "LANG": "C.UTF-8", "HOME": str(directory),
           "TMPDIR": str(directory), "AGENTDROME_HOME": str(directory),
           "AGENTDROME_HOST": str(BIN), "AGENTDROME_PLUGIN_DATA": str(directory)}
    with subprocess.Popen([BIN.with_name("agentdrome-telemetry")], stdin=subprocess.PIPE,
                          stdout=subprocess.PIPE, stderr=subprocess.PIPE,
                          cwd=directory, env=env, text=True) as process:
        try:
            if gate is not None:
                # Already spawned, with no request written until all six
                # writers are present. Each process opens its own connection.
                gate.wait(timeout=15)
            raw, errors = process.communicate(request, timeout=20)
        except BaseException:
            process.kill()
            process.communicate()
            raise
    if process.returncode or errors or raw.count("\n") != 1:
        raise AssertionError(f"{operation} process failed ({process.returncode}) {errors[:200]}")
    reply = json.loads(raw)
    if (reply.get("jsonrpc") != "2.0" or reply.get("id") != 1
            or "error" in reply or "result" not in reply):
        raise AssertionError(f"{operation} invalid reply {reply.get('error')}")
    return reply["result"]


def race(pool, directory, batches):
    gate = Barrier(LANES)
    tasks = [pool.submit(invoke, directory, "ingest", batch, gate) for batch in batches]
    return [task.result(timeout=40) for task in tasks]


@contextmanager
def fresh_ledger(number):
    # A lock error must report its round and stop the run immediately.
    try:
        with tempfile.TemporaryDirectory() as tmp:
            yield Path(tmp).resolve()
    except Exception as exc:
        raise AssertionError(f"Fresh ledger round {number} failed") from exc


class ConcurrentLedger(unittest.TestCase):
    rounds = 100

    def verify(self, directory, batches):
        usage = [item["records"][0] for item in batches if "records" in item]
        quota = [item["observations"][0] for item in batches if "observations" in item]
        totals = invoke(directory, "summary")
        self.assertEqual(totals["requests"], len(usage))
        self.assertEqual((totals["unknown_requests"], totals["unknown_token_requests"]), (0, 0))
        self.assertEqual(Decimal(totals["cost_usd"]), sum(Decimal(row["cost_usd"]) for row in usage))
        for key in FIELDS:
            self.assertEqual(totals[key], sum(row[key] for row in usage))
        records = invoke(directory, "history")
        samples = invoke(directory, "quota")
        self.assertFalse(records["has_more"] or samples["has_more"])
        self.assertEqual(records["snapshot"], samples["snapshot"])
        for expected, rows in [(usage, records["records"]), (quota, samples["observations"])]:
            self.assertCountEqual([r["id"] for r in expected], [r["id"] for r in rows])
            for row in rows:
                self.assertEqual(row["node"], "source")
                original = next(r for r in expected if r["id"] == row["id"])
                if "metrics" in original:
                    self.assertEqual(row["metrics"][0]["percent"], original["metrics"][0]["percent"])
                else:
                    self.assertEqual(row["revision"], 0)
                    self.assertEqual({k: row[k] for k in FIELDS}, {k: original[k] for k in FIELDS})
        return totals, records, samples

    def test_fresh_then_replayed_then_competing_duplicate(self):
        batches = [sample(i) for i in range(LANES)]
        inserted = {"inserted": 1, "updated": 0, "conflicts": 0, "duplicates": 0}
        duplicate = dict(inserted, inserted=0, duplicates=1)
        start = time.monotonic()
        with ThreadPoolExecutor(max_workers=LANES) as pool:
            for index in range(self.rounds):
                with fresh_ledger(index + 1) as directory:
                    db = directory / "ledger.db"
                    self.assertFalse(db.exists())
                    self.assertEqual(race(pool, directory, batches), [inserted] * LANES)
                    initial = self.verify(directory, batches)
                    self.assertEqual(race(pool, directory, batches), [duplicate] * LANES)
                    self.assertEqual(self.verify(directory, batches), initial)
                    # All six now deliver one identical, previously unseen item.
                    fresh = sample(LANES + (index % 2))
                    self.assertCountEqual(race(pool, directory, [fresh] * LANES),
                                          [inserted] + [duplicate] * (LANES - 1))
                    self.verify(directory, [*batches, fresh])
                    with closing(sqlite3.connect(db.as_uri() + "?mode=ro", uri=True)) as conn:
                        self.assertEqual(conn.execute("PRAGMA quick_check").fetchall(), [("ok",)])
                if (index + 1) % 20 == 0 or index + 1 == self.rounds:
                    print(f"{index + 1}/{self.rounds} clean ledgers, "
                          f"{(index + 1) * 3 * LANES} write attempts and {(index + 1) * 9} reads, "
                          f"{time.monotonic() - start:.2f}s", flush=True)
