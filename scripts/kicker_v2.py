#!/usr/bin/env python3
"""Private helper for agent-subscription-kicker-v2.sh.

Never log exception text from credential/HTTP/SQLite operations. JWT decoding
below checks consistency of local snapshots, NOT cryptographic authenticity.
"""
import argparse
import base64
import contextlib
import datetime as dt
import hashlib
import http.client
import json
import math
import os
from pathlib import Path
import re
import shlex
import shutil
import signal
import socket
import sqlite3
import stat
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.parse
import urllib.request

API_TIMEOUT = 20
KICK_TIMEOUT = 120
MAX_RESPONSE = 128 * 1024
SERVICE = "agent-subscription-kicker.service"
PROMPT = 'Reply with exactly "OK". Do not use tools.'


class Failure(Exception):
    """Only static public diagnostics may be passed to this exception."""


def label(value):
    return "".join(c for c in str(value) if c.isprintable())[:160]


def log(message):
    print(f"[{dt.datetime.now().astimezone().isoformat(timespec='seconds')}] {message}",
          file=sys.stderr, flush=True)


def object_value(value):
    if not isinstance(value, dict):
        raise Failure("invalid_object")
    return value


def text_value(value):
    if not isinstance(value, str) or not value.strip():
        raise Failure("missing_required_text")
    return value


def json_decode(data):
    try:
        return json.loads(data, parse_constant=lambda _: (_ for _ in ()).throw(ValueError()))
    except (ValueError, UnicodeError):
        raise Failure("invalid_json") from None


def read_json(path, limit=4 * 1024 * 1024, private=False):
    try:
        fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
        with os.fdopen(fd, "rb") as stream:
            info = os.fstat(stream.fileno())
            if not stat.S_ISREG(info.st_mode) or info.st_size > limit:
                raise Failure("invalid_file")
            if private and (info.st_uid != os.geteuid() or info.st_nlink != 1 or info.st_mode & 0o077):
                raise Failure("unsafe_file_permissions")
            data = stream.read(limit + 1)
        if len(data) > limit:
            raise Failure("file_too_large")
        return object_value(json_decode(data))
    except OSError:
        raise Failure("file_unavailable") from None


def atomic_write(path, text, mode=0o600):
    path = Path(path)
    fd, temporary = tempfile.mkstemp(prefix=f".{path.name}.", dir=path.parent)
    try:
        with os.fdopen(fd, "w") as stream:
            os.fchmod(stream.fileno(), mode)
            stream.write(text)
        os.replace(temporary, path)
    finally:
        with contextlib.suppress(FileNotFoundError):
            os.unlink(temporary)


def write_json(path, value):
    atomic_write(path, json.dumps(value, ensure_ascii=True))


class NoRedirect(urllib.request.HTTPRedirectHandler):
    def redirect_request(self, req, fp, code, msg, headers, newurl):
        return None


@contextlib.contextmanager
def request_deadline(seconds):
    # urllib's socket timeout is an inactivity timeout. Match the telemetry
    # client's total request deadline, including a server that drips response bytes.
    def expired(signum, frame):
        raise Failure("timed_out")
    previous = signal.signal(signal.SIGALRM, expired)
    timer = signal.setitimer(signal.ITIMER_REAL, seconds)
    started = time.monotonic()
    try:
        yield
    finally:
        signal.setitimer(signal.ITIMER_REAL, 0)
        signal.signal(signal.SIGALRM, previous)
        if timer[0]:
            signal.setitimer(signal.ITIMER_REAL, max(0.001, timer[0] - (time.monotonic() - started)), timer[1])


def http_json(url, token, body=None, timeout=API_TIMEOUT, form=False):
    headers = {"Authorization": f"Bearer {token}", "Accept": "application/json"}
    data = None
    if body is not None:
        data = (urllib.parse.urlencode(body) if form else json.dumps(body)).encode()
        headers["Content-Type"] = ("application/x-www-form-urlencoded" if form else "application/json")
    request = urllib.request.Request(url, data=data, headers=headers)
    # In particular, never send the local capability through an inherited proxy.
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}), NoRedirect())
    try:
        with request_deadline(timeout), opener.open(request, timeout=timeout) as response:
            if not 200 <= response.status < 300:
                raise Failure("http_failed")
            length = response.headers.get("Content-Length")
            if length and (not length.isdecimal() or int(length) > MAX_RESPONSE):
                raise Failure("response_too_large")
            data = response.read(MAX_RESPONSE + 1)
            if len(data) > MAX_RESPONSE:
                raise Failure("response_too_large")
            return object_value(json_decode(data))
    except urllib.error.HTTPError as error:
        raise Failure(f"http_{error.code}") from None
    except (TimeoutError, socket.timeout):
        raise Failure("timed_out") from None
    except (urllib.error.URLError, OSError, ValueError, http.client.HTTPException):
        raise Failure("api_unavailable") from None


