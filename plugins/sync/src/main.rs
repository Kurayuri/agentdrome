//! Collect locally through declared capabilities. The transport is a separate
//! host concern; this process has no network client or remote credentials.
mod collect;
mod gateway;
mod queue;

use agentdrome_plugin_sdk::{
    Call, Capability, Context, Effect, Manifest, Phase, Visibility, serve,
};
use anyhow::{Context as _, Result, ensure};
use queue::Queue;
use serde::Deserialize;
use serde_json::{Value, json};

fn manifest() -> Manifest {
    let lane = json!({"enum":["usage","quota"]});
    Manifest::new("sync","采集与补传","本地入账，联机节点按应用分别保留待上传批次")
        .app("codex").app("agy").instance("default")
        .requires("usage.collect").requires("pricing.quote")
        .requires("quota.collect").requires("telemetry.ingest")
        .capability(Capability::new("telemetry.sync","同步用量与配额",Effect::Refresh)
            .description("会话用量包含默认目录和受管 CLI 目录。查询配额时可能访问官方服务。节点待上传内容保存在本机。")
            .resource("sync")
            .input(json!({"type":"object","additionalProperties":false,
                "properties":{"usage":{"type":"boolean","default":true},"quota":{"type":"boolean","default":true}}})))
        .capability(Capability::new("telemetry.observe","记录中心网关实测用量",Effect::Write)
            .visibility(Visibility::Private).resource("sync")
            .input(json!({"type":"object","required":["record"],"additionalProperties":false,
                "properties":{"record":{"type":"object"}}}))
            .output(json!({"type":"object","required":["status","inserted","updated","duplicates","conflicts"]})))
        .capability(Capability::new("telemetry.flush","重试中心网关入账",Effect::Write)
            .visibility(Visibility::Private).resource("sync")
            .input(json!({"type":"object","additionalProperties":false}))
            .output(json!({"type":"object","required":["status","attempted","delivered","pending"]})))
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
            .output(json!({"type":"object","required":["pending","scheduled","quota"]})))
}

fn main() -> Result<()> {
    serve(manifest(), handle)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Options {
    usage: Option<bool>,
    quota: Option<bool>,
}

fn handle(ctx: &mut Context, call: &Call) -> Result<Value> {
    ensure!(
        matches!(call.app.as_str(), "codex" | "agy"),
        "select either codex or agy"
    );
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
        let usage = opts.usage.unwrap_or(true);
        let quota = opts.quota.unwrap_or(true);
        ensure!(usage || quota, "enable at least one collector");
        if call.phase == Phase::Preview {
            return Ok(
                json!({"app":call.app,"usage":usage,"quota":quota,"writes_ledger":true,"queues_upload":queue::destination(call).is_some(),
                "message":match (usage,quota) {
                    (true,true) => "采集默认和受管 CLI 会话用量并查询原生配额，可能访问官方服务。",
                    (false,true) => "将查询原生配额并写入本机账本，可能访问官方服务。",
                    _ => "读取默认和受管 CLI 的会话用量并写入本机账本。"
                }}),
            );
        }
        Some((usage, quota))
    } else {
        None
    };
    let mut queue = Queue::open(ctx.data_dir(), call)?;
    match call.capability.as_str() {
        "telemetry.sync" => {
            let (usage, quota) = options.context("missing collector options")?;
            collect::sync(&mut queue, usage, quota, |name, input| {
                ctx.call(name, input)
            })
        }
        "telemetry.health" => {
            let mut status = queue.health()?;
            gateway::health(ctx.data_dir(), call, &mut status)?;
            Ok(status)
        }
        "telemetry.pending" | "telemetry.ack" => {
            let lane = call.input["lane"].as_str().context("missing lane")?;
            ensure!(matches!(lane, "usage" | "quota"), "unsupported lane");
            if call.capability == "telemetry.pending" {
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
