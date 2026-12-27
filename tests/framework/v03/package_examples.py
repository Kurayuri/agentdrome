"""J03. Offline packages and a synthetic host routing *real* v1, Cordis and SQLite calls."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import select
import shutil
import stat
import subprocess
import sys
import tempfile
import unittest

import cordis_assets
from cordis_bridge import callback_error, reply
from cordis_pipe import FEATURES, Pipe, frame, invoke_params


ROOT = Path(__file__).resolve().parents[3]
BUILD = ROOT / "examples/usage-brief/build.py"
WORK = ROOT / "target/v03-j03"
BIN = None
HOST = None
SUMMARY, QUOTA = "telemetry.summary", "telemetry.quota"
ADDRESS = {"app": "demo", "instance": "default", "generation": "7"}


def request(name, data, phase="query", **extra):
    params = dict(node="local", local_node="local", app=ADDRESS["app"], instance=ADDRESS["instance"],
                  phase=phase, capability=name, input=data)
    return dict(jsonrpc="2.0", method="invoke", id=1, params=params, **extra)


def line(value):
    return json.dumps(value).encode() + b"\n"


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def telemetry(directory):
    if BIN:
        return (BIN if BIN.is_dir() else BIN.parent).resolve() / "agentdrome-telemetry"
    target = directory / "cargo"
    subprocess.run(["cargo", "build", "--offline", "--locked", "-p", "agentdrome-telemetry",
                    "--target-dir", target], cwd=ROOT, check=True, timeout=300,
                   env=dict(os.environ, CARGO_PROFILE_DEV_DEBUG="0"))
    return target / "debug/agentdrome-telemetry"


def rows():
    return [dict(id=f"row-{n}", app="demo", provider="synthetic-private", source="fixture",
                 at=1700000000 + n, model="synthetic-private", input=5, output=3) for n in (1, 2)]


def observation(percent):
    return dict(id=f"quota-{percent}", app="demo", provider="synthetic-private",
                at=1700000100 + int(percent), status="ok",
                metrics=[dict(key="usage", label="synthetic-private", percent=percent)])


def setUpModule():
    WORK.mkdir(parents=True, exist_ok=True)
    temp = tempfile.TemporaryDirectory(dir=WORK.resolve())
    unittest.addModuleCleanup(temp.cleanup)
    Isolated.root = Path(temp.name)
    Isolated.packages = Isolated.root / "packages"
    subprocess.run([sys.executable, "-B", BUILD, "--output", Isolated.packages], check=True, timeout=300)


class Isolated(unittest.TestCase):
    def setUp(self):
        self.home = self.root / self._testMethodName
        self.home.mkdir(mode=0o700)
        self.consumer = self.packages / "usage-brief/bin/usage-brief-rust"
        self.quota = self.packages / "rust-quota/bin/example-offline-quota"

    def options(self, program):
        data = self.home / program.name
        data.mkdir(mode=0o700, exist_ok=True)
        env = dict(HOME=self.home, PATH="", AGENTDROME_HOST="test",
                   AGENTDROME_HOME=self.home, AGENTDROME_PLUGIN_DATA=data)
        return dict(env=env, cwd=self.home, stdout=subprocess.PIPE, stderr=subprocess.PIPE)

    def execute(self, program, message):
        result = subprocess.run([program], input=line(message), **self.options(program), timeout=5, check=True)
        self.assertEqual(result.stderr, b"")
        response = json.loads(result.stdout)
        self.assertEqual((response["jsonrpc"], response["id"]), ("2.0", message["id"]))
        return response


class Packages(Isolated):
    def test_only_declared_private_files_and_matching_native_manifests(self):
        entries = {
            "rust-quota": {"bin/example-offline-quota"},
            "cordis-minimal": {"script/plugin.mjs"},
            "usage-brief": {"bin/usage-brief-rust", "script/plugin.mjs", "ui/brief.html"},
        }
        self.assertEqual({p.name for p in self.packages.iterdir()}, set(entries))
        self.assertEqual(stat.S_IMODE(self.packages.stat().st_mode), 0o700)
        for name, inventory in entries.items():
            folder = self.packages / name
            package = json.loads((folder / "manifest.json").read_bytes())
            self.assertEqual((package["format"], package["id"]), (1, name))
            self.assertEqual(package["resources"], [
                {"path": path, "sha256": digest(folder / path)} for path in sorted(inventory)])
            self.assertEqual({str(p.relative_to(folder)) for p in folder.rglob("*") if p.is_file()},
                             inventory | {"manifest.json"})
            for path in [folder, *folder.rglob("*")]:
                self.assertFalse(path.is_symlink())
                mode = 0o700 if path.is_dir() or path.parent.name == "bin" else 0o600
                self.assertEqual(stat.S_IMODE(path.stat().st_mode), mode)
                if path.is_file():
                    self.assertEqual(path.stat().st_nlink, 1)
            for component in package["components"]:
                if component["runtime"] == "process_v1":
                    path = folder / component["entry"]
                    self.assertNotIn(os.fsencode(ROOT), path.read_bytes())
                    self.assertNotIn(os.fsencode(Path.home() / ".cargo"), path.read_bytes())
                    manifest = self.execute(path, dict(jsonrpc="2.0", id=1, method="manifest"))
                    self.assertEqual(manifest["result"], component["manifest"])

    def test_prebuilt_ts_needs_no_path_and_refuses_output_traversal(self):
        def run(output):
            return subprocess.run([sys.executable, "-B", BUILD, "--kind", "ts", "--output", output],
                                  cwd=self.home, env=dict(PATH="", HOME=self.home), timeout=10, capture_output=True)

        folder = self.home / "offline"
        self.assertEqual(run(folder).returncode, 0)
        for path in ("manifest.json", "script/plugin.mjs"):
            self.assertEqual(digest(folder / "cordis-minimal" / path),
                             digest(self.packages / "cordis-minimal" / path))
        link = self.home / "link"
        link.symlink_to(folder, target_is_directory=True)
        for path in (folder, "relative", self.home / "../escape", link / "escape"):
            self.assertNotEqual(run(path).returncode, 0)
        self.assertFalse((folder / "escape").exists())
        self.assertFalse((self.root / "escape").exists())

    def test_linked_or_modified_prebuilt_input_cannot_be_published(self):
        project = self.home / "examples"
        builder = project / "usage-brief/build.py"
        builder.parent.mkdir(parents=True)
        shutil.copyfile(BUILD, builder)
        shutil.copyfile(ROOT / "Cargo.toml", self.home / "Cargo.toml")
        source = project / "cordis-minimal"
        shutil.copytree(ROOT / "examples/cordis-minimal", source)
        entry = source / "plugin/plugin.mjs"
        original = self.home / "original.mjs"
        entry.rename(original)
        output = self.home / "out"
        for create in (lambda: entry.symlink_to(original), lambda: os.link(original, entry),
                       lambda: entry.write_bytes(original.read_bytes() + b"\n")):
            create()
            proc = subprocess.run([sys.executable, "-B", builder, "--kind", "ts", "--output", output],
                                  cwd=self.home, env={"PATH": ""}, timeout=10, capture_output=True)
            self.assertNotEqual(proc.returncode, 0)
            self.assertFalse(output.exists())
            entry.unlink()

    def test_sdk_reproduces_the_prebuilt_mixed_entry(self):
        node = cordis_assets.node24()
        if not (ROOT / "apps/web/node_modules/typescript").is_dir():
            self.skipTest("Install the locked TypeScript development dependency to check the source")
        source = BUILD.parent / "script"
        subprocess.run([node, ROOT / "packages/cordis-sdk/build.mjs", source / "index.mts",
                        "--check", source / "plugin"], env=dict(HOME=self.home, PATH=""),
                       cwd=self.home, check=True, timeout=30)

    def test_quota_stays_offline_and_distinguishes_zero(self):
        for limit, used, wanted, available, allowed in [(10, 4, 6, 6, True), (10, 4, 7, 6, False),
                                                         (0, 0, 1, 0, False), (3, 10, 1, 0, False)]:
            data = dict(limit=limit, used=used, requested=wanted)
            self.assertEqual(self.execute(self.quota, request("quota.check", data))["result"],
                             dict(available=available, allowed=allowed))
        for invalid in (-1, 0, 1.5, True, 2**53):
            data = dict(limit=10, used=1, requested=invalid)
            self.assertIn("error", self.execute(self.quota, request("quota.check", data)))
        self.assertFalse(any((self.home / self.quota.name).iterdir()))

    def test_old_host_cannot_authorize_native_consumer(self):
        for evidence in ({}, {"brief.show": {"id": "usage-brief-ts"}}):
            message = request("brief.report", {}, resolved=evidence)
            self.assertIn("confirm", self.execute(self.consumer, message)["error"]["message"])


class Bridge(Isolated):
    def rpc(self, method, params):
        index = self.pipe.start(method, params)
        response = self.pipe.read()
        self.assertEqual(response["id"], index)
        self.assertNotIn("error", response)
        return response["result"]

    def open_script(self, package):
        node = cordis_assets.node24()
        runtime = self.home / "runtime/cordis"
        cordis_assets.API["build"](runtime)
        folder = self.packages / package
        info = json.loads((folder / "manifest.json").read_bytes())
        script = next(c for c in info["components"] if c["runtime"] == "cordis")
        plugin = script["manifest"]
        self.plugin = plugin["id"]
        entry = folder / script["entry"]
        self.pipe = Pipe(node, runtime, self.home)
        self.addCleanup(self.pipe.__exit__, None, None, None)
        hello = dict(plugin=self.plugin, protocol=1, mode="service", sha256=digest(entry), features=FEATURES)
        self.assertEqual(self.rpc("hello", hello)["cordis"], "4.3.0")
        inject = {c["id"]: c.get("inject", []) for c in plugin["capabilities"]}
        self.revision = 1
        self.callbacks = 0
        mount = dict(ADDRESS, entry=str(entry), capabilities=list(inject), inject=inject, services=[], revision="1")
        self.assertEqual(self.rpc("mount", mount)["ready"], ["brief.help"])
        self.ledger = telemetry(self.root)

    def change(self, services):
        self.revision += 1
        ready = ["brief.show", "brief.help"] if SUMMARY in services else ["brief.help"]
        params = dict(ADDRESS, services=services, revision=str(self.revision))
        self.assertEqual(self.rpc("reconcile", params)["ready"], ready)

    def help_only(self):
        revision = str(self.revision)
        help_call = invoke_params(ADDRESS, "brief.help", {}, revision=revision)
        self.assertTrue(self.rpc("invoke", help_call)["message"])
        denied = invoke_params(ADDRESS, "brief.show", {}, revision=revision, services={SUMMARY: 1})
        index = self.pipe.start("invoke", denied)
        response = self.pipe.read()
        self.assertEqual(response["id"], index)
        self.assertEqual(response["error"]["data"]["code"], "capability_mismatch")

    def seed(self, **data):
        preview = self.execute(self.ledger, request("telemetry.ingest", data, "preview"))["result"]
        commit = request("telemetry.ingest", data, "apply")
        commit["params"]["preview"] = preview
        self.assertEqual(self.execute(self.ledger, commit)["result"], preview)
        self.assertEqual(preview["inserted"], sum(map(len, data.values())))

    def show(self, services, fail_quota=False):
        invoke = invoke_params(ADDRESS, "brief.show", {}, revision=str(self.revision),
                               services=dict.fromkeys(services, 1))
        index = self.pipe.start("invoke", invoke)
        for name in services:
            self.callbacks += 1
            ticket = self.pipe.read()
            data = {} if name == SUMMARY else {"limit": 1}
            self.assertEqual(ticket, dict(jsonrpc="2.0", id=f"cb:{self.callbacks}", method="call", params=dict(
                generation=ADDRESS["generation"], parent=invoke["call_id"], capability=name, input=data)))
            if name == QUOTA and fail_quota:
                self.pipe.send(callback_error(ticket, "unavailable"))
            else:
                saved = self.execute(self.ledger, request(name, data))["result"]
                self.pipe.send(reply(ticket, saved))
        response = self.pipe.read()
        self.assertEqual(response["id"], index)
        self.assertNotIn("synthetic-private", json.dumps(response))
        return response["result"]

    def report(self, services, expected, fail_quota=False):
        # Keep the Rust caller waiting until the actual TypeScript handler and
        # one or both actual ledger queries have finished on the same scope.
        evidence = {"brief.show": {"id": self.plugin, "injected": True}}
        process = subprocess.Popen([self.consumer], stdin=subprocess.PIPE, **self.options(self.consumer))
        try:
            process.stdin.write(line(request("brief.report", {}, resolved=evidence)))
            process.stdin.flush()
            self.assertTrue(select.select([process.stdout], [], [], 5)[0])
            ticket = json.loads(process.stdout.readline())
            self.assertEqual(ticket, dict(jsonrpc="2.0", id="child-1", method="host.call",
                                          params=dict(capability="brief.show", input={})))
            result = self.show(services, fail_quota)
            self.assertEqual(result, dict(requests=2, quota_percent=expected))
            output, log = process.communicate(line(reply(ticket, result)), timeout=5)
            self.assertEqual((process.returncode, log), (0, b""))
            report = json.loads(output)["result"]
            self.assertEqual((report["requests"], report["quota_percent"]), (2, expected))
            self.assertIn("未知" if expected is None else f"{expected}%", report["message"])
            self.assertNotIn("synthetic-private", report["message"])
        finally:
            if process.poll() is None:
                process.kill()
            process.communicate(timeout=5)

    def close_script(self):
        self.assertEqual(self.rpc("unmount", ADDRESS)["status"], "disposed")
        self.assertEqual(self.pipe.finish(), (0, b"", b""))

    def test_minimal_typescript_independent_help_and_live_summary(self):
        self.open_script("cordis-minimal")
        self.help_only()
        self.change([SUMMARY])
        self.assertEqual(self.show([SUMMARY]), {"requests": 0})
        self.close_script()

    def test_rust_to_ts_to_ledger_degradation_revocation_and_recovery(self):
        self.open_script("usage-brief")
        self.help_only()
        self.seed(records=rows())
        self.change([SUMMARY])
        self.report([SUMMARY], None)
        both = [SUMMARY, QUOTA]
        self.change(both)
        self.report(both, None)  # No saved observation.
        for percent in (0, 37.5):
            self.seed(observations=[observation(percent)])
            self.report(both, percent)
        self.report([SUMMARY], None)  # Not authorized on this call.
        self.report(both, None, fail_quota=True)
        self.change([QUOTA])
        self.help_only()
        self.change(both)
        self.report(both, 37.5)
        self.close_script()


class Installed(Isolated):
    def install(self, name):
        host = HOST(self.home, name, "standalone")
        host.env["AGENTDROME_NODE_BIN"] = str(host.root / "no-node")
        package = self.packages / name
        command = ("plugin", "package")
        static = host.json(*command, "inspect", package)
        plan = host.json(*command, "install", package)
        self.assertEqual((plan["id"], plan["action"], plan["sha256"]), (name, "install", static["sha256"]))
        self.assertEqual(host.json(*command, "list")["packages"], [])
        result = host.json(*command, "install", package, "--apply", "--trust", "--expect", plan["confirmation"])
        self.assertTrue(result["applied"])
        registered, = host.json(*command, "list")["packages"]
        self.assertEqual((registered["id"], registered["active"]["sha256"]), (name, plan["sha256"]))
        plugins = {plugin["manifest"]["id"]: plugin for plugin in host.json("plugin", "list")}
        components = json.loads((package / "manifest.json").read_bytes())["components"]
        for component in components:
            plugin = plugins[component["manifest"]["id"]]
            self.assertEqual((plugin["enabled"], plugin["grants"]), (False, []))
        if name != "rust-quota":
            host.env["AGENTDROME_NODE_BIN"] = cordis_assets.node24()
        for component in reversed(components):
            plugin = component["manifest"]["id"]
            host.json("plugin", "enable", plugin, "--apply")
            for cap in component["manifest"]["capabilities"]:
                host.json("plugin", "bind", cap["id"], plugin, "--instance", "default", "--apply")
        return host

    def seed_node(self, host, **data):
        ledger = host.home / "data/telemetry"
        self.assertTrue(ledger.resolve().is_relative_to(self.home))
        self.assertEqual(stat.S_IMODE(ledger.stat().st_mode), 0o700)
        message = request("telemetry.ingest", data, "apply")
        message["params"].update(node=host.id, local_node=host.id)
        env = dict(host.env, AGENTDROME_HOST=host.command[0], AGENTDROME_PLUGIN_DATA=ledger)
        result = subprocess.run([telemetry(self.root)], input=line(message), env=env,
                                cwd=host.root, capture_output=True, timeout=20, check=True)
        self.assertEqual(json.loads(result.stdout)["result"]["inserted"], sum(map(len, data.values())))

    def test_installed_examples(self):
        if not HOST:
            self.skipTest("Use --host-integration with a complete K02 distribution")
        rust = self.install("rust-quota")
        self.assertEqual(rust.invoke("quota.check", dict(limit=10, used=3, requested=7)),
                         dict(available=7, allowed=True))
        minimal = self.install("cordis-minimal")
        # Let the host create its private ledger directory before the
        # synthetic writer is started, and check an actual empty ledger.
        self.assertEqual(minimal.invoke("brief.show", app="demo"), {"requests": 0})
        self.seed_node(minimal, records=rows())
        self.assertEqual(minimal.invoke("brief.show", app="demo"), {"requests": 2})
        mixed = self.install("usage-brief")
        self.assertEqual(mixed.invoke("brief.show", app="demo"), dict(requests=0, quota_percent=None))
        self.seed_node(mixed, records=rows())
        self.assertIsNone(mixed.invoke("brief.report", app="demo")["quota_percent"])
        self.seed_node(mixed, observations=[observation(37.5)])
        report = mixed.invoke("brief.report", app="demo")
        self.assertEqual((report["requests"], report["quota_percent"]), (2, 37.5))
        self.assertNotIn("synthetic-private", json.dumps(report))
        mixed.json("plugin", "disable", "telemetry", "--apply")
        for name in ("brief.show", "brief.report"):
            route = mixed.json("plugin", "resolve", name, "--app", "demo")
            self.assertEqual(route["dependencies"]["status"], "waiting")
            mixed.invoke(name, app="demo", fail=True)
        self.assertTrue(mixed.invoke("brief.help", app="demo")["message"])
        mixed.json("plugin", "enable", "telemetry", "--apply")
        self.assertEqual(mixed.invoke("brief.report", app="demo"), report)


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("--bin", type=Path, help="Agentdrome host executable or its directory")
    parser.add_argument("--node")
    parser.add_argument("--require-node", action="store_true")
    parser.add_argument("--host-integration", action="store_true", help="Also install into three new local nodes")
    args, rest = parser.parse_known_args()
    BIN = args.bin
    cordis_assets.NODE = args.node
    cordis_assets.REQUIRE_NODE = args.require_node or args.host_integration
    if args.host_integration:
        sys.path.insert(0, str(ROOT / "tests/framework"))
        sys.argv = [sys.argv[0], *rest]
        import support
        BIN = BIN or support.BIN
        support.BIN = (BIN / "agentdrome" if BIN.is_dir() else BIN).resolve(strict=True)
        HOST = support.Host
    unittest.main(argv=[sys.argv[0], *rest])
