//! Independent local interpreters. Inputs are supplied by the caller, including
//! time, observations and previous state. Neither handler receives a host context.
mod kicker;
mod lmfpd;

use agentdrome_plugin_sdk::{Call, Capability, Effect, Manifest, Phase, Visibility};
use anyhow::{Result, ensure};
use serde_json::Value;

fn serve(
    plugin: &str,
    title: &str,
    description: &str,
    action: Capability,
    check: fn(&Value) -> Result<Value>,
) -> Result<()> {
    let manifest = Manifest::new(plugin, title, description)
        .app("codex")
        .instance("default")
        .capability(
            action
                .visibility(Visibility::Local)
                .description(description),
        );
    agentdrome_plugin_sdk::serve(manifest, move |_, call: &Call| {
        ensure!(
            call.phase == Phase::Query
                && call.app == "codex"
                && call.instance == "default"
                && !call.node.is_empty()
                && call.node == call.local_node,
            "仅可在本机读取 Codex 默认实例"
        );
        check(&call.input)
    })
}

pub fn serve_kicker() -> Result<()> {
    serve(
        "kicker",
        "Codex 窗口检查",
        "只检查传入的额度观测和旧窗口，不采集额度或发送模型请求。",
        Capability::new("kicker.check", "检查额度窗口", Effect::Read)
            .input(kicker::input_schema())
            .output(kicker::output_schema()),
        kicker::check,
    )
}

pub fn serve_lmfpd() -> Result<()> {
    serve(
        "lmfpd",
        "模型指纹报告",
        "只判读本地报告。不会运行检测程序或发送模型请求，请先移除报告中的原文和凭据。",
        Capability::new("lmfpd.inspect", "检查模型指纹报告", Effect::Read)
            .input(lmfpd::input_schema())
            .output(lmfpd::output_schema()),
        lmfpd::inspect,
    )
}
