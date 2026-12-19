"""Proxy selection for managed child processes. Never print the original URL."""

import os
import sys
from urllib.parse import urlsplit

KEYS = ("HTTPS_PROXY", "HTTP_PROXY", "ALL_PROXY")
CLEAR_KEYS = tuple(
    key for name in (*KEYS, "FTP_PROXY", "NO_PROXY") for key in (name, name.lower())
) + ("PROXY_URL",)


def endpoint(value):
    try:
        url = urlsplit(value)
        if (
            url.scheme not in {"http", "https", "socks5", "socks5h"}
            or not url.hostname
            or any(c.isspace() or not c.isprintable() for c in value)
        ):
            return None
        host = f"[{url.hostname}]" if ":" in url.hostname else url.hostname
        return f"{url.scheme}://{host}" + (f":{url.port}" if url.port else "")
    except ValueError:
        return None


def configured(env):
    for name in KEYS:
        for key in (name, name.lower()):
            if env.get(key, "").strip():
                return key, env[key].strip()
    return None, None


def child_env(explicit=None, *, disable=False, operation="startup"):
    if explicit is not None and disable:
        raise ValueError("Cannot combine --proxy and --no-proxy.")
    env = os.environ.copy()
    if disable:
        for key in CLEAR_KEYS:
            env.pop(key, None)
        print("Proxy disabled (--no-proxy)", file=sys.stderr)
        return env, None
    source, value = configured(env)
    if explicit is not None:
        source, value = "--proxy", explicit
    elif not value and env.get("PROXY_URL", "").strip():
        source, value = "PROXY_URL", env["PROXY_URL"].strip()
    if source is None:
        print(
            f"Warning: No proxy detected. Continuing {operation} without a proxy. External services may be unreachable.",
            file=sys.stderr,
        )
        return env, None
    if not endpoint(value):
        raise ValueError(f"Invalid proxy URL in {source}. Check the scheme, host and port.")
    for name in KEYS:
        # Keep independently configured HTTP/HTTPS endpoints when inheriting.
        current = value
        if explicit is None:
            current = env.get(name, "").strip() or env.get(name.lower(), "").strip() or value
        env[name] = env[name.lower()] = current
    bypass = [
        x.strip() for key in ("NO_PROXY", "no_proxy") for x in env.get(key, "").split(",") if x.strip()
    ]
    env["NO_PROXY"] = env["no_proxy"] = ",".join(
        dict.fromkeys([*bypass, "localhost", "127.0.0.1", "::1"])
    )
    print(f"Proxy ({source}) {endpoint(value)}", file=sys.stderr)
    return env, value
