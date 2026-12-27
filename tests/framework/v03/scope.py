"""Compare a target's read-only resolution with actual ProcessV1 dispatch."""
from contextlib import closing
import hashlib
from pathlib import Path
import sqlite3
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from support import Host, port, until


CAP = "fixture.scope"
FIRST, SECOND = "first-app", "second-app"
PROGRAM = '''#!/usr/bin/env python3
import json

manifest = MANIFEST
with open(MARKER, "a") as log:
    print(manifest["id"], file=log)
frame = json.loads(input())
if frame["method"] == "manifest":
    result = manifest
else:
    call = frame["params"]
    result = {"plugin": manifest["id"], "node": call["local_node"],
              "app": call["app"], "instance": call["instance"], "phase": call["phase"]}
print(json.dumps({"jsonrpc": "2.0", "id": frame["id"], "result": result}), flush=True)
'''


def install(node, name, *, apps=(), instances=()):
    # The package version is deliberately unrelated to the capability version.
    manifest = {"id": name, "name": name, "version": "7.2.1", "protocol": 1,
                "apps": list(apps), "instances": list(instances), "capabilities": [
                    {"id": CAP, "title": CAP, "version": 1, "effect": "read"}]}
    program = node.root / name
    program.write_text(PROGRAM.replace("MANIFEST", repr(manifest)).replace(
        "MARKER", repr(str(node.root / "starts"))))
    program.chmod(0o700)
    node.json("plugin", "install", program, "--trust")
    node.json("plugin", "enable", name, "--apply")


def scope(app, instance):
    return (["--app", app] if app else []) + (["--instance", instance] if instance else [])


def bind(node, plugin, app="", instance=""):
    args = ["plugin", "bind", CAP, plugin, *scope(app, instance)]
    node.json(*args, "--apply")
    return {"capability": CAP, "plugin": plugin, "app": app, "instance": instance}


def registry(node):
    uri = (node.home / "host.sqlite3").as_uri() + "?mode=ro"
    with closing(sqlite3.connect(uri, uri=True)) as db:
        return db.execute("SELECT v FROM kv WHERE k='registry'").fetchone()


