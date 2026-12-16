"""Read-only authentication diagnostics for Antigravity (AGY).

Never prints or returns tokens, never unlocks a locked keyring, never mutates
auth state, and never sends inference requests.
"""

import base64
from contextlib import closing
from datetime import datetime, timezone
import http.client
import json
import os
from pathlib import Path
import re
import shutil
import stat
import subprocess

from . import agy_app, agy_hub, process

GEMINI_DIR = Path.home() / ".gemini"
CONFIG_DIR = Path.home() / ".config/antigravity"
MAX_CREDENTIAL_BYTES = 262144
KEYRING_SLOTS = (
    ("unified", "gemini", "antigravity-unified"),
    ("legacy", "gemini", "antigravity"),
)
SSH_ENV_KEYS = ("SSH_CONNECTION", "SSH_CLIENT", "SSH_TTY")
FRAC_RE = re.compile(r"\.(\d{6})\d+")
CLI_STATUS_RE = re.compile(r"Signed in as\s+(\S+)(?:\s+\(([^)]+)\))?")


def _unified_flag():
    return GEMINI_DIR / "antigravity-unified-session"


def _keyring_unavailable():
    return GEMINI_DIR / "cache/antigravity-keyring-unavailable"


def _gemini_config():
    return GEMINI_DIR / "config/config.json"


def _user_scope():
    return CONFIG_DIR / "credential-user-scope"


def _token_file(slot):
    if slot == "unified":
        return GEMINI_DIR / "jetski-standalone-oauth-token-unified"
    return GEMINI_DIR / "jetski-standalone-oauth-token"


def _iso_from_epoch(epoch):
    if epoch is None:
        return None
    try:
        return datetime.fromtimestamp(float(epoch), tz=timezone.utc).astimezone().isoformat(
            timespec="seconds"
        )
    except (OSError, OverflowError, ValueError):
        return None


def _parse_iso_expiry(value):
    if not isinstance(value, str) or not value.strip():
        return None, None
    text = value.strip()
    normalized = FRAC_RE.sub(r".\1", text)
    if normalized.endswith("Z"):
        normalized = normalized[:-1] + "+00:00"
    try:
        parsed = datetime.fromisoformat(normalized)
        if parsed.tzinfo is None:
            parsed = parsed.replace(tzinfo=timezone.utc)
        expired = parsed <= datetime.now(timezone.utc)
        return text, expired
    except ValueError:
        return text, None


def _jwt_email(token):
    if not isinstance(token, str):
        return None
    parts = token.split(".")
    if len(parts) != 3 or not parts[1]:
        return None
    try:
        padded = parts[1] + "=" * (-len(parts[1]) % 4)
        claims = json.loads(base64.urlsafe_b64decode(padded.encode("ascii")))
    except (ValueError, UnicodeDecodeError):
        return None
    if not isinstance(claims, dict):
        return None
    email = claims.get("email")
    return email.strip() if isinstance(email, str) and email.strip() else None


def parse_token_payload(raw):
    """Extract only non-secret identity and expiry metadata from a token JSON blob."""
    try:
        text = raw.decode("utf-8") if isinstance(raw, (bytes, bytearray)) else str(raw)
        if text.startswith("go-keyring-base64:"):
            encoded = text.removeprefix("go-keyring-base64:")
            text = base64.b64decode(encoded).decode("utf-8")
        data = json.loads(text)
    except (ValueError, UnicodeDecodeError):
        return {"status": "malformed"}
    if not isinstance(data, dict):
        return {"status": "malformed"}

    token = data.get("token") if isinstance(data.get("token"), dict) else {}
    email = data.get("id_token_email")
    email = email.strip() if isinstance(email, str) and email.strip() else None
    if not email:
        email = _jwt_email(data.get("id_token")) or _jwt_email(token.get("id_token"))
    auth_method = data.get("auth_method")
    auth_method = auth_method.strip() if isinstance(auth_method, str) and auth_method.strip() else None
    user_tier = data.get("user_tier")
    user_tier = user_tier.strip() if isinstance(user_tier, str) and user_tier.strip() else None
    expiry, expired = _parse_iso_expiry(token.get("expiry") or data.get("expiry"))
    refresh = token.get("refresh_token") or data.get("refresh_token")
    has_refresh = isinstance(refresh, str) and bool(refresh.strip())
    return {
        "status": "ok",
        "email": email,
        "authMethod": auth_method,
        "userTier": user_tier,
        "expiry": expiry,
        "expired": expired,
        "hasRefreshToken": has_refresh,
    }


