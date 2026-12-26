"""Optional 50,001-row maintenance regression in a disposable local ledger.

Run python3 -B tests/framework/stress/retention.py --bin /path/to/agentdrome
"""
import tempfile
import time

from collector import LargeHost, sessions

DAY = 86400
START = 1700000000 // DAY * DAY
COUNT = 50001


def run(host):
    sessions(host, count=COUNT)
    host.invoke("pricing.save", {"model": "fixture", "input": "1", "output": "2",
                                 "cache_read": "0.25"}, apply=True)
    host.start()
    while True:
        lane = host.invoke("telemetry.sync", {"quota": False}, app="codex", apply=True)["usage"]
        print("sync", lane["records"], lane["has_more"], flush=True)
        if not lane["has_more"]:
            break
        assert lane["records"] > 0

    def scope(start, end):
        return ("ledger", "maintain", "--mode", "compact", "--node-id", host.id,
                "--app", "codex", "--channel", "sessions", "--from", str(start),
                "--to", str(end), "--retain-days", "90")

    before = host.invoke("telemetry.summary")
    assert before["requests"] == COUNT
    rejected = host.json(*scope(START, START + 2 * DAY))["result"]
    assert not rejected["safe"] and rejected["reason"] == "too_many_rows"
    assert host.invoke("telemetry.summary") == before
    print("refused oversized selection", rejected["details"], flush=True)
    for day in (START, START + DAY):
        started = time.monotonic()
        preview = host.json(*scope(day, day + DAY))
        review = preview["result"]
        assert review["safe"] and not review["verified"] and review["rollups"] == 1
        assert review["before"] == review["after"]
        print("preview", review["details"], round(time.monotonic() - started, 1), "s", flush=True)
        started = time.monotonic()
        committed = host.json("confirm", preview["operation_id"])["result"]
        assert committed["verified"] and committed["receipt"] == review["receipt"]
        print("committed", committed["details"], round(time.monotonic() - started, 1), "s", flush=True)
        assert host.invoke("telemetry.summary") == before
        host.stop()
        host.start()
    assert host.invoke("telemetry.summary") == before
    assert host.invoke("telemetry.summary", {"kind": "detail"})["requests"] == 0
    assert len(host.invoke("telemetry.history")["records"]) == 2
    assert host.invoke("telemetry.export", {"limit": 1})["schema"] == 3
    print("PASS", COUNT, "details compressed, two daily rows and original totals verified", flush=True)


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as root:
        local = LargeHost(root, "maintenance", "standalone")
        try:
            run(local)
        finally:
            local.stop()
