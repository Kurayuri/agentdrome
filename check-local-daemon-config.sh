#!/bin/sh
# Feature comparison and optional runtime alignment; requires Python 3 and
# adjacent codex-sock-cli.py. Keep stdin available for confirmation prompts.
set -eu
SCRIPT_DIRECTORY=$(CDPATH= cd -- "$(dirname -- "$0")" && pwd -P)
exec python3 -B -c "$(cat <<'PY'
import argparse
import importlib.util
import json
import math
import os
from pathlib import Path
import re
import subprocess
import sys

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
            raise RuntimeError("daemon 返回的 feature 列表格式无效")
        for feature in page["data"]:
            if (not isinstance(feature, dict) or not isinstance(feature.get("name"), str)
                    or type(feature.get("enabled")) is not bool):
                raise RuntimeError("daemon 返回的 feature 缺少名称或布尔状态")
            remote[feature["name"]] = feature["enabled"]
        cursor = page.get("nextCursor")
        if cursor is None:
            return remote
        if not isinstance(cursor, str) or cursor in seen:
            raise RuntimeError("daemon 返回无效或重复的分页游标")
        seen.add(cursor)
    raise RuntimeError("daemon 的 feature 列表超过 100 页，检查未完成")


def align_features(client, local, names, assume_yes):
    actions = []
    print("将 daemon 的运行时开关对齐到本次 CONFIG 值；影响共享该 daemon 的客户端。\n"
          "不写配置文件、不重启；其他客户端仍可能再次覆盖。", file=sys.stderr)
    for name in names:
        # Re-read before each prompt: another client may have changed the daemon.
        actual = fetch_features(client).get(name)
        expected = local.get(name)
        if actual is None or expected is None or actual == expected:
            continue
        if not assume_yes:
            while True:
                print(f"{name}: daemon={str(actual).lower()} → config={str(expected).lower()}，"
                      "是否对齐？[y/N/q] ", end="", file=sys.stderr, flush=True)
                answer = sys.stdin.readline()
                if not answer:
                    answer = "q"
                answer = answer.strip().lower()
                if answer in ("", "n", "no", "y", "yes", "q", "quit"):
                    break
                print("请输入 y（对齐）、n（跳过）或 q（停止对齐）。", file=sys.stderr)
            if answer in ("q", "quit"):
                actions.append({"name": name, "status": "cancelled"})
                print("已停止对齐，保留已完成的修改。", file=sys.stderr)
                break
            if answer not in ("y", "yes"):
                actions.append({"name": name, "status": "skipped"})
                continue
        action = {"name": name, "before": actual, "requested": expected}
        try:
            response = client.request("experimentalFeature/enablement/set", {"enablement": {name: expected}})
            accepted = response.get("enablement") if isinstance(response, dict) else None
            if not isinstance(accepted, dict) or type(accepted.get(name)) is not bool or accepted[name] != expected:
                action.update(status="unsupported", message="daemon 未接受此项运行时设置，不支持通过此接口对齐")
            else:
                after = fetch_features(client).get(name)
                action["after"] = after
                if after == expected:
                    action.update(status="aligned", message="已回读确认有效值一致")
                else:
                    action.update(status="ineffective", message="请求已接受，但有效值未对齐；可能受显式配置保护或被其他客户端覆盖")
        except (OSError, RuntimeError, ValueError) as exc:
            action.update(status="error", message=str(exc))
        actions.append(action)
        print(f"{name}: {action['message']}", file=sys.stderr)
    return actions


