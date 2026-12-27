//! Host-only, same-node handover of the complete managed CLI selection.
//! Keep all physical homes fixed. Credentials, native client settings and
//! running sessions never enter a migration row or a public capability.
mod paths;
mod rows;
use crate::provider::Provider;
use agentdrome_plugin_sdk::{
    Call, Capability, Context, Effect, Manifest, Phase, Visibility, migration,
};
use anyhow::{Context as _, Result, bail, ensure};
pub use paths::profiles;
pub(crate) use paths::state;
use serde_json::{Value, json};

const SCHEMA: u64 = 1;
const INSTANCE_REF: &str = "managed-instance-ref-v1";

/// A replacement must advertise this complete family to keep launch, its
/// selected provider and all per-instance configuration under one owner.
pub fn is_managed(id: &str) -> bool {
    matches!(
        id,
        "provider.activate"
            | "provider.deactivate"
            | "provider.selection"
            | "provider.rollback"
            | "instance.list"
            | "instance.save"
            | "instance.remove"
            | "runtime.launch"
            | "runtime.transcripts"
    )
}

pub fn capabilities(mut manifest: Manifest, standalone: bool) -> Manifest {
    if standalone {
        manifest.id = format!("{}-managed", manifest.apps[0]);
        manifest.name.push_str(" 受管启动");
        manifest.description = "只接管受管选择、启动和目录索引。保留原生登录及进程管理。".into();
        manifest.capabilities.retain(|c| is_managed(&c.id));
    }
    manifest
        .capability(
            Capability::new("managed.export", "核对本机受管选择", Effect::Read)
                .visibility(Visibility::Private)
                .input(json!({"type":"object","additionalProperties":false,
                "properties":{"limit":{"type":"integer"},"cursor":{"type":["string","null"]}}})),
        )
        .capability(
            Capability::new("managed.restore", "恢复本机受管选择", Effect::Write)
                .visibility(Visibility::Private)
                .input(json!({"type":"object","additionalProperties":false,
                "required":["page"],"properties":{"page":{"type":"object"}}})),
        )
}

/// Each product owns the shape of its previous configuration patches and any
/// non-native settings it needs to verify. Unknown formats stay inaccessible.
pub struct Rules {
    pub patch: fn(&Context, &Value) -> Result<()>,
    pub provider: fn(&Context, &Provider) -> Result<()>,
}

impl Default for Rules {
    fn default() -> Self {
        Self {
            patch: |_, _| bail!("不支持此受管备份格式"),
            provider: |_, _| bail!("不支持此受管选择"),
        }
    }
}

fn encode(rows: &[rows::Row]) -> Result<Vec<Value>> {
    rows.iter()
        .map(serde_json::to_value)
        .collect::<Result<_, _>>()
        .context("无法序列化受管选择")
}

fn transfer(ctx: &mut Context, call: &Call, rules: &Rules) -> Result<Value> {
    ensure!(
        call.instance == "default" && !call.local_node.is_empty() && call.node == call.local_node,
        "受管选择迁移仅可在目标主机完成"
    );
    let app = &call.app;
    let data = ctx.data_dir().to_owned();
    let rows = rows::read(&state(&data)?, app)?;
    rows::validate(ctx, app, rules, &rows)?;
    let (anchor, roots) = paths::anchor(ctx, app)?;
    let current = encode(&rows)?;
    if call.capability == "managed.export" && call.phase == Phase::Query {
        let mut page = migration::export(SCHEMA, &current, &call.input)?;
        if page["offset"] == 0 {
            let (mut summary, blockers) = rows::review(ctx, app, rules, &rows);
            summary["profiles"] = json!(roots);
            let mut required = vec![format!("managed-{app}-v1"), anchor];
            let mut supports = required.clone();
            supports.push(INSTANCE_REF.to_owned());
            // References outlive an instance preset. Even an empty current
            // list may still need an implementation that preserves them.
            if rows
                .iter()
                .any(|row| matches!(row, rows::Row::Source { source } if source.has_instance()))
            {
                required.push(INSTANCE_REF.to_owned());
            }
            required.extend(blockers.into_iter().map(str::to_owned));
            page["migration"] = json!({"required":required,"supports":supports,"summary":summary});
        }
        return Ok(page);
    }
    ensure!(
        call.capability == "managed.restore" && call.phase == Phase::Apply,
        "恢复受管选择须明确确认"
    );
    let before = migration::snapshot(SCHEMA, &current)?;
    let staging = paths::staging(&data)?;
    let page = &call.input["page"];
    let receipt = migration::restore(&staging, SCHEMA, &before, page, |incoming| {
        let records = incoming
            .iter()
            .cloned()
            .map(serde_json::from_value)
            .collect::<Result<Vec<rows::Row>, _>>()?;
        rows::validate(ctx, app, rules, &records)?;
        ensure!(
            rows::review(ctx, app, rules, &records).1.is_empty(),
            "请先核对生效的供应商、账号和实例目录"
        );
        paths::publish(&data, |dir| {
            rows::stage(dir, &records)?;
            ensure!(
                encode(&rows::read(dir, app)?)? == incoming,
                "受管选择回读不一致"
            );
            ensure!(paths::anchor(ctx, app)?.0 == anchor, "受管目录已改变");
            Ok(())
        })?;
        let published = rows::read(&state(&data)?, app)?;
        migration::snapshot(SCHEMA, &encode(&published)?)
    })?;
    if receipt["complete"] == true {
        paths::seal(&data)?;
    }
    Ok(receipt)
}

pub fn handle(ctx: &mut Context, call: &Call, rules: Rules) -> Result<Value> {
    // Never echo a malformed private record or a project path in RPC errors.
    transfer(ctx, call, &rules)
        .context("无法核实受管选择，已保留原有绑定。请核对本机目录、实例和备份")
}
