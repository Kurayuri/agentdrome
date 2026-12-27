#!/usr/bin/env python3
"""A synthetic native subscription and two inert clients for browser tests."""
import json
from pathlib import Path
import sys
import threading

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from probes import DRIVER, Subscription, detection, login


class BrowserSubscription(Subscription):
    def dispatch(self, method, params):
        if method == "account/rateLimits/read":
            with (root / "measurements").open("a") as ledger:
                print("quota", file=ledger)
        reply = super().dispatch(method, params)
        if method == "account/rateLimits/read" and (root / "low").is_file():
            reply["rateLimits"]["primary"]["usedPercent"] = 98
        return reply


if __name__ == "__main__":
    root = Path(sys.argv[1]).resolve(strict=True)
    assert root.name.startswith('agentdrome-browser-') and root.stat().st_mode & 0o077 == 0
    home = root / ".codex"
    report = detection()["report"]
    for name in ("mock-codex", "mock-lmfpd"):
        exe = root / name
        with exe.open("x") as file:
            file.write(DRIVER.replace("FIXTURE", repr(report)))
        exe.chmod(0o700)
    (root / "report.json").write_text(json.dumps(report))
    login(home)
    with BrowserSubscription(home) as fixture:
        worker = threading.Thread(target=fixture.serve_forever, args=(0.02,), daemon=True)
        worker.start()
        try:
            print("ready", flush=True)
            sys.stdin.read()
        finally:
            fixture.shutdown()
            worker.join(2)
        assert not fixture.errors