class QuotaApi:
    def __init__(self, path):
        descriptor = read_json(path, 4096, private=True)
        self.url = descriptor.get("baseUrl")
        self.token = descriptor.get("token")
        if (type(descriptor.get("schemaVersion")) is not int or descriptor["schemaVersion"] != 1
                or not isinstance(self.url, str)
                or not re.fullmatch(r"http://127\.0\.0\.1:[0-9]+/?", self.url)
                or not isinstance(self.token, str) or not re.fullmatch(r"[0-9a-fA-F]{64}", self.token)):
            raise Failure("invalid_api_descriptor")
        try:
            if not urllib.parse.urlsplit(self.url).port:
                raise ValueError()
        except ValueError:
            raise Failure("invalid_api_descriptor") from None
        self.url = self.url.rstrip("/")

    def providers(self):
        data = http_json(self.url + "/v1/quota/providers", self.token)
        providers = data.get("providers")
        if (type(data.get("schemaVersion")) is not int or data["schemaVersion"] != 1
                or data.get("app") != "codex" or not isinstance(providers, list) or len(providers) > 1024):
            raise Failure("invalid_catalog")
        result = {}
        for item in providers:
            item = object_value(item)
            ident = item.get("id")
            if (not isinstance(ident, str) or not ident or len(ident.encode()) > 512
                    or not ident.isprintable() or ident in result or not isinstance(item.get("name"), str)):
                raise Failure("invalid_catalog")
            result[ident] = item["name"]
        return result

    def query(self, provider):
        data = http_json(self.url + "/v1/quota/query", self.token,
                         {"app": "codex", "providerId": provider})
        if (type(data.get("schemaVersion")) is not int or data["schemaVersion"] != 1
                or data.get("app") != "codex" or data.get("providerId") != provider):
            raise Failure("response_identity_mismatch")
        status = data.get("status")
        if not isinstance(status, str):
            raise Failure("invalid_quota_status")
        if status in {"disabled", "not_available", "query_failed", "login_expired",
                      "credential_parse_failed", "timed_out"}:
            raise Failure(status)
        if status != "ok" or data.get("available") is not True:
            raise Failure("invalid_quota_status")
        result = object_value(data.get("result"))
        if object_value(result.get("quota")).get("success") is not True:
            raise Failure("quota_failed")
        return data


class CredentialsApi(QuotaApi):
    def credentials(self, provider):
        data = http_json(self.url + "/v1/auth/codex/access-token", self.token,
                         {"app": "codex", "providerId": provider}, timeout=70)
        if (type(data.get("schemaVersion")) is not int or data["schemaVersion"] != 1
                or data.get("app") != "codex" or data.get("providerId") != provider):
            raise Failure("credential_response_identity_mismatch")
        status = data.get("status")
        if not isinstance(status, str):
            raise Failure("invalid_credential_status")
        if status in {"disabled", "unsupported_provider", "not_available", "provider_changed",
                      "account_not_found", "login_expired", "credential_parse_failed",
                      "refresh_failed", "query_failed", "timed_out"}:
            raise Failure("credentials_" + status)
        if status != "ok":
            raise Failure("invalid_credential_status")
        return object_value(data.get("credentials"))


def provider_record(database, provider):
    try:
        with contextlib.closing(sqlite3.connect(Path(database).as_uri() + "?mode=ro", uri=True,
                                                timeout=2)) as connection:
            row = connection.execute(
                "SELECT settings_config,meta FROM providers WHERE app_type='codex' AND id=?",
                (provider,)).fetchone()
    except (sqlite3.Error, ValueError, OSError):
        raise Failure("database_unavailable") from None
    if row is None:
        raise Failure("provider_missing_from_database")
    return {"settings": object_value(json_decode(row[0] or "{}")),
            "meta": object_value(json_decode(row[1] or "{}"))}


