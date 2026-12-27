"""A stuck source cannot monopolize unrelated application or quota work."""
import tempfile
import unittest
from support import EXAMPLES, Host, until

BLOCKING = '''#!/usr/bin/python3
import json, sys, time
from pathlib import Path
request=json.loads(sys.stdin.readline())
if request["method"]=="manifest":
    reply={"id":"slow","name":"slow","version":"1.0.0","protocol":1,"apps":["aaa"],
        "instances":["default"],"capabilities":[
            {"id":"usage.collect","title":"blocked","effect":"read"},
            {"id":"quota.collect","title":"quota","effect":"refresh"}]}
elif request["params"]["capability"]=="quota.collect":
    reply={"id":"only","app":"aaa","at":1,"provider":"test","status":"ok",
           "metrics":[{"key":"w","label":"week","percent":3.5}]}
else:
    Path("running").touch()
    end=time.monotonic()+25
    while not Path("finish").exists() and time.monotonic()<end:
        time.sleep(.05)
    Path("done").touch()
    reply={"cursor":"1","records":[],"has_more":False}
print(json.dumps({"jsonrpc":"2.0","id":request["id"],"result":reply}))
'''


class Isolation(unittest.TestCase):
    def test_blocked_usage_allows_same_app_quota_and_another_apps_usage(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        host = Host(folder.name, "local", "standalone")
        self.addCleanup(host.stop)
        slow = host.root / "slow"
        slow.write_text(BLOCKING)
        slow.chmod(0o700)
        for path, name in [(slow, "slow"), (EXAMPLES / "sample-usage/plugin.py", "sample-usage")]:
            host.json("plugin", "install", path, "--trust")
            host.json("plugin", "enable", name, "--apply")
        host.env.update(AGENTDROME_SYNC_SECONDS="60", AGENTDROME_SYNC_QUOTA="1")
        host.start()
        data = host.home / "data/slow"
        try:
            until((data / "running").exists, "slow usage started", 10)
            until(lambda: host.invoke("telemetry.quota", {"app": "aaa"})["observations"],
                  "same app quota independent of usage", 8)
            until(lambda: host.invoke("telemetry.history", {"app": "sample"})["records"],
                  "third app usage independent of blocked source", 8)
            self.assertFalse((data / "done").exists())
            status = host.invoke("telemetry.health", app="aaa")
            self.assertTrue(status["usage_available"] and status["quota_available"])
            self.assertTrue(status["usage"]["scanning"])
            history = host.invoke("telemetry.health", app="sample")
            self.assertTrue(history["usage_available"])
            self.assertFalse(history["quota_available"])
        finally:
            (data / "finish").touch()
        until((data / "done").exists, "slow source finished", 5)


if __name__ == "__main__":
    unittest.main()