class Scope(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.hosts = []

    def host(self, name, role="standalone"):
        node = Host(self.temp.name, name, role)
        self.addCleanup(node.stop)
        (node.root / "starts").touch()
        self.hosts.append(node)
        return node

    def starts(self):
        # Record entry before reading a frame, including an unexpected rediscovery.
        return {n.id: (n.root / "starts").read_text().splitlines() for n in self.hosts}

    def diagnose(self, node, capability, *args):
        before, saved = self.starts(), registry(node)
        report = node.json("plugin", "resolve", capability, *args)
        self.assertEqual(self.starts(), before, "resolution launched an executable")
        self.assertEqual(registry(node), saved, "resolution modified registry settings")
        self.assertEqual(report["node"], node.id)
        self.assertEqual(report["capability"], capability)
        self.assertEqual(report["omitted"], 0)
        return report

    def check_route(self, node, app="", instance="default", *, selected=None, error=None,
                    binding=None, version=1, hub=None):
        args = scope(app, "" if instance == "default" else instance)
        version_args = [] if version == 1 else ["--version", str(version)]
        report = self.diagnose(node, CAP, *args, *version_args)
        self.assertEqual((report["app"], report["instance"], report["version"]),
                         (app, instance, version))
        self.assertEqual(report["binding"], binding)
        self.assertEqual(report["owner"], binding["plugin"] if binding else None)
        self.assertEqual(report["via"], "binding" if binding else "unique" if selected else None)
        self.assertEqual(report["selected"], selected)
        reasons = {c["plugin"]: c["reason"] for c in report["candidates"]}
        self.assertEqual(len(reasons), len(report["candidates"]))
        for candidate in report["candidates"]:
            self.assertEqual(candidate["version"], 1)
        if error:
            self.assertEqual(report["error"]["code"], error)
            self.assertTrue(report["error"]["message"])
            self.assertNotIn("selected", reasons.values())
        else:
            self.assertIsNone(report["error"])
            self.assertEqual([p for p, r in reasons.items() if r == "selected"], [selected])

        # The v1 execution protocol has no version override. Exercise its ordinary
        # dispatch only for the version it actually requests.
        if version == 1:
            before = self.starts()
            caller = hub or node
            invoke = [*(["--node", node.id] if hub else []), "invoke", CAP, *args]
            if error:
                self.assertIn(error, caller.run(*invoke, fail=True).stderr)
            else:
                result = caller.json(*invoke)
                self.assertEqual(result["status"], "ok")
                self.assertEqual(result["result"], {
                    "plugin": selected, "node": node.id, "app": app, "instance": instance,
                    "phase": "query"})
                before[node.id].append(selected)
            self.assertEqual(self.starts(), before, "unexpected plugin dispatch")
        return reasons

    def test_candidates_explain_scope_version_and_ambiguity(self):
        node = self.host("local").start()
        install(node, "first", apps=[FIRST])
        install(node, "second", apps=[SECOND])
        install(node, "studio", apps=[FIRST], instances=["studio"])
        self.assertEqual(self.check_route(node, FIRST, selected="first"), {
            "first": "selected", "second": "unsupported_app", "studio": "unsupported_instance"})
        self.check_route(node, SECOND, selected="second")
        self.assertEqual(self.check_route(node, error="ambiguous"), {
            "first": "eligible", "second": "eligible", "studio": "unsupported_instance"})
        self.assertEqual(self.check_route(node, FIRST, "studio", error="ambiguous"), {
            "first": "eligible", "second": "unsupported_app", "studio": "eligible"})
        self.assertEqual(self.check_route(node, "unknown-app", error="unavailable")["first"],
                         "unsupported_app")
        self.assertEqual(self.check_route(node, FIRST, version=2, error="unavailable")["first"],
                         "version_mismatch")
        pinned = bind(node, "studio", FIRST, "studio")
        reasons = self.check_route(node, FIRST, "studio", selected="studio", binding=pinned)
        self.assertEqual(reasons["first"], "bound_elsewhere")
        reasons = self.check_route(node, FIRST, "studio", version=2, error="unavailable", binding=pinned)
        self.assertEqual(reasons["studio"], "version_mismatch")

    def test_changed_program_stays_pinned_during_service_and_cold_diagnosis(self):
        node = self.host("changed").start()
        install(node, "primary")
        install(node, "alternative")
        pinned = bind(node, "primary", FIRST)
        self.check_route(node, FIRST, selected="primary", binding=pinned)
        digest = hashlib.sha256((node.root / "primary").read_bytes()).hexdigest()
        with (node.home / "installed" / digest).open("ab") as program:
            program.write(b"\n# changed after registration\n")
        reasons = self.check_route(node, FIRST, error="plugin_unavailable", binding=pinned)
        self.assertEqual(reasons, {"primary": "unavailable", "alternative": "bound_elsewhere"})
        node.stop()
        report = self.diagnose(node, CAP, "--app", FIRST)
        self.assertEqual(report["binding"], pinned)
        self.assertIsNone(report["selected"])
        self.assertEqual(report["error"]["code"], "unavailable")

    def test_two_targets_own_their_bindings_and_disabled_owner_stays_pinned(self):
        hub = self.host("central", "hub")
        left, right = (self.host(name, "node") for name in ("left", "right"))
        address = "127.0.0.1:" + str(port())
        for node in (left, right):
            hub.pair(node)
            node.pair(hub, "wss://" + address)
        hub.start("--peer-listen", address)
        for node in (left, right):
            node.start()
            for name in ("wide", "per-app", "per-instance", "exact"):
                install(node, name)
        until(lambda: hub.online(left) and hub.online(right), "both target nodes online")
        refusal = hub.run("--node", left.id, "plugin", "resolve", CAP, fail=True)
        self.assertIn("local only", refusal.stderr)
        general = bind(left, "wide")
        app = bind(left, "per-app", FIRST)
        instance = bind(left, "per-instance", instance="studio")
        exact = bind(left, "exact", FIRST, "studio")
        other = bind(right, "wide", FIRST, "studio")

        self.check_route(left, SECOND, hub=hub, selected="wide", binding=general)
        self.check_route(left, FIRST, hub=hub, selected="per-app", binding=app)
        self.check_route(left, SECOND, "studio", hub=hub, selected="per-instance", binding=instance)
        self.check_route(left, FIRST, "studio", hub=hub, selected="exact", binding=exact)
        self.check_route(right, FIRST, "studio", hub=hub, selected="wide", binding=other)
        self.check_route(right, SECOND, hub=hub, error="ambiguous")

        left.json("plugin", "disable", "exact", "--apply")
        reasons = self.check_route(left, FIRST, "studio", hub=hub, error="unavailable", binding=exact)
        self.assertEqual(reasons["exact"], "disabled")
        self.check_route(right, FIRST, "studio", hub=hub, selected="wide", binding=other)
        # Only an explicit unbind lets the less specific application rule win
        # over the instance-only and global alternatives.
        left.json("plugin", "unbind", CAP, "exact", "--app", FIRST, "--instance", "studio", "--apply")
        self.check_route(left, FIRST, "studio", hub=hub, selected="per-app", binding=app)


if __name__ == "__main__":
    unittest.main()
