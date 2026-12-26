"""Optional long regression. Uses disposable homes, real scanners and local IPC."""
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import time

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from replacement import sessions
from support import BIN, Host


class LargeHost(Host):
    def run(self, *args, stdin=None, fail=False):
        result = subprocess.run([*self.command, *args], cwd=self.root, input=stdin,
                                env=self.env, capture_output=True, text=True, timeout=360)
        if (result.returncode == 0) == fail:
            raise AssertionError((args[0], result.returncode, result.stderr[:400]))
        return result


def exercise(h, count):
    sessions(h, count=count)
    h.json("plugin", "install", BIN.with_name("agentdrome-usage-rescan"),
           "--trust", "--allow", "runtime.transcripts")
    h.invoke("pricing.save", {"model":"fixture","input":"1","output":"2",
                              "cache_read":"0.25"}, apply=True)
    def sync():
        total = 0
        while True:
            lane = h.invoke("telemetry.sync", {"quota":False}, app="codex", apply=True)["usage"]
            total += lane["records"]
            print("sync", total, "has_more", lane["has_more"], flush=True)
            if not lane["has_more"]:
                return total
            assert lane["records"] > 0

    h.start()
    assert sync() == count
    before = h.invoke("telemetry.summary", {"app":"codex"})
    assert before["requests"] == count
    previous = 0
    while True:
        start = time.monotonic()
        op = h.json("plugin", "bind", "usage.collect", "usage-rescan", "--app", "codex")
        review = op["result"]["review"]
        print("preflight",review["records"],"in",round(time.monotonic()-start,1),"s",flush=True)
        assert previous < review["records"] <= count, review
        if review.get("continuable") is not True:
            break
        assert review["safe"] is False and review["complete"] is False
        if not previous:
            h.stop()
            h.start()
        previous = review["records"]
    assert review["records"] == count and review["safe"] and review["complete"], review
    assert review["comparison"]["native_matches"] == count
    assert h.invoke("telemetry.summary",{"app":"codex"}) == before
    start = time.monotonic()
    approved = h.json("confirm", op["operation_id"])
    print("confirmed independently in",round(time.monotonic()-start,1),"s",flush=True)
    assert approved["result"] == op["result"]
    assert sync() == count
    assert sync() == 0
    assert h.invoke("telemetry.summary", {"app":"codex"}) == before
    print("PASS",count,"events retained, original totals unchanged",flush=True)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as folder:
        host = LargeHost(folder, "review", "standalone")
        try:
            exercise(host, 40001)
        finally:
            host.stop()
