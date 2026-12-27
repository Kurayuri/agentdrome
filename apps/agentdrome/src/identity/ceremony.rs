//! Keep verification state server-side. The browser can never choose whether
//! completing an assertion logs in or elevates an existing session.
use super::{
    Identity, Response, State,
    account::{Account, Device, label},
    audit, expired,
    session::Lifetime,
    storage, unauthorized,
};
use agentdrome_contracts::{Fault, Outcome, now};
use agentdrome_core::Store;
use serde::Serialize;
use serde_json::{Value, json};
use std::time::{Duration, Instant};
use uuid::Uuid;
use webauthn_rs::prelude::{
    PasskeyAuthentication, PasskeyRegistration, PublicKeyCredential, RegisterPublicKeyCredential,
};

pub(super) const CHALLENGE_TTL: Duration = Duration::from_secs(120);
const MAX_PENDING: usize = 64;

pub(super) struct Pending {
    issued: Instant,
    life: Lifetime,
    purpose: Purpose,
}

enum Purpose {
    Register {
        owner: Uuid,
        name: String,
        label: String,
        state: PasskeyRegistration,
    },
    Add {
        session: String,
        label: String,
        state: PasskeyRegistration,
    },
    Login(PasskeyAuthentication),
    Verify {
        session: String,
        state: PasskeyAuthentication,
    },
}

impl Pending {
    pub(super) fn active(&self) -> bool {
        self.life.active()
    }
}

fn failed(_: impl Sized) -> Fault {
    Fault::new("verification_failed", "Passkey verification failed")
}
fn already_registered() -> Fault {
    Fault::new("conflict", "Administrator already registered")
}

fn register_device(
    identity: &Identity,
    state: PasskeyRegistration,
    credential: Value,
    label: String,
) -> Outcome<Device> {
    let input: RegisterPublicKeyCredential = serde_json::from_value(credential).map_err(failed)?;
    let passkey = identity
        .webauthn
        .finish_passkey_registration(&input, &state)
        .map_err(failed)?;
    if input.type_ != "public-key" || &input.raw_id != passkey.cred_id() {
        return Err(failed(()));
    }
    Ok(Device {
        id: Uuid::new_v4(),
        label,
        created_at: now(),
        passkey,
        last_use: None,
    })
}

impl State {
    fn remember(&mut self, options: impl Serialize, purpose: Purpose) -> Outcome<Response> {
        if self.pending.len() >= MAX_PENDING {
            return Err(Fault::new("busy", "Too many pending identity challenges"));
        }
        let id = Uuid::new_v4().to_string();
        self.pending.insert(
            id.clone(),
            Pending {
                issued: Instant::now(),
                life: Lifetime::new(CHALLENGE_TTL.as_secs()),
                purpose,
            },
        );
        Ok(Response::json(
            json!({"challenge_id":id, "publicKey":options}),
        ))
    }

    pub(super) fn register(
        &mut self,
        identity: &Identity,
        bootstrap: &str,
        name: String,
        device: String,
    ) -> Outcome<Response> {
        self.bootstrap
            .as_ref()
            .ok_or_else(already_registered)?
            .accept(bootstrap)?;
        let name = label(name)?;
        let label = label(device)?;
        let owner = Uuid::new_v4();
        let (options, state) = identity
            .webauthn
            .start_passkey_registration(owner, &name, &name, None)
            .map_err(failed)?;
        // Cancelling the browser dialog must not lock out the installer. Only
        // the last registration challenge can spend this one-time bootstrap.
        self.pending
            .retain(|_, p| !matches!(p.purpose, Purpose::Register { .. }));
        self.remember(
            options.public_key,
            Purpose::Register {
                owner,
                name,
                label,
                state,
            },
        )
    }

    pub(super) fn add(
        &mut self,
        identity: &Identity,
        session: &str,
        device: String,
    ) -> Outcome<Response> {
        self.sessions.require_verified(session)?;
        let account = self.account.as_ref().ok_or_else(unauthorized)?;
        let label = label(device)?;
        account.check_add(&label)?;
        let exclude = account
            .devices
            .iter()
            .map(|d| d.passkey.cred_id().clone())
            .collect();
        let (options, state) = identity
            .webauthn
            .start_passkey_registration(
                account.operator,
                &account.name,
                &account.name,
                Some(exclude),
            )
            .map_err(failed)?;
        self.remember(
            options.public_key,
            Purpose::Add {
                session: session.into(),
                label,
                state,
            },
        )
    }

    pub(super) fn login(
        &mut self,
        identity: &Identity,
        session: Option<&str>,
    ) -> Outcome<Response> {
        let account = self.account.as_ref().ok_or_else(unauthorized)?;
        let current = session.map(|id| self.sessions.get(id)).transpose()?;
        let credentials: Vec<_> = account
            .devices
            .iter()
            .filter(|d| current.is_none_or(|s| s.device == d.id))
            .map(|d| d.passkey.clone())
            .collect();
        let (options, state) = identity
            .webauthn
            .start_passkey_authentication(&credentials)
            .map_err(failed)?;
        let purpose = match session {
            Some(id) => Purpose::Verify {
                session: id.into(),
                state,
            },
            None => Purpose::Login(state),
        };
        self.remember(options.public_key, purpose)
    }

