//! Independent local interpreters. Inputs are supplied by the caller, including
//! time, observations and previous state. Neither handler receives a host context.
mod kicker;
mod lmfpd;

use agentdrome_plugin_sdk::{Call, Capability, Effect, Manifest, Phase, Visibility};
use anyhow::{Result, ensure};
use serde_json::Value;

const KICKER: &str = "kicker.check";
const LMFPD: &str = "lmfpd.inspect";

fn manifest(plugin: &str, title: &str, description: &str, action: Capability) -> Manifest {
    Manifest::new(plugin, title, description)
        .app("codex")
        .instance("default")
        .capability(
            action
                .visibility(Visibility::Local)
                .description(description),
        )
}

fn local_input<'a>(call: &'a Call, capability: &str) -> Result<&'a Value> {
    ensure!(call.capability == capability, "unknown capability");
    ensure!(
        call.phase == Phase::Query && call.preview.is_none(),
        "invalid phase"
    );
    ensure!(
        call.app == "codex"
            && call.instance == "default"
            && !call.node.is_empty()
            && call.node == call.local_node,
        "仅可在本机读取 Codex 默认实例"
    );
    Ok(&call.input)
}

pub fn kicker_manifest() -> Manifest {
    manifest(
        "kicker",
        "Codex 窗口检查",
        "只检查传入的额度观测和旧窗口，不采集额度或发送模型请求。",
        Capability::new(KICKER, "检查额度窗口", Effect::Read)
            .input(kicker::input_schema())
            .output(kicker::output_schema()),
    )
}

pub fn lmfpd_manifest() -> Manifest {
    manifest(
        "lmfpd",
        "模型指纹报告",
        "只判读本地报告。不会运行检测程序或发送模型请求，请先移除报告中的原文和凭据。",
        Capability::new(LMFPD, "检查模型指纹报告", Effect::Read)
            .input(lmfpd::input_schema())
            .output(lmfpd::output_schema()),
    )
}

pub fn check_kicker(call: &Call) -> Result<Value> {
    kicker::check(local_input(call, KICKER)?)
}

pub fn inspect_lmfpd(call: &Call) -> Result<Value> {
    lmfpd::inspect(local_input(call, LMFPD)?)
}

pub fn serve_kicker() -> Result<()> {
    agentdrome_plugin_sdk::serve(kicker_manifest(), |_, call| check_kicker(call))
}

pub fn serve_lmfpd() -> Result<()> {
    agentdrome_plugin_sdk::serve(lmfpd_manifest(), |_, call| inspect_lmfpd(call))
}
