//! Opt-in preflight for a replaceable read capability. Only the composition
//! root can nominate a checker. Run against a draft registry and re-check
//! under the write gate before publishing a single settings transaction.
use crate::{Core, Registry, registry::bad};
use agentdrome_contracts::{Effect, Invoke, Outcome, Phase, Visibility};
use serde_json::{Value, json};

impl Core {
    pub(super) fn checker(&self, req: &Invoke) -> Option<&'static str> {
        if req.capability != "plugin.bind" {
            return None;
        }
        self.grants
            .reviews
            .iter()
            .find(|(name, _)| req.input["capability"] == *name)
            .map(|(_, check)| *check)
    }

    pub(super) async fn checked_binding(
        &self,
        req: &Invoke,
        checker: &str,
    ) -> Outcome<(Registry, Value)> {
        let mut draft = self.registry.read().await.clone();
        let (b, mut proposal) = draft.propose_binding(req)?;
        if b.app.is_empty() || !matches!(b.instance.as_str(), "" | "default") {
            return Err(bad("Choose one application at the default instance"));
        }
        let chosen = Invoke::new(&b.capability, Value::Null).app(&b.app);
        let plugin = draft.select(&chosen)?;
        if plugin.id() != b.plugin || plugin.capability(&b.capability)?.effect != Effect::Read {
            return Err(bad("The proposed binding is shadowed or is not read-only"));
        }
        let review = Invoke::new(checker, json!({"candidate":b.plugin})).app(&b.app);
        let owner = draft.select(&review)?;
        let cap = owner.capability(checker)?;
        if cap.visibility != Visibility::Private || cap.effect != Effect::Read {
            return Err(bad("Missing private binding checker"));
        }
        let call = self.prepare(&review, &self.node.id, Phase::Query, None);
        proposal["review"] = self.executor(&draft).call(owner, &call, None).await?;
        Ok((draft, proposal))
    }
}
