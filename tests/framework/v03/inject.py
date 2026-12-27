"""Exercise capability-level hard dependencies using real v1 consumers."""
import hashlib
import json
from pathlib import Path
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from support import EXAMPLES, Host


APP, INSTANCE = "first-app", "studio"
SHOW, HELP, TOTAL, QUOTA = "brief.show", "brief.help", "fixture.total", "fixture.quota"
PRIVATE_INPUT = "synthetic-private-input-should-not-appear"
PROGRAM = '''#!/usr/bin/env python3
import json

def send(**payload):
    print(json.dumps(dict(jsonrpc="2.0", **payload)), flush=True)

manifest = MANIFEST
with open(MARKER, "a") as log:
    print(manifest["id"], file=log)
frame = json.loads(input())
if frame["method"] == "manifest":
    send(id=frame["id"], result=manifest)
    raise SystemExit

call = frame["params"]
cap = next(c for c in manifest["capabilities"] if c["id"] == call["capability"])
resolved = frame.get("resolved", {})
children = {}
for index, name in enumerate(cap.get("inject", []), start=2):
    send(id=index, method="host.call", params={"capability": name, "input": {}})
    children[name] = json.loads(input()).get("result")
send(id=frame["id"], result={
    "plugin": manifest["id"], "node": call["local_node"], "app": call["app"],
    "instance": call["instance"], "children": children, "available": sorted(resolved),
    "injected": {k: v["id"] for k, v in resolved.items() if v.get("injected") is True},
})
'''


def capability(name, **fields):
    return {"id": name, "title": name, "effect": "read", **fields}


def scope(app, instance):
    return ["--app", app, "--instance", instance]


