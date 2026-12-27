"""Linux T02 acceptance using disposable homes, synthetic data and loopback only.

python3 -B tests/framework/v03/stress.py --bin /path/to/agentdrome -v

The full check always includes the first forbidden SSE block. --only selects
a single suite and --rounds may shorten a development run. A T02 report
requires all three suites and at least 100 uninterrupted fresh ledgers.
"""
import argparse
from pathlib import Path
import sys
import unittest


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bin", required=True, type=Path)
    parser.add_argument("--only", choices=["ledger", "stream", "faults"])
    parser.add_argument("--rounds", type=int, default=100, help="fresh-ledger iterations (default 100)")
    parser.add_argument("-v", "--verbose", action="store_true")
    args = parser.parse_args()
    if args.rounds < 1:
        parser.error("rounds must be positive")

    # The existing support module pins all fixtures to this exact executable.
    base = Path(__file__).resolve().parents[1]
    sys.path[:0] = [str(base), str(base / "stress")]
    sys.argv = [sys.argv[0], "--bin", str(args.bin.resolve(strict=True))]
    from gateway_filter_stream import GatewayFilterStream
    from stress_ledger import ConcurrentLedger
    from stress_faults import FilterFailures, GrantWithdrawal, WriteRecovery

    ConcurrentLedger.rounds = args.rounds
    GatewayFilterStream.check_limit = True
    cases = {"ledger": [ConcurrentLedger], "stream": [GatewayFilterStream],
             "faults": [FilterFailures, GrantWithdrawal, WriteRecovery]}
    suite = unittest.TestSuite()
    for name, group in cases.items():
        if args.only is None or name == args.only:
            for case in group:
                suite.addTests(unittest.defaultTestLoader.loadTestsFromTestCase(case))
    result = unittest.TextTestRunner(verbosity=2 if args.verbose else 1).run(suite)
    return 0 if result.wasSuccessful() and not result.skipped else 1


if __name__ == "__main__":
    raise SystemExit(main())
