"""Collection admission persists across settings changes and host restarts."""
import json
import sqlite3
import tempfile
import unittest
from concurrent.futures import ThreadPoolExecutor
from contextlib import closing

from host import probe
from support import EXAMPLES, Host, http, until


def blocking_writer(started, release):
    """Hold the host write gate during Apply without touching any user data."""
    return f"""#!/usr/bin/env python3
import json, pathlib, sys, time
request = json.loads(sys.stdin.readline())
result = {{}}
if request["method"] == "manifest":
    result = dict(id="waiter", name="Waiter", version="1", protocol=1, capabilities=[
        dict(id="waiter.run", title="Wait", effect="write",
             input_schema=dict(type="object"), output_schema=dict(type="object"))])
elif request["params"]["phase"] == "apply":
    pathlib.Path({str(started)!r}).touch()
    for _ in range(200):
        if pathlib.Path({str(release)!r}).exists():
            break
        time.sleep(.1)
print(json.dumps(dict(jsonrpc="2.0", id=1, result=result)))
"""


class Schedule(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.host = h = Host(temp.name, "jobs", "standalone")
        self.addCleanup(h.stop)
        h.quota_plugin()
        h.json("plugin", "disable", "antigravity", "--apply")

    def jobs(self):
        return self.host.json("collection", "jobs")["result"]

    def test_pause_cancels_dispatch_waiting_for_a_write_lock(self):
        h = self.host
        started, release = h.root / "started", h.root / "release"
        program = h.root / "waiter"
        program.write_text(blocking_writer(started, release))
        h.json("plugin", "install", program, "--trust")
        h.json("plugin", "enable", "waiter", "--apply")
        h.start()
        with ThreadPoolExecutor(max_workers=1) as pool:
            writing = pool.submit(h.invoke, "waiter.run", apply=True)
            try:
                until(started.exists, "exclusive operation started")
                h.json("collection", "set", "--quota", "true", "--seconds", "3600", "--apply")
                row = until(lambda: self.jobs()["latest"], "pending quota attempt")[0]
                self.assertEqual((row["lane"], row["status"]), ("quota", "running"))
                h.json("collection", "pause", "--apply")
            finally:
                release.touch()
            writing.result()
        cancelled = until(lambda: self.jobs()["history"], "pending quota attempt cancelled")[0]
        self.assertEqual(cancelled["status"], "cancelled")
        self.assertEqual(cancelled["failures"], 0)
        self.assertIsNone(cancelled["retry_at"])
        self.assertEqual(h.invoke("telemetry.quota")["observations"], [])
        events = [item for item in h.json("audit")["entries"]
                  if item.get("operation") == row["operation"]]
        self.assertEqual([e["status"] for e in events], ["cancelled", "started"])
        h.json("collection", "resume", "--apply")
        until(lambda: len(self.jobs()["history"]) == 2, "immediate retry after resume")
        self.assertEqual(len(h.invoke("telemetry.quota")["observations"]), 1)

    def test_pause_and_restart_preserve_quota_deadline(self):
        h = self.host
        h.env.update(AGENTDROME_SYNC_SECONDS="3600", AGENTDROME_SYNC_QUOTA="1")
        h.json("collection", "pause", "--apply")
        h.start()
        self.assertEqual(self.jobs()["history"], [])
        health = h.invoke("telemetry.health", app="codex")
        self.assertFalse(health["scheduled"])
        self.assertTrue(health["schedule_paused"])
        self.assertIs(type(health["paused"]), int)
        self.assertEqual(health["paused"], 0)
        self.assertEqual(h.json("collection", "resume")["status"], "preview")
        self.assertEqual(h.invoke("telemetry.quota")["observations"], [])
        h.json("collection", "resume", "--apply")
        def quota():
            return [row for row in self.jobs()["history"] if row["lane"] == "quota"]
        first = until(quota, "one synthetic quota attempt")
        self.assertEqual(len(first), 1)
        self.assertEqual(first[0]["status"], "ok")
        token = h.endpoint["web"]
        status, _, response = http(h.base, "/api/v1/local", token, {"action":"jobs"})
        self.assertEqual(status, 200)
        self.assertEqual(json.loads(response)["result"]["limit"], 6)
        h.run("--node", "other", "collection", "pause", "--apply", fail=True)
        h.json("collection", "pause", "--apply")
        self.assertTrue(h.json("collection","status")["result"]["paused"])
        h.stop()
        h.start()
        self.assertFalse(h.invoke("telemetry.health", app="codex")["scheduled"])
        h.json("collection", "resume", "--apply")
        health = h.invoke("telemetry.health", app="codex")
        self.assertTrue(health["scheduled"])
        self.assertFalse(health["schedule_paused"])
        h.json("plugin", "install", EXAMPLES / "sample-usage/plugin.py", "--trust")
        h.json("plugin", "enable", "sample-usage", "--apply")
        until(lambda: h.invoke("telemetry.summary", {"app":"sample"})["requests"] == 1,
              "newly enabled source picked up without waiting an hour")
        self.assertEqual(quota(), first)
        row = next(item for item in self.jobs()["latest"] if item["lane"] == "quota")
        self.assertEqual(row["next_eligible_at"], first[0]["finished_at"] + 3600)
        calls = [row for row in h.json("audit")["entries"] if row["capability"] == "collection.quota"]
        self.assertEqual([row["status"] for row in calls], ["ok", "started"])
        self.assertEqual({row["operation"] for row in calls}, {first[0]["operation"]})

    def test_ordinary_rebinding_cannot_move_profile_directories(self):
        h = self.host.start()
        baseline = h.invoke("instance.list", app="codex")
        manifest = next(p["manifest"] for p in h.json("plugin", "list") if p["manifest"]["id"] == "codex")
        def profile_group():
            return next(g for g in h.json("capabilities")["groups"] if "runtime.launch" in g["members"])
        members = profile_group()["members"]
        manifest["id"] = "test-adapter"
        manifest["capabilities"] = [c for c in manifest["capabilities"] if c["id"] in members]
        alternative = h.root / "adapter"
        alternative.write_text(probe(manifest))
        h.json("plugin", "install", alternative, "--trust")
        h.json("plugin", "enable", manifest["id"], "--apply")
        self.assertEqual(profile_group()["target_owners"], {"codex": "codex", "agy": "antigravity"})
        self.assertEqual(h.invoke("instance.list", app="codex"), baseline)
        for scope in ([], ["--instance", "default"], ["--instance", "desktop"]):
            h.run("plugin", "bind", "provider.activate", manifest["id"], *scope, "--apply", fail=True)
        h.json("plugin", "bind", "provider.activate", "codex", "--apply")
        h.json("plugin", "unbind", "provider.activate", "codex", "--apply")
        h.json("plugin", "disable", "codex", "--apply")
        self.assertEqual(profile_group()["target_owners"]["codex"], "codex")
        self.assertIn("unavailable", h.invoke("instance.list", app="codex", fail=True))
        h.json("plugin", "enable", "codex", "--apply")
        self.assertEqual(h.invoke("instance.list", app="codex"), baseline)

        # An exact default rule must not mask a move for desktop or future
        # managed targets that would inherit the new wildcard.
        h.json("plugin", "bind", "provider.activate", "codex", "--instance", "default", "--apply")
        before = h.json("capabilities")["bindings"]
        rejected = h.run("plugin", "bind", "provider.activate", manifest["id"], "--apply", fail=True)
        self.assertIn("managed profiles", rejected.stderr)
        self.assertEqual(h.json("capabilities")["bindings"], before)

        # Older hosts permitted an external wildcard. Preserve that owner
        # until migration, even when the default instance stays on Codex.
        h.stop()
        with closing(sqlite3.connect(h.home / "host.sqlite3")) as db, db:
            settings = json.loads(db.execute("SELECT v FROM kv WHERE k='registry'").fetchone()[0])
            settings["bindings"].extend(
                {"capability": cap, "plugin": manifest["id"], "app": "codex", "instance": ""}
                for cap in members
            )
            db.execute("UPDATE kv SET v=? WHERE k='registry'", (json.dumps(settings),))
        h.start()
        before = h.json("capabilities")["bindings"]
        rejected = h.run("plugin", "unbind", "provider.activate", manifest["id"], "--apply", fail=True)
        self.assertIn("managed profiles", rejected.stderr)
        self.assertEqual(h.json("capabilities")["bindings"], before)
        self.assertEqual(h.invoke("instance.list", app="codex"), baseline)

    def test_ordinary_seeded_groups_still_allow_replacement_and_persist_an_unbind(self):
        # No serving process. Each CLI call reopens the same registry.
        h = self.host
        def selection():
            snapshot = h.json("capabilities")
            group = next(g for g in snapshot["groups"] if "pricing.quote" in g["members"])
            self.assertNotIn("target_owners", group)
            return [b["plugin"] for b in snapshot["bindings"] if b["capability"] in group["members"]]
        self.assertEqual(selection(), ["litellm"] * 3)
        h.json("plugin", "bind", "pricing.quote", "pricing", "--apply")
        self.assertEqual(selection(), ["pricing"] * 3)
        h.json("plugin", "unbind", "pricing.quote", "pricing", "--apply")
        self.assertEqual(selection(), [])
        self.assertEqual(selection(), [])


if __name__ == "__main__":
    unittest.main()