class Injection(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.host = Host(temp.name, "injection", "standalone")
        self.addCleanup(self.host.stop)
        self.starts = self.host.root / "starts"
        self.starts.touch()
        self.host.start()

    def install(self, name, *capabilities, requires=(), fail=False):
        manifest = {"id": name, "name": name, "version": "1", "protocol": 1,
                    "requires": list(requires), "capabilities": list(capabilities)}
        program = self.host.root / name
        program.write_text(PROGRAM.replace("MANIFEST", repr(manifest)).replace(
            "MARKER", repr(str(self.starts))))
        program.chmod(0o700)
        args = ["plugin", "install", program, "--trust"]
        if fail:
            failure = self.host.run(*args, fail=True)
            self.assertRegex(failure.stderr, "invalid_request|plugin_protocol")
            self.assertNotIn(name, {p["manifest"]["id"] for p in self.host.json("plugin", "list")})
            return
        self.host.json(*args)
        self.host.json("plugin", "enable", name, "--apply")

    def explain(self, name, app, instance):
        before = self.starts.read_bytes()
        report = self.host.json("plugin", "resolve", name, *scope(app, instance))
        self.assertEqual(self.starts.read_bytes(), before, "dependency check ran a plugin")
        self.assertIsNone(report["error"])
        return report

    def waiting(self, reason, path, *, app=APP, instance=INSTANCE):
        root, owner = path[0]
        report = self.explain(root, app, instance)
        self.assertEqual(report["selected"], owner)
        deps = report["dependencies"]
        self.assertEqual(deps["status"], "waiting")
        self.assertEqual(deps["reason"], reason)
        self.assertEqual([row["capability"] for row in deps["chain"]], [name for name, _ in path])
        for row, (_, plugin) in zip(deps["chain"], path):
            self.assertEqual((row["node"], row["app"], row["instance"], row["version"]),
                             (self.host.id, app, instance, 1))
            self.assertEqual(row["plugin"], plugin)
        before = self.starts.read_bytes()
        failure = self.host.run("invoke", root, *scope(app, instance), "--input", "-", fail=True,
                                stdin=json.dumps({"message": PRIVATE_INPUT}))
        self.assertIn("unavailable", failure.stderr)
        self.assertNotIn(PRIVATE_INPUT, failure.stdout + failure.stderr + json.dumps(
            self.host.json("audit")))
        self.assertEqual(self.starts.read_bytes(), before, "waiting consumer started")

    def ready(self, name, *programs, app=APP, instance=INSTANCE):
        report = self.explain(name, app, instance)
        self.assertEqual(report["selected"], programs[0])
        self.assertEqual(report["dependencies"]["status"], "ready")
        self.assertIsNone(report["dependencies"]["reason"])
        before = self.starts.read_text().splitlines()
        reply = self.host.json("invoke", name, *scope(app, instance))
        self.assertEqual(reply["status"], "ok")
        self.assertEqual(self.starts.read_text().splitlines(), before + list(programs))
        return reply["result"]

    def test_inject_is_a_unique_subset_of_requires_and_empty_is_omitted(self):
        for name, inject in [("outside", [QUOTA]), ("repeat", [TOTAL, TOTAL]), ("scalar", TOTAL)]:
            with self.subTest(name=name):
                self.install(name, capability(SHOW, inject=inject), requires=[TOTAL, HELP], fail=True)
        self.install("legacy", capability(HELP), capability(SHOW, inject=[]), requires=[TOTAL])
        self.host.stop()
        self.host.start()
        info = next(p for p in self.host.json("plugin", "list") if p["manifest"]["id"] == "legacy")
        self.assertEqual(len(info["manifest"]["capabilities"]), 2)
        for cap in info["manifest"]["capabilities"]:
            self.assertNotIn("inject", cap)
        self.assertEqual(self.ready(SHOW, "legacy")["injected"], {})

    def test_missing_and_ambiguous_service_only_blocks_the_consumer_until_bound(self):
        self.install("brief", capability(SHOW, inject=[TOTAL]), capability(HELP),
                     requires=[TOTAL, QUOTA])
        unresolved = [(SHOW, "brief"), (TOTAL, None)]
        self.waiting("missing", unresolved)
        self.assertEqual(self.ready(HELP, "brief")["injected"], {})
        for provider in ("east", "west"):
            self.install(provider, capability(TOTAL))
        self.waiting("ambiguous", unresolved)
        self.host.json("plugin", "bind", TOTAL, "east", *scope(APP, INSTANCE), "--apply")
        result = self.ready(SHOW, "brief", "east")
        self.assertEqual(result["available"], [TOTAL])
        self.assertEqual(result["injected"], {TOTAL: "east"})
        child = result["children"][TOTAL]
        self.assertEqual((child["plugin"], child["node"], child["app"], child["instance"]),
                         ("east", self.host.id, APP, INSTANCE))
        self.waiting("ambiguous", unresolved, instance="default")
        self.host.json("plugin", "disable", "east", "--apply")
        self.waiting("missing", [(SHOW, "brief"), (TOTAL, "east")])
        self.assertEqual(self.ready(HELP, "brief")["injected"], {})
        self.host.json("plugin", "enable", "east", "--apply")
        self.assertEqual(self.ready(SHOW, "brief", "east")["injected"], {TOTAL: "east"})

    def test_changed_transitive_dependency_stops_entry_but_an_optional_cycle_does_not(self):
        display = "notice.show"
        self.install("notice", capability(display, inject=[SHOW]), requires=[SHOW])
        self.install("brief", capability(SHOW, inject=[TOTAL]), requires=[TOTAL, QUOTA])
        self.install("optional", capability(QUOTA, inject=[display]), requires=[display])
        self.install("collector", capability(TOTAL))
        self.host.json("plugin", "bind", TOTAL, "collector", *scope(APP, INSTANCE), "--apply")
        self.host.stop()
        self.host.start()
        result = self.ready(display, "notice", "brief", "collector")
        self.assertEqual(result["children"][SHOW]["injected"], {TOTAL: "collector"})
        digest = hashlib.sha256((self.host.root / "collector").read_bytes()).hexdigest()
        with (self.host.home / "installed" / digest).open("ab") as program:
            program.write(b"\n# changed after startup\n")
        self.waiting("missing", [(display, "notice"), (SHOW, "brief"), (TOTAL, "collector")])

    def test_grants_do_not_override_host_only_or_read_only_rules(self):
        private, write, internal = "fixture.private", "fixture.write", "caller.reserve"
        self.install("backend", capability(private, visibility="private"),
                     capability(write, effect="write"))
        self.install("consumer", capability(SHOW, inject=[private]),
                     capability("fixture.edit", inject=[write]),
                     capability("fixture.host", inject=[internal]),
                     requires=[private, write, internal])
        restricted = [(SHOW, "consumer"), (private, "backend")]
        self.waiting("forbidden", restricted)
        grant = ["plugin", "authorize", "consumer"]
        self.host.run(*grant, "--allow", internal, "--apply", fail=True)
        self.waiting("host_only", [("fixture.host", "consumer"), (internal, None)])
        self.host.json(*grant, "--allow", private, "--allow", write, "--apply")
        self.assertEqual(self.ready(SHOW, "consumer", "backend")["injected"], {private: "backend"})
        self.waiting("forbidden", [("fixture.edit", "consumer"), (write, "backend")])
        self.host.json(*grant, "--apply")
        self.waiting("forbidden", restricted)

    def test_shared_dependency_requires_each_callers_grant(self):
        east, west = "fixture.east", "fixture.west"
        self.install("source", capability(TOTAL, visibility="private"))
        for program, name in [("east", east), ("west", west)]:
            self.install(program, capability(name, inject=[TOTAL]), requires=[TOTAL])
        self.install("digest", capability(SHOW, inject=[east, west]), requires=[east, west])
        self.host.json("plugin", "authorize", "east", "--allow", TOTAL, "--apply")
        # A successful first branch must not authorize a second caller of the same service.
        self.waiting("forbidden", [(SHOW, "digest"), (west, "west"), (TOTAL, "source")])
        self.host.json("plugin", "authorize", "west", "--allow", TOTAL, "--apply")
        result = self.ready(SHOW, "digest", "east", "source", "west", "source")
        self.assertEqual(result["injected"], {east: "east", west: "west"})

    def test_cycle_reports_the_closed_path_for_the_selected_application_only(self):
        a, b, c = "fixture.a", "fixture.b", "fixture.c"
        for program, name, dependency in [("one", a, b), ("two", b, c), ("three", c, a)]:
            self.install(program, capability(name, inject=[dependency]), requires=[dependency])
        self.install("leaf", capability(c))
        for app, program in [(APP, "three"), ("other-app", "leaf")]:
            self.host.json("plugin", "bind", c, program, *scope(app, INSTANCE), "--apply")
        self.waiting("cycle", [(a, "one"), (b, "two"), (c, "three"), (a, "one")])
        result = self.ready(a, "one", "two", "leaf", app="other-app")
        self.assertEqual(result["injected"], {b: "two"})
        self.assertEqual(result["children"][b]["injected"], {c: "leaf"})

    def test_direct_cycle_clears_only_where_the_binding_is_overridden(self):
        self.install("loop", capability(SHOW, inject=[SHOW]), requires=[SHOW])
        self.host.json("plugin", "bind", SHOW, "loop", "--apply")
        cycle = [(SHOW, "loop"), (SHOW, "loop")]
        self.waiting("cycle", cycle)
        self.install("leaf", capability(SHOW))
        self.waiting("cycle", cycle)
        local = [SHOW, "leaf", *scope(APP, INSTANCE), "--apply"]
        self.host.json("plugin", "bind", *local)
        self.assertEqual(self.ready(SHOW, "leaf")["injected"], {})
        self.waiting("cycle", cycle, app="other-app")
        self.host.json("plugin", "unbind", *local)
        self.waiting("cycle", cycle)

    def test_usage_only_sync_with_no_optional_quota_collector(self):
        self.host.json("plugin", "install", EXAMPLES / "sample-usage/plugin.py", "--trust")
        self.host.json("plugin", "enable", "sample-usage", "--apply")
        quota = self.host.json("plugin", "resolve", "quota.collect", "--app", "sample")
        self.assertIsNone(quota["selected"])
        sync = self.explain("telemetry.sync", "sample", "default")
        self.assertEqual(sync["dependencies"]["status"], "ready")
        plan = self.host.json("invoke", "telemetry.sync", "--app", "sample")
        self.assertEqual(plan["status"], "preview")
        self.assertEqual(plan["result"]["usage_collector"], "sample-usage")
        self.assertFalse(plan["result"]["quota"])
        done = self.host.json("confirm", plan["operation_id"])
        self.assertEqual(done["result"]["status"], "ok")
        self.assertEqual(done["result"]["quota"]["status"], "disabled")
        self.assertEqual(done["result"]["usage"]["records"], 1)
        records = self.host.invoke("telemetry.history", {"app": "sample"})["records"]
        self.assertEqual(len(records), 1)


if __name__ == "__main__":
    unittest.main()
