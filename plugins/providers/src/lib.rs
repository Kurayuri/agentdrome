mod catalog;
mod lifecycle;
mod manifest;
mod migration;

use agentdrome_native_spec::Route;
use agentdrome_plugin_sdk::{Call, Context, Phase, Role, serve};
use anyhow::{Context as _, Result, ensure};
use catalog::{Edit, Provider};
use rusqlite::Connection;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

pub fn default_endpoint(api: agentdrome_native_spec::Api) -> Result<String> {
    catalog::endpoint(api.protocol(), "")
}

pub fn run(alternate: bool) -> Result<()> {
    let mut manifest = migration::capabilities(manifest::manifest());
    if alternate {
        manifest.id = "providers-alt".into();
        manifest.name = "供应商目录迁移验证".into();
    }
    serve(manifest, handle)
}

fn handle(ctx: &mut Context, call: &Call) -> Result<Value> {
    let mut db = catalog::open(ctx.data_dir(), call.phase == Phase::Apply)?;
    let input = &call.input;
    match call.capability.as_str() {
        "provider.snapshot" => migration::snapshot(&mut db, call),
        "provider.restore" => migration::restore(ctx, &mut db, call),
        "provider.list" => {
            let providers = catalog::list(&db, &call.app)?
                .into_iter()
                .filter(|p| current(p, call) && p.route().is_some())
                .collect::<Vec<_>>();
            Ok(
                json!({"providers":lifecycle::search(providers,input),"retired":catalog::retired(&db)?}),
            )
        }
        "provider.export" => lifecycle::export(&db, call),
        "provider.import" => lifecycle::import(ctx, &mut db, call),
        "provider.copy" => lifecycle::copy(ctx, &mut db, call),
        "provider.history" => lifecycle::history(&db, call),
        "provider.revert" => lifecycle::revert(ctx, &mut db, call),
        "provider.references" => {
            let account = input["account_id"].as_str().context("需要账号 ID")?;
            let count = catalog::list(&db, "")?
                .iter()
                .filter(|p| !p.assigned && p.account_id == account)
                .count();
            Ok(json!({"count":count}))
        }
        "catalog.import" => import(ctx, &mut db, call),
        "provider.save" => {
            let edit: Edit = serde_json::from_value(input.clone()).context("供应商参数有误")?;
            ensure!(call.app.is_empty() || call.app == edit.app, "应用不一致");
            let old = edit
                .id
                .as_deref()
                .map(|id| catalog::get(&db, id))
                .transpose()?;
            let account = ctx.call("account.get", json!({"id":edit.account_id}))?;
            let mut provider = edit.prepare(&account, old.as_ref())?;
            let plan =
                json!({"previous":old,"next":provider,"account_revision":account["revision"]});
            if call.phase == Phase::Preview {
                return Ok(plan);
            }
            ensure!(call.preview.as_ref() == Some(&plan), "供应商或账号已变化");
            if old.is_none() {
                provider.id = uuid::Uuid::new_v4().to_string()
            }
            catalog::commit(&mut db, old.as_ref(), &provider, "save")?;
            Ok(json!(provider))
        }
        "provider.balance" | "provider.discovery" => authorize(ctx, &db, call),
        "provider.offers" => offers(ctx, &db, call),
        "provider.receive" => receive(&mut db, call),
        "provider.get" | "provider.remove" | "provider.resolve" => {
            let id = input["id"].as_str().context("需要供应商 ID")?;
            let p = catalog::get(&db, id)?;
            ensure!(current(&p, call), "原中心的授权已失效");
            ensure!(call.app.is_empty() || p.app == call.app, "应用不一致");
            if call.capability == "provider.remove" {
                ensure!(!p.assigned, "请在中心撤回分配");
                let preview = json!({"remove":p});
                if call.phase == Phase::Preview {
                    return Ok(preview);
                }
                ensure!(call.preview.as_ref() == Some(&preview), "供应商已改变");
                catalog::remove(&mut db, &p)?;
                return Ok(json!({"removed":id}));
            }
            let binding = p.route().context("应用与协议或托管位置不匹配")?;
            let gateway = input["gateway"] == true && call.capability == "provider.resolve";
            if gateway {
                ensure!(
                    call.role == Role::Hub && p.custody == "hub" && !p.assigned,
                    "中心未托管该供应商"
                );
            } else {
                ensure!(
                    p.custody != "hub" || p.assigned,
                    "请在已获授权的节点上使用中心托管账号"
                );
            }
            let mut response = json!(p);
            if call.capability == "provider.get" && !p.assigned {
                let a = ctx.call("account.get", json!({"id":p.account_id}))?;
                ensure!(
                    a["id"] == p.account_id && a["app"] == p.app && a["custody"] == p.custody,
                    "供应商与账号不匹配"
                );
                if binding == Route::Native {
                    ensure!(a["kind"] == "native", "请选择原生账号");
                } else {
                    ensure!(
                        a["kind"] == "api_key" && a["status"] == "ready",
                        "账号未就绪，请先在本机补录密钥"
                    );
                }
            }
            if call.capability == "provider.resolve" {
                ensure!(
                    input["revision"] == p.revision,
                    "请重新启用供应商以应用最新配置"
                );
                ensure!(binding != Route::Native, "原生账号不提供 API Key");
                if let Some(route) = input.get("proxy") {
                    ensure!(
                        !gateway
                            && !p.assigned
                            && p.custody == "local"
                            && !call.node.is_empty()
                            && call.node == call.local_node
                            && call.app == p.app
                            && route["provider_id"] == p.id
                            && route["provider_revision"] == p.revision
                            && route["account_id"] == p.account_id
                            && route["account_revision"].is_u64()
                            && route["model"] == p.model
                            && route["protocol"] == p.protocol
                            && route["base_url"] == p.base_url,
                        "本机代理的授权范围已改变"
                    );
                    let key = ctx.call(
                        "account.resolve",
                        json!({
                            "id":p.account_id, "local_revision":route["account_revision"],
                            "custody":p.custody, "app":p.app
                        }),
                    )?;
                    response["api_key"] = key["api_key"].clone();
                    response["account_revision"] = route["account_revision"].clone();
                } else if !p.assigned {
                    ensure!(
                        matches!(binding, Route::Direct(_)),
                        "此协议仅能通过本机代理使用"
                    );
                    let key = ctx.call(
                        "account.resolve",
                        json!({"id":p.account_id,"gateway":gateway}),
                    )?;
                    response["api_key"] = key["api_key"].clone();
                }
            }
            Ok(response)
        }
        _ => anyhow::bail!("unknown provider capability"),
    }
}

