"""Exercise a clean offline Cordis build and the real private Node 24 channel."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import runpy
import shutil
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

from cordis_pipe import FEATURES, exchange, frame, invoke_params


ROOT = Path(__file__).resolve().parents[3]
WORK = ROOT / "target/v03-cordis-assets"
API = runpy.run_path(str(ROOT / "scripts/cordis.py"))
NODE = None
REQUIRE_NODE = False


class Isolated(unittest.TestCase):
    def setUp(self):
        WORK.mkdir(parents=True, exist_ok=True)
        tmp = tempfile.TemporaryDirectory(dir=WORK.resolve())
        self.addCleanup(tmp.cleanup)
        self.directory = Path(tmp.name)
        self.output = self.directory / "runtime/cordis"


class Assets(Isolated):
    def test_production_files_without_node_or_a_package_manager(self):
        env = {"PATH": "", "HOME": str(self.directory)}
        cli = [sys.executable, "-B", str(ROOT / "scripts/cordis.py")]
        for action in ("build", "verify", "build"):
            subprocess.run([*cli, action, "--output", self.output], env=env,
                           cwd=self.directory, stdout=subprocess.PIPE, check=True)
        hashes = API["verify"](self.output)
        self.assertEqual((self.output / "SHA256SUMS").read_bytes(), (API["SOURCE"] / "SHA256SUMS").read_bytes())
        self.assertIn("bootstrap.mjs", hashes)
        for name, version in API["PACKAGES"].items():
            base = self.output / "node_modules" / name
            self.assertEqual(json.loads((base / "package.json").read_bytes())["version"], version)
            self.assertIn("Permission is hereby granted", (base / "LICENSE").read_text())
        for name in hashes:
            self.assertFalse(name.startswith("vendor/"))
            self.assertNotIn("/src/", name)
            self.assertNotIn(".bin/", name)
            self.assertFalse(name.endswith((".tgz", ".map", "/bin.js", ".cjs")))
        self.assertEqual(API["build"](self.output), self.output / "SHA256SUMS")

    def test_refuse_unknown_files_links_and_changed_bytes(self):
        API["build"](self.output)
        alias = self.directory / "linked-runtime"
        alias.symlink_to(self.output.parent, target_is_directory=True)
        with self.assertRaises(ValueError):
            API["verify"](alias / self.output.name)
        with self.assertRaises(ValueError):
            API["build"](alias / self.output.name)
        other = self.directory / "unrelated"
        other.write_bytes(b"keep")
        unknown = self.output / "untracked"
        unknown.write_bytes(other.read_bytes())
        with self.assertRaises(ValueError):
            API["build"](self.output)
        self.assertEqual(unknown.read_bytes(), b"keep")
        unknown.unlink()
        file = self.output / "bootstrap.mjs"
        original = file.read_bytes()
        file.write_bytes(original + b" ")
        with self.assertRaises(ValueError):
            API["verify"](self.output)
        file.unlink()
        file.symlink_to(other)
        with self.assertRaises(ValueError):
            API["build"](self.output)
        self.assertEqual(other.read_bytes(), b"keep")
        file.unlink()
        os.link(other, file)
        with self.assertRaises(ValueError):
            API["verify"](self.output)

    def test_archive_and_source_digests_checked_before_publication(self):
        source = self.directory / "copy"
        for original in API["source_files"]():
            target = source / original.relative_to(ROOT)
            target.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(original, target)
        copy = runpy.run_path(str(source / "scripts/cordis.py"))
        production = copy["SOURCE"] / "bootstrap.mjs"
        production.write_bytes(production.read_bytes() + b" ")
        with self.assertRaisesRegex(ValueError, "Runtime inputs changed"):
            copy["build"](self.output)
        self.assertFalse(self.output.exists())
        archive = next((copy["SOURCE"] / "vendor").glob("*.tgz"))
        archive.write_bytes(archive.read_bytes() + b" ")
        with self.assertRaisesRegex(ValueError, "archive digest"):
            copy["build"](self.output)
        self.assertFalse(self.output.exists())

    def test_only_the_builder_can_replace_a_pinned_previous_layout(self):
        for missing in [("events.mjs",), ("events.mjs", "calls.mjs")]:
            with self.subTest(missing=missing):
                self.check_previous_layout(missing)

    def check_previous_layout(self, missing):
        API["build"](self.output)
        # A self-consistent smaller tree is not enough. Exercise the layout
        # pin independently of repository history in unpacked source releases.
        old = API["checksums"](API["assets"]())
        for resource in missing:
            del old[resource]
            (self.output / resource).unlink()
        inventory = API["encode"](old)
        (self.output / "SHA256SUMS").write_bytes(inventory)
        with self.assertRaises(ValueError):
            API["build"](self.output)
        pin = hashlib.sha256(inventory).hexdigest()
        with patch.dict(API["build"].__globals__, PREVIOUS_LAYOUTS={pin}):
            with self.assertRaises(ValueError):
                API["verify"](self.output)
            bootstrap = self.output / "bootstrap.mjs"
            original = bootstrap.read_bytes()
            bootstrap.write_bytes(original + b" ")
            with self.assertRaises(ValueError):
                API["build"](self.output)
            bootstrap.write_bytes(original)
            API["build"](self.output)
        self.assertTrue(set(missing) <= API["verify"](self.output).keys())


ADDRESS = {"app": "demo", "instance": "default", "generation": "1"}


def invoke(target=ADDRESS, value=None, capability="test.read"):
    return "invoke", invoke_params(target, capability, value)


def node24():
    binary = NODE or shutil.which("node")
    if binary:
        binary = str(Path(binary).resolve())
        version = subprocess.run([binary, "--version"], timeout=5, capture_output=True, env={})
        if not version.returncode and version.stdout.startswith(b"v24."):
            return binary
    if REQUIRE_NODE:
        raise RuntimeError("Cordis integration requires a local Node.js 24")
    raise unittest.SkipTest("No local Node.js 24")


class Bridge(Isolated):
    @classmethod
    def setUpClass(cls):
        cls.node = node24()

    def setUp(self):
        super().setUp()
        API["build"](self.output)
        self.entry = self.directory / "plugin.mjs"

    def hello(self, source, mode="service"):
        self.entry.write_text(source)
        sha = hashlib.sha256(self.entry.read_bytes()).hexdigest()
        return "hello", {"plugin": "test", "protocol": 1, "sha256": sha, "mode": mode, "features": FEATURES}

    def mount(self, target=ADDRESS, **extra):
        return "mount", {**target, "entry": str(self.entry), "capabilities": ["test.read"], **extra}

    def exchange(self, *calls, tail=b"", status=0):
        replies = exchange(self.node, self.output, self.directory, calls, tail, status)
        self.assertEqual([row["id"] for row in replies],
                         [*range(1, len(calls) + 1), *([None] if tail else [])])
        for reply in replies:
            self.assertEqual(reply["jsonrpc"], "2.0")
            self.assertNotEqual("result" in reply, "error" in reply)
        return replies

    def test_real_cordis_scopes_reuse_module_but_not_events_or_effects(self):
        source = """
