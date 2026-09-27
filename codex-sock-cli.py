#!/usr/bin/env python3
"""Codex app-server Unix-socket query, interactive, and Fast-mode CLI."""

from __future__ import annotations

import argparse
import base64
import errno
import hashlib
import json
import math
import os
from pathlib import Path
import queue
import signal
import socket
import struct
import subprocess
import sys
import threading
import time
import uuid
from dataclasses import dataclass
from datetime import datetime
from decimal import Decimal, InvalidOperation
from typing import Any, Sequence


WEBSOCKET_GUID = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11"
MAX_HTTP_HEADER_BYTES = 64 * 1024
MAX_MESSAGE_BYTES = 16 * 1024 * 1024
DEFAULT_INTERVAL_SECONDS = 60.0
RESET_TOLERANCE_SECONDS = 15.0
DEFAULT_SUPPRESSED_EVENT_METHODS = {
    "command/exec/outputDelta",
    "item/commandExecution/outputDelta",
    "process/outputDelta",
}
DEFAULT_SOCKET = (
    Path(os.environ.get("CODEX_HOME", str(Path.home() / ".codex")))
    / "app-server-control"
    / "app-server-control.sock"
)
QUOTA_COMMAND = (
    "proxyc >/dev/null 2>&1 || exit $?; "
    "exec cc-switch-cli --app codex provider quota codex-official --json"
)
PRINT_LOCK = threading.Lock()


class CliError(RuntimeError):
    """Expected user-facing operational failure."""


@dataclass(frozen=True)
class QuotaTier:
    name: str
    resets_at: str
    reset_epoch: float
    utilization: Decimal


