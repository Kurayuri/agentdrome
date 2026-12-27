//! Only an administrator on the issuing hub can create a hub-owned route
//! or grant it to a paired device. The key never enters an offer.
use super::*;

pub(super) fn actions() -> Vec<Action> {
    vec![
        action(
            "assignments.topology",
            "中心账号与授权拓扑",
            "assignments.read",
            Risk::SensitiveRead,
        )
        .local(),
        action(
            "assignments.history",
            "节点授权记录",
            "assignments.read",
            Risk::SensitiveRead,
        )
        .local(),
        action(
            "assignments.credential",
            "登记中心托管 API 账号",
            "assignments.manage",
            Risk::Privileged,
        )
        .local(),
        action(
            "assignments.provider",
            "登记中心供应商",
            "assignments.manage",
            Risk::Privileged,
        )
        .local(),
        action(
            "assignments.grant",
            "授予节点使用权",
            "assignments.manage",
            Risk::Privileged,
        )
        .local(),
        action(
            "assignments.revoke",
            "撤销节点使用权",
            "assignments.manage",
            Risk::Privileged,
        )
        .local(),
    ]
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct History {
    account_id: Uuid,
    node: Option<Uuid>,
    before: Option<u64>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Credential {
    name: String,
    api_key: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Provider {
    account_id: Uuid,
    account_revision: u64,
    name: String,
    model: String,
    base_url: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Batch {
    ids: Vec<Uuid>,
    nodes: Vec<Uuid>,
    expires_at: Option<i64>,
}

fn devices(ctx: &Context<'_>) -> Vec<agentdrome_contracts::Node> {
    ctx.app
        .network
        .nodes()
        .into_iter()
        .filter(|node| node.role == Role::Node)
        .collect()
}

pub(super) async fn query(ctx: &Context<'_>, input: Value, generation: u64) -> Outcome<Value> {
    match ctx.action.id {
        "assignments.topology" => {
            empty(&input)?;
            let report = read(ctx, "accounts", "account.topology", json!({}), generation).await?;
            let mut result = fields(
                &report,
                &[
                    "accounts",
                    "at",
                    "expired",
                    "expiring",
                    "providers_available",
                ],
            );
            result["devices"] = json!(devices(ctx));
            Ok(result)
        }
        "assignments.history" => {
            let form: History = decode(input)?;
            if accounts::get(ctx, form.account_id, generation).await?["custody"] != "hub" {
                return Err(denied());
            }
            let mut args = json!({"account_id":form.account_id,"limit":25});
            if let Some(node) = form.node {
                args["node"] = json!(node);
            }
            if let Some(before) = form.before {
                args["before"] = json!(before);
            }
            let report = read(ctx, "accounts", "assignment.history", args, generation).await?;
            Ok(fields(&report, &["entries", "has_more"]))
        }
        _ => Err(invalid()),
    }
}

async fn request(ctx: &Context<'_>, input: Value, generation: u64) -> Outcome<Write<'static>> {
    let app = &ctx.scope.app;
    let (plugin, op, args) = match ctx.action.id {
        "assignments.credential" => {
            let Credential { name, api_key } = decode(input)?;
            if api_key.is_empty()
                || api_key.len() > 8192
                || !api_key.bytes().all(|c| c.is_ascii_graphic())
                || name.contains(&api_key)
            {
                return Err(invalid());
            }
            (
                "accounts",
                "account.save",
                json!({"app":app,"name":name,"api_key":api_key,"kind":"api_key","custody":"hub","nodes":[]}),
            )
        }
        "assignments.provider" => {
            let Provider {
                account_id,
                account_revision,
                name,
                model,
                base_url,
            } = decode(input)?;
            let account = accounts::get(ctx, account_id, generation).await?;
            if account["custody"] != "hub"
                || account["kind"] != "api_key"
                || account["status"] != "ready"
                || account["revision"] != account_revision
            {
                return Err(changed());
            }
            let protocol = if app == "codex" {
                "responses"
            } else {
                "gemini"
            };
            agentdrome_platform::launch::validate_model(&model).map_err(|_| invalid())?;
            let base_url = providers::address(app, protocol, &base_url)?;
            (
                "providers",
                "provider.save",
                json!({"app":app,"name":name,"protocol":protocol,"account_id":account_id,"base_url":base_url,"model":model}),
            )
        }
        "assignments.grant" | "assignments.revoke" => {
            let Batch {
                ids,
                nodes,
                expires_at,
            } = decode(input)?;
            let grant = ctx.action.id == "assignments.grant";
            if grant {
                let peers = devices(ctx);
                if nodes
                    .iter()
                    .any(|id| !peers.iter().any(|peer| peer.id == id.to_string()))
                {
                    return Err(denied());
                }
            } else if expires_at.is_some() {
                return Err(invalid());
            }
            let mut args =
                json!({"action":if grant{"grant"}else{"revoke"},"ids":ids,"nodes":nodes});
            if let Some(at) = expires_at {
                args["expires_at"] = json!(at);
            }
            ("accounts", "account.assign", args)
        }
        _ => return Err(invalid()),
    };
    Ok(Write::new(ctx, plugin, op, args, generation))
}

pub(super) async fn preview(ctx: &Context<'_>, input: Value, generation: u64) -> Outcome<Plan> {
    let draft = request(ctx, input, generation).await?.preview(ctx).await?;
    let review = match ctx.action.id {
        "assignments.credential" => {
            if draft["custody"] != "hub"
                || draft["replace_secret"] != true
                || !rows(&draft, "nodes")?.is_empty()
            {
                return Err(changed());
            }
            json!({"name":draft["name"],"app":ctx.scope.app,"impact":"密钥仅由中心保管。登记不会自动授予节点使用权。"})
        }
        "assignments.provider" => {
            let next = &draft["next"];
            if next["custody"] != "hub" || next["assigned"] != false || !draft["previous"].is_null()
            {
                return Err(changed());
            }
            let acct = accounts::get(ctx, decode(next["account_id"].clone())?, generation).await?;
            json!({"after":fields(next,&["name","app","account_id","protocol","base_url","model"]),
                "account_revision":draft["account_revision"],"nodes":acct["nodes"],
                "impact":"登记中心路由，已获此账号授权的节点也可以使用新增供应商。"})
        }
        _ => fields(&draft, &["action", "changes", "changed", "message"]),
    };
    Ok(Plan::new(review, draft))
}

pub(super) async fn apply(
    ctx: &Context<'_>,
    input: Value,
    generation: u64,
    plan: Plan,
) -> Outcome<Value> {
    let saved = request(ctx, input, generation)
        .await?
        .apply(ctx, &plan.guard)
        .await?;
    match ctx.action.id {
        "assignments.credential" => {
            let id = decode(saved["id"].clone()).map_err(|_| uncertain())?;
            let row = accounts::get(ctx, id, generation)
                .await
                .map_err(|_| uncertain())?;
            if row != saved
                || row["custody"] != "hub"
                || row["name"] != plan.guard["name"]
                || row["nodes"] != json!([])
            {
                return Err(uncertain());
            }
            Ok(json!({"id":id,"revision":row["revision"]}))
        }
        "assignments.provider" => {
            let current = read(
                ctx,
                "providers",
                "provider.get",
                json!({"id":saved["id"]}),
                generation,
            )
            .await
            .map_err(|_| uncertain())?;
            if current != saved
                || saved["custody"] != "hub"
                || saved["account_id"] != plan.guard["next"]["account_id"]
            {
                return Err(uncertain());
            }
            Ok(fields(&saved, &["id", "revision", "account_id"]))
        }
        _ => {
            // The builtin re-reads each modified row inside its transaction.
            if saved != plan.guard {
                return Err(uncertain());
            }
            Ok(fields(&saved, &["action", "changed"]))
        }
    }
}
