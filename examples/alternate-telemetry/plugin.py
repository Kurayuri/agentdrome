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
    "compare": ("read", "private"),
    "summary": ("read", "public"),
    "history": ("read", "public"),
    "quota": ("read", "public"),
    "export": ("read", "local"),
    "restore": ("write", "private"),
}
FILTER = {
    **{name: {"type": "string"} for name in
       ("node", "app", "provider", "status", "account_ref", "account_alias")},
    **{name: {"type": "integer"} for name in ("from", "to")},
    "limit": {"type": "integer", "minimum": 1, "maximum": 500},
    "offset": {"type": "integer", "minimum": 0},
    "account_map": {"type": "array", "maxItems": 256, "items": {
        "type": "object", "additionalProperties": False,
        "required": ["node", "app", "account_ref", "alias"],
        "properties": {name: {"type": "string"} for name in
                       ("node", "app", "account_ref", "alias")}}},
}
QUERY = {
    **FILTER,
    **{name: {"type": "string"} for name in ("model", "tier", "effort", "instance", "source")},
    "channel": {"type": "string", "enum": ["sessions", "gateway"], "default": "sessions"},
    "kind": {"type": "string", "enum": ["detail", "daily"]},
}
QUOTA = {**FILTER, "target_id": {"type": "string"}}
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
                          QUERY if name in ("summary", "history") else QUOTA if name == "quota" else {}}}
        for name, (effect, scope) in METHODS.items()
    ],
}


for capability in MANIFEST["capabilities"]:
    if capability["id"] in ("telemetry.summary", "telemetry.history", "telemetry.quota"):
        capability["input_schema"]["additionalProperties"] = False
    if capability["id"] in ("telemetry.ingest", "telemetry.restore"):
        capability["input_schema"]["x-data-versions"] = [1, 2]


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


EXTENSIONS = {"metadata_v2", "quote_v2", "target_v2"}


def data_version(rows):
    return 2 if any(EXTENSIONS.intersection(metric(row)) for row in rows) else 1


def decimal_amount(value):
    text(value)
    number = Decimal(value)
    require(number.is_finite() and number >= 0 and number.normalize().as_tuple().exponent >= -18)
    return number


def check_charges(item, quote, fields):
    parts = {k: decimal_amount(quote["components"][k]) for k in fields}
    require(sum(parts.values()) == Decimal(item["cost_usd"]))
    if "rates" not in quote:
        return
    tier = decimal_amount(quote["tier_multiplier"])
    provider = decimal_amount(quote["provider_multiplier"])
    for field, amount in parts.items():
        count = item[field]
        if not count:
            require(amount == 0)
            continue
        rate = decimal_amount(quote["rates"][field])
        require(count * rate * tier * provider / 1_000_000 == amount)


def validate_extensions(item, kind):
    if kind == "quota":
        if "target_v2" in item:
            target = item["target_v2"]
            require({"id", "revision"} <= target.keys() <= {
                "id", "revision", "account_ref", "provider_ref", "pool_ref", "plan"})
            for value in target.values():
                text(value)
            require(bool(item["metrics"]) == (item["status"] == "ok"))
            for window in item["metrics"]:
                require(window["percent"] is None or 0 <= window["percent"] <= 100)
                require(window["reset_at"] is None or window["reset_at"] > 0)
                require(any(window[k] is not None for k in ("percent", "used", "total", "remaining")))
        return
    if "metadata_v2" in item:
        meta = item["metadata_v2"]
        require(meta.keys() <= {"source_ref", "instance", "account_ref", "provider_ref",
                                "provider_revision", "config_revision", "evidence", "request_id",
                                "request_tier", "response_tier", "response_model", "outcome", "tokens_known"})
        require(meta.setdefault("evidence", "unknown") in ("unknown", "selected", "verified"))
        if meta["evidence"] == "unknown":
            require("account_ref" not in meta and "provider_ref" not in meta)
        require(type(meta.setdefault("tokens_known", True)) is bool)
        for field, value in meta.items():
            if field != "tokens_known":
                text(value)
        if not meta["tokens_known"]:
            require(item.get("cost_usd") is None and not any(
                item[n] for n in ("input", "output", "cache_read", "cache_write")))
    if "quote_v2" in item:
        q = item["quote_v2"]
        required = {"model", "catalog", "version", "tier_multiplier", "provider_multiplier"}
        require(required <= q.keys() <= required | {"tier", "tier_source", "multiplier_source",
                                                   "rule", "components", "rates", "reason"})
        for field, value in q.items():
            if field not in ("rates", "components"):
                text(value)
        decimal_amount(q["tier_multiplier"])
        decimal_amount(q["provider_multiplier"])
        fields = {"input", "output", "cache_read", "cache_write"}
        if "rates" in q:
            require(q["rates"].keys() == fields)
            for value in q["rates"].values():
                if value is not None:
                    decimal_amount(value)
        if item.get("cost_usd") is None:
            require("reason" in q and "components" not in q)
        else:
            require("reason" not in q and q["components"].keys() == fields)
            check_charges(item, q, fields)


