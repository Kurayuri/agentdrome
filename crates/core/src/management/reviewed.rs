//! Installed public/local handlers can participate in a typed, target-owned
//! operation only at their exact reviewed identity. The caller supplies a
//! fixed manifest policy and rechecks its management session on each use.
//! This never adds a grant or makes a host-only endpoint callable.
use super::{Core, Effect, Fault, Invoke, Outcome, Phase, Value, changed};
use agentdrome_contracts::{PluginInfo, Visibility};

impl Core {
    pub async fn reviewed_operation(
        &self,
        req: &Invoke,
        generation: u64,
        digest: &str,
        effect: Effect,
        approved: Option<&Value>,
        admit: impl Fn(&PluginInfo) -> Outcome<()> + Send + Sync,
    ) -> Outcome<Value> {
        let _gate = if approved.is_some() {
            Some(self.mutation.write().await)
        } else {
            None
        };
        let registry = self.registry.read().await;
        let owner = registry.select(req)?;
        let capability = owner.capability(&req.capability)?;
        if req.expected_plugin.as_deref() != Some(owner.id())
            || registry.generation != generation
            || owner.info.builtin
            || registry.installed_digest(owner.id()) != Some(digest)
            || registry.host_only(&req.capability)
            || req.capability.starts_with("plugin.")
            || !req.node.is_empty()
            || req.instance != "default"
            || !req.app.is_empty()
            || !req.input.is_object()
            || capability.effect != effect
            || capability.visibility == Visibility::Private
            || effect != Effect::Read && capability.visibility != Visibility::Local
            || effect == Effect::Read && approved.is_some()
        {
            return Err(changed());
        }
        let executor = self.executor(&registry);
        let pairing = self.pairing_generation();
        let phase = if effect == Effect::Read {
            Phase::Query
        } else {
            Phase::Preview
        };
        let check = self.prepare(req, &self.node.id, phase, None);
        admit(&owner.info)?;
        let reviewed = executor.call(owner, &check, None).await?;
        let Some(expected) = approved else {
            return Ok(reviewed);
        };
        if pairing != self.pairing_generation() || *expected != reviewed {
            return Err(changed());
        }
        let apply = self.prepare(req, &self.node.id, Phase::Apply, Some(reviewed));
        admit(&owner.info)?;
        executor.call(owner, &apply, None).await.map_err(|error| {
            if matches!(error.code.as_str(), "plugin_timeout" | "plugin_protocol") {
                Fault::new("outcome_unknown", "Check the target before retrying")
            } else {
                error
            }
        })
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::{Grants, Store, WebChange};
    use agentdrome_contracts::{Capability, Manifest, Role};
    use serde_json::json;
    use std::{
        fs,
        os::unix::fs::PermissionsExt,
        sync::atomic::{AtomicU8, Ordering},
    };

    #[tokio::test]
    async fn only_the_selected_digest_and_permitted_interface_can_execute() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let path = temp.path().join("fixture");
        let home = temp.path().join("home");
        let manifest = Manifest::new("alternate", "Alternate", "")
            .capability(Capability::new("sample.query", "Query", Effect::Read))
            .capability(
                Capability::new("sample.edit", "Edit", Effect::Write).visibility(Visibility::Local),
            )
            .capability(
                Capability::new("sample.private", "Private", Effect::Read)
                    .visibility(Visibility::Private),
            );
        let description = json!({"jsonrpc":"2.0","id":1,"result":manifest});
        fs::write(
            &path,
            format!(
                r#"#!/bin/sh
IFS= read -r request
case "$request" in
  *'"method":"manifest"'*) printf '%s\n' '{description}' ;;
  *) printf '%s\n' "$request" >> "$AGENTDROME_HOME/calls"
     printf '%s\n' '{{"jsonrpc":"2.0","id":1,"result":{{"ok":true}}}}' ;;
esac
"#
            ),
        )?;
        fs::set_permissions(&path, fs::Permissions::from_mode(0o700))?;
        let store = Store::open(&home)?;
        let node = store.identity(Some(Role::Standalone), Some("fixture"))?;
        let core = Core::open(store, node, vec![], Grants::default()).await?;
        core.install(&path, &[]).await?;
        let enable = || WebChange::Enabled {
            id: "alternate".into(),
            enabled: true,
        };
        let draft = core.web_change(enable(), None, || Ok(())).await?;
        core.web_change(enable(), Some(&draft), || Ok(())).await?;
        let generation = core.generation().await;
        let digest = draft["sha256"].as_str().unwrap();
        let request = |name: &str| {
            let mut req = Invoke::new(name, json!({}));
            req.expected_plugin = Some("alternate".into());
            req
        };
        let calls = home.join("calls");
        let read = request("sample.query");
        for (invoke, version, expected, effect) in [
            (
                Invoke::new("sample.query", json!({})),
                generation,
                digest,
                Effect::Read,
            ),
            (request("sample.private"), generation, digest, Effect::Read),
            (read.clone(), generation + 1, digest, Effect::Read),
            (read.clone(), generation, "different", Effect::Read),
            (read.clone(), generation, digest, Effect::Write),
        ] {
            assert!(
                core.reviewed_operation(&invoke, version, expected, effect, None, |_| Ok(()))
                    .await
                    .is_err()
            );
        }
        assert!(
            core.reviewed_operation(&read, generation, digest, Effect::Read, None, |_| Err(
                changed()
            ))
            .await
            .is_err()
        );
        assert!(!calls.exists());
        assert_eq!(
            core.reviewed_operation(&read, generation, digest, Effect::Read, None, |_| Ok(()))
                .await?["ok"],
            true
        );
        let write = request("sample.edit");
        let seen = core
            .reviewed_operation(&write, generation, digest, Effect::Write, None, |_| Ok(()))
            .await?;
        let checks = AtomicU8::new(0);
        assert!(
            core.reviewed_operation(
                &write,
                generation,
                digest,
                Effect::Write,
                Some(&seen),
                |_| {
                    if checks.fetch_add(1, Ordering::SeqCst) > 0 {
                        Err(changed())
                    } else {
                        Ok(())
                    }
                }
            )
            .await
            .is_err()
        );
        assert_eq!(checks.load(Ordering::SeqCst), 2);
        assert!(
            core.reviewed_operation(
                &write,
                generation,
                digest,
                Effect::Write,
                Some(&json!({})),
                |_| Ok(())
            )
            .await
            .is_err()
        );
        assert!(!fs::read_to_string(&calls)?.contains(r#""phase":"apply""#));
        core.reviewed_operation(
            &write,
            generation,
            digest,
            Effect::Write,
            Some(&seen),
            |_| Ok(()),
        )
        .await?;
        assert_eq!(
            fs::read_to_string(calls)?
                .matches(r#""phase":"apply""#)
                .count(),
            1
        );
        Ok(())
    }
}
