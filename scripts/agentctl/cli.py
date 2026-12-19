"""Command-line interface for local process management."""

import argparse
import http.client
import json
import subprocess
import sys

from . import (
    agy_app,
    agy_auth,
    agy_hub,
    agy_update,
    codex_app,
    codex_auth,
    codex_config,
    codex_daemon,
    codex_provider,
)


def _auth_cell(row):
    if row["target"] == "app" or row["status"] != "running":
        return "-"
    if "authenticated" not in row:
        return "check-failed"
    if not row.get("authenticated"):
        return "unauthenticated"
    account = row.get("authAccount")
    extra = (
        row.get("authPlan") or row.get("authType")
        if row["target"] == "daemon"
        else row.get("authSlot")
    )
    if account and extra:
        return f"{account} ({extra})"
    return account or extra or "ok"


def status(args):
    probes = {
        "daemon": lambda: codex_daemon.status(args.check),
        "app": agy_app.status,
        "hub": lambda: agy_hub.status(args.check),
    }
    targets = [args.target] if args.target else list(probes)
    rows = []
    failed = False
    for name in targets:
        try:
            row = probes[name]()
        except (
            OSError,
            ValueError,
            RuntimeError,
            subprocess.SubprocessError,
            http.client.HTTPException,
            KeyError,
        ) as exc:
            row = dict(
                product="codex" if name == "daemon" else "agy",
                target=name,
                status="unknown",
                message=str(exc),
            )
        failed |= row["status"] in ("unknown", "unhealthy", "unavailable")
        if args.check and name == "hub":
            failed |= not row.get("authenticated") or not row.get("models")
        if args.check and name == "daemon":
            failed |= row["status"] != "running" or (
                row.get("requiresOpenaiAuth") is not False and not row.get("authenticated")
            )
        rows.append(row)
    if args.json:
        print(json.dumps(rows[0] if args.target else rows, ensure_ascii=False, indent=2))
    elif args.target:
        for key, value in rows[0].items():
            if key == "authWarnings":
                if value:
                    print("authWarnings:")
                    for item in value:
                        print(f"  - {item}")
                continue
            print(f"{key:18} {value if value is not None else '-'}")
    else:
        if args.check:
            print(f"{'PRODUCT':10}{'TARGET':10}{'STATUS':15}{'VERSION':20}{'PID':10}{'PROXY':28}AUTH")
        else:
            print(f"{'PRODUCT':10}{'TARGET':10}{'STATUS':15}{'VERSION':20}{'PID':10}PROXY")
        for row in rows:
            if args.check:
                print(
                    f"{row['product']:<10}{row['target']:<10}{row['status']:<15}"
                    f"{row.get('version') or '-':<20}{row.get('pid') or '-':<10}"
                    f"{row.get('proxy') or '-':<28}{_auth_cell(row)}"
                )
            else:
                print(
                    f"{row['product']:<10}{row['target']:<10}{row['status']:<15}"
                    f"{row.get('version') or '-':<20}{row.get('pid') or '-':<10}{row.get('proxy') or '-'}"
                )
            if row.get("message"):
                print("  " + row["message"], file=sys.stderr)
            for warning in row.get("authWarnings") or []:
                print("  warning: " + warning, file=sys.stderr)
    return int(failed)


def auth(args):
    probes = {
        "codex": (codex_auth.status, codex_auth.format_text),
        "agy": (agy_auth.status, agy_auth.format_text),
    }
    selected = [args.auth_product] if args.auth_product else list(probes)
    rows = []
    failed = False
    for name in selected:
        fn, _ = probes[name]
        try:
            row = fn()
        except (
            OSError,
            ValueError,
            RuntimeError,
            subprocess.SubprocessError,
            http.client.HTTPException,
            KeyError,
        ) as exc:
            row = dict(product=name, authenticated=False, error=type(exc).__name__, warnings=[])
        failed |= not row.get("authenticated")
        rows.append(row)
    if args.json:
        print(json.dumps(rows[0] if args.auth_product else rows, ensure_ascii=False, indent=2))
    else:
        blocks = []
        for row in rows:
            if "error" in row and "activeAccount" not in row:
                blocks.append(f"{row['product'].upper()} Auth\n  Error:           {row['error']}")
            else:
                blocks.append(probes[row["product"]][1](row))
        print("\n\n".join(blocks))
    return int(failed)


def groups(parser, name):
    parser.set_defaults(show_help=parser.print_help)
    return parser.add_subparsers(dest=name)


def action(group, name, title, handler=None):
    parser = group.add_parser(name, help=title, description=title, allow_abbrev=False)
    if handler:
        parser.set_defaults(handler=handler)
    return parser


def add_status(group, check_help=None):
    parser = action(group, "status", "Show current status", status)
    parser.add_argument("--json", action="store_true", help="Print JSON")
    if check_help:
        parser.add_argument("--check", action="store_true", help=check_help)


def add_auth_status(group, product, title):
    parser = action(group, "status", title, auth)
    parser.add_argument("--json", action="store_true", help="Print JSON")
    parser.set_defaults(auth_product=product)
    return parser


