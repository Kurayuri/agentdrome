#!/usr/bin/env python3
"""Import a saved cc-switch Responses/API-key provider using app-server RPC only.

Switches the default for NEW threads, not the provider of already loaded threads.
No daemon restart, account logout, cc-switch mutation, or model request is made.
The provider-specific key is persisted by config/batchWrite in config.toml.
"""
from __future__ import annotations

import argparse
import hashlib
import importlib.util
import json
import math
import os
from pathlib import Path
import sqlite3
import sys
from urllib.parse import urlsplit, urlunsplit

try:
    import tomllib
except ImportError:
    try:
        import tomli as tomllib
    except ImportError:
        tomllib = None

ROOT = Path(__file__).resolve().parents[1]


class SwitchError(RuntimeError):
    """Safe to display; never include raw config, credentials or RPC errors."""


def read_providers(directory):
    path = directory / "cc-switch.db"
    try:
        with sqlite3.connect(path.resolve().as_uri() + "?mode=ro", uri=True) as db:
            rows = db.execute(
                "SELECT id,name,settings_config,meta,is_current FROM providers "
                "WHERE app_type='codex' ORDER BY COALESCE(sort_index,2147483647),name,id"
            ).fetchall()
        settings_file = directory / "settings.json"
        settings = json.loads(settings_file.read_text()) if settings_file.exists() else {}
        selected = settings.get("currentProviderCodex")
        providers = []
        for provider_id, name, raw, meta, current in rows:
            providers.append({"id": provider_id, "name": name,
                              "settings": json.loads(raw), "meta": json.loads(meta or "{}"),
                              "ccCurrent": provider_id == selected if selected else bool(current)})
        return providers
    except (OSError, sqlite3.Error, ValueError, AttributeError):
        raise SwitchError("无法读取 cc-switch Provider 数据库或 settings.json（需要有效的 providers 表）。") from None


