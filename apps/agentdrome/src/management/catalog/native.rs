//! Fixed default daemon, SSH Hub and desktop targets. Adapters own all
//! process identity checks, launch arguments and release source selection.
use super::*;

#[rustfmt::skip]
pub(super) fn actions() -> Vec<Action> {
    vec![
        Action::new("native.status", "核实原生进程", "native.read", Risk::SensitiveRead).scoped(),
        action("native.diagnostics", "核对原生共享配置", "native.inspect", Risk::SensitiveRead),
        action("native.hub_verify", "核实 SSH Hub 安装", "native.inspect", Risk::SensitiveRead),
        Action::new("native.start", "启动原生进程", "native.control", Risk::Privileged).scoped(),
        Action::new("native.stop", "停止原生进程", "native.control", Risk::Privileged).scoped(),
        Action::new("native.restart", "重启原生进程", "native.control", Risk::Privileged).scoped(),
        action("native.align", "对齐一个共享开关", "native.align", Risk::Privileged),
        action("native.hub_check", "联网检查 SSH Hub 稳定版", "native.network", Risk::Privileged),
        action("native.hub_install", "联网安装 SSH Hub 稳定版", "native.install", Risk::Privileged),
        action("native.hub_rollback", "回退 SSH Hub 版本", "native.install", Risk::Privileged),
    ]
}

fn owner(scope: &Scope) -> Outcome<&'static str> {
    agentdrome_native_spec::lookup(&scope.app)
        .map(|app| app.owner)
        .ok_or_else(invalid)
}

// A CLI can return arbitrary strings in its version field. Only return
// semantic numeric versions to a remote console, never the raw response.
fn version(data: &Value) -> Value {
    let Some(value) = data.as_str() else {
        return Value::Null;
    };
    let value = value.strip_prefix('v').unwrap_or(value);
    let numeric = value.strip_suffix("-prerelease").unwrap_or(value);
    if numeric.split('.').count() == 3
        && numeric.split('.').all(|part| {
            !part.is_empty() && part.len() <= 10 && part.bytes().all(|byte| byte.is_ascii_digit())
        })
    {
        json!(value)
    } else {
        Value::Null
    }
}

fn state(scope: &Scope, result: &Value) -> Outcome<Value> {
    let target = match (scope.app.as_str(), scope.instance.as_str()) {
        ("codex" | "agy", "desktop") => "desktop",
        ("codex", "default") => "daemon",
        ("agy", "default") => "hub",
        _ => return Err(invalid()),
    };
    if result["app"] != scope.app
        || result["instance"] != scope.instance
        || result["target"] != target
        || !matches!(
            result["status"].as_str(),
            Some("running" | "stopped" | "unavailable" | "unhealthy" | "unknown")
        )
        || result["status"] == "running"
            && (result["pid"].as_u64().is_none_or(|p| p == 0) || !result["start_ticks"].is_u64())
    {
        return Err(changed());
    }
    let mut data = fields(
        result,
        &["app", "instance", "target", "status", "pid", "start_ticks"],
    );
    data["version"] = version(&result["version"]);
    Ok(data)
}

