//! Per-page capability, never a durable bearer. The generic administrator
//! assertion and a currently authorized, pinned peer connection are still
//! required on every use, including the return leg of an in-flight read.
use super::{Actor, Context, Outcome, Plan, changed, decode, denied, invalid, storage};
use agentdrome_contracts::now;
use agentdrome_core::Origin;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    sync::{Mutex, MutexGuard},
    time::{Duration, Instant},
};
use uuid::Uuid;

#[derive(Default)]
pub struct Access(Mutex<Vec<Grant>>);

#[derive(Clone)]
pub(super) struct Grant {
    actor: Actor,
    source: Option<String>,
    revision: u64,
    pub generation: u64,
    pub id: Uuid,
    expires_at: i64,
    deadline: Instant,
}

impl Grant {
    fn active(&self, generation: u64) -> bool {
        self.generation == generation && now() < self.expires_at && Instant::now() < self.deadline
    }

    fn owner(&self, actor: &Actor, revision: u64, source: Option<&str>) -> bool {
        self.actor.owner == actor.owner
            && self.actor.session == actor.session
            && self.actor.generation == actor.generation
            && self.revision == revision
            && self.source.as_deref() == source
    }

    pub fn origin(&self) -> Origin {
        Origin::Scoped {
            id: self.id,
            generation: self.generation,
            until: self.deadline,
        }
    }

    pub fn check(&self, ctx: &Context<'_>) -> Outcome<()> {
        ctx.check()?;
        ctx.app
            .management
            .sessions
            .find(ctx, self.id, self.generation)?;
        Ok(())
    }
}

