//! A binding is a selection for this administrator on this target. It cannot
//! rewrite a default client login, an existing instance or a provider.
use super::{
    App, Context, Outcome, Plan,
    accounts::{self, Account},
    authority, changed,
    contract::Actor,
    denied,
    proof::Proof,
    runner, storage,
};
use agentdrome_contracts::now;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use uuid::Uuid;

#[derive(Serialize, Deserialize)]
struct Binding {
    proof: Proof,
    revision: u64,
    observed_at: i64,
}

#[derive(Default, Serialize, Deserialize)]
pub(super) struct Bindings {
    revision: u64,
    grant: Option<u64>,
    selected: Option<String>,
    verified: BTreeMap<String, Binding>,
}

fn key(actor: &Actor, app: &str) -> String {
    format!(
        "management.login.v1.{}.{}.{}",
        actor.owner.issuer, actor.owner.operator, app
    )
}

impl Bindings {
    pub fn load(app: &App, actor: &Actor, name: &str) -> Outcome<Self> {
        let grant = authority::current(app, actor)?.map(|d| d.revision);
        let current: Self = app
            .core
            .store()
            .get(&key(actor, name))
            .map_err(storage)?
            .unwrap_or_default();
        if current.grant != grant {
            return Ok(Self {
                grant,
                ..Default::default()
            });
        }
        Ok(current)
    }

    fn record(&self, item: &Account) -> Option<&Binding> {
        self.verified
            .get(&item.id)
            .filter(|row| row.revision == item.revision)
    }

    pub fn row(&self, item: &Account) -> Value {
        let binding = self.record(item);
        json!({"id":item.id,"name":item.name,"revision":item.revision,
            "bound":binding.is_some(),"observed_at":binding.map(|b| b.observed_at),
            "selected":binding.is_some() && self.selected.as_ref()==Some(&item.id)})
    }

    pub async fn preview(&self, ctx: &Context<'_>, id: Uuid) -> Outcome<Plan> {
        let (task, proof) = ctx.app.management.login.verified(ctx, id)?;
        task.account.check(ctx.app, task.generation).await?;
        let item = &task.account;
        Ok(Plan::new(
            json!({
                "app":item.app,"account":item.name,"id":item.id,"revision":item.revision,
                "before":self.selected,"after":proof.view(),
                "impact":"确认时再次核对身份，仅为当前管理员选择此目标上的受管账号。已有实例与客户端默认登录保持原样。",
                "recovery":"重新核实并选择之前的受管账号。"
            }),
            json!({"revision":self.revision,"proof":proof}),
        ))
    }

    pub async fn apply(mut self, ctx: &Context<'_>, id: Uuid, plan: Plan) -> Outcome<Value> {
        let (task, proof) = ctx.app.management.login.verified(ctx, id)?;
        let item = &task.account;
        if plan.guard["revision"] != self.revision
            || plan.guard["proof"] != json!(proof)
            || item.app != "codex"
        {
            return Err(changed());
        }
        ctx.check()?;
        let live = runner::recheck(ctx.app, item, task.generation)
            .await
            .ok_or_else(changed)?;
        if live != proof {
            return Err(changed());
        }
        self.verified.insert(
            item.id.clone(),
            Binding {
                revision: item.revision,
                observed_at: now(),
                proof: live,
            },
        );
        let result = self.select(ctx, item)?;
        ctx.app.management.login.complete(id);
        Ok(result)
    }

    pub fn switch_preview(&self, item: &Account) -> Outcome<Plan> {
        let old = self.record(item).ok_or_else(denied)?;
        Ok(Plan::new(
            json!({"app":item.app,"account":item.name,"id":item.id,"revision":item.revision,
                "before":self.selected,"after":old.proof.view(),
                "impact":"再次核对账号与工作区，只改变当前管理员后续创建实例时的默认选择。"}),
            json!({"revision":self.revision,"account":item,"proof":old.proof}),
        ))
    }

    pub fn select(mut self, ctx: &Context<'_>, item: &Account) -> Outcome<Value> {
        self.selected = Some(item.id.clone());
        self.verified
            .get_mut(&item.id)
            .ok_or_else(changed)?
            .observed_at = now();
        self.revision = self.revision.checked_add(1).ok_or_else(changed)?;
        ctx.check()?;
        ctx.app
            .core
            .store()
            .set(&key(ctx.actor, &item.app), &self)
            .map_err(storage)?;
        Ok(self.row(item))
    }
}

/// Passive preflight for instance previews and creation. This does not start
/// the native client and is not enough to authorize a launch.
pub(crate) async fn bound_revision(
    app: &App,
    actor: &Actor,
    app_id: &str,
    account_id: &str,
) -> Outcome<u64> {
    if app_id != "codex" {
        return Err(denied());
    }
    let item = accounts::get(app, app_id, account_id, app.core.generation().await).await?;
    let existing = Bindings::load(app, actor, app_id)?;
    Ok(existing.record(&item).ok_or_else(denied)?.revision)
}

/// W07 calls this only at an authorized launch, never during listing or
/// preview. Require both the approved revision and freshly re-read identity.
pub(crate) async fn bound(
    app: &App,
    actor: &Actor,
    app_id: &str,
    account_id: &str,
) -> Outcome<u64> {
    if app_id != "codex" {
        return Err(denied());
    }
    let generation = app.core.generation().await;
    let item = accounts::get(app, app_id, account_id, generation).await?;
    let existing = Bindings::load(app, actor, app_id)?;
    let expected = existing.record(&item).ok_or_else(denied)?;
    let live = runner::recheck(app, &item, generation)
        .await
        .ok_or_else(changed)?;
    let after = Bindings::load(app, actor, app_id)?;
    if expected.proof != live
        || after.revision != existing.revision
        || after.grant != existing.grant
    {
        return Err(changed());
    }
    Ok(item.revision)
}
