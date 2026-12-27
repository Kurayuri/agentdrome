"""Replay R01 against an unpacked Linux release. No real home or upstream is used."""
import argparse
import hashlib
import json
from pathlib import Path
import sys
import tempfile


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bin", type=Path, required=True, help="extracted agentdrome binary")
    parser.add_argument("--seed", type=Path, help="new private directory to retain the offline hub and node")
    parser.add_argument("--benchmark", action="store_true", help="also use loopback and strace")
    parser.add_argument("--cold", type=int, default=20, help="CLI samples per operation")
    parser.add_argument("--warm", type=int, default=100, help="service samples per operation")
    parser.add_argument("--output", type=Path, help="also save the sanitized report in a new file")
    args = parser.parse_args()
    if not __debug__ or min(args.cold, args.warm) < 1:
        parser.error("Enable Python assertions and use positive sample counts")

    # The Linux harness consumes "--bin PATH" on import. Also support --bin=PATH.
    sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
    import support
    support.BIN = args.bin.resolve(strict=True)
    import baseline_bench
    from baseline_seed import VECTORS, seed

    if not (support.BIN.parent / "examples/minimal/python.py").is_file():
        parser.error("Use --bin PATH pointing at a complete extracted release")
    with tempfile.TemporaryDirectory() as temp:
        root = Path(temp)
        report = {
            "binary_sha256": hashlib.sha256(support.BIN.read_bytes()).hexdigest(),
            "vectors_sha256": hashlib.sha256(VECTORS.read_bytes()).hexdigest(),
            "offline": seed(args.seed.resolve() if args.seed else root / "seed"),
        }
        if args.benchmark:
            report["measurements"] = baseline_bench.run(root, args.cold, args.warm)
    output = json.dumps(report, sort_keys=True, indent=2)
    if args.output:
        with args.output.open("x") as stream:
            print(output, file=stream)
    print(output)


if __name__ == "__main__":
    main()
