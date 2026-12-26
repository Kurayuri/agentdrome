"""Strict projection of the local Web contracts. No raw rows survive a refresh."""
from dataclasses import dataclass
from datetime import date, datetime, time, timedelta
from decimal import Decimal, localcontext
import re


def require(ok):
    if not ok:
        raise ValueError("invalid local report")


def count(value):
    require(type(value) is int and 0 <= value < 2 ** 64)
    return value


def money(value):
    # Keep ledger precision, including amounts too small for a float-based label.
    require(isinstance(value, str) and re.fullmatch(r"[0-9]{1,38}(?:\.[0-9]{1,18})?", value))
    return value


def local_day(now):
    """The same [local midnight, next midnight) window as the Web usage view."""
    today = date.fromtimestamp(now)
    return tuple(int(datetime.combine(day, time()).timestamp())
                 for day in (today, today + timedelta(days=1)))


@dataclass(frozen=True)
class Usage:
    start: int
    end: int
    requests: int
    input: int
    output: int
    cache_read: int
    cache_write: int
    unknown_requests: int
    unknown_token_requests: int | None
    recorded_usd: str
    estimated_usd: str

    @classmethod
    def parse(cls, result, node, window):
        groups = result["groups"]
        require(isinstance(groups, list) and all(g["node"] == node for g in groups))
        keys = ("requests", "input", "output", "cache_read", "cache_write", "unknown_requests")
        totals = {name: count(result[name]) for name in keys}
        for name, amount in totals.items():
            require(amount == sum(count(row[name]) for row in groups))
        unknown = result.get("unknown_token_requests")
        if unknown is not None:
            require(count(unknown) <= totals["requests"])
        require(totals["unknown_requests"] <= totals["requests"])
        recorded = money(result["recorded_usd"])
        estimate = money(result["estimated_usd"])
        with localcontext() as ctx:
            ctx.prec = 64
            require(Decimal(money(result["cost_usd"])) == Decimal(recorded) + Decimal(estimate))
        return cls(*window, **totals, unknown_token_requests=unknown,
                   recorded_usd=recorded, estimated_usd=estimate)


@dataclass(frozen=True)
class Peers:
    online: int
    total: int

    @classmethod
    def parse(cls, nodes, local):
        require(isinstance(nodes, list))
        others = [row for row in nodes if row["id"] != local]
        require(all(isinstance(row["id"], str) and row["id"] and
                    type(row["online"]) is bool for row in others))
        require(len(others) == len({row["id"] for row in others}))
        return cls(sum(row["online"] for row in others), len(others))


@dataclass(frozen=True)
class Jobs:
    failed: int
    running: int
    uncertain: int
    last_success: int | None

    @classmethod
    def parse(cls, data):
        rows = data["latest"]
        require(isinstance(rows, list))
        failed = running = uncertain = 0
        last_success = None
        for row in rows:
            require(row["lane"] in ("usage", "quota"))
            status = row["status"]
            require(status in ("ok", "failed", "partial", "running", "cancelled", "unknown"))
            failed += status in ("failed", "partial")
            running += status == "running"
            uncertain += status in ("cancelled", "unknown")
            if (at := row.get("last_success")) is not None:
                require(count(at) < 253_402_214_400)
                last_success = max(last_success or 0, at)
        return cls(failed, running, uncertain, last_success)


def schedule(data):
    usage, quota = data["effective"]["usage"], data["effective"]["quota"]
    require(all(type(v) is bool for v in (data["paused"], usage, quota)))
    if data["paused"]:
        return "paused"
    if usage and quota:
        return "both"
    return "usage" if usage else "quota" if quota else "manual"


@dataclass(frozen=True)
class Report:
    status: str
    checked_at: int
    usage: Usage | None = None
    schedule: str | None = None
    jobs: Jobs | None = None
    peers: Peers | None = None

    @property
    def connected(self):
        return self.status in ("online", "partial")

    def issues(self):
        # Pending or interrupted attempts cannot establish recovery.
        jobs = self.jobs
        return {
            "service": not self.connected,
            "collection": (True if jobs and jobs.failed else
                           False if jobs and not (jobs.running or jobs.uncertain) else None),
            "peer": self.peers.online < self.peers.total if self.peers else None,
        }


ALERTS = {
    "service": "暂时无法连接本机控制台",
    "collection": "本机有采集任务失败或仅部分完成",
    "peer": "有配对节点离线",
}


class Alerts:
    """One message per transition. Neither preferences nor alert history are persisted."""
    def __init__(self):
        self.active = set()

    def update(self, report):
        fresh = []
        for topic, issue in report.issues().items():
            if issue is False:
                self.active.discard(topic)
            elif issue is True and topic not in self.active:
                self.active.add(topic)
                fresh.append(ALERTS[topic])
        return "。".join(fresh) + "。" if fresh else None
