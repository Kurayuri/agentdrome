//! The existing account plugin owns the catalog, UUIDs and revisions. Only
//! native target-local records and their public labels cross this boundary.
use super::{App, Context, Outcome, changed, invalid};
use crate::native::profile::Selection;
use agentdrome_contracts::{Effect, Fault, Invoke};
use agentdrome_native_spec::{Adapter, lookup};
use agentdrome_platform::{files::ensure_private_dir, launch::account_dir};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::PathBuf;
use uuid::Uuid;

#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(super) struct Account {
    pub app: String,
    pub id: String,
    pub name: String,
    pub revision: u64,
}

fn parse(value: &Value, app: &str) -> Outcome<Account> {
    if value["app"] != app || value["kind"] != "native" || value["custody"] != "local" {
        return Err(changed());
    }
    serde_json::from_value::<Account>(value.clone())
        .ok()
        .filter(|a| a.revision > 0 && Uuid::parse_str(&a.id).is_ok())
        .ok_or_else(changed)
}

pub(super) fn spec(app: &str) -> Outcome<&'static Adapter> {
    lookup(app)
        .filter(|a| matches!(a.app, "codex" | "agy"))
        .ok_or_else(invalid)
}

pub(super) async fn list(app: &App, name: &str) -> Outcome<Vec<Account>> {
    let req = Invoke::new("account.list", json!({})).app(name);
    let generation = app.core.generation().await;
    let result = app.core.builtin_query(&req, "accounts", generation).await?;
    result["accounts"]
        .as_array()
        .ok_or_else(changed)?
        .iter()
        .filter(|row| row["kind"] == "native" && row["custody"] == "local")
        .map(|row| parse(row, name))
        .collect()
}

pub(super) async fn get(app: &App, name: &str, id: &str, generation: u64) -> Outcome<Account> {
    if Uuid::parse_str(id).is_err() {
        return Err(invalid());
    }
    let spec = spec(name)?;
    let read = Invoke::new("account.get", json!({"id":id})).app(name);
    let login = Invoke::new("account.login", json!({"account_id":id})).app(name);
    app.core
        .admit_local(generation, &[(login, spec.owner, Effect::Read)], || Ok(()))
        .await?;
    let item = app
        .core
        .builtin_query(&read, "accounts", generation)
        .await?;
    let account = parse(&item, name)?;
    if account.id != id {
        return Err(changed());
    }
    Ok(account)
}

fn registration(app: &str, label: &str) -> Invoke {
    Invoke::new(
        "account.save",
        json!({"app":app,"name":label,"kind":"native","custody":"local"}),
    )
    .app(app)
}

pub(super) async fn preview(ctx: &Context<'_>, label: &str) -> Outcome<Value> {
    let app = &ctx.scope.app;
    let core = &ctx.app.core;
    let generation = core.generation().await;
    let login = Invoke::new("account.login", json!({})).app(app);
    core.admit_local(
        generation,
        &[(login, spec(app)?.owner, Effect::Read)],
        || Ok(()),
    )
    .await?;
    let draft = core
        .builtin_preview(
            &registration(app, label),
            "accounts",
            generation,
            Effect::Write,
        )
        .await?;
    if !draft["previous"].is_null()
        || draft["name"] != label
        || draft["app"] != *app
        || draft["kind"] != "native"
        || draft["custody"] != "local"
        || draft["replace_secret"] != false
    {
        return Err(changed());
    }
    Ok(json!({"draft":draft,"generation":generation}))
}

pub(super) async fn create(ctx: &Context<'_>, label: &str, guard: Value) -> Outcome<Account> {
    let app = &ctx.scope.app;
    let generation = guard["generation"].as_u64().ok_or_else(changed)?;
    let saved = ctx
        .app
        .core
        .builtin_apply(
            &registration(app, label),
            "accounts",
            generation,
            Effect::Write,
            &guard["draft"],
            || ctx.check(),
        )
        .await?;
    let uncertain = || Fault::new("outcome_unknown", "请先在目标节点重新核实账号登记。");
    let account = parse(&saved, app).map_err(|_| uncertain())?;
    if account.name != label
        || account.revision != 1
        || get(ctx.app, app, &account.id, generation)
            .await
            .map_err(|_| uncertain())?
            != account
    {
        return Err(uncertain());
    }
    Ok(account)
}

impl Account {
    pub fn path(&self, app: &App) -> Outcome<PathBuf> {
        let root = app
            .core
            .store()
            .home()
            .join("data")
            .join(spec(&self.app)?.owner);
        Ok(account_dir(&root, &self.id))
    }

    /// The exact same derived directory, ownership and permission checks as
    /// 'agentdrome launch --account'. Never accept a path from the browser.
    pub fn profile(&self, app: &App, create: bool) -> Outcome<PathBuf> {
        let dir = app.core.store().home();
        let home = self.path(app)?;
        if create {
            let data = dir.join("data");
            if data.canonicalize().as_ref().ok() != Some(&data) {
                return Err(changed());
            }
            ensure_private_dir(home.parent().ok_or_else(changed)?).map_err(|_| changed())?;
        }
        let selection = json!({"mode":"account","account_id":self.id,"home":home});
        Selection::parse(spec(&self.app)?, dir, selection, Some(&self.id), None)
            .map_err(|_| changed())?;
        if create {
            ensure_private_dir(&home).map_err(|_| changed())?;
        } else if !home.is_dir() {
            return Err(changed());
        }
        Ok(home)
    }

    pub async fn check(&self, app: &App, generation: u64) -> Outcome<()> {
        if get(app, &self.app, &self.id, generation).await? != *self {
            return Err(changed());
        }
        Ok(())
    }

    // AGY can share a system keyring. Its reviewed adapter can report a
    // sign-in, never independent workspace proof for a particular profile.
    pub async fn agy_status(&self, app: &App, generation: u64) -> Outcome<&'static str> {
        let request = Invoke::new(
            "account.verify",
            json!({
                "account_id":self.id,"account_revision":self.revision
            }),
        )
        .app("agy");
        let result = app
            .core
            .builtin_query(&request, "antigravity", generation)
            .await?;
        if self.app != "agy"
            || result["app"] != "agy"
            || result["account_id"] != self.id
            || result["account_revision"] != self.revision
            || result["scope"] != "managed_cli"
            || result["instance"] != "default"
        {
            return Err(changed());
        }
        Ok(match result["login_status"].as_str() {
            Some("authenticated") => "shared_keyring",
            Some("signed_out") => "signed_out",
            _ => "unsupported",
        })
    }
}
