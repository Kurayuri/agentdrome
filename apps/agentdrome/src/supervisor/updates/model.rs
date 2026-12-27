use super::catalog::Build;
use crate::host::App;
use agentdrome_contracts::{Outcome, now};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, VecDeque};
use uuid::Uuid;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct Health {
    pub node: String,
    pub maintenance: bool,
    pub version: String,
    pub enabled: BTreeSet<String>,
    pub healthy: bool,
}

impl Health {
    pub async fn read(app: &App) -> Self {
        let snapshot = app.core.snapshot(vec![]).await;
        let mut enabled = BTreeSet::new();
        let mut healthy = true;
        for item in snapshot.plugins.iter().filter(|p| p.builtin && p.enabled) {
            healthy &= item.status == "ready";
            enabled.insert(item.manifest.id.clone());
        }
        Self {
            node: snapshot.node.id,
            maintenance: crate::supervisor::maintenance(),
            version: env!("CARGO_PKG_VERSION").into(),
            healthy: healthy && !enabled.is_empty(),
            enabled,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum Change {
    Switch { release: String },
    Rollback {},
    Backup {},
    Verify { archive: Uuid },
    Restore { archive: Uuid },
}

impl Change {
    pub fn switch(&self) -> bool {
        matches!(self, Self::Switch { .. } | Self::Rollback {})
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Backup {
    pub id: Uuid,
    pub bytes: u64,
    pub files: u64,
    pub sha256: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Phase {
    Accepted,
    Preparing,
    Probe,
    Starting,
    Reverting,
    Recovered,
    Healthy,
    Completed,
    Interrupted,
    Failed,
}

impl Phase {
    pub fn pending(self) -> bool {
        matches!(
            self,
            Self::Accepted | Self::Preparing | Self::Probe | Self::Starting | Self::Reverting
        )
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Record {
    pub id: Uuid,
    #[serde(default)]
    pub maintenance: bool,
    pub node: String,
    pub change: Change,
    pub from: Build,
    pub to: Build,
    pub phase: Phase,
    pub at: i64,
    pub backup: Option<Backup>,
}

#[derive(Default, Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Journal {
    pub revision: u64,
    pub installation: Option<Uuid>,
    pub active: Option<Build>,
    pub previous: Option<Build>,
    pub required: BTreeSet<String>,
    pub history: VecDeque<Record>,
}

impl Journal {
    pub fn phase(&self) -> Option<Phase> {
        self.history.front().map(|entry| entry.phase)
    }

    pub fn update(&mut self, phase: Phase) {
        if let Some(entry) = self.history.front_mut() {
            self.revision = self.revision.saturating_add(1);
            entry.at = now();
            entry.phase = phase;
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Report {
    pub node: String,
    /// Populated for a delegated caller by the target host only. A
    /// supervisor health report alone never grants installation rights.
    #[serde(default)]
    pub grant: Option<u64>,
    pub maintenance: bool,
    pub installation: Option<Uuid>,
    pub pid: u32,
    pub healthy: bool,
    pub current: Build,
    pub previous: Option<Build>,
    pub history: VecDeque<Record>,
    pub key_id: String,
    pub releases: Vec<Build>,
    pub free: u64,
    pub required: u64,
    pub revision: u64,
}

impl Report {
    pub fn receipt(&self, id: Uuid) -> Outcome<&Record> {
        self.history
            .iter()
            .find(|row| row.id == id && row.node == self.node)
            .ok_or_else(super::unavailable)
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Plan {
    pub maintenance: bool,
    pub snapshot: Option<(Build, Backup)>,
    pub from: Build,
    pub to: Build,
    pub change: Change,
    pub key_id: String,
    pub node: String,
    pub free: u64,
    pub required: u64,
    pub guard: String,
}

#[derive(Serialize, Deserialize)]
pub(crate) enum Request {
    Status(Health),
    Preview {
        change: Change,
        health: Health,
    },
    Apply {
        id: Uuid,
        change: Change,
        health: Health,
        guard: String,
    },
}

#[derive(Serialize, Deserialize)]
pub(crate) enum Reply {
    Status(Box<Report>),
    Plan(Box<Plan>),
    Accepted,
    Invalid,
    Conflict,
}
