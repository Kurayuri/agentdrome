use super::{Actor, App, authority, changed, denied, invalid, storage, trust};
use agentdrome_contracts::{Fault, Outcome, Role, now};
use agentdrome_transport::{Peer, check_peers};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeSet, VecDeque},
    sync::{Mutex, MutexGuard, OnceLock},
    time::{Duration, Instant},
};
use uuid::Uuid;
use zeroize::Zeroize;

pub(super) const TTL: i64 = 180;
const LIMIT: usize = 32;

#[derive(Default)]
pub struct State {
    pub(super) endpoint: OnceLock<String>,
    book: Mutex<Book>,
}

impl State {
    pub(super) fn book(&self) -> Outcome<MutexGuard<'_, Book>> {
        let mut book = self.book.lock().map_err(storage)?;
        book.expire();
        Ok(book)
    }
    pub(super) fn hub(&self, app: &App) -> Outcome<Peer> {
        let endpoint = self
            .endpoint
            .get()
            .ok_or_else(|| Fault::new("unavailable", "No enrollment listener"))?;
        Ok(Peer {
            identity: app.public.clone(),
            endpoint: Some(endpoint.clone()),
        })
    }
}

// Only an issued code has the actual secret. The hub's pending table keeps
// just the SHA-256 digest. Both endpoints discard the table on restart.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Code {
    pub hub: Peer,
    pub secret: String,
    pub expires_at: i64,
}

impl Drop for Code {
    fn drop(&mut self) {
        self.secret.zeroize();
    }
}

pub(super) fn digest(secret: &str) -> [u8; 32] {
    Sha256::digest(secret.as_bytes()).into()
}

impl Code {
    pub fn id(&self) -> Uuid {
        Uuid::from_bytes(digest(&self.secret)[..16].try_into().unwrap())
    }

