//! Install exactly the TLS trust set that was checked. All writers hold the
//! management mutation gate. Pairing and delegation survive a restart together.
use super::{authority, changed, denied, storage};
use crate::host::App;
use agentdrome_contracts::{Audit, Outcome, Role, now};
use agentdrome_transport::{Peer, PublicIdentity, check_peers};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

pub(super) fn identity(id: &PublicIdentity) -> Outcome<Value> {
    Ok(json!({"id":id.id, "name":id.name,"fingerprint":id.fingerprint().map_err(storage)?}))
}

pub(super) fn find(app: &App, id: Uuid) -> Outcome<Peer> {
    let id = id.to_string();
    app.network
        .peers()
        .into_iter()
        .find(|p| p.identity.id == id)
        .ok_or_else(changed)
}

type Pins = BTreeMap<String, String>;

fn validate(app: &App, peers: &[Peer]) -> Outcome<Pins> {
    check_peers(&app.public, app.core.node.role, peers).map_err(|_| changed())?;
    let mut pins: Pins = app
        .core
        .store()
        .get("node_pins")
        .map_err(storage)?
        .unwrap_or_default();
    if app.core.node.role == Role::Hub {
        for peer in peers {
            let id = peer.identity.id.clone();
            let fingerprint = peer.identity.fingerprint().map_err(storage)?;
            if pins.get(&id).is_some_and(|pin| *pin != fingerprint) {
                return Err(denied());
            }
            pins.insert(id, fingerprint);
        }
    }
    Ok(pins)
}

pub(super) fn check_add(app: &App, peer: &Peer) -> Outcome<()> {
    let mut peers = app.network.peers();
    peers.push(peer.clone());
    validate(app, &peers).map(|_| ())
}

pub(super) fn change(app: &App, peer: &Peer, add: bool, scopes: BTreeSet<String>) -> Outcome<()> {
    let mut peers = app.network.peers();
    if add {
        peers.push(peer.clone());
    } else {
        let pos = peers.iter().position(|p| p == peer).ok_or_else(changed)?;
        peers.remove(pos);
    }
    let pins = validate(app, &peers)?;
    let revision = super::revision(app)?.checked_add(1).ok_or_else(denied)?;
    let mut updates = vec![
        ("paired", json!(peers)),
        ("management.membership.v1", json!(revision)),
    ];
    let role = app.core.node.role;
    let destination = match role {
        Role::Hub => {
            updates.push(("node_pins", json!(pins)));
            None
        }
        Role::Node => {
            let destination = peers
                .first()
                .map(Peer::destination)
                .transpose()
                .map_err(storage)?;
            let grant = authority::Delegation::load(app)?.replace(destination.clone(), scopes)?;
            updates.push((authority::KEY, json!(grant)));
            destination
        }
        Role::Standalone => return Err(denied()),
    };
    app.network
        .replace_peers_with(peers, || {
            app.core.store().set_many_with_audit(
                &updates,
                &Audit {
                    id: Uuid::new_v4().to_string(),
                    at: now(),
                    operation: None,
                    capability: if add { "pair.add" } else { "pair.remove" }.into(),
                    app: String::new(),
                    instance: "default".into(),
                    plugin: "host".into(),
                    status: "ok".into(),
                    message: peer.identity.id.clone(),
                },
            )?;
            if role == Role::Node {
                app.core.replace_hub(destination)?;
            }
            Ok(())
        })
        .map_err(storage)?;
    Ok(())
}
