"""Read-only authentication diagnostics for Codex.

Queries the running daemon via account/read (refreshToken=false) and inspects
non-secret metadata from ~/.codex/auth.json and ~/.codex/config.toml. Never
prints or returns tokens, API keys, or raw credentials.
"""

import base64
from datetime import datetime, timezone
import json
from pathlib import Path
import stat
from urllib.parse import urlsplit

try:
    import tomllib
except ImportError:
    try:
        import tomli as tomllib
    except ImportError:
        tomllib = None

from . import codex_daemon, process

CODEX_DIR = Path.home() / ".codex"
MAX_FILE_BYTES = 262144


def _auth_file():
    return CODEX_DIR / "auth.json"


def _config_file():
    return CODEX_DIR / "config.toml"


def _iso_from_epoch(epoch):
    if epoch is None:
        return None
    try:
        return datetime.fromtimestamp(float(epoch), tz=timezone.utc).astimezone().isoformat(
            timespec="seconds"
        )
    except (OSError, OverflowError, ValueError):
        return None


def _sanitize_url(value):
    if not isinstance(value, str) or not value.strip():
        return None
    try:
        parsed = urlsplit(value.strip())
    except ValueError:
        return None
    if parsed.scheme not in ("http", "https") or not parsed.hostname:
        return None
    host = f"[{parsed.hostname}]" if ":" in parsed.hostname else parsed.hostname
    return f"{parsed.scheme}://{host}" + (f":{parsed.port}" if parsed.port else "")


def _jwt_claims(token):
    if not isinstance(token, str):
        return {}
    parts = token.split(".")
    if len(parts) != 3 or not parts[1]:
        return {}
    try:
        padded = parts[1] + "=" * (-len(parts[1]) % 4)
        claims = json.loads(base64.urlsafe_b64decode(padded.encode("ascii")))
    except (ValueError, UnicodeDecodeError):
        return {}
    return claims if isinstance(claims, dict) else {}


def read_local_auth():
    path = _auth_file()
    try:
        st = path.lstat()
    except FileNotFoundError:
        return {"present": False}
    except OSError:
        return {"present": True, "status": "unreadable"}
    if not stat.S_ISREG(st.st_mode) or st.st_size > MAX_FILE_BYTES:
        return {"present": True, "status": "unreadable"}
    try:
        data = json.loads(path.read_bytes())
    except (OSError, ValueError):
        return {"present": True, "status": "malformed", "modified": _iso_from_epoch(st.st_mtime)}
    if not isinstance(data, dict):
        return {"present": True, "status": "malformed", "modified": _iso_from_epoch(st.st_mtime)}

    tokens = data.get("tokens") if isinstance(data.get("tokens"), dict) else {}
    claims = _jwt_claims(tokens.get("id_token"))
    email = claims.get("email")
    email = email.strip() if isinstance(email, str) and email.strip() else None
    auth_claim = claims.get("https://api.openai.com/auth")
    plan = (
        auth_claim.get("chatgpt_plan_type")
        if isinstance(auth_claim, dict) and isinstance(auth_claim.get("chatgpt_plan_type"), str)
        else None
    )
    exp = claims.get("exp")
    token_expiry = None
    token_expired = None
    if isinstance(exp, (int, float)):
        token_expiry = _iso_from_epoch(exp)
        token_expired = exp <= datetime.now(timezone.utc).timestamp()

    auth_mode = data.get("auth_mode")
    auth_mode = auth_mode.strip() if isinstance(auth_mode, str) and auth_mode.strip() else None
    api_key = data.get("OPENAI_API_KEY")
    has_api_key = isinstance(api_key, str) and bool(api_key.strip())
    refresh = tokens.get("refresh_token")
    has_refresh = isinstance(refresh, str) and bool(refresh.strip())
    account_id = tokens.get("account_id")
    account_id = account_id.strip() if isinstance(account_id, str) and account_id.strip() else None
    last_refresh = data.get("last_refresh")
    last_refresh = (
        last_refresh.strip() if isinstance(last_refresh, str) and last_refresh.strip() else None
    )
    return {
        "present": True,
        "status": "ok",
        "authMode": auth_mode,
        "hasApiKey": has_api_key,
        "hasTokens": bool(tokens),
        "hasRefreshToken": has_refresh,
        "accountId": account_id,
        "email": email,
        "planType": plan,
        "tokenExpiry": token_expiry,
        "tokenExpired": token_expired,
        "lastRefresh": last_refresh,
        "modified": _iso_from_epoch(st.st_mtime),
    }


