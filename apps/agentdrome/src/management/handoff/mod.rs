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

// The managed store owns all v1 definitions for one application. These are
// unrelated to running instances. Other stores span the entire installation.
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
            Action::new("handoff.inspect.managed", "核对 v1 启动定义库快照", "handoff.managed", Risk::SensitiveRead).application(),
            Action::new("handoff.managed", "交接 v1 启动定义库", "handoff.managed", Risk::Privileged).application(),
            Action::new("handoff.definitions", "查看 v1 启动定义", "handoff.definitions.read", Risk::SensitiveRead).application(),
            Action::new("handoff.create", "保存 v1 启动定义", "handoff.definitions.write", Risk::Privileged).application(),
            Action::new("handoff.remove", "移除 v1 启动定义", "handoff.definitions.write", Risk::Privileged).application(),
            Action::new("handoff.pending", "查看待重新授权的账号", "handoff.pending", Risk::SensitiveRead).application(),
            Action::new("handoff.reauthorize", "重新授权已交接账号", "handoff.reauthorize", Risk::Privileged).application(),
        ]
    };
}

static ACTIONS: &[Action] = actions![
    ("accounts", "账号库"),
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
    fn request(&self, family: &Family, scope: &Scope) -> Outcome<Value> {
        if !valid_id(&self.from)
            || !valid_id(&self.to)
            || self.from == self.to
            || !valid_scope(family, scope, self.app.as_deref())
        {
            return Err(invalid());
        }
        Ok(json!({"group":family.id,"from":self.from,"to":self.to,"app":self.app}))
    }
}

fn valid_scope(family: &Family, scope: &Scope, app: Option<&str>) -> bool {
    if family.id == "managed" {
        matches!(app, Some("codex" | "agy"))
            && app == Some(scope.app.as_str())
            && scope.instance == "default"
    } else {
        app.is_none() && scope == &Scope::default()
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Endpoints {
    from: String,
    to: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Approval {
    selection: Endpoints,
    app: Option<String>,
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
                let request = selected.request(family(ctx)?, ctx.scope)?;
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
        let mut request = Selection {
            from: selected.selection.from,
            to: selected.selection.to,
            app: selected.app,
        }
        .request(family, ctx.scope)?;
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
        if request["group"] != family.id
            || request["apply"] != true
            || !valid_scope(family, ctx.scope, request["app"].as_str())
        {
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
    use crate::management::authority::Delegation;

    #[test]
    fn only_managed_definitions_use_an_application_wide_store() {
        let codex = Scope {
            app: "codex".into(),
            instance: "default".into(),
        };
        for family in distribution::FAMILIES {
            let permission = format!("handoff.{}", family.id);
            let group = ACTIONS
                .iter()
                .filter(|a| a.permission == permission)
                .collect::<Vec<_>>();
            assert_eq!(group.len(), 2);
            assert!(
                group
                    .iter()
                    .all(|a| !a.scoped && a.verified() && a.app_scoped == (family.id == "managed"))
            );
            assert_eq!(group.iter().filter(|a| a.query()).count(), 1);
            let mut selected = Selection {
                from: "one".into(),
                to: "two".into(),
                app: None,
            };
            assert_eq!(
                selected.request(family, &Scope::default()).is_ok(),
                family.id != "managed"
            );
            assert!(selected.request(family, &codex).is_err());
            selected.app = Some("codex".into());
            assert_eq!(
                selected.request(family, &codex).is_ok(),
                family.id == "managed"
            );
            assert!(selected.request(family, &Scope::default()).is_err());
            selected.app = Some("agy".into());
            assert!(selected.request(family, &codex).is_err());
        }
        assert!(decode::<Selection>(json!({"from":"a","to":"b","instance":"one"})).is_err());
        assert!(decode::<Selection>(json!({"from":"a","to":"b","group":"accounts"})).is_err());
        assert!(
            decode::<Approval>(json!({"selection":{"from":"a","to":"b","app":"agy"},
            "app":"codex","overwrite":false,"reauthorize":false,"reviewed":"stamp"}))
            .is_err()
        );
    }

    #[test]
    fn instance_grants_do_not_authorize_app_wide_handoffs_or_credential_changes() {
        let target = Scope {
            app: "codex".into(),
            instance: "default".into(),
        };
        for action in ACTIONS {
            let can = |suffix: &str| {
                Delegation {
                    scopes: [format!("{}{suffix}", action.permission)].into(),
                    ..Default::default()
                }
                .permits(action, &target)
            };
            assert!(!can(":codex:default"));
            assert!(!can(":agy"));
            assert_eq!(
                can(":codex"),
                matches!(
                    action.permission,
                    "handoff.definitions.read"
                        | "handoff.definitions.write"
                        | "handoff.managed"
                        | "handoff.pending"
                        | "handoff.reauthorize"
                )
            );
        }
    }
}