pub(super) async fn query(ctx: &Context<'_>, input: Value, generation: u64) -> Outcome<Value> {
    empty(&input)?;
    let scope = ctx.scope;
    let op = match ctx.action.id {
        "native.status" => "runtime.status",
        "native.diagnostics" if scope.instance == "default" => "runtime.diagnostics",
        "native.hub_verify" if scope.app == "agy" && scope.instance == "default" => "hub.verify",
        _ => return Err(invalid()),
    };
    let result = read(ctx, owner(scope)?, op, input, generation).await?;
    if op == "runtime.status" {
        return state(scope, &result);
    }
    if result["app"] != scope.app || result["instance"] != "default" || result["network"] != false {
        return Err(changed());
    }
    if op == "hub.verify" {
        return Ok(fields(
            &result,
            &[
                "app",
                "instance",
                "selected",
                "previous",
                "candidate",
                "status",
                "pinned",
                "rollback_available",
                "integrity",
                "network",
                "vendor_signature",
                "restarts",
                "running",
            ],
        ));
    }
    if result["inference"] != false {
        return Err(changed());
    }
    Ok(fields(
        &result,
        &[
            "app",
            "instance",
            "status",
            "warnings",
            "scope",
            "features",
            "daemon_version",
            "config_revision",
            "runtime_revision",
            "runtime",
            "storage",
            "inference",
            "network",
        ],
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Align {
    name: String,
    config_revision: String,
    runtime_revision: String,
}

fn change(ctx: &Context<'_>, data: Value, generation: u64) -> Outcome<Write<'static>> {
    let scope = ctx.scope;
    let default = scope.instance == "default";
    let hub = default && scope.app == "agy";
    let op = match ctx.action.id {
        "native.start" => "runtime.start",
        "native.stop" => "runtime.stop",
        "native.restart" => "runtime.restart",
        "native.align" if default && scope.app == "codex" => "runtime.align",
        "native.hub_check" if hub => "hub.check",
        "native.hub_install" if hub => "hub.install",
        "native.hub_rollback" if hub => "hub.rollback",
        _ => return Err(invalid()),
    };
    if op == "hub.install" {
        let check = actions()
            .into_iter()
            .find(|r| r.id == "native.hub_check")
            .ok_or_else(invalid)?;
        if crate::management::authority::authorize(ctx.app, ctx.actor, &check, scope, true)?
            != ctx.revision
        {
            return Err(denied());
        }
    }
    if op == "runtime.align" {
        let flag: Align = decode(data.clone())?;
        if !matches!(
            flag.name.as_str(),
            "api_key_model_discovery"
                | "auth_elicitation"
                | "code_mode_host"
                | "mcp_oauth_refresh_coordination"
        ) || [&flag.config_revision, &flag.runtime_revision]
            .into_iter()
            .any(|value| !digest(value))
        {
            return Err(invalid());
        }
    } else {
        empty(&data)?;
    }
    let change = Write::new(ctx, owner(scope)?, op, data, generation);
    Ok(if op == "hub.check" {
        change.refresh()
    } else {
        change
    })
}

fn digest(value: &str) -> bool {
    value.len() == 64
        && value
            .bytes()
            .all(|ch| ch.is_ascii_hexdigit() && !ch.is_ascii_uppercase())
}

fn process(id: &str) -> bool {
    matches!(id, "native.start" | "native.restart" | "native.stop")
}

pub(super) async fn preview(ctx: &Context<'_>, input: Value, generation: u64) -> Outcome<Plan> {
    let draft = change(ctx, input, generation)?.preview(ctx).await?;
    let review = if process(ctx.action.id) {
        let current = state(ctx.scope, &draft)?;
        json!({"before":current,"action":draft["action"],"launch":draft["launch"],
            "interrupts_tasks":draft["interrupts_tasks"],
            "impact":"目标是该用户的原生客户端，可能由其他窗口和任务共享。启动使用客户端现有登录，停止或重启会中断任务。"})
    } else {
        if draft["app"] != ctx.scope.app || draft["instance"] != ctx.scope.instance {
            return Err(changed());
        }
        draft.clone()
    };
    Ok(Plan::new(
        review,
        json!({"generation":generation,"draft":draft}),
    ))
}

pub(super) async fn apply(
    ctx: &Context<'_>,
    input: Value,
    generation: u64,
    plan: Plan,
) -> Outcome<Value> {
    if plan.guard["generation"] != generation {
        return Err(changed());
    }
    let draft = &plan.guard["draft"];
    let saved = change(ctx, input, generation)?.apply(ctx, draft).await?;
    if process(ctx.action.id) {
        let expected = if ctx.action.id == "native.stop" {
            "stopped"
        } else {
            "running"
        };
        let actual = state(ctx.scope, &saved).map_err(|_| uncertain())?;
        if actual["status"] != expected
            || ctx.action.id == "native.restart"
                && actual["pid"] == draft["pid"]
                && actual["start_ticks"] == draft["start_ticks"]
        {
            return Err(uncertain());
        }
        return Ok(actual);
    }
    if saved["status"] != "ok"
        || saved["app"] != ctx.scope.app
        || saved["instance"] != "default"
        || saved["restarts"] != false
    {
        return Err(uncertain());
    }
    if ctx.action.id == "native.align" {
        if saved["verified"] != true
            || saved["pid"] != draft["pid"]
            || saved["start_ticks"] != draft["start_ticks"]
            || saved["after"] != draft["requested"]
            || saved["config_unchanged"] != true
        {
            return Err(uncertain());
        }
        return Ok(fields(&saved, &["pid", "name", "after", "verified"]));
    }
    let verified = read(ctx, owner(ctx.scope)?, "hub.verify", json!({}), generation)
        .await
        .map_err(|_| uncertain())?;
    let key = if ctx.action.id == "native.hub_check" {
        "candidate"
    } else {
        "selected"
    };
    if saved[key].is_null()
        || saved[key] != verified[key]
        || key == "selected" && verified["integrity"] != "verified"
    {
        return Err(uncertain());
    }
    Ok(fields(&verified, &[key, "integrity", "rollback_available"]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn process_evidence_matches_the_exact_target_and_strips_cli_text() {
        let scope = Scope {
            app: "codex".into(),
            instance: "default".into(),
        };
        let data = json!({"app":"codex","instance":"default","target":"daemon","status":"running",
            "pid":55,"start_ticks":800,"version":"private-version","raw":"private-log"});
        let output = state(&scope, &data).unwrap();
        assert!(!output.to_string().contains("private"));
        assert_eq!(version(&json!("v0.177.4")), "0.177.4");
        for key in ["pid", "start_ticks", "app", "target", "instance"] {
            let mut bad = data.clone();
            bad[key] = Value::Null;
            assert!(state(&scope, &bad).is_err());
        }
    }
}