def read_local_provider():
    path = _config_file()
    try:
        st = path.lstat()
    except FileNotFoundError:
        return {"present": False, "modelProvider": "openai", "custom": False}
    except OSError:
        return {"present": True, "status": "unreadable", "modelProvider": None, "custom": None}
    if not stat.S_ISREG(st.st_mode) or st.st_size > MAX_FILE_BYTES:
        return {"present": True, "status": "unreadable", "modelProvider": None, "custom": None}
    if tomllib is None:
        return {
            "present": True,
            "status": "tomllib_unavailable",
            "modelProvider": None,
            "custom": None,
        }
    try:
        config = tomllib.loads(path.read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return {"present": True, "status": "malformed", "modelProvider": None, "custom": None}
    if not isinstance(config, dict):
        return {"present": True, "status": "malformed", "modelProvider": None, "custom": None}

    raw_provider = config.get("model_provider")
    selected = (
        raw_provider.strip()
        if isinstance(raw_provider, str) and raw_provider.strip()
        else "openai"
    )
    providers = config.get("model_providers")
    defn = providers.get(selected) if isinstance(providers, dict) else None
    custom = selected != "openai" or isinstance(defn, dict)
    info = {
        "present": True,
        "status": "ok",
        "modelProvider": selected,
        "custom": custom,
    }
    if isinstance(defn, dict):
        name = defn.get("name")
        env_key = defn.get("env_key")
        bearer = defn.get("experimental_bearer_token")
        req_openai = defn.get("requires_openai_auth")
        info.update(
            providerName=name if isinstance(name, str) else None,
            baseUrl=_sanitize_url(defn.get("base_url")),
            requiresOpenaiAuth=req_openai if isinstance(req_openai, bool) else None,
            hasBearerToken=isinstance(bearer, str) and bool(bearer.strip()),
            envKey=env_key if isinstance(env_key, str) and env_key.strip() else None,
        )
    return info


def read_daemon_auth(daemon_info=None, timeout=5.0):
    if daemon_info is None:
        try:
            daemon_info = codex_daemon.status()
        except (OSError, ValueError, RuntimeError) as exc:
            return {"status": "unknown", "checkError": type(exc).__name__}
    base = {
        "status": daemon_info.get("status", "unknown"),
        "pid": daemon_info.get("pid"),
        "version": daemon_info.get("version"),
    }
    if base["status"] != "running" or not daemon_info.get("socketPath"):
        return base

    pid = base["pid"]
    started = process.started_at(process.inspect(pid)) if pid else None
    base["startedAt"] = _iso_from_epoch(started)
    try:
        module = codex_daemon.socket_api()
        with module.AppServerClient.connect(daemon_info["socketPath"], timeout) as client:
            resp = client.request("account/read", {"refreshToken": False})
    except Exception as exc:
        base["checkError"] = type(exc).__name__
        return base
    if not isinstance(resp, dict):
        base["checkError"] = "InvalidResponse"
        return base

    account = resp.get("account") if isinstance(resp.get("account"), dict) else None
    routing = resp.get("workspaceRouting") if isinstance(resp.get("workspaceRouting"), dict) else {}
    req_openai = resp.get("requiresOpenaiAuth")
    base.update(
        authenticated=bool(account),
        type=account.get("type") if account and isinstance(account.get("type"), str) else None,
        email=account.get("email") if account and isinstance(account.get("email"), str) else None,
        planType=(
            account.get("planType") if account and isinstance(account.get("planType"), str) else None
        ),
        workspaceName=(
            account.get("workspaceName")
            if account and isinstance(account.get("workspaceName"), str)
            else None
        ),
        requiresOpenaiAuth=req_openai if isinstance(req_openai, bool) else None,
        chatgptAccountId=(
            routing.get("chatgptAccountId")
            if isinstance(routing.get("chatgptAccountId"), str)
            else None
        ),
    )
    return base


def detect_warnings(daemon, local_auth, provider):
    warnings = []
    requires_openai = daemon.get("requiresOpenaiAuth")
    if requires_openai is None:
        requires_openai = provider.get("requiresOpenaiAuth")

    if daemon.get("status") == "running" and "checkError" not in daemon:
        if daemon.get("authenticated") and local_auth.get("present") and local_auth.get("status") == "ok":
            d_email = daemon.get("email")
            f_email = local_auth.get("email")
            d_acct = daemon.get("chatgptAccountId")
            f_acct = local_auth.get("accountId")
            if d_email and f_email and d_email != f_email:
                warnings.append(
                    f"Running Codex daemon account ({d_email}) differs from ~/.codex/auth.json "
                    f"({f_email}). Reload the daemon if you switched accounts."
                )
            elif d_acct and f_acct and d_acct != f_acct:
                warnings.append(
                    "Running Codex daemon account ID differs from ~/.codex/auth.json. "
                    "Reload the daemon if you switched accounts."
                )
        elif requires_openai is not False and not daemon.get("authenticated"):
            warnings.append("Running Codex daemon requires OpenAI auth and is not signed in.")
    elif daemon.get("status") != "running" and requires_openai is not False:
        if not local_auth.get("present") or (
            not local_auth.get("hasTokens") and not local_auth.get("hasApiKey")
        ):
            warnings.append("No usable credentials found in ~/.codex/auth.json.")

    if (
        local_auth.get("present")
        and local_auth.get("tokenExpired") is True
        and not local_auth.get("hasRefreshToken")
        and not local_auth.get("hasApiKey")
    ):
        warnings.append("Local ~/.codex/auth.json token is expired and has no refresh token.")

    return warnings


def _effective_summary(daemon, local_auth, provider):
    requires_openai = daemon.get("requiresOpenaiAuth")
    if requires_openai is None:
        requires_openai = provider.get("requiresOpenaiAuth")

    if daemon.get("status") == "running" and "checkError" not in daemon:
        if daemon.get("authenticated"):
            return (
                True,
                daemon.get("type"),
                daemon.get("email"),
                daemon.get("planType"),
                requires_openai,
            )
        if requires_openai is False:
            return (True, "custom_provider", None, None, False)
        return (False, None, None, None, requires_openai)

    if requires_openai is False:
        has_custom_cred = bool(provider.get("hasBearerToken") or provider.get("envKey"))
        return (has_custom_cred or not provider.get("custom"), "custom_provider", None, None, False)

    if local_auth.get("present") and local_auth.get("status") == "ok":
        if local_auth.get("hasTokens"):
            return (
                True,
                local_auth.get("authMode") or "chatgpt",
                local_auth.get("email"),
                local_auth.get("planType"),
                requires_openai,
            )
        if local_auth.get("hasApiKey"):
            return (True, local_auth.get("authMode") or "apiKey", None, None, requires_openai)
    return (False, None, None, None, requires_openai)


def status():
    daemon = read_daemon_auth()
    local_auth = read_local_auth()
    provider = read_local_provider()
    warnings = detect_warnings(daemon, local_auth, provider)
    authenticated, auth_type, account, plan, requires_openai = _effective_summary(
        daemon, local_auth, provider
    )
    return {
        "product": "codex",
        "authenticated": authenticated,
        "authType": auth_type,
        "activeAccount": account,
        "planType": plan,
        "requiresOpenaiAuth": requires_openai,
        "provider": provider,
        "daemon": daemon,
        "localAuth": local_auth,
        "warnings": warnings,
    }


def check_daemon(daemon_info):
    """Compact auth fields merged into `codex daemon status --check`."""
    daemon = read_daemon_auth(daemon_info)
    if daemon.get("checkError"):
        raise RuntimeError(daemon["checkError"])
    local_auth = read_local_auth()
    provider = read_local_provider()
    warnings = detect_warnings(daemon, local_auth, provider)
    authenticated, auth_type, account, plan, requires_openai = _effective_summary(
        daemon, local_auth, provider
    )
    return {
        "authenticated": authenticated,
        "authType": auth_type,
        "authAccount": account,
        "authPlan": plan,
        "requiresOpenaiAuth": requires_openai,
        "authWarnings": warnings,
    }


def format_text(info):
    lines = ["Codex Auth"]
    provider = info.get("provider") or {}
    model_provider = provider.get("modelProvider") or "-"
    if provider.get("custom"):
        details = [x for x in (provider.get("providerName"), provider.get("baseUrl")) if x]
        if provider.get("requiresOpenaiAuth") is False:
            details.append("requiresOpenaiAuth=false")
        suffix = f" ({', '.join(details)})" if details else " (custom)"
        lines.append(f"  Provider:        {model_provider}{suffix}")
    else:
        lines.append(f"  Provider:        {model_provider} (default)")

    account = info.get("activeAccount") or (
        f"({info['authType']})" if info.get("authType") else "-"
    )
    meta = []
    if info.get("authType") and info.get("activeAccount"):
        meta.append(info["authType"])
    if info.get("planType"):
        meta.append(f"plan={info['planType']}")
    if info.get("requiresOpenaiAuth") is False:
        meta.append("custom-provider-auth")
    meta_str = f" ({', '.join(meta)})" if meta else ""
    lines.append(f"  Active account:  {account}{meta_str}")

    daemon = info.get("daemon") or {}
    if daemon.get("status") == "running":
        lines.append(
            f"  Running Daemon:  PID {daemon.get('pid') or '-'}, "
            f"version {daemon.get('version') or '-'}, started {daemon.get('startedAt') or '-'}"
        )
        if daemon.get("checkError"):
            lines.append(f"    Auth check:    failed ({daemon['checkError']})")
        else:
            valid = "yes" if daemon.get("authenticated") else "no"
            parts = []
            if daemon.get("type"):
                parts.append(f"type={daemon['type']}")
            if daemon.get("email"):
                parts.append(f"email={daemon['email']}")
            if daemon.get("planType"):
                parts.append(f"plan={daemon['planType']}")
            if daemon.get("workspaceName"):
                parts.append(f"workspace={daemon['workspaceName']}")
            if daemon.get("requiresOpenaiAuth") is not None:
                parts.append(f"requiresOpenaiAuth={str(daemon['requiresOpenaiAuth']).lower()}")
            detail = f" ({', '.join(parts)})" if parts else ""
            lines.append(f"    Auth valid:    {valid}{detail}")
    else:
        lines.append(f"  Running Daemon:  {daemon.get('status', 'stopped')}")

    local = info.get("localAuth") or {}
    if not local.get("present"):
        lines.append("  Local Auth File: absent (~/.codex/auth.json)")
    elif local.get("status") != "ok":
        lines.append(f"  Local Auth File: {local.get('status')} (~/.codex/auth.json)")
    else:
        parts = []
        if local.get("authMode"):
            parts.append(f"mode={local['authMode']}")
        if local.get("email"):
            parts.append(f"email={local['email']}")
        if local.get("planType"):
            parts.append(f"plan={local['planType']}")
        if local.get("hasTokens"):
            parts.append(f"refresh={'yes' if local.get('hasRefreshToken') else 'no'}")
        if local.get("hasApiKey"):
            parts.append("apiKey=present")
        if local.get("lastRefresh"):
            parts.append(f"lastRefresh={local['lastRefresh']}")
        lines.append(f"  Local Auth File: {', '.join(parts) or 'present'} (~/.codex/auth.json)")

    warnings = info.get("warnings") or []
    if warnings:
        lines.append("  Warnings:")
        for item in warnings:
            lines.append(f"    - {item}")
    return "\n".join(lines)
