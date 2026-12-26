"""Offline plugin catalog acceptance. No external services or user configuration."""
import hashlib
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

from support import BIN, EXAMPLES, Host, ROOT


def sha(file):
    return hashlib.sha256(file.read_bytes()).hexdigest()


def approval(plan):
    return ["--trust", "--apply", "--sha256", plan["sha256"], "--expect", plan["plan_sha256"]]


def fixture(version="1.0.0", **changes):
    return {
        "id": "catalog-fixture", "version": version, "protocol": 1, "name": "Offline fixture",
        "requires": ["fixture.read"], "permissions": ["network"], "instances": ["default"],
        "capabilities": [{"id": "fixture.ping", "title": "Ping", "effect": "read",
                          "visibility": "local"}], **changes,
    }


@unittest.skipUnless(sys.platform.startswith("linux"), "Local Linux catalog")
class PluginCatalog(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.host = h = Host(tmp.name, "office", "standalone")
        self.root = h.root / "source"
        self.root.mkdir(mode=0o700)
        self.index = self.root / "index.json"
        self.program = self.root / "fixture.py"
        self.marker = h.root / "execution-log"

    def write(self, actual, declared=None, source="fixture-source", *, error=None):
        reply = {"result": actual} if error is None else {"error": {"code": -32000, "message": error}}
        self.program.write_text(
            "#!/usr/bin/env python3\n"
            "import hashlib,json,pathlib,sys\n"
            "request=json.loads(sys.stdin.readline())\n"
            "with (pathlib.Path.home()/'execution-log').open('a') as marker:\n"
            "    marker.write(hashlib.sha256(pathlib.Path(__file__).read_bytes()).hexdigest()+'\\n')\n"
            f"reply={reply!r}\n"
            "print(json.dumps({'jsonrpc':'2.0','id':request['id'],**reply}))\n",
            encoding="utf-8")
        self.program.chmod(0o700)
        entry = {"file": self.program.name, "sha256": sha(self.program),
                 "manifest": declared or actual}
        self.index.write_text(json.dumps({"schema": 1, "source": source, "plugins": [entry]}))
        self.index.chmod(0o600)
        return ["plugin", "catalog", "install", self.index, entry["manifest"]["id"],
                "--version", entry["manifest"]["version"]]

    def test_examples_and_standalone_contract_suite(self):
        h = self.host
        folder = EXAMPLES / "minimal"
        rust = folder / "agentdrome-example-rust"
        if EXAMPLES == ROOT / "examples" and not rust.exists():
            rust = BIN.with_name(rust.name)
        self.assertTrue(rust.is_file(), "A distribution needs its own example binary")
        env = dict(cwd=h.root, env=h.env, check=True, capture_output=True, text=True, timeout=40)
        verify = subprocess.run([sys.executable, "-B", folder / "verify.py", "--rust", rust,
                                 "--trust"], **env)
        self.assertEqual(json.loads(verify.stdout)["verified"], ["minimal-rust", "minimal-python"])
        generated = subprocess.run([sys.executable, "-B", folder / "prepare.py", h.root / "samples",
                                    "--rust", rust], **env)
        index = Path(generated.stdout.strip())
        unused = h.root / "not-created"
        listing = subprocess.run([BIN, "--home", unused, "--json", "plugin", "catalog", "list",
                                  index], **env)
        self.assertFalse(unused.exists())
        listing = json.loads(listing.stdout)
        self.assertFalse(listing["executed"] or listing["programs_checked"])
        self.assertEqual(listing["index_sha256"], sha(index))
        original = {p["manifest"]["id"] for p in h.json("plugin", "list")}
        self.assertFalse({"minimal-python", "minimal-rust"} & original)
        for declared in listing["plugins"]:
            self.assertTrue(declared["contract_valid"])
            key = declared["id"]
            args = ["plugin", "catalog", "install", index, key, "--version", declared["version"]]
            draft = h.json(*args)
            self.assertTrue(draft["safe"] and draft["compatible"])
            self.assertFalse(draft["installed"] or draft["executed"] or draft["install_enabled"])
            self.assertEqual(draft["actual_sha256"], declared["sha256"])
            self.assertEqual(draft["plan_sha256"], h.json(*args)["plan_sha256"])
            result = h.json(*args, *approval(draft))
            self.assertEqual(result, dict(draft, executed=True, installed=True))
            h.invoke("example.double", {"value": 21}, fail=True)
            h.json("plugin", "enable", key, "--apply")
            self.assertEqual(h.invoke("example.double", {"value": 21}), {"doubled": 42})
            h.invoke("example.double", {"value": 1, "extra": 0}, fail=True)
            h.json("plugin", "disable", key, "--apply")

    def test_digest_version_and_source_pins_before_any_discovery_execution(self):
        h = self.host
        args = self.write(fixture())
        draft = h.json(*args)
        self.assertEqual(draft["source"], "fixture-source")
        self.assertEqual(draft["permissions"]["added"], ["network"])
        self.assertEqual(draft["requires"]["added"], ["fixture.read"])
        self.assertEqual(draft["version"], "1.0.0")
        self.assertFalse(self.marker.exists())
        h.run(*args, "--node", "remote", fail=True)
        h.run(*args[:-1], "missing", fail=True)
        h.run(*args, "--trust", "--apply", fail=True)
        h.run(*args, "--apply", "--sha256", draft["sha256"],
              "--expect", draft["plan_sha256"], fail=True)
        h.run(*args, *approval(dict(draft, sha256="0" * 64)), fail=True)
        self.program.write_text(self.program.read_text() + "# changed after review\n")
        mismatch = h.json(*args)
        self.assertEqual(mismatch["reason"], "digest_mismatch")
        self.assertFalse(mismatch["safe"])
        h.run(*args, *approval(draft), fail=True)
        self.write(fixture(), source="different-source")
        self.assertEqual(sha(self.program), draft["sha256"])
        h.run(*args, *approval(draft), fail=True)
        self.assertFalse(self.marker.exists())
        self.assertNotIn("catalog-fixture", [p["manifest"]["id"] for p in h.json("plugin", "list")])

    def test_manifest_failure_keeps_diagnostics_private(self):
        h = self.host
        private = "private-fixture-user"
        args = self.write(fixture(), error=f"Cannot read /synthetic/{private}/settings")
        draft = h.json(*args)
        self.assertTrue(draft["safe"])
        self.assertFalse(self.marker.exists())
        for command in ([*args, *approval(draft)], ["plugin", "inspect", self.program, "--trust"],
                        ["plugin", "install", self.program, "--trust"]):
            result = h.run(*command, fail=True)
            self.assertIn("plugin_error", result.stderr)
            self.assertIn("manifest", result.stderr.lower())
            self.assertNotIn(private, result.stdout + result.stderr)
        self.assertNotIn(private, json.dumps(h.json("audit")))
        self.assertFalse((h.home / "installed" / draft["sha256"]).exists())
        self.assertNotIn(draft["id"], [p["manifest"]["id"] for p in h.json("plugin", "list")])
        # A malformed discovery frame must still have a distinct error code.
        self.program.write_text("#!/bin/sh\necho 'invalid-frame'\n")
        result = h.run("plugin", "inspect", self.program, "--trust", fail=True)
        self.assertIn("plugin_protocol", result.stderr)

    def test_example_failures_do_not_echo_paths(self):
        h = self.host
        folder = EXAMPLES / "minimal"
        private = h.root / "private-fixture-user"
        private.mkdir()
        for script, args in (("prepare.py", [private]),
                             ("verify.py", ["--rust", private / "missing", "--trust"])):
            result = subprocess.run([sys.executable, "-B", folder / script, *args],
                                    cwd=h.root, env=h.env, capture_output=True, text=True, timeout=10)
            self.assertNotEqual(result.returncode, 0)
            self.assertTrue(result.stderr)
            self.assertNotIn(private.name, result.stdout + result.stderr)
            self.assertNotIn("Traceback", result.stderr)

    def test_changing_only_a_dependency_binding_invalidates_approval(self):
        h = self.host
        for name in ("fixture-a", "fixture-b"):
            self.write(fixture(id=name, requires=[], capabilities=[{
                "id": "fixture.read", "title": "Read", "effect": "read", "visibility": "local",
            }]))
            h.json("plugin", "install", self.program, "--trust")
            h.json("plugin", "enable", name, "--apply")
        target = ["--instance", "default", "--apply"]
        h.json("plugin", "bind", "fixture.read", "fixture-a", *target)
        args = self.write(fixture())
        draft = h.json(*args)
        h.json("plugin", "bind", "fixture.read", "fixture-b", *target)
        current = h.json(*args)
        self.assertTrue(draft["safe"] and current["safe"])
        self.assertEqual(draft["dependencies"], current["dependencies"])
        self.assertNotEqual(draft["plan_sha256"], current["plan_sha256"])
        self.assertEqual([b["plugin"] for b in draft["bindings"]], ["fixture-a"])
        self.assertEqual([b["plugin"] for b in current["bindings"]], ["fixture-b"])
        before = self.marker.read_bytes()
        self.assertIn("conflict", h.run(*args, *approval(draft), fail=True).stderr)
        self.assertEqual(before, self.marker.read_bytes())
        self.assertTrue(h.json(*args, *approval(current))["installed"])

    def test_dependencies_exclude_incomplete_groups_and_keep_independent_capabilities(self):
        h = self.host
        pricing = next(p["manifest"] for p in h.json("plugin", "list")
                       if p["manifest"]["id"] == "pricing")
        quote = next(c for c in pricing["capabilities"] if c["id"] == "pricing.quote")
        extra = {"id": "fixture.independent", "title": "Query", "effect": "read"}
        # Direct installation can retain an older plugin with a partial group.
        for name, caps, apps in (("partial", [quote, extra], []),
                                 ("scoped", pricing["capabilities"], ["sample"])):
            self.write(fixture(id=name, requires=[], instances=[], apps=apps, capabilities=caps))
            h.json("plugin", "install", self.program, "--trust")
            h.json("plugin", "enable", name, "--apply")
        plugins = h.json("plugin", "list")
        expected = [p["manifest"]["id"] for p in plugins if p["status"] == "ready" and
                    any(c["id"] == "pricing.quote" for c in p["manifest"]["capabilities"])]
        self.assertTrue(expected)
        self.assertFalse({"partial", "scoped"}.intersection(expected))
        args = self.write(fixture(requires=["pricing.quote", "fixture.independent"]))
        draft = h.json(*args)
        inspected = h.json("plugin", "inspect", self.program, "--trust")
        for report in (draft, inspected):
            grouped, independent = report["dependencies"]
            self.assertEqual(grouped["available"], expected)
            self.assertEqual(independent["available"], ["partial"])

    def test_declared_contract_and_actual_manifest_must_agree(self):
        h = self.host
        for manifest in (fixture(protocol=2), fixture(permissions=["network", "network"]),
                         fixture(capabilities=[{"id": "fixture.ping", "effect": "read",
                                                "title": "Ping", "version": 2}]),
                         fixture(capabilities=[{"id": "fixture.ping", "effect": "read",
                                                "title": "Ping", "input_schema": {"$ref": "file:///unavailable"}}])):
            args = self.write(fixture(), declared=manifest)
            listing = h.json("plugin", "catalog", "list", self.index)
            self.assertFalse(listing["plugins"][0]["contract_valid"])
            draft = h.json(*args)
            self.assertFalse(draft["compatible"] or draft["safe"])
            h.run(*args, *approval(draft), fail=True)
        self.assertFalse(self.marker.exists())
        args = self.write(fixture(permissions=["network", "extra"]), declared=fixture())
        draft = h.json(*args)
        self.assertTrue(draft["safe"])
        h.run(*args, *approval(draft), fail=True)
        self.assertEqual(self.marker.read_text().splitlines(), [sha(self.program)])
        self.assertFalse((h.home / "installed" / draft["sha256"]).exists())
        self.assertNotIn("catalog-fixture", [p["manifest"]["id"] for p in h.json("plugin", "list")])

    def test_existing_bindings_and_grants_are_not_modified(self):
        h = self.host
        args = self.write(fixture())
        plan = h.json(*args)
        h.json(*args, *approval(plan))
        digest = plan["sha256"]
        registered = h.home / "installed" / digest
        self.assertEqual(sha(registered), digest)
        self.assertEqual(self.marker.read_text().splitlines(), [digest])
        installed = next(p for p in h.json("plugin", "list") if p["manifest"]["id"] == plan["id"])
        self.assertFalse(installed["enabled"] or installed.get("grants"))
        h.json("plugin", "authorize", plan["id"], "--allow", "fixture.read", "--apply")
        h.json("plugin", "enable", plan["id"], "--apply")
        h.json("plugin", "bind", "fixture.ping", plan["id"], "--instance", "default", "--apply")
        before = h.json("capabilities")
        changed = fixture(version="2.0.0", permissions=["storage"], requires=["fixture.write"])
        args = self.write(changed)
        conflict = h.json(*args)
        self.assertEqual(conflict["reason"], "already_registered")
        self.assertEqual(conflict["current_version"], "1.0.0")
        self.assertEqual(conflict["current_sha256"], digest)
        self.assertEqual(conflict["permissions"]["removed"], ["network"])
        self.assertEqual(conflict["permissions"]["added"], ["storage"])
        self.assertEqual(conflict["grants"], ["fixture.read"])
        self.assertEqual(conflict["bindings"][0]["plugin"], plan["id"])
        self.assertFalse(conflict["safe"] or conflict["changes_grants"] or conflict["changes_bindings"])
        h.run(*args, *approval(conflict), fail=True)
        self.assertEqual(self.marker.read_text().splitlines(), [digest])
        after = h.json("capabilities")
        self.assertEqual(before["plugins"], after["plugins"])
        self.assertEqual(before["bindings"], after["bindings"])
        self.assertEqual(sha(registered), digest)


if __name__ == "__main__":
    unittest.main()
