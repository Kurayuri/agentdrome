//! Snapshots pin routing, but share the last withdrawal for each plugin.
//! A snapshot can first request a lease *after* withdrawal and reauthorization.
//! Keep the withdrawal generation, not just the currently effective grants.
use super::{Registry, Settings};
use agentdrome_contracts::{Fault, Outcome};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::{Arc, Mutex},
};
use tokio::sync::watch;

type Withdrawals = BTreeMap<String, u64>;
pub(super) type Revocations = watch::Sender<Withdrawals>;

#[derive(Clone)]
pub(crate) struct Lease {
    participants: Arc<Mutex<BTreeSet<String>>>,
    generation: u64,
    revocations: Revocations,
}

impl Lease {
    pub(super) fn new(snapshot: &Registry, plugin: &str) -> Self {
        Self {
            participants: Arc::new(Mutex::new(BTreeSet::from([plugin.to_owned()]))),
            generation: snapshot.generation,
            revocations: snapshot.revocations.clone(),
        }
    }

    fn invalidated(&self, withdrawals: &Withdrawals) -> bool {
        !withdrawals.is_empty()
            && self.participants.lock().unwrap().iter().any(|plugin| {
                withdrawals
                    .get(plugin)
                    .is_some_and(|&at| at > self.generation)
            })
    }

    /// A participant remains relevant after its return: an ancestor may still
    /// be holding its result. All branches of one invocation share this set.
    pub(crate) fn include(&self, plugin: &str) -> Outcome<()> {
        let added = {
            let mut participants = self.participants.lock().unwrap();
            !participants.contains(plugin) && participants.insert(plugin.to_owned())
        };
        // Readers of the watch value may lock participants. Never access the
        // watch while holding that mutex, even for a duplicate inclusion.
        let result = self.check();
        if added && result.is_err() {
            // An existing waiter may already have observed this withdrawal
            // before the affected plugin joined. Re-evaluate its predicate.
            self.revocations.send_modify(|_| {});
        }
        result
    }

    pub(crate) fn check(&self) -> Outcome<()> {
        self.publish(|| ())
    }

    /// Order a synchronous queue handoff against a withdrawal. Acquire queue
    /// capacity before entering this section and never wait inside it.
    pub(crate) fn publish<T>(&self, deliver: impl FnOnce() -> T) -> Outcome<T> {
        let withdrawals = self.revocations.borrow();
        if self.invalidated(&withdrawals) {
            return Err(Fault::new("forbidden", "Plugin authorization was revoked"));
        }
        Ok(deliver())
    }

    pub(crate) async fn revoked(&self) {
        let mut receiver = self.revocations.subscribe();
        // wait_for checks the current value before waiting for a notification.
        // No registry guard or watch borrow survives across an await.
        let _ = receiver.wait_for(|state| self.invalidated(state)).await;
    }
}

