#!/usr/bin/env python3
"""Synthetic quota source for offline integration tests. Never contacts a provider."""
import json
import sys
import time
import uuid

manifest = {
    "id": "sample-quota",
    "name": "离线配额示例",
    "description": "仅返回合成观测，用于验证能力替换。请使用独立测试目录。",
    "protocol": 1,
    "version": "1.0.0",
    "apps": ["codex"],
    "instances": ["default"],
    "capabilities": [{
        "id": "quota.collect",
        "effect": "refresh",
        "title": "生成示例配额",
        "input_schema": {"type": "object", "additionalProperties": False},
        "output_schema": {"type": "object", "required": ["app", "id", "provider", "metrics", "status", "at"]},
    }],
}


def respond(request):
    if request["method"] == "manifest":
        return manifest
    call = request["params"]
    if (request["method"] != "invoke" or call["capability"] != "quota.collect"
            or call["app"] != "codex" or call["instance"] != "default"):
        raise ValueError("Unsupported operation")
    if call["phase"] == "preview":
        return {"app": "codex", "provider": "fixture", "synthetic": True}
    if call["phase"] != "apply":
        raise ValueError("Expected a confirmed refresh")
    return {
        "app": "codex", "id": str(uuid.uuid4()), "at": int(time.time()),
        "provider": "fixture", "status": "ok",
        "metrics": [{"key": "primary", "label": "测试窗口", "percent": 37.5}],
    }


if __name__ == "__main__":
    frame = json.loads(sys.stdin.buffer.readline(8 * 1024 * 1024))
    reply = {"jsonrpc": "2.0", "id": frame["id"]}
    try:
        reply["result"] = respond(frame)
    except (KeyError, ValueError):
        reply["error"] = {"code": -32602, "message": "Unsupported fixture request"}
    print(json.dumps(reply))