def digest(value):
    return hashlib.sha256(json.dumps(value, sort_keys=True).encode()).hexdigest()


def jwt_claims(token):
    try:
        parts = text_value(token).split(".")
        if len(parts) != 3 or not all(parts):
            raise ValueError()
        decode = lambda s: object_value(json_decode(base64.urlsafe_b64decode(s + "=" * (-len(s) % 4))))
        header, claims = decode(parts[0]), decode(parts[1])
        if header.get("alg") in (None, "", "none"):
            raise ValueError()
        return claims
    except (ValueError, Failure):
        raise Failure("invalid_local_token") from None


def auth_identity(auth, check_expiry=False):
    auth = object_value(auth)
    if auth.get("auth_mode") != "chatgpt" or auth.get("OPENAI_API_KEY"):
        raise Failure("unsupported_auth_mode")
    tokens = object_value(auth.get("tokens"))
    workspace = text_value(tokens.get("account_id"))
    identity = jwt_claims(tokens.get("id_token"))
    subject = text_value(identity.get("sub"))
    claims = jwt_claims(tokens.get("access_token"))
    access_identity = object_value(claims.get("https://api.openai.com/auth"))
    id_identity = object_value(identity.get("https://api.openai.com/auth"))
    if (claims.get("sub") != subject or access_identity.get("chatgpt_account_id") != workspace
            or id_identity.get("chatgpt_account_id") != workspace):
        raise Failure("token_identity_mismatch")
    if check_expiry:
        expires = claims.get("exp")
        if (type(expires) not in (float, int) or not math.isfinite(expires)
                or expires <= time.time() + KICK_TIMEOUT + 60):
            raise Failure("access_token_expired_or_expiring")
        not_before = claims.get("nbf", 0)
        if type(not_before) not in (float, int) or not math.isfinite(not_before) or not_before > time.time():
            raise Failure("access_token_not_yet_valid")
    return workspace, subject


def toml_config(value):
    try:
        try:
            import tomllib
        except ImportError:
            import tomli as tomllib
    except ImportError:
        raise Failure("requires_python_tomllib_or_tomli") from None
    try:
        return tomllib.loads(value)
    except (ValueError, TypeError):
        raise Failure("invalid_provider_toml") from None


def native_auth_path(options):
    # codexfix.4 subscription::read_codex_credentials_from_file uses
    # codex_config::get_codex_auth_path, NOT the caller's CODEX_HOME.
    settings_path = Path(options["cc_switch_db"]).parent / "settings.json"
    settings = read_json(settings_path) if settings_path.exists() else {}
    override = settings.get("codexConfigDir")
    if override is not None and not isinstance(override, str):
        raise Failure("invalid_native_config_directory")
    directory = Path(override.strip()).expanduser() if override and override.strip() else Path.home() / ".codex"
    if not directory.is_absolute():
        raise Failure("ambiguous_native_config_directory")
    return directory / "auth.json"