class UnixWebSocket:
    """Minimal RFC 6455 client over a Unix-domain socket."""

    def __init__(self, sock: socket.socket) -> None:
        self._sock = sock
        self._buffer = bytearray()
        self._closed = False
        self._send_lock = threading.Lock()

    @classmethod
    def connect(cls, socket_path: str, timeout: float) -> "UnixWebSocket":
        sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        sock.settimeout(timeout)
        try:
            sock.connect(socket_path)
            client = cls(sock)
            client._handshake()
            # Requests enforce their own queue timeout. A blocking receive is
            # required so an otherwise idle interactive connection stays alive.
            sock.settimeout(None)
            return client
        except Exception:
            sock.close()
            raise

    def _handshake(self) -> None:
        key = base64.b64encode(os.urandom(16)).decode("ascii")
        request = (
            "GET / HTTP/1.1\r\n"
            "Host: localhost\r\n"
            "Upgrade: websocket\r\n"
            "Connection: Upgrade\r\n"
            f"Sec-WebSocket-Key: {key}\r\n"
            "Sec-WebSocket-Version: 13\r\n"
            "\r\n"
        ).encode("ascii")
        self._sock.sendall(request)

        header_blob = self._read_until(b"\r\n\r\n", MAX_HTTP_HEADER_BYTES)
        lines = header_blob.decode("iso-8859-1").split("\r\n")
        status = lines[0].split()
        if len(status) < 2 or status[1] != "101":
            raise CliError(f"WebSocket upgrade failed: {lines[0]}")

        headers: dict[str, str] = {}
        for line in lines[1:]:
            if not line or ":" not in line:
                continue
            name, value = line.split(":", 1)
            headers[name.strip().lower()] = value.strip()

        expected = base64.b64encode(
            hashlib.sha1((key + WEBSOCKET_GUID).encode("ascii")).digest()
        ).decode("ascii")
        if headers.get("sec-websocket-accept") != expected:
            raise CliError("WebSocket upgrade returned an invalid accept key")

    def _read_until(self, marker: bytes, limit: int) -> bytes:
        while marker not in self._buffer:
            if len(self._buffer) >= limit:
                raise CliError("WebSocket HTTP header exceeded the size limit")
            chunk = self._sock.recv(4096)
            if not chunk:
                raise CliError("Socket closed during WebSocket upgrade")
            self._buffer.extend(chunk)
        index = self._buffer.index(marker)
        end = index + len(marker)
        result = bytes(self._buffer[:index])
        del self._buffer[:end]
        return result

    def _read_exact(self, size: int) -> bytes:
        while len(self._buffer) < size:
            chunk = self._sock.recv(max(4096, size - len(self._buffer)))
            if not chunk:
                raise CliError("WebSocket connection closed unexpectedly")
            self._buffer.extend(chunk)
        result = bytes(self._buffer[:size])
        del self._buffer[:size]
        return result

    def _send_frame(self, opcode: int, payload: bytes = b"") -> None:
        with self._send_lock:
            if self._closed:
                raise CliError("WebSocket is already closed")
            mask = os.urandom(4)
            length = len(payload)
            if length < 126:
                header = bytes((0x80 | opcode, 0x80 | length))
            elif length < 65536:
                header = bytes((0x80 | opcode, 0x80 | 126)) + struct.pack(
                    "!H", length
                )
            else:
                header = bytes((0x80 | opcode, 0x80 | 127)) + struct.pack(
                    "!Q", length
                )
            masked = bytes(
                value ^ mask[index % 4] for index, value in enumerate(payload)
            )
            self._sock.sendall(header + mask + masked)

    def send_text(self, text: str) -> None:
        payload = text.encode("utf-8")
        if len(payload) > MAX_MESSAGE_BYTES:
            raise CliError("Outgoing WebSocket message exceeded the size limit")
        self._send_frame(0x1, payload)

    def recv_text(self) -> str:
        fragments = bytearray()
        text_started = False
        while True:
            first, second = self._read_exact(2)
            fin = bool(first & 0x80)
            opcode = first & 0x0F
            if first & 0x70:
                raise CliError("Unsupported WebSocket extension bits")

            masked = bool(second & 0x80)
            length = second & 0x7F
            if length == 126:
                length = struct.unpack("!H", self._read_exact(2))[0]
            elif length == 127:
                length = struct.unpack("!Q", self._read_exact(8))[0]
            if length > MAX_MESSAGE_BYTES:
                raise CliError("Incoming WebSocket frame exceeded the size limit")
            if masked:
                raise CliError("Server sent an invalid masked WebSocket frame")
            payload = self._read_exact(length)

            if opcode in (0x8, 0x9, 0xA):
                if not fin or length > 125:
                    raise CliError("Invalid fragmented WebSocket control frame")
                if opcode == 0x8:
                    self._closed = True
                    raise CliError("App-server closed the WebSocket connection")
                if opcode == 0x9:
                    self._send_frame(0xA, payload)
                continue

            if opcode == 0x1:
                if text_started:
                    raise CliError("Unexpected new WebSocket text fragment")
                text_started = True
                fragments.extend(payload)
            elif opcode == 0x0:
                if not text_started:
                    raise CliError("Unexpected WebSocket continuation frame")
                fragments.extend(payload)
            elif opcode == 0x2:
                raise CliError("Unexpected binary WebSocket message")
            else:
                raise CliError(f"Unsupported WebSocket opcode: {opcode}")

            if len(fragments) > MAX_MESSAGE_BYTES:
                raise CliError("Incoming WebSocket message exceeded the size limit")
            if fin:
                try:
                    return fragments.decode("utf-8")
                except UnicodeDecodeError as exc:
                    raise CliError("App-server returned invalid UTF-8") from exc

    def close(self) -> None:
        if not self._closed:
            try:
                self._send_frame(0x8)
            except (OSError, CliError):
                pass
        self._closed = True
        try:
            self._sock.shutdown(socket.SHUT_RDWR)
        except OSError:
            pass
        self._sock.close()