import { appendFileSync } from 'node:fs'
import { setTimeout } from 'node:timers/promises'
const audit = event => appendFileSync('seen', event + '\\n')
audit('import')
console.log('synthetic-private')
export function apply(ctx) {
  let calls = 0, ready = false
  const key = [ctx.ad.app, ctx.ad.instance, ctx.ad.generation].join('/')
  ctx.on('sample', () => { calls++ })
  ctx.effect(async () => {
    await setTimeout(5)
    ready = true
    audit('start:' + key)
    return async () => { await setTimeout(5); audit('end:' + key) }
  })
  ctx.ad.handle('test.read', (input, call) => {
    ctx.emit('sample')
    return { calls, ready, key, input, live: !call.signal.aborted, mode: ctx.ad.mode }
  })
  return () => audit('returned:' + key)
}"""
        hello = self.hello(source)
        second = dict(ADDRESS, app="other")
        third = dict(ADDRESS, instance="other")
        replaced = dict(ADDRESS, generation="18446744073709551615")
        replies = self.exchange(
            hello, self.mount(), self.mount(second), self.mount(third),
            invoke(value={"x": 1}), invoke(second), invoke(third), invoke(),
            ("unmount", ADDRESS), invoke(), self.mount(), self.mount(replaced),
            invoke(), invoke(replaced), invoke(second), ("unmount", replaced))
        self.assertEqual(replies[0]["result"], dict(hello[1], node_major=24, cordis="4.3.0"))
        self.assertEqual(replies[1]["result"], dict(ADDRESS, plugin="test", sha256=hello[1]["sha256"],
                         capabilities=["test.read"], status="ready"))
        self.assertEqual(replies[4]["result"], dict(calls=1, ready=True, key="demo/default/1",
                         input={"x": 1}, live=True, mode="service"))
        self.assertEqual([replies[i]["result"]["calls"] for i in (5, 6, 7, 13, 14)], [1, 1, 2, 1, 2])
        self.assertEqual(replies[8]["result"], dict(ADDRESS, status="disposed", plugin="test"))
        for i in (9, 10, 12):
            self.assertEqual(replies[i]["error"]["data"]["code"], "stale_generation")
        self.assertEqual(replies[15]["result"], dict(replaced, status="disposed", plugin="test"))
        seen = (self.directory / "seen").read_text().splitlines()
        expected = ["import"]
        for target in [ADDRESS, second, third, replaced]:
            key = "/".join(target.values())
            expected.extend(f"{event}:{key}" for event in ["start", "end", "returned"])
        self.assertCountEqual(seen, expected)
        self.assertLess(seen.index("end:demo/default/1"), seen.index("start:demo/default/" + replaced["generation"]))

    def test_no_entry_execution_before_approval_and_digest_check(self):
        hello = self.hello("import { writeFileSync } from 'node:fs'; writeFileSync('unexpected','1')")
        replies = self.exchange(self.mount(), ("hello", dict(hello[1], protocol=2)),
                                ("hello", dict(hello[1], sha256="")), hello, hello,
                                self.mount(capabilities=[]), self.mount(plugin="other"))
        self.assertEqual([reply["error"]["data"]["code"] for reply in replies if "error" in reply],
                         ["invalid_state", "incompatible_runtime", "identity_mismatch", "invalid_state",
                          "capability_mismatch", "invalid_params"])
        linked = self.entry.with_name("link.mjs")
        linked.symlink_to(self.entry)
        self.assertEqual(self.exchange(hello, self.mount(entry=str(linked)))[1]["error"]["data"]["code"],
                         "entry_mismatch")
        self.entry.write_text(self.entry.read_text() + "\n")
        replies = self.exchange(hello, self.mount(), self.mount(entry=str(linked)))
        for reply in replies[1:]:
            self.assertEqual(reply["error"]["data"]["code"], "entry_mismatch")
        self.assertFalse((self.directory / "unexpected").exists())

    def test_repeated_activation_releases_effects_and_disallows_stale_calls(self):
        source = """
