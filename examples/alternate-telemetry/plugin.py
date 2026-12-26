#!/usr/bin/env python3
"""A single-file alternate telemetry sink for Agentdrome's one-shot SDK protocol."""
from decimal import Decimal, getcontext
import fcntl
import hashlib
import json
import math
import os
from pathlib import Path
import secrets
import struct
import sys
import tempfile

getcontext().prec = 80
MAX_FRAME = 8 * 1024 * 1024
METHODS = {
    "ingest": ("write", "private"),
    "summary": ("read", "public"),
    "history": ("read", "public"),
    "quota": ("read", "public"),
    "export": ("read", "local"),
    "restore": ("write", "private"),
}
FILTER = {
    **{name: {"type": "string"} for name in ("node", "app", "provider", "model")},
    **{name: {"type": "integer"} for name in ("from", "to", "limit", "offset")},
}
QUERY = {**FILTER, "channel": {"enum": ["sessions", "gateway"], "default": "sessions"}}
MANIFEST = {
    "id": "alternate-telemetry",
    "name": "Python 用量账本",
    "description": "仅用于小型账本和插件互换演示",
    "version": "1.0.0",
    "protocol": 1,
    "capabilities": [
        {"id": "telemetry." + name, "title": "Python " + name,
         "effect": effect, "visibility": scope, "resource": "ledger",
         "input_schema": {"type": "object", "properties":
                          QUERY if name in ("summary", "history") else FILTER if name == "quota" else {}}}
        for name, (effect, scope) in METHODS.items()
    ],
}


def require(valid):
    if not valid:
        raise ValueError("invalid or inconsistent telemetry data")


def encode(value):
    return json.dumps(value, sort_keys=True, separators=(",", ":"), ensure_ascii=False,
                      allow_nan=False).encode("utf-8")


def canonical(value):
    if isinstance(value, float):
        return {"$f64": struct.pack(">d", value).hex()}
    if isinstance(value, list):
        return [canonical(x) for x in value]
    if isinstance(value, dict):
        return {k: canonical(v) for k, v in value.items()}
    return value


def digest(page):
    body = [page[k] for k in ("schema", "snapshot", "total", "offset", "previous", "rows")]
    return hashlib.sha256(encode(canonical(body))).hexdigest()


def next_cursor(page):
    received = page["offset"] + len(page["rows"])
    if received < page["total"]:
        return f'{page["snapshot"]}:{received}:{page["digest"]}'
    return None


def metric(row):
    (item,) = row["metric"].values()
    return item


def key(row):
    make = metric(row)
    return row["node"], next(iter(row["metric"])), make["app"], make["id"]


def text(value):
    require(isinstance(value, str) and value.strip() and len(value.encode()) <= 256)
    require(all(ord(c) >= 32 and not 127 <= ord(c) <= 159 for c in value))


def count(number):
    require(type(number) is int and 0 <= number < 2**64)