class AppServerClient:
    """Thread-safe JSON-RPC client with continuous notification delivery."""

    def __init__(self, websocket: UnixWebSocket, timeout: float) -> None:
        self._websocket = websocket
        self._timeout = timeout
        self._next_request_id = 1
        self._state_lock = threading.Lock()
        self._pending: dict[int, queue.Queue[Any]] = {}
        self._events: queue.Queue[Any] = queue.Queue()
        self._closing = threading.Event()
        self._reader = threading.Thread(
            target=self._reader_loop,
            name="codex-sock-cli-reader",
            daemon=True,
        )

    @classmethod
    def connect(cls, socket_path: str, timeout: float) -> "AppServerClient":
        websocket = UnixWebSocket.connect(socket_path, timeout)
        client = cls(websocket, timeout)
        client._reader.start()
        try:
            client._request_with_id(
                0,
                "initialize",
                {
                    "clientInfo": {
                        "name": "codex-sock-cli",
                        "title": "Codex Socket CLI",
                        "version": "1.0.0",
                    },
                    "capabilities": {
                        "experimentalApi": True,
                        "requestAttestation": False,
                    },
                },
            )
            client.notify("initialized", {})
            return client
        except Exception:
            client.close()
            raise

    def _reader_loop(self) -> None:
        failure: Exception | None = None
        try:
            while not self._closing.is_set():
                raw_message = self._websocket.recv_text()
                try:
                    message = json.loads(raw_message)
                except json.JSONDecodeError as exc:
                    raise CliError("App-server returned invalid JSON") from exc

                delivered = False
                if isinstance(message, dict) and "id" in message:
                    with self._state_lock:
                        waiter = self._pending.get(message["id"])
                    if waiter is not None and (
                        "result" in message or "error" in message
                    ):
                        waiter.put(message)
                        delivered = True
                if not delivered:
                    self._events.put(message)
        except Exception as exc:
            failure = exc
        finally:
            if failure is not None and not self._closing.is_set():
                self._events.put({"_transportError": str(failure)})
                with self._state_lock:
                    waiters = list(self._pending.values())
                for waiter in waiters:
                    waiter.put(failure)

    def _request_with_id(self, request_id: int, method: str, params: Any) -> Any:
        waiter: queue.Queue[Any] = queue.Queue(maxsize=1)
        with self._state_lock:
            if request_id in self._pending:
                raise CliError(f"duplicate request ID: {request_id}")
            self._pending[request_id] = waiter
        try:
            message: dict[str, Any] = {"method": method, "id": request_id}
            if params is not None:
                message["params"] = params
            self.send_json(message)
            try:
                response = waiter.get(timeout=self._timeout)
            except queue.Empty as exc:
                raise CliError(f"timed out waiting for {method}") from exc
            if isinstance(response, Exception):
                raise CliError(f"failed while waiting for {method}: {response}")
            if not isinstance(response, dict):
                raise CliError(f"{method} returned an invalid response")
            if "error" in response:
                error = json.dumps(response["error"], ensure_ascii=False)
                raise CliError(f"{method} failed: {error}")
            if "result" not in response:
                raise CliError(f"{method} returned neither result nor error")
            return response["result"]
        finally:
            with self._state_lock:
                self._pending.pop(request_id, None)

    def request(self, method: str, params: Any = None) -> Any:
        with self._state_lock:
            request_id = self._next_request_id
            self._next_request_id += 1
        return self._request_with_id(request_id, method, params)

    def notify(self, method: str, params: Any = None) -> None:
        message: dict[str, Any] = {"method": method}
        if params is not None:
            message["params"] = params
        self.send_json(message)

    def send_json(self, message: dict[str, Any]) -> None:
        self._websocket.send_text(
            json.dumps(message, ensure_ascii=False, separators=(",", ":"))
        )

    def next_event(self, timeout: float | None = None) -> Any:
        return self._events.get(timeout=timeout)

    def close(self) -> None:
        if self._closing.is_set():
            return
        self._closing.set()
        self._websocket.close()
        if self._reader.is_alive() and threading.current_thread() is not self._reader:
            self._reader.join(timeout=1.0)

    def __enter__(self) -> "AppServerClient":
        return self

    def __exit__(self, *_: object) -> None:
        self.close()


def log(message: str) -> None:
    timestamp = datetime.now().astimezone().strftime("%Y-%m-%d %H:%M:%S%z")
    with PRINT_LOCK:
        print(f"[{timestamp}] {message}", flush=True)


def print_json(value: Any, compact: bool, prefix: str = "") -> None:
    if compact:
        rendered = json.dumps(value, ensure_ascii=False, separators=(",", ":"))
    else:
        rendered = json.dumps(value, ensure_ascii=False, indent=2)
    with PRINT_LOCK:
        print(f"{prefix}{rendered}", flush=True)


def session_id(value: str) -> str:
    try:
        return str(uuid.UUID(value))
    except ValueError as exc:
        raise argparse.ArgumentTypeError(f"invalid session ID: {value}, should be a valid UUID") from exc


def positive_seconds(value: str) -> float:
    try:
        seconds = float(value)
    except ValueError as exc:
        raise argparse.ArgumentTypeError("must be a number") from exc
    if not math.isfinite(seconds) or seconds <= 0:
        raise argparse.ArgumentTypeError("must be a finite positive number")
    return seconds


