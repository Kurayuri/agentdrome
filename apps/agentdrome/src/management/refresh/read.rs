//! Read the installed bindings and the target's local ledger. Catalog discovery
//! is deliberately a different request as it may start a local client to
//! inspect its login. No reader invokes usage.collect or a quota measurement.
use super::*;
use agentdrome_contracts::Role;
use agentdrome_metrics::text;
use uuid::Uuid;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Source {
    app: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Catalog {
    app: String,
    generation: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Filters {
    app: String,
    source: Option<String>,
    target_id: Option<String>,
    account_ref: Option<String>,
    provider: Option<String>,
    status: Option<String>,
    #[serde(default)]
    history: bool,
    #[serde(default)]
    offset: usize,
}

impl Filters {
    fn request(&self, node: &str, other_sources: bool) -> Outcome<Invoke> {
        let source = self.source.as_deref().unwrap_or(node);
        if source != node && (!other_sources || Uuid::parse_str(source).is_err()) {
            return Err(denied());
        }
        if self.offset > 1_000_000 {
            return Err(invalid());
        }
        let mut input = json!({"app":self.app,"node":source,"limit":10,"offset":self.offset});
        for (key, value) in [
            ("target_id", &self.target_id),
            ("account_ref", &self.account_ref),
            ("provider", &self.provider),
            ("status", &self.status),
        ] {
            if let Some(value) = value {
                text(value).map_err(|_| invalid())?;
                input[key] = json!(value);
            }
        }
        let name = if self.history {
            "telemetry.quota"
        } else {
            "telemetry.quota_status"
        };
        Ok(Invoke::new(name, input))
    }
}

pub(super) async fn resolve(
    ctx: &Context<'_>,
    generation: u64,
    capability: &str,
    effect: Effect,
) -> Option<Value> {
    let req = Invoke::new(capability, json!({})).app(&ctx.scope.app);
    let (id, builtin) = ctx
        .app
        .core
        .managed_resolution(&req, generation, effect)
        .await
        .ok()?;
    Some(json!({"id":id,"builtin":builtin}))
}

pub(super) async fn bundled(
    ctx: &Context<'_>,
    generation: u64,
    capability: &str,
    effect: Effect,
    plugin: &str,
) -> bool {
    resolve(ctx, generation, capability, effect)
        .await
        .is_some_and(|p| p["builtin"] == true && p["id"] == plugin)
}

async fn sources(ctx: &Context<'_>, generation: u64) -> Outcome<Value> {
    let app = &ctx.scope.app;
    let usage = resolve(ctx, generation, "usage.collect", Effect::Read).await;
    let native = resolve(ctx, generation, "quota.collect", Effect::Refresh).await;
    let ledger = bundled(
        ctx,
        generation,
        "telemetry.ingest",
        Effect::Write,
        "telemetry",
    )
    .await;
    let sync = ledger && bundled(ctx, generation, "telemetry.sync", Effect::Refresh, "sync").await;
    let targets = bundled(ctx, generation, "quota.targets", Effect::Read, "quota").await;
    let query = targets && bundled(ctx, generation, "quota.query", Effect::Refresh, "quota").await;
    let record = query
        && ledger
        && bundled(
            ctx,
            generation,
            "telemetry.quota_refresh",
            Effect::Refresh,
            "sync",
        )
        .await;
    let req = Invoke::new("telemetry.health", json!({})).app(app);
    let health = ctx
        .app
        .core
        .builtin_query(&req, "sync", generation)
        .await
        .ok()
        .filter(|v| v["app"] == *app)
        .map(|v| report::health(&v));
    Ok(
        json!({"node":ctx.app.core.node.id,"app":app,"generation":generation,
        "usage":usage,"native":native,"sync":sync,"targets":targets,
        "query":query,"record":record,"health":health}),
    )
}

pub(super) async fn targets(ctx: &Context<'_>, generation: u64) -> Outcome<Vec<Value>> {
    let req = Invoke::new("quota.targets", json!({})).app(&ctx.scope.app);
    let directory = ctx
        .app
        .core
        .builtin_query(&req, "quota", generation)
        .await
        .map_err(|_| unavailable())?;
    report::directory(&directory, &ctx.app.core.node.id, &ctx.scope.app)
}

pub(super) async fn query(ctx: &Context<'_>, generation: u64, input: Value) -> Outcome<Value> {
    match ctx.action.id {
        "refresh.sources" => {
            let source: Source = decode(input)?;
            check_scope(ctx, &source.app)?;
            sources(ctx, generation).await
        }
        "refresh.targets" => {
            let catalog: Catalog = decode(input)?;
            check_scope(ctx, &catalog.app)?;
            if catalog.generation != generation {
                return Err(changed());
            }
            let rows = targets(ctx, generation).await?;
            Ok(json!({"node":ctx.app.core.node.id,"app":catalog.app,
                "generation":generation,"targets":rows}))
        }
        "refresh.status" => {
            let filters: Filters = decode(input)?;
            check_scope(ctx, &filters.app)?;
            let core = &ctx.app.core;
            let req = filters.request(
                &core.node.id,
                core.node.role == Role::Hub && ctx.actor.local_to(ctx.app),
            )?;
            let result = core
                .builtin_query(&req, "telemetry", generation)
                .await
                .map_err(|_| unavailable())?;
            report::page(&result, &req.input, filters.history)
        }
        _ => Err(invalid()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn source_and_application_remain_distinct_and_no_caller_controls_rpc() {
        let filters: Filters =
            decode(json!({"app":"agy","source":Uuid::new_v4(),"history":true})).unwrap();
        assert!(filters.request("home", false).is_err());
        let request = filters.request("home", true).unwrap();
        assert_eq!(request.capability, "telemetry.quota");
        assert!(request.node.is_empty() && request.app.is_empty());
        assert_eq!(request.input["node"], filters.source.unwrap());
        assert_eq!(request.input["app"], "agy");
        assert!(decode::<Filters>(json!({"app":"agy","node":"other"})).is_err());
        assert!(decode::<Source>(json!({"app":"agy","instance":"other"})).is_err());
    }
}