def normalize(kind, item, rank=0):
    """Recreate the protocol's default and optional fields, never forward extra input."""
    for name in ("app", "id", "provider"):
        text(item[name])
    count(item["at"])
    allowed = {"app", "id", "provider", "at"}
    if kind == "quota":
        allowed.update(("status", "metrics"))
        text(item["status"])
        require(isinstance(item["metrics"], list) and len(item["metrics"]) <= 128)
        keys = set()
        for window in item["metrics"]:
            require(window.keys() <= {"key", "label", "percent", "used", "remaining", "total", "unit", "reset_at"})
            for name in ("key", "label"):
                text(window[name])
            require(window["key"] not in keys)
            keys.add(window["key"])
            for name in ("percent", "used", "remaining", "total"):
                if window.setdefault(name, None) is not None:
                    require(type(window[name]) in (int, float) and math.isfinite(window[name]))
                    window[name] = float(window[name])
            if window.setdefault("unit", None) is not None:
                text(window["unit"])
            if window.setdefault("reset_at", None) is not None:
                count(window["reset_at"])
    else:
        require(kind == "usage")
        allowed.update(("model", "source", "input", "output", "cache_read", "cache_write",
                        "tier", "tier_source", "effort", "cost_usd", "cost_kind", "requests",
                        "end", "latency_ms", "first_token_ms", "status_code", "revision",
                        "pricing_model", "request_model", "success_count", "avg_latency_ms"))
        for name in ("source", "model"):
            text(item[name])
        if rank == 0:
            require((item["source"] == "gateway") == item["id"].startswith("gateway:"))
        for name in ("cache_read", "cache_write", "revision"):
            item.setdefault(name, 0)
        item.setdefault("requests", 1)
        for name in ("input", "output", "requests", "cache_read", "cache_write", "revision"):
            count(item[name])
        require(item["requests"] > 0)
        if item.get("end") is None:
            require(item["requests"] == 1)
        else:
            require(rank and item["at"] < item["end"] <= item["at"] + 93600)
        if item.setdefault("cost_kind", "unknown") == "unknown":
            require(item.get("cost_usd") is None)
        else:
            require(item["cost_kind"] in ("estimate", "recorded"))
            text(item["cost_usd"])
            amount = Decimal(item["cost_usd"])
            require(amount.is_finite() and amount >= 0 and amount.normalize().as_tuple().exponent >= -18)
        for name in ("request_model", "pricing_model", "tier", "tier_source", "effort", "avg_latency_ms"):
            if item.get(name) is not None:
                text(item[name])
        for name in ("status_code", "success_count", "latency_ms", "first_token_ms"):
            if item.get(name) is not None:
                count(item[name])
        for name in list(item):
            if item[name] is None:
                del item[name]
    require(item.keys() <= allowed)


def ingest(state, node, app, data, is_hub):
    text(node)
    stored = {key(r): r for r in state["rows"]}
    result = dict.fromkeys(("inserted", "duplicates", "updated", "conflicts"), 0)
    for field, kind in (("records", "usage"), ("observations", "quota")):
        for item in data.get(field, []):
            normalize(kind, item)
            require(not app or app == item["app"])
            require(is_hub or item.get("source") != "gateway")
            row = {"node": node, "rank": 0, "metric": {kind: item}}
            old = stored.get(key(row))
            if old is None:
                result["inserted"] += 1
            elif old["metric"] == row["metric"]:
                result["duplicates"] += 1
                continue
            elif (kind == "usage" and old["rank"] > 0 and "end" not in metric(old)
                  and all(item[k] == metric(old)[k] for k in ("input", "output", "cache_read", "cache_write"))):
                result["duplicates"] += 1
                continue
            elif kind == "usage" and old["rank"] == 0:
                before = metric(old)
                if item["revision"] < before["revision"]:
                    result["duplicates"] += 1
                    continue
                enriched = {**before, "cost_usd": item.get("cost_usd"), "cost_kind": item["cost_kind"]}
                if enriched.get("cost_usd") is None:
                    enriched.pop("cost_usd", None)
                if before["cost_kind"] != "unknown" and item == enriched:
                    result["duplicates"] += 1
                    continue
                if item["revision"] == before["revision"] and item != enriched:
                    result["conflicts"] += 1
                    continue
                result["updated"] += 1
            else:
                result["conflicts"] += 1
                continue
            stored[key(row)] = row
    if result["inserted"] + result["updated"]:
        state.update(rows=sorted(stored.values(), key=key), snapshot=secrets.token_hex(16))
    return result


def export(state, data):
    limit = data.get("limit", 50)
    require(1 <= limit <= 500)
    stamp = state["snapshot"]
    total = len(state["rows"])
    offset, previous = 0, ""
    if data.get("cursor") is not None:
        prior, pos, previous = data["cursor"].split(":")
        offset = int(pos)
        require(prior == stamp and 0 < offset < total and len(previous) == 64)
    rows, size = [], 0
    for row in state["rows"][offset:offset + limit]:
        size += len(encode(canonical(row)))
        if size > 3 * 1024 * 1024:
            break
        rows.append(row)
    page = dict(schema=1, snapshot=stamp, offset=offset, previous=previous, total=total, rows=rows)
    page["digest"] = digest(page)
    page["next"] = next_cursor(page)
    return page


