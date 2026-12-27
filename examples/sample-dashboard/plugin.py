#!/usr/bin/env python3
"""A replaceable report. The host supplies queries, no calls or grants required."""
import json
import sys


def field(path, label, display="text"):
    return {"path": path, "label": label, "format": display}


REQUESTS = field("requests", "请求数", "number")
INPUT = field("input", "未缓存输入", "number")
OUTPUT = field("output", "输出", "number")
MODEL = field("model", "模型")
COST = field("cost_usd", "已知费用", "usd")
VIEWS = {
    "version": 1,
    "views": [
        {
            "id": "volume", "title": "流量简报", "placement": "analysis", "query": "telemetry.summary",
            "components": [
                {"type": "cards", "title": "本期流量", "fields": [REQUESTS, INPUT, OUTPUT, COST]},
                {"type": "chart", "title": "各组请求量", "rows": "groups", "fields": [MODEL, REQUESTS]},
                {"type": "table", "title": "节点与模型", "rows": "groups",
                 "fields": [field("node", "来源节点"), field("app", "应用"), MODEL, REQUESTS, COST]},
                {"type": "detail", "title": "分组详情", "rows": "groups",
                 "fields": [MODEL, field("node", "来源节点"), field("app", "应用"), REQUESTS, INPUT, OUTPUT,
                            field("cache_read", "缓存读取", "number"), field("cache_write", "缓存写入", "number"),
                            field("unknown_requests", "费用未知的请求", "number")]},
            ],
        },
        {
            "id": "attempts", "title": "逐笔费用", "placement": "analysis", "query": "telemetry.history",
            "components": [
                {"type": "table", "title": "请求及汇总", "rows": "records",
                 "fields": [field("at", "发生时间", "time"), MODEL, field("tier", "档位"), REQUESTS, COST]},
                {"type": "detail", "title": "请求详情", "rows": "records",
                 "fields": [field("id", "记录 ID"), field("node", "节点"), field("app", "应用"), MODEL,
                            field("tier_source", "档位来源"), field("metadata_v2.outcome", "请求结果"),
                            field("cost_kind", "计价方式"), COST]},
            ],
        },
    ],
}
MANIFEST = {
    "id": "sample-dashboard", "name": "用量简报示例", "version": "1.1.0", "protocol": 1,
    "description": "只声明布局。数据直接来自已绑定的账本查询。",
    "navigation": [
        {"version": 1, "id": "brief", "label": "流量简报", "group": "data",
         "icon": "chart", "order": 30, "capabilities": ["report.sample"], "view": "volume"},
        {"version": 1, "id": "fees", "label": "逐笔费用", "group": "charges", "group_label": "费用明细",
         "icon": "history", "order": 10, "capabilities": ["report.sample"], "view": "attempts"},
    ],
    "capabilities": [{
        "id": "report.sample", "title": "查看简报布局", "effect": "read", "visibility": "public",
        "presentation": "dashboard",
        "input_schema": {"type": "object", "additionalProperties": False},
        "output_schema": {"type": "object", "required": ["views"], "x-presentation": VIEWS},
    }],
}


if __name__ == "__main__":
    frame = json.loads(sys.stdin.buffer.readline(8 * 1024 * 1024))
    reply = {"id": frame["id"], "jsonrpc": "2.0"}
    method, params = frame.get("method"), frame.get("params", {})
    if method == "manifest":
        reply["result"] = MANIFEST
    elif method == "invoke" and params.get("capability") == "report.sample" and params.get("phase") == "query":
        reply["result"] = VIEWS
    else:
        reply["error"] = {"code": -32602, "message": "Unsupported report request"}
    print(json.dumps(reply, ensure_ascii=False))