def plan_provider(record):
    if tomllib is None:
        raise SwitchError("需要 Python 3.11+ 或安装 tomli：python3 -m pip install --user tomli")
    settings, meta = record["settings"], record["meta"]
    if not isinstance(settings, dict) or not isinstance(meta, dict):
        raise SwitchError("Provider 数据格式无效。")
    auth = settings.get("auth") or {}
    if not isinstance(auth, dict):
        raise SwitchError("Provider 的 auth 格式无效。")
    if meta.get("providerType") == "codex_oauth" or auth.get("tokens") or auth.get("auth_mode") == "chatgpt":
        raise SwitchError("不支持 ChatGPT OAuth 热切换：需要持续管理外部 token 刷新；未执行切换。")
    if meta.get("apiFormat") not in (None, "openai_responses"):
        raise SwitchError("该 Provider 需要 cc-switch 的协议转换代理，不能通过 Codex Responses RPC 直接切换。")
    try:
        config = tomllib.loads(settings.get("config", ""))
    except (ValueError, TypeError):
        raise SwitchError("Provider 的 TOML 配置无效。") from None
    selected = config.get("model_provider", "openai")
    definitions = config.get("model_providers", {})
    if not isinstance(selected, str) or not isinstance(definitions, dict):
        raise SwitchError("Provider 的模型服务定义无效。")
    definition = definitions.get(selected)
    if definition is None and selected == "openai":
        definition = {"name": record["name"], "base_url": "https://api.openai.com/v1", "wire_api": "responses"}
    if not isinstance(definition, dict):
        raise SwitchError("找不到所选 model_provider 的定义。")
    definition = dict(definition)
    if definition.get("wire_api", "responses") != "responses":
        raise SwitchError("仅支持 Responses 协议；未执行切换。")
    if definition.get("auth") or definition.get("env_key") or definition.get("env_http_headers"):
        raise SwitchError("该 Provider 依赖外部认证或进程环境，无法仅靠此 RPC 保证热切换。")
    if any(str(k).lower() in ("authorization", "api-key", "x-api-key")
           for k in (definition.get("http_headers") or {})):
        raise SwitchError("Provider 同时包含认证请求头，无法安全确定 API Key 的优先级。")
    key = auth.get("OPENAI_API_KEY") or definition.get("experimental_bearer_token")
    if not isinstance(key, str) or not key.strip():
        raise SwitchError("Provider 没有可用的 API Key。")
    if (auth.get("OPENAI_API_KEY") and definition.get("experimental_bearer_token")
            and auth["OPENAI_API_KEY"] != definition["experimental_bearer_token"]):
        raise SwitchError("Provider 含有两个不同的 API Key，未执行切换。")
    model = config.get("model")
    if not isinstance(model, str) or not model.strip():
        raise SwitchError("Provider 未指定默认模型。")
    base = definition.get("base_url")
    try:
        url = urlsplit(base if isinstance(base, str) else "")
        if url.scheme not in ("http", "https") or not url.hostname or url.username or url.password or url.query or url.fragment:
            raise ValueError()
        url.port  # validate the port without displaying the URL on failure
    except ValueError:
        raise SwitchError("Provider 需要有效的 HTTP(S) base_url，不能在 URL 中携带凭据或查询参数。") from None
    if settings.get("modelCatalog") is not None or config.get("model_catalog_json"):
        raise SwitchError("该 Provider 依赖额外模型目录文件，此 RPC 切换器不生成该文件。")
    # Never change shared account auth: an existing thread may still call its
    # original endpoint. Give each imported provider its own key and definition.
    alias = "ccswitch_" + hashlib.sha256(record["id"].encode()).hexdigest()[:16]
    definition.update(name=record["name"], wire_api="responses",
                      requires_openai_auth=False, experimental_bearer_token=key)
    edits = [
        {"keyPath": f"model_providers.{alias}", "value": definition, "mergeStrategy": "replace"},
        {"keyPath": "model_provider", "value": alias, "mergeStrategy": "replace"},
        {"keyPath": "model", "value": model, "mergeStrategy": "replace"},
    ]
    for name in ("model_reasoning_effort", "model_reasoning_summary", "model_verbosity",
                 "model_context_window", "model_auto_compact_token_limit"):
        if name in config:
            edits.append({"keyPath": name, "value": config[name], "mergeStrategy": "replace"})
    return {"id": record["id"], "name": record["name"], "modelProvider": alias,
            "model": model, "baseUrl": urlunsplit(url), "edits": edits}


def public_plan(plan):
    return {k: v for k, v in plan.items() if k != "edits"}


def provider_summaries(providers):
    result = []
    for provider in providers:
        item = {k: provider[k] for k in ("id", "name", "ccCurrent")}
        try:
            plan = plan_provider(provider)
            item.update(supported=True, model=plan["model"], baseUrl=plan["baseUrl"])
        except SwitchError as exc:
            item.update(supported=False, reason=str(exc))
        result.append(item)
    return result


def resolve_provider(providers, selector):
    exact = [p for p in providers if p["id"] == selector]
    matches = exact or [p for p in providers if p["name"].strip().casefold() == selector.strip().casefold()]
    if len(matches) != 1:
        raise SwitchError("Provider 不存在或名称重复，请使用 --list 中的完整 ID。")
    return matches[0]


def rpc(client, method, params):
    try:
        return client.request(method, params)
    except Exception:
        # Server errors can contain submitted config (and therefore API keys).
        raise SwitchError(f"{method} 请求失败；原始错误已隐藏以避免泄露凭据。") from None


def get_path(config, dotted):
    value = config
    for part in dotted.split("."):
        if not isinstance(value, dict):
            return None
        value = value.get(part)
    return value


def matches_written_value(actual, expected):
    # config/read expands typed provider definitions with default/null fields.
    # Check every submitted field without requiring those extra fields to vanish.
    if isinstance(expected, dict):
        return isinstance(actual, dict) and all(
            key in actual and matches_written_value(actual[key], value)
            for key, value in expected.items()
        )
    return type(actual) is type(expected) and actual == expected