impl Access {
    fn lock(&self) -> Outcome<MutexGuard<'_, Vec<Grant>>> {
        let mut grants = self.0.lock().map_err(storage)?;
        grants.retain(|grant| grant.active(grant.generation));
        Ok(grants)
    }

    fn find(&self, ctx: &Context<'_>, id: Uuid, generation: u64) -> Outcome<Grant> {
        self.lock()?
            .iter()
            .find(|g| {
                g.id == id && g.owner(ctx.actor, ctx.revision, ctx.source) && g.active(generation)
            })
            .cloned()
            .ok_or_else(denied)
    }

    fn current(&self, ctx: &Context<'_>) -> Outcome<Option<Uuid>> {
        Ok(self
            .lock()?
            .iter()
            .find(|g| g.actor.owner == ctx.actor.owner)
            .map(|g| g.id))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DurationChoice {
    seconds: u32,
}

fn duration(input: Value) -> Outcome<u32> {
    let request: DurationChoice = decode(input)?;
    match request.seconds {
        30 | 60 | 300 | 900 => Ok(request.seconds),
        _ => Err(invalid()),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Permit {
    grant_id: Uuid,
}

pub(super) async fn grant(ctx: &Context<'_>, id: Uuid) -> Outcome<Grant> {
    let generation = ctx.app.core.generation().await;
    ctx.app.management.sessions.find(ctx, id, generation)
}

pub(super) async fn status(ctx: &Context<'_>, input: Value) -> Outcome<Value> {
    let permit: Permit = decode(input)?;
    let active = grant(ctx, permit.grant_id).await?;
    Ok(json!({"enabled":true,"expires_at":active.expires_at}))
}

pub(super) async fn preview(ctx: &Context<'_>, input: Value) -> Outcome<Plan> {
    if ctx.action.id == "sessions.close" {
        let permit: Permit = decode(input)?;
        let active = grant(ctx, permit.grant_id).await?;
        return Ok(Plan::new(
            json!({"expires_at":active.expires_at,
            "impact":"停止本页后续读取并清空已显示的对话。"}),
            Value::Null,
        ));
    }
    let seconds = duration(input)?;
    let generation = ctx.app.core.generation().await;
    crate::library::check_plugin(&ctx.app.core, generation).await?;
    let old = ctx.app.management.sessions.current(ctx)?;
    Ok(Plan::new(
        json!({
            "app":"codex","seconds":seconds,
            "impact":"允许此页检索、阅读目标节点默认 Codex 目录和阅读器副本中的对话，可能含私密信息。旧页面的同一管理员授权立即失效。",
            "warning":"不含原生备份、恢复和启动授权。导出与分类修改需额外权限。"
        }),
        json!({"generation":generation,"previous":old}),
    ))
}

pub(super) async fn apply(ctx: &Context<'_>, input: Value, plan: Plan) -> Outcome<Value> {
    let access = &ctx.app.management.sessions;
    if ctx.action.id == "sessions.close" {
        let permit: Permit = decode(input)?;
        grant(ctx, permit.grant_id).await?.check(ctx)?;
        access.lock()?.retain(|g| g.id != permit.grant_id);
        return Ok(json!({"enabled":false}));
    }
    let seconds = duration(input)?;
    let generation = ctx.app.core.generation().await;
    crate::library::check_plugin(&ctx.app.core, generation).await?;
    if plan.guard != json!({"generation":generation,"previous":access.current(ctx)?}) {
        return Err(changed());
    }
    ctx.check()?;
    let mut grants = access.lock()?;
    grants.retain(|g| g.actor.owner != ctx.actor.owner && g.generation == generation);
    if grants.len() >= 32 {
        return Err(denied());
    }
    let id = Uuid::new_v4();
    let expires_at = now() + i64::from(seconds);
    grants.push(Grant {
        id,
        generation,
        expires_at,
        actor: ctx.actor.clone(),
        revision: ctx.revision,
        source: ctx.source.map(str::to_owned),
        deadline: Instant::now() + Duration::from_secs(u64::from(seconds)),
    });
    Ok(json!({"enabled":true,"grant_id":id,"expires_at":expires_at}))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::management::contract::Owner;

    fn fixture() -> Grant {
        Grant {
            actor: Actor {
                owner: Owner {
                    issuer: "hub".into(),
                    operator: "operator".into(),
                },
                session: "administrator".into(),
                generation: 2,
                verified_until: now() + 100,
            },
            source: Some("connection".into()),
            revision: 3,
            generation: 4,
            id: Uuid::new_v4(),
            expires_at: now() + 60,
            deadline: Instant::now() + Duration::from_secs(60),
        }
    }

    #[test]
    fn grants_are_bound_to_owner_session_delegation_and_connection() {
        let grant = fixture();
        let actor = &grant.actor;
        let source = grant.source.as_deref();
        assert!(grant.owner(actor, 3, source));
        assert!(!grant.owner(actor, 4, source));
        assert!(!grant.owner(actor, 3, None));
        assert!(!grant.owner(actor, 3, Some("new connection")));
        for variant in 0..4 {
            let mut other = actor.clone();
            match variant {
                0 => other.owner.issuer = "new issuer".into(),
                1 => other.owner.operator = "new administrator".into(),
                2 => other.generation += 1,
                _ => other.session = "new session".into(),
            }
            assert!(!grant.owner(&other, 3, source));
        }
    }

    #[test]
    fn either_deadline_or_registry_replacement_invalidates_access() {
        let mut grant = fixture();
        assert!(grant.active(4));
        assert!(!grant.active(5));
        grant.expires_at = now();
        assert!(!grant.active(4));
        grant.expires_at = now() + 600;
        grant.deadline = Instant::now();
        assert!(!grant.active(4));
        let access = Access(Mutex::new(vec![grant]));
        assert!(access.lock().unwrap().is_empty());
    }

    #[test]
    fn duration_is_a_fixed_choice_and_cannot_carry_a_target_override() {
        for value in [30, 60, 300, 900] {
            assert_eq!(duration(json!({"seconds":value})).unwrap(), value);
        }
        for value in [0, 1, 31, 899, 901, u32::MAX] {
            assert!(duration(json!({"seconds":value})).is_err());
        }
        assert!(duration(json!({"seconds":60,"instance":"other"})).is_err());
    }
}
