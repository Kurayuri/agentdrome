//! Workspace recipes, shared definitions and changes to a client's user
//! configuration have separate approvals. No project operation starts a
//! client, accepts a host path or applies several configuration changes.
mod routes;
mod space;

use super::*;
use routes::{ROUTES, Route};
use space::Spaces;

pub(super) fn actions() -> Vec<Action> {
    let mut actions = ROUTES.iter().map(Route::definition).collect::<Vec<_>>();
    actions.push(action(
        "projects.providers",
        "可引用的供应商",
        "providers.read",
        Risk::SensitiveRead,
    ));
    actions
}

struct Request {
    route: &'static Route,
    spaces: Spaces,
    input: Value,
}

impl Request {
    fn resolve(ctx: &Context<'_>, input: Value) -> Outcome<Self> {
        let route = routes::resolve(ctx)?;
        routes::authorize(ctx, route, &input)?;
        let spaces = if route.plugin == "projects" {
            Spaces::load(ctx)?
        } else {
            Spaces::default()
        };
        let input = spaces.input(input)?;
        Ok(Self {
            route,
            spaces,
            input,
        })
    }

    fn write(&self, ctx: &Context<'_>, generation: u64) -> Write<'static> {
        Write::new(
            ctx,
            self.route.plugin,
            self.route.method,
            self.input.clone(),
            generation,
        )
    }

    fn project(&self, mut data: Value) -> Outcome<Value> {
        if self.route.plugin == "projects" {
            return self.spaces.describe(data);
        }
        if let Some(pending) = data.get_mut("pending") {
            *pending = fields(pending, &["app", "id", "before_sha256", "after_sha256"]);
        }
        Ok(data)
    }

    async fn dependencies(&self, ctx: &Context<'_>, generation: u64) -> Outcome<()> {
        // Project writes call another adapter internally. Pin those child
        // implementations before even constructing the top-level preview.
        if !matches!(
            self.route.method,
            "projects.apply"
                | "projects.rollback"
                | "projects.review"
                | "projects.plan"
                | "projects.export"
                | "projects.import"
        ) {
            return Ok(());
        }
        for (plugin, op, effect) in [
            ("mcp", "mcp.list", Effect::Read),
            ("mcp", "mcp.plan", Effect::Read),
            ("mcp", "mcp.sync", Effect::Write),
            ("mcp", "mcp.rollback", Effect::Write),
            ("resources", "resources.list", Effect::Read),
            ("resources", "resources.plan", Effect::Read),
            ("resources", "resources.set", Effect::Write),
            ("resources", "resources.rollback", Effect::Write),
        ] {
            let req = Invoke::new(op, json!({})).app(&ctx.scope.app);
            let (owner, builtin) = ctx
                .app
                .core
                .managed_resolution(&req, generation, effect)
                .await
                .map_err(|_| unavailable())?;
            if !builtin || owner != plugin {
                return Err(unavailable());
            }
        }
        Ok(())
    }
}

pub(super) async fn query(ctx: &Context<'_>, input: Value, generation: u64) -> Outcome<Value> {
    if ctx.action.id == "projects.providers" {
        empty(&input)?;
        let data = read(ctx, "providers", "provider.list", input, generation).await?;
        let providers = rows(&data, "providers")?
            .iter()
            .filter(|item| item["app"] == ctx.scope.app)
            .map(|item| fields(item, &["id", "app", "name", "revision", "protocol"]))
            .collect::<Vec<_>>();
        return Ok(json!({"providers":providers}));
    }
    let req = Request::resolve(ctx, input)?;
    req.dependencies(ctx, generation).await?;
    let data = read(
        ctx,
        req.route.plugin,
        req.route.method,
        req.input.clone(),
        generation,
    )
    .await?;
    req.project(data)
}

fn impact(route: &Route) -> &'static str {
    match route.permission {
        "projects.shared" => "将更改本机多个应用共用的目录。客户端中的副本保持原样。",
        "projects.apply" if route.method == "projects.review" => {
            "只核销未确认的发布记录，保留已存在的文件。"
        }
        "projects.apply" if route.plugin == "mcp" => {
            "会影响本机默认客户端的其他工作区。客户端可能自动启动服务或连接服务器。解除托管会保留已有配置。"
        }
        "projects.apply" => {
            "更改用户级配置，可能影响本机其他工作区。保留文件并解除托管会丢弃该项回退记录。"
        }
        _ => "只保存组合引用。更改客户端配置需要逐项核实与确认。",
    }
}

pub(super) async fn preview(ctx: &Context<'_>, input: Value, generation: u64) -> Outcome<Plan> {
    let req = Request::resolve(ctx, input)?;
    req.dependencies(ctx, generation).await?;
    let draft = req.write(ctx, generation).preview(ctx).await?;
    if draft["safe"] == false || draft["app"].is_string() && draft["app"] != ctx.scope.app {
        return Err(changed());
    }
    let mut review = req.project(draft.clone())?;
    review["impact"] = json!(impact(req.route));
    Ok(Plan::new(
        review,
        json!({"generation":generation,"draft":draft}),
    ))
}

fn acknowledged(method: &str, result: &Value, draft: &Value) -> bool {
    match method {
        "projects.save" | "projects.remove" | "projects.import" => {
            result["status"] == "saved"
                && result["native_changes"] == false
                && result["revision"] == draft["after"]["revision"].as_u64().unwrap_or(0)
        }
        "projects.apply" => result["status"] == "applied" && result["item"] == draft["item"],
        "projects.rollback" => {
            result["status"] == "rolled_back" && result["receipt"] == draft["record"]["receipt"]
        }
        "projects.review" => {
            result["status"] == draft["result"] && result["receipt"] == draft["record"]["receipt"]
        }
        _ if method.starts_with("mcp.") => {
            result["id"] == draft["id"] && result["verified"] == true
        }
        _ => result["id"] == draft["id"] && result["status"] == "applied",
    }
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
    let req = Request::resolve(ctx, input)?;
    req.dependencies(ctx, generation).await?;
    let draft = &plan.guard["draft"];
    req.project(draft.clone())?;
    let saved = req.write(ctx, generation).apply(ctx, draft).await?;
    if !acknowledged(req.route.method, &saved, draft) {
        return Err(uncertain());
    }
    // Never persist a native diff, source text or a path in a receipt.
    Ok(fields(
        &saved,
        &[
            "id",
            "app",
            "revision",
            "changed",
            "verified",
            "status",
            "receipt",
            "native_changes",
        ],
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn project_routes_have_fixed_owners_and_no_caller_selected_paths() {
        let mut ids = std::collections::BTreeSet::new();
        for route in ROUTES {
            assert!(ids.insert(route.id));
            assert!(route.method.starts_with(&format!("{}.", route.plugin)));
            assert!(route.keys.iter().all(|k| !matches!(
                *k,
                "path" | "file" | "app" | "instance" | "plugin" | "method" | "args"
            )));
            if route.permission == "projects.edit" {
                assert!(matches!(
                    route.method,
                    "projects.save" | "projects.remove" | "projects.import"
                ));
            }
        }
    }
}