def normalize(kind, item, rank=0):
    """Recreate the protocol's default and optional fields, never forward extra input."""
    for name in ("app", "id", "provider"):
        text(item[name])
    count(item["at"])
    allowed = {"app", "id", "provider", "at"}
    if kind == "quota":
        allowed.update(("status", "metrics", "target_v2"))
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
                        "pricing_model", "request_model", "success_count", "avg_latency_ms", "metadata_v2", "quote_v2"))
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
    validate_extensions(item, kind)


def public_id(ident):
    stem = "codex_session:thread-v1:"
    page, _, response = ident[len(stem):].partition(":usage:")
    if ident.startswith(stem) and page and response:
        return "codex_session:supplement-v2:" + hashlib.sha256(ident.encode()).hexdigest()
    return ident


def canonical_key(row):
    node, kind, app, ident = key(row)
    return node, kind, app, public_id(ident) if kind == "usage" else ident


def unique_index(rows):
    stored = {}
    for row in rows:
        ident = canonical_key(row)
        require(ident not in stored)
        stored[ident] = row
    return stored


def replayed(old, item):
    before = metric(old)
    fields = ["input", "output", "cache_read", "cache_write"]
    if old["rank"] == 0:
        fields.extend(("at", "model", "source"))
    known = lambda obj: obj.get("metadata_v2", {}).get("tokens_known", True)
    return not before.get("end") and known(before) == known(item) and all(
        before[k] == item[k] for k in fields)


def preserves_origin(before, after):
    if before["provider"] != after["provider"] or before["source"] != after["source"]:
        return False
    if "metadata_v2" not in before:
        return True
    old = before["metadata_v2"]
    new = after.get("metadata_v2", {})
    fields = ("source_ref", "instance", "account_ref", "provider_ref", "config_revision", "provider_revision")
    return old["evidence"] == new.get("evidence", "unknown") and all(
        old.get(k) == new.get(k) for k in fields)


def compare(state, node, app, data):
    require(app)
    stored = unique_index(r for r in state["rows"]
                          if r["node"] == node and "usage" in r["metric"] and metric(r)["app"] == app)
    if "coverage" in data:
        low, high = data["coverage"]
        total = sum(1 for row in stored.values() if not gateway(row) and row["rank"] == 0
                    and low <= metric(row)["at"] <= high)
        return dict(snapshot=state["snapshot"], native=total)
    report = dict(snapshot=state["snapshot"], unchanged=0, new=0, conflicts=0, replayed=[],
                  native_matches=0, higher_revisions=0, price_differences=0)
    require(len(data["records"]) <= 500)
    for i, item in enumerate(data["records"]):
        normalize("usage", item)
        require(item["app"] == app and item["source"] != "gateway")
        prior = stored.get((node, "usage", app, public_id(item["id"])))
        if prior is None:
            report["new"] += 1
        elif not replayed(prior, item):
            report["conflicts"] += 1
        else:
            report["unchanged"] += 1
            report["replayed"].append(i)
            report["native_matches"] += prior["rank"] == 0
            report["higher_revisions"] += metric(prior)["revision"] > item["revision"]
            amount = lambda obj: None if obj.get("cost_usd") is None else Decimal(obj["cost_usd"])
            report["price_differences"] += amount(metric(prior)) != amount(item)
    return report


def ingest(state, node, app, data, is_hub):
    text(node)
    stored = unique_index(state["rows"])
    result = dict.fromkeys(("inserted", "duplicates", "updated", "conflicts"), 0)
    index = 0
    for field, kind in (("records", "usage"), ("observations", "quota")):
        for item in data.get(field, []):
            normalize(kind, item)
            if EXTENSIONS.intersection(item):
                result["data_version"] = 2
            require(not app or app == item["app"])
            require(is_hub or item.get("source") != "gateway")
            row = {"node": node, "rank": 0, "metric": {kind: item}}
            key_ = canonical_key(row)
            old = stored.get(key_)
            if old is None:
                result["inserted"] += 1
                item["id"] = key_[-1]
                stored[key_] = row
            elif old["metric"] == row["metric"] or (kind == "usage" and replayed(old, item)):
                result["duplicates"] += 1
            elif (kind == "usage" and old["rank"] == 0 and item["revision"] > metric(old)["revision"]
                  and preserves_origin(metric(old), item)):
                result["updated"] += 1
                item["id"] = metric(old)["id"]
                stored[key_] = row
            else:
                result["conflicts"] += 1
                result.setdefault("conflict_indices", []).append(index)
            index += 1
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
    page = dict(schema=data_version(state["rows"]), snapshot=stamp, offset=offset, previous=previous, total=total, rows=rows)
    page["digest"] = digest(page)
    page["next"] = next_cursor(page)
    return page


