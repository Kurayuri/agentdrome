"""Test actual process deadlines, backoff and multi-target outbox replay on loopback."""
import json
import sqlite3
import tempfile
import unittest

from support import Host, port, until


FIXTURE = '''#!/usr/bin/python3
import json, sys, time, uuid
from pathlib import Path
req=json.loads(sys.stdin.readline())
if req["method"]=="manifest":
    value={"id":"target-fixture","version":"1.0.0","name":"mock","protocol":1,
           "apps":["probe"],"instances":["default"],"capabilities":[
           {"id":"quota.targets","effect":"read","title":"fixture"},
           {"id":"quota.query","effect":"refresh","title":"fixture"}]}
else:
    p=req["params"]
    ids=["good","limited","timeout","other","tampered","extra"]
    if p["capability"]=="quota.targets":
        value={"targets":[{"node":p["node"],"app":p["app"],"kind":"balance","status":"ready",
               "available":True,"account_ref":k,"provider_ref":k,"id":k,"revision":"rev-1",
               "provider_name":"same","extra":"must never enter preview"} for k in ids]}
    else:
        item=p["input"]
        k=item["id"]
        assert item=={"id":k,"revision":"rev-1"} and p["phase"]=="apply"
        with Path("calls").open("a") as log:
            log.write(k+chr(10))
        # Require the first two children to overlap. Serial execution fails.
        if k in ("good","limited") and Path("barrier").exists():
            Path(k).touch()
            until=time.monotonic()+3
            while not (Path("good").exists() and Path("limited").exists()):
                assert time.monotonic()<until
                time.sleep(.025)
        status={"limited":"rate_limited","timeout":"timeout"}.get(k,"ok")
        value={"target_v2":dict(item,account_ref=k,provider_ref=k),"app":p["app"],
               "id":str(uuid.uuid4()),"at":int(time.time()),"provider":k,"status":status,
               "metrics":[{"key":"wallet","label":"Wallet","remaining":3.5,"unit":"USD"}] if status=="ok" else []}
        if k=="tampered":
            value["target_v2"]["account_ref"]="other"
print(json.dumps({"jsonrpc":"2.0","id":req["id"],"result":value}))
'''


def targets(*ids):
    return {"targets": [{"id": name, "revision": "rev-1"} for name in ids]}


class Refresh(unittest.TestCase):
    def setUp(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        self.hub = Host(folder.name, "center", "hub")
        self.node = Host(folder.name, "worker", "node")
        self.addCleanup(self.hub.stop)
        self.addCleanup(self.node.stop)
        self.address = "127.0.0.1:" + str(port())
        self.hub.pair(self.node)
        self.node.pair(self.hub, "wss://" + self.address)
        program = self.node.root / "targets"
        program.write_text(FIXTURE)
        program.chmod(0o700)
        self.node.json("plugin", "install", program, "--trust")
        self.node.json("plugin", "enable", "target-fixture", "--apply")
        self.node.start()
        self.data = self.node.home / "data/target-fixture"

    def partial(self, body):
        reply = self.node.run("invoke", "telemetry.quota_refresh", "--app", "probe",
                              "--input", "-", "--apply", stdin=json.dumps(body), fail=True)
        self.assertIn("did not complete fully", reply.stderr)
        return json.loads(reply.stdout)["result"]

    def test_batch_isolated_queued_and_replayed_without_the_source(self):
        op = "telemetry.quota_refresh"
        body = targets("good", "limited", "other", "timeout", "tampered", "extra")
        plan = self.node.invoke(op, body, app="probe")
        self.assertNotIn("must never", json.dumps(plan))
        self.assertFalse((self.data / "calls").exists())
        (self.data / "barrier").touch()
        self.node.invoke(op, {"targets": [{"id": "good", "revision": "stale"}]}, app="probe", fail=True)
        self.node.invoke(op, targets("good", "good"), app="probe", fail=True)
        self.assertFalse((self.data / "calls").exists())
        result = self.partial(body)
        self.assertEqual(result["status"], "partial")
        self.assertEqual([row["status"] for row in result["results"]],
                         ["ok", "rate_limited", "ok", "timeout", "invalid_response", "ok"])
        self.assertEqual(result["pending"], 6)
        with sqlite3.connect(self.node.home / "data/sync/delivery.db") as db:
            self.assertEqual(db.execute("SELECT COUNT(DISTINCT lane) FROM outbox").fetchone()[0], 6)
        db.close()
        self.node.stop()
        self.node.start()
        delayed = self.partial(targets("limited"))
        self.assertEqual(delayed["results"][0]["status"], "backoff")
        self.assertEqual((self.data / "calls").read_text().count("limited"), 1)
        self.node.json("plugin", "disable", "target-fixture", "--apply")
        self.hub.start("--peer-listen", self.address)
        until(lambda: self.node.invoke("telemetry.health", app="probe")["pending"] == 0,
              "isolated observations replayed after removal")
        actual = self.hub.invoke("telemetry.quota_status", {"app": "probe"})
        self.assertEqual(actual["total"], 6)
        self.assertEqual(actual["measured_pools"], 3)
        self.assertEqual(actual["balances"][0]["remaining"], 10.5)
        for item in actual["items"]:
            self.assertEqual(item["node"], self.node.id)
            self.assertEqual(item["target_v2"]["account_ref"], item["target_v2"]["id"])
            if item["status"] != "ok":
                self.assertEqual(item["metrics"], [])
                self.assertNotIn("last_success_at", item)


if __name__ == "__main__":
    unittest.main()
