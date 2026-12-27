//! Opt-in preflight for a replaceable read capability. Only the composition
//! root can nominate a checker. Run against a draft registry and re-check
//! under the write gate before publishing a single settings transaction.
use crate::{Core, Registry, registry::bad};
use agentdrome_contracts::{Effect, Invoke, Outcome, Phase, Visibility};
use serde_json::{Value, json};
use std::time::Duration;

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
        validating: bool,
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
        let segmented = cap.input_schema["x-review-rounds"] == 1;
        let mut call = self.prepare(&review, &self.node.id, Phase::Query, None);
        // A partial draft can help the operator finish a large preview. It
        // must not qualify as evidence for publication. Confirm with an
        // independent, fresh scan under the mutation gate.
        if segmented && validating {
            call.input["validation"] = json!(uuid::Uuid::new_v4().to_string());
        }
        // The checker sees the candidate, never a published activation. A
        // preview must not change the live graph or collide with its drain.
        let trial = crate::lifecycle::Lifecycle::default();
        let executor = crate::Executor {
            lifecycle: &trial,
            #[cfg(target_os = "linux")]
            scripts: None,
            ..self.executor(&draft)
        };
        let check = async {
            let mut previous = 0;
            loop {
                let result = executor.call(owner, &call, None).await?;
                if !segmented || result["continuable"] != true {
                    break Ok(result);
                }
                let progress = result["records"].as_u64().unwrap_or(0);
                if result["safe"] != false
                    || progress <= previous
                    || !result["digest"]
                        .as_str()
                        .is_some_and(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
                {
                    break Err(bad("Invalid preflight continuation"));
                }
                if !validating {
                    break Ok(result);
                }
                previous = progress;
                call.input["after"] = result["digest"].clone();
            }
        };
        proposal["review"] = tokio::time::timeout(Duration::from_secs(300), check)
            .await
            .map_err(|_| {
                bad("Review exceeded the validation deadline. Original bindings retained.")
            })??;
        Ok((draft, proposal))
    }
}