def _read_config_adc():
    path = _gemini_config()
    try:
        st = path.lstat()
        if not stat.S_ISREG(st.st_mode) or st.st_size > MAX_CREDENTIAL_BYTES:
            return False
        data = json.loads(path.read_bytes())
    except (OSError, ValueError):
        return False
    if not isinstance(data, dict):
        return False
    settings = data.get("userSettings")
    return isinstance(settings, dict) and settings.get("enableAdc") is True


def _is_container_or_wsl(env):
    if env.get("WSL_DISTRO_NAME") or env.get("WSL_INTEROP"):
        return True
    if Path("/.dockerenv").exists():
        return True
    try:
        cgroup = (process.PROC / "1/cgroup").read_text(errors="replace")
        return any(marker in cgroup for marker in ("docker", "containerd", "kubepods"))
    except OSError:
        return False


def _dbus_socket_missing(address):
    if not address.startswith("unix:path="):
        return False
    sock = address.removeprefix("unix:path=").split(",", 1)[0]
    try:
        return not Path(sock).exists()
    except OSError:
        return True


def resolve_policy(
    env, *, config_adc=False, unified_flag=False, keyring_unavailable=False, container=False
):
    adc_reasons = []
    if env.get("AGY_ADC_AUTH", "").strip().lower() == "true":
        adc_reasons.append("AGY_ADC_AUTH")
    if env.get("AGY_CDE_SEAMLESS_AUTH", "").strip().lower() == "true":
        adc_reasons.append("AGY_CDE_SEAMLESS_AUTH")
    if config_adc:
        adc_reasons.append("config.json:enableAdc")
    if adc_reasons:
        return {"mode": "adc", "slot": "adc", "backend": "adc", "reasons": adc_reasons}

    slot = "unified" if unified_flag else "legacy"
    reasons = []
    if env.get("AGY_CLI_FORCE_FILE_TOKEN_STORAGE", "").strip().lower() == "true":
        reasons.append("force_file_env")
    if any(env.get(k, "").strip() for k in SSH_ENV_KEYS):
        reasons.append("ssh_session")
    dbus_addr = env.get("DBUS_SESSION_BUS_ADDRESS", "").strip()
    if not dbus_addr:
        reasons.append("no_dbus")
    elif _dbus_socket_missing(dbus_addr):
        reasons.append("dbus_unavailable")
    if container:
        reasons.append("container_or_wsl")
    if keyring_unavailable:
        reasons.append("keyring_unavailable_marker")
    return {
        "mode": "oauth",
        "slot": slot,
        "backend": "file" if reasons else "keyring",
        "reasons": reasons,
    }


def _import_secretstorage():
    try:
        import secretstorage

        return secretstorage
    except ImportError:
        return None


def _read_agy_cli_status(bus_address, active_slot):
    binary = shutil.which("agy")
    slots = {name: {"status": "uninspected"} for name, _, _ in KEYRING_SLOTS}
    if not binary:
        return {"state": "unavailable", "backend": "none", "slots": slots}
    env = os.environ.copy()
    for key in SSH_ENV_KEYS:
        env.pop(key, None)
    if bus_address:
        env["DBUS_SESSION_BUS_ADDRESS"] = bus_address
    try:
        result = subprocess.run(
            [binary, "login", "--status"],
            capture_output=True,
            text=True,
            timeout=5,
            env=env,
        )
    except (OSError, subprocess.SubprocessError) as exc:
        return {
            "state": "unavailable",
            "backend": "agy-cli",
            "error": type(exc).__name__,
            "slots": slots,
        }
    output = (result.stdout or "") + "\n" + (result.stderr or "")
    match = CLI_STATUS_RE.search(output)
    if result.returncode == 0 and match:
        entry = {
            "present": True,
            "status": "ok",
            "email": match.group(1),
            "authMethod": match.group(2),
        }
        if active_slot in slots:
            slots[active_slot] = entry
        return {"state": "ok", "backend": "agy-cli", "slots": slots}
    if active_slot in slots:
        slots[active_slot] = {"present": False}
    return {"state": "ok", "backend": "agy-cli", "slots": slots}


