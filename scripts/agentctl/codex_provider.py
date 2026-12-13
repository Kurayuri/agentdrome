"""Import a saved cc-switch Responses/API-key provider using app-server RPC only.

Switches the default for NEW threads, not the provider of already loaded threads.
No daemon restart, account logout, cc-switch mutation, or model request is made.
The provider-specific key is persisted by config/batchWrite in config.toml.
"""

from __future__ import annotations

import hashlib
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

from .codex_daemon import socket_api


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
            providers.append(
                {
                    "id": provider_id,
                    "name": name,
                    "settings": json.loads(raw),
                    "meta": json.loads(meta or "{}"),
                    "ccCurrent": provider_id == selected if selected else bool(current),
                }
            )
        return providers
    except (OSError, sqlite3.Error, ValueError, AttributeError):
        raise SwitchError(
            "Cannot read the cc-switch provider database or settings.json. Check the providers table."
        ) from None


def plan_provider(record):
    if tomllib is None:
        raise SwitchError("Use Python 3.11+ or install tomli with python3 -m pip install --user tomli")
    settings, meta = record["settings"], record["meta"]
    if not isinstance(settings, dict) or not isinstance(meta, dict):
        raise SwitchError("Invalid provider record.")
    auth = settings.get("auth") or {}
    if not isinstance(auth, dict):
        raise SwitchError("Invalid provider authentication data.")
    if (
        meta.get("providerType") == "codex_oauth"
        or auth.get("tokens")
        or auth.get("auth_mode") == "chatgpt"
    ):
        raise SwitchError(
            "ChatGPT OAuth requires external token refresh and cannot be switched through this RPC."
        )
    if meta.get("apiFormat") not in (None, "openai_responses"):
        raise SwitchError("This provider needs protocol translation through the cc-switch proxy.")
    try:
        config = tomllib.loads(settings.get("config", ""))
    except (ValueError, TypeError):
        raise SwitchError("Invalid TOML in the provider configuration.") from None
    selected = config.get("model_provider", "openai")
    definitions = config.get("model_providers", {})
    if not isinstance(selected, str) or not isinstance(definitions, dict):
        raise SwitchError("Invalid model provider definition.")
    definition = definitions.get(selected)
    if definition is None and selected == "openai":
        definition = {
            "name": record["name"],
            "base_url": "https://api.openai.com/v1",
            "wire_api": "responses",
        }
    if not isinstance(definition, dict):
        raise SwitchError("Cannot find the selected model_provider definition.")
    definition = dict(definition)
    if definition.get("wire_api", "responses") != "responses":
        raise SwitchError("Only the Responses protocol is supported.")
    if definition.get("auth") or definition.get("env_key") or definition.get("env_http_headers"):
        raise SwitchError("This provider relies on external authentication or environment variables.")
    if any(
        str(k).lower() in ("authorization", "api-key", "x-api-key")
        for k in (definition.get("http_headers") or {})
    ):
        raise SwitchError("Conflicting authentication headers make API key precedence ambiguous.")
    key = auth.get("OPENAI_API_KEY") or definition.get("experimental_bearer_token")
    if not isinstance(key, str) or not key.strip():
        raise SwitchError("This provider has no usable API key.")
    if (
        auth.get("OPENAI_API_KEY")
        and definition.get("experimental_bearer_token")
        and auth["OPENAI_API_KEY"] != definition["experimental_bearer_token"]
    ):
        raise SwitchError("The provider contains two different API keys.")
    model = config.get("model")
    if not isinstance(model, str) or not model.strip():
        raise SwitchError("No default model is configured for this provider.")
    base = definition.get("base_url")
    try:
        url = urlsplit(base if isinstance(base, str) else "")
        if (
            url.scheme not in ("http", "https")
            or not url.hostname
            or url.username
            or url.password
            or url.query
            or url.fragment
        ):
            raise ValueError()
        url.port  # validate the port without displaying the URL on failure
    except ValueError:
        raise SwitchError(
            "Provide an HTTP(S) base_url without credentials, a query string or a fragment."
        ) from None
    if settings.get("modelCatalog") is not None or config.get("model_catalog_json"):
        raise SwitchError(
            "This provider requires a separate model catalog file that this command cannot generate."
        )
    # Never change shared account auth: an existing thread may still call its
    # original endpoint. Give each imported provider its own key and definition.
    alias = "ccswitch_" + hashlib.sha256(record["id"].encode()).hexdigest()[:16]
    definition.update(
        name=record["name"],
        wire_api="responses",
        requires_openai_auth=False,
        experimental_bearer_token=key,
    )
    edits = [
        {"keyPath": f"model_providers.{alias}", "value": definition, "mergeStrategy": "replace"},
        {"keyPath": "model_provider", "value": alias, "mergeStrategy": "replace"},
        {"keyPath": "model", "value": model, "mergeStrategy": "replace"},
    ]
    for name in (
        "model_reasoning_effort",
        "model_reasoning_summary",
        "model_verbosity",
        "model_context_window",
        "model_auto_compact_token_limit",
    ):
        if name in config:
            edits.append({"keyPath": name, "value": config[name], "mergeStrategy": "replace"})
    return {
        "id": record["id"],
        "name": record["name"],
        "modelProvider": alias,
        "model": model,
        "baseUrl": urlunsplit(url),
        "edits": edits,
    }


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
    matches = exact or [
        p for p in providers if p["name"].strip().casefold() == selector.strip().casefold()
    ]
    if len(matches) != 1:
        raise SwitchError(
            "Provider missing or name ambiguous. Use the full ID from ./agentctl codex provider list."
        )
    return matches[0]


