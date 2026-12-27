//! Exactly one process-wide runtime flag, and only on an existing idle daemon.
//! The experimental API does not provide compare-and-set or a thread lock.
//! Keep the idle check adjacent to the write and never retry a lost response.
use super::{Daemon, FLAGS, Rpc, list, local, revision, valid_home, version};
use agentdrome_platform::process::Process;
use agentdrome_plugin_sdk::{Call, Capability, Effect, Phase, Visibility};
use anyhow::{Context, Result, ensure};
use serde::Deserialize;
use serde_json::{Value, json};

pub(crate) fn capability() -> Capability {
    let revision = json!({"type":"string","pattern":"^[a-f0-9]{64}$"});
    Capability::new("runtime.align", "对齐一个共享开关", Effect::Write)
        .visibility(Visibility::Local)
        .resource("runtime")
        .description("将已运行且没有加载会话的 Codex daemon 的一项开关设为本机 CLI 的有效值。影响共享该进程的全部客户端，不修改配置文件或重启。")
        .input(json!({"type":"object","required":["name"],"additionalProperties":false,"properties":{
            "name":{"type":"string","title":"共享开关","enum":FLAGS},
            "config_revision":{"title":"本机配置修订", "allOf":[revision]},
            "runtime_revision":{"title":"运行状态修订", "allOf":[revision]}
        }}))
        .output(json!({"type":"object","required":["app","instance","name","status","verified"],"properties":{
            "daemon_version":{"title":"运行版本"},"start_ticks":{"title":"进程启动时钟刻度"},
            "config_revision":{"title":"四项配置值的摘要"},"runtime_revision":{"title":"四项运行值的摘要"},
            "before":{"title":"当前运行值"},"requested":{"title":"目标配置值"},
            "after":{"title":"写后运行值"},"accepted":{"title":"收到单项确认"},
            "verified":{"title":"复核通过"},"idle":{"title":"写入前无已加载会话"},
            "config_unchanged":{"title":"配置复核一致"},"restarts":{"title":"重启进程"},
            "writes_config":{"title":"写入配置文件"}
        }}))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Selection {
    name: String,
    config_revision: Option<String>,
    runtime_revision: Option<String>,
}

fn idle(client: &mut impl Rpc) -> Result<()> {
    let page = client
        .request("thread/loaded/list", json!({"limit":1}))
        .context("无法确认 daemon 空闲，本次未写入")?;
    ensure!(
        page["data"].as_array().is_some_and(Vec::is_empty) && page["nextCursor"].is_null(),
        "daemon 已加载会话或无法确认空闲，本次未写入"
    );
    Ok(())
}

pub(crate) fn handle(call: &Call) -> Result<Value> {
    ensure!(
        call.app == "codex"
            && call.instance == "default"
            && matches!(call.phase, Phase::Preview | Phase::Apply)
            && valid_home(),
        "只允许对齐本机默认实例"
    );
    let selected: Selection =
        serde_json::from_value(call.input.clone()).context("请指定一个共享开关")?;
    let name = selected.name.as_str();
    ensure!(FLAGS.contains(&name), "仅支持已知的共享开关");
    let daemon = Daemon::installed();
    let bin = daemon.0.as_deref().context("找不到本机 Codex CLI")?;
    let config = local(bin).context("无法读取本机 CLI 的有效开关")?;
    let expected = *config.get(name).context("本机配置缺少该开关")?;
    let (mut client, raw_version) = daemon.connect().context("无法连接已运行的 daemon")?;
    let version = version(raw_version).context("无法确认 daemon 的运行版本")?;
    let process = Process::inspect(client.peer).context("无法确认 daemon 进程")?;
    let mut runtime = list(&mut client, Some(name)).context("无法核实开关或版本不支持此操作")?;
    let before = *runtime.get(name).context("运行中的 daemon 缺少该开关")?;
    let config_revision = revision(&config);
    let runtime_revision = revision(&runtime);
    ensure!(
        selected
            .config_revision
            .as_ref()
            .is_none_or(|r| *r == config_revision)
            && selected
                .runtime_revision
                .as_ref()
                .is_none_or(|r| *r == runtime_revision),
        "配置或运行状态已变化，请重新检查"
    );
    ensure!(before != expected, "运行值已与配置一致，无需对齐");
    let mut view = json!({
        "app":"codex","instance":"default","name":name,"scope":"shared_daemon",
        "before":before,"requested":expected,"config_revision":config_revision,
        "runtime_revision":runtime_revision,"daemon_version":version,
        "pid":process.pid,"start_ticks":process.start,"idle":true,
        "network":false,"inference":false,"restarts":false,"writes_config":false,
        "message":"仅对齐这一项，影响共享此 daemon 进程的全部客户端。不会写配置文件、重启或关闭会话。其他客户端仍可并发更改。"
    });
    ensure!(
        call.phase == Phase::Preview || call.preview.as_ref() == Some(&view),
        "进程、配置或运行状态已变化，请重新预览"
    );
    idle(&mut client)?;
    ensure!(process.alive(), "daemon 进程已变化，请重新预览");
    if call.phase == Phase::Preview {
        return Ok(view);
    }

    let update = json!({(name):expected});
    let accepted = client
        .request(
            "experimentalFeature/enablement/set",
            json!({"enablement":update}),
        )
        .is_ok_and(|reply| reply["enablement"] == update);
    // Once sent, a missing acknowledgement does not prove that nothing
    // changed. Report readback separately and never issue a compensating write.
    let observed = list(&mut client, Some(name)).ok();
    let after = observed.as_ref().and_then(|flags| flags.get(name));
    let config_unchanged = local(bin).ok().map(|now| now == config);
    runtime.insert(name.to_owned(), expected);
    let verified = accepted
        && observed.as_ref() == Some(&runtime)
        && config_unchanged == Some(true)
        && process.alive();
    view["status"] = json!(if verified { "ok" } else { "failed" });
    view["accepted"] = json!(accepted);
    view["after"] = json!(after);
    view["config_unchanged"] = json!(config_unchanged);
    view["verified"] = json!(verified);
    view["message"] = if verified {
        json!("已在相同进程回读确认该开关，其他已识别的共享开关保持不变。")
    } else {
        json!("未能确认单项写入及完整回读，运行值可能已改变。请重新检查，未自动重试。")
    };
    Ok(view)
}