def read_keyring_slots(bus_address, active_slot, timeout=3.0):
    secretstorage = _import_secretstorage()
    if secretstorage is None:
        return _read_agy_cli_status(bus_address, active_slot)

    empty_slots = {name: {"present": False} for name, _, _ in KEYRING_SLOTS}
    if not bus_address:
        return {"state": "no_dbus", "backend": "secretstorage", "slots": empty_slots}

    previous = os.environ.get("DBUS_SESSION_BUS_ADDRESS")
    os.environ["DBUS_SESSION_BUS_ADDRESS"] = bus_address
    try:
        with closing(secretstorage.dbus_init()) as conn:
            sock = getattr(conn, "sock", None)
            if sock is not None and hasattr(sock, "settimeout"):
                sock.settimeout(timeout)
            collection = secretstorage.get_default_collection(conn)
            if collection.is_locked():
                locked_slots = {
                    name: {"present": None, "locked": True} for name, _, _ in KEYRING_SLOTS
                }
                return {"state": "locked", "backend": "secretstorage", "slots": locked_slots}
            slots = {}
            for slot_name, service, username in KEYRING_SLOTS:
                items = list(collection.search_items({"service": service, "username": username}))
                if not items:
                    slots[slot_name] = {"present": False}
                    continue
                items.sort(key=lambda item: item.get_modified() or 0, reverse=True)
                item = items[0]
                created_ts = item.get_created()
                modified_ts = item.get_modified()
                locked = bool(item.is_locked())
                entry = {
                    "present": True,
                    "locked": locked,
                    "count": len(items),
                    "created": _iso_from_epoch(created_ts),
                    "modified": _iso_from_epoch(modified_ts),
                    "_createdEpoch": created_ts,
                    "_modifiedEpoch": modified_ts,
                }
                if not locked:
                    entry.update(parse_token_payload(item.get_secret()))
                slots[slot_name] = entry
            return {"state": "ok", "backend": "secretstorage", "slots": slots}
    except Exception as exc:
        return {
            "state": "unavailable",
            "backend": "secretstorage",
            "error": type(exc).__name__,
            "slots": empty_slots,
        }
    finally:
        if previous is None:
            os.environ.pop("DBUS_SESSION_BUS_ADDRESS", None)
        else:
            os.environ["DBUS_SESSION_BUS_ADDRESS"] = previous


def read_file_slots():
    slots = {}
    for slot_name, _, _ in KEYRING_SLOTS:
        path = _token_file(slot_name)
        try:
            st = path.lstat()
        except FileNotFoundError:
            slots[slot_name] = {"present": False}
            continue
        except OSError:
            slots[slot_name] = {"present": True, "status": "unreadable"}
            continue
        if not stat.S_ISREG(st.st_mode) or st.st_size > MAX_CREDENTIAL_BYTES:
            slots[slot_name] = {"present": True, "status": "unreadable"}
            continue
        try:
            parsed = parse_token_payload(path.read_bytes())
        except OSError:
            parsed = {"status": "unreadable"}
        slots[slot_name] = {
            "present": True,
            "modified": _iso_from_epoch(st.st_mtime),
            "_modifiedEpoch": st.st_mtime,
            **parsed,
        }
    return slots


def _file_mtime(path):
    try:
        st = path.lstat()
        if stat.S_ISREG(st.st_mode):
            return st.st_mtime
    except OSError:
        pass
    return None


def _inspect_hub(
    *, config_adc, unified_flag, keyring_unavailable, container, proc=None, data=None, auth=None, models=None
):
    if proc is None:
        try:
            proc, data, _ = agy_hub.discover()
        except (OSError, RuntimeError, ValueError) as exc:
            return {"status": "unknown", "error": type(exc).__name__}
    if not proc:
        return {"status": "stopped"}
    data = data or {}
    ok = True if auth is not None else agy_hub.healthy(proc, data)
    started_epoch = process.started_at(proc)
    proc_env = process.environ(proc.pid)
    if proc_env is None:
        hub_policy = {
            "mode": "unknown",
            "slot": "unified" if unified_flag else "legacy",
            "backend": "unknown",
            "reasons": ["environ_unreadable"],
        }
    else:
        hub_policy = resolve_policy(
            proc_env,
            config_adc=config_adc,
            unified_flag=unified_flag,
            keyring_unavailable=keyring_unavailable,
            container=container,
        )
    result = {
        "status": "running" if ok else "unhealthy",
        "pid": proc.pid,
        "version": data.get("lsVersion"),
        "startedAt": _iso_from_epoch(started_epoch),
        "policy": hub_policy,
        "_startedEpoch": started_epoch,
    }
    if ok:
        if auth is None:
            try:
                auth = agy_hub.request(proc, data, "GetAuthStatus").get("authResult") or {}
                models = len(
                    agy_hub.request(proc, data, "GetCascadeModelConfigData").get("clientModelConfigs")
                    or []
                )
            except (OSError, RuntimeError, ValueError, KeyError, http.client.HTTPException) as exc:
                result["checkError"] = type(exc).__name__
                return result
        result.update(
            authenticated=auth.get("hasValidAuth", False) is True,
            sessionGeneration=auth.get("sessionGeneration"),
            models=models,
        )
    return result


