//! Online pairing is deliberately separate from an authenticated control
//! session. Invitation possession authorizes one request, never a command.
mod enroll;
mod state;
mod trust;

use super::{authority, contract::*, denied, invalid, storage};
use crate::host::App;
use agentdrome_contracts::{Outcome, Role};
use agentdrome_transport::Peer;
use async_trait::async_trait;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{collections::BTreeSet, net::SocketAddr};
use uuid::Uuid;

pub use state::State;
use state::{Code, Invitation, Phase};

pub struct Pairing;

static ACTIONS: &[Action] = &[
    Action::new("pairing.view", "查看本机配对", "pairing.read", Risk::Read).local(),
    Action::new(
        "pairing.invite",
        "创建一次性邀请",
        "pairing.manage",
        Risk::Privileged,
    )
    .local()
    .one_time(),
    Action::new(
        "pairing.join",
        "申请加入中心",
        "pairing.manage",
        Risk::Privileged,
    )
    .local(),
    Action::new(
        "pairing.approve",
        "核准新节点",
        "pairing.manage",
        Risk::Privileged,
    )
    .local(),
    Action::new(
        "pairing.cancel",
        "取消配对申请",
        "pairing.manage",
        Risk::Privileged,
    )
    .local(),
    Action::new(
        "pairing.remove",
        "解除设备配对",
        "pairing.manage",
        Risk::Privileged,
    )
    .local(),
];

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Join {
    code: String,
    scopes: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Selection {
    id: Uuid,
}

impl super::Management {
    /// Only advertise an explicit dial address. Neither a wildcard bind nor
    /// a browser-controlled Host header is a usable peer address.
    pub fn listening(&self, address: Option<SocketAddr>) -> anyhow::Result<()> {
        let Some(address) = address else {
            return Ok(());
        };
        let endpoint = match std::env::var("AGENTDROME_PEER_ENDPOINT") {
            Ok(endpoint) => endpoint,
            Err(_) if !address.ip().is_unspecified() => format!("wss://{address}"),
            Err(_) => return Ok(()),
        };
        agentdrome_transport::check_endpoint(&endpoint)?;
        self.pairing
            .endpoint
            .set(endpoint)
            .map_err(|_| anyhow::anyhow!("peer endpoint already configured"))
    }
}

fn joining(app: &App, input: Value) -> Outcome<(Code, BTreeSet<String>)> {
    let Join { code, scopes } = decode(input)?;
    let count = scopes.len();
    let scopes: BTreeSet<_> = scopes.into_iter().collect();
    if count != scopes.len() {
        return Err(invalid());
    }
    authority::validate(&scopes)?;
    let code = Code::parse(app, &code)?;
    app.management.pairing.book()?.can_join(&code)?;
    trust::check_add(app, &code.hub)?;
    Ok((code, scopes))
}

fn view(app: &App) -> Outcome<Value> {
    let state = &app.management.pairing;
    let book = state.book()?;
    let nodes = app.network.nodes();
    let peers: Vec<_> = app
        .network
        .peers()
        .iter()
        .map(|peer| {
            let node = nodes
                .iter()
                .find(|n| n.id == peer.identity.id)
                .ok_or_else(changed)?;
            let mut value = trust::identity(&peer.identity)?;
            value["online"] = json!(node.online);
            value["last_seen"] = json!(node.last_seen);
            Ok(value)
        })
        .collect::<Outcome<_>>()?;
    let invitations = book
        .invitations
        .iter()
        .map(Invitation::view)
        .collect::<Outcome<Vec<_>>>()?;
    Ok(
        json!({"identity":trust::identity(&app.public)?, "endpoint":state.endpoint.get(), "peers":peers,
        "invitations":invitations, "joining":book.joining.as_ref().map(Invitation::view).transpose()?}),
    )
}

fn proposal(ctx: &Context<'_>, input: Value) -> Outcome<Plan> {
    let app = ctx.app;
    let state = &app.management.pairing;
    let mut review = match ctx.action.id {
        "pairing.invite" if app.core.node.role == Role::Hub => {
            empty(&input)?;
            let peer = state.hub(app)?;
            json!({"hub":trust::identity(&app.public)?, "endpoint":peer.endpoint,
                "impact":"仅允许一台节点在三分钟内提出申请。收到申请后仍需核准对方指纹和权限。",
                "recovery":"在本页取消邀请，或等待邀请过期。"})
        }
        "pairing.join" => {
            let (code, scopes) = joining(app, input)?;
            json!({"id":code.id(), "hub":trust::identity(&code.hub.identity)?, "endpoint":code.hub.endpoint,
                "expires_at":code.expires_at,"scopes":scopes,
                "impact":"请与中心持有人核对完整指纹。核准后会向该中心投递新的计量，并仅委托所列管理权限。",
                "recovery":"等待核准时可取消申请。配对后可在本机撤回委托或解除配对。"})
        }
        "pairing.approve" | "pairing.cancel" => {
            let Selection { id } = decode(input)?;
            let mut book = state.book()?;
            let entry = book.active(id)?;
            let mut invitation = entry.view()?;
            if ctx.action.id == "pairing.approve" {
                if app.core.node.role != Role::Hub || entry.phase != Phase::Pending {
                    return Err(denied());
                }
                trust::check_add(app, entry.peer.as_ref().ok_or_else(changed)?)?;
                invitation["impact"] =
                    json!("请与节点持有人核对完整指纹。节点确认后才建立连接并接收计量。");
                invitation["recovery"] = json!("双方可在本机解除配对。账号分配另行核准。");
            } else {
                invitation["impact"] = json!("停止本机的此次配对，不改变已连接的设备。");
                invitation["recovery"] = json!("如需重试，请由中心创建新邀请。");
            }
            invitation
        }
        "pairing.remove" => {
            let Selection { id } = decode(input)?;
            let peer: Peer = trust::find(app, id)?;
            json!({"peer":trust::identity(&peer.identity)?, "endpoint":peer.endpoint,
                "impact":"本机将立即断开连接并移除信任。对端会显示离线，请在对端单独移除记录。历史数据保留。",
                "recovery":"重新创建邀请并核准双方指纹，旧委托不会恢复。"})
        }
        _ => return Err(denied()),
    };
    review["target"] = trust::identity(&app.public)?;
    // Bind removal to the actual pairing and grant revisions. An intervening
    // revoke/re-pair must not authorize removal of the new relationship.
    let guard = json!({"review":review, "grant":authority::Delegation::load(app)?.revision,
        "membership":revision(app)?});
    Ok(Plan::new(review, guard))
}

fn revision(app: &App) -> Outcome<u64> {
    Ok(app
        .core
        .store()
        .get("management.membership.v1")
        .map_err(storage)?
        .unwrap_or_default())
}

#[async_trait]
impl Module for Pairing {
    fn actions(&self) -> &'static [Action] {
        ACTIONS
    }
    async fn query(&self, ctx: &Context<'_>, input: Value) -> Outcome<Value> {
        empty(&input)?;
        view(ctx.app)
    }
    async fn preview(&self, ctx: &Context<'_>, input: Value) -> Outcome<Plan> {
        proposal(ctx, input)
    }
    async fn apply(&self, ctx: &Context<'_>, input: Value, plan: Plan) -> Outcome<Value> {
        let app = ctx.app;
        let state = &app.management.pairing;
        if proposal(ctx, input.clone())?.guard != plan.guard {
            return Err(changed());
        }
        ctx.check()?;
        match ctx.action.id {
            "pairing.invite" => return state.book()?.issue(state.hub(app)?, ctx.actor),
            "pairing.join" => {
                let (code, scopes) = joining(app, input)?;
                enroll::join(app, ctx.actor, code, scopes).await?;
            }
            "pairing.approve" => {
                let Selection { id } = decode(input)?;
                state.book()?.approve(app, ctx.actor, id)?;
            }
            "pairing.cancel" => {
                let Selection { id } = decode(input)?;
                state.book()?.active(id)?.phase = Phase::Cancelled;
            }
            "pairing.remove" => {
                let Selection { id } = decode(input)?;
                let peer = trust::find(app, id)?;
                trust::change(app, &peer, false, BTreeSet::new())?;
                app.management
                    .console()?
                    .controls
                    .recheck_schedule(app.core.store())?;
                // Prevent old receipts from admitting the same node on a
                // later pairing, even with an identical certificate.
                let mut book = state.book()?;
                for entry in &mut book.invitations {
                    if entry.peer.as_ref() == Some(&peer) {
                        entry.phase = Phase::Cancelled;
                    }
                }
                if book
                    .joining
                    .as_ref()
                    .is_some_and(|e| e.peer.as_ref() == Some(&peer))
                {
                    book.joining = None;
                }
            }
            _ => return Err(invalid()),
        }
        view(app)
    }
}
