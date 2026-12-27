//! One supervised Codex child gets a fresh, empty home and one revocable
//! loopback lease. Neither its access key nor the supplier's key is returned.
use super::{
    ACTIONS, Context, Outcome, Plan, Value, authority, changed, decode, denied, instances, invalid,
    json, routing, storage, unavailable,
};
use crate::{management::contract::Scope, proxy::ManagedLease};
use agentdrome_platform::launch::validate_model;
use serde::Deserialize;
use std::{fs::Permissions, os::unix::fs::PermissionsExt, path::Path, sync::Arc};
use tempfile::TempDir;
use tokio::process::Command;
use uuid::Uuid;

const PROVIDER: &str = "agentdrome_proxy";

struct ProxyRun {
    lease: ManagedLease,
    home: TempDir,
    model: String,
}

fn verified(config: &Value, model: &str, endpoint: &str) -> bool {
    let service = &config["model_providers"][PROVIDER];
    config["model"] == model
        && config["model_provider"] == PROVIDER
        && service["base_url"] == endpoint
        && service["env_key"] == "AGENTDROME_PROXY_KEY"
        && service["wire_api"] == "responses"
        && service["request_max_retries"] == 0
        && service["stream_max_retries"] == 0
        && [
            "requires_openai_auth",
            "supports_websockets",
            "supports_standalone_web_search",
        ]
        .iter()
        .all(|key| service[*key].is_null() || service[*key] == false)
        && [
            "auth",
            "aws",
            "credential_file",
            "env_http_headers",
            "experimental_bearer_token",
            "gateway_oauth",
            "http_headers",
            "query_params",
            "model_catalog_url",
            "usage_url",
        ]
        .iter()
        .all(|key| service[*key].is_null())
}