def validate_credentials(options, record, target, provider=None):
    settings, meta = record["settings"], record["meta"]
    binding = object_value(meta.get("authBinding") or {})
    config = toml_config(settings.get("config", ""))
    # Subscription kicks must use native ChatGPT auth, never an arbitrary endpoint
    # that happens to appear beside an OAuth snapshot in the database.
    selected = config.get("model_provider", "openai")
    if selected != "openai" or object_value(config.get("model_providers", {})).get(selected):
        raise Failure("unsupported_subscription_routing")
    if target == "codexOAuth":
        if binding.get("source") != "managed_account" or binding.get("authProvider") != "codex_oauth":
            raise Failure("managed_binding_missing")
        account_id = text_value(binding.get("accountId")).strip()
        # The app is the sole authority for managed tokens; never read a stale
        # auth snapshot or a refresh token from the database / managed store.
        bundle = CredentialsApi(options["credentials_api_file"]).credentials(provider)
        if bundle.get("accountId") != account_id:
            raise Failure("managed_identity_mismatch")
        if provider_record(options["cc_switch_db"], provider) != record:
            raise Failure("provider_changed_during_credentials")
        expires = bundle.get("expiresAt")
        if (type(expires) not in (int, float) or not math.isfinite(expires)
                or expires <= (time.time() + KICK_TIMEOUT + 60) * 1000):
            raise Failure("access_token_expired_or_expiring")
        auth = {"auth_mode": "chatgpt", "OPENAI_API_KEY": None,
                "last_refresh": text_value(bundle.get("lastRefresh")),
                "tokens": {"account_id": text_value(bundle.get("chatgptAccountId")),
                           "access_token": text_value(bundle.get("accessToken")),
                           "id_token": text_value(bundle.get("idToken"))}}
    elif target == "subscriptionTool":
        auth = object_value(settings.get("auth"))
        identity = auth_identity(auth)
        if binding.get("source") == "managed_account" or meta.get("providerType") == "codex_oauth":
            raise Failure("quota_target_binding_mismatch")
        if auth_identity(read_json(native_auth_path(options))) != identity:
            raise Failure("native_identity_mismatch")
    else:
        raise Failure("unsupported_quota_target")
    auth_identity(auth, check_expiry=True)
    tokens = auth["tokens"]
    # Empty string retains the Codex auth schema, but cannot rotate a real token.
    isolated_auth = {"auth_mode": "chatgpt", "OPENAI_API_KEY": None,
                     "tokens": {k: tokens[k] for k in ("id_token", "access_token", "account_id")}}
    isolated_auth["tokens"]["refresh_token"] = ""
    if isinstance(auth.get("last_refresh"), str):
        isolated_auth["last_refresh"] = auth["last_refresh"]
    return isolated_auth


def reset_epoch(value):
    if type(value) is int and value > 0:
        return value
    if isinstance(value, str):
        if value.isdecimal() and int(value) > 0:
            return int(value)
        try:
            stamp = dt.datetime.fromisoformat(value.replace("Z", "+00:00"))
            if stamp.tzinfo is not None and stamp.timestamp() > 0:
                return int(stamp.timestamp())
        except (ValueError, OverflowError):
            pass
    raise Failure("invalid_reset_timestamp")


def tiers_from(data):
    result = data["result"]
    if result.get("type") == "script":
        return None
    if result.get("type") != "subscription":
        raise Failure("unsupported_quota_result")
    tiers = result["quota"].get("tiers")
    if not isinstance(tiers, list) or not tiers:
        raise Failure("no_usable_tiers")
    parsed = []
    names = set()
    for tier in tiers:
        tier = object_value(tier)
        name = text_value(tier.get("name"))
        utilization = tier.get("utilization")
        if name in names or not name.isprintable():
            raise Failure("invalid_tier_name")
        if type(utilization) not in (float, int) or not math.isfinite(utilization) or not 0 <= utilization <= 100:
            raise Failure("invalid_utilization")
        names.add(name)
        # A missing reset cannot identify a window. Reject the sample rather than
        # partially kicking it, and retry a fresh sample on the next poll.
        parsed.append((name, reset_epoch(tier.get("resetsAt")), utilization))
    return parsed


def notify(options, provider, event, summary):
    if options["check_only"] or not options.get("message_pusher_url"):
        return
    try:
        path = Path(options["message_pusher_token_file"])
        # Read at send time; never copy the notification credential into state.
        with path.open("rb") as stream:
            token = stream.read(4097).decode().strip()
        if not re.fullmatch(r"[A-Za-z0-9._~-]{1,4096}", token):
            raise Failure("invalid_push_token")
        title = {"required": "Required", "succeeded": "Succeeded", "failed": "Failed"}[event]
        content = (f"Detected a new 0 util quota window ({summary} 本地时间)" if event == "required"
                   else f"Codex quota kick {event} ({summary} 本地时间)")
        response = http_json(
            options["message_pusher_url"].rstrip("/") + "/push/"
            + urllib.parse.quote(options["message_pusher_username"], safe=""), token,
            {"title": f"Agent Sub Kicker: Codex Quota Kick {title}", "description": provider,
             "content": content, "channel": options["message_pusher_channel"]}, timeout=10, form=True)
        if response.get("success") is not True:
            raise Failure("push_failed")
        log(f"provider={label(provider)} notification=kick-{event} succeeded")
    except (Failure, OSError, UnicodeError, ValueError):
        log(f"provider={label(provider)} notification=kick-{event} failed")