let live = 0, imports = 0
export function apply(ctx) {
  const activation = ++imports
  ctx.effect(() => { live++; return () => { live-- } })
  let messages = 0
  ctx.on('ledger', () => { messages++ })
  ctx.ad.handle('test.read', () => {
    ctx.emit('ledger')
    return { activation, live, messages }
  })
}"""
        calls = [self.hello(source)]
        for generation in range(1, 101):
            current = dict(ADDRESS, generation=str(generation))
            old = dict(ADDRESS, generation=str(generation - 1))
            calls.extend([self.mount(current), invoke(old), invoke(current), ("unmount", current)])
        replies = self.exchange(*calls)
        for i in range(100):
            ready, stale, accepted, disposed = replies[4 * i + 1:4 * i + 5]
            self.assertEqual(ready["result"]["status"], "ready")
            self.assertEqual(stale["error"]["data"]["code"], "stale_generation")
            self.assertEqual(accepted["result"], dict(activation=i + 1, live=1, messages=1))
            self.assertEqual(disposed["result"]["status"], "disposed")

    def test_bad_result_is_not_replayed_and_next_request_still_works(self):
        source = """
export function apply(ctx) {
  let count = 0
  ctx.ad.handle('test.read', input => {
    count++
    if (input === 'big') return 'x'.repeat(8 * 1024 * 1024)
    if (input === 'invalid') return { value: undefined }
    return count
  })
}"""
        replies = self.exchange(self.hello(source), self.mount(), invoke(value="big"), invoke(value="invalid"),
                                ("invoke", dict(invoke()[1], app="demo", plugin="other")),
                                ("call", {}), invoke())
        self.assertEqual([reply["error"]["data"]["code"] for reply in replies[2:-1]],
                         ["size_limit", "invoke_failed", "invalid_params", "method_not_found"])
        self.assertEqual(replies[-1]["result"], 3)

    def test_actual_handlers_must_match_manifest_and_async_activation_must_finish(self):
        for setup, code in [
            ("", "capability_mismatch"),
            ("ctx.ad.handle('other', () => 1)", "capability_mismatch"),
            ("ctx.ad.handle('test.read', () => 1); ctx.ad.handle('test.read', () => 2)", "capability_mismatch"),
            ("ctx.ad.handle('test.read', () => 1); ctx.effect(async () => { throw Error('synthetic-private') })",
             "startup_failed"),
        ]:
            with self.subTest(setup=setup):
                source = "export function apply(ctx) {" + setup + "}"
                replies = self.exchange(self.hello(source), self.mount(), invoke())
                self.assertEqual(replies[1]["error"]["data"]["code"], code)
                self.assertEqual(replies[2]["error"]["data"]["code"], "stale_generation")

    def test_failure_and_cleanup_errors_are_sanitized(self):
        source = """