def _inspect_app():
    try:
        info = agy_app.status()
    except OSError:
        return {"status": "unknown"}
    pid = info.get("pid")
    started = process.started_at(process.inspect(pid)) if pid else None
    return {
        "status": info.get("status", "unknown"),
        "pid": pid,
        "startedAt": _iso_from_epoch(started),
    }


def _select_active(desktop_policy, keyring_info, files):
    if desktop_policy["mode"] == "adc":
        return "adc", {"present": True, "authMethod": "adc"}
    slot = desktop_policy["slot"]
    if desktop_policy["backend"] == "keyring":
        kr = (keyring_info.get("slots") or {}).get(slot) or {}
        if kr.get("present") or kr.get("locked"):
            return f"keyring/{slot}", kr
    fl = files.get(slot) or {}
    if fl.get("present"):
        return f"file/{slot}", fl
    return f"{desktop_policy['backend']}/{slot}", {}


def detect_warnings(
    *,
    desktop_policy,
    shell_policy,
    keyring_info,
    files,
    hub_info,
    active_record,
    unified_flag_mtime,
    scope_mtime,
    keyring_unavailable,
):
    warnings = []
    slot = desktop_policy["slot"]
    inactive = "legacy" if slot == "unified" else "unified"
    slot_mismatch = False

    if desktop_policy["mode"] == "oauth":
        for store_label, store in (("keyring", keyring_info.get("slots") or {}), ("file", files)):
            active_entry = store.get(slot) or {}
            inactive_entry = store.get(inactive) or {}
            a_email = active_entry.get("email")
            i_email = inactive_entry.get("email")
            if a_email and i_email and a_email != i_email:
                slot_mismatch = True
                a_mod = active_entry.get("_modifiedEpoch") or 0
                i_mod = inactive_entry.get("_modifiedEpoch") or 0
                if i_mod and i_mod > a_mod:
                    warnings.append(
                        f"Inactive {inactive} {store_label} slot ({i_email}) was modified more recently "
                        f"than active {slot} slot ({a_email}); an external switcher may have written to the wrong slot."
                    )
                else:
                    warnings.append(
                        f"Both unified ({(store.get('unified') or {}).get('email')}) and legacy "
                        f"({(store.get('legacy') or {}).get('email')}) {store_label} slots exist with "
                        f"different accounts; active slot is {slot}."
                    )

    if hub_info.get("status") == "running":
        hub_policy = hub_info.get("policy") or {}
        reasons = hub_policy.get("reasons") or []
        if (
            hub_policy.get("backend") == "file"
            and desktop_policy.get("backend") == "keyring"
            and any(r in reasons for r in ("ssh_session", "no_dbus", "dbus_unavailable"))
        ):
            warnings.append(
                f"Running Hub bypassed Keyring ({', '.join(reasons)}) and uses file storage. "
                "Run ./agentctl agy hub reload to attach desktop D-Bus."
            )
        if hub_info.get("authenticated") is False or hub_info.get("models") == 0:
            warnings.append("Running Hub is not authenticated or has 0 available models.")
        hub_started = hub_info.get("_startedEpoch")
        if hub_started is not None:
            grace = hub_started + 5.0
            active_created = active_record.get("_createdEpoch") or 0
            active_modified = active_record.get("_modifiedEpoch") or 0
            stale = (
                (scope_mtime is not None and scope_mtime > grace)
                or (unified_flag_mtime is not None and unified_flag_mtime > grace)
                or (active_created > grace)
                or (slot_mismatch and active_modified > grace)
            )
            if stale:
                warnings.append(
                    f"Credential or slot state changed after Hub started ({hub_info.get('startedAt')}); "
                    "run ./agentctl agy hub reload if you switched accounts."
                )

    if (
        shell_policy.get("backend") == "file"
        and "ssh_session" in (shell_policy.get("reasons") or [])
        and desktop_policy.get("backend") == "keyring"
    ):
        warnings.append(
            "Current shell has SSH session variables; plain 'agy' commands bypass Keyring "
            "unless SSH_CONNECTION, SSH_CLIENT, and SSH_TTY are unset."
        )

    if keyring_info.get("state") == "locked":
        warnings.append("GNOME Keyring is locked; agentctl will not trigger an unlock prompt.")
    if keyring_unavailable:
        warnings.append(
            "Keyring unavailable marker exists (~/.gemini/cache/antigravity-keyring-unavailable); "
            "AGY is temporarily bypassing Keyring."
        )

    if desktop_policy["mode"] == "oauth" and keyring_info.get("state") != "locked":
        if not active_record.get("present"):
            warnings.append(
                f"No stored credential found for active {slot} slot ({desktop_policy['backend']})."
            )
        elif active_record.get("expired") is True and active_record.get("hasRefreshToken") is False:
            warnings.append(f"Active {slot} credential is expired and has no refresh token.")

    return warnings


