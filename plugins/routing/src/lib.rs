//! Three independently installable policies, each with no grants or callbacks.
//! The bundled fixed policy also exposes offline comparison on the local host.
mod input;
mod policy;
mod schema;

use agentdrome_plugin_sdk::{Call, Capability, Effect, Manifest, Phase, Visibility};
use anyhow::{Result, ensure};
pub use policy::Policy;
use policy::select;
use serde_json::{Value, json};

/// Evaluate an immutable v1 snapshot inside an offline comparison binary.
/// This is the same parser and pure selector used by the process handler.
pub fn rank(app: &str, input: &Value, policy: Policy) -> Result<Value> {
    Ok(json!(select(&input::parse(app, input)?, policy)))
}

/// The distribution registers only the fixed policy. The two alternatives
/// remain separate v1 programs, even when comparing all three offline.
pub fn fixed_manifest() -> Manifest {
    manifest(Policy::Fixed)
}

/// Evaluate a host-owned snapshot without a process context or callbacks.
/// The host also validates the contract and bounds concurrent invocations.
pub fn fixed(call: &Call) -> Result<Value> {
    ensure!(call.node.len() <= 96, "routing requires a local read");
    input::check_bounds(&call.input)?;
    handle(Policy::Fixed, call)
}

fn manifest(policy: Policy) -> Manifest {
    let plugin = Manifest::new(
        policy.plugin(),
        policy.title(),
        "只对传入的授权引用排序，不发送请求或读取凭据",
    )
    .app("codex")
    .app("agy")
    .instance("default")
    .capability(
        Capability::new("routing.select", policy.title(), Effect::Read)
            .visibility(Visibility::Private)
            .input(schema::input())
            .output(schema::plan()),
    );
    if policy == Policy::Fixed {
        plugin.capability(
            Capability::new("routing.compare", "离线比较路由策略", Effect::Read)
                .description(
                    "对同一份脱敏候选和历史尝试比较内置规则。不会发送请求、核发授权或更改绑定。",
                )
                .visibility(Visibility::Local)
                .input(schema::input())
                .output(schema::comparison()),
        )
    } else {
        plugin
    }
}

fn handle(policy: Policy, call: &Call) -> Result<Value> {
    ensure!(
        call.phase == Phase::Query
            && !call.node.is_empty()
            && call.node == call.local_node
            && call.instance == "default",
        "routing requires a local read"
    );
    let input = input::parse(&call.app, &call.input)?;
    match call.capability.as_str() {
        "routing.select" => Ok(json!(select(&input, policy))),
        "routing.compare" if policy == Policy::Fixed => {
            let policies =
                [Policy::Fixed, Policy::Ordered, Policy::Weighted].map(|p| select(&input, p));
            Ok(json!({"version":1,"network":false,"policies":policies}))
        }
        _ => anyhow::bail!("unknown routing operation"),
    }
}

pub fn serve(policy: Policy) -> Result<()> {
    agentdrome_plugin_sdk::serve(manifest(policy), move |_, call| handle(policy, call))
}

#[cfg(test)]
mod tests;
