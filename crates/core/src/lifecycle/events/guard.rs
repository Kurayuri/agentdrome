//! Transport callbacks cannot await the registry or reenter the service
//! graph. The graph drops the only strong marker on this exact withdrawal.
use super::{ServiceEvents, closed};
use crate::{Core, lifecycle::resources::Token, registry::Lease};
use agentdrome_contracts::Outcome;
use std::sync::Weak;

#[derive(Clone)]
pub(super) struct Provider {
    pub activation: Weak<()>,
    pub generation: u64,
    pub lease: Lease,
}

impl PartialEq for Provider {
    fn eq(&self, other: &Self) -> bool {
        self.activation.ptr_eq(&other.activation)
    }
}

/// One transport subscription. Checks borrow no registry or graph locks.
/// A retained guard never owns its host, consumer or provider activation.
#[derive(Clone)]
pub struct ServiceEventGuard {
    host: Weak<Core>,
    token: Token,
    consumer: Lease,
    provider: Option<Provider>,
}

impl ServiceEventGuard {
    /// Call before handing off a queued hint and accepting its receipt.
    /// A recovered provider requires a new guard, even with an identical ID.
    pub fn check(&self) -> Outcome<()> {
        self.consumer.check()?;
        if let Some(read) = &self.provider {
            read.lease.check()?;
            if read.activation.strong_count() == 0 {
                return Err(closed());
            }
        }
        (self.host.strong_count() > 0 && self.token.active())
            .then_some(())
            .ok_or_else(closed)
    }
}

impl ServiceEvents {
    /// A readiness subscription survives optional provider loss. It carries
    /// no authority to publish an invalidation from any provider.
    pub fn readiness_guard(&self) -> ServiceEventGuard {
        ServiceEventGuard {
            host: self.host.clone(),
            token: self.token.clone(),
            consumer: self.lease.clone(),
            provider: None,
        }
    }

    /// Pin the read visible at registration or the latest observed Ready.
    /// Neither missing nor unmonitored dependencies may issue a guard.
    pub fn invalidation_guard(&self) -> Outcome<ServiceEventGuard> {
        if self.invalidations.is_none() {
            return Err(closed());
        }
        let guard = ServiceEventGuard {
            provider: Some(self.current.clone().ok_or_else(closed)?),
            ..self.readiness_guard()
        };
        guard.check()?;
        Ok(guard)
    }
}
