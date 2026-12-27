//! A host module with its own typed inputs, authorization and durable ticket
//! may drive a specific bundled handler directly. There is deliberately no
//! RPC for this interface. No second, unowned preview ticket is created.
mod reviewed;

use super::{Core, Origin, Registry, registry::Plugin};
use agentdrome_contracts::{Effect, Fault, Invoke, Outcome, Phase, Reply, valid_id};
use serde_json::Value;

fn changed() -> Fault {
    Fault::new("conflict", "The target or binding changed. Preview again.")
}

fn selected<'a>(
    registry: &'a Registry,
    req: &Invoke,
    id: &str,
    generation: u64,
    effect: &Effect,
) -> Outcome<&'a Plugin> {
    if registry.generation != generation
        || *effect == Effect::Read
        || req
            .expected_plugin
            .as_deref()
            .is_some_and(|name| name != id)
        || !valid_id(&req.capability)
        || req.capability.starts_with("plugin.")
        || !req.node.is_empty()
        || !valid_id(&req.instance)
        || (!req.app.is_empty() && !valid_id(&req.app))
        || !req.input.is_object()
    {
        return Err(changed());
    }
    let plugin = registry.select(req)?;
    if !plugin.is_distribution()
        || plugin.id() != id
        || plugin.capability(&req.capability)?.effect != *effect
    {
        return Err(changed());
    }
    Ok(plugin)
}

impl Core {
    /// Report the actual resolver decision without invoking an executable.
    pub async fn managed_resolution(
        &self,
        req: &Invoke,
        generation: u64,
        effect: Effect,
    ) -> Outcome<(String, bool)> {
        let registry = self.registry.read().await;
        if generation != registry.generation {
            return Err(changed());
        }
        let selected = registry.select(req)?;
        if selected.capability(&req.capability)?.effect != effect
            || req
                .expected_plugin
                .as_deref()
                .is_some_and(|id| id != selected.id())
        {
            return Err(changed());
        }
        Ok((selected.id().to_owned(), selected.is_distribution()))
    }

    /// Restrict a legacy UI or peer to reads after an installation opts into
    /// target-issued management actions. Check effect under the same selection
    /// lock that dispatches the request, including during a binding change.
    pub async fn read_only(&self, req: Invoke, from: Origin) -> Outcome<Reply> {
        self.invoke_limited(req, from, true).await
    }

    pub async fn builtin_preview(
        &self,
        req: &Invoke,
        id: &str,
        generation: u64,
        effect: Effect,
    ) -> Outcome<Value> {
        let registry = self.registry.read().await;
        let plugin = selected(&registry, req, id, generation, &effect)?;
        let call = self.prepare(req, &self.node.id, Phase::Preview, None);
        self.executor(&registry).call(plugin, &call, None).await
    }

    /// The enclosing module binds the immutable request, journal ID, scope and
    /// user confirmation. Revalidate after acquiring the writer gate and again
    /// after reproducing the approved plugin preview, immediately before apply.
    pub async fn builtin_apply(
        &self,
        req: &Invoke,
        id: &str,
        generation: u64,
        effect: Effect,
        preview: &Value,
        authorize: impl FnOnce() -> Outcome<()> + Send,
    ) -> Outcome<Value> {
        let _lock = self.mutation.write().await;
        let registry = self.registry.read().await;
        let plugin = selected(&registry, req, id, generation, &effect)?;
        let executor = self.executor(&registry);
        let pairing = self.pairing_generation();
        let check = self.prepare(req, &self.node.id, Phase::Preview, None);
        if executor.call(plugin, &check, None).await? != *preview {
            return Err(changed());
        }
        let call = self.prepare(req, &self.node.id, Phase::Apply, Some(preview.clone()));
        if self.pairing_generation() != pairing {
            return Err(changed());
        }
        authorize()?;
        executor.managed_apply(plugin, &call).await
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::{Grants, Store};
    use agentdrome_contracts::{Capability, Manifest, Role};
    use serde_json::json;
    use std::{fs, os::unix::fs::PermissionsExt};

    #[tokio::test]
    async fn host_preview_cannot_leak_an_inner_ticket_or_cross_binding_and_authority_changes()
    -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let home = temp.path().join("home");
        let script = temp.path().join("handler");
        let manifest = Manifest::new("fixture", "Fixture", "")
            .capability(Capability::new("sample.read", "Query", Effect::Read))
            .capability(Capability::new("sample.change", "Change", Effect::Write));
        let description = json!({"jsonrpc":"2.0","id":1,"result":manifest});
        fs::write(
            &script,
            format!(
                r#"#!/bin/sh
IFS= read -r request
case "$request" in
  *'"method":"manifest"'*) printf '%s\n' '{description}' ;;
  *'"phase":"preview"'*'"case":"rejected"'*|*'"case":"rejected"'*'"phase":"preview"'*)
     printf '%s\n' '{{"jsonrpc":"2.0","id":1,"error":{{"message":"refused before apply"}}}}' ;;
  *'"phase":"apply"'*'"case":"partial"'*|*'"case":"partial"'*'"phase":"apply"'*)
     printf '%s\n' committed >> "$AGENTDROME_HOME/partial"
     printf '%s\n' '{{"jsonrpc":"2.0","id":1,"error":{{"message":"sensitive plugin detail"}}}}' ;;
  *) printf '%s\n' "$request" >> "$AGENTDROME_HOME/calls"
     printf '%s\n' '{{"jsonrpc":"2.0","id":1,"result":{{"ok":true}}}}' ;;
