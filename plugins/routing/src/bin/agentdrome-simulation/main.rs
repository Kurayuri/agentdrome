//! Offline counterfactuals only. No host calls or persistent state.
mod compare;
mod cost;
mod input;
mod quota;
mod rank;
mod schema;
#[cfg(test)]
mod tests;

use agentdrome_plugin_sdk::{
    Call, Capability, Effect, Manifest, NavigationEntry, Phase, Visibility,
};
use anyhow::{Result, ensure};
use serde_json::Value;

fn manifest() -> Manifest {
    Manifest::new(
        "simulation",
        "离线路由模拟",
        "比较合成请求的模型选择、额度消耗和估算费用，不参与实际发送",
    )
    .navigation(NavigationEntry::new(
        "compare",
        "离线路由比较",
        "gateway",
        "route",
        30,
        &["simulation.compare"],
    ))
    .app("codex")
    .app("agy")
    .instance("default")
    .capability(
        Capability::new("simulation.compare", "批量模拟路由", Effect::Read)
            .description("仅输入合成模型和计数。按同一批请求比较固定、有序和自适应策略。")
            .visibility(Visibility::Local)
            .input(schema::input())
            .output(schema::output()),
    )
}

fn handle(call: &Call) -> Result<Value> {
    ensure!(
        call.phase == Phase::Query
            && call.capability == "simulation.compare"
            && !call.node.is_empty()
            && call.node == call.local_node
            && call.instance == "default"
            && matches!(call.app.as_str(), "codex" | "agy"),
        "simulation requires a local read"
    );
    compare::run(&call.app, &input::parse(&call.input)?)
}

fn main() -> Result<()> {
    agentdrome_plugin_sdk::serve(manifest(), |_, call| handle(call))
}