def _strip_internal(obj):
    if isinstance(obj, dict):
        return {k: _strip_internal(v) for k, v in obj.items() if not k.startswith("_")}
    if isinstance(obj, list):
        return [_strip_internal(x) for x in obj]
    return obj


def _collect(*, proc=None, data=None, auth=None, models=None, include_app=True):
    config_adc = _read_config_adc()
    unified_flag_path = _unified_flag()
    unified_flag = unified_flag_path.exists()
    unified_flag_mtime = _file_mtime(unified_flag_path)
    keyring_unavailable = _keyring_unavailable().exists()
    scope_mtime = _file_mtime(_user_scope())
    container = _is_container_or_wsl(os.environ)

    shell_env = os.environ.copy()
    _, desktop_bus = process.desktop_dbus()
    desktop_env = shell_env.copy()
    if desktop_bus:
        desktop_env["DBUS_SESSION_BUS_ADDRESS"] = desktop_bus
        for key in SSH_ENV_KEYS:
            desktop_env.pop(key, None)

    shell_policy = resolve_policy(
        shell_env,
        config_adc=config_adc,
        unified_flag=unified_flag,
        keyring_unavailable=keyring_unavailable,
        container=container,
    )
    desktop_policy = resolve_policy(
        desktop_env,
        config_adc=config_adc,
        unified_flag=unified_flag,
        keyring_unavailable=keyring_unavailable,
        container=container,
    )

    bus_for_keyring = desktop_bus or shell_env.get("DBUS_SESSION_BUS_ADDRESS", "").strip() or None
    keyring_info = read_keyring_slots(bus_for_keyring, desktop_policy["slot"])
    files = read_file_slots()
    hub_info = _inspect_hub(
        config_adc=config_adc,
        unified_flag=unified_flag,
        keyring_unavailable=keyring_unavailable,
        container=container,
        proc=proc,
        data=data,
        auth=auth,
        models=models,
    )
    active_source, active_record = _select_active(desktop_policy, keyring_info, files)
    warnings = detect_warnings(
        desktop_policy=desktop_policy,
        shell_policy=shell_policy,
        keyring_info=keyring_info,
        files=files,
        hub_info=hub_info,
        active_record=active_record,
        unified_flag_mtime=unified_flag_mtime,
        scope_mtime=scope_mtime,
        keyring_unavailable=keyring_unavailable,
    )
    if hub_info.get("status") == "running" and "authenticated" in hub_info:
        authenticated = bool(hub_info["authenticated"])
    elif desktop_policy["mode"] == "adc":
        authenticated = True
    else:
        authenticated = bool(active_record.get("present")) and active_record.get("status") in (
            None,
            "ok",
        )
    return {
        "product": "agy",
        "authenticated": authenticated,
        "activeSlot": desktop_policy["slot"],
        "activeSource": active_source,
        "activeAccount": active_record.get("email"),
        "activeAuthMethod": active_record.get("authMethod"),
        "activeUserTier": active_record.get("userTier"),
        "unifiedFlagPresent": unified_flag,
        "desktopPolicy": desktop_policy,
        "shellPolicy": shell_policy,
        "keyring": keyring_info,
        "files": files,
        "hub": hub_info,
        "app": _inspect_app() if include_app else None,
        "warnings": warnings,
    }


def status():
    return _strip_internal(_collect())


