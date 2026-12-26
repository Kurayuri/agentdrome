#!/usr/bin/env python3
"""A complete usage-only application. Returns a single synthetic event offline."""
import json
import sys

MANIFEST = {
    "id": "sample-usage", "name": "第三方应用用量示例", "version": "1.0.0",
    "description": "只产生一条离线合成记录，用于验证采集器独立接入。",
    "protocol": 1, "apps": ["sample"], "instances": ["default"],
    "capabilities": [{
        "id": "usage.collect", "title": "读取示例用量", "effect": "read",
        "input_schema": {"type": "object", "properties": {
            "cursor": {"type": ["string", "null"]}, "limit": {"type": "integer", "minimum": 1}}},
        "output_schema": {"type": "object", "x-cursor-version": 1,
                          "required": ["cursor", "records", "has_more", "deferred"]},
    }],
}
EVENT = {
    "app": "sample", "source": "sample_session", "model": "fixture-model", "provider": "offline",
    "id": "example-1", "at": 1700000000, "input": 17, "output": 5, "cache_read": 3,
    "metadata_v2": {"request_tier": "priority", "response_tier": "default"},
    "tier": "default", "tier_source": "response", "revision": 1,
}


def respond(method, params):
    if method == "manifest":
        return MANIFEST
    if (method != "invoke" or params["phase"] != "query" or params["capability"] != "usage.collect"
            or params["app"] != "sample" or params["instance"] != "default"):
        raise ValueError("unsupported target")
    # The prefix names the source generation. A previous generation starts at zero.
    seen = params["input"].get("cursor") == "demo:1"
    return {"source_id": "example", "cursor_version": 1, "generation": "demo",
            "records": [] if seen else [EVENT], "cursor": "demo:1",
            "remaining": 0, "has_more": False, "deferred": 0}


if __name__ == "__main__":
    frame = json.loads(sys.stdin.buffer.readline(8 * 1024 * 1024))
    result = {"id": frame["id"], "jsonrpc": "2.0"}
    try:
        result["result"] = respond(frame["method"], frame["params"])
    except (KeyError, ValueError):
        result["error"] = {"code": -32602, "message": "Unsupported example request"}
    print(json.dumps(result, ensure_ascii=False))