def preflight(client, plan, cwd):
    snapshot = rpc(client, "config/read", {"includeLayers": True, "cwd": cwd})
    layers = snapshot.get("layers", [])
    users = [l for l in layers if l.get("name", {}).get("type") == "user"
             and not l.get("name", {}).get("profile") and not l.get("disabledReason")]
    if len(users) != 1 or not users[0].get("version") or not users[0]["name"].get("file"):
        raise SwitchError("daemon 未返回可写用户配置层及版本，无法安全更新。")
    user = users[0]
    if snapshot.get("config", {}).get("model_catalog_json"):
        raise SwitchError("当前配置使用自定义模型目录，无法保证目标模型可用；未执行切换。")
    for layer in layers:
        kind = layer.get("name", {}).get("type")
        higher = kind in ("project", "sessionFlags", "legacyManagedConfigTomlFromFile", "legacyManagedConfigTomlFromMdm")
        higher = higher or (kind == "user" and bool(layer.get("name", {}).get("profile")))
        if higher and not layer.get("disabledReason"):
            for edit in plan["edits"]:
                current = get_path(layer.get("config", {}), edit["keyPath"])
                if current is not None and current != edit["value"]:
                    raise SwitchError("项目、profile 或启动参数覆盖了目标 Provider 设置；仅 RPC 无法对齐。")
    requirements = rpc(client, "configRequirements/read", {}).get("requirements") or {}
    if requirements.get("model_provider") not in (None, plan["modelProvider"]):
        raise SwitchError("管理策略固定了 model_provider，不能切换。")
    if requirements.get("model_providers"):
        raise SwitchError("管理策略约束了 Provider 定义，此切换器不覆盖它。")
    if requirements.get("allowed_login_methods") is not None and "api" not in requirements["allowed_login_methods"]:
        raise SwitchError("管理策略不允许 API Key 登录。")
    return user


def apply_plan(client, plan, user, cwd):
    try:
        response = rpc(client, "config/batchWrite", {
            "edits": plan["edits"], "filePath": user["name"]["file"],
            "expectedVersion": user["version"], "reloadUserConfig": False,
        })
    except SwitchError:
        raise SwitchError("写入请求失败或超时：无法确认是否已写入；未重试、未重启，请先检查配置。") from None
    if response.get("status") != "ok":
        raise SwitchError("配置已提交，但 daemon 报告被其他配置层覆盖；未宣称切换成功。")
    try:
        actual = rpc(client, "config/read", {"includeLayers": False, "cwd": cwd})["config"]
        matched = all(matches_written_value(get_path(actual, edit["keyPath"]), edit["value"])
                      for edit in plan["edits"])
        definition = get_path(actual, f"model_providers.{plan['modelProvider']}") or {}
        matched = matched and not any(definition.get(key) for key in ("env_key", "env_http_headers", "auth"))
    except (SwitchError, KeyError, TypeError):
        matched = False
    if not matched:
        raise SwitchError("配置已写入，但 daemon 回读未确认全部目标值；请检查配置，未自动回滚或重启。")
    return {**public_plan(plan), "status": "verified", "scope": "new_threads",
            "configFile": response.get("filePath", user["name"]["file"]),
            "ccSwitchSelectionChanged": False}


def print_list(items):
    for index, item in enumerate(items, 1):
        state = "支持" if item["supported"] else item["reason"]
        marker = " [cc-switch 当前]" if item["ccCurrent"] else ""
        print(f"{index}. {item['name']}{marker}\n   {item['id']}\n   {state}")