esac
"#
            ),
        )?;
        fs::set_permissions(&script, fs::Permissions::from_mode(0o700))?;
        let store = Store::open(&home)?;
        let node = store.identity(Some(Role::Standalone), Some("fixture"))?;
        let core = Core::open(
            store,
            node,
            vec![crate::Bundled::fixture(script, manifest)],
            Grants::default(),
        )
        .await?;
        let generation = core.generation().await;
        let request = Invoke::new("sample.change", json!({}));
        for origin in [Origin::Local, Origin::Remote] {
            assert!(
                matches!(core.read_only(request.clone(), origin).await, Err(e) if e.code=="forbidden")
            );
            assert!(
                matches!(core.read_only(Invoke::new("plugin.enable", json!({})),origin).await,Err(e) if e.code=="forbidden")
            );
        }
        for (id, revision, effect) in [
            ("other", generation, Effect::Write),
            ("fixture", generation + 1, Effect::Write),
            ("fixture", generation, Effect::Refresh),
            ("fixture", generation, Effect::Read),
        ] {
            assert!(
                core.builtin_preview(&request, id, revision, effect)
                    .await
                    .is_err()
            );
        }
        assert_eq!(
            core.managed_resolution(&request, generation, Effect::Write)
                .await?,
            ("fixture".to_string(), true)
        );
        assert!(
            core.managed_resolution(&request, generation, Effect::Read)
                .await
                .is_err()
        );
        assert!(
            core.managed_resolution(&request, generation + 1, Effect::Write)
                .await
                .is_err()
        );
        assert!(!home.join("calls").exists());
        let read = Invoke::new("sample.read", json!({}));
        assert_eq!(
            core.read_only(read, Origin::Remote).await?.result["ok"],
            true
        );
        let shown = core
            .builtin_preview(&request, "fixture", generation, Effect::Write)
            .await?;
        assert!(core.pending.lock().await.is_empty());
        let apply = |preview: Value, allowed: bool| {
            let req = &request;
            let host = &core;
            async move {
                host.builtin_apply(req, "fixture", generation, Effect::Write, &preview, || {
                    if allowed {
                        Ok(())
                    } else {
                        Err(Fault::new("forbidden", "Revoked"))
                    }
                })
                .await
            }
        };
        assert_eq!(
            apply(json!({"ok":false}), true).await.unwrap_err().code,
            "conflict"
        );
        assert_eq!(
            apply(shown.clone(), false).await.unwrap_err().code,
            "forbidden"
        );
        assert_eq!(apply(shown, true).await?["ok"], true);
        let calls = fs::read_to_string(home.join("calls"))?;
        let phases = calls
            .lines()
            .map(|line| {
                serde_json::from_str::<Value>(line).unwrap()["params"]["phase"]
                    .as_str()
                    .unwrap()
                    .to_string()
            })
            .collect::<Vec<_>>();
        assert_eq!(
            phases,
            ["query", "preview", "preview", "preview", "preview", "apply"]
        );
        let attempt = |case: &'static str, allowed: bool| {
            let host = &core;
            async move {
                let req = Invoke::new("sample.change", json!({"case":case}));
                host.builtin_apply(
                    &req,
                    "fixture",
                    generation,
                    Effect::Write,
                    &json!({"ok":true}),
                    || {
                        if allowed {
                            Ok(())
                        } else {
                            Err(Fault::new("forbidden", "Revoked"))
                        }
                    },
                )
                .await
                .unwrap_err()
            }
        };
        let partial = home.join("partial");
        assert_eq!(attempt("rejected", true).await.code, "plugin_error");
        assert_eq!(attempt("partial", false).await.code, "forbidden");
        assert!(!partial.exists());
        let failure = attempt("partial", true).await;
        assert_eq!(failure.code, "outcome_unknown");
        assert!(!failure.message.contains("sensitive"));
        assert_eq!(fs::read_to_string(partial)?, "committed\n");
        Ok(())
    }
}