def non_negative_seconds(value: str) -> float:
    try:
        seconds = float(value)
    except ValueError as exc:
        raise argparse.ArgumentTypeError("must be a number") from exc
    if not math.isfinite(seconds) or seconds < 0:
        raise argparse.ArgumentTypeError("must be a finite non-negative number")
    return seconds


def managed_daemon_info(codex_bin: str, timeout: float) -> dict[str, Any]:
    try:
        completed = subprocess.run(
            [codex_bin, "app-server", "daemon", "version"],
            capture_output=True,
            text=True,
            timeout=timeout,
            check=False,
        )
    except FileNotFoundError as exc:
        raise CliError(f"Codex executable not found: {codex_bin}") from exc
    except subprocess.TimeoutExpired as exc:
        raise CliError("Timed out while probing the managed app-server daemon") from exc
    if completed.returncode != 0:
        detail = completed.stderr.strip() or completed.stdout.strip()
        raise CliError(detail or "Managed app-server daemon probe failed")
    try:
        result = json.loads(completed.stdout)
    except json.JSONDecodeError as exc:
        raise CliError("`codex app-server daemon version` returned invalid JSON") from exc
    if not isinstance(result, dict) or not result.get("socketPath"):
        raise CliError("Daemon probe response did not contain socketPath")
    return result


def resolve_daemon(args: argparse.Namespace) -> dict[str, Any]:
    if args.socket is not None:
        return {
            "status": "unknown",
            "socketPath": str(args.socket.expanduser().resolve()),
            "source": "--socket",
        }
    return managed_daemon_info(args.codex_bin, args.timeout)


def summarize_thread(thread: dict[str, Any]) -> dict[str, Any]:
    keys = (
        "id",
        "sessionId",
        "status",
        "name",
        "source",
        "threadSource",
        "cwd",
        "path",
        "historyMode",
        "canAcceptDirectInput",
        "parentThreadId",
        "forkedFromId",
        "createdAt",
        "updatedAt",
    )
    return {key: thread.get(key) for key in keys if key in thread}


def query_session(client: AppServerClient, thread_id: str) -> dict[str, Any]:
    resumed = client.request(
        "thread/resume",
        {"threadId": thread_id, "excludeTurns": True},
    )
    if not isinstance(resumed, dict):
        raise CliError("thread/resume returned an invalid response")
    thread = resumed.get("thread")
    if not isinstance(thread, dict):
        raise CliError("thread/resume response is missing thread metadata")
    service_tier = resumed.get("serviceTier")
    return {
        "threadId": thread.get("id", thread_id),
        "sessionId": thread.get("sessionId"),
        "status": thread.get("status"),
        "serviceTier": service_tier,
        "fastEnabled": service_tier in {"fast", "priority"},
        "model": resumed.get("model"),
        "modelProvider": resumed.get("modelProvider"),
        "reasoningEffort": resumed.get("reasoningEffort"),
        "cwd": resumed.get("cwd"),
        "canAcceptDirectInput": thread.get("canAcceptDirectInput"),
        "updatedAt": thread.get("updatedAt"),
    }


def clear_fast(client: AppServerClient, thread_id: str) -> dict[str, Any]:
    client.request(
        "thread/settings/update",
        {"threadId": thread_id, "serviceTier": None},
    )
    status = query_session(client, thread_id)
    if status["fastEnabled"]:
        raise CliError(
            f"verification returned serviceTier={status['serviceTier']!r}"
        )
    return status


def parse_reset_time(value: Any) -> tuple[str, float]:
    if not isinstance(value, str):
        raise CliError("quota tier has an invalid resetsAt")
    try:
        parsed = datetime.fromisoformat(value.replace("Z", "+00:00"))
    except ValueError as exc:
        raise CliError(f"invalid resetsAt timestamp: {value}") from exc
    if parsed.tzinfo is None:
        raise CliError(f"resetsAt timestamp has no timezone: {value}")
    return value, parsed.timestamp()


def parse_utilization(value: Any) -> Decimal:
    if isinstance(value, bool):
        raise CliError("quota tier has an invalid utilization")
    try:
        utilization = Decimal(str(value))
    except (InvalidOperation, ValueError) as exc:
        raise CliError("quota tier has an invalid utilization") from exc
    if not utilization.is_finite():
        raise CliError("quota tier has a non-finite utilization")
    return utilization