export function apply(ctx) {
  function fail() { throw Error('synthetic-private') }
  ctx.ad.handle('test.read', input => input ? fail() : ctx.ad.mode)
  ctx.effect(() => fail)
}"""
        replies = self.exchange(self.hello(source, "cli"), self.mount(), invoke(), invoke(value=True),
                                invoke(capability="test.other"), ("unmount", ADDRESS))
        self.assertEqual(replies[2]["result"], "cli")
        self.assertEqual([r["error"]["data"]["code"] for r in replies[3:]],
                         ["invoke_failed", "capability_mismatch", "cleanup_failed"])

    def test_malformed_unterminated_and_oversize_input(self):
        for bad, code in [(b"{\n", "parse_error"), (b"{}", "parse_error"),
                          (b"\xff\n", "parse_error"), (b"{}\n", "invalid_request"),
                          (b" " * (8 * 1024 * 1024) + b"\n", "size_limit")]:
            with self.subTest(length=len(bad)):
                reply, = self.exchange(tail=bad, status=1)
                self.assertEqual(reply["error"]["data"]["code"], code)
        hello = self.hello("export function apply() {}")
        _, bad = self.exchange(hello, tail=frame(1, *self.mount()), status=1)
        self.assertEqual(bad["error"]["data"]["code"], "invalid_request")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(add_help=False)
    parser.add_argument("--node")
    parser.add_argument("--require-node", action="store_true")
    args, rest = parser.parse_known_args()
    NODE = args.node
    REQUIRE_NODE = args.require_node
    unittest.main(argv=[sys.argv[0], *rest])
