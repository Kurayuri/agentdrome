//! Optional offline exercise. Only a previously reviewed local installation
//! with this exact interface can run, never a submitted capability or program.
mod report;

use super::*;
use agentdrome_contracts::{PluginInfo, Visibility};

pub(super) const APP: &str = "delegation-demo";
const OPERATIONS: &[(&str, &str, Effect)] = &[
    ("demo.status", "delegation.status", Effect::Read),
    ("demo.audit", "delegation.audit", Effect::Read),
    ("demo.issue", "delegation.issue", Effect::Write),
    ("demo.exercise", "delegation.exercise", Effect::Write),
    ("demo.revoke", "delegation.revoke", Effect::Write),
    ("demo.simulate", "delegation.simulate", Effect::Write),
];

#[rustfmt::skip]
pub(super) fn actions()->Vec<Action>{
    vec![
        action("demo.info","核对演练插件安装状态","demo.read",Risk::Read),
        action("demo.status","查看短期委托演练","demo.read",Risk::SensitiveRead),
        action("demo.audit","查看演练历史","demo.read",Risk::SensitiveRead),
        action("demo.issue","签发模拟委托","demo.manage",Risk::Privileged),
        action("demo.exercise","验证模拟委托","demo.manage",Risk::Privileged),
        action("demo.simulate","模拟提供方变更","demo.manage",Risk::Privileged),
        action("demo.revoke","撤销模拟委托","demo.manage",Risk::Privileged),
    ]
}

fn inspect(info: &PluginInfo) -> Outcome<()> {
    let m = &info.manifest;
    if info.builtin
        || !info.enabled
        || info.status != "ready"
        || !info.grants.is_empty()
        || !info.missing_grants.is_empty()
        || m.id != APP
        || m.protocol != 1
        || m.apps != [APP]
        || m.instances != ["default"]
        || !m.requires.is_empty()
        || !m.permissions.is_empty()
        || m.capabilities.len() != OPERATIONS.len()
        || !OPERATIONS.iter().all(|(_, op, effect)| {
            m.find(op).is_some_and(|c| {
                c.visibility == Visibility::Local
                    && c.version == 1
                    && c.effect == *effect
                    && c.resource == APP
            })
        })
    {
        return Err(denied());
    }
    Ok(())
}

async fn info(ctx: &Context<'_>, generation: u64) -> Outcome<Value> {
    let data = ctx.app.core.web_plugins().await;
    if data["generation"] != generation {
        return Err(changed());
    }
    let installed = rows(&data, "plugins")?.iter().find(|p| {
        p["id"] == APP
            && p["builtin"] == false
            && p["enabled"] == true
            && p["status"] == "ready"
            && p["sha256"].is_string()
    });
    Ok(match installed {
        Some(item) => json!({"available":true,"sha256":item["sha256"],"generation":generation}),
        None => json!({"available":false}),
    })
}

fn sample_scope(value: &Value) -> bool {
    matches!(value.as_str(), Some("demo.profile" | "demo.usage"))
}

struct Request {
    invoke: Invoke,
    digest: String,
    generation: u64,
    effect: Effect,
}

impl Request {
    fn new(action: &str, mut input: Value, generation: u64) -> Outcome<Self> {
        let (_, method, effect) = OPERATIONS
            .iter()
            .find(|(id, _, _)| *id == action)
            .ok_or_else(invalid)?;
        let args = input.as_object_mut().ok_or_else(invalid)?;
        let digest: String = decode(args.remove("sha256").ok_or_else(invalid)?)?;
        if args.remove("generation") != Some(json!(generation))
            || digest.len() != 64
            || !digest
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        {
            return Err(changed());
        }
        let revision = args.get("revision").and_then(Value::as_u64);
        let valid = match action {
            "demo.issue" => {
                args.len() == 3
                    && sample_scope(&input["scope"])
                    && input["ttl_seconds"]
                        .as_u64()
                        .is_some_and(|s| (5..=900).contains(&s))
            }
            "demo.exercise" => args.len() == 2 && sample_scope(&input["scope"]),
            "demo.simulate" => {
                args.len() == 2
                    && matches!(
                        input["event"].as_str(),
                        Some("disconnect" | "reconnect" | "provider_revoke")
                    )
            }
            "demo.revoke" => args.len() == 1,
            _ => args.is_empty(),
        };
        if !valid || *effect == Effect::Write && !revision.is_some_and(|v| v <= (1 << 53) - 2) {
            return Err(invalid());
        }
        let mut invoke = Invoke::new(*method, input).app(APP);
        invoke.expected_plugin = Some(APP.into());
        Ok(Self {
            invoke,
            digest,
            generation,
            effect: effect.clone(),
        })
    }