def kick(options, record, target, provider, runtime):
    # Recheck after notification delivery, which may itself take ten seconds.
    if provider_record(options["cc_switch_db"], provider) != record:
        raise Failure("provider_changed_before_kick")
    auth = validate_credentials(options, record, target, provider)
    with tempfile.TemporaryDirectory(prefix="kick-", dir=runtime) as directory:
        home = Path(directory)
        codex_home = home / ".codex"
        work = home / "work"
        codex_home.mkdir(mode=0o700)
        work.mkdir(mode=0o700)
        write_json(codex_home / "auth.json", auth)
        # The provider was parsed and native subscription routing validated above.
        # Never import its unrelated hooks, projects, MCPs or credential backend.
        atomic_write(codex_home / "config.toml",
                     'model_provider = "openai"\ncli_auth_credentials_store = "file"\n')
        env = os.environ.copy()
        for key in list(env):
            if key.startswith(("CODEX_", "OPENAI_", "CHATGPT_")):
                env.pop(key)
        env.update(HOME=str(home), CODEX_HOME=str(codex_home),
                   XDG_CONFIG_HOME=str(home / ".config"), XDG_DATA_HOME=str(home / ".local/share"),
                   XDG_CACHE_HOME=str(home / ".cache"), XDG_STATE_HOME=str(home / ".local/state"))
        if options.get("proxy"):
            for key in ("http_proxy", "https_proxy", "all_proxy", "ftp_proxy"):
                env[key] = env[key.upper()] = options["proxy"]
            env["no_proxy"] = env["NO_PROXY"] = "localhost,127.0.0.1,::1"
        command = [options["codex_binary"], "exec", "--ephemeral", "--ignore-rules",
                   "--skip-git-repo-check", "--sandbox", "read-only", "--cd", str(work),
                   "--color", "never", "--model", options["model"],
                   "-c", 'model_reasoning_effort="low"', "-c", 'model_verbosity="low"', PROMPT]
        process = None
        try:
            # Outputs can contain credential-bearing upstream errors. Report only
            # the exit status; never retain or relay raw Codex stdout/stderr.
            process = subprocess.Popen(command, env=env, cwd=work, stdin=subprocess.DEVNULL,
                                       stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL,
                                       start_new_session=True)
            status = process.wait(timeout=KICK_TIMEOUT)
            if status:
                raise Failure(f"codex_exit_{status}")
        except subprocess.TimeoutExpired:
            raise Failure("kick_timed_out") from None
        except OSError:
            raise Failure("codex_start_failed") from None
        finally:
            if process is not None:
                # Kill any remaining descendants as well, before deleting auth.
                with contextlib.suppress(ProcessLookupError):
                    os.killpg(process.pid, signal.SIGKILL)
                process.wait()


def binding_identity(record):
    meta, settings = record["meta"], record["settings"]
    binding = meta.get("authBinding")
    if isinstance(binding, dict) and binding.get("source") == "managed_account":
        # Rotated JWTs / old settings snapshots do not define the account.
        return digest([binding, meta.get("providerType"), meta.get("usage_script"), settings.get("config")])
    auth = settings.get("auth") or {}
    try:
        identity = auth_identity(auth)
    except Failure:
        identity = None
    return digest([binding, identity, meta.get("providerType"), meta.get("usage_script")])


def local_reset(reset):
    try:
        return dt.datetime.fromtimestamp(reset).astimezone().strftime("%Y-%m-%d %H:%M:%S")
    except (ValueError, OverflowError, OSError):
        raise Failure("invalid_reset_timestamp") from None


