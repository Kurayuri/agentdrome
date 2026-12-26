"""Passive native checks stay local, even on a paired and online installation."""
import json
from pathlib import Path
import tempfile
import unittest

from support import Host, port, until


class LocalNative(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.hub = Host(temporary.name, "centre", "hub")
        self.node = Host(temporary.name, "node", "node")
        self.addCleanup(self.hub.stop)
        self.addCleanup(self.node.stop)
        self.calls = self.node.root / "calls"
        for app in ("CODEX", "AGY"):
            command = Path(self.node.env["AGENTDROME_" + app + "_BIN"])
            command.write_text('''#!/bin/sh
printf '%s\\n' "$*" >> "$HOME/calls"
case "$*" in
    "features list") echo 'code_mode_host stable true';;
    "app-server daemon version") echo '{"status":"stopped"}';;
    *) exit 42;;
esac
''')
            command.chmod(0o700)

    def test_explicit_default_scope_only(self):
        self.assertEqual(self.node.invoke("runtime.diagnostics", app="agy")["identity"], "unknown")
        self.assertFalse(self.calls.exists())
        report = self.node.invoke("runtime.diagnostics", app="codex")
        self.assertEqual((report["status"], report["missing"]), ("unknown", 4))
        self.assertNotIn(str(self.node.root), json.dumps(report))
        self.node.invoke("runtime.diagnostics", {"account_id": "not-a-profile"}, app="codex", fail=True)
        desktop = self.node.json("invoke", "runtime.diagnostics", "--app", "codex",
                                 "--instance", "desktop")["result"]
        self.assertEqual(desktop["warnings"], ["diagnostics_default_only"])
        self.assertEqual(self.calls.read_text().splitlines(),
                         ["features list", "app-server daemon version"])

    def test_peer_cannot_discover_or_invoke_local_checks(self):
        address = "127.0.0.1:" + str(port())
        self.hub.pair(self.node)
        self.node.pair(self.hub, "wss://" + address)
        self.hub.start("--peer-listen", address)
        self.node.start()
        until(lambda: self.hub.online(self.node), "diagnostics fixture online")
        remote = self.hub.json("--node", self.node.id, "capabilities")
        offered = {cap["id"] for p in remote["plugins"] for cap in p["manifest"]["capabilities"]}
        self.assertIn("runtime.status", offered)
        self.assertNotIn("runtime.diagnostics", offered)
        self.assertNotIn("telemetry.sources", offered)
        for name, app in [("runtime.diagnostics", "codex"), ("runtime.diagnostics", "agy"),
                          ("telemetry.sources", None)]:
            self.assertIn("forbidden", self.hub.invoke(name, app=app, target=self.node.id, fail=True))
        self.assertFalse(self.calls.exists())


if __name__ == "__main__":
    unittest.main()
