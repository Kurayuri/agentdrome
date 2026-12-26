//! Collect locally through declared capabilities. The transport is a separate
//! host concern; this process has no network client or remote credentials.
mod collect;
mod gateway;
mod migration;
mod queue;
mod quota;
mod review;

use agentdrome_plugin_sdk::{
    Call, Capability, Context, Effect, Manifest, Phase, Visibility, serve,
};
use anyhow::{Context as _, Result, ensure};
use queue::{Comparison, Queue};
use serde::Deserialize;
use serde_json::{Value, json};

fn manifest(id: &str) -> Manifest {
    let lane = json!({"type":"string","pattern":"^(usage|quota|quota:[a-f0-9]{64})$"});
    Manifest::new(id,"采集与补传","本地入账，联机节点按应用分别保留待上传批次")
        .instance("default")
        .requires("telemetry.compare")
        .requires("usage.collect").requires("pricing.quote")
        .requires("quota.collect").requires("telemetry.ingest")
        .requires("quota.targets").requires("quota.query")
        .capability(Capability::new("delivery.export","导出同步状态快照",Effect::Read)
            .visibility(Visibility::Private))
        .capability(Capability::new("delivery.restore","迁入同步状态",Effect::Write)
            .visibility(Visibility::Private))
        .capability(quota::capability())
        .capability(Capability::new("telemetry.sync","同步用量与配额",Effect::Refresh)
            .description("按应用选择已启用的用量与配额采集器，读取范围由采集器决定。查询配额时可能访问官方服务。节点待上传内容保存在本机。")
            .resource("sync")
            .input(json!({"type":"object","additionalProperties":false,
                "properties":{"usage":{"type":"boolean","default":true},"quota":{"type":"boolean","default":true}}})))
        .capability(Capability::new("telemetry.observe","记录中心网关实测用量",Effect::Write)
            .visibility(Visibility::Private).resource("sync")
            .input(json!({"type":"object","required":["record"],"additionalProperties":false,
                "properties":{"record":{"type":"object"}}}))
            .output(json!({"type":"object","required":["status","inserted","updated","duplicates","conflicts"]})))
        .capability(Capability::new("telemetry.flush","重试网关入账",Effect::Write)
            .visibility(Visibility::Private).resource("sync")
            .input(json!({"type":"object","additionalProperties":false}))
            .output(json!({"type":"object","required":["status","attempted","delivered","pending"]})))
        .capability(Capability::new("telemetry.conflicts","本机冲突记录",Effect::Read)
            .visibility(Visibility::Local)
            .input(json!({"type":"object","properties":{"after":{"type":"integer","minimum":0}}})))
        .capability(Capability::new("telemetry.retry","重试冲突记录",Effect::Write)
            .visibility(Visibility::Local).resource("sync")
            .input(json!({"type":"object","required":["id"],"properties":{"id":{"type":"integer","minimum":1}}})))
        .capability(Capability::new("telemetry.review","核对候选采集进度",Effect::Read)
            .visibility(Visibility::Private)
            .input(json!({"type":"object","x-review-rounds":1,"required":["candidate"],"properties":{"candidate":{"type":"string"},"validation":{"type":"string"},"after":{"type":"string"}}})))
        .capability(Capability::new("telemetry.destinations","发现持久队列",Effect::Read)
            .visibility(Visibility::Private))
        .capability(Capability::new("telemetry.resume","重试已暂存的入账",Effect::Write)
            .visibility(Visibility::Private).resource("sync"))
        .capability(Capability::new("telemetry.blocked","记录投递失败",Effect::Write)
            .visibility(Visibility::Private).resource("sync"))
        .capability(Capability::new("telemetry.pending","读取待上传批次",Effect::Read)
            .visibility(Visibility::Private)
            .input(json!({"type":"object","required":["lane"],"properties":{"lane":lane}}))
            .output(json!({"type":"object","required":["id"],"properties":{"id":{"type":["integer","null"]},
                "batch":{"type":"object"},"digest":{"type":"string"}}})))
        .capability(Capability::new("telemetry.ack","确认上传批次",Effect::Write)
            .visibility(Visibility::Private).resource("sync")
            .input(json!({"type":"object","required":["lane","id","digest"],"properties":{
                "lane":lane,"id":{"type":"integer","minimum":1},"digest":{"type":"string"}}})))
        .capability(Capability::new("telemetry.health","采集状态",Effect::Read)
            .input(queue::health_schema())
            .output(json!({"type":"object","required":["pending","scheduled","quota"]})))
}

