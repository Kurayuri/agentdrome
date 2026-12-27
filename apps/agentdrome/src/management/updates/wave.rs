//! The hub admits exactly one device per approval. Durable state describes
//! intent only. Every decision, including confirmation after a preview,
//! checks the actual signed version and operation on each live participant.
use super::super::{
    contract::{Command, Context, Plan, changed, decode},
    denied, forward_update, storage,
};
use crate::supervisor::updates::{self, Build, Change, Phase, Report};
use agentdrome_contracts::{Fault, Outcome, Role, now};
use futures_util::{StreamExt, stream};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use uuid::Uuid;

const KEY: &str = "management.updates.wave.v1";

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Selection {
    node: String,
    rollback: bool,
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Attempt {
    id: Uuid,
    approval: Uuid,
    rollback: bool,
    pilot: bool,
}

/// The private target ticket stays in the journal. After durable local
/// cancellation only this node/operation pair is eligible for cleanup.
pub(in crate::management) struct Cancellation {
    node: String,
    id: Uuid,
    revision: u64,
}

pub(in crate::management) fn cancellation(
    draft: &super::super::journal::Pending,
) -> Option<Cancellation> {
    let selection: Selection = decode(draft.input.clone()).ok()?;
    Some(Cancellation {
        node: selection.node,
        id: decode(draft.plan.guard["operation"].clone()).ok()?,
        revision: draft.revision,
    })
}

impl Cancellation {
    pub(in crate::management) async fn cancel(
        self,
        app: &crate::host::App,
        actor: &super::super::Actor,
        operation: Uuid,
    ) {
        let Ok((_, action)) = super::super::lookup("updates.wave") else {
            return;
        };
        let ctx = Context {
            app,
            actor,
            operation,
            action,
            source: None,
            scope: &super::super::Scope::default(),
            revision: self.revision,
        };
        // A failed peer request never undoes local cancellation. The peer
        // expires its own preview even across a lost link or hub restart.
        let _ = tokio::time::timeout(
            std::time::Duration::from_secs(3),
            forward_update(&ctx, &self.node, Command::Cancel { id: self.id }),
        )
        .await;
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Campaign {
    hub: String,
    installation: Option<Uuid>,
    release: Build,
    halted: bool,
    members: BTreeMap<String, Attempt>,
}

struct Target {
    name: String,
    session: Option<String>,
    report: Option<Report>,
}

struct Scan {
    local: Report,
    campaign: Campaign,
    peers: BTreeMap<String, Target>,
}

async fn read(ctx: &Context<'_>, node: &str) -> Outcome<Report> {
    let response = forward_update(
        ctx,
        node,
        Command::Query {
            action: "updates.status".into(),
            input: json!({}),
        },
    )
    .await?;
    let report: Report = decode(response["result"].clone())?;
    if report.node != node || report.pid == 0 {
        return Err(changed());
    }
    Ok(report)
}

fn completed(local: &Report, status: &Report, attempt: &Attempt) -> bool {
    !attempt.rollback
        && status.healthy
        && status.grant.is_some()
        && status.current == local.current
        && status.key_id == local.key_id
        && status.installation == Some(attempt.id)
        && status.receipt(attempt.id).is_ok_and(|row| {
            row.phase == Phase::Healthy
                && row.to == local.current
                && matches!(&row.change, Change::Switch {release} if release == &local.current.id)
        })
}

impl Scan {
    async fn load(ctx: &Context<'_>) -> Outcome<Self> {
        if ctx.app.core.node.role != Role::Hub || !ctx.actor.local_to(ctx.app) {
            return Err(denied());
        }
        let local = updates::status(ctx.app).await?;
        let prior: Option<Campaign> = ctx.app.core.store().get(KEY).map_err(storage)?;
        let campaign = prior
            .filter(|old| {
                old.hub == local.node
                    && old.installation == local.installation
                    && old.release == local.current
            })
            .unwrap_or_else(|| Campaign {
                hub: local.node.clone(),
                installation: local.installation,
                release: local.current.clone(),
                halted: false,
                members: BTreeMap::new(),
            });
        let peers = stream::iter(ctx.app.network.peers())
            .map(|p| async move {
                let id = p.identity.id;
                let session = ctx.app.network.session_id(&id);
                let report = if session.is_some() {
                    read(ctx, &id).await.ok()
                } else {
                    None
                };
                (
                    id,
                    Target {
                        name: p.identity.name,
                        session,
                        report,
                    },
                )
            })
            .buffer_unordered(4)
            .collect()
            .await;
        Ok(Self {
            local,
            campaign,
            peers,
        })
    }

    fn done(&self, node: &str, attempt: &Attempt) -> bool {
        self.peers
            .get(node)
            .and_then(|p| p.report.as_ref())
            .is_some_and(|report| completed(&self.local, report, attempt))
    }

    fn admitted(&self, node: &str, rollback: bool) -> bool {
        let Some(report) = self.peers.get(node).and_then(|p| p.report.as_ref()) else {
            return false;
        };
        if report.grant.is_none()
            || report.free < report.required
            || report.key_id != self.local.key_id
        {
            return false;
        }
        if rollback {
            return (report.healthy || report.maintenance) && report.previous.is_some();
        }
        if !report.healthy
            || !self.local.healthy
            || self.campaign.installation.is_none()
            || self.campaign.halted
            || report.current == self.local.current
            || !report.releases.contains(&self.local.current)
        {
            return false;
        }
        // A failed pilot can be explicitly retried on the same node. It never
        // authorizes any other participant while disconnected or unhealthy.
        self.campaign
            .members
            .iter()
            .all(|(id, attempt)| id == node || self.done(id, attempt))
    }

    fn pilot(&self, node: &str) -> bool {
        self.campaign.members.is_empty() || self.campaign.members.get(node).is_some_and(|m| m.pilot)
    }

    fn guard(&self, ctx: &Context<'_>, choice: &Selection) -> Outcome<Value> {
        if !self.admitted(&choice.node, choice.rollback) {
            return Err(changed());
        }
        let mut links = BTreeMap::new();
        for id in self
            .campaign
            .members
            .keys()
            .filter(|_| !choice.rollback)
            .chain([&choice.node])
        {
            let target = self.peers.get(id).ok_or_else(changed)?;
            let session = target.session.as_ref().ok_or_else(changed)?;
            let report = target.report.as_ref().ok_or_else(changed)?;
            if ctx.app.network.session_id(id).as_ref() != Some(session) {
                return Err(changed());
            }
            links.insert(id, (session, report.pid, report.revision, report.grant));
        }
        Ok(
            json!({"choice":choice,"campaign":self.campaign,"key":self.local.key_id,"links":links,"revision":self.local.revision}),
        )
    }
}

pub(super) async fn overview(ctx: &Context<'_>) -> Outcome<Value> {
    let scan = Scan::load(ctx).await?;
    let peers = scan.peers.iter().map(|(id,peer)| {
        let report = peer.report.as_ref();
        let attempt = scan.campaign.members.get(id);
        let phase = attempt.and_then(|m|report?.receipt(m.id).ok()).map(|r| r.phase);
        json!({"node":id,"name":peer.name,"online":peer.session.is_some(),"observed":report.is_some(),
            "version":report.map(|s|&s.current.version),"digest":report.map(|s|&s.current.sha256),
            "healthy":report.is_some_and(|s|s.healthy),"attempt":attempt,"phase":phase,
            "delegated":report.is_some_and(|s|s.grant.is_some()),
            "verified":attempt.is_some_and(|a|scan.done(id,a)),
            "pilot":scan.pilot(id),"allow":scan.admitted(id,false),"rollback":scan.admitted(id,true)})
    }).collect::<Vec<_>>();
    let blocked = scan.campaign.halted
        || scan
            .campaign
            .members
            .iter()
            .any(|(id, m)| !scan.done(id, m));
    Ok(
        json!({"observed_at":now(),"installation":scan.local.installation,"release":scan.local.current,
        "blocked":blocked,"halted":scan.campaign.halted,"peers":peers}),
    )
}

pub(super) async fn preview(ctx: &Context<'_>, choice: Selection) -> Outcome<Plan> {
    let scan = Scan::load(ctx).await?;
    let guard = scan.guard(ctx, &choice)?;
    let node = scan.peers.get(&choice.node).ok_or_else(changed)?;
    let report = node.report.as_ref().ok_or_else(changed)?;
    let (change, expected) = if choice.rollback {
        (
            Change::Rollback {},
            report.previous.as_ref().ok_or_else(changed)?,
        )
    } else {
        (
            Change::Switch {
                release: scan.local.current.id.clone(),
            },
            &scan.local.current,
        )
    };
    let response = forward_update(
        ctx,
        &choice.node,
        Command::Preview {
            action: "updates.target".into(),
            input: json!(change),
        },
    )
    .await?;
    let operation: Uuid = decode(response["operation"]["id"].clone())?;
    let ticket = response["ticket"].as_str().ok_or_else(changed)?;
    let mut review = response["review"].clone();
    if review["target"] != choice.node
        || review["sha256"] != expected.sha256
        || review["after"] != expected.version
        || review["version"] != expected.id
        || response["operation"]["action"] != "updates.target"
        || response["operation"]["state"] != "preview"
        || scan.guard(ctx, &choice)? != guard
    {
        return Err(changed());
    }
    review["stage"] = json!(if choice.rollback {
        "停止扩批，回退选中节点"
    } else if scan.pilot(&choice.node) {
        "首台试点"
    } else {
        "扩批一台，已核对此前节点"
    });
    review["peer"] = json!(node.name);
    review["id"] = json!(operation);
    Ok(Plan::new(
        review,
        json!({"guard":guard,"operation":operation,"ticket":ticket}),
    ))
}

pub(super) async fn confirm(ctx: &Context<'_>, choice: Selection, plan: Plan) -> Outcome<Value> {
    let mut scan = Scan::load(ctx).await?;
    let id: Uuid = decode(plan.guard["operation"].clone())?;
    let ticket: String = decode(plan.guard["ticket"].clone())?;
    if scan.guard(ctx, &choice)? != plan.guard["guard"] {
        return Err(changed());
    }
    let attempt = Attempt {
        id,
        approval: ctx.operation,
        pilot: scan.pilot(&choice.node),
        rollback: choice.rollback,
    };
    scan.campaign.members.insert(choice.node.clone(), attempt);
    scan.campaign.halted |= choice.rollback;
    // A dropped reply cannot lose the target ID or turn a submission into
    // a health receipt. Only a subsequent live Status can admit a new node.
    ctx.check()?;
    ctx.app
        .core
        .store()
        .set(KEY, &scan.campaign)
        .map_err(storage)?;
    let response = forward_update(ctx, &choice.node, Command::Confirm { id, ticket }).await?;
    if response["operation"]["id"] != json!(id)
        || response["operation"]["state"] != "succeeded"
        || response["result"]["accepted"] != true
    {
        return Err(Fault::new(
            "outcome_unknown",
            "Check the target release receipt",
        ));
    }
    Ok(json!({"id":id,"accepted":true}))
}

#[cfg(test)]
mod tests;