def parse_quota_document(document: Any) -> dict[str, QuotaTier]:
    if not isinstance(document, dict) or document.get("status") != "ok":
        raise CliError("quota status is not ok")
    if document.get("available") is not True:
        raise CliError("quota is unavailable")
    result = document.get("result")
    quota = result.get("quota") if isinstance(result, dict) else None
    if not isinstance(quota, dict) or quota.get("success") is not True:
        raise CliError("quota query was unsuccessful")
    raw_tiers = quota.get("tiers")
    if not isinstance(raw_tiers, list) or not raw_tiers:
        raise CliError("quota tiers are empty")

    tiers: dict[str, QuotaTier] = {}
    for raw_tier in raw_tiers:
        if not isinstance(raw_tier, dict):
            raise CliError("quota tier is not an object")
        name = raw_tier.get("name")
        if not isinstance(name, str) or not name:
            raise CliError("quota tier has an invalid name")
        if name in tiers:
            raise CliError(f"duplicate quota tier: {name}")
        resets_at, reset_epoch = parse_reset_time(raw_tier.get("resetsAt"))
        tiers[name] = QuotaTier(
            name=name,
            resets_at=resets_at,
            reset_epoch=reset_epoch,
            utilization=parse_utilization(raw_tier.get("utilization")),
        )
    return tiers


def run_quota_query(poll_number: int, timeout: float) -> dict[str, QuotaTier]:
    test_runner = os.environ.get("STOP_FAST_QUOTA_RUNNER")
    command = (
        [test_runner, str(poll_number)]
        if test_runner
        else ["zsh", "-ic", QUOTA_COMMAND]
    )
    try:
        completed = subprocess.run(
            command,
            check=False,
            capture_output=True,
            text=True,
            timeout=timeout,
        )
    except FileNotFoundError as exc:
        raise CliError(f"quota command is unavailable: {command[0]}") from exc
    except subprocess.TimeoutExpired as exc:
        raise CliError(f"quota query timed out after {timeout:g}s") from exc
    if completed.returncode != 0:
        raise CliError(f"quota command exited with status {completed.returncode}")
    try:
        document = json.loads(completed.stdout)
    except json.JSONDecodeError as exc:
        raise CliError("quota command returned invalid JSON") from exc
    return parse_quota_document(document)


def event_thread_id(message: Any) -> str | None:
    if not isinstance(message, dict):
        return None
    params = message.get("params")
    if not isinstance(params, dict):
        return None
    if isinstance(params.get("threadId"), str):
        return params["threadId"]
    thread = params.get("thread")
    if isinstance(thread, dict) and isinstance(thread.get("id"), str):
        return thread["id"]
    return None


CONNECT_HELP = """Interactive commands:
  TEXT                         start a turn with TEXT
  /query                       query the connected session
  /rpc METHOD [JSON]           send a JSON-RPC request; JSON defaults to {}
  /notify METHOD [JSON]        send a JSON-RPC notification
  /send JSON_OBJECT            send an arbitrary protocol object
  /interrupt TURN_ID           interrupt one turn in the connected session
  /help                        show this help
  /quit                        close the socket and exit

Server notifications and requests are printed as JSON while input remains open.
High-volume command/process outputDelta events are suppressed by default.
Use /send to answer a server-initiated request when needed.
"""


def parse_method_and_params(text: str, command: str) -> tuple[str, Any]:
    rest = text[len(command) :].strip()
    if not rest:
        raise CliError(f"usage: {command} METHOD [JSON]")
    method, separator, raw_params = rest.partition(" ")
    if not separator:
        return method, {}
    try:
        return method, json.loads(raw_params.strip())
    except json.JSONDecodeError as exc:
        raise CliError(f"{command} params are not valid JSON") from exc


