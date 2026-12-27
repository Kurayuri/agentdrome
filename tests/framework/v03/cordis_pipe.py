"""A small interactive host for private Cordis protocol fixtures."""
import json
import os
import select
import subprocess
import time
import uuid


FEATURES = ["call", "cancel"]


def invoke_params(target, capability, value, **extra):
    return {**target, "capability": capability, "input": value, "call_id": str(uuid.uuid4()),
            "phase": "query", "remaining_ms": 10_000, "services": {}, **extra}


def frame(index, method, params):
    return json.dumps({"jsonrpc": "2.0", "id": index, "method": method, "params": params}).encode() + b"\n"


class Pipe:
    def __init__(self, node, runtime, directory):
        self.process = subprocess.Popen([node, runtime / "bootstrap.mjs"], cwd=directory,
                                        env={"HOME": str(directory), "PATH": ""},
                                        stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        self.serial = 0
        self.buffer = bytearray()

    def __enter__(self):
        return self

    def __exit__(self, *_):
        if self.process.poll() is None:
            self.process.kill()
        self.process.wait(timeout=5)
        self.process.__exit__(None, None, None)

    def send(self, message):
        self.process.stdin.write(json.dumps(message).encode() + b"\n")
        self.process.stdin.flush()

    def start(self, method, params):
        self.serial += 1
        self.process.stdin.write(frame(self.serial, method, params))
        self.process.stdin.flush()
        return self.serial

    def read(self, timeout=5):
        deadline = time.monotonic() + timeout
        while b"\n" not in self.buffer:
            stream = self.process.stdout
            wait = max(0, deadline - time.monotonic())
            if not select.select([stream], [], [], wait)[0]:
                raise TimeoutError("Cordis bridge reply timed out")
            chunk = os.read(stream.fileno(), 65536)
            if not chunk:
                raise EOFError("Cordis bridge closed before its reply")
            self.buffer.extend(chunk)
        line, _, self.buffer = self.buffer.partition(b"\n")
        return json.loads(line)

    def finish(self, tail=b""):
        output, stderr = self.process.communicate(tail, timeout=5)
        return self.process.returncode, bytes(self.buffer) + output, stderr


def exchange(node, runtime, directory, calls, tail=b"", status=0):
    with Pipe(node, runtime, directory) as pipe:
        replies = []
        for method, params in calls:
            pipe.start(method, params)
            replies.append(pipe.read())
        code, output, stderr = pipe.finish(tail)
        if code != status or b"synthetic-private" in stderr:
            raise AssertionError(f"Bad Cordis exit or log, status {code}")
        if tail:
            replies.append(json.loads(output))
        elif output:
            raise AssertionError("Unexpected extra Cordis replies")
        if "synthetic-private" in json.dumps(replies):
            raise AssertionError("Unexpected diagnostic disclosure")
        return replies
