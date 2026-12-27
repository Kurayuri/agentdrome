//! Persist user intent separately from the service environment. Reading these
//! settings must never open a collector or start a scheduled job.
use super::storage;
use agentdrome_contracts::{Fault, Outcome};
use agentdrome_core::Store;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

const KEY: &str = "collection.schedule.v1";
const SECONDS: &str = "AGENTDROME_SYNC_SECONDS";
const QUOTA: &str = "AGENTDROME_SYNC_QUOTA";

#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Schedule {
    pub usage: bool,
    pub quota: bool,
    pub seconds: u64,
}

impl Default for Schedule {
    fn default() -> Self {
        Self {
            usage: false,
            quota: false,
            seconds: 60,
        }
    }
}

impl Schedule {
    fn valid(&self) -> Outcome<()> {
        if !(10..=86_400).contains(&self.seconds) {
            return Err(Fault::new(
                "invalid_request",
                "Choose an interval of 10 to 86400 seconds",
            ));
        }
        Ok(())
    }

    fn enabled(self) -> bool {
        self.usage || self.quota
    }

    // A legacy deployment with SYNC_SECONDS never inherits permission to
    // contact the quota provider from a previously saved browser preference.
    fn resolve(self, seconds: Option<&str>, quota: Option<&str>) -> Self {
        if let Some(raw) = seconds {
            return match raw.parse::<u64>() {
                Ok(n) if n > 0 => Self {
                    usage: true,
                    quota: quota == Some("1"),
                    seconds: n.max(10),
                },
                _ => Self::default(),
            };
        }
        Self {
            quota: quota
                .map(|raw| self.enabled() && raw == "1")
                .unwrap_or(self.quota),
            ..self
        }
    }
}

#[derive(Serialize, Deserialize, Default, Clone, Copy)]
#[serde(deny_unknown_fields)]
pub(super) struct Settings {
    pub(super) revision: u64,
    saved: Schedule,
    #[serde(default)]
    paused: bool,
}

fn env(key: &str) -> Option<String> {
    std::env::var_os(key).map(|value| value.to_string_lossy().into_owned())
}

impl Settings {
    pub fn load(store: &Store) -> Outcome<Self> {
        let value: Self = store.get(KEY).map_err(storage)?.unwrap_or_default();
        value.saved.valid()?;
        #[cfg(target_os = "linux")]
        if !value.authorized(store)? {
            return Ok(Self {
                paused: true,
                ..value
            });
        }
        Ok(value)
    }

    #[cfg(target_os = "linux")]
    fn authorized(self, store: &Store) -> Outcome<bool> {
        use crate::management::schedule::{COLLECTION, Lease};
        Lease::valid(store, COLLECTION, self.revision)
    }

    #[cfg(target_os = "linux")]
    pub(super) fn save_managed(
        self,
        store: &Store,
        lease: Option<crate::management::schedule::Lease>,
    ) -> Outcome<()> {
        store
            .set_many(&[
                (KEY, json!(self)),
                (crate::management::schedule::COLLECTION, json!(lease)),
            ])
            .map_err(storage)
    }

    pub fn effective(self) -> Schedule {
        let mut policy = self
            .saved
            .resolve(env(SECONDS).as_deref(), env(QUOTA).as_deref());
        if self.paused {
            policy.usage = false;
            policy.quota = false;
        }
        policy
    }

    #[cfg(target_os = "linux")]
    pub fn managed_view(self) -> Value {
        let mut view = self.view();
        // Show the real requirement even while paused. An environment override
        // may contact a provider when a saved usage-only plan is resumed.
        view["requires_quota"] = json!(
            self.saved.quota
                || Self {
                    paused: false,
                    ..self
                }
                .effective()
                .quota
                || env(QUOTA).as_deref() == Some("1")
        );
        view
    }

    pub fn view(self) -> Value {
        let overrides: Vec<_> = [SECONDS, QUOTA]
            .into_iter()
            .filter(|v| env(v).is_some())
            .collect();
        json!({"revision":self.revision, "configured":self.revision > 0,"paused":self.paused,
            "saved":self.saved, "effective":self.effective(), "overrides":overrides})
    }

    pub fn changed(self, revision: u64, schedule: Schedule) -> Outcome<Self> {
        if revision != self.revision {
            return Err(Fault::new(
                "conflict",
                "Collection settings changed. Refresh before saving",
            ));
        }
        schedule.valid()?;
        Ok(Self {
            revision: revision.checked_add(1).ok_or_else(|| storage(()))?,
            saved: schedule,
            paused: self.paused,
        })
    }

    pub fn paused(self, revision: u64, paused: bool) -> Outcome<Self> {
        let mut next = self.changed(revision, self.saved)?;
        next.paused = paused;
        Ok(next)
    }

    pub fn save(self, store: &Store) -> Outcome<()> {
        store.set(KEY, &self).map_err(storage)
    }
}

#[cfg(target_os = "linux")]
pub fn approved(store: &Store) -> bool {
    Settings::load(store).is_ok_and(|settings| !settings.paused)
}

/// The sync plugin owns the progress counters. Only the host knows the live
/// scheduling policy, including when invoked by a paired console.
pub fn apply_schedule(
    store: &Store,
    result: &mut Value,
    has_usage: bool,
    has_quota: bool,
) -> Outcome<()> {
    let settings = Settings::load(store)?;
    let mut policy = settings.effective();
    policy.usage &= has_usage;
    policy.quota &= has_quota;
    let row = result
        .as_object_mut()
        .ok_or_else(|| Fault::new("plugin_protocol", "Invalid telemetry health"))?;
    row.insert("usage_available".into(), json!(has_usage));
    row.insert("quota_available".into(), json!(has_quota));
    row.insert("scheduled".into(), json!(policy.enabled()));
    // "paused" is a queue counter owned by sync (batches for an old hub).
    row.insert("schedule_paused".into(), json!(settings.paused));
    row.insert("scheduled_usage".into(), json!(policy.usage));
    row.insert("quota".into(), json!(policy.quota));
    row.insert("seconds".into(), json!(policy.seconds));
    row.insert(
        "configured".into(),
        json!(settings.revision > 0 || env(SECONDS).is_some()),
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deployment_is_authoritative_and_defaults_to_local_only() {
        let policy = Schedule {
            usage: false,
            quota: true,
            seconds: 60,
        };
        assert_eq!(policy.resolve(None, None), policy);
        assert_eq!(
            policy.resolve(Some("3"), None),
            Schedule {
                usage: true,
                quota: false,
                seconds: 10
            }
        );
        assert_eq!(policy.resolve(Some("604800"), Some("1")).seconds, 604800);
        assert!(policy.resolve(Some("120"), Some("1")).quota);
        for disabled in ["", "off", "0", "-1"] {
            assert!(!policy.resolve(Some(disabled), Some("1")).enabled());
        }
        assert!(!policy.resolve(None, Some("0")).enabled());
        assert!(!Schedule::default().resolve(None, Some("1")).enabled());
    }
}
