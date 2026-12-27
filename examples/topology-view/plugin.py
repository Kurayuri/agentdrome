#!/usr/bin/python3
"""A layout-only example. The host never sends the assignment data here."""
import json
import sys

LAYOUT = {
    "version": 1,
    "direction": "accounts-first",
    "connections": "curve",
    "palette": "indigo",
    "order": "most-assigned",
}
MANIFEST = {
    "protocol": 1, "id": "topology-view", "version": "1.0.0", "name": "匿名设备关系图",
    "description": "向本机中心推荐三列关系图。仅声明样式，不接收账号或设备数据。",
    "capabilities": [{
        "id": "topology.layout", "title": "查看设备关系图布局",
        "visibility": "local", "effect": "read", "presentation": "topology",
        "input_schema": {
            "type": "object", "x-host-roles": ["hub"],
            "additionalProperties": False, "properties": {},
        },
        "output_schema": {
            "type": "object", "required": list(LAYOUT),
            "x-topology-view": LAYOUT,
        },
    }],
}

if __name__ == "__main__":
    request = json.loads(sys.stdin.buffer.readline(8 * 1024 * 1024))
    response = {"jsonrpc": "2.0", "id": request["id"]}
    method, params = request.get("method"), request.get("params", {})
    if method == "manifest":
        response["result"] = MANIFEST
    elif (method == "invoke" and params.get("capability") == "topology.layout"
          and params.get("phase") == "query" and params.get("input") == {}
          and params.get("role") == "hub" and params.get("local_node")
          and params.get("local_node") == params.get("node")):
        response["result"] = LAYOUT
    else:
        response["error"] = {"code": -32602, "message": "Unsupported layout request"}
    print(json.dumps(response, ensure_ascii=False))
