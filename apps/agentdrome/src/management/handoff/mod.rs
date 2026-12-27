//! A Web handoff is always a fixed distribution family. The target supplies
//! both the snapshot comparison and the single-use authority to publish it.
mod credentials;
mod definitions;
mod inventory;
mod review;

use super::{contract::*, denied, invalid};
use crate::distribution::{self, Family};
use agentdrome_contracts::{Fault, Outcome, valid_id};
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{Value, json};

pub struct Handoff;

// A global store cannot be delegated via a single app:instance grant. A
// protected client transfer likewise replaces every instance of that app.
macro_rules! actions {
    ($(($id:literal, $label:literal)),+ $(,)?) => {
        &[
            Action::new("handoff.list", "查看可交接的状态库", "handoff.read", Risk::Read),
            $(
                Action::new(concat!("handoff.inspect.", $id), concat!("核对", $label, "快照"),
                    concat!("handoff.", $id), Risk::SensitiveRead),
                Action::new(concat!("handoff.", $id), concat!("交接", $label),
                    concat!("handoff.", $id), Risk::Privileged),
            )+
            Action::new("handoff.definitions", "查看 v1 启动定义", "handoff.definitions.read", Risk::SensitiveRead).scoped(),
            Action::new("handoff.create", "保存 v1 启动定义", "handoff.definitions.write", Risk::Privileged).scoped(),
            Action::new("handoff.remove", "移除 v1 启动定义", "handoff.definitions.write", Risk::Privileged).scoped(),
            Action::new("handoff.pending", "查看待重新授权的账号", "handoff.pending", Risk::SensitiveRead).scoped(),
            Action::new("handoff.reauthorize", "重新授权已交接账号", "handoff.reauthorize", Risk::Privileged).scoped(),
        ]
    };
}

static ACTIONS: &[Action] = actions![
    ("accounts", "账号库"),
    ("managed", "受管实例"),
    ("providers", "供应商目录"),
    ("pricing", "价格库"),
    ("telemetry", "用量账本"),
    ("sync", "同步队列"),
];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Selection {
    from: String,
    to: String,
    app: Option<String>,
}

