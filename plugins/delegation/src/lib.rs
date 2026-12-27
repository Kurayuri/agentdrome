//! Delegation policy for opt-in provider adapters. Only public grant metadata
//! crosses this boundary. A provider must validate its own protocol, retain any
//! private material internally, and support fresh introspection and revocation.

use anyhow::Result;
use serde::{Deserialize, Serialize};

/// Pinned by the local approval. The audience comes from the host, never an
/// input field. Each scope denotes exactly one provider-defined operation.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Policy {
    pub issuer: String,
    pub subject: String,
    pub audience: String,
    pub scope: String,
    pub ttl_seconds: u32,
}

/// Non-secret metadata. A reference is a correlation ID, never a capability,
/// authorization code, access token or refresh token.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Grant {
    pub reference: String,
    pub issuer: String,
    pub subject: String,
    pub audience: String,
    pub scope: String,
    pub issued_at: i64,
    pub expires_at: i64,
}

pub enum Observation {
    /// A fresh result from the issuer. Cached grants do not qualify.
    Active {
        grant: Grant,
        /// Device clock after completing this call. Never retime cached data.
        observed_at: i64,
    },
    Revoked,
    Unavailable,
}

#[derive(Debug, Clone, Copy, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Revocation {
    Confirmed,
    Unconfirmed,
}

pub trait Provider {
    /// Called only after a local approval, never by a query or preview.
    fn issue(&mut self, policy: &Policy, now: i64) -> Result<Grant>;
    /// Return Unavailable when freshness, provenance or status is uncertain.
    fn inspect(&self, reference: &str, started_at: i64) -> Observation;
    /// Must address this exact grant. Unknown outcomes remain unconfirmed.
    fn revoke(&mut self, reference: &str) -> Revocation;
}

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Decision {
    Active,
    Absent,
    InvalidGrant,
    WrongAudience,
    WrongScope,
    NotYetValid,
    Expired,
    Revoked,
    Unverified,
    ClockRollback,
}

impl Policy {
    /// Pure local checks before asking an adapter to inspect a grant. Compare
    /// exact scope, issuer and subject instead of accepting broader grants.
    fn validate(&self, grant: &Grant, now: i64) -> Decision {
        use Decision::*;
        if self.issuer.is_empty()
            || self.subject.is_empty()
            || self.audience.is_empty()
            || self.scope.is_empty()
            || grant.reference.is_empty()
            || self.issuer != grant.issuer
            || self.subject != grant.subject
            || grant.issued_at < 0
            || grant.expires_at <= grant.issued_at
            || grant.expires_at - grant.issued_at > i64::from(self.ttl_seconds)
        {
            return InvalidGrant;
        }
        if grant.audience != self.audience {
            return WrongAudience;
        }
        if grant.scope != self.scope {
            return WrongScope;
        }
        if now < grant.issued_at {
            return NotYetValid;
        }
        if now >= grant.expires_at {
            return Expired;
        }
        Active
    }

    /// A check is for this operation only. Never cache this result or treat
    /// issuance as a substitute for revalidating a later operation.
    pub fn authorize(
        &self,
        provider: &dyn Provider,
        grant: &Grant,
        audience: &str,
        scope: &str,
        now: i64,
    ) -> Decision {
        use Decision::*;
        if audience != self.audience {
            return WrongAudience;
        }
        if scope != self.scope {
            return WrongScope;
        }
        let decision = self.validate(grant, now);
        if decision != Active {
            return decision;
        }
        match provider.inspect(&grant.reference, now) {
            Observation::Active {
                grant: current,
                observed_at,
            } => {
                if current != *grant {
                    InvalidGrant
                } else if observed_at < now {
                    Unverified
                } else {
                    // Even a positive result can arrive after the deadline.
                    self.validate(grant, observed_at)
                }
            }
            Observation::Revoked => Revoked,
            Observation::Unavailable => Unverified,
        }
    }
}