    pub fn parse(app: &App, code: &str) -> Outcome<Self> {
        if app.core.node.role != Role::Node || code.len() > 65536 {
            return Err(invalid());
        }
        let bytes = URL_SAFE_NO_PAD
            .decode(code.strip_prefix("adp1.").ok_or_else(invalid)?)
            .map_err(|_| invalid())?;
        let code: Self = serde_json::from_slice(&bytes).map_err(|_| invalid())?;
        if code.secret.len() != 64
            || !code
                .secret
                .bytes()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
        {
            return Err(invalid());
        }
        if code.expires_at <= now() || code.expires_at > now() + TTL + 30 {
            return Err(Fault::new(
                "expired",
                "Invitation expired or device clocks disagree",
            ));
        }
        check_peers(&app.public, Role::Node, std::slice::from_ref(&code.hub))
            .map_err(|_| invalid())?;
        Ok(code)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Phase {
    Issued,
    Pending,
    Approved,
    Completed,
    Cancelled,
    Expired,
    Failed,
}
impl Phase {
    fn active(self) -> bool {
        matches!(self, Self::Issued | Self::Pending | Self::Approved)
    }
}

pub(super) struct Invitation {
    pub id: Uuid,
    pub hash: [u8; 32],
    pub expires_at: i64,
    deadline: Instant,
    pub phase: Phase,
    pub peer: Option<Peer>,
    pub scopes: BTreeSet<String>,
    pub actor: Actor,
}

impl Invitation {
    pub fn new(code: &Code, actor: &Actor, phase: Phase) -> Self {
        let seconds = (code.expires_at - now()).clamp(0, TTL);
        Self {
            id: code.id(),
            hash: digest(&code.secret),
            expires_at: code.expires_at,
            deadline: Instant::now() + Duration::from_secs(seconds as u64),
            phase,
            peer: None,
            scopes: BTreeSet::new(),
            actor: actor.clone(),
        }
    }

    fn expire(&mut self) {
        if self.phase.active() && (self.expires_at <= now() || self.deadline <= Instant::now()) {
            self.phase = Phase::Expired;
        }
    }

    pub fn view(&self) -> Outcome<Value> {
        let peer = self
            .peer
            .as_ref()
            .map(|p| trust::identity(&p.identity))
            .transpose()?;
        Ok(
            json!({"id":self.id, "state":self.phase, "expires_at":self.expires_at,
            "peer":peer, "scopes":self.scopes}),
        )
    }
}

#[derive(Default)]
pub(super) struct Book {
    pub invitations: VecDeque<Invitation>,
    pub joining: Option<Invitation>,
}

impl Book {
    pub fn expire(&mut self) {
        for entry in self.invitations.iter_mut().chain(self.joining.iter_mut()) {
            entry.expire();
        }
    }

    pub fn issue(&mut self, hub: Peer, actor: &Actor) -> Outcome<Value> {
        if self.invitations.len() == LIMIT {
            let i = self
                .invitations
                .iter()
                .rposition(|e| !e.phase.active())
                .ok_or_else(|| Fault::new("busy", "Too many open invitations"))?;
            self.invitations.remove(i);
        }
        let code = Code {
            hub,
            secret: crate::local::token(),
            expires_at: now() + TTL,
        };
        let encoded = URL_SAFE_NO_PAD.encode(serde_json::to_vec(&code).map_err(storage)?);
        self.invitations
            .push_front(Invitation::new(&code, actor, Phase::Issued));
        Ok(json!({"code":format!("adp1.{encoded}"),"id":code.id(),"expires_at":code.expires_at}))
    }

    pub fn can_join(&self, code: &Code) -> Outcome<()> {
        if self
            .joining
            .as_ref()
            .is_some_and(|entry| entry.phase.active() || entry.id == code.id())
        {
            return Err(changed());
        }
        Ok(())
    }
    pub fn pending(&mut self, id: Uuid) -> Outcome<&mut Invitation> {
        self.joining
            .as_mut()
            .filter(|e| e.id == id && e.phase == Phase::Pending)
            .ok_or_else(changed)
    }
    pub fn active(&mut self, id: Uuid) -> Outcome<&mut Invitation> {
        self.invitations
            .iter_mut()
            .chain(self.joining.iter_mut())
            .find(|entry| entry.id == id && entry.phase.active())
            .ok_or_else(changed)
    }

    pub fn approve(&mut self, app: &App, actor: &Actor, id: Uuid) -> Outcome<()> {
        let entry = self.active(id)?;
        if app.core.node.role != Role::Hub || entry.phase != Phase::Pending {
            return Err(denied());
        }
        trust::check_add(app, entry.peer.as_ref().ok_or_else(changed)?)?;
        authority::validate(&entry.scopes)?;
        entry.actor = actor.clone();
        entry.phase = Phase::Approved;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::management::contract::Owner;
    use anyhow::Result;

    fn operator(app: &App) -> Actor {
        Actor {
            owner: Owner {
                issuer: app.public.id.clone(),
                operator: Uuid::new_v4().to_string(),
            },
            session: Uuid::new_v4().simple().to_string(),
            generation: 1,
            verified_until: 0,
        }
    }

    #[tokio::test]
    async fn invitations_are_bounded_expire_by_either_clock_and_exclude_secrets() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let hub = App::open(&temp.path().join("center"), Some(Role::Hub), Some("center")).await?;
        let leaf = App::open(&temp.path().join("leaf"), Some(Role::Node), Some("leaf")).await?;
        let peer = Peer {
            identity: hub.public.clone(),
            endpoint: Some("wss://127.0.0.1:9000".into()),
        };
        let actor = operator(&hub);
        let mut book = Book::default();
        let issued = book.issue(peer.clone(), &actor)?;
        let text = issued["code"].as_str().unwrap();
        let code = Code::parse(&leaf, text)?;
        assert_eq!(issued["id"], code.id().to_string());
        assert!(Code::parse(&hub, text).is_err());
        let entry = book.active(code.id())?;
        assert!(!entry.view()?.to_string().contains(&code.secret));
        assert!(!entry.view()?.to_string().contains(text));
        entry.deadline = Instant::now();
        book.expire();
        assert_eq!(book.invitations[0].phase, Phase::Expired);
        assert!(book.active(code.id()).is_err());
        for _ in 0..LIMIT {
            book.issue(peer.clone(), &actor)?;
        }
        assert!(book.issue(peer.clone(), &actor).is_err());
        book.invitations[0].expires_at = now();
        book.expire();
        book.issue(peer, &actor)?;
        assert_eq!(book.invitations.len(), LIMIT);
        let mut code = code;
        for age in [-1, TTL + 60] {
            code.expires_at = now() + age;
            let raw = format!(
                "adp1.{}",
                URL_SAFE_NO_PAD.encode(serde_json::to_vec(&code)?)
            );
            assert!(matches!(Code::parse(&leaf,&raw),Err(e) if e.code=="expired"));
        }
        assert!(Code::parse(&leaf, &"x".repeat(65537)).is_err());
        Ok(())
    }

    #[tokio::test]
    async fn removal_revokes_delegation_and_a_new_key_cannot_inherit_a_node_uuid() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let hub = App::open(&temp.path().join("hub"), Some(Role::Hub), Some("hub")).await?;
        let leaf = App::open(&temp.path().join("leaf"), Some(Role::Node), Some("leaf")).await?;
        let other = App::open(&temp.path().join("other"), Some(Role::Node), Some("other")).await?;
        let owner = Peer {
            identity: hub.public.clone(),
            endpoint: Some("wss://127.0.0.1:9000".into()),
        };
        let member = Peer {
            identity: leaf.public.clone(),
            endpoint: None,
        };
        trust::change(&hub, &member, true, BTreeSet::new())?;
        trust::change(
            &leaf,
            &owner,
            true,
            BTreeSet::from(["collection.read".to_string()]),
        )?;
        let grant = authority::Delegation::load(&leaf)?;
        assert_eq!(grant.destination, Some(owner.destination()?));
        assert_eq!(grant.scopes.len(), 1);
        trust::change(&leaf, &owner, false, BTreeSet::new())?;
        trust::change(&hub, &member, false, BTreeSet::new())?;
        let empty = authority::Delegation::load(&leaf)?;
        assert!(empty.revision > grant.revision);
        assert!(empty.destination.is_none() && empty.scopes.is_empty());
        let mut changed = member.clone();
        changed.identity.certificate = other.public.certificate.clone();
        assert!(trust::check_add(&hub, &changed).is_err());
        assert!(trust::change(&hub, &changed, true, BTreeSet::new()).is_err());
        assert!(hub.network.peers().is_empty());
        assert!(
            hub.core
                .store()
                .get::<Vec<Peer>>("paired")?
                .unwrap()
                .is_empty()
        );
        trust::change(&hub, &member, true, BTreeSet::new())?;
        trust::change(&leaf, &owner, true, BTreeSet::new())?;
        assert!(authority::Delegation::load(&leaf)?.scopes.is_empty());
        Ok(())
    }
}