def handle_connect_line(
    client: AppServerClient,
    thread_id: str,
    line: str,
    compact: bool,
) -> bool:
    if line in {"/quit", "/exit"}:
        return False
    if line == "/help":
        with PRINT_LOCK:
            print(CONNECT_HELP, end="", flush=True)
        return True
    if line == "/query":
        print_json(query_session(client, thread_id), compact)
        return True
    if line.startswith("/rpc"):
        method, params = parse_method_and_params(line, "/rpc")
        print_json({"method": method, "result": client.request(method, params)}, compact)
        return True
    if line.startswith("/notify"):
        method, params = parse_method_and_params(line, "/notify")
        client.notify(method, params)
        print_json({"notified": method}, compact)
        return True
    if line.startswith("/send"):
        raw_message = line[len("/send") :].strip()
        if not raw_message:
            raise CliError("usage: /send JSON_OBJECT")
        try:
            message = json.loads(raw_message)
        except json.JSONDecodeError as exc:
            raise CliError("/send value is not valid JSON") from exc
        if not isinstance(message, dict):
            raise CliError("/send requires a JSON object")
        client.send_json(message)
        print_json({"sent": True}, compact)
        return True
    if line.startswith("/interrupt"):
        turn_id = line[len("/interrupt") :].strip()
        if not turn_id:
            raise CliError("usage: /interrupt TURN_ID")
        result = client.request(
            "turn/interrupt",
            {"threadId": thread_id, "turnId": turn_id},
        )
        print_json({"method": "turn/interrupt", "result": result}, compact)
        return True
    if line.startswith("/"):
        raise CliError(f"unknown interactive command: {line.split()[0]}")

    result = client.request(
        "turn/start",
        {
            "threadId": thread_id,
            "input": [{"type": "text", "text": line, "text_elements": []}],
        },
    )
    print_json({"method": "turn/start", "result": result}, compact)
    return True


def stream_events(
    client: AppServerClient,
    thread_id: str,
    compact: bool,
    all_events: bool,
    include_output_events: bool,
    stopped: threading.Event,
) -> None:
    while not stopped.is_set():
        try:
            event = client.next_event(timeout=0.2)
        except queue.Empty:
            continue
        method = event.get("method") if isinstance(event, dict) else None
        if (
            not include_output_events
            and method in DEFAULT_SUPPRESSED_EVENT_METHODS
        ):
            continue
        if not all_events:
            related_thread = event_thread_id(event)
            if related_thread is not None and related_thread != thread_id:
                continue
        print_json(event, compact, prefix="[event] ")
        if isinstance(event, dict) and "_transportError" in event:
            stopped.set()
            return


def connect_interactive(
    client: AppServerClient,
    thread_id: str,
    compact: bool,
    all_events: bool,
    include_output_events: bool,
) -> None:
    status = query_session(client, thread_id)
    print_json({"connected": True, "session": status}, compact)
    if sys.stdin.isatty():
        with PRINT_LOCK:
            print(CONNECT_HELP, end="", flush=True)

    stopped = threading.Event()
    event_printer = threading.Thread(
        target=stream_events,
        args=(
            client,
            thread_id,
            compact,
            all_events,
            include_output_events,
            stopped,
        ),
        name="codex-sock-cli-events",
        daemon=True,
    )
    event_printer.start()
    prompt = f"codex[{thread_id[:8]}]> " if sys.stdin.isatty() else ""
    try:
        while not stopped.is_set():
            try:
                line = input(prompt).strip()
            except EOFError:
                break
            if not line:
                continue
            try:
                if not handle_connect_line(client, thread_id, line, compact):
                    break
            except CliError as exc:
                with PRINT_LOCK:
                    print(f"error: {exc}", file=sys.stderr, flush=True)
    finally:
        stopped.set()
        event_printer.join(timeout=1.0)


def clear_sessions_and_verify(args: argparse.Namespace) -> None:
    daemon = resolve_daemon(args)
    socket_path = str(daemon["socketPath"])
    test_runner = os.environ.get("STOP_FAST_RPC_RUNNER")
    if test_runner:
        completed = subprocess.run(
            [test_runner, socket_path, *args.session_ids],
            check=False,
        )
        if completed.returncode != 0:
            raise CliError(
                f"test RPC runner exited with status {completed.returncode}"
            )
        return

    failures: list[str] = []
    with AppServerClient.connect(socket_path, args.timeout) as client:
        for thread_id in args.session_ids:
            try:
                status = clear_fast(client, thread_id)
                compact_status = json.dumps(
                    status["status"], ensure_ascii=False, separators=(",", ":")
                )
                service_tier = json.dumps(status["serviceTier"], ensure_ascii=False)
                with PRINT_LOCK:
                    print(
                        f"verified session {thread_id}: "
                        f"serviceTier={service_tier}, status={compact_status}",
                        flush=True,
                    )
            except CliError as exc:
                failures.append(f"{thread_id}: {exc}")
    if failures:
        raise CliError("; ".join(failures))


