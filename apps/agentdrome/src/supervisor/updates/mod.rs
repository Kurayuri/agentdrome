//! Client side of the validated supervisor channel. No filesystem layout,
//! backup key material or raw failure output crosses the Web interface.
mod archives;
mod catalog;
mod engine;
mod model;

use super::{LINK, wire};
use crate::host::App;
use agentdrome_contracts::{Fault, Outcome};
use anyhow::{Result, bail};
pub(crate) use catalog::{Build, version};
pub(crate) use engine::{Engine, Program};
pub(crate) use model::{Change, Health, Phase, Plan, Reply, Report, Request};
use uuid::Uuid;

fn unavailable() -> Fault {
    Fault::new("unavailable", "No verified release catalog or supervisor")
}

pub(crate) async fn admit(app: &App) -> Result<bool> {
    let Some(link) = LINK.get() else {
        return Ok(true);
    };
    if link.maintenance {
        return Ok(true);
    }
    match wire::request(link.channel, wire::Request::Health(Health::read(app).await)).await? {
        wire::Reply::Ok => Ok(true),
        wire::Reply::Trial => Ok(false),
        _ => bail!("release health check rejected"),
    }
}

async fn call(request: Request) -> Outcome<Reply> {
    let link = LINK.get().ok_or_else(unavailable)?;
    let response = wire::request(link.channel, wire::Request::Update(request))
        .await
        .map_err(|_| Fault::new("outcome_unknown", "Check the release operation"))?;
    match response {
        wire::Reply::Update(Reply::Conflict) => {
            Err(Fault::new("conflict", "Release state changed"))
        }
        wire::Reply::Update(reply) => Ok(reply),
        _ => Err(unavailable()),
    }
}

pub(crate) async fn status(app: &App) -> Outcome<Report> {
    match call(Request::Status(Health::read(app).await)).await? {
        Reply::Status(report)
            if report.node == app.core.node.id && report.pid == std::process::id() =>
        {
            Ok(*report)
        }
        _ => Err(unavailable()),
    }
}

pub(crate) async fn preview(app: &App, change: Change) -> Outcome<Plan> {
    match call(Request::Preview {
        change,
        health: Health::read(app).await,
    })
    .await?
    {
        Reply::Plan(plan) if plan.node == app.core.node.id => Ok(*plan),
        _ => Err(unavailable()),
    }
}

pub(crate) async fn apply(app: &App, id: Uuid, plan: Plan) -> Outcome<()> {
    match call(Request::Apply {
        id,
        change: plan.change,
        guard: plan.guard,
        health: Health::read(app).await,
    })
    .await?
    {
        Reply::Accepted => Ok(()),
        _ => Err(unavailable()),
    }
}