fn current(p: &Provider, call: &Call) -> bool {
    !p.assigned || call.role == Role::Node && call.hub_id.is_some() && p.assigned_by == call.hub_id
}

/// Separate private grants for opt-in billing and model discovery. Neither
/// can select an endpoint or account independently of the reviewed binding.
fn authorize(ctx: &mut Context, db: &Connection, call: &Call) -> Result<Value> {
    let request = &call.input;
    let id = request["provider_id"].as_str().context("缺少供应商 ID")?;
    let p = catalog::get(db, id)?;
    ensure!(
        p.id == id
            && !p.assigned
            && (p.app == call.app || call.app.is_empty())
            && p.route().is_some_and(|route| route.kind() == "api_key")
            && request["provider_revision"] == p.revision
            && request["account_id"] == p.account_id,
        "供应商绑定已改变"
    );
    if call.capability == "provider.balance" {
        ensure!(
            call.app == p.app
                && !p.balance_method.disabled()
                && request["balance_method"] == json!(p.balance_method),
            "余额查询尚未启用"
        );
    } else {
        ensure!(call.phase == Phase::Apply, "模型发现需要明确确认");
    }
    ensure!(
        !call.node.is_empty()
            && call.local_node == call.node
            && (p.custody == "local" || (p.custody == "hub" && call.role == Role::Hub)),
        "只能在密钥托管端使用此授权"
    );
    let key = ctx.call(
        "account.resolve",
        json!({
            "id":p.account_id,"local_revision":request["account_revision"],"custody":p.custody,"app":p.app
        }),
    )?;
    Ok(json!({"base_url":p.base_url,"protocol":p.protocol,"api_key":key["api_key"]}))
}

// The center publishes only display metadata for explicitly authorized accounts.
// The local relay URL is always chosen on the device, never by the peer.
fn offers(ctx: &mut Context, db: &Connection, call: &Call) -> Result<Value> {
    ensure!(call.role == Role::Hub, "only the hub can offer providers");
    let accounts = ctx.call("account.list", json!({}))?;
    let accounts = accounts["accounts"]
        .as_array()
        .context("invalid account list")?;
    let mut out = Vec::new();
    let now = std::time::UNIX_EPOCH.elapsed()?.as_secs();
    for mut p in catalog::list(db, "")? {
        if p.custody != "hub" || p.assigned || p.route().is_none() {
            continue;
        }
        let permitted = accounts.iter().any(|a| {
            a["id"] == p.account_id
                && a["custody"] == "hub"
                && a["status"] == "ready"
                && a["app"] == p.app
                && a["kind"] == "api_key"
                && a["nodes"]
                    .as_array()
                    .is_some_and(|nodes| nodes.iter().any(|n| n == &call.node))
                && a.get("expiry").is_none_or(|map| {
                    map.as_object().is_some_and(|expiry| {
                        expiry
                            .get(&call.node)
                            .is_none_or(|at| at.as_u64().is_some_and(|until| until > now))
                    })
                })
        });
        if permitted {
            p.base_url.clear();
            // An assignment authorizes inference through the gateway only.
            p.balance_method = catalog::BalanceMethod::None;
            out.push(p);
        }
    }
    Ok(json!({"providers":out}))
}
fn assigned_url(id: &str, protocol: &str, port: u64) -> String {
    let suffix = if protocol == "responses" { "/v1" } else { "" };
    format!("http://127.0.0.1:{port}/gateway/{id}{suffix}")
}