def stop_fast_monitor(args: argparse.Namespace) -> None:
    previous: dict[str, QuotaTier] | None = None
    poll_number = 0
    socket_label = str(args.socket) if args.socket is not None else "managed daemon"
    log(f"monitoring {len(args.session_ids)} session(s); interval={args.interval:g}s")
    log(f"quota source: codex-official via proxyc; socket={socket_label}")
    while True:
        poll_number += 1
        try:
            current = run_quota_query(poll_number, args.quota_timeout)
        except CliError as exc:
            log(f"quota query unavailable ({exc}); retaining the previous baseline")
            time.sleep(args.interval)
            continue
        if previous is None:
            previous = current
            log(f"baseline captured for {len(current)} quota tier(s); no action taken")
            time.sleep(args.interval)
            continue

        triggered = False
        for name, current_tier in current.items():
            previous_tier = previous.get(name)
            if previous_tier is None:
                continue
            reset_delta = abs(current_tier.reset_epoch - previous_tier.reset_epoch)
            utilization_changed = (
                current_tier.utilization != previous_tier.utilization
            )
            if reset_delta > RESET_TOLERANCE_SECONDS and utilization_changed:
                triggered = True
                log(
                    f"reset detected for tier={name}: resetsAt "
                    f"{previous_tier.resets_at} -> {current_tier.resets_at}, "
                    f"utilization {previous_tier.utilization} -> "
                    f"{current_tier.utilization}"
                )
        if triggered:
            log(f"clearing Fast mode for {len(args.session_ids)} session(s)")
            try:
                clear_sessions_and_verify(args)
            except CliError as exc:
                log(f"session update failed ({exc}); retaining the old baseline")
                time.sleep(args.interval)
                continue
            log("Fast mode is off and verified for every requested session; exiting")
            return
        previous = current
        time.sleep(args.interval)


