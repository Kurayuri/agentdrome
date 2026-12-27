//! Re-entry is a different operation and grant from the store switch. The
//! browser selects a paused identity, never its owner, custody or recipients.
use super::{Context, Plan, changed, decode, denied, distribution, invalid, safe, uncertain};
use crate::management::providers;
use agentdrome_contracts::{Invoke, Outcome};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Application {
    app: String,
    instance: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Entry {
    app: String,
    instance: Option<String>,
    owner: String,
    id: Uuid,
    revision: u64,
    api_key: String,
}

fn scope(ctx: &Context<'_>, app: &str, instance: Option<&str>) -> Outcome<()> {
    if ctx.scope.app != app
        || ctx.scope.instance != "default"
        || instance.unwrap_or("default") != "default"
        || !matches!(app, "codex" | "agy")
        || std::env::var_os("AGENTDROME_VAULT_KEY_FILE").is_some()
    {
        return Err(denied());
    }
    Ok(())
}

struct Vault {
    id: String,
    generation: u64,
    version: Value,
    sha256: Value,
}

impl Vault {
    async fn active(ctx: &Context<'_>) -> Outcome<Self> {
        let core = &ctx.app.core;
        let catalog = core.web_plugins().await;
        let generation = catalog["generation"].as_u64().ok_or_else(changed)?;
        let req = Invoke::new("account.list", json!({})).app(&ctx.scope.app);
        let id = core.transfer_owner(&req, generation).await.map_err(safe)?;
        let active = catalog["plugins"]
            .as_array()
            .and_then(|v| v.iter().find(|p| p["id"] == id))
            .ok_or_else(changed)?;
        Ok(Self {
            id,
            generation,
            version: active["version"].clone(),
            sha256: active["sha256"].clone(),
        })
    }

    async fn call(
        &self,
        ctx: &Context<'_>,
        capability: &'static str,
        input: Value,
        approved: Option<&Value>,
    ) -> Outcome<Value> {
        let mut req = Invoke::new(capability, input).app(&ctx.scope.app);
        req.expected_plugin = Some(self.id.clone());
        ctx.app
            .core
            .transferred_call(
                &req,
                distribution::account_checks(),
                self.generation,
                approved,
                || ctx.check(),
            )
            .await
            .map_err(safe)
    }

    async fn read(&self, ctx: &Context<'_>, id: Uuid) -> Outcome<Value> {
        self.call(ctx, "account.get", json!({"id":id}), None).await
    }

    async fn paused(&self, ctx: &Context<'_>, entry: &Entry) -> Outcome<Value> {
        if self.id != entry.owner {
            return Err(changed());
        }
        let account = self.read(ctx, entry.id).await?;
        if account["id"] != json!(entry.id)
            || account["revision"] != entry.revision
            || !eligible(&account, &entry.app)
        {
            return Err(changed());
        }
        Ok(account)
    }
}

fn eligible(account: &Value, app: &str) -> bool {
    account["kind"] == "api_key"
        && account["status"] == "unavailable"
        && account["app"] == app
        && matches!(account["custody"].as_str(), Some("hub" | "local"))
        && account["revision"].as_u64().is_some_and(|n| n > 0)
        && account["id"]
            .as_str()
            .is_some_and(|id| Uuid::parse_str(id).is_ok())
        && account["name"].as_str().is_some_and(|name| {
            !name.trim().is_empty() && name.len() <= 256 && !name.chars().any(char::is_control)
        })
}

fn display(ctx: &Context<'_>, account: &Value) -> Outcome<Value> {
    let destination = providers::handoff_destination(ctx, account)?;
    let permitted = ctx.actor.local_to(ctx.app) || destination.is_some();
    Ok(
        json!({"id":account["id"],"name":account["name"],"app":account["app"],"revision":account["revision"],
        "custody":account["custody"],"assigned_nodes":account["nodes"].as_array().map_or(0,Vec::len),
        "approved_upstream":destination,"permitted":permitted}),
    )
}

pub(super) async fn pending(ctx: &Context<'_>, input: Value) -> Outcome<Value> {
    let app: Application = decode(input)?;
    scope(ctx, &app.app, app.instance.as_deref())?;
    let vault = Vault::active(ctx).await?;
    let list = vault.call(ctx, "account.list", json!({}), None).await?;
    let mut accounts = vec![];
    for account in list["accounts"].as_array().ok_or_else(changed)? {
        if eligible(account, &app.app) {
            accounts.push(display(ctx, account)?);
        }
    }
    Ok(json!({"owner":vault.id,"version":vault.version,"sha256":vault.sha256,"accounts":accounts}))
}

fn save(account: &Value, value: &str) -> Value {
    // Omit tags, expiry and nodes so the v1 vault retains its original scope.
    json!({"id":account["id"],"if_revision":account["revision"],"name":account["name"],
        "app":account["app"],"kind":"api_key","custody":account["custody"],"api_key":value})
}

fn entry(ctx: &Context<'_>, input: Value) -> Outcome<Entry> {
    let item: Entry = decode(input)?;
    scope(ctx, &item.app, item.instance.as_deref())?;
    if item.api_key.is_empty()
        || item.api_key.len() > 8192
        || !item.api_key.bytes().all(|b| b.is_ascii_graphic())
    {
        return Err(invalid());
    }
    Ok(item)
}

async fn references(ctx: &Context<'_>, account: &Value, generation: u64) -> Outcome<Value> {
    ctx.check()?;
    match providers::handoff_references(ctx, account, generation).await {
        Ok(records) => Ok(Value::Array(records)),
        // Only a local administrator may accept an account with unknown routes.
        Err(_) if ctx.actor.local_to(ctx.app) => Ok(Value::Null),
        Err(_) => Err(denied()),
    }
}

pub(super) async fn preview(ctx: &Context<'_>, input: Value) -> Outcome<Plan> {
    let item = entry(ctx, input)?;
    let vault = Vault::active(ctx).await?;
    let account = vault.paused(ctx, &item).await?;
    let public = display(ctx, &account)?;
    if public["permitted"] != true {
        return Err(denied());
    }
    let related = references(ctx, &account, vault.generation).await?;
    if public["name"]
        .as_str()
        .is_some_and(|name| name.contains(&item.api_key))
    {
        return Err(invalid());
    }
    // The new value stays in the target's in-memory approval. A dry run needs
    // only to know that a fresh, syntactically valid key will be provided.
    let draft = vault
        .call(ctx, "account.save", save(&account, "pending-reentry"), None)
        .await?;
    if draft["previous"] != account
        || draft["replace_secret"] != true
        || ["name", "app", "kind", "custody", "nodes"]
            .iter()
            .any(|k| draft[*k] != account[*k])
    {
        return Err(changed());
    }
    ctx.check()?;
    Ok(Plan::new(
        json!({"owner":vault.id,"version":vault.version,"sha256":vault.sha256,"account":public,
            "providers":related, "unverified_routes":related.is_null(),
            "retains_assignments":true,"nodes":account["nodes"],"expiry":account["expiry"]}),
        json!({"generation":vault.generation,"draft":draft}),
    ))
}

pub(super) async fn apply(ctx: &Context<'_>, input: Value, plan: Plan) -> Outcome<Value> {
    let item = entry(ctx, input)?;
    let vault = Vault::active(ctx).await?;
    if plan.guard["generation"] != vault.generation || plan.review["owner"] != vault.id {
        return Err(changed());
    }
    let previous = vault.paused(ctx, &item).await?;
    let public = display(ctx, &previous)?;
    if public["permitted"] != true
        || plan.review["account"] != public
        || plan.review["providers"] != references(ctx, &previous, vault.generation).await?
        || plan.guard["draft"]["previous"] != previous
    {
        return Err(changed());
    }
    let revision = item.revision.checked_add(1).ok_or_else(changed)?;
    vault
        .call(
            ctx,
            "account.save",
            save(&previous, &item.api_key),
            Some(&plan.guard["draft"]),
        )
        .await?;
    let current = vault.read(ctx, item.id).await.map_err(|_| uncertain())?;
    if current["status"] != "ready"
        || current["revision"] != revision
        || [
            "id", "name", "app", "kind", "custody", "nodes", "expiry", "group", "tags",
        ]
        .iter()
        .any(|k| current[*k] != previous[*k])
    {
        return Err(uncertain());
    }
    if !ctx.actor.local_to(ctx.app) {
        ctx.check()?;
        providers::handoff_reauthorized(ctx, &previous).map_err(|_| uncertain())?;
    }
    Ok(
        json!({"owner":vault.id,"id":item.id,"revision":revision,"status":"ready","readback_verified":true}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn refuses_live_identity_or_grant_changes_and_saves_only_the_approved_fields() {
        let id = Uuid::new_v4();
        let row = json!({"id":id,"status":"unavailable","kind":"api_key","app":"agy","name":"example",
            "custody":"local","revision":8,"nodes":[],"group":"data","expiry":{}});
        assert!(eligible(&row, "agy"));
        assert!(!eligible(&row, "codex"));
        for (key, value) in [
            ("status", "ready"),
            ("kind", "native"),
            ("custody", "other"),
        ] {
            let mut live = row.clone();
            live[key] = json!(value);
            assert!(!eligible(&live, "agy"));
        }
        let request = save(&row, "synthetic");
        assert_eq!(request["if_revision"], 8);
        assert!(request.get("nodes").is_none());
        assert!(request.get("expiry").is_none());
        assert!(
            decode::<Entry>(json!({"id":id,"owner":"accounts","app":"agy","revision":8,
            "api_key":"synthetic","nodes":["unexpected"]}))
            .is_err()
        );
    }
}
