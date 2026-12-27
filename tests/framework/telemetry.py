#!/usr/bin/env python3
"""Exercise the CLI and both ledgers with temporary homes and a loopback-only host."""
from concurrent.futures import ThreadPoolExecutor
import json
import os
from pathlib import Path
import sqlite3
import subprocess
import tempfile
import unittest

from support import BIN as BINARY, EXAMPLES, ROOT, Host, until


def alternate_fixture(directory, name, behavior):
    """Patch just one callback of the example plugin for the current test."""
    script = directory / (name + ".py")
    example = EXAMPLES / "alternate-telemetry/plugin.py"
    script.write_text(f"""#!/usr/bin/env python3
import importlib.util, sys
sys.dont_write_bytecode = True
spec = importlib.util.spec_from_file_location("example", {str(example)!r})
example = importlib.util.module_from_spec(spec)
spec.loader.exec_module(example)
example.MANIFEST["id"] = {name!r}
{behavior}
example.run()
""", encoding="utf-8")
    script.chmod(0o700)
    return script


def make_inputs(base):
    source = base / "v3.db"
    db = sqlite3.connect(source)
    try:
        db.executescript((ROOT / "plugins/telemetry/src/tests/v3.sql").read_text())
        db.commit()
    finally:
        db.close()
    make_sessions(base, 232)
    return source


def make_sessions(base, count):
    sessions = base / "codex" / "sessions"
    sessions.mkdir(parents=True, exist_ok=True)
    with (sessions / "rollout-demo.jsonl").open("w", encoding="utf-8") as stream:
        print(json.dumps({"type": "session_meta", "payload": {"id": "synthetic"}}), file=stream)
        for index in range(1, count + 1):
            usage = {"input_tokens": 20 * index, "output_tokens": 5 * index}
            event = {
                "type": "event_msg",
                "timestamp": 10_000_000 + index,
                "payload": {"type": "token_count", "info": {"total_token_usage": usage}},
            }
            print(json.dumps(event), file=stream)


