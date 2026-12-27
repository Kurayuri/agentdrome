//! Offline fixture. All data belongs to this plugin. This adapter does not
//! know how to open a login, obtain a credential or send an upstream request.
use agentdrome_delegation::{Grant, Observation, Policy, Provider, Revocation};
use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub const ISSUER: &str = "delegation.example.invalid";
pub const SUBJECT: &str = "demo-account";
pub const APP: &str = "delegation-demo";
pub const PROFILE: &str = "demo.profile";
pub const USAGE: &str = "demo.usage";
pub const MIN_TTL: u32 = 5;
pub const MAX_TTL: u32 = 900;

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Fixture {
    disconnected: bool,
    revoked: bool,
    grant: Option<Grant>,
}

#[derive(Clone, Copy, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Event {
    Disconnect,
    Reconnect,
    ProviderRevoke,
}

impl Fixture {
    pub fn online(&self) -> bool {
        !self.disconnected
    }

    pub fn simulate(&mut self, event: Event) -> Result<()> {
        match event {
            Event::Disconnect => {
                ensure!(self.online(), "模拟提供方已经离线");
                self.disconnected = true;
            }
            Event::Reconnect => {
                ensure!(!self.online(), "模拟提供方已经在线");
                self.disconnected = false;
            }
            Event::ProviderRevoke => {
                // A provider-side action can happen even when the device
                // cannot consult it. It is only observable after reconnect.
                ensure!(
                    self.grant.is_some() && !self.revoked,
                    "没有可撤销的模拟授权"
                );
                self.revoked = true;
            }
        }
        Ok(())
    }
}

impl Provider for Fixture {
    fn issue(&mut self, policy: &Policy, now: i64) -> Result<Grant> {
        ensure!(self.online(), "模拟提供方离线");
        ensure!(
            policy.issuer == ISSUER
                && policy.subject == SUBJECT
                && matches!(policy.scope.as_str(), PROFILE | USAGE)
                && (MIN_TTL..=MAX_TTL).contains(&policy.ttl_seconds),
            "仅支持演练账号、范围和短期授权"
        );
        let grant = Grant {
            reference: Uuid::new_v4().to_string(),
            issuer: ISSUER.into(),
            subject: SUBJECT.into(),
            audience: policy.audience.clone(),
            scope: policy.scope.clone(),
            issued_at: now,
            expires_at: now
                .checked_add(i64::from(policy.ttl_seconds))
                .ok_or_else(|| anyhow::anyhow!("系统时间超出范围"))?,
        };
        self.grant = Some(grant.clone());
        self.revoked = false;
        Ok(grant)
    }

    fn inspect(&self, reference: &str, started_at: i64) -> Observation {
        match self.grant.as_ref() {
            Some(grant) if self.online() && grant.reference == reference => {
                if self.revoked {
                    Observation::Revoked
                } else {
                    Observation::Active {
                        grant: grant.clone(),
                        observed_at: started_at,
                    }
                }
            }
            _ => Observation::Unavailable,
        }
    }

    fn revoke(&mut self, reference: &str) -> Revocation {
        if self.online()
            && self
                .grant
                .as_ref()
                .is_some_and(|g| g.reference == reference)
        {
            self.revoked = true;
            Revocation::Confirmed
        } else {
            Revocation::Unconfirmed
        }
    }
}
