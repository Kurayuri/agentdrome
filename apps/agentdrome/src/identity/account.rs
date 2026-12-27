//! Durable administrator metadata. Commit each passkey change and its audit
//! entry atomically. The installer bootstrap is never an API bearer proof.
use super::{State, audit, expired, invalid, session::Lifetime, storage, unauthorized};
use crate::local::token;
use agentdrome_contracts::{Fault, Outcome};
use agentdrome_core::Store;
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    time::Instant,
};
use subtle::ConstantTimeEq;
use tempfile::NamedTempFile;
use uuid::Uuid;
use webauthn_rs::prelude::Passkey;

const KEY: &str = "console.identity.v1";
const BOOTSTRAP_KEY: &str = "console.bootstrap.v1";
const MAX_DEVICES: usize = 16;

pub(super) struct Bootstrap {
    file: PathBuf,
    digest: [u8; 32],
    pub(super) life: Lifetime,
}

impl Bootstrap {
    pub(super) fn issue(store: &Store) -> Result<Self> {
        let file = store.home().join("bootstrap.txt");
        if fs::symlink_metadata(&file).is_ok() {
            // After a crash only replace the exact bootstrap we issued.
            let previous: Option<[u8; 32]> = store.get(BOOTSTRAP_KEY)?;
            ensure!(
                previous.is_some_and(|digest| Self::matches_file(&file, &digest)),
                "bootstrap.txt is not an Agentdrome bootstrap credential"
            );
            fs::remove_file(&file)?;
        }
        let code = token();
        let digest = Sha256::digest(code.as_bytes()).into();
        let mut temp = NamedTempFile::new_in(store.home())?;
        writeln!(temp, "{code}")?;
        temp.as_file().sync_all()?;
        store.set(BOOTSTRAP_KEY, &digest)?;
        temp.persist_noclobber(&file)
            .context("cannot issue bootstrap.txt")?;
        Ok(Self {
            file,
            digest,
            life: Lifetime::new(15 * 60),
        })
    }

    fn matches_file(path: &Path, digest: &[u8; 32]) -> bool {
        fs::symlink_metadata(path).is_ok_and(|m| m.is_file() && m.len() == 65)
            && fs::read(path).is_ok_and(|bytes| {
                bytes
                    .strip_suffix(b"\n")
                    .is_some_and(|v| bool::from(digest.ct_eq(&Sha256::digest(v))))
            })
    }

    pub(super) fn accept(&self, code: &str) -> Outcome<()> {
        if !self.life.active() {
            return Err(expired());
        }
        if code.len() != 64 || !bool::from(self.digest.ct_eq(&Sha256::digest(code.as_bytes()))) {
            return Err(Fault::new("forbidden", "Invalid bootstrap credential"));
        }
        Ok(())
    }
}
impl Drop for Bootstrap {
    fn drop(&mut self) {
        if Self::matches_file(&self.file, &self.digest) {
            let _ = fs::remove_file(&self.file);
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Device {
    pub(super) id: Uuid,
    pub(super) label: String,
    pub(super) created_at: i64,
    pub(super) passkey: Passkey,
    /// Concurrent ceremonies must not validate against an outdated counter.
    #[serde(skip)]
    pub(super) last_use: Option<Instant>,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Account {
    pub(super) rp_id: String,
    pub(super) operator: Uuid,
    pub(super) generation: u64,
    pub(super) name: String,
    pub(super) devices: Vec<Device>,
}

fn valid_label(value: &str) -> bool {
    !value.is_empty() && value.chars().count() <= 64 && !value.chars().any(char::is_control)
}
pub(super) fn label(value: String) -> Outcome<String> {
    let trimmed = value.trim();
    if !valid_label(trimmed) {
        return Err(invalid());
    }
    Ok(trimmed.into())
}

impl Account {
    pub(super) fn load(store: &Store, rp_id: &str) -> Result<Option<Self>> {
        let Some(account) = store.get::<Self>(KEY)? else {
            return Ok(None);
        };
        ensure!(
            account.rp_id == rp_id,
            "configured console DNS name differs from the registered passkeys"
        );
        ensure!(
            (1..=MAX_DEVICES).contains(&account.devices.len())
                && account.generation > 0
                && valid_label(&account.name)
                && account.devices.iter().enumerate().all(|(i, d)| {
                    valid_label(&d.label)
                        && !account.devices[..i].iter().any(|old| {
                            old.id == d.id
                                || old.label == d.label
                                || old.passkey.cred_id() == d.passkey.cred_id()
                        })
                }),
            "invalid administrator metadata"
        );
        Ok(Some(account))
    }

    pub(super) fn check_add(&self, label: &str) -> Outcome<()> {
        if self.devices.len() >= MAX_DEVICES || self.devices.iter().any(|d| d.label == label) {
            return Err(Fault::new(
                "conflict",
                "Choose a unique name or revoke an old passkey",
            ));
        }
        Ok(())
    }

    pub(super) fn changed(&mut self) -> Outcome<()> {
        self.generation = self.generation.checked_add(1).ok_or_else(|| storage(()))?;
        Ok(())
    }

    pub(super) fn save(&self, store: &Store, capability: &str) -> Outcome<()> {
        store
            .set_with_audit(KEY, self, &audit(capability, "ok"))
            .map_err(storage)
    }
}

impl State {
    pub(super) fn revoke(&mut self, store: &Store, session: &str, id: Uuid) -> Outcome<()> {
        if self.sessions.require_verified(session)?.device == id {
            return Err(Fault::new("forbidden", "Cannot revoke the current passkey"));
        }
        let mut next = self.account.clone().ok_or_else(unauthorized)?;
        let index = next
            .devices
            .iter()
            .position(|d| d.id == id)
            .ok_or_else(|| Fault::new("not_found", "No such passkey"))?;
        next.devices.remove(index);
        next.changed()?;
        next.save(store, "identity.revoke")?;
        self.account = Some(next);
        self.sessions.revoke(id);
        self.pending.clear();
        Ok(())
    }
}
