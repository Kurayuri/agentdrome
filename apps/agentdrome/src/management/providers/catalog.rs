use super::{
    Context, Fault, Guard, Outcome, Value, Write, changed, credential, decode, empty, fields,
    invalid, json, query, rows, unconfirmed,
};
use serde::Deserialize;
use uuid::Uuid;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProviderRef {
    id: Uuid,
    revision: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Edit {
    id: Option<Uuid>,
    revision: Option<u64>,
    account_id: Uuid,
    account_revision: u64,
    name: String,
    protocol: String,
    base_url: String,
    model: String,
}

fn supported(provider: &Value, app: &str) -> bool {
    provider["app"] == app
        && provider["custody"] == "local"
        && provider["assigned"] == false
        && matches!(
            provider["protocol"].as_str(),
            Some("responses" | "chat" | "anthropic" | "gemini")
        )
}

fn public(provider: &Value) -> Value {
    if provider.is_null() {
        return Value::Null;
    }
    fields(
        provider,
        &[
            "id",
            "app",
            "revision",
            "name",
            "model",
            "account_id",
            "custody",
            "assigned",
            "base_url",
            "protocol",
            "balance_method",
        ],
    )
}

pub(super) async fn list(ctx: &Context<'_>, generation: u64) -> Outcome<Vec<Value>> {
    let data = query(ctx, "providers", "provider.list", json!({}), generation).await?;
    Ok(rows(&data, "providers")?
        .iter()
        .filter(|p| supported(p, &ctx.scope.app))
        .map(public)
        .collect())
}

async fn selected(ctx: &Context<'_>, target: &ProviderRef, generation: u64) -> Outcome<Value> {
    list(ctx, generation)
        .await?
        .into_iter()
        .find(|row| row["id"] == json!(target.id) && row["revision"] == target.revision)
        .ok_or_else(changed)
}

pub(super) async fn read(ctx: &Context<'_>, input: Value, generation: u64) -> Outcome<Value> {
    match ctx.action.id {
        "providers.directory" => {
            empty(&input)?;
            let (providers, accounts) = tokio::try_join!(
                list(ctx, generation),
                query(ctx, "accounts", "account.list", json!({}), generation)
            )?;
            let accounts = rows(&accounts, "accounts")?
                .iter()
                .filter(|a| credential::local(a, &ctx.scope.app))
                .map(|a| credential::display(ctx, a))
                .collect::<Outcome<Vec<_>>>()?;
            Ok(json!({"accounts":accounts,"providers":providers}))
        }
        "providers.revisions" => {
            empty(&input)?;
            let result = query(
                ctx,
                "providers",
                "provider.history",
                json!({"limit":100}),
                generation,
            )
            .await?;
            let backups: Vec<_> = rows(&result, "backups")?.iter()
                .filter(|b| supported(&b["provider"], &ctx.scope.app))
                .map(|b| json!({"at":b["at"],"reason":b["reason"],"provider":public(&b["provider"])}))
                .collect();
            Ok(json!({"backups":backups}))
        }
        "providers.models" => {
            let target: ProviderRef = decode(input)?;
            selected(ctx, &target, generation).await?;
            let result = query(
                ctx,
                "models",
                "model.list",
                json!({"provider_id":target.id, "limit":500}),
                generation,
            )
            .await?;
            let models: Vec<_> = rows(&result, "models")?
                .iter()
                .filter(|m| {
                    m["provider_id"] == json!(target.id)
                        && m["provider_revision"] == target.revision
                })
                .map(|m| {
                    fields(
                        m,
                        &["model_id", "source", "checked_at", "configured", "alias"],
                    )
                })
                .collect();
            Ok(json!({"models":models,"has_more":result["has_more"]}))
        }
        _ => Err(invalid()),
    }
}

async fn request(ctx: &Context<'_>, input: Value, generation: u64) -> Outcome<Write> {
    let id = ctx.action.id;
    let app = &ctx.scope.app;
    if id == "providers.save" {
        let Edit {
            id,
            revision,
            account_id,
            account_revision,
            name,
            protocol,
            base_url,
            model,
        } = decode(input)?;
        let base_url = credential::address(app, &protocol, &base_url)?;
        agentdrome_platform::launch::validate_model(&model).map_err(|_| invalid())?;
        let mut args = json!({"name":name,"account_id":account_id,"app":app,"protocol":protocol,
            "base_url":base_url,"model":model});
        if id.is_some() || revision.is_some() {
            let target = ProviderRef {
                id: id.ok_or_else(invalid)?,
                revision: revision.ok_or_else(invalid)?,
            };
            let previous = selected(ctx, &target, generation).await?;
            args["id"] = json!(target.id);
            if let Some(method) = previous.get("balance_method") {
                if previous["base_url"] != base_url
                    || previous["account_id"] != json!(account_id)
                    || previous["protocol"] != protocol
                {
                    return Err(invalid());
                }
                args["balance_method"] = method.clone();
            }
        }
        credential::permits(ctx, &args, &json!(account_revision))?;
        let account = query(
            ctx,
            "accounts",
            "account.get",
            json!({"id":account_id}),
            generation,
        )
        .await?;
        if !credential::local(&account, app)
            || account["revision"] != account_revision
            || account["status"] != "ready"
        {
            return Err(changed());
        }
        return Ok(Write::new(ctx, "providers", "provider.save", args));
    }
    let target: ProviderRef = decode(input)?;
    if id == "providers.restore" {
        return Ok(Write::new(
            ctx,
            "providers",
            "provider.revert",
            json!({"id":target.id,"revision":target.revision}),
        ));
    }
    selected(ctx, &target, generation).await?;
    let capability = match id {
        "providers.probe" => "provider.probe",
        "providers.discover" => "model.discover",
        "providers.remove" => {
            return Ok(Write::new(
                ctx,
                "providers",
                "provider.remove",
                json!({"id":target.id}),
            ));
        }
        _ => return Err(invalid()),
    };
    Ok(Write::new(
        ctx,
        "models",
        capability,
        json!({"provider_id":target.id}),
    ))
}

pub(super) async fn preview(
    ctx: &Context<'_>,
    input: Value,
    generation: u64,
) -> Outcome<(Value, Value)> {
    if ctx.action.id == "providers.credential" {
        return credential::preview(ctx, input, generation).await;
    }
    let write = request(ctx, input.clone(), generation).await?;
    let plan = write.preview(ctx, generation).await?;
    let review = match ctx.action.id {
        "providers.save" | "providers.restore" => {
            let next = &plan["next"];
            if !supported(next, &ctx.scope.app)
                || ctx.action.id == "providers.save"
                    && (plan["previous"]["revision"] != input["revision"]
                        || plan["account_revision"] != input["account_revision"])
            {
                return Err(changed());
            }
            credential::permits(ctx, next, &plan["account_revision"])?;
            json!({"before":public(&plan["previous"]),"after":public(next),
                "account_revision":plan["account_revision"],
                "impact":"保存新修订，不向供应商发请求。现有代理需重新核对后才能使用新修订。",
                "recovery":"可在历史版本中回退，或移除新建的供应商。"})
        }
        "providers.remove" => {
            if plan["remove"]["revision"] != input["revision"] {
                return Err(changed());
            }
            json!({"before":public(&plan["remove"]),"after":null,
                "impact":"引用此供应商的代理将失效。保留账号和历史记录。",
                "recovery":"可从历史版本恢复供应商，然后重新核对代理。"})
        }
        _ => {
            if plan["provider_revision"] != input["revision"]
                || plan["network"] != true
                || plan["inference"] != false
                || plan["method"] != "GET"
            {
                return Err(changed());
            }
            let mut review = fields(
                &plan,
                &[
                    "app",
                    "provider_id",
                    "provider_revision",
                    "account_id",
                    "account_revision",
                    "protocol",
                    "name",
                    "method",
                    "endpoint",
                    "update_catalog",
                ],
            );
            review["impact"] = json!("使用此账号向所列地址提交一次模型列表查询，不发送推理请求。");
            review["recovery"] =
                json!("已发出的查询无法撤回。失败后请核对服务地址和授权，再决定是否重新执行。");
            review
        }
    };
    Ok((review, plan))
}

pub(super) async fn apply(ctx: &Context<'_>, input: Value, guard: Guard) -> Outcome<Value> {
    if ctx.action.id == "providers.credential" {
        return credential::apply(ctx, input, guard).await;
    }
    if ctx.action.id == "providers.restore" {
        credential::permits(
            ctx,
            &guard.preview["next"],
            &guard.preview["account_revision"],
        )?;
    }
    let write = request(ctx, input, guard.generation).await?;
    let result = write.apply(ctx, &guard).await?;
    if matches!(ctx.action.id, "providers.probe" | "providers.discover") {
        if result["status"] != "ok" || result["provider_id"] != guard.preview["provider_id"] {
            return Err(Fault::new(
                "verification_failed",
                "Provider did not return a verified catalog",
            ));
        }
        return Ok(fields(
            &result,
            &[
                "provider_id",
                "latency_ms",
                "checked_at",
                "models",
                "status",
            ],
        ));
    }
    let saved = list(ctx, guard.generation)
        .await
        .map_err(|_| unconfirmed())?;
    if ctx.action.id == "providers.remove" {
        if result["removed"] != guard.preview["remove"]["id"]
            || saved.iter().any(|p| p["id"] == result["removed"])
        {
            return Err(unconfirmed());
        }
        return Ok(json!({"removed":result["removed"]}));
    }
    let mut expected = public(&guard.preview["next"]);
    if expected["id"] == "" {
        expected["id"] = result["id"].clone();
    }
    if expected != public(&result) || !saved.contains(&expected) {
        return Err(unconfirmed());
    }
    Ok(expected)
}