def main():
    directory = Path(sys.argv[1])
    parser = argparse.ArgumentParser(
        prog="check-local-daemon-config.sh",
        description="比较当前目录下 Codex 配置的有效 feature 与运行中 daemon；可选运行时对齐。",
        epilog="默认检查 TUI 的四个共享开关，不比较完整 config 或已有会话配置。"
               "退出码：0 一致；1 存在差异；2 检查/对齐请求失败或缺少字段。"
               "依赖同目录的 codex-sock-cli.py。不会启动或重启 daemon。",
    )
    parser.add_argument("--all", action="store_true", help="比较全部 feature（差异不一定阻止 TUI 连接）")
    parser.add_argument("--align", action="store_true", help="逐项确认，将检查范围内的差异对齐到 CONFIG；配合 --all 处理全部 feature")
    parser.add_argument("-y", "--yes", action="store_true", help="配合 --align，跳过逐项确认")
    parser.add_argument("--json", action="store_true", help="输出 JSON")
    parser.add_argument("--codex-bin", default="codex", help="Codex 可执行文件，默认 codex")
    parser.add_argument("--socket", type=Path, help="指定 Unix socket，跳过托管 daemon 探测")
    parser.add_argument("--timeout", type=float, default=10, help="每次命令/RPC 的超时秒数，默认 10")
    parser.add_argument("-c", "--config", action="append", default=[], metavar="KEY=VALUE", help="模拟启动 TUI 时的配置覆盖，可重复")
    parser.add_argument("--enable", action="append", default=[], metavar="FEATURE")
    parser.add_argument("--disable", action="append", default=[], metavar="FEATURE")
    args = parser.parse_args(sys.argv[2:])
    if args.yes and not args.align:
        parser.error("-y/--yes 必须与 --align 一起使用")
    if not math.isfinite(args.timeout) or args.timeout <= 0:
        parser.error("--timeout 必须是有限正数")

    def run_cli(arguments):
        result = subprocess.run(
            [args.codex_bin, *arguments], capture_output=True, text=True,
            timeout=args.timeout, check=False,
        )
        if result.returncode:
            raise RuntimeError(result.stderr.strip() or "Codex 命令执行失败")
        return result.stdout

    try:
        # Let Codex resolve defaults, config layers and requirements itself.
        # Keep the caller's cwd and CODEX_HOME rather than the script directory.
        flags = []
        for option, values in (("-c", args.config), ("--enable", args.enable), ("--disable", args.disable)):
            for value in values:
                flags.extend((option, value))
        local = {}
        for line in run_cli(["features", "list", *flags]).splitlines():
            match = re.fullmatch(r"\s*(\S+)\s+.+?\s+(true|false)\s*", line)
            if match:
                local[match[1]] = match[2] == "true"
        if not local:
            raise RuntimeError("无法解析 codex features list 输出")

        spec = importlib.util.spec_from_file_location("codex_socket_check", directory / "codex-sock-cli.py")
        module = importlib.util.module_from_spec(spec)
        sys.modules[spec.name] = module
        spec.loader.exec_module(module)
        daemon = ({"socketPath": str(args.socket.expanduser().resolve())} if args.socket
                  else module.managed_daemon_info(args.codex_bin, args.timeout))
        actions = []
        with module.AppServerClient.connect(daemon["socketPath"], args.timeout) as client:
            remote = fetch_features(client)
            names = sorted(local.keys() | remote.keys()) if args.all else SHARED_FEATURES
            if args.align:
                # Only prompt for differences in the selected initial snapshot.
                candidates = [name for name in names if name in local and name in remote
                              and local[name] != remote[name]]
                actions = align_features(client, local, candidates, args.yes)
                remote = fetch_features(client)

        names = sorted(local.keys() | remote.keys()) if args.all else SHARED_FEATURES
        rows = []
        for name in names:
            expected, actual = local.get(name), remote.get(name)
            status = ("missing" if expected is None or actual is None else
                      "match" if expected == actual else "mismatch")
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
            "features": rows, "differences": differences, "missing": missing,
            "exitCode": code,
        }
        if args.align:
            report["alignment"] = actions
        if args.json:
            print(json.dumps(report, ensure_ascii=False, indent=2))
        else:
            print(f"CLI: {report['cliVersion']}\n当前目录: {report['cwd']}\nCODEX_HOME: {report['codexHome']}\nSocket: {report['socketPath']}")
            print("\n检查范围: " + ("全部 feature" if args.all else "TUI 的四个共享 feature"))
            print(f"{'FEATURE':40} {'CONFIG':8} {'DAEMON':8} 结果")
            for row in rows:
                values = ["缺失" if row[key] is None else str(row[key]).lower() for key in ("config", "daemon")]
                label = {"match": "一致", "mismatch": "不一致", "missing": "未知：缺少字段"}[row["status"]]
                print(f"{row['name']:40} {values[0]:8} {values[1]:8} {label}")
            print(f"\n差异 {differences} 项，缺失 {missing} 项。未修改配置文件或重启服务。")
            print("CONFIG 包含默认值和传入的覆盖；DAEMON 是查询时的有效值，不代表已有会话的全部状态。")
        return code
    except (OSError, RuntimeError, ValueError, subprocess.TimeoutExpired) as exc:
        if args.json:
            print(json.dumps({"error": str(exc), "exitCode": 2}, ensure_ascii=False))
        else:
            print(f"检查失败: {exc}", file=sys.stderr)
        return 2


sys.exit(main())
PY
)" "$SCRIPT_DIRECTORY" "$@"