def hub_summary(proc, data, auth_result, models):
    """Compact auth fields merged into `agy hub status --check`."""
    collected = _collect(
        proc=proc, data=data, auth=auth_result, models=models, include_app=False
    )
    hub_policy = (collected.get("hub") or {}).get("policy") or {}
    return {
        "authSlot": collected["activeSlot"],
        "authBackend": hub_policy.get("backend") or collected["desktopPolicy"]["backend"],
        "authAccount": collected["activeAccount"],
        "authWarnings": collected["warnings"],
    }


def _format_slot_line(label, entry, *, is_active):
    tag = " [active]" if is_active else " [inactive]"
    if entry.get("status") == "uninspected":
        return f"    {label:16} uninspected{tag}"
    if entry.get("locked"):
        extra = f"  modified {entry['modified']}" if entry.get("modified") else ""
        return f"    {label:16} locked{extra}{tag}"
    if not entry.get("present"):
        return f"    {label:16} absent"
    if entry.get("status") not in (None, "ok"):
        return f"    {label:16} {entry.get('status')}{tag}"
    email = entry.get("email") or "(no email)"
    parts = [email]
    if entry.get("modified"):
        parts.append(f"modified {entry['modified']}")
    if entry.get("expired") is True:
        parts.append("access-expired")
    if entry.get("hasRefreshToken") is False:
        parts.append("no-refresh")
    return f"    {label:16} {'  '.join(parts)}{tag}"


def format_text(info):
    lines = ["AGY Auth"]
    flag_note = "present" if info.get("unifiedFlagPresent") else "absent"
    slot = info.get("activeSlot")
    lines.append(f"  Active slot:     {slot} (~/.gemini/antigravity-unified-session {flag_note})")
    dp = info.get("desktopPolicy") or {}
    sp = info.get("shellPolicy") or {}
    dp_reasons = f" ({', '.join(dp['reasons'])})" if dp.get("reasons") else ""
    sp_reasons = f" ({', '.join(sp['reasons'])})" if sp.get("reasons") else ""
    lines.append(f"  Desktop backend: {dp.get('backend')}{dp_reasons}")
    lines.append(f"  Shell backend:   {sp.get('backend')}{sp_reasons}")
    account = info.get("activeAccount") or ("(ADC)" if slot == "adc" else "-")
    meta = [x for x in (info.get("activeAuthMethod"), info.get("activeUserTier")) if x]
    suffix = f" ({', '.join(meta)})" if meta else ""
    lines.append(f"  Active account:  {account}{suffix}  [{info.get('activeSource')}]")

    kr = info.get("keyring") or {}
    kr_state = kr.get("state", "unknown")
    kr_backend = kr.get("backend", "none")
    lines.append(f"  Stored slots (keyring={kr_state} via {kr_backend}):")
    for name, _, _ in KEYRING_SLOTS:
        lines.append(
            _format_slot_line(
                f"keyring/{name}",
                (kr.get("slots") or {}).get(name) or {},
                is_active=(slot == name and dp.get("backend") == "keyring"),
            )
        )
    files = info.get("files") or {}
    for name, _, _ in KEYRING_SLOTS:
        lines.append(
            _format_slot_line(
                f"file/{name}",
                files.get(name) or {},
                is_active=(slot == name and dp.get("backend") == "file"),
            )
        )

    hub = info.get("hub") or {}
    if hub.get("status") == "running":
        hp = hub.get("policy") or {}
        hp_reasons = f" ({', '.join(hp['reasons'])})" if hp.get("reasons") else ""
        lines.append(
            f"  Running Hub:     PID {hub.get('pid')}, version {hub.get('version') or '-'}, "
            f"started {hub.get('startedAt') or '-'}"
        )
        lines.append(f"    Backend:       {hp.get('backend')}{hp_reasons}")
        if hub.get("checkError"):
            lines.append(f"    Auth check:    failed ({hub['checkError']})")
        else:
            valid = "yes" if hub.get("authenticated") else "no"
            gen = hub.get("sessionGeneration") or "-"
            models = hub.get("models") if hub.get("models") is not None else "-"
            lines.append(f"    Auth valid:    {valid} (sessionGeneration={gen}, models={models})")
    else:
        lines.append(f"  Running Hub:     {hub.get('status', 'stopped')}")

    app = info.get("app") or {}
    if app.get("status") == "running":
        lines.append(
            f"  Running App:     PID {app.get('pid')}, started {app.get('startedAt') or '-'}"
        )

    warnings = info.get("warnings") or []
    if warnings:
        lines.append("  Warnings:")
        for item in warnings:
            lines.append(f"    - {item}")
    return "\n".join(lines)