def restore(state, page):
    at, stamp, total = page["offset"], page["snapshot"], page["total"]
    received = at + len(page["rows"])
    require(page["schema"] == 1 and len(stamp) == 32 and len(bytes.fromhex(stamp)) == 16)
    require(0 <= at <= received <= total and len(page["rows"]) <= 500)
    require((at == 0) == (page["previous"] == "") and (page["rows"] or total == 0))
    require(digest(page) == page["digest"] and next_cursor(page) == page["next"])
    result = dict(received=received, total=total, complete=received == total, digest=page["digest"])
    stage = state.get("stage", {})
    if stage.get("target") == state["snapshot"] and stage.get("digest") == page["digest"]:
        return result
    if at == 0:
        stage = dict(rows=[], snapshot=stamp, total=total, target=state["snapshot"])
    else:
        require(stage["snapshot"] == stamp and stage["total"] == total and stage["target"] == state["snapshot"])
        require(stage["digest"] == page["previous"] and len(stage["rows"]) == at)
    for row in page["rows"]:
        require(row.keys() == {"node", "metric", "rank"} and row["rank"] in range(4))
        text(row["node"])
        normalize(key(row)[1], metric(row), row["rank"])
        require(not stage["rows"] or key(stage["rows"][-1]) < key(row))
        stage["rows"].append(row)
    require(digest(page) == page["digest"])
    stage["digest"] = page["digest"]
    if result["complete"]:
        require(len(stage["rows"]) == total)
        state.update(rows=stage.pop("rows"), snapshot=stamp)
        stage["target"] = stamp
    state["stage"] = stage
    return result


def reported(rows):
    """Apply the same daily-coverage and session/proxy rule before any UI filter."""
    by_scope = {}
    for row in rows:
        if "usage" in row["metric"] and not gateway(row):
            by_scope.setdefault((row["node"], metric(row)["app"]), []).append(row)
    for scope in by_scope.values():
        days, proxies = [], {}
        for row in scope:
            item = metric(row)
            if "end" in item and not any(
                other["rank"] > row["rank"] and metric(other)["at"] < item["end"]
                and metric(other).get("end", metric(other)["at"] + 1) > item["at"]
                for other in scope
            ):
                days.append((item["at"], item["end"]))
                yield row
            if item["source"] == "proxy" and 200 <= item.get("status_code", 0) < 300:
                proxies.setdefault(signature(item), []).append(item["at"])
        for row in scope:
            item = metric(row)
            if "end" in item or any(start <= item["at"] < end for start, end in days):
                continue
            if item["source"] in ("session_log", "agy_session", "codex_session", "gemini_session",
                                   "grok_session", "opencode_session", "pi_session"):
                if any(abs(ts - item["at"]) <= 600 for ts in proxies.get(signature(item), ())):
                    continue
            yield row


def signature(row):
    return tuple(row[k] for k in ("model", "input", "output", "cache_read", "cache_write"))


def gateway(row):
    return "usage" in row["metric"] and row["rank"] == 0 and metric(row)["source"] == "gateway"


def amount(value):
    return format(value.normalize(), "f") if value else "0"


def totals(items):
    result = {name: sum(item[name] for item in items)
              for name in ("requests", "input", "output", "cache_read", "cache_write")}
    recorded = sum(Decimal(item["cost_usd"]) for item in items if item["cost_kind"] == "recorded")
    estimated = sum(Decimal(item["cost_usd"]) for item in items if item["cost_kind"] == "estimate")
    result.update(recorded_usd=amount(recorded), estimated_usd=amount(estimated),
                  cost_usd=amount(recorded + estimated),
                  unknown_requests=sum(item["requests"] for item in items if item["cost_kind"] == "unknown"))
    return result


