import json
import math
import os
from pathlib import Path
import re
import subprocess
import sys

from .codex_daemon import socket_api


SHARED_FEATURES = (
    "api_key_model_discovery",
    "auth_elicitation",
    "code_mode_host",
    "mcp_oauth_refresh_coordination",
)


def fetch_features(client):
    remote = {}
    cursor = None
    seen = set()
    for _ in range(100):
        page = client.request("experimentalFeature/list", {"limit": 100, "cursor": cursor})
        if not isinstance(page, dict) or not isinstance(page.get("data"), list):
            raise RuntimeError("The daemon returned a malformed feature list")
        for feature in page["data"]:
            if (
                not isinstance(feature, dict)
                or not isinstance(feature.get("name"), str)
                or type(feature.get("enabled")) is not bool
            ):
                raise RuntimeError("A daemon feature lacks a name or a boolean state")
            remote[feature["name"]] = feature["enabled"]
        cursor = page.get("nextCursor")
        if cursor is None:
            return remote
        if not isinstance(cursor, str) or cursor in seen:
            raise RuntimeError("The daemon returned an invalid or repeated page cursor")
        seen.add(cursor)
    raise RuntimeError("The daemon feature list exceeded 100 pages. The check is incomplete.")


def align_features(client, local, names, assume_yes):
    actions = []
    print(
        "Aligning runtime flags with CONFIG affects every client sharing this daemon.\n"
        "Other clients may override these changes. The config file and daemon process are left in place.",
        file=sys.stderr,
    )
    for name in names:
        # Re-read before each prompt: another client may have changed the daemon.
        actual = fetch_features(client).get(name)
        expected = local.get(name)
        if actual is None or expected is None or actual == expected:
            continue
        if not assume_yes:
            while True:
                print(
                    f"{name}  daemon={str(actual).lower()} -> config={str(expected).lower()}  "
                    "Apply this change? [y/N/q] ",
                    end="",
                    file=sys.stderr,
                    flush=True,
                )
                answer = sys.stdin.readline()
                if not answer:
                    answer = "q"
                answer = answer.strip().lower()
                if answer in ("", "n", "no", "y", "yes", "q", "quit"):
                    break
                print("Enter y to apply, n to skip or q to quit.", file=sys.stderr)
            if answer in ("q", "quit"):
                actions.append({"name": name, "status": "cancelled"})
                print("Stopped. Changes already applied remain in effect.", file=sys.stderr)
                break
            if answer not in ("y", "yes"):
                actions.append({"name": name, "status": "skipped"})
                continue
        action = {"name": name, "before": actual, "requested": expected}
        try:
            response = client.request(
                "experimentalFeature/enablement/set", {"enablement": {name: expected}}
            )
            accepted = response.get("enablement") if isinstance(response, dict) else None
            if (
                not isinstance(accepted, dict)
                or type(accepted.get(name)) is not bool
                or accepted[name] != expected
            ):
                action.update(status="unsupported", message="The daemon rejected the runtime setting.")
            else:
                after = fetch_features(client).get(name)
                action["after"] = after
                if after == expected:
                    action.update(status="aligned", message="Verified the effective value.")
                else:
                    action.update(
                        status="ineffective",
                        message="The daemon accepted the request but the value still differs. Check overrides and other clients.",
                    )
        except (OSError, RuntimeError, ValueError) as exc:
            action.update(status="error", message=str(exc))
        actions.append(action)
        print(f"{name}: {action['message']}", file=sys.stderr)
    return actions


def setup(parser, align):
    parser.set_defaults(handler=run, align=align, yes=False)
    parser.epilog = (
        "The default scope covers four shared TUI flags. Exit codes are 0 for a match, "
        "1 for differences and 2 for missing flags or errors. "
        "This command never starts or restarts the daemon."
    )
    if align:
        parser.add_argument(
            "-y", "--yes", action="store_true", help="Apply changes without individual prompts"
        )
    parser.add_argument(
        "--all",
        action="store_true",
        help="Compare all flags, including those unrelated to TUI connections",
    )
    parser.add_argument("--json", action="store_true", help="Print JSON")
    parser.add_argument("--codex-bin", default="codex", help="Codex executable (default: codex)")
    parser.add_argument(
        "--socket", type=Path, help="Use this Unix socket instead of discovering the managed daemon"
    )
    parser.add_argument(
        "--timeout", type=float, default=10, help="Timeout in seconds per command or RPC (default: 10)"
    )
    parser.add_argument(
        "-c",
        "--config",
        action="append",
        default=[],
        metavar="KEY=VALUE",
        help="Simulate a TUI config override (repeatable)",
    )
    parser.add_argument("--enable", action="append", default=[], metavar="FEATURE")
    parser.add_argument("--disable", action="append", default=[], metavar="FEATURE")


