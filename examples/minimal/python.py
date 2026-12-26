#!/usr/bin/env python3
"""One request, one JSON-RPC reply. No imports outside the standard library."""
import json
import sys

MANIFEST = {
    "id": "minimal-python", "name": "Minimal Python", "version": "1.0.0",
    "protocol": 1, "instances": ["default"],
    "capabilities": [{
        "id": "example.double", "title": "Double a value", "effect": "read",
        "version": 1, "visibility": "local",
        "input_schema": {
            "type": "object", "required": ["value"], "additionalProperties": False,
            "properties": {"value": {"type": "integer", "minimum": 0, "maximum": 1000000}}},
        "output_schema": {
            "type": "object", "required": ["doubled"], "additionalProperties": False,
            "properties": {"doubled": {"type": "integer", "minimum": 0, "maximum": 2000000}}},
    }],
}


def respond(request):
    if request["method"] == "manifest":
        return MANIFEST
    call = request["params"]
    if (request["method"] != "invoke" or call["capability"] != "example.double"
            or call["phase"] != "query" or call["instance"] != "default"):
        raise ValueError()
    data = call["input"]
    n = data["value"]
    if len(data) != 1 or type(n) is not int or not 0 <= n <= 1000000:
        raise ValueError()
    return {"doubled": 2 * n}


if __name__ == "__main__":
    frame = sys.stdin.buffer.readline(8 * 1024 * 1024)
    if not frame.endswith(b"\n"):
        sys.exit(1)
    rpc = json.loads(frame)
    if rpc["jsonrpc"] != "2.0" or type(rpc["id"]) not in (int, str):
        sys.exit(1)
    reply = {"jsonrpc": "2.0", "id": rpc["id"]}
    try:
        reply["result"] = respond(rpc)
    except (KeyError, ValueError, TypeError):
        reply["error"] = {"code": -32602, "message": "Invalid example request"}
    print(json.dumps(reply))