def process_provider(options, api, provider, state, runtime):
    record = provider_record(options["cc_switch_db"], provider)
    identity = binding_identity(record)
    if state.get("identity") != identity:
        state.clear()
        state.update(identity=identity, windows={}, failure_active=False)
    # A native-account switch during the quota request must not attribute the
    # preceding account's observation to the new one. Managed calls ignore this.
    native_before = None
    if record["meta"].get("providerType") != "codex_oauth" and not record["meta"].get("authBinding"):
        try:
            native_before = auth_identity(read_json(native_auth_path(options)))
        except Failure:
            pass
    data = api.query(provider)
    if provider_record(options["cc_switch_db"], provider) != record:
        raise Failure("provider_changed_during_query")
    tiers = tiers_from(data)
    if tiers is None:
        balances = data["result"]["quota"].get("data")
        if not isinstance(balances, list):
            raise Failure("invalid_script_result")
        rows = []
        for item in balances:
            item = object_value(item)
            amounts = []
            for key in ("total", "used", "remaining"):
                value = item.get(key)
                if type(value) in (int, float) and math.isfinite(value):
                    amounts.append(f"{key}={value:g}")
            rows.append(f"{label(item.get('planName') or 'balance')}: " + ", ".join(amounts)
                        + f" {label(item.get('unit') or '')}")
        return " | ".join(rows) + "; script quota; no kick", True
    kind = object_value(object_value(data.get("target")).get("kind")).get("kind")
    if kind == "subscriptionTool":
        if native_before is None or native_before != auth_identity(read_json(native_auth_path(options))):
            raise Failure("native_identity_changed_during_query")
    windows = state["windows"]
    candidates = []
    messages = []
    for name, reset, utilization in tiers:
        previous = windows.get(name)
        changed = previous is None or abs(reset - previous) > options["tolerance"]
        description = "initialized" if previous is None else "changed" if changed else "unchanged"
        messages.append(f"{label(name)} {description} utilization={utilization:g}% reset={local_reset(reset)}")
        if changed and utilization == 0:
            candidates.append((name, reset))
        else:
            windows[name] = reset
    # In check-only mode, validate even nonzero/unchanged subscription snapshots.
    if options["check_only"]:
        validate_credentials(options, record, kind, provider)
        action = "would kick" if candidates else "no kick"
        return " | ".join(messages) + f"; credentials valid; {action} (check-only)", True
    if not candidates:
        return " | ".join(messages) + "; no kick", True
    summary = ", ".join(f"{label(name)}={local_reset(reset)}" for name, reset in candidates)
    try:
        validate_credentials(options, record, kind, provider)
        notify(options, provider, "required", summary)
        kick(options, record, kind, provider, runtime)
    except Failure as error:
        if not state.get("failure_active"):
            state["failure_active"] = True
            notify(options, provider, "failed", summary)
        return " | ".join(messages) + f"; no successful kick: {error}", False
    for name, reset in candidates:
        windows[name] = reset
    state["failure_active"] = False
    notify(options, provider, "succeeded", summary)
    return " | ".join(messages) + "; kicked (command succeeded)", True


def cycle(runtime):
    options = read_json(runtime / "options.json")
    state_file = Path(options.get("state_file") or runtime / "state.json")
    state_file.parent.mkdir(parents=True, exist_ok=True, mode=0o700)
    state = read_json(state_file) if state_file.exists() else {}
    try:
        api = QuotaApi(options["quota_api_file"])
        catalog = api.providers()
    except Failure as error:
        log(f"check result: quota API failed: {error}; no kick")
        return 1
    summaries = []
    success = True
    for provider in options["providers"]:
        try:
            if provider not in catalog:
                raise Failure("provider_missing_from_catalog")
            summary, ok = process_provider(options, api, provider, state.setdefault(provider, {}), runtime)
        except Failure as error:
            summary, ok = f"{error}; no kick", False
        summaries.append(f"provider {label(provider)} ({label(catalog.get(provider, 'unknown'))}): {summary}")
        success = success and ok
        # Persist only window/identity/notification state, never credentials.
        write_json(state_file, state)
    log("check result: " + " | ".join(summaries))
    return 0 if success else 1


