"""Client for the dedicated read-only summary bridge, never the console API."""
import http.client
import ipaddress
import re
import ssl
import time
from urllib.parse import urlsplit

from desktop_model import Report, require
from desktop_wire import LIMIT, decode

ROUTE = "/api/v1/desktop-summary"
SCHEME = "Agentdrome-Summary "


def valid_code(code):
    # Refuse to send a Web/CLI token even when pasted by mistake.
    return type(code) is str and re.fullmatch(r"ads1_[A-Za-z0-9_-]{43}", code) is not None


def address(url):
    """A TLS origin, or an explicit local SSH forward. No paths, credentials or queries."""
    require(isinstance(url, str) and 1 <= len(url) <= 320 and url.isascii() and url.isprintable())
    require(re.fullmatch(r"https?://(?:[A-Za-z0-9.-]+|\[[0-9A-Fa-f:]+\])(?::[1-9][0-9]{0,4})?/?", url))
    parts = urlsplit(url)
    host, port = parts.hostname, parts.port
    require(host and len(host) <= 253)
    if ":" in host:
        ipaddress.IPv6Address(host)
    else:
        require(all(re.fullmatch(r"[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?", label)
                    for label in host.split(".")))
    if parts.scheme == "http":
        require(host == "127.0.0.1" and port is not None)
    return parts.scheme, host, port or 443


def connection(url):
    scheme, host, port = address(url)
    if scheme == "http":
        return http.client.HTTPConnection(host, port, timeout=10)
    # Use system roots and hostname verification without an ambient SSLKEYLOGFILE.
    context = ssl.SSLContext(ssl.PROTOCOL_TLS_CLIENT)
    context.load_default_certs()
    return http.client.HTTPSConnection(host, port, timeout=10, context=context)


def read(url, code):
    require(valid_code(code))
    client = None
    try:
        client = connection(url)
        client.request("GET", ROUTE, headers={
            "Authorization": SCHEME + code, "Cache-Control": "no-store", "Connection": "close",
        })
        response = client.getresponse()
        if response.status in (401, 403):
            return Report("expired", 0)
        if response.status == 429:
            return Report("rate_limited", 0)
        if response.status == 503:
            return Report("unavailable", 0)
        headers = response.headers
        require(response.status == 200 and headers.get_content_type() == "application/json"
                and not headers.get_all("Content-Encoding") and not headers.get_all("Transfer-Encoding"))
        sizes = headers.get_all("Content-Length", [])
        require(len(sizes) == 1 and re.fullmatch("[0-9]{1,4}", sizes[0]) and 0 < int(sizes[0]) <= LIMIT)
        raw = response.read(LIMIT + 1)
        require(len(raw) == int(sizes[0]))
        return decode(raw, None, int(time.time()), shared=True)
    except TimeoutError:
        return Report("timeout", 0)
    except (ssl.SSLError, ValueError, http.client.HTTPException):
        return Report("invalid", 0)
    except OSError:
        return Report("offline", 0)
    finally:
        if client:
            client.close()
