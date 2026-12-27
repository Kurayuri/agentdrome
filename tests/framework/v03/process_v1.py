"""Exercise hosted v1 callback failures with isolated executables and real CLI approval."""
from pathlib import Path
import subprocess
import sys
import time
import tempfile
import unittest

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from support import Host, until

DEADLINE = "--deadline" in sys.argv
if DEADLINE:
    sys.argv.remove("--deadline")


PROGRAM = '''#!/usr/bin/env python3
import json

def send(**fields):
    print(json.dumps(dict(jsonrpc="2.0", **fields)), flush=True)

frame = json.loads(input())
if frame["method"] == "manifest":
    send(id=1, result=MANIFEST)
    raise SystemExit

call = frame["params"]
if call["capability"] == "fixture.read":
    mode = call["input"].get("mode")
    if mode == "timeout":
        import os, time
        with open("calls", "a") as marker:
            print(os.getpid(), file=marker)
        time.sleep(120)
    elif mode == "emit":
        send(method="host.emit", params={"chunk":"unexpected"})
    elif mode == "wrong-id":
        send(id=19, result="discard")
    else:
        send(id=1, result=call["phase"])
elif call["phase"] == "preview":
    send(id=1, result={"reviewed":call["input"]})
else:
    # Ordinary callers cannot turn a grant for a single read into a parallel batch.
    send(id="batch", method="host.call_many",
         params={"capability":"fixture.read","inputs":[{},{}],"timeout_s":2})
    batch = json.loads(input())
    # After a dependency failure the caller can still request another read.
    replies = []
    for key, body in [("failed", call["input"]), (7, {})]:
        send(id=key, method="host.call", params={"capability":"fixture.read", "input":body})
        replies.append(json.loads(input()))
    send(id=1, result={"phase":call["phase"], "preview":call["preview"], "batch":batch, "replies":replies})
'''


def install(host, name, capability, effect, requires=()):
    manifest = {"id": name, "name": name, "version": "1", "protocol": 1,
                "requires": list(requires), "capabilities": [
                    {"id": capability, "effect": effect, "title": capability}]}
    program = host.root / name
    program.write_text(PROGRAM.replace("MANIFEST", repr(manifest)))
    program.chmod(0o700)
    host.json("plugin", "install", program, "--trust")
    host.json("plugin", "enable", name, "--apply")


class ProcessV1(unittest.TestCase):
    @unittest.skipUnless(DEADLINE, "run with --deadline for the real 90-second host timeout")
    def test_real_invocation_deadline_drops_the_process_once(self):
        with tempfile.TemporaryDirectory() as root:
            host = Host(root, "local", "standalone")
            install(host, "fixture-reader", "fixture.read", "read")
            start = time.monotonic()
            completed = subprocess.run(
                [*host.command, "invoke", "fixture.read", "--input", "-"],
                input='{"mode":"timeout"}', text=True, capture_output=True, timeout=110,
                env=host.env, cwd=host.root, check=False)
            self.assertGreaterEqual(time.monotonic() - start, 89)
            self.assertNotEqual(completed.returncode, 0)
            self.assertIn("plugin_timeout", completed.stderr)
            pid, = (host.home / "data/fixture-reader/calls").read_text().splitlines()
            until(lambda: not (Path("/proc") / pid).exists(), "timed out child to exit", seconds=3)
            self.assertEqual(host.invoke("fixture.read"), "query")

    def test_read_faults_reach_the_caller_as_correlated_v1_errors(self):
        folder = tempfile.TemporaryDirectory()
        self.addCleanup(folder.cleanup)
        host = Host(folder.name, "local", "standalone")
        install(host, "fixture-reader", "fixture.read", "read")
        install(host, "fixture-writer", "fixture.write", "write", ["fixture.read"])
        for mode, code, message in [
            ("emit", "invalid_request", "No streaming consumer"),
            ("wrong-id", "plugin_protocol", "Plugin returned an invalid or incomplete JSON-RPC frame"),
        ]:
            with self.subTest(mode=mode):
                body = {"mode": mode}
                self.assertIn(code, host.invoke("fixture.read", body, fail=True))
                result = host.invoke("fixture.write", body, apply=True)
                self.assertEqual(result, {
                    "phase": "apply", "preview": {"reviewed": body},
                    "batch": {"jsonrpc": "2.0", "id": "batch", "error": {
                        "code": -32001, "message": "Parallel refresh not permitted"}},
                    "replies": [
                        {"jsonrpc": "2.0", "id": "failed", "error": {"code": -32001, "message": message}},
                        {"jsonrpc": "2.0", "id": 7, "result": "query"},
                    ],
                })


if __name__ == "__main__":
    unittest.main()
