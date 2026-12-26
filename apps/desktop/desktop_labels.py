"""Plain display strings for a validated aggregate report."""
from datetime import datetime
from decimal import Decimal, ROUND_HALF_UP, localcontext

STATUS = {
    "online": "本机在线",
    "partial": "本机在线，部分数据不可用",
    "invalid": "无法核实本机控制台，请检查版本",
    "expired": "登录已失效，请刷新",
    "offline": "本机服务不可达，请检查宿主状态",
}
SCHEDULE = {
    "paused": "已暂停", "manual": "仅手动", "both": "用量和配额",
    "usage": "仅用量", "quota": "仅配额", None: "未知",
}


def stamp(value):
    return datetime.fromtimestamp(value).strftime("%m-%d %H:%M")


def amount(raw):
    value = Decimal(raw)
    if 0 < value < Decimal("0.000001"):
        return "< $0.000001"
    with localcontext() as ctx:
        ctx.rounding = ROUND_HALF_UP
        return "$" + format(value, ",.6f").rstrip("0").rstrip(".")


def group_note(usage):
    if not usage or not usage.prompt_model_groups:
        return ""
    return (f"含 {usage.prompt_model_groups:,} 条 Grok Build 汇总。"
            "每个「提示词 × 模型」计一条，可能包含多次调用。")


def lines(report):
    out = dict.fromkeys(("requests", "tokens", "cost", "sources", "scheduled", "last", "peers"), "—")
    if not report.connected:
        return out
    out["scheduled"] = SCHEDULE[report.schedule]
    if peers := report.peers:
        out["peers"] = (f"{peers.online} / {peers.total} 在线" if peers.total else "无配对节点")
    if jobs := report.jobs:
        states = []
        if jobs.failed:
            states.append(f"{jobs.failed} 项失败或部分完成")
        if jobs.running:
            states.append(f"{jobs.running} 项执行中")
        if jobs.uncertain:
            states.append(f"{jobs.uncertain} 项取消或未知")
        out["last"] = stamp(jobs.last_success) if jobs.last_success is not None else "暂无成功记录"
        if states:
            out["last"] += "\n" + " · ".join(states)
    if usage := report.usage:
        out["requests"] = f"{usage.requests:,}"
        if not usage.requests:
            out["cost"] = "暂无记录"
            return out
        unit = "条" if usage.prompt_model_groups else "次"
        tokens = usage.input + usage.output + usage.cache_read + usage.cache_write
        out["tokens"] = f"{tokens:,}"
        missing = usage.unknown_token_requests == usage.requests
        if missing:
            out["tokens"] = "未知"
            out["sources"] = "无可用计量"
        elif usage.unknown_token_requests:
            out["tokens"] += f" · {usage.unknown_token_requests:,} {unit}未知"
        elif usage.unknown_token_requests is None:
            out["tokens"] += " · 覆盖未知"
        if usage.unknown_requests == usage.requests:
            out["cost"] = f"{usage.requests:,} {unit}费用未知"
        else:
            out["cost"] = f"记录 {amount(usage.recorded_usd)} · 估算 {amount(usage.estimated_usd)}"
            if usage.unknown_requests:
                out["cost"] += f"\n另有 {usage.unknown_requests:,} {unit}未知"
        if not missing:
            out["sources"] = (f"新输入 {usage.input:,} · 输出 {usage.output:,}\n"
                              f"缓存读取 {usage.cache_read:,} · 写入 {usage.cache_write:,}")
    return out
