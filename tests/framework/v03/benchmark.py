"""T01. Compare the frozen R01 and a trusted candidate release on one Linux host."""
import argparse
from datetime import datetime, timezone
import json
import os
from pathlib import Path
import platform
import sys
import tempfile
import time

FRAMEWORK = Path(__file__).resolve().parents[1]
sys.path[:0] = [str(FRAMEWORK), str(FRAMEWORK / "stress")]
import support
from benchmark_inputs import INVENTORY, cordis_package, describe, development, digest, environment, release


def options():
    parser = argparse.ArgumentParser(description=__doc__)
    which = parser.add_mutually_exclusive_group(required=True)
    which.add_argument("--candidate", type=Path, help="trusted Linux release .tar.gz")
    which.add_argument("--dev-bin", type=Path, help="one development host for harness validation only")
    parser.add_argument("--baseline", type=Path, help="frozen R01 .tar.gz")
    parser.add_argument("--candidate-sha256", help="expected SHA-256 from the release build")
    parser.add_argument("--cold", type=int, default=20)
    parser.add_argument("--warm", type=int, default=100)
    parser.add_argument("--output", required=True, type=Path, help="new JSON report")
    args = parser.parse_args()
    if not __debug__ or sys.platform != "linux" or platform.machine() != "x86_64":
        parser.error("Use Linux x86_64 with Python assertions enabled")
    if not os.getenv("AGENTDROME_NODE_BIN"):
        parser.error("Set AGENTDROME_NODE_BIN to a trusted local Node.js 24 executable")
    if min(args.cold, args.warm) < 1 or args.output.exists() or not args.output.parent.is_dir():
        parser.error("Use positive counts and a fresh output path in an existing directory")
    if args.dev_bin:
        if args.baseline or args.candidate_sha256:
            parser.error("Development mode cannot compare against a release")
    elif not args.baseline or not args.candidate_sha256 or args.cold < 20 or args.warm < 100:
        parser.error("Comparison requires --baseline, --candidate-sha256, >=20 cold and >=100 warm calls")
    return args


def benchmark(args, root):
    if args.dev_bin:
        builds = {"development": development(args.dev_bin.resolve(strict=True))}
    else:
        builds = {
            "baseline": release(root / "old", args.baseline, INVENTORY["archive_sha256"], candidate=False),
            "candidate": release(root / "new", args.candidate, args.candidate_sha256, candidate=True),
        }
    # Legacy fixtures resolve the executable directory at import time.
    support.BIN = next(iter(builds.values())).binary
    from benchmark_calls import MIGRATED, direct
    from benchmark_stream import measure_stream

    node = Path(os.environ["AGENTDROME_NODE_BIN"]).resolve(strict=True)
    machine = environment(node, root)
    package = cordis_package(node, root)
    results = {side: dict(package=describe(build), paths={}) for side, build in builds.items()}
    report = {
        "mode": "development-only" if args.dev_bin else "release-comparison",
        "environment": machine, "started_utc": datetime.now(timezone.utc).isoformat(),
        "cordis_entry_sha256": digest(package / "plugin.mjs"),
        "cordis_package_sha256": digest(package / "manifest.json"),
        "cold": args.cold, "warm": args.warm, "order": [], "results": results,
    }
    for side in builds:
        (root / side).mkdir(mode=0o700)
    for index, label in enumerate([*MIGRATED, "python-v1", "rust-v1", "cordis", "event-filter"]):
        # Alternate which release runs first to reduce systematic time-of-run bias.
        for side in reversed(builds) if index % 2 else builds:
            build = builds[side]
            if label == "cordis" and not build.candidate:
                continue
            print(f"Running {side} {label}", file=sys.stderr, flush=True)
            start = time.monotonic()
            support.BIN = build.binary
            host = support.Host(root / side, label, "standalone")
            host.env["AGENTDROME_SYNC_SECONDS"] = "0"
            try:
                if label == "event-filter":
                    data = measure_stream(host, build, args.cold, args.warm)
                else:
                    data = direct(host, build, label, node, package, args.cold, args.warm)
            finally:
                host.stop()
            results[side]["paths"][label] = data
            report["order"].append([side, label])
            print(f"Completed in {time.monotonic() - start:.1f} s", file=sys.stderr, flush=True)
    assert environment(node, root) == machine
    assert all(describe(build) == results[side]["package"] for side, build in builds.items())
    report["finished_utc"] = datetime.now(timezone.utc).isoformat()
    return report


def main():
    args = options()
    os.umask(0o077)
    with tempfile.TemporaryDirectory(prefix="agentdrome-t01-") as temp:
        result = benchmark(args, Path(temp).resolve())
    with args.output.open("x") as stream:
        print(json.dumps(result, indent=2, sort_keys=True), file=stream)
    print(f"Saved {result['mode']} report in {args.output}")


if __name__ == "__main__":
    main()