    async fn execute(&self, ctx: &Context<'_>, approved: Option<&Value>) -> Outcome<Value> {
        ctx.app
            .core
            .reviewed_operation(
                &self.invoke,
                self.generation,
                &self.digest,
                self.effect.clone(),
                approved,
                |plugin| {
                    ctx.check()?;
                    inspect(plugin)
                },
            )
            .await
            .map_err(target::projected)
    }
}

pub(super) async fn query(ctx: &Context<'_>, input: Value, generation: u64) -> Outcome<Value> {
    if ctx.action.id == "demo.info" {
        empty(&input)?;
        return info(ctx, generation).await;
    }
    let op = Request::new(ctx.action.id, input, generation)?;
    let data = op.execute(ctx, None).await?;
    if ctx.action.id == "demo.audit" {
        report::audit(&ctx.app.core.node.id, &data)
    } else {
        report::status(&ctx.app.core.node.id, &data)
    }
}

pub(super) async fn preview(ctx: &Context<'_>, input: Value, generation: u64) -> Outcome<Plan> {
    let op = Request::new(ctx.action.id, input, generation)?;
    let draft = op.execute(ctx, None).await?;
    let current = report::status(&ctx.app.core.node.id, &draft["current"])?;
    if draft["demo"] != true
        || draft["request"]["capability"] != op.invoke.capability
        || draft["request"]["input"] != op.invoke.input
        || current["revision"] != op.invoke.input["revision"]
        || draft["next_revision"] != current["revision"].as_u64().ok_or_else(changed)? + 1
    {
        return Err(changed());
    }
    let review = json!({"sha256":op.digest,"plugin":APP,"before":current,"input":op.invoke.input,
        "next_revision":draft["next_revision"],"decision":report::decision(&draft["decision"])?,
        "impact":"只更改目标上的合成演练状态和演练历史。不会改变实际账号、配对、授权或连接。",
        "recovery":"可再次核对演练状态并撤销模拟授权。离线撤销需在模拟重连后重新确认。"});
    Ok(Plan::new(review, draft))
}

pub(super) async fn apply(
    ctx: &Context<'_>,
    input: Value,
    generation: u64,
    plan: Plan,
) -> Outcome<Value> {
    let op = Request::new(ctx.action.id, input, generation)?;
    let result = op.execute(ctx, Some(&plan.guard)).await?;
    if result["revision"] != plan.guard["next_revision"]
        || result["decision"] != plan.guard["decision"]
    {
        return Err(uncertain());
    }
    report::status(&ctx.app.core.node.id, &result).map_err(|_| uncertain())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exercise_pins_the_default_instance_and_rejects_other_scopes_or_input() {
        let args = json!({"generation":8,"sha256":"a".repeat(64),"scope":"demo.profile","revision":1,"ttl_seconds":900});
        let req = Request::new("demo.issue", args.clone(), 8).unwrap();
        assert_eq!(req.invoke.app, APP);
        assert_eq!(req.invoke.instance, "default");
        assert_eq!(req.invoke.expected_plugin.as_deref(), Some(APP));
        assert!(Request::new("demo.issue", args.clone(), 9).is_err());
        for (key, value) in [
            ("scope", json!("providers.read")),
            ("ttl_seconds", json!(901)),
            ("plugin", json!("other")),
            ("command", json!("not accepted")),
        ] {
            let mut bad = args.clone();
            bad[key] = value;
            assert!(Request::new("demo.issue", bad, 8).is_err());
        }
    }
}