def run(args):
    if not math.isfinite(args.timeout) or args.timeout <= 0:
        raise ValueError("--timeout must be finite and positive")

    def run_cli(arguments):
        result = subprocess.run(
            [args.codex_bin, *arguments],
            capture_output=True,
            text=True,
            timeout=args.timeout,
            check=False,
        )
        if result.returncode:
            raise RuntimeError(result.stderr.strip() or "Codex command failed")
        return result.stdout

    try:
        # Let Codex resolve defaults, config layers and requirements itself.
        # Keep the caller's cwd and CODEX_HOME rather than the script directory.
        flags = []
        for option, values in (
            ("-c", args.config),
            ("--enable", args.enable),
            ("--disable", args.disable),
        ):
            for value in values:
                flags.extend((option, value))
        local = {}
        for line in run_cli(["features", "list", *flags]).splitlines():
            match = re.fullmatch(r"\s*(\S+)\s+.+?\s+(true|false)\s*", line)
            if match:
                local[match[1]] = match[2] == "true"
        if not local:
            raise RuntimeError("Cannot parse the output of codex features list")

        module = socket_api()
        daemon = (
            {"socketPath": str(args.socket.expanduser().resolve())}
            if args.socket
            else module.managed_daemon_info(args.codex_bin, args.timeout)
        )
        actions = []
        with module.AppServerClient.connect(daemon["socketPath"], args.timeout) as client:
            remote = fetch_features(client)
            names = sorted(local.keys() | remote.keys()) if args.all else SHARED_FEATURES
            if args.align:
                # Only prompt for differences in the selected initial snapshot.
                candidates = [
                    name
                    for name in names
                    if name in local and name in remote and local[name] != remote[name]
                ]
                actions = align_features(client, local, candidates, args.yes)
                remote = fetch_features(client)

        names = sorted(local.keys() | remote.keys()) if args.all else SHARED_FEATURES
        rows = []
        for name in names:
            expected, actual = local.get(name), remote.get(name)
            status = (
                "missing"
                if expected is None or actual is None
                else "match" if expected == actual else "mismatch"
            )
            rows.append({"name": name, "config": expected, "daemon": actual, "status": status})
        missing = sum(row["status"] == "missing" for row in rows)
        differences = sum(row["status"] == "mismatch" for row in rows)
        failures = sum(action["status"] == "error" for action in actions)
        code = 2 if missing or failures else 1 if differences else 0
        report = {
            "scope": "all_features" if args.all else "tui_shared_features",
            "cwd": os.getcwd(),
            "codexHome": os.environ.get("CODEX_HOME", str(Path.home() / ".codex")),
            "cliVersion": run_cli(["--version"]).strip(),
            "socketPath": daemon["socketPath"],
            "features": rows,
            "differences": differences,
            "missing": missing,
            "exitCode": code,
        }
        if args.align:
            report["alignment"] = actions
        if args.json:
            print(json.dumps(report, ensure_ascii=False, indent=2))
        else:
            print(
                f"CLI  {report['cliVersion']}\nDirectory  {report['cwd']}\nCODEX_HOME  {report['codexHome']}\nSocket  {report['socketPath']}"
            )
            print("\nScope  " + ("All features" if args.all else "Four shared TUI flags"))
            print(f"{'FEATURE':40} {'CONFIG':8} {'DAEMON':8} RESULT")
            for row in rows:
                values = [
                    "missing" if row[key] is None else str(row[key]).lower()
                    for key in ("config", "daemon")
                ]
                label = {"match": "match", "mismatch": "mismatch", "missing": "missing field"}[
                    row["status"]
                ]
                print(f"{row['name']:40} {values[0]:8} {values[1]:8} {label}")
            print(
                f"\nDifferences {differences}   Missing {missing}. No config files were modified or services restarted."
            )
            print(
                "CONFIG includes defaults and overrides. DAEMON shows the effective values at the time of this query."
            )
        return code
    except (OSError, RuntimeError, ValueError, subprocess.TimeoutExpired) as exc:
        if args.json:
            print(json.dumps({"error": str(exc), "exitCode": 2}, ensure_ascii=False))
        else:
            print(f"Check failed: {exc}", file=sys.stderr)
        return 2