impl Registry {
    /// Called under the host's writer gate only after the new settings are
    /// durable. Ordinary route changes and added grants leave active calls alone.
    pub(super) fn record_revocations(&self, next: &Settings, generation: u64) {
        let old = &self.config;
        let disabled = next.disabled.difference(&old.disabled);
        let removed_or_replaced = old
            .installed
            .iter()
            .filter_map(|(id, digest)| (next.installed.get(id) != Some(digest)).then_some(id));
        let restricted = old.grants.iter().filter_map(|(id, previous)| {
            (!previous.is_empty()
                && next
                    .grants
                    .get(id)
                    .is_none_or(|allowed| !previous.is_subset(allowed)))
            .then_some(id)
        });
        let changed = disabled
            .chain(removed_or_replaced)
            .chain(restricted)
            .collect::<BTreeSet<_>>();
        if !changed.is_empty() {
            self.revocations.send_modify(|withdrawals| {
                for id in changed {
                    let last = withdrawals.entry(id.clone()).or_default();
                    *last = generation.max(*last);
                }
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Store, registry::Plugin};
    use agentdrome_contracts::{Binding, Capability, Effect, Invoke, Manifest, PluginSource};
    use serde_json::json;
    use std::pin::pin;

    fn fixture() -> (tempfile::TempDir, Store, Registry) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("state")).unwrap();
        let mut registry = Registry::default();
        let manifest = Manifest::new("reader", "Reader", "")
            .capability(Capability::new("reader.query", "Query", Effect::Read))
            .requires("fixture.read")
            .requires("fixture.edit")
            .requires("fixture.more");
        let mut plugin = Plugin::fixture(manifest, PluginSource::Installed);
        plugin.info.grants = vec!["fixture.read".into(), "fixture.edit".into()];
        registry.config.grants.insert(
            "reader".into(),
            plugin.info.grants.iter().cloned().collect(),
        );
        registry
            .config
            .installed
            .insert("reader".into(), "a".repeat(64));
        registry.plugins.insert("reader".into(), plugin);
        store.set("registry", &registry.config).unwrap();
        (dir, store, registry)
    }

    fn denied(lease: &Lease) {
        let failure = lease.check().unwrap_err();
        assert_eq!(failure.code, "forbidden");
        assert_eq!(failure.message, "Plugin authorization was revoked");
    }

    #[tokio::test]
    async fn withdrawing_a_child_invalidates_ancestors_but_not_an_independent_call() {
        let (_dir, store, mut current) = fixture();
        let root = current.lease("outer");
        let independent = current.lease("outer");
        let mut waiting = pin!(root.revoked());
        assert!(futures_util::poll!(&mut waiting).is_pending());
        let branch = root.clone();
        branch.include("middle").unwrap();
        branch.include("reader").unwrap();
        branch.include("reader").unwrap();
        assert_eq!(root.participants.lock().unwrap().len(), 3);
        drop(branch);
        let disable = Invoke::new("plugin.disable", json!({"id":"reader"}));
        current.manage(&store, &disable, true).unwrap();
        denied(&root);
        assert_eq!(root.include("reader").unwrap_err().code, "forbidden");
        assert!(futures_util::poll!(&mut waiting).is_ready());
        independent.check().unwrap();
    }

    #[tokio::test]
    async fn including_a_previously_reauthorized_child_also_wakes_existing_waiters() {
        let (_dir, store, mut current) = fixture();
        let root = current.lease("outer");
        let mut waiting = pin!(root.revoked());
        assert!(futures_util::poll!(&mut waiting).is_pending());
        let original = current.config.clone();
        let mut restricted = original.clone();
        restricted.grants.remove("reader");
        current.persist(&store, restricted).unwrap();
        current.persist(&store, original).unwrap();
        // The pending waiter has consumed the withdrawal while reader was
        // unrelated. No further changes to the registry should be necessary.
        assert!(futures_util::poll!(&mut waiting).is_pending());
        root.check().unwrap();
        assert_eq!(
            root.clone().include("reader").unwrap_err().code,
            "forbidden"
        );
        denied(&root);
        assert!(futures_util::poll!(&mut waiting).is_ready());
        current.lease("outer").include("reader").unwrap();
    }

    #[tokio::test]
    async fn withdrawal_wakes_a_suspended_call_only_on_the_selected_host() {
        let (_first, store, mut current) = fixture();
        let (_second, _store, other) = fixture();
        let active = current.lease("reader");
        let independent = other.lease("reader");
        let (ready, armed) = tokio::sync::oneshot::channel();
        let waiting = tokio::spawn(async move {
            let mut signal = pin!(active.revoked());
            assert!(futures_util::poll!(&mut signal).is_pending());
            ready.send(()).unwrap();
            signal.await;
        });
        armed.await.unwrap();
        let disable = Invoke::new("plugin.disable", json!({"id":"reader"}));
        current.manage(&store, &disable, true).unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(2), waiting)
            .await
            .unwrap()
            .unwrap();
        independent.check().unwrap();
        assert!(futures_util::poll!(pin!(independent.revoked())).is_pending());
    }

