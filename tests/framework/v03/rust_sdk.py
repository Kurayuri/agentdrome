"""K01. Build a standalone SDK consumer and install two bare v1 binaries without Node."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from support import BIN, EXAMPLES, ROOT, Host

ODD, HELP, DOUBLE = "example.odd", "example.odd.help", "example.double"
CONSUMER, PROVIDER = "rust-odd", "minimal-rust"
PROGRAM = Path("minimal/agentdrome-example-rust")
LEGACY = None


def provider():
    if LEGACY is not None:
        inventory = json.loads((ROOT / "docs/v0.3/baseline-inventory.json").read_text())
        expected = inventory["programs"][str(Path("examples") / PROGRAM)]["sha256"]
        if hashlib.sha256(LEGACY.read_bytes()).hexdigest() != expected:
            raise ValueError("--legacy must match the frozen R01 example exactly")
        print(f"Using frozen {inventory['revision']} provider {expected}", flush=True)
        return LEGACY
    if EXAMPLES == ROOT / "examples":
        return BIN.with_name(PROGRAM.name)
    return EXAMPLES / PROGRAM


def build(folder):
    # Copy just the SDK, its contracts and workspace metadata. No host,
    # other plugins, Node toolchain, network access or shared target cache.
    shutil.copyfile(ROOT / "Cargo.toml", folder / "Cargo.toml")
    for path in map(Path, ("crates/contracts", "crates/plugin-sdk", "examples/rust-minimal")):
        shutil.copytree(ROOT / path / "src", folder / path / "src")
        shutil.copyfile(ROOT / path / "Cargo.toml", folder / path / "Cargo.toml")
    project = folder / "examples/rust-minimal"
    shutil.copyfile(ROOT / "examples/rust-minimal/Cargo.lock", project / "Cargo.lock")
    tools = folder / "tools"
    tools.mkdir()
    for name in ("cargo", "rustc", "rustdoc", "cc", "as", "ar", "ld"):
        program = shutil.which(name)
        if program:
            (tools / name).symlink_to(os.path.abspath(program))
    target = folder / "target"
    env = {key: os.environ[key] for key in ("HOME", "RUSTUP_HOME", "RUSTUP_TOOLCHAIN", "CARGO_HOME")
           if key in os.environ}
    env.update(PATH=str(tools), CARGO_TARGET_DIR=str(target), CARGO_PROFILE_DEV_DEBUG="0")
    subprocess.run(["cargo", "build", "--locked", "--offline", "--quiet"],
                   env=env, cwd=project, check=True, timeout=240)
    return target / "debug/agentdrome-example-odd"


class RustHost(Host):
    def run(self, *args, **kwargs):
        # Host.__init__ calls this for init, before the first service start.
        self.env["PATH"] = str(self.root / "no-tools")
        return super().run(*args, **kwargs)


class RustSdk(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.provider = provider().resolve(strict=True)
        tmp = tempfile.TemporaryDirectory()
        cls.addClassCleanup(tmp.cleanup)
        cls.consumer = build(Path(tmp.name))

    def test_new_sdk_requires_host_confirmation_only_for_injected_capabilities(self):
        # Emulate a v1 host that knows nothing about resolved[].injected.
        with tempfile.TemporaryDirectory() as home:
            env = dict(PATH="", HOME=home, AGENTDROME_HOME=home,
                       AGENTDROME_PLUGIN_DATA=home, AGENTDROME_HOST=str(BIN))
            for name, body in [(ODD, {"value": 20}), (HELP, {})]:
                call = dict(node="local", local_node="local", app="", instance="default",
                            role="standalone", phase="query", capability=name, input=body)
                frame = dict(jsonrpc="2.0", method="invoke", id=1, params=call)
                result = subprocess.run([self.consumer], env=env, cwd=home, check=True, timeout=5,
                                        text=True, input=json.dumps(frame) + "\n", capture_output=True)
                reply = json.loads(result.stdout)
                self.assertEqual(reply["id"], 1)
                if name == ODD:
                    self.assertIn("did not confirm", reply["error"]["message"])
                else:
                    self.assertIn(ODD, reply["result"]["usage"])

    def host(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        host = RustHost(tmp.name, "demo", "standalone")
        self.addCleanup(host.stop)
        self.assertIsNone(shutil.which("node", path=host.env["PATH"]))
        host.start()
        return host

    def install(self, host, program, plugin):
        # Pass a single file with no project or manifest alongside it.
        with tempfile.TemporaryDirectory() as stage:
            path = Path(stage) / "plugin"
            shutil.copyfile(program, path)
            path.chmod(0o700)
            digest = hashlib.sha256(path.read_bytes()).hexdigest()
            denied = host.run("plugin", "install", path, fail=True)
            self.assertIn("--trust", denied.stderr)
            info = host.json("plugin", "install", path, "--trust")
        self.assertEqual((info["builtin"], info["source"], info["execution"]),
                         (False, "installed", "process_v1"))
        self.assertEqual((info["enabled"], info["grants"]), (False, []))
        self.assertEqual((info["manifest"]["id"], info["manifest"]["protocol"]), (plugin, 1))
        installed = host.home / "installed" / digest
        self.assertEqual(hashlib.sha256(installed.read_bytes()).hexdigest(), digest)
        return info["manifest"]

    def test_prebuilt_v1_provider_needs_no_rebuild_or_new_fields(self):
        h = self.host()
        manifest = self.install(h, self.provider, PROVIDER)
        self.assertNotIn("inject", manifest["capabilities"][0])
        h.json("plugin", "enable", PROVIDER, "--apply")
        self.assertEqual(h.invoke(DOUBLE, {"value": 21}), {"doubled": 42})
        h.json("plugin", "disable", PROVIDER, "--apply")
        h.invoke(DOUBLE, {"value": 21}, fail=True)

    def test_binding_grants_and_dependency_recovery(self):
        h = self.host()
        manifest = self.install(h, self.consumer, CONSUMER)
        self.assertEqual(manifest["requires"], [DOUBLE])
        caps = {cap["id"]: cap for cap in manifest["capabilities"]}
        self.assertEqual(caps[ODD]["inject"], [DOUBLE])
        self.assertNotIn("inject", caps[HELP])
        h.invoke(HELP, fail=True)
        h.json("plugin", "enable", CONSUMER, "--apply")

        def waiting(reason):
            report = h.json("plugin", "resolve", ODD)
            self.assertEqual(report["selected"], CONSUMER)
            deps = report["dependencies"]
            self.assertEqual((deps["status"], deps["reason"]), ("waiting", reason))
            self.assertEqual([item["capability"] for item in deps["chain"]], [ODD, DOUBLE])
            self.assertIn("unavailable", h.invoke(ODD, {"value": 20}, fail=True))
            self.assertIn(ODD, h.invoke(HELP)["usage"])

        waiting("missing")
        self.install(h, self.provider, PROVIDER)
        h.json("plugin", "enable", PROVIDER, "--apply")
        waiting("forbidden")
        authorize = ["plugin", "authorize", CONSUMER]
        h.json(*authorize, "--allow", DOUBLE, "--apply")
        for name, plugin in ((DOUBLE, PROVIDER), (ODD, CONSUMER)):
            h.json("plugin", "bind", name, plugin, "--instance", "default", "--apply")
        h.stop()
        h.start()
        for name, plugin in ((DOUBLE, PROVIDER), (ODD, CONSUMER)):
            route = h.json("plugin", "resolve", name)
            self.assertEqual((route["via"], route["selected"]), ("binding", plugin))
            self.assertEqual(route["dependencies"]["status"], "ready")
        for value in (0, 20, 1_000_000):
            self.assertEqual(h.invoke(ODD, {"value": value}), {"odd": 2 * value + 1})
        h.invoke(ODD, {"value": 1_000_001}, fail=True)
        h.json(*authorize, "--apply")
        waiting("forbidden")
        h.json(*authorize, "--allow", DOUBLE, "--apply")
        h.json("plugin", "disable", PROVIDER, "--apply")
        waiting("missing")
        h.json("plugin", "enable", PROVIDER, "--apply")
        self.assertEqual(h.invoke(ODD, {"value": 20}), {"odd": 41})
        h.json("plugin", "disable", CONSUMER, "--apply")
        self.assertIn("unavailable", h.invoke(ODD, {"value": 20}, fail=True))
        h.invoke(HELP, fail=True)
        self.assertEqual(h.invoke(DOUBLE, {"value": 20}), {"doubled": 40})


if __name__ == "__main__":
    parser = argparse.ArgumentParser(add_help=False)
    parser.add_argument("--legacy", type=Path, help="R01 prebuilt minimal-rust executable")
    options, args = parser.parse_known_args()
    LEGACY = options.legacy
    unittest.main(argv=[sys.argv[0], *args])
