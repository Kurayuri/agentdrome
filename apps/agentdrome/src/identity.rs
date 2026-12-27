//! One administrator per host, independent of the CLI and legacy browser grants.
//! Only public passkeys and their metadata survive a restart. WebAuthn ceremony
//! state, short-lived verification and login proofs never leave this process.
mod account;
mod ceremony;
mod session;
#[cfg(test)]
mod tests;

use crate::host::invalid;
use account::{Account, Bootstrap};
use agentdrome_contracts::{Audit, Fault, Outcome, now};
use agentdrome_core::Store;
use anyhow::{Context, Result, ensure};
use axum::http::{HeaderMap, Method, header};
use ceremony::{CHALLENGE_TTL, Pending};
use serde::Deserialize;
use serde_json::{Value, json};
use session::Sessions;
use std::{collections::HashMap, sync::Mutex};
use uuid::Uuid;
use webauthn_rs::prelude::{Url, Webauthn, WebauthnBuilder};

const PERMISSIONS: [&str; 4] = [
    "management.read",
    "management.write",
    "management.approve",
    "identity.manage",
];

/// An authenticated principal, never a bearer credential. A management preview
/// binds to the stable operator, the login session and the authority generation.
#[derive(Clone, PartialEq, Eq)]
pub struct Admin {
    pub operator: String,
    pub session: String,
    pub verified_until: i64,
    pub generation: u64,
}

pub struct Response {
    pub body: Value,
    pub cookie: Option<String>,
}
impl Response {
    fn json(body: Value) -> Self {
        Self { body, cookie: None }
    }
}

pub struct Identity {
    origin: String,
    authority: String,
    secure: bool,
    rp_id: String,
    webauthn: Webauthn,
    state: Mutex<State>,
}

struct State {
    account: Option<Account>,
    bootstrap: Option<Bootstrap>,
    sessions: Sessions,
    pending: HashMap<String, Pending>,
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
enum Command {
    Status {},
    Register {
        bootstrap: String,
        name: String,
        label: String,
    },
    Add {
        label: String,
    },
    Login {},
    Reauthenticate {},
    Finish {
        challenge_id: String,
        credential: Value,
    },
    Revoke {
        id: Uuid,
    },
    Logout {},
}

fn unauthorized() -> Fault {
    Fault::new("unauthorized", "Sign in with an administrator passkey")
}
fn storage(_: impl Sized) -> Fault {
    Fault::new("storage_error", "Cannot access administrator credentials")
}
fn expired() -> Fault {
    Fault::new("expired", "Identity challenge expired or already used")
}
fn audit(capability: &str, status: &str) -> Audit {
    Audit {
        id: Uuid::new_v4().to_string(),
        operation: None,
        at: now(),
        capability: capability.into(),
        plugin: "host".into(),
        app: String::new(),
        instance: "default".into(),
        status: status.into(),
        message: String::new(),
    }
}

impl Identity {
    pub fn open(store: &Store, port: u16) -> Result<Self> {
        let remote = match std::env::var("AGENTDROME_CONSOLE_ORIGIN") {
            Ok(value) => Some(value),
            Err(std::env::VarError::NotPresent) => None,
            Err(_) => anyhow::bail!("AGENTDROME_CONSOLE_ORIGIN must be a valid HTTPS origin"),
        };
        Self::configured(store, port, remote)
    }

    fn configured(store: &Store, port: u16, remote: Option<String>) -> Result<Self> {
        // Never derive an RP ID from an inbound Host or forwarded header.
        let secure = remote.is_some();
        let value = remote.unwrap_or_else(|| format!("http://localhost:{port}"));
        let url = Url::parse(&value).context("invalid console origin")?;
        let origin = url.origin().ascii_serialization();
        // Browsers omit the default port when serializing an Origin.
        let configured = value.strip_suffix('/').unwrap_or(&value);
        let default_port = if secure { 443 } else { 80 };
        ensure!(
            (!secure || url.scheme() == "https")
                && (configured == origin || configured == format!("{origin}:{default_port}")),
            "AGENTDROME_CONSOLE_ORIGIN requires a canonical HTTPS origin without a path"
        );
        let rp_id = url
            .domain()
            .context("the console origin requires a DNS name")?;
        let webauthn = WebauthnBuilder::new(rp_id, &url)?
            .rp_name("Agentdrome")
            .timeout(CHALLENGE_TTL)
            .build()?;
        let account = Account::load(store, rp_id)?;
        let bootstrap = if account.is_none() {
            Some(Bootstrap::issue(store)?)
        } else {
            None
        };
        Ok(Self {
            authority: origin
                .split_once("://")
                .context("missing origin authority")?
                .1
                .into(),
            origin,
            secure,
            rp_id: rp_id.into(),
            webauthn,
            state: Mutex::new(State {
                account,
                bootstrap,
                sessions: Sessions::default(),
                pending: HashMap::new(),
            }),
        })
    }