    #[tokio::test]
    async fn regrant_does_not_revive_old_calls_or_late_leases_from_old_snapshots() {
        fn shareable<T: Send + Sync + Clone>() {}
        shareable::<Lease>();
        let (_dir, store, mut current) = fixture();
        let oldest = current.clone();
        let leased = oldest.lease("reader");
        let mut waiting = pin!(leased.revoked());
        assert!(futures_util::poll!(&mut waiting).is_pending());
        let request = Invoke::new(
            "plugin.authorize",
            json!({"id":"reader","allow":["fixture.read"]}),
        );
        current.manage(&store, &request, false).unwrap();
        leased.check().unwrap();
        let before = current.clone();
        current.manage(&store, &request, true).unwrap();
        let after = current.lease("reader");
        current.persist(&store, oldest.config.clone()).unwrap();
        after.check().unwrap();
        current.lease("reader").check().unwrap();
        assert!(futures_util::poll!(&mut waiting).is_ready());
        denied(&leased.clone());
        for snapshot in [oldest, before] {
            let late = snapshot.lease("reader");
            denied(&late);
            assert!(futures_util::poll!(pin!(late.revoked())).is_ready());
        }
    }

    #[tokio::test]
    async fn unrelated_changes_and_route_switches_keep_authorized_calls_running() {
        let (_dir, store, mut current) = fixture();
        let active = current.lease("reader");
        let mut waiting = pin!(active.revoked());
        assert!(futures_util::poll!(&mut waiting).is_pending());
        let mut draft = current.clone();
        draft.config.bindings.push(Binding {
            capability: "fixture.read".into(),
            app: "demo".into(),
            instance: "two".into(),
            plugin: "another".into(),
        });
        current.publish_binding(&store, draft).unwrap();
        let mut settings = current.config.clone();
        settings
            .grants
            .get_mut("reader")
            .unwrap()
            .insert("fixture.more".into());
        settings.disabled.insert("another".into());
        current.persist(&store, settings).unwrap();
        active.check().unwrap();
        assert!(futures_util::poll!(&mut waiting).is_pending());
        let before_disable = current.clone();
        let mut draft = current.clone();
        draft.config.disabled.insert("reader".into());
        active.check().unwrap();
        current.publish_binding(&store, draft).unwrap();
        assert!(futures_util::poll!(&mut waiting).is_ready());
        denied(&active);
        denied(&before_disable.lease("reader"));
        let mut enabled = current.clone();
        enabled.config.disabled.remove("reader");
        current.publish_binding(&store, enabled).unwrap();
        current.lease("reader").check().unwrap();
        denied(&active);
        assert_eq!(
            current
                .publish_binding(&store, before_disable)
                .unwrap_err()
                .code,
            "conflict"
        );
    }

    #[test]
    fn replacing_rolling_back_and_removing_programs_invalidate_each_prior_snapshot() {
        let (_dir, store, mut current) = fixture();
        let mut prior = Vec::new();
        for next in [Some("b"), Some("a"), None, Some("a")] {
            let mut settings = current.config.clone();
            if settings.installed.contains_key("reader") {
                prior.push(current.clone());
            }
            if let Some(digest) = next {
                settings
                    .installed
                    .insert("reader".into(), digest.repeat(64));
            } else {
                settings.installed.remove("reader");
            }
            current.persist(&store, settings).unwrap();
            for snapshot in &prior {
                denied(&snapshot.lease("reader"));
            }
            if next.is_some() {
                current.lease("reader").check().unwrap();
            }
        }
    }

    #[test]
    fn only_durable_settings_can_revoke_a_lease() {
        let (_dir, store, mut current) = fixture();
        let active = current.lease("reader");
        let foreign = Registry::default();
        assert_eq!(
            current.publish_binding(&store, foreign).unwrap_err().code,
            "conflict"
        );
        let db = rusqlite::Connection::open(store.home().join("host.sqlite3")).unwrap();
        db.execute_batch(
            "CREATE TRIGGER reject_update BEFORE INSERT ON kv
            WHEN NEW.k = 'registry' BEGIN SELECT RAISE(ABORT, 'rejected'); END;",
        )
        .unwrap();
        let mut draft = current.clone();
        draft.config.grants.clear();
        assert!(current.persist(&store, draft.config.clone()).is_err());
        assert!(current.publish_binding(&store, draft).is_err());
        active.check().unwrap();
        assert_eq!(current.generation, 0);
        let saved = store.get::<Settings>("registry").unwrap().unwrap();
        assert_eq!(current.config.grants, saved.grants);
    }
}