fn assigned_revision(offer: &Provider) -> Result<u64> {
    // Pin the issuing hub and local relay port in addition to its upstream revision.
    let digest = Sha256::digest(serde_json::to_vec(offer)?);
    Ok(u64::from_be_bytes(digest[..8].try_into().unwrap()) >> 12)
}

fn receive(db: &mut Connection, call: &Call) -> Result<Value> {
    ensure!(call.role == Role::Node, "only nodes accept offers");
    let hub = call.hub_id.as_deref().context("missing hub identity")?;
    let port = call.input["port"]
        .as_u64()
        .filter(|v| (1..=65535).contains(v))
        .context("invalid local port")?;
    let mut providers: Vec<Provider> = serde_json::from_value(call.input["providers"].clone())?;
    let mut ids = std::collections::HashSet::new();
    for p in &mut providers {
        ensure!(
            p.custody == "hub"
                && !p.assigned
                && p.assigned_by.is_none()
                && p.upstream_revision.is_none()
                && ids.insert(p.id.clone())
                && uuid::Uuid::parse_str(&p.id).is_ok()
                && matches!(p.route(), Some(Route::Direct(_))),
            "invalid provider offer"
        );
        p.balance_method = catalog::BalanceMethod::None;
        p.base_url = assigned_url(&p.id, &p.protocol, port);
        p.assigned = true;
        p.assigned_by = Some(hub.to_owned());
        p.upstream_revision = Some(p.revision);
        // Persisted CLI profiles pin a revision. A different local relay port or
        // a different hub must require reactivation too. Keep it JS-safe.
        p.revision = assigned_revision(p)?;
    }
    let before = catalog::list(db, "")?
        .into_iter()
        .filter(|p| p.assigned)
        .collect::<Vec<_>>();
    let report = json!({"assigned":providers.len(),"revisions":providers.iter()
        .map(|p|(p.id.clone(),p.revision)).collect::<std::collections::BTreeMap<_,_>>()});
    if before == providers {
        return Ok(report);
    }
    let tx = db.transaction()?;
    tx.execute("DELETE FROM providers WHERE assigned=1", [])?;
    for p in &providers {
        catalog::write(&tx, p)?;
    }
    tx.commit()?;
    Ok(report)
}

fn import(ctx: &mut Context, db: &mut Connection, call: &Call) -> Result<Value> {
    ensure!(
        call.phase == Phase::Apply,
        "private import requires an approved request"
    );
    let rows = call.input["records"].as_array().context("no records")?;
    let mut accounts = Vec::new();
    let mut providers = Vec::new();
    let mut duplicates = Vec::new();
    let mut seen: std::collections::HashSet<_> = catalog::retired(db)?.into_iter().collect();
    for p in catalog::list(db, "")? {
        seen.insert(p.id);
    }
    for row in rows {
        let id = uuid::Uuid::parse_str(row["id"].as_str().context("missing ID")?)?.to_string();
        if !seen.insert(id.clone()) {
            duplicates.push(id);
            continue;
        }
        let mut edit = row.clone();
        edit["account_id"] = json!(&id);
        // Imported metadata cannot opt a user into credentialed queries.
        edit["balance_method"] = json!("none");
        let edit: Edit = serde_json::from_value(edit).context("invalid metadata")?;
        ensure!(
            call.app.is_empty() || call.app == edit.app,
            "目标应用不一致"
        );
        let account = json!({"id":id,"name":edit.name,"app":edit.app,"custody":"local","kind":edit.route()?.kind()});
        providers.push(edit.prepare(&account, None)?);
        accounts.push(account);
    }
    if !accounts.is_empty() {
        ctx.call("account.import", json!({"accounts":accounts}))?;
    }
    let tx = db.transaction()?;
    for provider in &providers {
        catalog::write(&tx, provider)?;
        ensure!(
            &catalog::get(&tx, &provider.id)? == provider,
            "供应商回读失败"
        );
    }
    tx.commit()?;
    Ok(json!({"inserted":providers.len(),"duplicates":duplicates.len(),"duplicates_id":duplicates}))
}
