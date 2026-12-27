//! Login sessions need both an origin-scoped bearer proof and an HttpOnly
//! cookie. Cookies alone cannot distinguish two localhost ports.
use super::unauthorized;
use crate::local::token;
use agentdrome_contracts::{Fault, Outcome, now};
use axum::http::{HeaderMap, header};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};
use subtle::ConstantTimeEq;
use uuid::Uuid;

const LIMIT: usize = 32;
const LOGIN_SECONDS: u64 = 8 * 60 * 60;
const VERIFICATION_SECONDS: u64 = 5 * 60;

pub(super) struct Lifetime {
    start: i64,
    pub(super) end: i64,
    deadline: Instant,
}

impl Lifetime {
    pub(super) fn new(seconds: u64) -> Self {
        let start = now();
        Self {
            start,
            end: start + seconds as i64,
            deadline: Instant::now() + Duration::from_secs(seconds),
        }
    }

    pub(super) fn active(&self) -> bool {
        (self.start..self.end).contains(&now()) && Instant::now() < self.deadline
    }
}

pub(super) struct Session {
    pub(super) device: Uuid,
    digest: [u8; 32],
    login: Lifetime,
    verification: Option<Lifetime>,
}
impl Session {
    pub(super) fn expires_at(&self) -> i64 {
        self.login.end
    }

    pub(super) fn verified_until(&self) -> i64 {
        self.verification
            .as_ref()
            .filter(|v| v.active())
            .map_or(0, |v| v.end.min(self.login.end))
    }
}

#[derive(Default)]
pub(super) struct Sessions(HashMap<String, Session>);

fn digest(proof: &str, cookie: &str) -> [u8; 32] {
    Sha256::new()
        .chain_update(proof)
        .chain_update(cookie)
        .finalize()
        .into()
}

fn cookie(id: &str, secret: &str, secure: bool) -> String {
    let lifetime = if secret.is_empty() { 0 } else { LOGIN_SECONDS };
    let secure = if secure { "; Secure" } else { "" };
    format!(
        "ad_admin_{id}={secret}; Path=/api/v1/; Max-Age={lifetime}; SameSite=Strict; HttpOnly{secure}"
    )
}

