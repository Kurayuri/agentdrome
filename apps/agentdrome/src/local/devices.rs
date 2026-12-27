//! A remembered browser needs two random halves. The HttpOnly cookie is
//! unreadable by page scripts, and the origin-scoped proof never accompanies
//! requests to another localhost port. Neither is sufficient on its own.
use super::{Principal, storage};
use agentdrome_contracts::{Fault, Outcome, now};
use agentdrome_core::Store;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use uuid::Uuid;

const KEY: &str = "console.devices.v1";
const LIMIT: usize = 32;

pub fn token() -> String {
    format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple())
}

#[derive(Serialize, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
struct Info {
    id: String,
    label: String,
    created_at: i64,
    expires_at: i64,
}

#[derive(Serialize, Deserialize, Clone)]
#[serde(deny_unknown_fields)]
struct Device {
    info: Info,
    digest: [u8; 32],
}

#[derive(Default)]
pub(super) struct Devices(Vec<Device>);

fn valid_hex(value: &str, len: usize) -> bool {
    value.len() == len && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn digest(proof: &str, secret: &str) -> [u8; 32] {
    Sha256::new()
        .chain_update(proof)
        .chain_update(secret)
        .finalize()
        .into()
}

fn name(id: &str) -> String {
    format!("ad_device_{id}")
}

fn cookie(id: &str, secret: &str, seconds: i64) -> String {
    format!(
        "{}={secret}; Path=/api/v1/; Max-Age={seconds}; SameSite=Strict; HttpOnly",
        name(id)
    )
}

impl Devices {
    pub fn load(store: &Store) -> Outcome<Self> {
        let entries: Vec<Device> = store.get(KEY).map_err(storage)?.unwrap_or_default();
        if entries.len() > LIMIT || entries.iter().any(|d| !valid_hex(&d.info.id, 32)) {
            return Err(storage(()));
        }
        Ok(Self(entries))
    }

    fn active(&self, at: i64) -> impl Iterator<Item = &Device> {
        self.0
            .iter()
            .filter(move |d| d.info.created_at <= at && at < d.info.expires_at)
    }

    pub fn authenticate(&self, proof: &str, cookies: &str, at: i64) -> Option<Principal> {
        let (id, claim) = proof.strip_prefix("device.")?.split_once('.')?;
        if !valid_hex(id, 32) || !valid_hex(claim, 64) {
            return None;
        }
        let key = name(id);
        let secret = cookies
            .split(';')
            .filter_map(|c| c.trim().split_once('='))
            .find(|(k, _)| *k == key)?
            .1;
        if !valid_hex(secret, 64) {
            return None;
        }
        let entry = self.active(at).find(|d| d.info.id == id)?;
        bool::from(entry.digest.ct_eq(&digest(proof, secret))).then(|| Principal::Device(id.into()))
    }

    pub fn list(&self, principal: &Principal) -> Value {
        let devices: Vec<_> = self.active(now()).map(|d| &d.info).collect();
        json!({"current":principal.id(),"devices":devices})
    }

    pub fn check_issue(&self, label: &str, days: u16) -> Outcome<()> {
        if label.trim().is_empty()
            || label.chars().count() > 64
            || label.chars().any(char::is_control)
            || !(1..=90).contains(&days)
        {
            return Err(Fault::new(
                "invalid_request",
                "Choose a device name and a lifetime of 1 to 90 days",
            ));
        }
        if self.active(now()).count() >= LIMIT {
            return Err(Fault::new(
                "conflict",
                "Revoke a remembered device before adding another",
            ));
        }
        Ok(())
    }

    pub fn issue(&mut self, store: &Store, label: String, days: u16) -> Outcome<(Value, String)> {
        self.check_issue(&label, days)?;
        let at = now();
        let seconds = i64::from(days) * 86_400;
        let id = Uuid::new_v4().simple().to_string();
        let info = Info {
            id: id.clone(),
            label,
            created_at: at,
            expires_at: at + seconds,
        };
        let proof = format!("device.{id}.{}", token());
        let secret = token();
        let response = json!({"device":info, "proof":proof});
        let mut next = self.active(at).cloned().collect::<Vec<_>>();
        next.push(Device {
            info,
            digest: digest(&proof, &secret),
        });
        store.set(KEY, &next).map_err(storage)?;
        self.0 = next;
        Ok((response, cookie(&id, &secret, seconds)))
    }

    pub fn find(&self, id: &str) -> Outcome<Value> {
        self.active(now())
            .find(|d| d.info.id == id)
            .map(|d| json!(d.info))
            .ok_or_else(|| Fault::new("not_found", "No active session with this ID"))
    }

    pub fn revoke(&mut self, store: &Store, id: &str) -> Outcome<(Value, String)> {
        let info = self.find(id)?;
        let next: Vec<_> = self
            .active(now())
            .filter(|d| d.info.id != id)
            .cloned()
            .collect();
        store.set(KEY, &next).map_err(storage)?;
        self.0 = next;
        Ok((info, cookie(id, "", 0)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_halves_are_required_and_expiry_is_exclusive() -> anyhow::Result<()> {
        let dir = tempfile::tempdir()?;
        let store = Store::open(&dir.path().join("home"))?;
        let mut devices = Devices::load(&store)?;
        let (result, header) = devices.issue(&store, "test".into(), 1)?;
        let proof = result["proof"].as_str().unwrap();
        let at = result["device"]["expires_at"].as_i64().unwrap();
        let cookie = header.split(';').next().unwrap();
        let restored = Devices::load(&store)?;
        assert!(restored.authenticate(proof, cookie, at - 1).is_some());
        assert!(restored.authenticate(proof, cookie, at).is_none());
        assert!(restored.authenticate(proof, "", at - 1).is_none());
        assert!(restored.authenticate("", cookie, at - 1).is_none());
        let (other, _) = devices.issue(&store, "another".into(), 1)?;
        assert!(
            devices
                .authenticate(other["proof"].as_str().unwrap(), cookie, at - 1)
                .is_none()
        );
        devices.revoke(&store, result["device"]["id"].as_str().unwrap())?;
        assert!(
            Devices::load(&store)?
                .authenticate(proof, cookie, at - 1)
                .is_none()
        );
        Ok(())
    }
}