class TelemetryReplacement(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        base = Path(tmp.name)
        self.home = base / "state"
        self.home.mkdir(mode=0o700)
        self.env = {
            "PATH": os.environ["PATH"],
            "HOME": str(base),
            "AGENTDROME_CODEX_HOME": str(base / "codex"),
            "AGENTDROME_AGY_HOME": str(base / "agy"),
        }
        self.source = make_inputs(base)

    def cli(self, *args, reject=False, home=None):
        result = subprocess.run(
            [BINARY, "--json", "--home", home or self.home, *args], cwd=ROOT,
            env=self.env, capture_output=True, text=True, timeout=30,
        )
        if reject:
            self.assertNotEqual(result.returncode, 0, args)
            return result.stderr
        self.assertEqual(result.returncode, 0, (args, result.stderr[:500]))
        return json.loads(result.stdout)

    def invoke(self, operation, data=None, *extra):
        reply = self.cli("invoke", "telemetry." + operation, "--input", json.dumps(data or {}), *extra)
        return reply["result"]

    def view(self):
        summary = self.invoke("summary")
        history = self.invoke("history", {"limit": 500})
        quota = self.invoke("quota")
        self.assertEqual(summary["requests"], 237)
        self.assertEqual(summary["unknown_requests"], 232)
        self.assertEqual(summary["cost_usd"], "0.1")
        self.assertEqual((summary["input"], summary["output"]), (5740, 1180))
        self.assertEqual(len(history["records"]), 234)
        self.assertFalse(history["has_more"])
        self.assertEqual(quota["observations"][0]["metrics"][0]["percent"], 35.0)

        # Exported rows include one observation and a single daily rollup for four requests.
        pages = []
        cursor = None
        for offset, size in [(0, 100), (100, 100), (200, 35)]:
            page = self.invoke("export", {"cursor": cursor, "limit": 100})
            self.assertEqual((page["total"], page["offset"], len(page["rows"])), (235, offset, size))
            self.assertEqual(page["previous"], pages[-1]["digest"] if pages else "")
            self.assertNotIn("NOT_FOR_EXPORT", json.dumps(page))
            pages.append(page)
            cursor = page["next"]
        self.assertIsNone(cursor)
        return summary, history, quota, pages

    def test_reversible_cutover(self):
        data = {"sources": [{"path": str(self.source)}]}
        self.assertEqual(self.invoke("import", data)["inserted"], 3)
        self.assertEqual(self.invoke("summary")["requests"], 0)
        self.assertEqual(self.invoke("import", data, "--apply")["inserted"], 3)
        self.assertEqual(self.invoke("import", data, "--apply")["duplicates"], 3)
        sync = self.invoke("sync", {"quota": False}, "--app", "codex", "--apply")
        self.assertEqual(sync["status"], "ok")
        self.assertEqual((sync["usage"]["records"], sync["usage"]["batches"]), (232, 1))

        alternate = "alternate-telemetry"
        installation = self.cli("plugin", "install", EXAMPLES / alternate / "plugin.py", "--trust")
        self.assertEqual(installation["manifest"]["id"], alternate)
        self.assertEqual(installation["status"], "disabled")
        original = self.view()
        forward = ("plugin", "replace", "telemetry", alternate)
        reverse = ("plugin", "replace", alternate, "telemetry")
        preview = self.cli(*forward)
        self.assertEqual(preview["records"], 235)
        self.assertFalse(preview["overwrite_required"])
        self.assertEqual(preview["missing_grants"], [])
        self.assertEqual(self.cli(*forward, "--apply"), preview)
        self.assertEqual(self.view(), original)

        back = self.cli(*reverse)
        self.assertEqual(back["destination_records"], 235)
        self.assertTrue(back["overwrite_required"])
        self.cli(*reverse, "--apply", reject=True)
        self.assertEqual(self.invoke("summary"), original[0])
        self.assertEqual(self.cli(*reverse, "--apply", "--overwrite"), back)
        self.assertEqual(self.view(), original)

    def test_changed_row_with_stale_digest_keeps_source_active(self):
        # This isolated test plugin returns the correct receipt on every page,
        # but a serialization bug changes one token count on the first readback
        # page. Counting rows or checking only the last digest cannot detect it.
        script = alternate_fixture(self.home.parent, "faulty-telemetry", """
example.MANIFEST["requires"] = ["pricing.save"]
original = example.export
def changed(state, data):
    page = original(state, data)
    if page["offset"] == 0 and page["rows"]:
        page["rows"][0]["metric"]["usage"]["input"] += 1
    return page
example.export = changed
""")
        self.invoke("sync", {"quota": False}, "--app", "codex", "--apply")
        original = self.invoke("summary")
        self.assertEqual(original["requests"], 232)
        self.cli("plugin", "install", script, "--trust")
        forward = ("plugin", "replace", "telemetry", "faulty-telemetry")
        preview = self.cli(*forward)
        self.assertEqual(preview["records"], 232)
        self.assertEqual(preview["missing_grants"], ["pricing.save"])
        failure = self.cli(*forward, "--apply", reject=True)
        self.assertIn("Destination rows differ", failure)
        self.assertEqual(self.invoke("summary"), original)
        self.assertEqual(self.cli(*forward)["destination_records"], 232)

    def test_readers_keep_original_bindings_until_cutover(self):
        host = Host(self.home.parent, "observer", "standalone")
        self.addCleanup(host.stop)
        entered = host.root / "restoring"
        release = host.root / "continue"
        script = alternate_fixture(host.root, "slow-telemetry", f"""
from pathlib import Path
import time
original = example.restore
def paused(state, page):
    Path({str(entered)!r}).touch()
    end = time.monotonic() + 20
    while not Path({str(release)!r}).exists():
        if time.monotonic() > end:
            raise ValueError("test did not release the barrier")
        time.sleep(.02)
    return original(state, page)
example.restore = paused
""")
        host.start()
        host.invoke("telemetry.import", {"sources": [{"path": str(self.source)}]}, apply=True)
        original = host.invoke("telemetry.summary")
        self.assertEqual(original["requests"], 5)
        host.json("plugin", "install", script, "--trust")
        with ThreadPoolExecutor(max_workers=2) as pool:
            transfer = pool.submit(host.json, "plugin", "replace", "telemetry", "slow-telemetry", "--apply")
            try:
                until(entered.exists, "destination to pause during restore", seconds=10)
                view = pool.submit(host.json, "capabilities").result(timeout=5)
                owners = {b["capability"]: b["plugin"] for b in view["bindings"]}
                self.assertEqual(owners["telemetry.summary"], "telemetry")
                self.assertEqual(pool.submit(host.invoke, "telemetry.summary").result(timeout=5), original)
                self.assertFalse(transfer.done())
            finally:
                release.touch()
            self.assertEqual(transfer.result(timeout=10)["records"], 3)
        view = host.json("capabilities")
        owners = {b["capability"]: b["plugin"] for b in view["bindings"]}
        self.assertEqual(owners["telemetry.summary"], "slow-telemetry")
        self.assertEqual(host.invoke("telemetry.summary"), original)

    def test_offline_queue_pinned_to_hub_identity(self):
        # Exercise three independent batches on the larger first-sync pages.
        make_sessions(self.home.parent, 1232)
        # Exchange public identities without starting a listener. Each CLI call
        # reopens the same node home, including the queue and persisted pairing.
        def hub(name):
            state = self.home.parent / name
            self.cli("init", "--role", "hub", home=state)
            public = state / "public.json"
            identity = self.cli("pair", "export", public, home=state)
            return identity["id"], public

        first, second = hub("first"), hub("second")
        self.cli("init", "--role", "node")
        self.assertFalse(self.invoke("sync", {"quota": False}, "--app", "codex")["queues_upload"])
        self.cli("pair", "add", first[1], "--endpoint", "wss://127.0.0.1:41001")
        result = self.invoke("sync", {"quota": False}, "--app", "codex", "--apply")
        self.assertEqual(result["pending"], 3)
        self.cli("pair", "remove", first[0])
        self.cli("pair", "add", second[1], "--endpoint", "wss://127.0.0.1:41001")
        paused = self.invoke("health", {}, "--app", "codex")
        self.assertEqual((paused["pending"], paused["paused"]), (3, 3))
        self.assertEqual(paused["last_error"], "hub_binding_changed")
        self.cli("pair", "remove", second[0])
        self.cli("pair", "add", first[1], "--endpoint", "wss://127.0.0.1:41002")
        resumed = self.invoke("health", {}, "--app", "codex")
        self.assertEqual((resumed["pending"], resumed["paused"]), (3, 0))
        self.assertEqual(self.invoke("summary")["requests"], 1232)

    def test_rescan_cannot_repackage_old_usage_for_a_new_hub_without_comparison(self):
        self.cli("init", "--role", "node")
        def pair(name):
            state = self.home.parent / name
            self.cli("init", "--role", "hub", home=state)
            identity = self.cli("pair", "export", state / "public.json", home=state)
            self.cli("pair", "add", state / "public.json", "--endpoint", "wss://127.0.0.1:41001")
            return identity["id"]

        def sync():
            return self.invoke("sync", {"quota": False}, "--app", "codex", "--apply")

        first = pair("first")
        self.assertEqual(sync()["pending"], 1)
        self.cli("pair", "remove", first)
        second = pair("second")
        # A ledger may support ingestion but lack the optional history check.
        app = alternate_fixture(self.home.parent, "basic-ledger", """
example.MANIFEST["capabilities"] = [cap for cap in example.MANIFEST["capabilities"]
    if cap["id"] != "telemetry.compare"]
""")
        self.cli("plugin", "install", app, "--trust")
        self.cli("plugin", "replace", "telemetry", "basic-ledger", "--apply")
        next((self.home / "data/usage").glob("codex-*.db")).unlink()
        make_sessions(self.home.parent, 233)
        self.cli("invoke", "telemetry.sync", "--app", "codex", "--input", '{"quota":false}',
                 "--apply", reject=True)
        held = self.invoke("health", {}, "--app", "codex")
        self.assertEqual(held["last_error"], "usage_compare_unavailable", held)
        self.assertEqual((held["pending"], held["paused"], held["staged"]), (1, 1, 0))
        self.assertEqual(self.invoke("summary")["requests"], 232)
        # Reinstating comparison permits the new request and only that request.
        self.cli("plugin", "replace", "basic-ledger", "telemetry", "--apply", "--overwrite")
        self.assertEqual(sync()["pending"], 2)
        self.assertEqual(self.invoke("summary")["requests"], 233)
        with sqlite3.connect(self.home / "data/sync/delivery.db") as db:
            queued = [(hub.split(":")[0], len(json.loads(body)["records"]))
                      for hub, body in db.execute("SELECT hub_id,body FROM outbox ORDER BY id")]
        self.assertEqual(queued, [(first, 232), (second, 1)])

    def test_first_sync_includes_recent_requests_and_drains_old_history(self):
        make_sessions(self.home.parent, 2543)
        args = ("--app", "codex")
        self.assertEqual(self.invoke("health", {}, *args)["usage"], {})
        self.assertFalse(self.invoke("sync", {"quota": False}, *args)["queues_upload"])
        self.assertEqual(self.invoke("summary")["requests"], 0)
        result = self.invoke("sync", {"quota": False}, *args, "--apply")
        self.assertEqual(result["quota"]["status"], "disabled")
        self.assertEqual(result["usage"]["records"], 2543)
        self.assertEqual(result["usage"]["batches"], 6)
        self.assertEqual(result["usage"]["remaining"], 0)
        self.assertEqual(self.invoke("summary", {"from": 10_002_500})["requests"], 44)
        health = self.invoke("health", {}, *args)
        self.assertEqual(health["usage"]["remaining"], 0)
        self.assertFalse(health["usage"]["has_more"])
        self.assertEqual(health["pending"], 0)
        retry = self.invoke("sync", {"quota": False}, *args, "--apply")
        self.assertEqual(retry["usage"]["records"], 0)
        self.assertEqual(self.invoke("summary")["requests"], 2543)

    def test_session_identity_carries_through_import_and_local_pricing(self):
        node = self.cli("init", "--role", "standalone")["id"]
        source = sqlite3.connect(self.source)
        try:
            source.execute(
                "UPDATE usage_events SET request_id='codex_session:thread-v1:synthetic:1',"
                " input_tokens=20, cache_read_tokens=0, cache_creation_tokens=0, created_at=10000001"
            )
            source.commit()
        finally:
            source.close()
        data = {"sources": [{"path": str(self.source), "node_map": {"uuid-a": node}}]}
        self.assertEqual(self.invoke("import", data, "--apply")["inserted"], 3)
        edit = ("invoke", "pricing.save", "--input",
                json.dumps({"model": "unknown", "input": "1", "output": "2"}))
        preview = self.cli(*edit)
        self.assertEqual(preview["status"], "preview")
        self.assertEqual(self.cli("invoke", "pricing.list")["result"]["rates"], {})
        self.assertEqual(self.cli(*edit, "--apply")["result"], preview["result"])
        self.assertEqual(self.cli("invoke", "pricing.list")["result"]["rates"]["unknown"]["input"], "1")
        self.assertEqual(self.invoke("sync", {"quota": False}, "--app", "codex", "--apply")["status"], "ok")
        totals = self.invoke("summary")
        self.assertEqual(totals["requests"], 236)
        self.assertEqual(totals["estimated_usd"], "0.00693")
        self.assertEqual(totals["recorded_usd"], "0.1")
        self.assertEqual(self.invoke("summary", {"channel": "gateway"})["requests"], 0)


if __name__ == "__main__":
    unittest.main()
