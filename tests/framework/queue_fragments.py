"""An ordinary collector page remains portable after outbox JSON escaping."""
from contextlib import closing
import json
from pathlib import Path
import sqlite3
import tempfile
import unittest

from queue_transfer import FORWARD, GRANTS
from support import BIN, EXAMPLES, Host


class LargeDelivery(unittest.TestCase):
    def test_queue_transfer_keeps_the_original_delivery(self):
        with tempfile.TemporaryDirectory() as tmp:
            hub = Host(tmp, "hub", "hub")
            node = Host(tmp, "node", "node")
            node.pair(hub, "wss://127.0.0.1:41001")
            # The collector, pricing and ingest calls all fit the 8 MiB RPC
            # bound. Escaping the outbox text again exceeds the 3 MiB page.
            collector = Path(tmp) / "fixture.py"
            code = (EXAMPLES / "sample-usage/plugin.py").read_text()
            fixture = """
field = chr(92) * 160
keys = ("source_ref instance account_ref provider_ref config_revision provider_revision "
        "request_tier response_tier response_model outcome")
EVENT["metadata_v2"].update({k: field for k in keys.split()})
EVENT["metadata_v2"]["evidence"] = "verified"
EVENT.update({k: field for k in ("effort", "provider", "request_model")})
events = [dict(EVENT, id="fixture-" + str(i)) for i in range(500)]
"""
            collector.write_text(code.replace("def respond", fixture + "\ndef respond")
                                 .replace("else [EVENT]", "else events"))
            collector.chmod(0o700)
            node.json("plugin", "install", collector, "--trust")
            node.json("plugin", "enable", "sample-usage", "--apply")
            node.json("plugin", "install", BIN.with_name("agentdrome-sync-alt"), "--trust",
                      *(arg for name in GRANTS for arg in ("--allow", name)))
            result = node.invoke("telemetry.sync", {"quota": False}, app="sample", apply=True)
            self.assertEqual(result["usage"]["records"], 500)

            def pending(plugin):
                with closing(sqlite3.connect(node.home / "data" / plugin / "delivery.db")) as db:
                    return db.execute("SELECT id, hub_id, body FROM outbox").fetchall()

            before = pending("sync")
            self.assertEqual(len(before), 1)
            self.assertGreater(len(json.dumps(before[0][2])), 3 * 1024 * 1024)
            preview = node.json(*FORWARD)
            self.assertEqual(preview["source_summary"]["outbox"], 1)
            self.assertEqual(preview["incompatible"], [])
            node.json(*FORWARD, "--expect", preview["plan_sha256"], "--apply")
            self.assertEqual(before, pending("sync-alt"))
            self.assertEqual(before, pending("sync"))
            self.assertEqual(node.invoke("telemetry.health", app="sample")["pending"], 1)
            self.assertEqual(node.invoke("telemetry.summary")["requests"], 500)


if __name__ == "__main__":
    unittest.main()
