//! The parent accepts a finite set of intents, never a program, unit, PID,
//! path or systemd argument supplied by an operator.
use agentdrome_contracts::now;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Intent {
    Install,
    Enable,
    Disable,
    Background,
    Uninstall,
    Start,
    Stop,
    Restart,
}

impl Intent {
    pub fn transition(self) -> bool {
        matches!(
            self,
            Self::Start | Self::Stop | Self::Restart | Self::Background
        )
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UnitState {
    #[default]
    Unavailable,
    Conflict,
    Missing,
    Legacy,
    Disabled,
    Enabled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    Accepted,
    Switching,
    Completed,
    Failed,
    Interrupted,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Receipt {
    pub id: Uuid,
    pub intent: Intent,
    pub stage: Stage,
    pub at: i64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct State {
    pub revision: u64,
    pub paused: bool,
    #[serde(default)]
    pub unexpected_exit: Option<i64>,
    pub latest: Option<Receipt>,
}

impl State {
    pub fn update(&mut self, id: Uuid, intent: Intent, stage: Stage) {
        self.latest = Some(Receipt {
            id,
            intent,
            stage,
            at: now(),
        });
        self.revision = self.revision.saturating_add(1);
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Unit {
    pub name: Option<String>,
    pub state: UnitState,
    pub background: bool,
    pub linger: Option<bool>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Status {
    pub manager_pid: Option<u32>,
    pub process_pid: Option<u32>,
    pub maintenance_pid: Option<u32>,
    pub unexpected_exit: Option<i64>,
    pub version: String,
    pub unit: Unit,
    pub revision: u64,
    pub generation: Option<Uuid>,
    pub latest: Option<Receipt>,
    pub available: Vec<Intent>,
}

impl Status {
    pub fn unmanaged() -> Self {
        Self {
            manager_pid: None,
            process_pid: Some(std::process::id()),
            maintenance_pid: None,
            unexpected_exit: None,
            version: env!("CARGO_PKG_VERSION").to_owned(),
            unit: Unit::default(),
            revision: 0,
            generation: None,
            latest: None,
            available: vec![],
        }
    }

    pub fn guard(&self) -> anyhow::Result<String> {
        Ok(format!("{:x}", Sha256::digest(serde_json::to_vec(self)?)))
    }

    pub fn options(&self) -> Vec<Intent> {
        if self.manager_pid.is_none()
            || self
                .latest
                .is_some_and(|r| matches!(r.stage, Stage::Accepted | Stage::Switching))
        {
            return vec![];
        }
        let mut result = if self.process_pid.is_some() {
            vec![Intent::Stop, Intent::Restart]
        } else {
            vec![Intent::Start]
        };
        match self.unit.state {
            UnitState::Missing | UnitState::Legacy => result.push(Intent::Install),
            UnitState::Enabled | UnitState::Disabled => {
                result.push(if self.unit.state == UnitState::Enabled {
                    Intent::Disable
                } else {
                    Intent::Enable
                });
                if !self.unit.background {
                    result.push(Intent::Background);
                }
                if self.unit.state == UnitState::Disabled {
                    result.push(Intent::Uninstall);
                }
            }
            _ => {}
        }
        result
    }
}