def rpc(client, method, params):
    try:
        return client.request(method, params)
    except Exception:
        # Server errors can contain submitted config (and therefore API keys).
        raise SwitchError(f"{method} failed. Error details are hidden to protect credentials.") from None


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
    users = [
        l
        for l in layers
        if l.get("name", {}).get("type") == "user"
        and not l.get("name", {}).get("profile")
        and not l.get("disabledReason")
    ]
    if len(users) != 1 or not users[0].get("version") or not users[0]["name"].get("file"):
        raise SwitchError(
            "The daemon did not return a writable user config layer and version. Cannot update safely."
        )
    user = users[0]
    if snapshot.get("config", {}).get("model_catalog_json"):
        raise SwitchError(
            "A custom model catalog is active. Cannot verify availability of the selected model."
        )
    for layer in layers:
        kind = layer.get("name", {}).get("type")
        higher = kind in (
            "project",
            "sessionFlags",
            "legacyManagedConfigTomlFromFile",
            "legacyManagedConfigTomlFromMdm",
        )
        higher = higher or (kind == "user" and bool(layer.get("name", {}).get("profile")))
        if higher and not layer.get("disabledReason"):
            for edit in plan["edits"]:
                current = get_path(layer.get("config", {}), edit["keyPath"])
                if current is not None and current != edit["value"]:
                    raise SwitchError(
                        "Project settings, a profile or startup flags override the requested provider."
                    )
    requirements = rpc(client, "configRequirements/read", {}).get("requirements") or {}
    if requirements.get("model_provider") not in (None, plan["modelProvider"]):
        raise SwitchError("Policy fixes model_provider and prevents switching.")
    if requirements.get("model_providers"):
        raise SwitchError("Policy restricts provider definitions. This command cannot override it.")
    if (
        requirements.get("allowed_login_methods") is not None
        and "api" not in requirements["allowed_login_methods"]
    ):
        raise SwitchError("Policy prohibits API key sign-in.")
    return user


def apply_plan(client, plan, user, cwd):
    try:
        response = rpc(
            client,
            "config/batchWrite",
            {
                "edits": plan["edits"],
                "filePath": user["name"]["file"],
                "expectedVersion": user["version"],
                "reloadUserConfig": False,
            },
        )
    except SwitchError:
        raise SwitchError(
            "The write failed or timed out. Check the config before retrying. No retry or restart was attempted."
        ) from None
    if response.get("status") != "ok":
        raise SwitchError(
            "The daemon reports that another configuration layer overrides the saved settings."
        )
    try:
        actual = rpc(client, "config/read", {"includeLayers": False, "cwd": cwd})["config"]
        matched = all(
            matches_written_value(get_path(actual, edit["keyPath"]), edit["value"])
            for edit in plan["edits"]
        )
        definition = get_path(actual, f"model_providers.{plan['modelProvider']}") or {}
        matched = matched and not any(
            definition.get(key) for key in ("env_key", "env_http_headers", "auth")
        )
    except (SwitchError, KeyError, TypeError):
        matched = False
    if not matched:
        raise SwitchError(
            "The write succeeded but the daemon did not confirm all values. Check the config. No rollback or restart was attempted."
        )
    return {
        **public_plan(plan),
        "status": "verified",
        "scope": "new_threads",
        "configFile": response.get("filePath", user["name"]["file"]),
        "ccSwitchSelectionChanged": False,
    }