def lifecycle(group, name, title, handler, *, proxy=False, app=False):
    parser = action(group, name, title, handler)
    updating = name == "update"
    parser.add_argument(
        "--dry-run",
        action="store_true",
        help=(
            "Fetch release metadata without downloading or installing the binary"
            if updating
            else "Preview without starting or stopping processes"
        ),
    )
    if proxy:
        proxy_group = parser.add_mutually_exclusive_group()
        proxy_group.add_argument(
            "--proxy",
            metavar="URL",
            help="Override proxy settings for this command (defaults to environment proxies or PROXY_URL)",
        )
        proxy_group.add_argument(
            "--no-proxy",
            action="store_true",
            help="Disable proxy settings for this command, ignoring environment proxies and PROXY_URL",
        )
    if app:
        parser.add_argument(
            "app_args", nargs=argparse.REMAINDER, help="Pass arguments to the desktop app after --"
        )
    return parser


def build_parser():
    parser = argparse.ArgumentParser(
        prog="agentctl",
        description="Manage Codex and Antigravity on this host",
        epilog="Try agentctl agy hub reload --dry-run",
    )
    parser.set_defaults(target=None, check=False, json=False, auth_product=None)
    products = groups(parser, "product")
    add_status(
        products,
        "Also check Codex daemon and AGY Hub sign-in state without sending inference requests",
    )
    auth_all = action(products, "auth", "Show login and authentication diagnostics", auth)
    auth_all.add_argument("--json", action="store_true", help="Print JSON")
    codex = groups(
        action(products, "codex", "Manage ChatGPT, the local daemon and its configuration"), "target"
    )
    app = groups(action(codex, "app", "ChatGPT desktop app"), "action")
    lifecycle(
        app, "start", "Connect to the local daemon and launch ChatGPT", codex_app.start, proxy=True, app=True
    )
    daemon = groups(action(codex, "daemon", "Manage the local Codex app-server"), "action")
    add_status(
        daemon,
        "Also check daemon sign-in state without refreshing tokens or sending inference requests",
    )
    for name, title in [
        ("start", "Start the daemon"),
        ("stop", "Stop the daemon"),
        ("reload", "Stop, enable remote control and start the daemon (interrupts tasks)"),
        ("restart", "Stop, enable remote control and run daemon restart (interrupts tasks)"),
    ]:
        lifecycle(daemon, name, title, codex_daemon.manage, proxy=name != "stop")
    codex_auth_group = groups(
        action(codex, "auth", "Inspect Codex login and authentication state"), "action"
    )
    add_auth_status(codex_auth_group, "codex", "Show Codex authentication diagnostics")
    config = groups(
        action(codex, "config", "Compare or align CLI and daemon feature flags for this directory"),
        "action",
    )
    codex_config.setup(action(config, "check", "Compare feature flags without making changes"), False)
    codex_config.setup(
        action(config, "align", "Align runtime flags for all clients sharing the daemon"), True
    )
    provider = groups(action(codex, "provider", "Manage Codex providers saved in cc-switch"), "action")
    codex_provider.setup(action(provider, "list", "List providers and their compatibility"), True)
    codex_provider.setup(action(provider, "switch", "Set the default provider for new threads"), False)

    agy = groups(action(products, "agy", "Manage the Antigravity desktop app and SSH Hub"), "target")
    app = groups(action(agy, "app", "Manage the local desktop app and its language server"), "action")
    add_status(app)
    lifecycle(app, "start", "Launch Antigravity", agy_app.start, proxy=True, app=True)
    stop = lifecycle(app, "stop", "Stop the desktop app and keep the SSH Hub running", agy_app.stop)
    stop.add_argument(
        "--all", action="store_true", help="Also stop the SSH Hub and interrupt remote tasks"
    )
    hub = groups(action(agy, "hub", "Manage the persistent SSH Hub independently of the app"), "action")
    add_status(
        hub,
        "Also check Hub sign-in and available models without sending an inference request",
    )
    agy_auth_group = groups(
        action(agy, "auth", "Inspect Antigravity login and authentication state"), "action"
    )
    add_auth_status(agy_auth_group, "agy", "Show Antigravity authentication diagnostics")
    lifecycle(
        hub,
        "start",
        "Reuse a healthy Hub or start the latest installed version",
        agy_hub.manage,
        proxy=True,
    )
    lifecycle(hub, "stop", "Stop the SSH Hub and interrupt remote tasks", agy_hub.manage)
    lifecycle(
        hub,
        "reload",
        "Restart with the latest installed version (interrupts remote tasks)",
        agy_hub.manage,
        proxy=True,
    )
    lifecycle(
        hub,
        "update",
        "Download the latest stable Hub on every run, including first install. "
        "Keep the running Hub online.",
        agy_update.update,
        proxy=True,
    )
    return parser


def main(argv=None):
    args = build_parser().parse_args(argv)
    if not hasattr(args, "handler"):
        args.show_help()
        return 0
    if getattr(args, "app_args", [])[:1] == ["--"]:
        args.app_args = args.app_args[1:]
    try:
        return args.handler(args)
    except KeyboardInterrupt:
        return 130
    except (OSError, ValueError, RuntimeError, subprocess.SubprocessError) as exc:
        if args.json:
            print(json.dumps({"error": str(exc)}, ensure_ascii=False))
        else:
            print(f"agentctl: {exc}", file=sys.stderr)
        if isinstance(exc, subprocess.CalledProcessError):
            return exc.returncode
        if isinstance(exc, FileNotFoundError):
            return 127
        return 2 if isinstance(exc, ValueError) else 1