impl instances::Route for ProxyRun {
    fn configure(&self, cmd: &mut Command) -> Outcome<()> {
        self.check()?;
        self.lease.configure(cmd);
        cmd.arg("-c").arg(format!(r#"model="{}""#, self.model));
        Ok(())
    }

    fn home(&self) -> &Path {
        self.home.path()
    }
    fn model(&self) -> &str {
        &self.model
    }
    fn provider(&self) -> &str {
        PROVIDER
    }

    fn check(&self) -> Outcome<()> {
        self.lease.active().then_some(()).ok_or_else(denied)
    }

    fn verify_config(&self, config: &Value) -> Outcome<()> {
        verified(config, &self.model, &self.lease.url())
            .then_some(())
            .ok_or_else(denied)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Start {
    generation: Uuid,
    caller: Option<routing::Caller>,
}

async fn caller(ctx: &Context<'_>, version: u64, start: &Start, route: &Value) -> Outcome<Value> {
    let Some(selection) = &start.caller else {
        // Unmetered operation is a local administrator decision. A delegated
        // launch needs a separate caller rule and cannot drop its budget.
        return if ctx.actor.local_to(ctx.app) {
            Ok(Value::Null)
        } else {
            Err(denied())
        };
    };
    let data = routing::callers(ctx, version).await?;
    let row = super::rows(&data, "callers")?
        .iter()
        .find(|r| {
            r["caller"] == selection.caller
                && r["revision"] == selection.revision
                && r["enabled"] == true
                && r["clock_skew"] == false
                && r["remaining"].as_u64().is_some_and(|n| n > 0)
        })
        .ok_or_else(denied)?;
    let grants = super::rows(row, "providers")?;
    if !super::rows(row, "models")?.contains(&route["model"])
        || !grants
            .iter()
            .any(|g| g["id"] == route["provider_id"] && g["revision"] == route["provider_revision"])
    {
        return Err(denied());
    }
    Ok(routing::rule(row))
}

fn target(ctx: &Context<'_>) -> Outcome<Uuid> {
    if ctx.scope.app != "codex" {
        return Err(invalid());
    }
    let read = ACTIONS
        .iter()
        .find(|a| a.id == "providers.status")
        .ok_or_else(invalid)?;
    let scope = Scope {
        app: "codex".into(),
        instance: "default".into(),
    };
    if authority::authorize(ctx.app, ctx.actor, read, &scope, false)? != ctx.revision {
        return Err(denied());
    }
    Uuid::parse_str(&ctx.scope.instance).map_err(|_| invalid())
}

pub(super) async fn preview(ctx: &Context<'_>, input: Value, version: u64) -> Outcome<Plan> {
    let id = target(ctx)?;
    let args: Start = decode(input)?;
    let instance = instances::proxy_preview(ctx, id).await?;
    let route = routing::ready(ctx, version, args.generation).await?;
    if route["protocol"] != "responses" || route["routing"]["allow_retry"] == true {
        return Err(unavailable());
    }
    validate_model(route["model"].as_str().ok_or_else(changed)?).map_err(|_| invalid())?;
    let budget = caller(ctx, version, &args, &route).await?;
    let review = json!({"process":instance.review,"route":route, "budget":budget,
        "impact":"仅此次只读交互进程使用代理和独立临时目录，模型以所选路由为准。启动不发送消息。单独确认发送后，上游和所列处理器可接收正文，可能产生费用。禁止自动重发。",
        "recovery":"在受管实例中停止此进程，再用普通启动回到原账号。撤销代理后不再接收新请求。"});
    Ok(Plan::new(
        review,
        json!({"instance":instance.guard,"generation":version,"route":route,"budget":budget}),
    ))
}

pub(super) async fn apply(ctx: &Context<'_>, input: Value, plan: Plan) -> Outcome<Value> {
    let id = target(ctx)?;
    let version = plan.guard["generation"].as_u64().ok_or_else(changed)?;
    if preview(ctx, input.clone(), version).await?.guard != plan.guard {
        return Err(changed());
    }
    let args: Start = decode(input)?;
    let route = &plan.guard["route"];
    let console = ctx.app.management.console()?;
    let app = console.app.clone();
    let actor = ctx.actor.clone();
    let scope = ctx.scope.clone();
    let source = ctx.source.map(str::to_owned);
    let action = ctx.action;
    let revision = ctx.revision;
    // Do not capture the service strongly. A disconnected peer, expired
    // login, or new grant generation stops further admission for this process.
    let permission = Arc::new(move || {
        app.upgrade().is_some_and(|host| {
            host.network.session_id(&actor.owner.issuer) == source
                && authority::authorize(&host, &actor, action, &scope, false)
                    .is_ok_and(|r| r == revision)
        })
    });
    ctx.check()?;
    let name = args.caller.as_ref().map(|r| r.caller.clone());
    let lease = console
        .proxy
        .managed(ctx.app, version, route, name, permission)
        .await?;
    if caller(ctx, version, &args, route).await? != plan.guard["budget"] {
        return Err(changed());
    }
    let home = tempfile::Builder::new()
        .prefix("proxy-run-")
        .permissions(Permissions::from_mode(0o700))
        .tempdir_in(ctx.app.core.store().home())
        .map_err(storage)?;
    let model = route["model"].as_str().ok_or_else(changed)?.to_owned();
    let run = Box::new(ProxyRun { lease, home, model });
    ctx.check()?;
    instances::proxy_start(ctx, id, plan.guard["instance"].clone(), run).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reject_mismatched_or_retrying_client_configuration() {
        let url = "http://127.0.0.1:39824/proxy/codex/v1";
        let config = json!({"model_provider":PROVIDER, "model":"fixture",
            "model_providers":{(PROVIDER):{"base_url":url,"env_key":"AGENTDROME_PROXY_KEY",
                "wire_api":"responses","request_max_retries":0,"stream_max_retries":0}}});
        assert!(verified(&config, "fixture", url));
        assert!(!verified(&config, "different", url));
        for (key, value) in [
            ("base_url", json!("https://unreviewed.invalid")),
            ("env_key", json!("OPENAI_API_KEY")),
            ("wire_api", json!("chat")),
            ("request_max_retries", json!(1)),
            ("stream_max_retries", json!(1)),
            ("http_headers", json!({"unexpected":"value"})),
        ] {
            let mut altered = config.clone();
            altered["model_providers"][PROVIDER][key] = value;
            assert!(!verified(&altered, "fixture", url), "{key}");
        }
    }
}