def print_list(items):
    for index, item in enumerate(items, 1):
        state = "Supported" if item["supported"] else item["reason"]
        marker = " [current in cc-switch]" if item["ccCurrent"] else ""
        print(f"{index}. {item['name']}{marker}\n   {item['id']}\n   {state}")


def setup(parser, listing):
    parser.set_defaults(handler=run, listing=listing)
    parser.add_argument(
        "--cc-switch-dir",
        type=Path,
        default=Path(os.environ.get("CC_SWITCH_CONFIG_DIR") or Path.home() / ".cc-switch"),
    )
    parser.add_argument("--json", action="store_true", help="Print JSON without credentials")
    if listing:
        return
    parser.add_argument(
        "provider", nargs="?", help="Provider ID or unique name (omit for interactive selection)"
    )
    parser.add_argument(
        "--dry-run",
        action="store_true",
        help="Validate and preview the provider without writing changes",
    )
    parser.add_argument(
        "-y", "--yes", action="store_true", help="Skip confirmation (requires a provider argument)"
    )
    parser.add_argument("--codex-bin", default="codex")
    parser.add_argument("--socket", type=Path, help="Use this app-server Unix socket")
    parser.add_argument("--timeout", type=float, default=15)


def run(args):
    if not args.listing:
        if not math.isfinite(args.timeout) or args.timeout <= 0:
            raise ValueError("--timeout must be finite and positive")
        if args.yes and not args.provider:
            raise ValueError("-y requires an explicit provider")
        if args.json and not (args.provider and (args.yes or args.dry_run)):
            raise ValueError("--json requires a provider and either -y or --dry-run")
    try:
        providers = read_providers(args.cc_switch_dir.expanduser())
        items = provider_summaries(providers)
        if args.listing:
            print(json.dumps(items, ensure_ascii=False, indent=2)) if args.json else print_list(items)
            return 0
        if not providers:
            raise SwitchError("No Codex providers found in cc-switch.")
        selector = args.provider
        if selector is None:
            print_list(items)
            answer = input("Select a number (q to quit) ").strip()
            if answer.lower() == "q":
                return 0
            if not answer.isdigit() or not 1 <= int(answer) <= len(providers):
                raise SwitchError("Invalid selection.")
            selector = providers[int(answer) - 1]["id"]
        plan = plan_provider(resolve_provider(providers, selector))
        module = socket_api()
        try:
            daemon = (
                {"socketPath": str(args.socket.expanduser().resolve())}
                if args.socket
                else module.managed_daemon_info(args.codex_bin, args.timeout)
            )
            client = module.AppServerClient.connect(daemon["socketPath"], args.timeout)
        except Exception:
            raise SwitchError(
                "Cannot connect to the running app-server. The daemon was neither started nor restarted."
            ) from None
        with client:
            user = preflight(client, plan, os.getcwd())
            if args.dry_run:
                result = {
                    **public_plan(plan),
                    "status": "dry_run",
                    "scope": "new_threads",
                    "configFile": user["name"]["file"],
                    "ccSwitchSelectionChanged": False,
                }
            else:
                if not args.yes:
                    print(
                        f"Selected {plan['name']} / {plan['model']} / {plan['baseUrl']}\n"
                        f"This will write the provider and its API key to {user['name']['file']} via RPC.\n"
                        "Only new threads will use this provider. Existing threads and the cc-switch selection stay unchanged."
                    )
                    if input("Switch provider? [y/N] ").strip().lower() not in ("y", "yes"):
                        print("Cancelled.")
                        return 0
                result = apply_plan(client, plan, user, os.getcwd())
        if args.json:
            print(json.dumps(result, ensure_ascii=False, indent=2))
        else:
            print(
                f"{'Preview only' if args.dry_run else 'Saved and verified'}  {plan['name']} / {plan['model']}\n"
                f"Endpoint  {plan['baseUrl']}\n"
                "The default applies to new Codex threads. Existing threads keep their provider.\n"
                "The cc-switch database and selection are unchanged. No daemon restart or model request was made."
            )
        return 0
    except (KeyboardInterrupt, EOFError):
        print("Cancelled. Check the config if the write was interrupted.", file=sys.stderr)
        return 130
    except Exception as exc:
        message = (
            str(exc)
            if isinstance(exc, SwitchError)
            else f"Operation failed ({type(exc).__name__}). Error details are hidden."
        )
        if args.json:
            print(json.dumps({"error": message, "exitCode": 2}, ensure_ascii=False))
        else:
            print(f"Error: {message}", file=sys.stderr)
        return 2