def run(args: argparse.Namespace) -> Any:
    if args.command == "stop-fast":
        stop_fast_monitor(args)
        return None

    daemon = resolve_daemon(args)
    socket_path = str(daemon["socketPath"])
    if args.command == "daemon" and args.socket is None:
        return daemon

    with AppServerClient.connect(socket_path, args.timeout) as client:
        if args.command == "daemon":
            return {
                "status": "running",
                "socketPath": socket_path,
                "protocol": "initialized",
            }
        if args.command in {"query", "+query"}:
            return query_session(client, args.thread_id)
        if args.command == "connect":
            connect_interactive(
                client,
                args.thread_id,
                args.compact,
                args.all_events,
                args.include_output_events,
            )
            return None
        if args.command == "thread":
            result = client.request(
                "thread/read",
                {"threadId": args.thread_id, "includeTurns": False},
            )
            thread = result.get("thread") if isinstance(result, dict) else None
            if not isinstance(thread, dict):
                raise CliError("thread/read response did not contain a thread object")
            return {
                "daemon": daemon,
                "thread": thread if args.raw else summarize_thread(thread),
            }
        if args.command == "loaded":
            return {
                "daemon": daemon,
                "result": client.request("thread/loaded/list", {}),
            }
        if args.command == "list":
            params: dict[str, Any] = {
                "limit": args.limit,
                "sortKey": args.sort_key,
                "sortDirection": args.sort_direction,
                "archived": args.archived,
            }
            if args.cwd:
                params["cwd"] = str(Path(args.cwd).expanduser().resolve())
            if args.search_term:
                params["searchTerm"] = args.search_term
            if args.source_kind:
                params["sourceKinds"] = args.source_kind
            data: list[Any] = []
            cursor: str | None = None
            while True:
                request_params = dict(params)
                if cursor is not None:
                    request_params["cursor"] = cursor
                page = client.request("thread/list", request_params)
                if not isinstance(page, dict) or not isinstance(page.get("data"), list):
                    raise CliError("thread/list returned an invalid page")
                data.extend(page["data"])
                cursor = page.get("nextCursor")
                if not args.all_pages or not cursor:
                    break
            return {"daemon": daemon, "data": data, "nextCursor": cursor}
    raise CliError(f"Unsupported command: {args.command}")


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        prog="codex-sock-cli.py",
        description="Query and interact with the Codex app-server Unix socket.",
    )
    parser.add_argument(
        "--codex-bin",
        default="codex",
        help="Codex executable used for managed daemon discovery (default: codex)",
    )
    parser.add_argument(
        "--socket",
        type=Path,
        help="custom app-server Unix socket; skips managed daemon discovery",
    )
    parser.add_argument(
        "--timeout",
        type=positive_seconds,
        default=15.0,
        help="connect and request timeout in seconds (default: 15)",
    )
    parser.add_argument(
        "--compact",
        action="store_true",
        help="emit compact one-line JSON",
    )
    commands = parser.add_subparsers(dest="command", required=True)

    commands.add_parser("daemon", help="probe the daemon or custom socket")

    query_parser = commands.add_parser(
        "query",
        help="resume one session without turns and report its current settings/status",
    )
    query_parser.add_argument("thread_id", type=session_id)

    connect_parser = commands.add_parser(
        "connect",
        help="bind to one session and enter a long-lived interactive connection",
    )
    connect_parser.add_argument("thread_id", type=session_id)
    connect_parser.add_argument(
        "--all-events",
        action="store_true",
        help="show notifications belonging to other sessions too",
    )
    connect_parser.add_argument(
        "--include-output-events",
        action="store_true",
        help="include high-volume command/process outputDelta notifications",
    )

    stop_parser = commands.add_parser(
        "stop-fast",
        help="monitor quota reset, then disable Fast for one or more sessions",
    )
    stop_parser.add_argument("session_ids", nargs="+", type=session_id)
    stop_parser.add_argument(
        "--interval",
        type=non_negative_seconds,
        default=os.environ.get(
            "STOP_FAST_INTERVAL_SECONDS", str(DEFAULT_INTERVAL_SECONDS)
        ),
        help=f"quota poll interval in seconds (default: {DEFAULT_INTERVAL_SECONDS:g})",
    )
    stop_parser.add_argument(
        "--quota-timeout",
        type=positive_seconds,
        default=30.0,
        help="timeout for each quota query in seconds (default: 30)",
    )

    thread_parser = commands.add_parser(
        "thread", help="read one thread without resuming it"
    )
    thread_parser.add_argument("thread_id", type=session_id)
    thread_parser.add_argument(
        "--raw", action="store_true", help="emit the complete thread object"
    )

    commands.add_parser("loaded", help="list thread IDs loaded in this app-server")

    list_parser = commands.add_parser("list", help="list stored threads")
    list_parser.add_argument("--limit", type=int, default=25)
    list_parser.add_argument("--all-pages", action="store_true")
    list_parser.add_argument("--archived", action="store_true")
    list_parser.add_argument("--cwd")
    list_parser.add_argument("--search-term")
    list_parser.add_argument("--source-kind", action="append")
    list_parser.add_argument(
        "--sort-key",
        choices=("created_at", "updated_at", "recency_at"),
        default="created_at",
    )
    list_parser.add_argument(
        "--sort-direction", choices=("asc", "desc"), default="desc"
    )
    return parser


def main(argv: Sequence[str] | None = None) -> int:
    parser = build_parser()
    args = parser.parse_args(argv)
    if args.command == "list" and args.limit <= 0:
        parser.error("list --limit must be positive")
    try:
        result = run(args)
        if result is not None:
            print_json(result, args.compact)
        return 0
    except KeyboardInterrupt:
        print("codex-sock-cli.py: interrupted", file=sys.stderr)
        return 130
    except CliError as exc:
        print(f"error: {exc}", file=sys.stderr)
        return 2
    except socket.timeout:
        print("error: app-server socket timed out", file=sys.stderr)
        return 2
    except OSError as exc:
        if exc.errno in (errno.EPERM, errno.EACCES):
            print(
                "error: Unix-socket access was denied; run from the host shell "
                "rather than a restricted Codex sandbox",
                file=sys.stderr,
            )
        else:
            print(f"error: {exc}", file=sys.stderr)
        return 2


def handle_termination(_signum: int, _frame: Any) -> None:
    raise KeyboardInterrupt


if __name__ == "__main__":
    signal.signal(signal.SIGTERM, handle_termination)
    raise SystemExit(main())
