"""Synthetic local CLI integration for the MCP catalog and native adapters."""

import hashlib
import json
from pathlib import Path
import sys
import tempfile
import unittest

from support import BIN, Host


@unittest.skipUnless(sys.platform.startswith("linux"), "Linux native client files")
class Mcp(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.host = h = Host(tmp.name, "fixture", "standalone")
        self.codex = h.root / ".codex/config.toml"
        self.agy = h.root / ".gemini/config/mcp_config.json"
        self.catalog = h.home / "data/mcp/catalog.json"
        if not any(p["manifest"]["id"] == "mcp" for p in h.json("plugin", "list")):
            h.json("plugin", "install", BIN.with_name("agentdrome-mcp"), "--trust")
            h.json("plugin", "enable", "mcp", "--apply")

    def invoke(self, name, body=None, app="codex", **kwargs):
        result = self.host.invoke("mcp." + name, body, app=app, **kwargs)
        self.assertNotIn("synthetic-private-value", json.dumps(result))
        return result

    def save(self, server, **fields):
        entry = dict(id=server, revision=0, transport="http", url="https://example.invalid/mcp")
        entry.update(fields)
        result = self.invoke("save", entry, apply=True)
        self.assertTrue(result["verified"])
        return {"id": server, "revision": result["revision"]}

    def test_local_schemas_and_secret_references(self):
        h = self.host
        manifest = next(p["manifest"] for p in h.json("plugin", "list")
                        if p["manifest"]["id"] == "mcp")
        self.assertFalse(manifest.get("permissions") or manifest.get("requires"))
        caps = {c["id"]: c for c in manifest["capabilities"]}
        for name in ("list", "check", "status", "plan", "save", "sync", "rollback", "remove"):
            cap = caps["mcp." + name]
            self.assertEqual(cap["visibility"], "local")
            self.assertFalse(cap["input_schema"]["additionalProperties"])
            self.assertEqual(cap["effect"], "read" if name in ("list", "check", "status", "plan") else "write")
        self.invoke("list", app=None, fail=True)
        secret = "synthetic-private-value"
        entry = dict(id="docs", revision=0, transport="http", url="https://example.invalid/mcp")
        for extra in (dict(headers={"Authorization": secret}), dict(bearer_token_env_var=secret),
                      dict(url=entry["url"] + "?key=" + secret), dict(args=["--key", secret])):
            self.invoke("save", {**entry, **extra}, apply=True, fail=True)
        h.env["MCP_DOCS_TOKEN"] = secret
        entry["bearer_token_env_var"] = "MCP_DOCS_TOKEN"
        draft = self.invoke("save", entry)
        self.assertFalse(draft["verified"] or self.catalog.exists())
        pin = self.save("docs", bearer_token_env_var="MCP_DOCS_TOKEN")
        check = self.invoke("check", pin)
        self.assertEqual(check["connection"], "unverified")
        self.assertEqual(check["evidence"], "url_format")
        self.assertIsNone(check["available"])
        self.assertFalse(self.invoke("check", pin, app="agy")["supported"])
        req = dict(pin, action="enable")
        self.assertEqual(self.invoke("plan", req, app="agy")["reason"], "unsupported_reference")
        self.invoke("sync", req, app="agy", apply=True, fail=True)
        self.assertFalse(self.agy.exists())
        self.invoke("sync", req, apply=True)
        self.assertIn('bearer_token_env_var = "MCP_DOCS_TOKEN"', self.codex.read_text())
        self.assertNotIn(secret, self.codex.read_text() + self.catalog.read_text())
        self.assertEqual(self.invoke("remove", pin)["reason"], "still_managed")
        self.invoke("sync", dict(pin, action="remove"), apply=True)
        self.invoke("remove", pin, apply=True)
        self.assertGreater(self.save("docs")["revision"], pin["revision"])
        self.assertEqual(self.invoke("plan", req)["reason"], "stale_revision")

    def test_codex_project_plans_and_item_undo(self):
        original = ('# keep me\r\nmodel = "original" # retained\r\n[mcp_servers.user]\r\n'
                    'command = "custom"\r\n# synthetic-private-value')
        self.codex.parent.mkdir(mode=0o700)
        self.codex.write_bytes(original.encode())
        self.codex.chmod(0o600)
        first, second = (dict(self.save(name), action="enable") for name in ("docs", "notes"))
        one, two = self.invoke("plan", first), self.invoke("plan", second)
        self.assertEqual(self.invoke("sync", first), one)
        self.assertEqual(self.codex.read_bytes(), original.encode())
        for request, plan in ((first, one), (second, two)):
            result = self.invoke("sync", dict(request, expect=plan["expect"]), apply=True)
            self.assertEqual(result, dict(plan, verified=True))
            self.assertRegex(result["receipt"], "^[a-f0-9]{64}$")
        unchanged = self.invoke("sync", first, apply=True)
        self.assertFalse(unchanged["changed"])
        self.assertIsNone(unchanged["receipt"])
        active = self.invoke("status", {"id": "docs"})
        self.assertEqual((active["status"], active["receipt"]), ("matched", one["receipt"]))
        self.assertFalse(self.invoke("list", app="agy")["servers"][0]["managed"])
        self.assertTrue(self.codex.read_bytes().startswith(original.encode()))
        disable = dict(second, action="disable")
        old = self.invoke("plan", disable)
        self.codex.write_bytes(self.codex.read_bytes() + b"\n# user edit\n")
        self.invoke("sync", dict(disable, expect=old["expect"]), apply=True, fail=True)
        undo = dict(id="docs", receipt=one["receipt"])
        self.invoke("rollback", undo, app="agy", apply=True, fail=True)
        self.invoke("rollback", undo, apply=True)
        self.invoke("rollback", undo, apply=True, fail=True)
        current = self.codex.read_bytes()
        self.assertTrue(current.startswith(original.encode()) and current.endswith(b"# user edit\n"))
        self.assertNotIn(b"mcp_servers.docs", current)
        self.assertIn(b"mcp_servers.notes", current)
        disabled = self.invoke("sync", disable, apply=True)
        self.assertIn('enabled = false', self.codex.read_text())
        self.invoke("rollback", dict(id="notes", receipt=disabled["receipt"]), apply=True)
        self.assertEqual(self.codex.read_bytes(), current)
        self.codex.write_bytes(current + b"[mcp_servers.notes.env]\nKEY = 'synthetic-private-value'\n")
        self.assertEqual(self.invoke("plan", disable)["reason"], "modified")
        self.invoke("sync", disable, apply=True, fail=True)
        edited = self.codex.read_bytes()
        released = self.invoke("sync", dict(second, action="detach"), apply=True)
        self.assertTrue(released["native_unchanged"] and released["verified"])
        self.assertEqual(self.codex.read_bytes(), edited)
        self.assertEqual(self.invoke("status", {"id": "notes"})["status"], "unmanaged")
        self.assertNotIn("synthetic-private-value", self.catalog.read_text())

    def test_agy_known_program_without_execution(self):
        h = self.host
        h.env["PATH"] = str(h.root)
        cmd = h.root / "mcp-notes"
        marker = h.root / "executed"
        cmd.write_text('#!/bin/sh\n: > "$HOME/executed"\n')
        cmd.chmod(0o700)
        saved = self.invoke("save", dict(id="notes", revision=0, transport="stdio",
                                         command=cmd.name), app="agy", apply=True)
        pin = dict(id="notes", revision=saved["revision"])
        proof = self.invoke("check", pin, app="agy")
        self.assertEqual(proof["evidence"], "local_executable")
        self.assertEqual(proof["program_sha256"], hashlib.sha256(cmd.read_bytes()).hexdigest())
        self.assertFalse(marker.exists())
        native = ('{"untouched":1.234567890123456789012345, "mcpServers":{'
                  '"other":{"env":{"X":"synthetic-private-value"}}}}\n')
        self.agy.parent.parent.mkdir(mode=0o700)
        self.agy.parent.mkdir(mode=0o700)
        self.agy.write_text(native)
        self.agy.chmod(0o600)
        req = dict(pin, action="enable")
        stale = self.invoke("plan", req, app="agy")
        cmd.write_text(cmd.read_text() + "# new binary\n")
        self.invoke("sync", dict(req, expect=stale["expect"]), app="agy", apply=True, fail=True)
        self.assertEqual(self.agy.read_text(), native)
        self.invoke("sync", req, app="agy", apply=True)
        self.assertEqual(json.loads(self.agy.read_text())["mcpServers"]["notes"],
                         {"command": str(cmd), "disabled": False})
        self.assertEqual(self.agy.stat().st_mode & 0o777, 0o600)
        self.assertNotIn("synthetic-private-value", self.catalog.read_text())
        self.assertFalse(self.codex.exists())
        disabled = self.invoke("sync", dict(pin, action="disable"), app="agy", apply=True)
        cmd.unlink()
        undo = dict(id="notes", receipt=disabled["receipt"])
        self.assertEqual(self.invoke("rollback", undo, app="agy")["reason"], "program_unavailable")
        self.invoke("rollback", undo, app="agy", apply=True, fail=True)
        self.invoke("sync", dict(pin, action="remove"), app="agy", apply=True)
        self.assertEqual(self.agy.read_text(), native)
        self.assertFalse(marker.exists())

    def test_conflict_and_target_override(self):
        h = self.host
        req = dict(self.save("docs"), action="enable")
        old = self.invoke("plan", req)
        h.env["AGENTDROME_CODEX_HOME"] = str(h.root / "override")
        self.invoke("sync", dict(req, expect=old["expect"]), apply=True, fail=True)
        config = Path(h.env["AGENTDROME_CODEX_HOME"]) / "config.toml"
        config.parent.mkdir(mode=0o700)
        for contents, expected in (
            ('[mcp_servers.docs]\nurl = "https://example.invalid/mcp"\n', "unmanaged"),
            ("mcp_servers = 42\n", "invalid_config"),
            ('[mcp.servers.docs]\ncommand = "synthetic-private-value"\n', "invalid_config"),
        ):
            config.write_text(contents)
            config.chmod(0o600)
            self.assertEqual(self.invoke("sync", req)["reason"], expected)
            self.invoke("sync", req, apply=True, fail=True)
            self.assertEqual(config.read_text(), contents)
        config.write_text("# global\n")
        self.invoke("sync", req, apply=True)
        h.env.pop("AGENTDROME_CODEX_HOME")
        self.assertEqual(self.invoke("plan", req)["reason"], "home_changed")
        self.assertFalse(self.codex.exists())


if __name__ == "__main__":
    unittest.main()
