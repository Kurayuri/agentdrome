"""One optional usage source, a private read and a live scheduler in a disposable home."""
import json
from pathlib import Path
import tempfile
import unittest

from managed_usage import transcript
from support import Host, until


SOURCE = '''#!/usr/bin/python3
import json
frame = json.loads(input())
if frame["method"] == "manifest":
    result = {"id":"fixture-source","name":"Synthetic usage","version":"1","protocol":1,
              "apps":["fixture"],"instances":["default"],"requires":["provider.references"],
              "capabilities":[{"id":"usage.collect","effect":"read","title":"Usage"}]}
else:
    call = frame["params"]
    assert call["capability"] == "usage.collect" and call["app"] == "fixture"
    params = {"capability":"provider.references","input":{"account_id":"ACCOUNT_ID"}}
    print(json.dumps({"jsonrpc":"2.0","id":2,"method":"host.call","params":params}), flush=True)
    reply = json.loads(input())
    with open("callbacks.jsonl", "a") as trace:
        print(json.dumps(reply), file=trace)
    if "error" in reply:
        print(json.dumps({"jsonrpc":"2.0","id":frame["id"],"error":reply["error"]}))
        raise SystemExit
    event = {"app":"fixture","source":"fixture_session","model":"synthetic","provider":"offline",
             "id":"sample-1","at":1700000000,"input":17,"output":5,"revision":1}
    result = {"cursor":"1","records":[] if call["input"].get("cursor") else [event],
              "has_more":False,"deferred":0}
print(json.dumps({"jsonrpc":"2.0","id":frame["id"],"result":result}))
'''


class SourcePermissions(unittest.TestCase):
    def test_revoke_private_read_then_disable_a_scheduled_usage_source(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        host = Host(folder.name, "fixture-host", "standalone")
        self.addCleanup(host.stop)
        host.start()
        account = host.invoke("account.save", {
            "app": "codex", "kind": "native", "name": "Synthetic", "custody": "local",
        }, apply=True)
        host.invoke("provider.save", {
            "app": "codex", "name": "Offline", "protocol": "native",
            "model": "synthetic", "account_id": account["id"],
        }, apply=True)
        accounts = host.invoke("account.list")["accounts"]
        self.assertEqual([a["id"] for a in accounts], [account["id"]])
        transcript("codex", Path(host.env["CODEX_HOME"]), "baseline")
        host.invoke("telemetry.sync", {"usage": True, "quota": False}, app="codex", apply=True)
        baseline = host.invoke("telemetry.history")["records"]
        self.assertEqual([r["app"] for r in baseline], ["codex"])

        executable = host.root / "fixture-source"
        executable.write_text(SOURCE.replace("ACCOUNT_ID", account["id"]))
        executable.chmod(0o700)
        installed = host.json("plugin", "install", executable, "--trust")
        self.assertFalse(installed["enabled"])
        self.assertEqual(installed["missing_grants"], ["provider.references"])
        host.json("plugin", "enable", "fixture-source", "--apply")
        health = host.invoke("telemetry.health", app="fixture")
        self.assertTrue(health["usage_available"])
        self.assertFalse(health["quota_available"])
        host.invoke("quota.collect", app="fixture", fail=True)
        plan = host.invoke("telemetry.sync", app="fixture")
        self.assertEqual((plan["usage_collector"], plan["quota"]), ("fixture-source", False))

        trace = host.home / "data/fixture-source/callbacks.jsonl"
        self.assertFalse(trace.exists())

        def callbacks():
            return [json.loads(line) for line in trace.read_text().splitlines()] if trace.exists() else []

        def denied():
            before = len(callbacks())
            host.invoke("usage.collect", app="fixture", fail=True)
            # Check the host's actual dependency response, not just the source's exit status.
            self.assertIn({
                "code": -32001, "message": "Dependency does not permit this call",
            }, [reply.get("error") for reply in callbacks()[before:]])

        def jobs():
            return host.json("collection", "jobs")["result"]["latest"]

        authorize = ["plugin", "authorize", "fixture-source"]
        grant = [*authorize, "--allow", "provider.references"]
        self.assertEqual(host.json(*grant)["status"], "preview")
        denied()
        host.json(*grant, "--apply")
        host.json("collection", "set", "--usage", "true", "--quota", "false", "--seconds", "10", "--apply")
        until(lambda: any(j["app"] == "fixture" and j["lane"] == "usage" and j["status"] == "ok"
                          for j in jobs()), "scheduled third-party usage")
        self.assertIn({"count": 1}, [reply.get("result") for reply in callbacks()])
        records = host.invoke("telemetry.history", {"app": "fixture"})["records"]
        self.assertEqual([(r["id"], r["input"], r["output"]) for r in records], [("sample-1", 17, 5)])

        host.json(*authorize, "--apply")
        denied()
        host.json("plugin", "disable", "fixture-source", "--apply")
        # The timer may have fired again before disable on a busy machine.
        stopped = until(lambda: next((j for j in jobs() if j["app"] == "fixture"
                                      and "next_eligible_at" in j), None), "last fixture job settled")
        receipts = callbacks()
        prior = {j["operation"] for j in jobs()}
        host.invoke("usage.collect", app="fixture", fail=True)
        host.invoke("telemetry.sync", app="fixture", fail=True)
        health = host.invoke("telemetry.health", app="fixture")
        self.assertFalse(health["usage_available"] or health["quota_available"] or health["scheduled"])

        # Observe a genuine scheduling pass after the disabled source would be due.
        until(lambda: any(j["app"] == "codex" and j["status"] == "ok"
                          and j["operation"] not in prior and j["started_at"] >= stopped["next_eligible_at"]
                          for j in jobs()),
              "another local source collected after the fixture's deadline", seconds=30)
        self.assertEqual([j for j in jobs() if j["app"] == "fixture"], [stopped])
        self.assertEqual(callbacks(), receipts)
        self.assertEqual(host.invoke("account.list")["accounts"], accounts)
        self.assertCountEqual(host.invoke("telemetry.history")["records"], baseline + records)


if __name__ == "__main__":
    unittest.main()