    fn trusted(&self, method: &Method, headers: &HeaderMap) -> bool {
        let mut hosts = headers.get_all(header::HOST).iter();
        let mut origins = headers.get_all(header::ORIGIN).iter();
        hosts
            .next()
            .is_some_and(|v| v.as_bytes() == self.authority.as_bytes())
            && hosts.next().is_none()
            && match origins.next() {
                Some(v) => v.as_bytes() == self.origin.as_bytes() && origins.next().is_none(),
                None => method == Method::GET,
            }
    }

    pub fn authenticate(&self, method: &Method, headers: &HeaderMap) -> Option<Admin> {
        if !self.trusted(method, headers) {
            return None;
        }
        let state = self.state.lock().ok()?;
        let id = state.sessions.identify(headers)?;
        state.admin(&id).ok()
    }

    /// Check the live session again before accepting a management confirmation.
    pub fn check(&self, admin: &Admin, require_verified: bool) -> Outcome<()> {
        let state = self.state.lock().map_err(storage)?;
        let current = state.admin(&admin.session)?;
        if admin.operator != current.operator || admin.generation != current.generation {
            return Err(Fault::new(
                "forbidden",
                "Administrator authority has changed",
            ));
        }
        if require_verified {
            state.sessions.require_verified(&admin.session)?;
        }
        Ok(())
    }

    pub fn handle(&self, store: &Store, headers: &HeaderMap, body: Value) -> Outcome<Response> {
        if !self.trusted(&Method::POST, headers) {
            return Err(Fault::new(
                "invalid_origin",
                "Open the configured console origin",
            ));
        }
        let command = serde_json::from_value(body).map_err(|_| invalid())?;
        let mut state = self.state.lock().map_err(storage)?;
        state.sessions.prune();
        state.pending.retain(|_, item| item.active());
        let id = state.sessions.identify(headers);
        let session = || id.as_deref().ok_or_else(unauthorized);
        match command {
            Command::Status {} => Ok(state.status(&self.origin, id.as_deref())),
            Command::Register {
                bootstrap,
                name,
                label,
            } => state.register(self, &bootstrap, name, label),
            Command::Add { label } => state.add(self, session()?, label),
            Command::Login {} => state.login(self, None),
            Command::Reauthenticate {} => state.login(self, Some(session()?)),
            Command::Finish {
                challenge_id,
                credential,
            } => state.finish(self, store, id.as_deref(), &challenge_id, credential),
            Command::Revoke { id } => {
                state.revoke(store, session()?, id)?;
                Ok(state.status(&self.origin, Some(session()?)))
            }
            Command::Logout {} => {
                let cookie = state.sessions.logout(session()?, self.secure)?;
                store
                    .append(&audit("identity.logout", "ok"))
                    .map_err(storage)?;
                let mut response = state.status(&self.origin, None);
                response.cookie = Some(cookie);
                Ok(response)
            }
        }
    }
}

impl State {
    fn admin(&self, id: &str) -> Outcome<Admin> {
        let account = self.account.as_ref().ok_or_else(unauthorized)?;
        let session = self.sessions.get(id)?;
        if !account.devices.iter().any(|d| d.id == session.device) {
            return Err(unauthorized());
        }
        Ok(Admin {
            operator: account.operator.to_string(),
            session: id.into(),
            verified_until: session.verified_until(),
            generation: account.generation,
        })
    }

    fn status(&self, origin: &str, id: Option<&str>) -> Response {
        let mut body = json!({
            "origin":origin, "registered":self.account.is_some(), "authenticated":false
        });
        if let (Some(account), Some(session)) =
            (&self.account, id.and_then(|id| self.sessions.get(id).ok()))
        {
            let devices: Vec<_> = account
                .devices
                .iter()
                .map(|d| {
                    json!({
                        "id":d.id, "label":d.label, "created_at":d.created_at,
                        "current":session.device == d.id
                    })
                })
                .collect();
            body = json!({
                "origin":origin, "registered":true, "authenticated":true,
                "name":account.name, "role":"admin", "permissions":PERMISSIONS,
                "devices":devices, "expires_at":session.expires_at(),
                "verified_until":session.verified_until()
            });
        }
        Response::json(body)
    }
}
