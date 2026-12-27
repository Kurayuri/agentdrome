//! Immutable operator-owned launch settings. Terminal presets and processes
//! outside this registry can never be adopted by a browser session.
use super::{
    APP, Context, Outcome, Owner, Plan, authority, changed, denied, invalid, login, storage,
    workspace::Workspaces,
};
use agentdrome_contracts::Fault;
use agentdrome_platform::launch::{Project, validate_model};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use uuid::Uuid;

const KEY: &str = "management.instances.v1";
const LIMIT: usize = 128;

#[derive(Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(super) enum Mode {
    Interactive,
    Background,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Settings {
    pub app: String,
    pub name: String,
    pub workspace: String,
    pub account_id: Uuid,
    pub account_revision: u64,
    pub mode: Mode,
    pub model: Option<String>,
}

impl Settings {
    pub fn validate(&self) -> Outcome<()> {
        if self.app != APP
            || self.account_id.is_nil()
            || self.account_revision == 0
            || self.name.is_empty()
            || self.name.trim() != self.name
            || self.name.len() > 128
            || self.name.chars().any(char::is_control)
            || self
                .model
                .as_deref()
                .is_some_and(|m| validate_model(m).is_err())
        {
            return Err(invalid());
        }
        Ok(())
    }

    pub async fn verify(&self, ctx: &Context<'_>, live: bool) -> Outcome<()> {
        self.validate()?;
        let id = self.account_id.to_string();
        let rev = if live {
            login::bound(ctx.app, ctx.actor, APP, &id).await?
        } else {
            login::bound_revision(ctx.app, ctx.actor, APP, &id).await?
        };
        if rev != self.account_revision {
            return Err(changed());
        }
        Ok(())
    }

    pub fn review(&self, id: Uuid, impact: &str, recovery: &str) -> Value {
        let mode = match self.mode {
            Mode::Interactive => "交互式 CLI · 仅文字",
            Mode::Background => "后台服务 · 无交互输入",
        };
        json!({"instance":id,"name":self.name,"app":APP,"description":mode,
            "path":self.workspace,"model":self.model.as_deref().unwrap_or("客户端默认"),
            "account":self.account_id,"revision":self.account_revision,
            "impact":impact,"recovery":recovery})
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Instance {
    pub id: Uuid,
    pub owner: Owner,
    pub settings: Settings,
    pub project: Project,
}

impl Instance {
    pub fn row(&self, ctx: &Context<'_>) -> Outcome<Value> {
        let mut row = json!(self.settings);
        row["id"] = json!(self.id);
        row["run"] = json!(ctx.app.management.instances.status(self.id)?);
        Ok(row)
    }
}

#[derive(Default, Serialize, Deserialize)]
pub(super) struct Catalog {
    revision: u64,
    rows: BTreeMap<Uuid, Instance>,
}

pub(super) fn workspaces(ctx: &Context<'_>) -> Outcome<Workspaces> {
    Workspaces::for_owner(ctx.app.core.store().home(), &ctx.actor.owner)
}

/// A revision change would invalidate every referencing instance, including
/// another operator's stopped instances. Do not expose their identifiers.
pub(in crate::management) fn references_account(ctx: &Context<'_>, id: Uuid) -> Outcome<bool> {
    Ok(Catalog::load(ctx)?
        .rows
        .values()
        .any(|row| row.settings.account_id == id))
}

impl Catalog {
    pub fn load(ctx: &Context<'_>) -> Outcome<Self> {
        let table: Self = ctx
            .app
            .core
            .store()
            .get(KEY)
            .map_err(storage)?
            .unwrap_or_default();
        if table.rows.len() > LIMIT || table.rows.iter().any(|(id, row)| *id != row.id) {
            return Err(storage(()));
        }
        Ok(table)
    }

    fn persist(&mut self, ctx: &Context<'_>) -> Outcome<()> {
        self.revision = self.revision.checked_add(1).ok_or_else(changed)?;
        ctx.check()?;
        ctx.app.core.store().set(KEY, self).map_err(storage)
    }

    pub fn owned(&self, owner: &Owner, id: Uuid) -> Outcome<&Instance> {
        self.rows
            .get(&id)
            .filter(|i| i.owner == *owner)
            .ok_or_else(denied)
    }

    pub fn list(&self, ctx: &Context<'_>, filter: Option<Uuid>) -> Outcome<Value> {
        let grant = authority::current(ctx.app, ctx.actor)?;
        let mut rows = Vec::new();
        for instance in self.rows.values() {
            if instance.owner != ctx.actor.owner || filter.is_some_and(|i| i != instance.id) {
                continue;
            }
            let mut scope = ctx.scope.clone();
            scope.instance = instance.id.to_string();
            if grant.as_ref().is_none_or(|g| g.permits(ctx.action, &scope)) {
                rows.push(instance.row(ctx)?);
            }
        }
        let choices = if filter.is_none() {
            workspaces(ctx).map(|w| w.list()).unwrap_or_default()
        } else {
            Vec::new()
        };
        Ok(json!({"instances":rows, "workspaces":choices, "limit":LIMIT}))
    }

    pub async fn preview(&self, ctx: &Context<'_>, settings: &Settings) -> Outcome<Plan> {
        if self.rows.len() >= LIMIT {
            return Err(Fault::new("busy", "受管实例已达上限，请删除不用的实例"));
        }
        if self
            .rows
            .values()
            .any(|i| i.owner == ctx.actor.owner && i.settings.name == settings.name)
        {
            return Err(Fault::new("conflict", "已有同名实例，请更换名称"));
        }
        settings.verify(ctx, false).await?;
        let choice = workspaces(ctx)?.choose(&settings.workspace)?;
        Ok(Plan::new(
            settings.review(
                ctx.operation,
                "保存独立配置。首次使用默认工作目录时将创建私有目录，不启动客户端。",
                "停止后删除实例即可保留账号和工作目录。",
            ),
            json!({"revision":self.revision,"workspace":choice}),
        ))
    }

    pub fn create(mut self, ctx: &Context<'_>, settings: Settings) -> Outcome<Value> {
        if self.rows.contains_key(&ctx.operation) {
            return Err(changed());
        }
        ctx.check()?;
        let project = workspaces(ctx)?.materialize(&settings.workspace)?;
        let instance = Instance {
            id: ctx.operation,
            owner: ctx.actor.owner.clone(),
            settings,
            project,
        };
        let result = instance.row(ctx)?;
        self.rows.insert(instance.id, instance);
        self.persist(ctx)?;
        Ok(result)
    }

    pub fn delete(mut self, ctx: &Context<'_>, id: Uuid) -> Outcome<Value> {
        self.owned(&ctx.actor.owner, id)?;
        self.rows.remove(&id);
        self.persist(ctx)?;
        ctx.app.management.instances.remove(id)?;
        Ok(json!({"id":id,"removed":true}))
    }
}