pub fn run(id: &str) -> Result<()> {
    serve(manifest(id), handle)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Options {
    usage: Option<bool>,
    quota: Option<bool>,
}

fn handle(ctx: &mut Context, call: &Call) -> Result<Value> {
    if matches!(
        call.capability.as_str(),
        "delivery.export" | "delivery.restore"
    ) {
        return migration::transfer(ctx.data_dir(), call);
    }
    if call.capability == "telemetry.destinations" {
        return queue::destinations(ctx.data_dir(), call);
    }
    ensure!(!call.app.is_empty(), "select an application");
    ensure!(
        call.instance == "default",
        "sync operates once per application"
    );
    if matches!(
        call.capability.as_str(),
        "telemetry.observe" | "telemetry.flush"
    ) {
        let dir = ctx.data_dir().to_owned();
        return gateway::deliver(&dir, call, |name, input| ctx.call(name, input));
    }
    let options = if call.capability == "telemetry.sync" {
        let opts: Options = serde_json::from_value(call.input.clone())?;
        let available = |name: &str| ctx.resolutions().is_none_or(|r| r.get(name).is_some());
        let usage = opts.usage.unwrap_or_else(|| available("usage.collect"));
        let quota = opts.quota.unwrap_or_else(|| available("quota.collect"));
        ensure!(usage || quota, "enable at least one collector");
        if call.phase == Phase::Preview {
            let collector = ctx
                .resolutions()
                .filter(|_| usage)
                .and_then(|r| r["usage.collect"]["id"].as_str());
            return Ok(
                json!({"app":call.app,"usage":usage,"usage_collector":collector,"quota":quota,"writes_ledger":true,"queues_upload":queue::destination(call).is_some(),
                "message":match (usage,quota) {
                    (true,true) => "使用已选采集器读取会话用量并查询原生配额，可能访问官方服务。",
                    (false,true) => "将查询原生配额并写入本机账本，可能访问官方服务。",
                    _ => "使用已选采集器读取会话用量并写入本机账本。"
                }}),
            );
        }
        Some((usage, quota))
    } else {
        None
    };
    let mut queue = Queue::open(ctx.data_dir(), call)?;
    queue.bound = ctx
        .resolutions()
        .is_some_and(|r| r["usage.collect"]["bound"] == true);
    queue.comparison = match ctx.resolutions() {
        None => Comparison::Legacy,
        Some(r) if r.get("telemetry.compare").is_some() => Comparison::Available,
        Some(_) => Comparison::Unavailable,
    };
    queue.collector = ctx
        .resolutions()
        .and_then(|r| r.get("usage.collect"))
        .cloned()
        .map(serde_json::from_value)
        .transpose()?;
    match call.capability.as_str() {
        "telemetry.sync" => {
            let (usage, quota) = options.context("missing collector options")?;
            collect::sync(&mut queue, usage, quota, |name, input| {
                ctx.call(name, input)
            })
        }
        "telemetry.quota_refresh" => quota::refresh(&mut queue, call, ctx),
        "telemetry.conflicts" => queue.conflicts(call.input["after"].as_i64().unwrap_or_default()),
        "telemetry.retry" => queue.retry(
            call.input["id"].as_i64().context("missing conflict ID")?,
            call,
            &mut |name, input| ctx.call(name, input),
        ),
        "telemetry.review" => {
            let dir = ctx.data_dir().to_owned();
            review::review(&dir, &queue, call, &mut |name, input| ctx.call(name, input))
        }
        "telemetry.health" => queue.report(ctx.data_dir(), call),
        "telemetry.pending" | "telemetry.ack" | "telemetry.resume" | "telemetry.blocked" => {
            let lane = call.input["lane"].as_str().context("missing lane")?;
            ensure!(
                matches!(lane, "usage" | "quota") || quota::valid_lane(lane),
                "unsupported lane"
            );
            if call.capability == "telemetry.resume" {
                collect::resume(&mut queue, lane, &mut |name, input| ctx.call(name, input))
            } else if call.capability == "telemetry.blocked" {
                queue.blocked(
                    lane,
                    call.input["id"].as_i64().context("missing batch ID")?,
                    call.input["digest"].as_str().context("missing digest")?,
                    call.input["code"].as_str().context("missing code")?,
                )
            } else if call.capability == "telemetry.pending" {
                queue.pending(lane)
            } else {
                queue.ack(
                    lane,
                    call.input["id"].as_i64().context("missing batch ID")?,
                    call.input["digest"]
                        .as_str()
                        .context("missing batch digest")?,
                    call.phase == Phase::Apply,
                )
            }
        }
        _ => anyhow::bail!("unknown sync capability"),
    }
}

#[cfg(test)]
mod tests;
