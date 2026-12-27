"""A short-lived, read-only projection of one pinned host on a separate loopback port."""
import http.client
from http import HTTPStatus
import io
import os
import secrets
import socketserver
import sys
import time

from desktop_api import Expired, INVALID, UNAVAILABLE, local_snapshot, refresh
from desktop_model import require
from desktop_remote import ROUTE, SCHEME
from desktop_wire import MAX_GRANT, SharedReport, encode

HEADER_LIMIT = 8192
HEADER_SECONDS = 2
MIN_PERIOD = 2


class Request(socketserver.BaseRequestHandler):
    """One fixed GET per connection, no request parameters or response reflection."""

    def headers(self):
        end = time.monotonic() + HEADER_SECONDS
        raw = bytearray()
        while len(raw) < HEADER_LIMIT:
            left = end - time.monotonic()
            if left <= 0:
                return None
            self.request.settimeout(left)
            chunk = self.request.recv(HEADER_LIMIT - len(raw))
            if not chunk:
                return None
            raw.extend(chunk)
            if b"\r\n\r\n" in raw:
                break
        line, _, fields = raw.partition(b"\r\n")
        if (line not in (f"GET {ROUTE} HTTP/1.1".encode(), f"GET {ROUTE} HTTP/1.0".encode())
                or not raw.endswith(b"\r\n\r\n") or raw.count(b"\r\n\r\n") != 1):
            return None
        headers = http.client.parse_headers(io.BytesIO(fields))
        if (headers.defects or "Origin" in headers or "Transfer-Encoding" in headers
                or headers.get_all("Content-Length", ["0"]) != ["0"]):
            return None
        return headers

    def reply(self, code, body=b""):
        self.request.settimeout(2)
        self.request.sendall((
            f"HTTP/1.1 {code} {HTTPStatus(code).phrase}\r\n"
            "Connection: close\r\nContent-Type: application/json\r\n"
            "Cache-Control: no-store, private\r\nX-Content-Type-Options: nosniff\r\n"
            f"Content-Length: {len(body)}\r\n\r\n"
        ).encode("ascii") + body)

    def handle(self):
        try:
            headers = self.headers()
            if headers is None:
                return self.reply(400)
            authorization = headers.get_all("Authorization", [])
            if len(authorization) != 1 or not self.server.authorized(authorization[0]):
                return self.reply(401)
            if time.monotonic() < self.server.next_read:
                return self.reply(429)
            self.server.next_read = time.monotonic() + MIN_PERIOD
            report = self.server.snapshot()
            if report.status == "expired":
                self.server.revoke()
            if not self.server.active():
                return self.reply(401)
            if report.connected:
                report = SharedReport(report.status, report.checked_at, report.usage, report.schedule,
                                      report.jobs, report.peers, self.server.scope, self.server.expires)
            self.reply(200, encode(report))
        except (OSError, http.client.HTTPException):
            return


class Bridge(socketserver.TCPServer):
    # Serial, bounded requests. Never queue simultaneous reads against the host.
    allow_reuse_address = os.name != "nt"
    request_queue_size = 4
    timeout = 0.25

    def __init__(self, port, snapshot, seconds, *, ledger=False):
        require(1 <= seconds <= MAX_GRANT)
        self.snapshot = snapshot
        self.scope = "ledger" if ledger else "node"
        self.next_read = 0
        self.expires = int(time.time()) + seconds
        self.deadline = time.monotonic() + seconds
        self.code = "ads1_" + secrets.token_urlsafe(32)
        super().__init__(("127.0.0.1", port), Request)

    def active(self):
        return self.code is not None and time.time() < self.expires and time.monotonic() < self.deadline

    def authorized(self, value):
        code = self.code
        return (code is not None and self.active() and value.isascii()
                and secrets.compare_digest(SCHEME + code, value))

    def revoke(self):
        self.code = None

    def serve(self):
        try:
            while self.active():
                self.handle_request()
        finally:
            self.revoke()

    def handle_error(self, request, client_address):
        # Never log headers, response data, or the console endpoint.
        print("无法读取摘要，请检查本机服务。", file=sys.stderr)


def share(binary, home, port, minutes, ledger):
    if not sys.stdout.isatty():
        sys.exit("摘要码只能在交互终端显示，请勿重定向到文件或日志。")
    try:
        node = local_snapshot(binary, home)[2]["node"]
        require(not ledger or node["role"] == "hub")
        identity = node["id"]
    except (Expired, *INVALID, *UNAVAILABLE):
        sys.exit("无法核实本机节点。请先启动宿主，只有中心可选用 --all-nodes。")

    def snapshot():
        return refresh(binary, home, expected_node=identity, ledger=ledger).report

    try:
        with Bridge(port, snapshot, minutes * 60, ledger=ledger) as bridge:
            print(f"只读摘要 · {'中心全部来源' if ledger else '本机来源'} · "
                  f"http://127.0.0.1:{bridge.server_address[1]} · {minutes} 分钟")
            print("摘要码只交给受信任的查看者，按 Ctrl+C 撤销并关闭。")
            print(bridge.code, flush=True)
            bridge.serve()
    except KeyboardInterrupt:
        print("已停止分享。")
    except OSError:
        sys.exit("无法提供本机只读摘要，请检查端口。")
    return 0