def parser():
    result = argparse.ArgumentParser(prog="agent-subscription-kicker-v2.sh",
                                     description="Poll explicit Codex providers via the cc-switch local quota API.")
    result.add_argument("action", choices=("configure", "cycle", "install", "uninstall"), help=argparse.SUPPRESS)
    result.add_argument("--providers", help="Required comma-separated exact Provider IDs")
    result.add_argument("--cc-switch-db", help="Read-only source database (default: CC_SWITCH_DB or ~/.cc-switch/cc-switch.db)")
    result.add_argument("--quota-api-file", help="Discovery file (default: CC_SWITCH_QUOTA_API_FILE or beside database)")
    result.add_argument("--credentials-api-file", help="Credential discovery (default: CC_SWITCH_CREDENTIALS_API_FILE or beside database)")
    result.add_argument("--state-file", help="Window state (default: XDG_STATE_HOME/agent-subscription-kicker/state-v2.json)")
    result.add_argument("--interval", type=int, default=60, help="Seconds between polling cycles (default: 60)")
    result.add_argument("--reset-at-tolerance", default="auto", help="Seconds or auto=interval/4")
    result.add_argument("--model", default="gpt-5.6-luna", help="Kick model (default: gpt-5.6-luna)")
    result.add_argument("--proxy", help="Outbound proxy for the Codex subprocess only")
    result.add_argument("--once", action="store_true", help="One cycle; nonzero exit on any query/validation/kick failure")
    result.add_argument("--check-only", action="store_true", help="Query and validate without kicks or notifications")
    for option in ("url", "username", "channel", "token-file"):
        result.add_argument("--message-pusher-" + option)
    result.add_argument("--runtime-dir", type=Path, help=argparse.SUPPRESS)
    result.add_argument("--entrypoint", type=Path, help=argparse.SUPPRESS)
    return result


def absolute(value):
    return str(Path(value).expanduser().absolute())


def options_from(args):
    if not args.providers:
        raise Failure("--providers is required")
    providers = [p.strip() for p in args.providers.split(",")]
    if (any(not p or not p.isprintable() or len(p.encode()) > 512 for p in providers)
            or len(providers) != len(set(providers))):
        raise Failure("--providers must contain distinct nonempty printable IDs")
    if args.interval <= 0:
        raise Failure("--interval must be positive")
    if args.reset_at_tolerance != "auto" and not re.fullmatch(r"[0-9]+", args.reset_at_tolerance):
        raise Failure("--reset-at-tolerance must be auto or nonnegative seconds")
    if not args.model or not args.model.isprintable():
        raise Failure("--model must be nonempty printable text")
    database = absolute(args.cc_switch_db or os.environ.get("CC_SWITCH_DB") or Path.home() / ".cc-switch/cc-switch.db")
    api_file = absolute(args.quota_api_file or os.environ.get("CC_SWITCH_QUOTA_API_FILE")
                        or Path(database).with_name("quota-api.json"))
    credential_file = absolute(args.credentials_api_file or os.environ.get("CC_SWITCH_CREDENTIALS_API_FILE")
                               or Path(database).with_name("credentials-api.json"))
    state_file = absolute(args.state_file or Path(os.environ.get("XDG_STATE_HOME") or Path.home() / ".local/state")
                          / "agent-subscription-kicker/state-v2.json")
    result = vars(args).copy()
    for key in ("runtime_dir", "entrypoint", "action"):
        result.pop(key)
    result.update(providers=providers, cc_switch_db=database, quota_api_file=api_file,
                  credentials_api_file=credential_file, state_file=state_file,
                  tolerance=args.interval // 4 if args.reset_at_tolerance == "auto" else int(args.reset_at_tolerance),
                  codex_binary=shutil.which("codex"))
    if not args.check_only and not result["codex_binary"]:
        raise Failure("codex executable not found")
    toml_config("")  # Detect a missing TOML parser before entering a resident loop.
    push = [result["message_pusher_" + field] for field in ("url", "username", "channel", "token_file")]
    if any(value is not None for value in push):
        if not all(push):
            raise Failure("all four --message-pusher options are required together")
        url = urllib.parse.urlsplit(push[0])
        if url.scheme not in ("http", "https") or not url.netloc or url.username or url.password or url.query or url.fragment:
            raise Failure("invalid_message_pusher_url")
        result["message_pusher_token_file"] = absolute(push[3])
    if args.proxy:
        url = urllib.parse.urlsplit(args.proxy)
        if url.scheme not in ("http", "https", "socks5", "socks5h") or not url.netloc:
            raise Failure("invalid_proxy_url")
    return result