    pub(super) fn finish(
        &mut self,
        identity: &Identity,
        store: &Store,
        session: Option<&str>,
        challenge_id: &str,
        credential: Value,
    ) -> Outcome<Response> {
        // Even malformed or failed responses consume the challenge.
        let challenge = self
            .pending
            .remove(challenge_id)
            .filter(Pending::active)
            .ok_or_else(expired)?;
        let result = self.complete(identity, store, session, challenge, credential);
        if result.is_err() {
            store
                .append(&audit("identity.verify", "failed"))
                .map_err(storage)?;
        }
        result
    }

    fn complete(
        &mut self,
        identity: &Identity,
        store: &Store,
        session: Option<&str>,
        challenge: Pending,
        credential: Value,
    ) -> Outcome<Response> {
        let require_session = |expected: &str| {
            session
                .filter(|id| *id == expected)
                .ok_or_else(unauthorized)
        };
        match challenge.purpose {
            Purpose::Register {
                owner,
                name,
                label,
                state,
            } => {
                if self.account.is_some()
                    || !self.bootstrap.as_ref().is_some_and(|b| b.life.active())
                {
                    return Err(expired());
                }
                let device = register_device(identity, state, credential, label)?;
                let id = device.id;
                let account = Account {
                    rp_id: identity.rp_id.clone(),
                    operator: owner,
                    name,
                    generation: 1,
                    devices: vec![device],
                };
                account.save(store, "identity.register")?;
                self.account = Some(account);
                self.bootstrap = None;
                self.pending.clear();
                Ok(self.issue(identity, id))
            }
            Purpose::Add {
                session,
                label,
                state,
            } => {
                let id = require_session(&session)?;
                self.sessions.require_verified(id)?;
                let mut account = self.account.clone().ok_or_else(unauthorized)?;
                account.check_add(&label)?;
                let device = register_device(identity, state, credential, label)?;
                if account
                    .devices
                    .iter()
                    .any(|d| d.passkey.cred_id() == device.passkey.cred_id())
                {
                    return Err(Fault::new("conflict", "Passkey already registered"));
                }
                account.devices.push(device);
                account.changed()?;
                account.save(store, "identity.add")?;
                self.account = Some(account);
                self.pending.clear();
                Ok(self.status(&identity.origin, Some(id)))
            }
            Purpose::Login(state) => {
                let device =
                    self.assertion(identity, store, challenge.issued, state, credential, None)?;
                Ok(self.issue(identity, device))
            }
            Purpose::Verify { session, state } => {
                let id = require_session(&session)?;
                let device = self.sessions.get(id)?.device;
                self.assertion(
                    identity,
                    store,
                    challenge.issued,
                    state,
                    credential,
                    Some(device),
                )?;
                self.sessions.verify(id)?;
                Ok(self.status(&identity.origin, Some(id)))
            }
        }
    }

    fn assertion(
        &mut self,
        identity: &Identity,
        store: &Store,
        issued: Instant,
        state: PasskeyAuthentication,
        credential: Value,
        current: Option<Uuid>,
    ) -> Outcome<Uuid> {
        let input: PublicKeyCredential = serde_json::from_value(credential).map_err(failed)?;
        let mut account = self.account.clone().ok_or_else(unauthorized)?;
        if input.type_ != "public-key"
            || input
                .get_user_unique_id()
                .is_some_and(|id| id != account.operator.as_bytes())
        {
            return Err(failed(()));
        }
        let result = identity
            .webauthn
            .finish_passkey_authentication(&input, &state)
            .map_err(failed)?;
        let device = account
            .devices
            .iter_mut()
            .find(|d| d.passkey.cred_id() == result.cred_id())
            .ok_or_else(|| failed(()))?;
        if !result.user_verified() || current.is_some_and(|id| id != device.id) {
            return Err(failed(()));
        }
        if device.last_use.is_some_and(|last| last >= issued) {
            return Err(expired());
        }
        device
            .passkey
            .update_credential(&result)
            .ok_or_else(|| failed(()))?;
        device.last_use = Some(Instant::now());
        let id = device.id;
        account.save(
            store,
            if current.is_some() {
                "identity.reauthenticate"
            } else {
                "identity.login"
            },
        )?;
        self.account = Some(account);
        Ok(id)
    }

    fn issue(&mut self, identity: &Identity, device: Uuid) -> Response {
        let (id, proof, cookie) = self.sessions.issue(device, identity.secure);
        let mut result = self.status(&identity.origin, Some(&id));
        result.body["proof"] = json!(proof);
        result.cookie = Some(cookie);
        result
    }
}