def main(argv=None):
    parser = argparse.ArgumentParser(description="通过 RPC 将 cc-switch Provider 设为 Codex 新会话默认值。")
    parser.add_argument("provider", nargs="?", help="Provider ID 或唯一名称；省略则交互选择")
    parser.add_argument("--list", action="store_true", help="只读列出 Provider 及支持情况")
    parser.add_argument("--dry-run", action="store_true", help="预检和展示目标，不写入")
    parser.add_argument("-y", "--yes", action="store_true", help="跳过最终确认，必须指定 Provider")
    parser.add_argument("--json", action="store_true", help="输出无凭据 JSON；切换时需同时指定 Provider 和 -y 或 --dry-run")
    parser.add_argument("--cc-switch-dir", type=Path, default=Path(os.environ.get("CC_SWITCH_CONFIG_DIR") or Path.home()/".cc-switch"))
    parser.add_argument("--codex-bin", default="codex")
    parser.add_argument("--socket", type=Path, help="指定 app-server Unix socket")
    parser.add_argument("--timeout", type=float, default=15)
    args = parser.parse_args(argv)
    if not math.isfinite(args.timeout) or args.timeout <= 0:
        parser.error("--timeout 必须是有限正数")
    if args.yes and not args.provider:
        parser.error("-y 必须明确指定 Provider")
    if args.json and not args.list and (not args.provider or not (args.yes or args.dry_run)):
        parser.error("--json 切换需要 Provider 和 -y 或 --dry-run")
    try:
        providers = read_providers(args.cc_switch_dir.expanduser())
        items = provider_summaries(providers)
        if args.list:
            print(json.dumps(items, ensure_ascii=False, indent=2)) if args.json else print_list(items)
            return 0
        if not providers:
            raise SwitchError("cc-switch 中没有 Codex Provider。")
        selector = args.provider
        if selector is None:
            print_list(items)
            answer = input("选择序号（q 退出）：").strip()
            if answer.lower() == "q":
                return 0
            if not answer.isdigit() or not 1 <= int(answer) <= len(providers):
                raise SwitchError("无效序号。")
            selector = providers[int(answer)-1]["id"]
        plan = plan_provider(resolve_provider(providers, selector))
        spec = importlib.util.spec_from_file_location("provider_switch_socket", ROOT / "codex-sock-cli.py")
        module = importlib.util.module_from_spec(spec)
        sys.modules[spec.name] = module
        spec.loader.exec_module(module)
        try:
            daemon = ({"socketPath": str(args.socket.expanduser().resolve())} if args.socket
                      else module.managed_daemon_info(args.codex_bin, args.timeout))
            client = module.AppServerClient.connect(daemon["socketPath"], args.timeout)
        except Exception:
            raise SwitchError("无法连接运行中的 app-server；未启动或重启 daemon。") from None
        with client:
            user = preflight(client, plan, os.getcwd())
            if args.dry_run:
                result = {**public_plan(plan), "status": "dry_run", "scope": "new_threads",
                          "configFile": user["name"]["file"], "ccSwitchSelectionChanged": False}
            else:
                if not args.yes:
                    print(f"目标：{plan['name']} / {plan['model']} / {plan['baseUrl']}\n"
                          f"通过 RPC 写入 {user['name']['file']}，包括此 Provider 的 API Key。\n"
                          "新会话使用目标 Provider；已有会话保留原 Provider；cc-switch 的选择保持原值。")
                    if input("确认切换？[y/N] ").strip().lower() not in ("y", "yes"):
                        print("已取消。")
                        return 0
                result = apply_plan(client, plan, user, os.getcwd())
        if args.json:
            print(json.dumps(result, ensure_ascii=False, indent=2))
        else:
            print(f"{'预检通过，未写入' if args.dry_run else '已写入并回读验证'}：{plan['name']} / {plan['model']}\n"
                  f"地址：{plan['baseUrl']}\n"
                  "作用范围：Codex 新会话默认 Provider；已有会话保留原 Provider。\n"
                  "cc-switch 数据库和默认选择未修改。未重启 daemon，未发送模型请求。")
        return 0
    except (KeyboardInterrupt, EOFError):
        print("已取消；若在写入期间中断，请检查配置。", file=sys.stderr)
        return 130
    except Exception as exc:
        message = str(exc) if isinstance(exc, SwitchError) else f"操作失败（{type(exc).__name__}），原始详情已隐藏。"
        if args.json:
            print(json.dumps({"error": message, "exitCode": 2}, ensure_ascii=False))
        else:
            print(f"错误：{message}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    sys.exit(main())