def systemctl(*arguments, check=True):
    try:
        result = subprocess.run(["systemctl", "--user", *arguments], check=False, timeout=45,
                                stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    except (OSError, subprocess.TimeoutExpired):
        raise Failure("systemctl_unavailable_or_timed_out") from None
    if check and result.returncode:
        raise Failure("systemctl_failed")


def systemd_quote(value, exec_start=False):
    if any(c in value for c in "\n\r\x00"):
        raise Failure("invalid_service_path_or_environment")
    value = value.replace("\\", "\\\\").replace('"', '\\"').replace("%", "%%")
    if exec_start:
        value = value.replace("$", "$$")
    return '"' + value + '"'


def systemd_path(value):
    if any(c in value for c in "\n\r\x00"):
        raise Failure("invalid_service_path")
    return value.replace("\\", "\\\\").replace("%", "%%")


def service(args):
    config_dir = Path(os.environ.get("XDG_CONFIG_HOME") or Path.home() / ".config")
    if not config_dir.is_absolute():
        raise Failure("XDG_CONFIG_HOME must be absolute")
    destination = config_dir / "systemd/user" / SERVICE
    if args.action == "uninstall":
        systemctl("disable", "--now", SERVICE, check=destination.exists() or destination.is_symlink())
        destination.unlink(missing_ok=True)
        systemctl("daemon-reload")
        log(f"uninstalled {SERVICE}")
        return
    if args.once or args.check_only:
        raise Failure("install does not accept --once or --check-only")
    options = options_from(args)
    entrypoint = args.entrypoint.absolute()
    artifact = entrypoint.parent / "artifacts"
    unit_dir = artifact / "systemd"
    wrapper = artifact / "agent-subscription-kicker-v2.sh"
    unit = unit_dir / SERVICE
    command = [str(Path(shutil.which("bash")).absolute()), str(entrypoint),
               "--providers", ",".join(options["providers"])]
    for field in ("cc_switch_db", "quota_api_file", "credentials_api_file", "state_file", "interval", "reset_at_tolerance", "model", "proxy",
                  "message_pusher_url", "message_pusher_username", "message_pusher_channel", "message_pusher_token_file"):
        if options.get(field) is not None:
            command += ["--" + field.replace("_", "-"), str(options[field])]
    unit_text = ("[Unit]\nDescription=Agent subscription quota kicker\n"
                 "Wants=network-online.target\nAfter=network-online.target\n\n[Service]\nType=simple\n"
                 + "WorkingDirectory=" + systemd_path(str(entrypoint.parent)) + "\n"
                 + "Environment=" + systemd_quote("HOME=" + str(Path.home())) + "\n"
                 + "Environment=" + systemd_quote("PATH=" + os.environ.get("PATH", "/usr/bin:/bin")) + "\n"
                 + "ExecStart=" + systemd_quote(str(wrapper), exec_start=True) + "\n"
                 + "UMask=0077\nRestart=on-failure\nRestartSec=15\nKillMode=control-group\n"
                 "TimeoutStopSec=30\n\n[Install]\nWantedBy=default.target\n")
    unit_dir.mkdir(parents=True, exist_ok=True)
    destination.parent.mkdir(parents=True, exist_ok=True)
    atomic_write(wrapper, "#!/usr/bin/env bash\nset -eu\nexec " + shlex.join(command) + "\n", 0o700)
    atomic_write(unit, unit_text, 0o644)
    temporary_link = destination.parent / ("." + SERVICE + f".{os.getpid()}")
    try:
        temporary_link.symlink_to(unit)
        temporary_link.replace(destination)
    finally:
        temporary_link.unlink(missing_ok=True)
    systemctl("daemon-reload")
    systemctl("enable", SERVICE)
    systemctl("restart", SERVICE)
    systemctl("is-active", "--quiet", SERVICE)
    log(f"installed and started {SERVICE}")


def interrupted(signum, frame):
    raise KeyboardInterrupt()


def main():
    os.umask(0o077)
    signal.signal(signal.SIGTERM, interrupted)
    args = parser().parse_args()
    try:
        if args.action in ("install", "uninstall"):
            service(args)
        elif args.action == "configure":
            options = options_from(args)
            write_json(args.runtime_dir / "options.json", options)
            print(options["interval"], int(options["once"]))
        else:
            return cycle(args.runtime_dir)
        return 0
    except Failure as error:
        log(str(error))
        return 2
    except KeyboardInterrupt:
        return 130
    except (OSError, ValueError, TypeError, KeyError):
        # No traceback: source files and subprocess errors can contain secrets.
        log("local configuration or runtime operation failed")
        return 2


if __name__ == "__main__":
    sys.exit(main())