def restore(state, page):
    at, stamp, total = page["offset"], page["snapshot"], page["total"]
    received = at + len(page["rows"])
    require(page["schema"] in (1, 2) and len(stamp) == 32 and len(bytes.fromhex(stamp)) == 16)
    require(0 <= at <= received <= total and len(page["rows"]) <= 500)
    require((at == 0) == (page["previous"] == "") and (page["rows"] or total == 0))
    require(digest(page) == page["digest"] and next_cursor(page) == page["next"])
    result = dict(received=received, total=total, complete=received == total, digest=page["digest"])
    stage = state.get("stage", {})
    if stage.get("target") == state["snapshot"] and stage.get("digest") == page["digest"]:
        return result
    if at == 0:
        stage = dict(rows=[], schema=page["schema"], snapshot=stamp, total=total, target=state["snapshot"])
    else:
        require(stage.get("schema", 1) == page["schema"])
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
        require(len(stage["rows"]) == total and data_version(stage["rows"]) == page["schema"])
        unique_index(stage["rows"])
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
                  unknown_token_requests=sum(item["requests"] for item in items
                                             if not item.get("metadata_v2", {}).get("tokens_known", True)),
                  unknown_requests=sum(item["requests"] for item in items if item["cost_kind"] == "unknown"))
    return result


def mapped_accounts(data):
    mappings = data.get("account_map", [])
    require(len(mappings) <= 256)
    aliases = {}
    for m in mappings:
        require(m.keys() == {"node", "app", "account_ref", "alias"})
        for value in m.values():
            text(value)
        identity = m["node"], m["app"], m["account_ref"]
        require(identity not in aliases)
        aliases[identity] = m["alias"]
    if "account_alias" in data:
        require(data["account_alias"] in aliases.values())
    if "account_ref" in data:
        text(data["account_ref"])
        require("node" in data and "app" in data)
    return aliases


def selected(item, op, data, aliases):
    meta = item.get("target_v2" if op == "quota" else "metadata_v2", {})
    alias = aliases.get((item["node"], item["app"], meta.get("account_ref")))
    if alias:
        item["account_alias"] = alias
    if "provider" in data and data["provider"] not in (item["provider"], meta.get("provider_ref")):
        return False
    fields = {"node": item["node"], "app": item["app"],
              "account_ref": meta.get("account_ref"), "account_alias": alias}
    if op == "quota":
        fields.update(status=item["status"], target_id=meta.get("id"))
    else:
        fields.update(model=item["model"], source=item["source"], tier=item.get("tier"), effort=item.get("effort"),
                      kind="daily" if item.get("end") is not None else "detail",
                      status=meta.get("outcome"), instance=meta.get("instance"))
    return all(name not in data or data[name] == value for name, value in fields.items())


def query(state, op, data):
    channel = data.get("channel", "sessions")
    require(channel in ("sessions", "gateway"))
    require(data.keys() <= (QUOTA if op == "quota" else QUERY).keys())
    aliases = mapped_accounts(data)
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
        if not selected(item, op, data, aliases):
            continue
        if low <= item["at"] < high and item.get("end", item["at"]) <= high:
            items.append(item)
    if op == "summary":
        groups, mapped = {}, {}
        for item in items:
            groups.setdefault((item["node"], item["app"], item["model"]), []).append(item)
            if "account_alias" in item:
                mapped.setdefault(item["account_alias"], []).append(item)
        result = dict(totals(items), groups=[
            dict(totals(group), node=k[0], app=k[1], model=k[2]) for k, group in sorted(groups.items())
        ])
        groups_of_calls = sum(row["requests"] for row in items
                              if row["app"] == "grokbuild" and row["source"] == "grok_session")
        if groups_of_calls:
            result["prompt_model_groups"] = groups_of_calls
        if mapped:
            result["mapped_accounts"] = [dict(totals(group), alias=alias)
                                         for alias, group in sorted(mapped.items())]
        return result
    offset, limit = data.get("offset", 0), data.get("limit", 100)
    require(offset >= 0 and 1 <= limit <= 500)
    # A stable sort by timestamp then retains the newest observation ID first
    # for ties. Usage IDs are ordered before applying public ID redaction.
    items.sort(key=lambda x: x["id"], reverse=op == "quota")
    items.sort(key=lambda x: (-x["at"], x["node"], x["app"]))
    if op == "history":
        for item in items:
            item["id"] = public_id(item["id"])
    field = "observations" if op == "quota" else "records"
    page, size = [], 0
    for item in items[offset:offset + limit]:
        size += len(encode(item))
        if size > 4 * 1024 * 1024:
            break
        page.append(item)
    return {field: page, "has_more": offset + len(page) < len(items)}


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
    if op == "compare":
        return compare(state, call["node"], call.get("app"), data)
    if op == "export":
        return export(state, data)
    if op == "restore":
        result = restore(state, data["page"])
    elif op == "ingest":
        result = ingest(state, call["node"], call.get("app"), data, call.get("role") == "hub")
    else:
        result = query(state, op, data)
        if op in ("history", "quota"):
            result["snapshot"] = state["snapshot"]
        return result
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
