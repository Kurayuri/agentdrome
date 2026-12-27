//! A transferred store can require its own local credentials. Only the current
//! checked owner of a previously migrated capability can receive a new value.
//! The application constructs the operation after verifying the public record.
use super::TransferChecks;
use crate::{Core, registry::bad};
use agentdrome_contracts::{Effect, Fault, Invoke, Outcome, Phase, Visibility};
use serde_json::Value;

impl Core {
    /// Resolve a route without running its implementation.
    pub async fn transfer_owner(&self, req: &Invoke, generation: u64) -> Outcome<String> {
        let registry = self.registry.read().await;
        if registry.generation != generation {
            return Err(changed());
        }
        Ok(registry.select(req)?.id().to_owned())
    }

    pub async fn transferred_call(
        &self,
        request: &Invoke,
        checks: &TransferChecks,
        generation: u64,
        approved: Option<&Value>,
        authorize: impl Fn() -> Outcome<()> + Send + Sync,
    ) -> Outcome<Value> {
        let _gate = if approved.is_some() {
            Some(self.mutation.write().await)
        } else {
            None
        };
        // Read and preview may call an external process. Pin routes without
        // blocking withdrawal. Confirmed writes still own the mutation gate.
        let registry = self.registry.pin().await;
        let owner = registry.select(request)?;
        let cap = owner.capability(&request.capability)?;
        if registry.generation != generation
            || !registry.was_transferred(&request.capability)
            || registry.host_only(&request.capability)
            || request.expected_plugin.as_deref() != Some(owner.id())
            || !request.node.is_empty()
            || !request.input.is_object()
            || cap.visibility == Visibility::Private
        {
            return Err(changed());
        }
        (checks.endpoint)(&owner.info)?;
        let phase = match cap.effect {
            Effect::Read if approved.is_none() => Phase::Query,
            Effect::Write if cap.visibility == Visibility::Local => Phase::Preview,
            _ => return Err(bad("Unsupported owner operation")),
        };
        let executor = self.executor(&registry);
        let pairing = self.pairing_generation();
        authorize()?;
        let check = self.prepare(request, &self.node.id, phase, None);
        let result = executor.call(owner, &check, None).await?;
        let Some(expected) = approved else {
            return Ok(result);
        };
        if *expected != result || pairing != self.pairing_generation() {
            return Err(changed());
        }
        authorize()?;
        let write = self.prepare(request, &self.node.id, Phase::Apply, Some(result));
        executor.call(owner, &write, None).await.map_err(|e| {
            if matches!(e.code.as_str(), "plugin_timeout" | "plugin_protocol") {
                Fault::new(
                    "outcome_unknown",
                    "Read back the active record before retrying",
                )
            } else {
                e
            }
        })
    }
}

fn changed() -> Fault {
    Fault::new(
        "conflict",
        "The selected store or record changed. Review again.",
    )
}