def query(state, op, data):
    channel = data.get("channel", "sessions")
    require(channel in ("sessions", "gateway"))
    if op == "quota":
        rows = (row for row in state["rows"] if "quota" in row["metric"])
    elif channel == "gateway":
        rows = (row for row in state["rows"] if gateway(row))
    else:
        rows = reported(state["rows"])
    items = []
    low, high = data.get("from", 0), data.get("to", 2**63 - 1)
    require(0 <= low < high)
    for row in rows:
        item = dict(metric(row), node=row["node"])
        if any(data.get(field) is not None and data[field] != item[field]
               for field in ("app", "node", "provider")):
            continue
        if op != "quota" and data.get("model") is not None and data["model"] != item["model"]:
            continue
        if low <= item["at"] < high and item.get("end", item["at"]) <= high:
            items.append(item)
    if op == "summary":
        groups = {}
        for item in items:
            groups.setdefault((item["node"], item["app"], item["model"]), []).append(item)
        return dict(totals(items), groups=[
            dict(totals(group), node=k[0], app=k[1], model=k[2]) for k, group in sorted(groups.items())
        ])
    offset, limit = data.get("offset", 0), data.get("limit", 100)
    require(offset >= 0 and 1 <= limit <= 500)
    items.sort(key=lambda x: (-x["at"], x["node"], x["app"], x["id"]))
    field = "observations" if op == "quota" else "records"
    return {field: items[offset:offset + limit], "has_more": offset + limit < len(items)}


def save(path, data):
    with tempfile.NamedTemporaryFile(dir=path.parent, delete=False) as out:
        try:
            out.write(encode(data))
            out.flush()
            os.fsync(out.fileno())
            out.close()
            os.replace(out.name, path)
            directory = os.open(path.parent, os.O_RDONLY | os.O_DIRECTORY)
            try:
                os.fsync(directory)
            finally:
                os.close(directory)
        finally:
            Path(out.name).unlink(missing_ok=True)


def invoke(call):
    op = call["capability"].removeprefix("telemetry.")
    require(call["capability"] == "telemetry." + op)
    reading = METHODS[op][0] == "read"
    require(call["phase"] in (("query",) if reading else ("preview", "apply")))
    location = Path(os.environ["AGENTDROME_PLUGIN_DATA"]) / "example-ledger.json"
    if call["phase"] == "apply":
        # Lock a stable file. The data inode changes on every atomic replacement.
        with location.with_suffix(".lock").open("a+b") as lock:
            fcntl.flock(lock, fcntl.LOCK_EX)
            return execute(location, call, op)
    return execute(location, call, op)


def execute(location, call, op):
    state = json.loads(location.read_bytes()) if location.is_file() else {"snapshot": "0"*32, "rows": []}
    data = call["input"]
    if call.get("app") and not data.get("app"):
        data["app"] = call["app"]
    if op == "export":
        return export(state, data)
    if op == "restore":
        result = restore(state, data["page"])
    elif op == "ingest":
        result = ingest(state, call["node"], call.get("app"), data, call.get("role") == "hub")
    else:
        return query(state, op, data)
    if call["phase"] == "apply":
        save(location, state)
    return result


def run():
    reply = {"jsonrpc": "2.0", "id": None}
    try:
        raw = sys.stdin.buffer.readline(MAX_FRAME + 1)
        require(len(raw) <= MAX_FRAME)
        request = json.loads(raw)
        reply["id"] = request["id"]
        require(request["jsonrpc"] == "2.0" and request["method"] in ("manifest", "invoke"))
        reply["result"] = MANIFEST if request["method"] == "manifest" else invoke(request["params"])
        encoded = encode(reply)
        require(len(encoded) < MAX_FRAME)
    except (ValueError, TypeError, KeyError, OSError, ArithmeticError, RecursionError, AttributeError):
        reply.pop("result", None)
        reply["error"] = {"code": -32000, "message": "Invalid telemetry request or unavailable example store"}
        encoded = encode(reply)
    sys.stdout.buffer.write(encoded + b"\n")


if __name__ == "__main__":
    run()
