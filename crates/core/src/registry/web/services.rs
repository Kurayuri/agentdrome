//! Check a managed service without executing the handler. The caller holds
//! the matching generation gate at commit time, so these checks must not
//! acquire another registry lock. The same verification runs before preview.
use super::{Core, Registry, changed};
use crate::registry::Program;
use agentdrome_contracts::{Effect, Invoke, Outcome};
use std::sync::Arc;

fn recheck(
    registry: Arc<Registry>,
    id: &str,
    req: &Invoke,
) -> Outcome<impl Fn() -> Outcome<()> + Send + Sync + use<>> {
    if req
        .expected_plugin
        .as_deref()
        .is_some_and(|expected| expected != id)
    {
        return Err(changed());
    }
    let id = id.to_owned();
    let capability = req.capability.clone();
    let verify = move || {
        let selected = registry.plugin(&id)?;
        registry
            .verify_service(selected, &capability)
            .map_err(|_| changed())
    };
    verify()?;
    Ok(verify)
}

impl Core {
    /// Require an explicit binding and an exact installed process-v1 pin.
    pub async fn verify_web_binding(
        &self,
        req: &Invoke,
        id: &str,
        expected: &str,
        generation: u64,
    ) -> Outcome<impl Fn() -> Outcome<()> + Send + Sync + use<>> {
        let registry = self.registry.pin().await;
        let selected = registry.select(req)?;
        if registry.generation != generation
            || selected.id() != id
            || selected.is_distribution()
            || !registry.has_binding(req)
            || registry.installed_digest(id) != Some(expected)
            || !matches!(selected.program, Program::ProcessV1 { .. })
        {
            return Err(changed());
        }
        recheck(registry, id, req)
    }

    /// Require the exact distribution owner, declared effect and a working
    /// executable or linked handler before allowing a route to pin it.
    pub async fn verify_web_distribution(
        &self,
        req: &Invoke,
        id: &str,
        generation: u64,
        effect: Effect,
    ) -> Outcome<impl Fn() -> Outcome<()> + Send + Sync + use<>> {
        let registry = self.registry.pin().await;
        let selected = registry.select(req)?;
        if registry.generation != generation
            || selected.id() != id
            || !selected.is_distribution()
            || selected.capability(&req.capability)?.effect != effect
        {
            return Err(changed());
        }
        recheck(registry, id, req)
    }
}