impl Sessions {
    pub(super) fn identify(&self, headers: &HeaderMap) -> Option<String> {
        let mut fields = headers.get_all(header::AUTHORIZATION).iter();
        let proof = fields.next()?.to_str().ok()?.strip_prefix("Bearer ")?;
        let (id, half) = proof.strip_prefix("admin.")?.split_once('.')?;
        if fields.next().is_some() || id.len() != 32 || half.len() != 64 {
            return None;
        }
        let session = self.get(id).ok()?;
        let name = format!("ad_admin_{id}");
        let mut parts = headers
            .get_all(header::COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .flat_map(|v| v.split(';'))
            .filter_map(|v| v.trim().split_once('='))
            .filter(|(key, _)| *key == name);
        let secret = parts.next()?.1;
        if secret.len() != 64 || parts.next().is_some() {
            return None;
        }
        bool::from(session.digest.ct_eq(&digest(proof, secret))).then(|| id.into())
    }

    pub(super) fn prune(&mut self) {
        self.0.retain(|_, session| session.login.active());
    }

    pub(super) fn get(&self, id: &str) -> Outcome<&Session> {
        self.0
            .get(id)
            .filter(|s| s.login.active())
            .ok_or_else(unauthorized)
    }

    pub(super) fn require_verified(&self, id: &str) -> Outcome<&Session> {
        let session = self.get(id)?;
        if session.verified_until() == 0 {
            return Err(Fault::new(
                "reauthentication_required",
                "Verify the current passkey again",
            ));
        }
        Ok(session)
    }

    pub(super) fn verify(&mut self, id: &str) -> Outcome<()> {
        self.0
            .get_mut(id)
            .filter(|s| s.login.active())
            .ok_or_else(unauthorized)?
            .verification = Some(Lifetime::new(VERIFICATION_SECONDS));
        Ok(())
    }

    pub(super) fn issue(&mut self, device: Uuid, secure: bool) -> (String, String, String) {
        // A successful passkey login can retire an old abandoned browser tab.
        if self.0.len() >= LIMIT
            && let Some(oldest) = self
                .0
                .iter()
                .min_by_key(|(_, s)| s.login.deadline)
                .map(|(id, _)| id.clone())
        {
            self.0.remove(&oldest);
        }
        let id = Uuid::new_v4().simple().to_string();
        let proof = format!("admin.{id}.{}", token());
        let secret = token();
        self.0.insert(
            id.clone(),
            Session {
                device,
                digest: digest(&proof, &secret),
                login: Lifetime::new(LOGIN_SECONDS),
                verification: None,
            },
        );
        let header = cookie(&id, &secret, secure);
        (id, proof, header)
    }

    pub(super) fn logout(&mut self, id: &str, secure: bool) -> Outcome<String> {
        self.0.remove(id).ok_or_else(unauthorized)?;
        Ok(cookie(id, "", secure))
    }

    pub(super) fn revoke(&mut self, device: Uuid) {
        self.0.retain(|_, session| session.device != device);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn headers(proof: &str, cookie: &str) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert(
            header::AUTHORIZATION,
            format!("Bearer {proof}").parse().unwrap(),
        );
        headers.insert(
            header::COOKIE,
            cookie.split(';').next().unwrap().parse().unwrap(),
        );
        headers
    }

    #[test]
    fn session_proofs_and_verification_are_separate() -> anyhow::Result<()> {
        let mut sessions = Sessions::default();
        let device = Uuid::new_v4();
        let (id, proof, cookie) = sessions.issue(device, true);
        let (_, other_proof, other_cookie) = sessions.issue(device, false);
        let (_, third_proof, third_cookie) = sessions.issue(Uuid::new_v4(), false);
        let both = headers(&proof, &cookie);
        assert!(cookie.contains("HttpOnly; Secure"));
        assert!(other_cookie.ends_with("HttpOnly"));
        assert_eq!(sessions.identify(&both), Some(id.clone()));
        assert!(sessions.identify(&headers(&proof, "")).is_none());
        assert!(sessions.identify(&headers("", &cookie)).is_none());
        assert!(sessions.identify(&headers(&proof, &other_cookie)).is_none());
        let mut duplicates = both.clone();
        duplicates.append(header::COOKIE, both[header::COOKIE].clone());
        assert!(sessions.identify(&duplicates).is_none());
        assert!(sessions.require_verified(&id).is_err());
        sessions.verify(&id)?;
        assert!(sessions.require_verified(&id)?.verified_until() > now());
        sessions
            .0
            .get_mut(&id)
            .unwrap()
            .verification
            .as_mut()
            .unwrap()
            .end = now();
        assert!(sessions.require_verified(&id).is_err());
        assert!(sessions.identify(&both).is_some());
        sessions.revoke(device);
        assert!(sessions.identify(&both).is_none());
        assert!(
            sessions
                .identify(&headers(&other_proof, &other_cookie))
                .is_none()
        );
        assert!(
            sessions
                .identify(&headers(&third_proof, &third_cookie))
                .is_some()
        );
        Ok(())
    }

    #[test]
    fn bounded_logins_have_hard_expiry_and_logout() -> anyhow::Result<()> {
        let mut sessions = Sessions::default();
        let device = Uuid::new_v4();
        let (oldest, _, _) = sessions.issue(device, false);
        for _ in 0..LIMIT {
            sessions.issue(device, false);
        }
        assert_eq!(sessions.0.len(), LIMIT);
        assert!(sessions.get(&oldest).is_err());
        let (id, proof, cookie) = sessions.issue(device, false);
        assert!(sessions.logout(&id, false)?.contains("Max-Age=0"));
        assert!(sessions.identify(&headers(&proof, &cookie)).is_none());
        let (id, proof, cookie) = sessions.issue(device, false);
        sessions.0.get_mut(&id).unwrap().login.deadline = Instant::now();
        assert!(sessions.identify(&headers(&proof, &cookie)).is_none());
        sessions.prune();
        assert!(!sessions.0.contains_key(&id));
        Ok(())
    }

    #[test]
    fn verification_cannot_extend_or_transfer_a_login() -> anyhow::Result<()> {
        let mut sessions = Sessions::default();
        let device = Uuid::new_v4();
        let (id, _, _) = sessions.issue(device, true);
        let (other, _, _) = sessions.issue(device, true);
        let end = now() + 30;
        sessions.0.get_mut(&id).unwrap().login.end = end;
        sessions.verify(&id)?;
        assert_eq!(sessions.require_verified(&id)?.verified_until(), end);
        assert!(sessions.require_verified(&other).is_err());
        let login = &mut sessions.0.get_mut(&id).unwrap().login;
        login.start = now() + 10;
        assert!(sessions.require_verified(&id).is_err());
        assert!(sessions.verify(&id).is_err());
        Ok(())
    }
}