impl Selection {
    fn request(&self, family: &Family) -> Outcome<Value> {
        if !valid_id(&self.from)
            || !valid_id(&self.to)
            || self.from == self.to
            || !matches!(
                (family.id, self.app.as_deref()),
                ("managed", Some("codex" | "agy")) | (_, None)
            )
            || family.id == "managed" && self.app.is_none()
        {
            return Err(invalid());
        }
        Ok(json!({"group":family.id,"from":self.from,"to":self.to,"app":self.app}))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Approval {
    selection: Selection,
    reviewed: String,
    overwrite: bool,
    reauthorize: bool,
}

fn family(ctx: &Context<'_>) -> Outcome<&'static Family> {
    let id = ctx
        .action
        .permission
        .strip_prefix("handoff.")
        .ok_or_else(invalid)?;
    distribution::FAMILIES
        .iter()
        .find(|family| family.id == id)
        .ok_or_else(invalid)
}

// Endpoints may be installed ProcessV1 programs. Never propagate their error
// messages, rows, continuation tokens or free-form metadata to Web clients.
fn safe(error: Fault) -> Fault {
    match error.code.as_str() {
        "conflict" => changed(),
        "forbidden" => denied(),
        "reauthentication_required" => Fault::new("reauthentication_required", "请再次验证身份"),
        "outcome_unknown" => uncertain(),
        _ => Fault::new(
            "unavailable",
            "无法核实交接状态，请检查插件版本、依赖授权和快照兼容性。",
        ),
    }
}

fn uncertain() -> Fault {
    Fault::new(
        "outcome_unknown",
        "请先刷新目标并核对实际绑定和数据，再决定是否重试。",
    )
}

async fn inspect(ctx: &Context<'_>, request: &Value, generation: u64) -> Outcome<Value> {
    distribution::replace_checked(&ctx.app.core, request, Some(generation), || ctx.check())
        .await
        .map_err(safe)
}

#[async_trait]
impl Module for Handoff {
    fn actions(&self) -> &'static [Action] {
        ACTIONS
    }

    async fn query(&self, ctx: &Context<'_>, input: Value) -> Outcome<Value> {
        match ctx.action.id {
            "handoff.list" => {
                empty(&input)?;
                inventory::list(ctx).await
            }
            "handoff.definitions" => definitions::list(ctx, input).await,
            "handoff.pending" => credentials::pending(ctx, input).await,
            _ => {
                let selected: Selection = decode(input)?;
                let request = selected.request(family(ctx)?)?;
                let generation = ctx.app.core.generation().await;
                let summary = inspect(ctx, &request, generation).await?;
                Ok(review::project(&summary))
            }
        }
    }

    async fn preview(&self, ctx: &Context<'_>, input: Value) -> Outcome<Plan> {
        ctx.check()?;
        if matches!(ctx.action.id, "handoff.create" | "handoff.remove") {
            return definitions::preview(ctx, input).await;
        }
        if ctx.action.id == "handoff.reauthorize" {
            return credentials::preview(ctx, input).await;
        }
        let selected: Approval = decode(input)?;
        let family = family(ctx)?;
        let mut request = selected.selection.request(family)?;
        if !review::digest(&selected.reviewed) || selected.reauthorize != (family.id == "accounts")
        {
            return Err(invalid());
        }
        let generation = ctx.app.core.generation().await;
        request["expect"] = json!(selected.reviewed);
        let summary = inspect(ctx, &request, generation).await?;
        if summary["overwrite_required"] != selected.overwrite
            || summary["missing_required_grants"] != json!([])
            || summary["incompatible"] != json!([])
            || summary["schema_compatible"] != true
        {
            return Err(changed());
        }
        request["overwrite"] = json!(selected.overwrite);
        request["reauthorize"] = json!(selected.reauthorize);
        request["apply"] = json!(true);
        ctx.check()?;
        Ok(Plan::new(
            review::project(&summary),
            json!({"request":request,"generation":generation}),
        ))
    }

    async fn apply(&self, ctx: &Context<'_>, input: Value, plan: Plan) -> Outcome<Value> {
        if matches!(ctx.action.id, "handoff.create" | "handoff.remove") {
            return definitions::apply(ctx, input, plan).await;
        }
        if ctx.action.id == "handoff.reauthorize" {
            return credentials::apply(ctx, input, plan).await;
        }
        let generation = plan.guard["generation"].as_u64().ok_or_else(changed)?;
        let request = &plan.guard["request"];
        let family = family(ctx)?;
        if request["group"] != family.id || request["apply"] != true {
            return Err(changed());
        }
        let summary = inspect(ctx, request, generation).await?;
        let mut result = review::project(&summary);
        let latest = ctx.app.core.generation().await;
        let active = inventory::owner(ctx, family, request["app"].as_str(), latest)
            .await
            .map_err(|_| uncertain())?;
        if request["to"] != active {
            return Err(uncertain());
        }
        result["active_owner"] = json!(active);
        result["verified_records"] = summary["records"].clone();
        result["readback_verified"] = json!(true);
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn every_supported_store_requires_a_distinct_unscoped_approval() {
        for family in distribution::FAMILIES {
            let permission = format!("handoff.{}", family.id);
            let group = ACTIONS
                .iter()
                .filter(|a| a.permission == permission)
                .collect::<Vec<_>>();
            assert_eq!(group.len(), 2);
            assert!(group.iter().all(|a| !a.scoped && a.verified()));
            assert_eq!(group.iter().filter(|a| a.query()).count(), 1);
            let mut selected = Selection {
                from: "one".into(),
                to: "two".into(),
                app: None,
            };
            assert_eq!(selected.request(family).is_ok(), family.id != "managed");
            selected.app = Some("codex".into());
            assert_eq!(selected.request(family).is_ok(), family.id == "managed");
        }
        assert!(decode::<Selection>(json!({"from":"a","to":"b","instance":"one"})).is_err());
        assert!(decode::<Selection>(json!({"from":"a","to":"b","group":"accounts"})).is_err());
    }
}
